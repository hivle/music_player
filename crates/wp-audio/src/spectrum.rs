//! The jumping bars of an old MP3 player: a spectrum analyser with levels
//! that rise fast and fall smoothly, and peak caps that hang for a moment
//! and then drop.
//!
//! Pure: no clock, no thread, no device. The caller passes the samples and
//! the time since the previous call. [`AudioEngine::update_spectrum`] does
//! that with the samples being heard; its documentation shows how a UI
//! drives it.
//!
//! [`AudioEngine::update_spectrum`]: crate::engine::AudioEngine::update_spectrum
//!
//! # How a level is made
//!
//! 1. **Spectrum.** A Hann window over about 43 ms (2048 samples at 44.1 and
//!    48 kHz; the length follows the rate) and a real FFT: short enough to
//!    follow drums, bins of 23 Hz. The FFT is `realfft`, which the resampler
//!    brings along anyway.
//! 2. **Bands.** From 50 Hz to 16 kHz, equal steps in pitch. Where such a
//!    step would be narrower than one FFT bin (the lowest few of many bands)
//!    it is one bin wide, so no two bars show the same bin. A band's power is
//!    the sum over its bins, those on an edge counted in proportion.
//! 3. **Decibels, tilted.** Equal steps in pitch make pink noise level.
//!    Music falls off faster than that, so each octave gets
//!    1.5 dB more than the one below.
//! 4. **Range.** The bar shows 30 to 48 dB below a ceiling. The
//!    ceiling follows the loudness of the music slowly and only part of the
//!    way: quiet music moves the bars well and still looks quieter. The range
//!    is as wide as it takes to keep the average bar a little below half: dense
//!    music, loud in every band at once, gets the narrow one. In the wide one
//!    it would be a solid block that hardly moves.
//! 5. **Motion.** Every step is the exact solution for the time passed, so
//!    it looks the same at 20 and at 144 frames per second.

use std::fmt;
use std::sync::Arc;

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};

/// Most bands of a [`Spectrum`].
pub const MAX_BANDS: usize = 64;

const LOW_HZ: f32 = 50.0;
const HIGH_HZ: f32 = 16_000.0;
/// Length of the analysis window, before rounding to a power of two.
const WINDOW_SECS: f32 = 2048.0 / 48_000.0;

const TILT_DB_PER_OCTAVE: f32 = 1.5;
const RANGE_DB: std::ops::RangeInclusive<f32> = 30.0..=48.0;
/// Where the range tries to keep the average bar…
const MIDDLE: f32 = 0.4;
/// …and how slowly it changes for that.
const DEPTH_SECS: f32 = 3.0;
/// The loudest band of loud pop: a full-scale sine is 0 dB.
const LOUD_DB: f32 = -7.0;
/// Between the loudest band and the top of the display.
const HEADROOM_DB: f32 = 4.0;
/// How much of the difference to [`LOUD_DB`] the ceiling follows.
const FOLLOW: f32 = 0.85;
/// The ceiling follows no quieter music than this…
const QUIET_DB: f32 = -52.0;
/// …and nothing at all from below this (a gap, tape hiss).
const GATE_DB: f32 = -66.0;
/// The loudness estimate: where it starts, and its time constants. Up is so
/// much quicker that it stays near the peaks of the music.
const LOUDNESS_START_DB: f32 = -20.0;
const LOUDNESS_UP_SECS: f32 = 0.35;
const LOUDNESS_DOWN_SECS: f32 = 5.0;

/// Time constant of a rising bar.
const ATTACK_SECS: f32 = 0.014;
/// A falling bar sinks at `FALL_BASE + FALL_GAIN × level` per second: from
/// the top to the bottom in 0.6 s, quicker while high.
const FALL_BASE: f32 = 0.8;
const FALL_GAIN: f32 = 2.2;
/// A peak cap hangs this long, then drops with this acceleration (from the
/// top to the bottom in 0.9 s).
const PEAK_HOLD_SECS: f32 = 0.45;
const PEAK_GRAVITY: f32 = 2.5;
/// Longer steps show the same: everything has fallen.
const MAX_STEP_SECS: f32 = 5.0;

