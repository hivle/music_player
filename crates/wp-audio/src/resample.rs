//! Streaming conversion of decoded audio to the output format: any sample
//! rate and channel count in, interleaved `f32` stereo at the device rate
//! out.
//!
//! # Channels
//!
//! Mono goes to both channels unchanged. Stereo passes through. Three to
//! eight channels are taken in the WAVE / FLAC / symphonia order for their
//! count (3: L R C, 4: L R BL BR, 5: L R C BL BR, 6: 5.1, 7: 6.1 with a back
//! centre, 8: 7.1) and downmixed with the ITU-R BS.775 weights: centre and
//! surrounds at -3 dB into their side(s), back centre at -6 dB into both, LFE
//! dropped. Each output row is normalised so that a full-scale input can
//! never clip. Channels beyond the eighth are ignored.
//!
//! # Sample rate
//!
//! Equal rates are an exact pass-through: no buffering, no delay, and stereo
//! input comes out bit-identical. Otherwise rubato's synchronous FFT
//! resampler ([`rubato::Fft`]) converts in blocks of about 1024 input
//! frames. For a fixed rate pair (the only case in a player: file rate to
//! device rate) it is the best quality per CPU cycle rubato offers: it
//! filters with a ~1000-tap windowed sinc (BlackmanHarris2) in the frequency
//! domain, so the passband reaches ~98.7 % of the lower Nyquist frequency
//! (about 21.8 kHz for 44.1 to 48 kHz) with a stopband far below 16-bit
//! noise, at O(log n) work per sample instead of the O(taps) of a
//! time-domain sinc: 10 to 14 ns per stereo output frame for 44.1 to 48 kHz
//! in a release build (under 0.07 % of one core at 48 kHz), against 110 to
//! 200 ns for rubato's asynchronous sinc resampler at comparable quality
//! (measured by the ignored `bench_44k_to_48k` test). The block
//! latency (~13 ms) does not matter for playback and is removed here; the
//! block holds an even number of the rate pair's minimal blocks so the
//! removal is exact. Rate pairs whose FFT blocks would be very large (rates
//! with a tiny common divisor, such as 44 101 Hz, or a large upsampling
//! ratio such as 8 kHz to 768 kHz) use the asynchronous sinc resampler
//! instead, aligned to within one frame. Ratios beyond 1024 either way (no
//! real file; a damaged header) are refused rather than allocate huge
//! buffers.
//!
//! The output does not depend on how the input is split into calls, and
//! [`Converter::flush`] delivers exactly `round(input frames * out rate /
//! in rate)` frames in total: nothing lost at the end, no padding invented.
//!
//! Resampled input is made safe first: NaN is converted as silence and
//! values beyond ±10⁶ (infinities included) are clamped, because the FFT
//! cannot transform them.
//!
//! All buffers are allocated when the converter is created; processing
//! never allocates.

use std::fmt;

use rubato::audioadapter_buffers::direct::SequentialSlice;
use rubato::{
    Async, Fft, FixedAsync, FixedSync, Indexing, Resampler, SincInterpolationParameters,
    SincInterpolationType, WindowFunction,
};

/// Channels of the converter's output (interleaved stereo).
pub const OUT_CHANNELS: usize = 2;

/// Input frames per resampler block (rounded up to what the rate pair
/// allows).
const BLOCK_FRAMES: usize = 1024;

/// Largest FFT block (input frames) before switching to the sinc resampler.
const MAX_FFT_BLOCK: usize = 8192;

/// Largest FFT output block (frames) before switching to the sinc
/// resampler. Large upsampling ratios with a tiny common divisor (8 kHz to
/// 768 kHz) would otherwise need very long transforms.
const MAX_FFT_OUT_BLOCK: usize = 65_536;

/// Largest input sample magnitude fed to the resampler (far beyond any
/// real signal, far below what overflows its transforms).
const MAX_INPUT: f32 = 1e6;

