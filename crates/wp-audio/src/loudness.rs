//! How loud a file is, so that every song can be played equally loud.
//!
//! [`Meter`] measures the integrated loudness of ITU-R BS.1770-4 / EBU R128:
//! the K-weighting filter (a high shelf, then a high pass), the mean square of
//! blocks of 400 ms that start every 100 ms, blocks below -70 LUFS left out,
//! then the blocks more than 10 LU below the mean of the others. It also keeps
//! the largest sample.
//!
//! It is fed what is heard: stereo after the downmix of playback
//! ([`crate::resample`]), at the file's own rate. So a mono file counts as the
//! two equal speakers it is played on, 3 LU louder than a tool says that takes
//! it for one speaker.
//!
//! [`measure`] does a whole file or a CUE range of one. What it finds becomes
//! one constant gain for the song ([`Loudness::gain`]); nothing here changes
//! the dynamics of the music.

use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

use crate::decoder::{self, DecodeError};
use crate::engine::{sanitize, valid_rate, MAX_SOURCE_CHANNELS};
use crate::resample::{Mix, OUT_CHANNELS};

/// How loud songs are played. Loud modern masters (-10 LUFS) are turned
/// down, and most quiet recordings have the headroom to come up to it.
pub const TARGET_LUFS: f32 = -16.0;
/// No gain lifts the largest sample above this. The last decibel is for what
/// converters make of the samples in between.
pub const MAX_PEAK_DBFS: f32 = -1.0;
/// Gains stay in here: more would lift the hiss of what is hardly there.
pub const GAIN_DB: std::ops::RangeInclusive<f32> = -24.0..=12.0;

const ABSOLUTE_GATE_LUFS: f64 = -70.0;
const RELATIVE_GATE_LU: f64 = -10.0;
/// Of a mean square, by the standard.
const OFFSET_DB: f64 = -0.691;
/// Hops in a block.
const HOPS: usize = 4;
/// Frames read from the decoder at a time.
const CHUNK: usize = 4096;

/// What was measured.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Loudness {
    /// Integrated loudness in LUFS; `None` = silence (all of it below the
    /// absolute gate), or nothing could be decoded.
    pub lufs: Option<f32>,
    /// The largest sample, 1 = full scale.
    pub peak: f32,
}

impl Loudness {
    /// The gain in dB that plays it at [`TARGET_LUFS`], or as near as its
    /// peak lets it come. Silence stays as it is.
    pub fn gain_db(&self) -> f32 {
        let Some(lufs) = self.lufs.filter(|l| l.is_finite()) else {
            return 0.0;
        };
        let mut db = TARGET_LUFS - lufs;
        if self.peak > 0.0 {
            db = db.min(MAX_PEAK_DBFS - 20.0 * self.peak.log10());
        }
        db.clamp(*GAIN_DB.start(), *GAIN_DB.end())
    }

    /// Several songs as one: their loudness (with their lengths in seconds;
    /// 0 = unknown, counted as an average one) and their highest peak. A song
    /// more than 10 LU below the others does not count, as in a measurement
    /// of all of it. The gain of the result fits every one of them.
    pub fn together(songs: &[(Loudness, f64)]) -> Loudness {
        let known = |s: &f64| s.is_finite() && *s > 0.0;
        let lengths: Vec<f64> = songs.iter().map(|s| s.1).filter(known).collect();
        let usual = if lengths.is_empty() {
            1.0
        } else {
            lengths.iter().sum::<f64>() / lengths.len() as f64
        };
        let powers: Vec<(f64, f64)> = songs
            .iter()
            .filter_map(|(l, secs)| {
                let lufs = f64::from(l.lufs.filter(|l| l.is_finite())?);
                let secs = if known(secs) { *secs } else { usual };
                Some((10f64.powf(lufs / 10.0), secs))
            })
            .collect();
        let mean = |above: f64| {
            let (sum, secs) = powers
                .iter()
                .filter(|(p, _)| *p >= above)
                .fold((0.0, 0.0), |(sum, all), (p, secs)| {
                    (sum + p * secs, all + secs)
                });
            sum / secs
        };
        Loudness {
            lufs: (!powers.is_empty()).then(|| {
                let gate = mean(0.0) * 10f64.powf(RELATIVE_GATE_LU / 10.0);
                (10.0 * mean(gate).log10()) as f32
            }),
            peak: songs.iter().fold(0.0, |p, (l, _)| p.max(l.peak)),
        }
    }

    /// [`gain_db`](Self::gain_db) as a factor.
    pub fn gain(&self) -> f32 {
        db_to_gain(self.gain_db())
    }
}

/// Decibels as a factor for samples.
pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// A second-order filter for both channels (direct form II, transposed).
#[derive(Debug, Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [[f64; OUT_CHANNELS]; 2],
}