/// Decoded audio stays below this anyway (see the engine).
const MAX_SAMPLE: f32 = 8.0;
const MIN_RATE: f32 = 1_000.0;

/// A band's share of the FFT bins.
#[derive(Debug, Clone, Copy, Default)]
struct Band {
    first: usize,
    /// Inclusive.
    last: usize,
    first_weight: f32,
    last_weight: f32,
    tilt_db: f32,
}

/// The FFT for one window length.
struct Analysis {
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    input: Vec<f32>,
    bins: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    /// Makes the bins of a full-scale sine add up to 1.
    norm: f32,
}

impl Analysis {
    fn new(len: usize) -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(len);
        let window: Vec<f32> = (0..len)
            .map(|i| {
                let x = std::f64::consts::TAU * (i as f64 + 0.5) / len as f64;
                (0.5 - 0.5 * x.cos()) as f32
            })
            .collect();
        let energy: f32 = window.iter().map(|w| w * w).sum();
        Analysis {
            norm: 4.0 / (len as f32 * energy),
            input: fft.make_input_vec(),
            bins: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            window,
            fft,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Cap {
    hold: f32,
    speed: f32,
}

/// A spectrum analyser for a row of bars. See the module documentation.
///
/// Everything is allocated by [`new`](Spectrum::new),
/// [`set_bands`](Spectrum::set_bands) and the first update at a new sample
/// rate; other updates allocate nothing. About 50 KB.
pub struct Spectrum {
    levels: Vec<f32>,
    peaks: Vec<f32>,
    caps: Vec<Cap>,
    /// What each band has in the latest samples: dB, tilted.
    db: Vec<f32>,
    bands: Vec<Band>,
    /// The rate `bands` and `fft` were made for (0 = none yet).
    rate: f32,
    fft: Option<Analysis>,
    /// Samples from the engine (kept here so that updates reuse it).
    pub(crate) samples: Vec<f32>,
    /// Slow estimate of the loudest band, in dB.
    loudness: f32,
    /// Slow estimate of how far the bands are below the loudest on average,
    /// in dB.
    depth: f32,
}

impl fmt::Debug for Spectrum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Spectrum")
            .field("levels", &self.levels)
            .field("peaks", &self.peaks)
            .field("rate", &self.rate)
            .field("loudness", &self.loudness)
            .finish_non_exhaustive()
    }
}

impl Spectrum {
    /// An analyser with `bands` bars (clamped to 1..=[`MAX_BANDS`]), at rest.
    pub fn new(bands: usize) -> Self {
        let mut s = Spectrum {
            levels: Vec::new(),
            peaks: Vec::new(),
            caps: Vec::new(),
            db: Vec::new(),
            bands: Vec::new(),
            rate: 0.0,
            fft: None,
            samples: Vec::new(),
            loudness: LOUDNESS_START_DB,
            depth: RANGE_DB.end() * (1.0 - MIDDLE),
        };
        s.set_bands(bands);
        s
    }

    /// Changes the number of bars (clamped to 1..=[`MAX_BANDS`]). They
    /// start at rest; the range found so far is kept. Nothing happens if it
    /// is the number already.
    pub fn set_bands(&mut self, bands: usize) {
        let n = bands.clamp(1, MAX_BANDS);
        if n == self.levels.len() {
            return;
        }
        self.levels = vec![0.0; n];
        self.peaks = vec![0.0; n];
        self.caps = vec![Cap::default(); n];
        self.db = vec![f32::NEG_INFINITY; n];
        self.bands = vec![Band::default(); n];
        if self.rate > 0.0 {
            self.make_bands();
        }
    }