/// Largest conversion ratio, either way. Real conversions stay far below
/// (768 kHz from 1 kHz is 768); a damaged file can declare any rate, and
/// the resampler's buffers grow with the ratio.
const MAX_RATIO: u32 = 1024;

/// Why a converter could not be created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConverterError {
    /// A sample rate or the channel count is zero.
    InvalidFormat,
    /// The resampler rejected the rate pair.
    Unsupported,
}

impl fmt::Display for ConverterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConverterError::InvalidFormat => f.write_str("invalid sample rate or channel count"),
            ConverterError::Unsupported => f.write_str("unsupported sample-rate conversion"),
        }
    }
}

impl std::error::Error for ConverterError {}

/// Channel mapping to stereo (also what the loudness meter hears).
#[derive(Debug, Clone)]
pub(crate) enum Mix {
    Mono,
    Stereo,
    /// (left gain, right gain) per input channel, normalised.
    Matrix(Vec<(f32, f32)>),
}

impl Mix {
    pub(crate) fn new(channels: usize) -> Self {
        const C: f32 = std::f32::consts::FRAC_1_SQRT_2; // -3 dB
        const H: f32 = 0.5; // -6 dB
        let layout: &[(f32, f32)] = match channels {
            1 => return Mix::Mono,
            2 => return Mix::Stereo,
            3 => &[(1.0, 0.0), (0.0, 1.0), (C, C)],
            4 => &[(1.0, 0.0), (0.0, 1.0), (C, 0.0), (0.0, C)],
            5 => &[(1.0, 0.0), (0.0, 1.0), (C, C), (C, 0.0), (0.0, C)],
            6 => &[
                (1.0, 0.0),
                (0.0, 1.0),
                (C, C),
                (0.0, 0.0),
                (C, 0.0),
                (0.0, C),
            ],
            7 => &[
                (1.0, 0.0),
                (0.0, 1.0),
                (C, C),
                (0.0, 0.0),
                (H, H),
                (C, 0.0),
                (0.0, C),
            ],
            _ => &[
                (1.0, 0.0),
                (0.0, 1.0),
                (C, C),
                (0.0, 0.0),
                (C, 0.0),
                (0.0, C),
                (C, 0.0),
                (0.0, C),
            ],
        };
        let mut gains = vec![(0.0f32, 0.0f32); channels];
        gains[..layout.len()].copy_from_slice(layout);
        let sum_l: f32 = gains.iter().map(|g| g.0).sum();
        let sum_r: f32 = gains.iter().map(|g| g.1).sum();
        for g in &mut gains {
            g.0 /= sum_l;
            g.1 /= sum_r;
        }
        Mix::Matrix(gains)
    }

    /// Maps one interleaved input frame to (left, right).
    #[inline]
    fn frame(&self, x: &[f32]) -> (f32, f32) {
        match self {
            Mix::Mono => (x[0], x[0]),
            Mix::Stereo => (x[0], x[1]),
            Mix::Matrix(g) => x
                .iter()
                .zip(g)
                .fold((0.0, 0.0), |(l, r), (v, g)| (l + v * g.0, r + v * g.1)),
        }
    }

    /// Mixes interleaved `input` (`ch` channels) into interleaved stereo.
    pub(crate) fn interleaved(&self, input: &[f32], ch: usize, out: &mut [f32]) {
        match self {
            Mix::Stereo => out.copy_from_slice(input),
            Mix::Mono => {
                for (o, &v) in out.chunks_exact_mut(2).zip(input) {
                    o[0] = v;
                    o[1] = v;
                }
            }
            Mix::Matrix(_) => {
                for (o, x) in out.chunks_exact_mut(2).zip(input.chunks_exact(ch)) {
                    (o[0], o[1]) = self.frame(x);
                }
            }
        }
    }