impl Biquad {
    /// The two filters of the K-weighting for any rate: the analogue
    /// prototypes behind the coefficients that the standard lists for 48 kHz.
    fn k_weighting(rate: f64) -> [Biquad; 2] {
        // (Below 4 kHz the shelf lies beyond what the file can hold.)
        let k = |f0: f64| (std::f64::consts::PI * (f0 / rate).min(0.45)).tan();
        let filter = |k: f64, q: f64, b: [f64; 3]| {
            let a0 = 1.0 + k / q + k * k;
            Biquad {
                b: b.map(|v| v / a0),
                a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
                z: [[0.0; OUT_CHANNELS]; 2],
            }
        };
        let (ks, q) = (k(1_681.974_450_955_533), 0.707_175_236_955_419_6);
        let high = 10f64.powf(3.999_843_853_973_347 / 20.0);
        let band = high.powf(0.499_666_774_154_541_6);
        let shelf = [
            high + band * ks / q + ks * ks,
            2.0 * (ks * ks - high),
            high - band * ks / q + ks * ks,
        ];
        let (kh, qh) = (k(38.135_470_876_024_44), 0.500_327_037_323_877_3);
        let mut high_pass = filter(kh, qh, [0.0; 3]);
        // The standard does not scale these by a0.
        high_pass.b = [1.0, -2.0, 1.0];
        [filter(ks, q, shelf), high_pass]
    }

    #[inline]
    fn run(&mut self, x: [f64; OUT_CHANNELS]) -> [f64; OUT_CHANNELS] {
        let mut y = [0.0; OUT_CHANNELS];
        for c in 0..OUT_CHANNELS {
            y[c] = self.b[0] * x[c] + self.z[0][c];
            self.z[0][c] = self.b[1] * x[c] - self.a[0] * y[c] + self.z[1][c];
            self.z[1][c] = self.b[2] * x[c] - self.a[1] * y[c];
        }
        y
    }

    /// What rings on in digital silence gets so small that the processor
    /// slows down on it.
    fn settle(&mut self) {
        for z in self.z.as_flattened_mut() {
            if z.abs() < 1e-30 {
                *z = 0.0;
            }
        }
    }
}

/// Measures a stereo signal as it comes in. See the module docs.
#[derive(Debug, Clone)]
pub struct Meter {
    filters: [Biquad; 2],
    /// Frames per 100 ms.
    hop: usize,
    /// Frames in the current hop, and the sum of their squares.
    frames: usize,
    sum: f64,
    /// The sums of the last whole hops, in a circle; how many there were.
    recent: [f64; HOPS],
    hops: usize,
    /// The mean square of every block above the absolute gate. Two hours of
    /// music are 72 000 of them.
    blocks: Vec<f32>,
    peak: f32,
}

impl Meter {
    /// A meter for `rate` frames per second.
    pub fn new(rate: u32) -> Meter {
        Meter {
            filters: Biquad::k_weighting(f64::from(rate.max(1))),
            hop: (rate as usize).div_ceil(10).max(1),
            frames: 0,
            sum: 0.0,
            recent: [0.0; HOPS],
            hops: 0,
            blocks: Vec::new(),
            peak: 0.0,
        }
    }

    /// Takes interleaved stereo samples (finite ones; an odd one at the end
    /// is left out). In portions of any size.
    pub fn add(&mut self, mut stereo: &[f32]) {
        while stereo.len() >= OUT_CHANNELS {
            let n = (self.hop - self.frames).min(stereo.len() / OUT_CHANNELS);
            let (now, later) = stereo.split_at(n * OUT_CHANNELS);
            stereo = later;
            self.peak = now.iter().fold(self.peak, |p, v| p.max(v.abs()));
            let [mut shelf, mut high_pass] = self.filters;
            let mut sum = 0.0;
            for x in now.chunks_exact(OUT_CHANNELS) {
                let y = high_pass.run(shelf.run([f64::from(x[0]), f64::from(x[1])]));
                sum += y[0] * y[0] + y[1] * y[1];
            }
            self.filters = [shelf, high_pass];
            self.sum += sum;
            self.frames += n;
            if self.frames == self.hop {
                self.end_hop();
            }
        }
    }

    fn end_hop(&mut self) {
        self.recent[self.hops % HOPS] = self.sum;
        self.hops += 1;
        self.sum = 0.0;
        self.frames = 0;
        self.filters.iter_mut().for_each(Biquad::settle);
        if self.hops >= HOPS {
            let mean = self.recent.iter().sum::<f64>() / (HOPS * self.hop) as f64;
            self.add_block(mean);
        }
    }

    fn add_block(&mut self, mean: f64) {
        if mean > from_lufs(ABSOLUTE_GATE_LUFS) {
            self.blocks.push(mean as f32);
        }
    }