    /// The bars, low notes first: 0..=1.
    pub fn levels(&self) -> &[f32] {
        &self.levels
    }

    /// The peak caps, 0..=1, never below the bar.
    pub fn peaks(&self) -> &[f32] {
        &self.peaks
    }

    /// Every bar and every cap lies at 0.
    pub fn at_rest(&self) -> bool {
        self.levels.iter().chain(&self.peaks).all(|&v| v == 0.0)
    }

    /// Drops every bar and cap to 0 at once.
    pub fn reset(&mut self) {
        self.levels.fill(0.0);
        self.peaks.fill(0.0);
        self.caps.fill(Cap::default());
    }

    /// How many samples one analysis looks at, at `rate` Hz: 43 ms, as a
    /// power of two (2048 at 44.1 and 48 kHz).
    pub fn window_len(rate: f32) -> usize {
        if !(MIN_RATE..=f32::MAX).contains(&rate) {
            return 0;
        }
        let exp = (rate * WINDOW_SECS).log2().round();
        1 << (exp.clamp(6.0, 14.0) as u32)
    }

    /// The edges of the bands in Hz at `rate` Hz: one more than there are
    /// bands. For labels and tests; allocates.
    pub fn band_edges(&self, rate: f32) -> Vec<f32> {
        let n = self.levels.len();
        let bin = rate / Self::window_len(rate).max(1) as f32;
        let mut edges = Vec::with_capacity(n + 1);
        let mut left = LOW_HZ;
        let high = HIGH_HZ.min(rate * 0.45);
        edges.push(left);
        for i in 0..n {
            let rest = (n - i) as f32;
            let equal_pitch = left * (high / left).powf(1.0 / rest);
            // One bin at least, unless there are fewer bins than bands.
            left = equal_pitch.max(left + bin.min((high - left) / rest));
            edges.push(left);
        }
        edges
    }

    /// Advances the bars by `dt` seconds towards `samples`: mono, oldest
    /// first, at `rate` Hz. The last [`window_len`](Self::window_len) of them
    /// are analysed; missing ones count as silence before the first, so an
    /// empty slice is silence. Values that are not numbers count as silence,
    /// a `dt` that is not a positive number as 0.
    ///
    /// Returns whether anything is still up. False: everything
    /// [rests at 0](Self::at_rest), and stays there while the sound is off.
    pub fn update(&mut self, samples: &[f32], rate: f32, dt: f32) -> bool {
        // Also for NaN.
        let dt = if dt > 0.0 { dt.min(MAX_STEP_SECS) } else { 0.0 };
        self.analyse(samples, rate);
        let (ceiling, range) = self.follow_loudness(dt);
        for i in 0..self.levels.len() {
            // -inf (silence) becomes 0.
            let target = (1.0 + (self.db[i] - ceiling) / range).clamp(0.0, 1.0);
            let level = &mut self.levels[i];
            if target > *level {
                *level = target + (*level - target) * (-dt / ATTACK_SECS).exp();
            } else {
                // Solves level' = -(FALL_BASE + FALL_GAIN × level).
                let floor = FALL_BASE / FALL_GAIN;
                let fallen = (*level + floor) * (-FALL_GAIN * dt).exp() - floor;
                *level = fallen.max(target);
            }
            let (peak, cap) = (&mut self.peaks[i], &mut self.caps[i]);
            // The part of the step after the hold.
            let t = (dt - cap.hold).max(0.0);
            cap.hold = (cap.hold - dt).max(0.0);
            *peak -= cap.speed * t + 0.5 * PEAK_GRAVITY * t * t;
            cap.speed += PEAK_GRAVITY * t;
            if *peak <= *level {
                *peak = *level;
                *cap = Cap {
                    hold: PEAK_HOLD_SECS,
                    speed: 0.0,
                };
            }
        }
        !self.at_rest()
    }