    /// Mixes interleaved `input` into the planar halves `left` / `right`
    /// (the resampler's input). NaN becomes silence and huge values (the
    /// infinities included) are clamped to ±[`MAX_INPUT`]: rubato's FFT
    /// panics on non-finite data, and sums of values near `f32::MAX`
    /// overflow inside the transform.
    fn planar(&self, input: &[f32], ch: usize, left: &mut [f32], right: &mut [f32]) {
        let finite = |v: f32| {
            if v.is_nan() {
                0.0
            } else {
                v.clamp(-MAX_INPUT, MAX_INPUT)
            }
        };
        for ((x, l), r) in input.chunks_exact(ch).zip(left).zip(right) {
            let (a, b) = self.frame(x);
            (*l, *r) = (finite(a), finite(b));
        }
    }
}

/// Resampling state (absent for a pass-through converter).
struct Resampling {
    resampler: Box<dyn Resampler<f32>>,
    /// Planar stereo input block: left in `[0, acc_cap)`, right after it.
    acc: Vec<f32>,
    acc_cap: usize,
    acc_len: usize,
    /// Planar stereo output of the last block, readable in `[start, end)`.
    out: Vec<f32>,
    out_cap: usize,
    out_start: usize,
    out_end: usize,
    /// Leading output frames still to drop (the resampler's delay).
    delay_left: usize,
    /// Input frames taken since the last reset.
    in_total: u64,
    /// Output frames made available (after the delay) since the last reset.
    produced: u64,
    /// `flush` has started: input is complete.
    flushing: bool,
}

impl Resampling {
    fn new(in_rate: u32, out_rate: u32) -> Result<Self, ConverterError> {
        if in_rate / out_rate > MAX_RATIO || out_rate / in_rate > MAX_RATIO {
            return Err(ConverterError::Unsupported);
        }
        let (inr, outr) = (in_rate as usize, out_rate as usize);
        let g = gcd(inr, outr);
        let min_block = inr / g;
        // An even number of minimal blocks puts the filter's centre on an
        // output frame, so dropping the delay aligns output and input
        // exactly (an odd count would leave a fraction of a frame).
        let k = BLOCK_FRAMES.div_ceil(min_block);
        let k = k + (k & 1);
        let fft = min_block <= MAX_FFT_BLOCK && k * (outr / g) <= MAX_FFT_OUT_BLOCK;
        let resampler: Box<dyn Resampler<f32>> = if fft {
            Box::new(
                Fft::<f32>::new_custom(
                    inr,
                    outr,
                    k * min_block,
                    1,
                    OUT_CHANNELS,
                    WindowFunction::BlackmanHarris2,
                    FixedSync::Both,
                )
                .map_err(|_| ConverterError::Unsupported)?,
            )
        } else {
            let params = SincInterpolationParameters::new(256, WindowFunction::BlackmanHarris2)
                .oversampling_factor(256)
                .interpolation(SincInterpolationType::Cubic);
            Box::new(
                Async::<f32>::new_sinc(
                    f64::from(out_rate) / f64::from(in_rate),
                    1.0,
                    &params,
                    BLOCK_FRAMES,
                    OUT_CHANNELS,
                    FixedAsync::Input,
                )
                .map_err(|_| ConverterError::Unsupported)?,
            )
        };
        let acc_cap = resampler.input_frames_max();
        let out_cap = resampler.output_frames_max();
        let delay = resampler.output_delay();
        Ok(Resampling {
            resampler,
            acc: vec![0.0; acc_cap * OUT_CHANNELS],
            acc_cap,
            acc_len: 0,
            out: vec![0.0; out_cap * OUT_CHANNELS],
            out_cap,
            out_start: 0,
            out_end: 0,
            delay_left: delay,
            in_total: 0,
            produced: 0,
            flushing: false,
        })
    }

    fn reset(&mut self) {
        self.resampler.reset();
        self.acc_len = 0;
        self.out_start = 0;
        self.out_end = 0;
        self.delay_left = self.resampler.output_delay();
        self.in_total = 0;
        self.produced = 0;
        self.flushing = false;
    }