    /// The result for everything taken so far.
    pub fn finish(mut self) -> Loudness {
        if self.hops < HOPS {
            // Shorter than one block, for which the standard has no answer:
            // what there is counts as the block.
            let frames = self.hops * self.hop + self.frames;
            let sum = self.recent.iter().sum::<f64>() + self.sum;
            self.add_block(sum / frames.max(1) as f64);
        }
        let mean = |over: f64| {
            let (n, sum) = self
                .blocks
                .iter()
                .map(|&b| f64::from(b))
                .filter(|&b| b > over)
                .fold((0u32, 0.0), |(n, sum), b| (n + 1, sum + b));
            (n > 0).then(|| sum / f64::from(n))
        };
        let gate = 10f64.powf(RELATIVE_GATE_LU / 10.0);
        let lufs = mean(0.0)
            .and_then(|all| mean(all * gate))
            .map(|m| to_lufs(m) as f32);
        Loudness {
            lufs,
            peak: self.peak,
        }
    }
}

fn to_lufs(mean_square: f64) -> f64 {
    OFFSET_DB + 10.0 * mean_square.log10()
}

fn from_lufs(lufs: f64) -> f64 {
    10f64.powf((lufs - OFFSET_DB) / 10.0)
}

/// Why there is no measurement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeasureError {
    /// The caller stopped it.
    Cancelled,
    /// The file cannot be opened, or is none the engine would play.
    Open(DecodeError),
    /// A decoder crashed on it.
    Crashed,
}

impl fmt::Display for MeasureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MeasureError::Cancelled => f.write_str("cancelled"),
            MeasureError::Open(e) => e.fmt(f),
            MeasureError::Crashed => f.write_str("the decoder crashed"),
        }
    }
}

impl std::error::Error for MeasureError {}

/// Measures `path` from `start` to `end` seconds (`end` 0 = to its end), the
/// same samples the engine plays of it. `go_on` is asked every few
/// milliseconds of work: false stops, and it may wait to go easy on the
/// processor. A damaged file gives the loudness of what can be decoded.
pub fn measure(
    path: &Path,
    start: f64,
    end: f64,
    go_on: &mut dyn FnMut() -> bool,
) -> Result<Loudness, MeasureError> {
    // The decoders are fenced already, those of the platform when opened.
    catch_unwind(AssertUnwindSafe(|| measure_inner(path, start, end, go_on)))
        .unwrap_or(Err(MeasureError::Crashed))
}

fn measure_inner(
    path: &Path,
    start: f64,
    end: f64,
    go_on: &mut dyn FnMut() -> bool,
) -> Result<Loudness, MeasureError> {
    if !go_on() {
        return Err(MeasureError::Cancelled);
    }
    let mut dec = decoder::open(path).map_err(MeasureError::Open)?;
    let info = dec.info().clone();
    if !valid_rate(info.sample_rate) || !(1..=MAX_SOURCE_CHANNELS).contains(&info.channels) {
        return Err(MeasureError::Open(DecodeError::Unsupported));
    }
    let frame = |secs: f64| {
        // (Negative and NaN: 0.)
        (secs * f64::from(info.sample_rate)).round() as u64
    };
    let first = frame(start);
    let mut left = u64::MAX;
    if end > start {
        left = frame(end).saturating_sub(first);
    }
    let ch = info.channels as usize;
    let mix = Mix::new(ch);
    let mut samples = vec![0f32; CHUNK * ch];
    let mut stereo = vec![0f32; CHUNK * OUT_CHANNELS];
    if first > 0 && !dec.seek(first) {
        // As the engine does it: from the start, up to there.
        dec = decoder::open(path).map_err(MeasureError::Open)?;
        if dec.info().sample_rate != info.sample_rate || dec.info().channels != info.channels {
            return Err(MeasureError::Open(DecodeError::Unsupported));
        }
        let mut skip = first;
        while skip > 0 {
            if !go_on() {
                return Err(MeasureError::Cancelled);
            }
            let want = skip.min(CHUNK as u64) as usize;
            match dec.read(&mut samples[..want * ch]).min(want) {
                0 => break,
                n => skip -= n as u64,
            }
        }
    }
    let mut meter = Meter::new(info.sample_rate);
    while left > 0 {
        if !go_on() {
            return Err(MeasureError::Cancelled);
        }
        let want = left.min(CHUNK as u64) as usize;
        let n = dec.read(&mut samples[..want * ch]).min(want);
        if n == 0 {
            break;
        }
        left -= n as u64;
        let read = &mut samples[..n * ch];
        sanitize(read);
        let out = &mut stereo[..n * OUT_CHANNELS];
        mix.interleaved(read, ch, out);
        meter.add(out);
    }
    Ok(meter.finish())
}

#[cfg(test)]
#[path = "loudness_tests.rs"]
mod tests;