    /// Measures each band of `samples` into `db`.
    fn analyse(&mut self, samples: &[f32], rate: f32) {
        self.db.fill(f32::NEG_INFINITY);
        let len = Self::window_len(rate);
        let samples = &samples[samples.len().saturating_sub(len)..];
        // Nothing to hear: no need for the FFT.
        if samples.iter().all(|&v| v == 0.0) {
            return;
        }
        if self.rate != rate {
            if self.fft.as_ref().is_none_or(|a| a.window.len() != len) {
                self.fft = Some(Analysis::new(len));
            }
            self.rate = rate;
            self.make_bands();
        }
        let Some(a) = self.fft.as_mut() else {
            return;
        };
        let (missing, rest) = a.input.split_at_mut(len - samples.len());
        missing.fill(0.0);
        for ((o, &v), w) in rest.iter_mut().zip(samples).zip(&a.window[missing.len()..]) {
            *o = if v.is_finite() {
                v.clamp(-MAX_SAMPLE, MAX_SAMPLE) * w
            } else {
                0.0
            };
        }
        if a.fft
            .process_with_scratch(&mut a.input, &mut a.bins, &mut a.scratch)
            .is_err()
        {
            return; // only for wrong buffer lengths
        }
        for (db, b) in self.db.iter_mut().zip(&self.bands) {
            let Some((first, others)) = a.bins[b.first..=b.last].split_first() else {
                continue;
            };
            let mut power = first.norm_sqr() * b.first_weight;
            if let Some((last, inner)) = others.split_last() {
                power += last.norm_sqr() * b.last_weight;
                power += inner.iter().map(Complex::norm_sqr).sum::<f32>();
            }
            *db = 10.0 * (power * a.norm).log10() + b.tilt_db;
        }
    }

    /// Updates the loudness and the depth from `db`; returns the top of the
    /// display and its height, in dB.
    fn follow_loudness(&mut self, dt: f32) -> (f32, f32) {
        let loudest = self.db.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        if loudest > GATE_DB {
            let to = loudest.max(QUIET_DB);
            let time = if to > self.loudness {
                LOUDNESS_UP_SECS
            } else {
                LOUDNESS_DOWN_SECS
            };
            self.loudness = to + (self.loudness - to) * (-dt / time).exp();
        }
        let ceiling = LOUD_DB + HEADROOM_DB + FOLLOW * (self.loudness - LOUD_DB);
        if loudest > GATE_DB {
            // From where the ceiling would be if it followed all the way:
            // the range must not make up for quiet music being lower.
            let top = self.loudness + HEADROOM_DB;
            let below = |db: &f32| (top - db).clamp(0.0, *RANGE_DB.end());
            let depth = self.db.iter().map(below).sum::<f32>() / self.db.len() as f32;
            self.depth = depth + (self.depth - depth) * (-dt / DEPTH_SECS).exp();
        }
        let range = (self.depth / (1.0 - MIDDLE)).clamp(*RANGE_DB.start(), *RANGE_DB.end());
        (ceiling, range)
    }

    /// Works out which bins belong to which band, for `rate`.
    fn make_bands(&mut self) {
        let len = Self::window_len(self.rate);
        let bin = self.rate / len as f32;
        let edges = self.band_edges(self.rate);
        for (b, e) in self.bands.iter_mut().zip(edges.windows(2)) {
            // In bins; bin k covers k - 0.5 ..= k + 0.5.
            let (lo, hi) = (e[0] / bin + 0.5, e[1] / bin + 0.5);
            let first = (lo as usize).min(len / 2);
            let last = (hi as usize).clamp(first, len / 2);
            *b = Band {
                first,
                last,
                first_weight: (hi.min(first as f32 + 1.0) - lo).max(0.0),
                last_weight: hi - last as f32,
                tilt_db: TILT_DB_PER_OCTAVE * ((e[0] * e[1]).sqrt() / 1000.0).log2(),
            };
        }
    }
}

#[cfg(test)]
#[path = "spectrum_tests.rs"]
mod tests;