    /// Resamples the input block (zero-padded after `valid` frames when
    /// given). Returns false if the resampler failed.
    fn run_block(&mut self, valid: Option<usize>) -> bool {
        let idx = Indexing {
            input_offset: 0,
            output_offset: 0,
            partial_len: valid,
            active_channels_mask: None,
        };
        let Ok(input) = SequentialSlice::new(&self.acc[..], OUT_CHANNELS, self.acc_cap) else {
            return false;
        };
        let Ok(mut output) =
            SequentialSlice::new_mut(&mut self.out[..], OUT_CHANNELS, self.out_cap)
        else {
            return false;
        };
        let Ok((_, n)) = self
            .resampler
            .process_into_buffer(&input, &mut output, Some(&idx))
        else {
            return false;
        };
        self.acc_len = 0;
        let drop = self.delay_left.min(n);
        self.delay_left -= drop;
        self.out_start = drop;
        self.out_end = n;
        self.produced += (n - drop) as u64;
        true
    }

    /// Copies pending output to interleaved `out`; returns frames copied.
    fn drain(&mut self, out: &mut [f32]) -> usize {
        let n = (self.out_end - self.out_start).min(out.len() / OUT_CHANNELS);
        let (left, right) = self.out.split_at(self.out_cap);
        let range = self.out_start..self.out_start + n;
        for ((o, &l), &r) in out
            .chunks_exact_mut(OUT_CHANNELS)
            .zip(&left[range.clone()])
            .zip(&right[range])
        {
            o[0] = l;
            o[1] = r;
        }
        self.out_start += n;
        n
    }
}

fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// A streaming converter from (`in_rate`, `in_channels`) to (`out_rate`,
/// stereo), interleaved `f32` on both sides. See the module documentation
/// for the channel mapping and the resampler.
///
/// Feed input with [`process`](Converter::process) as it is decoded; at the
/// end of the stream call [`flush`](Converter::flush) until it returns 0.
/// Call [`reset`](Converter::reset) after a seek. For gapless playback keep
/// the converter (do not reset or flush) when the next track has the same
/// format: the output then continues seamlessly.
pub struct Converter {
    in_rate: u32,
    in_channels: usize,
    out_rate: u32,
    mix: Mix,
    resampling: Option<Box<Resampling>>,
}

impl fmt::Debug for Converter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Converter")
            .field("in_rate", &self.in_rate)
            .field("in_channels", &self.in_channels)
            .field("out_rate", &self.out_rate)
            .field("passthrough", &self.is_passthrough())
            .finish()
    }
}

impl Converter {
    /// Creates a converter. All memory it needs is allocated here.
    pub fn new(in_rate: u32, in_channels: u32, out_rate: u32) -> Result<Self, ConverterError> {
        if in_rate == 0 || out_rate == 0 || in_channels == 0 {
            return Err(ConverterError::InvalidFormat);
        }
        let in_channels = in_channels as usize;
        let resampling = if in_rate == out_rate {
            None
        } else {
            Some(Box::new(Resampling::new(in_rate, out_rate)?))
        };
        Ok(Converter {
            in_rate,
            in_channels,
            out_rate,
            mix: Mix::new(in_channels),
            resampling,
        })
    }

    /// Input sample rate.
    pub fn in_rate(&self) -> u32 {
        self.in_rate
    }

    /// Input channels per frame.
    pub fn in_channels(&self) -> u32 {
        self.in_channels as u32
    }

    /// Output sample rate.
    pub fn out_rate(&self) -> u32 {
        self.out_rate
    }

    /// True if this converter was made for exactly this format.
    pub fn matches(&self, in_rate: u32, in_channels: u32, out_rate: u32) -> bool {
        self.in_rate == in_rate
            && self.in_channels as u32 == in_channels
            && self.out_rate == out_rate
    }

    /// True when the rates are equal: frames are only channel-mapped, one
    /// output frame per input frame, with nothing buffered.
    pub fn is_passthrough(&self) -> bool {
        self.resampling.is_none()
    }

    /// Converts interleaved `input` into interleaved stereo `output`.
    ///
    /// Returns `(input frames consumed, output frames written)`. Consumes as
    /// much input as fits the output space; input that was not consumed must
    /// be passed again. Whole frames only: a partial trailing frame in
    /// either slice is ignored. After [`flush`](Converter::flush) the next
    /// call starts a new stream (as after [`reset`](Converter::reset)).
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) -> (usize, usize) {
        let ch = self.in_channels;
        let in_frames = input.len() / ch;
        let out_frames = output.len() / OUT_CHANNELS;
        let Some(rs) = self.resampling.as_deref_mut() else {
            let n = in_frames.min(out_frames);
            self.mix
                .interleaved(&input[..n * ch], ch, &mut output[..n * OUT_CHANNELS]);
            return (n, n);
        };
        if rs.flushing {
            rs.reset();
        }
        let (mut consumed, mut written) = (0usize, 0usize);
        loop {
            if rs.out_start < rs.out_end {
                written += rs.drain(&mut output[written * OUT_CHANNELS..out_frames * OUT_CHANNELS]);
                if written == out_frames {
                    break;
                }
                continue;
            }
            if written == out_frames {
                break;
            }
            let need = rs.resampler.input_frames_next();
            if rs.acc_len >= need {
                if !rs.run_block(None) {
                    break;
                }
                continue;
            }
            if consumed == in_frames {
                break;
            }
            let k = (need - rs.acc_len).min(in_frames - consumed);
            let (left, right) = rs.acc.split_at_mut(rs.acc_cap);
            let at = rs.acc_len;
            self.mix.planar(
                &input[consumed * ch..(consumed + k) * ch],
                ch,
                &mut left[at..at + k],
                &mut right[at..at + k],
            );
            rs.acc_len += k;
            rs.in_total += k as u64;
            consumed += k;
        }
        (consumed, written)
    }

    /// Ends the stream: writes the converter's remaining output to
    /// `output` and returns the frames written. Call until it returns 0.
    /// The total output of the stream is then exactly
    /// `round(input frames * out_rate / in_rate)`. A pass-through converter
    /// holds nothing and returns 0.
    pub fn flush(&mut self, output: &mut [f32]) -> usize {
        let out_frames = output.len() / OUT_CHANNELS;
        let Some(rs) = self.resampling.as_deref_mut() else {
            return 0;
        };
        let target = (u128::from(rs.in_total) * u128::from(self.out_rate)
            + u128::from(self.in_rate / 2))
            / u128::from(self.in_rate);
        let target = u64::try_from(target).unwrap_or(u64::MAX);
        rs.flushing = true;
        let mut written = 0usize;
        // Bound the zero-padded blocks so a misbehaving resampler cannot
        // loop forever.
        let mut guard = 0u32;
        while written < out_frames {
            if rs.out_start < rs.out_end {
                written += rs.drain(&mut output[written * OUT_CHANNELS..out_frames * OUT_CHANNELS]);
                continue;
            }
            // Everything made so far is out; is more owed?
            if rs.produced >= target || guard > 64 {
                break;
            }
            guard += 1;
            let valid = rs.acc_len;
            if !rs.run_block(Some(valid)) {
                break;
            }
            // Drop what lies beyond the end of the input.
            if rs.produced > target {
                let extra = (rs.produced - target) as usize;
                let extra = extra.min(rs.out_end - rs.out_start);
                rs.out_end -= extra;
                rs.produced -= extra as u64;
            }
        }
        written
    }

    /// Forgets all buffered input and resampler history (after a seek, or
    /// to start a new stream). Keeps the allocations.
    pub fn reset(&mut self) {
        if let Some(rs) = self.resampling.as_deref_mut() {
            rs.reset();
        }
    }
}

#[cfg(test)]
#[path = "resample_tests.rs"]
mod tests;
