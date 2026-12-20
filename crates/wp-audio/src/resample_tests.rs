//! Tests for the stereo converter (the C++ engine's `ma_data_converter`
//! use; rubato replaces miniaudio's linear resampler).

use super::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::f64::consts::PI;

// -- allocation counting (per thread, so parallel tests do not interfere) --

struct CountingAlloc;

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
    /// Bytes requested (allocations and reallocations).
    static BYTES: Cell<usize> = const { Cell::new(0) };
}

fn count(bytes: usize) {
    let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
    let _ = BYTES.try_with(|c| c.set(c.get() + bytes));
}

// SAFETY: forwards to the system allocator unchanged; only counts calls.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count(new_size);
        // SAFETY: same contract as the caller's.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn allocations() -> usize {
    ALLOCS.with(|c| c.get())
}

fn allocated_bytes() -> usize {
    BYTES.with(|c| c.get())
}

// -- helpers ----------------------------------------------------------------

/// Interleaved sine: channel `c` has frequency `freqs[c]`.
fn sine(rate: u32, freqs: &[f64], amp: f64, frames: usize) -> Vec<f32> {
    let mut v = Vec::with_capacity(frames * freqs.len());
    for i in 0..frames {
        for f in freqs {
            v.push((amp * (2.0 * PI * f * i as f64 / f64::from(rate)).sin()) as f32);
        }
    }
    v
}

/// Converts a whole stream, feeding `in_chunk` frames and offering
/// `out_chunk` frames of output space per call, then flushes.
fn convert(c: &mut Converter, input: &[f32], in_chunk: usize, out_chunk: usize) -> Vec<f32> {
    let ch = c.in_channels() as usize;
    let mut out = Vec::new();
    let mut buf = vec![0f32; out_chunk * 2];
    let mut pos = 0;
    let frames = input.len() / ch;
    while pos < frames {
        let end = (pos + in_chunk).min(frames);
        let (used, made) = c.process(&input[pos * ch..end * ch], &mut buf);
        out.extend_from_slice(&buf[..made * 2]);
        pos += used;
        assert!(used > 0 || made > 0, "converter stalled");
    }
    loop {
        let n = c.flush(&mut buf);
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n * 2]);
    }
    out
}

fn expected_len(frames: usize, in_rate: u32, out_rate: u32) -> usize {
    ((frames as u64 * u64::from(out_rate) + u64::from(in_rate / 2)) / u64::from(in_rate)) as usize
}

/// Max deviation of channel `c` from an ideal sine over `range` frames.
fn sine_error(
    out: &[f32],
    c: usize,
    rate: u32,
    f: f64,
    amp: f64,
    range: std::ops::Range<usize>,
) -> f64 {
    range
        .map(|i| {
            let want = amp * (2.0 * PI * f * i as f64 / f64::from(rate)).sin();
            (f64::from(out[i * 2 + c]) - want).abs()
        })
        .fold(0.0, f64::max)
}

/// The time offset (in output frames, to 0.01) that best aligns channel `c`
/// with the ideal sine, and the remaining max error.
fn fit_offset(
    out: &[f32],
    c: usize,
    rate: u32,
    f: f64,
    amp: f64,
    range: std::ops::Range<usize>,
) -> (f64, f64) {
    let err = |d: f64| {
        range
            .clone()
            .map(|i| {
                let want = amp * (2.0 * PI * f * (i as f64 - d) / f64::from(rate)).sin();
                (f64::from(out[i * 2 + c]) - want).abs()
            })
            .fold(0.0, f64::max)
    };
    (-100..=100)
        .map(|k| f64::from(k) / 100.0)
        .map(|d| (d, err(d)))
        .fold((0.0, f64::MAX), |a, b| if b.1 < a.1 { b } else { a })
}

/// Amplitude of frequency `f` in channel `c` (single-bin DFT).
fn level(out: &[f32], c: usize, rate: u32, f: f64, range: std::ops::Range<usize>) -> f64 {
    let n = range.len() as f64;
    let (mut re, mut im) = (0.0, 0.0);
    for i in range {
        let w = 2.0 * PI * f * i as f64 / f64::from(rate);
        re += f64::from(out[i * 2 + c]) * w.cos();
        im += f64::from(out[i * 2 + c]) * w.sin();
    }
    2.0 * (re * re + im * im).sqrt() / n
}

// -- tests --------------------------------------------------------------------

#[test]
fn invalid_formats_are_rejected() {
    assert_eq!(
        Converter::new(0, 2, 48000).err(),
        Some(ConverterError::InvalidFormat)
    );
    assert_eq!(
        Converter::new(44100, 0, 48000).err(),
        Some(ConverterError::InvalidFormat)
    );
    assert_eq!(
        Converter::new(44100, 2, 0).err(),
        Some(ConverterError::InvalidFormat)
    );
    assert!(!ConverterError::Unsupported.to_string().is_empty());
}

#[test]
fn passthrough_is_bit_exact() {
    let mut c = Converter::new(48000, 2, 48000).unwrap();
    assert!(c.is_passthrough());
    assert!(c.matches(48000, 2, 48000));
    assert!(!c.matches(44100, 2, 48000));
    let input: Vec<f32> = (0..2000)
        .map(|i| ((i * 7919) % 2001) as f32 / 1000.0 - 1.0)
        .collect();
    let out = convert(&mut c, &input, 333, 128);
    assert_eq!(out.len(), input.len());
    assert!(out
        .iter()
        .zip(&input)
        .all(|(a, b)| a.to_bits() == b.to_bits()));
    // Output space limits what is consumed.
    let mut small = [0f32; 20];
    assert_eq!(c.process(&input, &mut small), (10, 10));
    assert_eq!(c.flush(&mut small), 0);
}

#[test]
fn mono_goes_to_both_channels() {
    let mut c = Converter::new(44100, 1, 44100).unwrap();
    let input = [0.5f32, -0.25, 1.0];
    let mut out = [0f32; 8];
    assert_eq!(c.process(&input, &mut out), (3, 3));
    assert_eq!(&out[..6], &[0.5, 0.5, -0.25, -0.25, 1.0, 1.0]);
    // Resampled mono too.
    let mut r = Converter::new(22050, 1, 44100).unwrap();
    let out = convert(&mut r, &sine(22050, &[440.0], 0.5, 22050), 1000, 1000);
    let mid = 10000..30000;
    assert!((level(&out, 0, 44100, 440.0, mid.clone()) - 0.5).abs() < 0.005);
    assert!(out.chunks_exact(2).all(|f| f[0] == f[1]));
}

#[test]
fn surround_downmix() {
    // 5.1: L R C LFE BL BR. A centre-only signal lands in the middle, an
    // LFE-only signal is dropped, a left-surround signal stays left.
    let mut c = Converter::new(48000, 6, 48000).unwrap();
    let mut out = [0f32; 6];
    let frames = [
        [0.0, 0.0, 1.0, 0.0, 0.0, 0.0f32],
        [0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
    ]
    .concat();
    assert_eq!(c.process(&frames, &mut out), (3, 3));
    let norm = 1.0 + 2.0 * std::f32::consts::FRAC_1_SQRT_2;
    let c3 = std::f32::consts::FRAC_1_SQRT_2 / norm;
    assert!((out[0] - c3).abs() < 1e-6 && (out[1] - c3).abs() < 1e-6);
    assert_eq!(&out[2..4], &[0.0, 0.0]);
    assert!((out[4] - c3).abs() < 1e-6 && out[5] == 0.0);
    // Full-scale input on every channel never clips, for any count.
    for ch in 1..=10u32 {
        let mut c = Converter::new(44100, ch, 44100).unwrap();
        let input = vec![1.0f32; ch as usize * 4];
        let mut out = [0f32; 8];
        assert_eq!(c.process(&input, &mut out), (4, 4));
        for v in out {
            assert!(v <= 1.0 + 1e-6 && v > 0.0, "{ch} channels: {v}");
        }
        let neg = vec![-1.0f32; ch as usize * 4];
        c.process(&neg, &mut out);
        assert!(out.iter().all(|v| *v >= -1.0 - 1e-6));
    }
}

#[test]
fn sine_keeps_frequency_and_level() {
    for (in_rate, out_rate) in [
        (44100u32, 48000u32),
        (48000, 44100),
        (22050, 48000),
        (96000, 48000),
        (8000, 44100),
        (44100, 96000),
    ] {
        let frames = in_rate as usize; // 1 s
        let input = sine(in_rate, &[1000.0, 3000.0], 0.5, frames);
        let mut c = Converter::new(in_rate, 2, out_rate).unwrap();
        assert!(!c.is_passthrough());
        let out = convert(&mut c, &input, 4096, 4096);
        // Away from the edges (where the abrupt start and stop ring), the
        // output is the same sine at the new rate: same frequency, level
        // and phase (the resampler's delay is compensated).
        let n = out.len() / 2;
        let mid = n / 10..n - n / 10;
        let e0 = sine_error(&out, 0, out_rate, 1000.0, 0.5, mid.clone());
        let e1 = sine_error(&out, 1, out_rate, 3000.0, 0.5, mid.clone());
        assert!(
            e0 < 1e-3 && e1 < 1e-3,
            "{in_rate}->{out_rate}: errors {e0} {e1}"
        );
        let (d, e) = fit_offset(&out, 1, out_rate, 3000.0, 0.5, mid.clone());
        assert!(
            d.abs() <= 0.01 && e < 1e-3,
            "{in_rate}->{out_rate}: offset {d} error {e}"
        );
        let l0 = level(&out, 0, out_rate, 1000.0, mid.clone());
        assert!(
            (l0 - 0.5).abs() < 0.002,
            "{in_rate}->{out_rate}: level {l0}"
        );
        // No leakage of the other channel's tone.
        assert!(level(&out, 0, out_rate, 3000.0, mid) < 1e-3);
    }
}

#[test]
fn output_length_matches_ratio() {
    for (in_rate, out_rate, frames) in [
        (44100u32, 48000u32, 44100usize),
        (44100, 48000, 12345),
        (48000, 44100, 99_999),
        (32000, 48000, 7),
        (96000, 44100, 1),
        (44100, 48000, 0),
        (44101, 48000, 30000), // sinc resampler
    ] {
        let mut c = Converter::new(in_rate, 2, out_rate).unwrap();
        let input = sine(in_rate, &[500.0, 700.0], 0.3, frames);
        let out = convert(&mut c, &input, 1000, 777);
        assert_eq!(
            out.len() / 2,
            expected_len(frames, in_rate, out_rate),
            "{in_rate}->{out_rate}, {frames} frames"
        );
    }
}

#[test]
fn results_do_not_depend_on_chunk_size() {
    let input = sine(44100, &[440.0, 660.0], 0.4, 30000);
    let mut c = Converter::new(44100, 2, 48000).unwrap();
    let reference = convert(&mut c, &input, 30000, 40000);
    for (inc, outc) in [(1, 1), (7, 13), (1029, 1120), (4096, 64), (100, 5000)] {
        let mut c = Converter::new(44100, 2, 48000).unwrap();
        let out = convert(&mut c, &input, inc, outc);
        assert_eq!(out.len(), reference.len(), "chunks {inc}/{outc}");
        assert!(
            out.iter()
                .zip(&reference)
                .all(|(a, b)| a.to_bits() == b.to_bits()),
            "chunks {inc}/{outc}"
        );
    }
}

#[test]
fn flush_delivers_the_tail() {
    // A sine that runs to the very last input frame: the output keeps it
    // to the end (nothing lost), and stops there (nothing invented).
    let input = sine(48000, &[1000.0, 1000.0], 0.5, 4800);
    let mut c = Converter::new(48000, 2, 44100).unwrap();
    let out = convert(&mut c, &input, 512, 512);
    let n = out.len() / 2;
    assert_eq!(n, 4410);
    let tail = n - 600..n - 100;
    assert!(sine_error(&out, 0, 44100, 1000.0, 0.5, tail) < 2e-3);
    // Stream shorter than the resampler's delay.
    let mut c = Converter::new(44100, 2, 48000).unwrap();
    let input = sine(44100, &[1000.0, 1000.0], 0.5, 100);
    let out = convert(&mut c, &input, 100, 1000);
    assert_eq!(out.len() / 2, expected_len(100, 44100, 48000));
    assert!(out.iter().any(|v| v.abs() > 0.1));
    // Flushing again (or with nothing fed) yields nothing more.
    let mut buf = [0f32; 64];
    assert_eq!(c.flush(&mut buf), 0);
    let mut fresh = Converter::new(44100, 2, 48000).unwrap();
    assert_eq!(fresh.flush(&mut buf), 0);
    // A tiny output buffer gets the tail piece by piece.
    let mut c = Converter::new(44100, 2, 48000).unwrap();
    let input = sine(44100, &[1000.0, 1000.0], 0.5, 3000);
    let whole = convert(&mut c, &input, 3000, 4000);
    let mut c = Converter::new(44100, 2, 48000).unwrap();
    let pieces = convert(&mut c, &input, 3000, 3);
    assert_eq!(whole, pieces);
}

#[test]
fn reset_starts_a_new_stream() {
    let a = sine(44100, &[440.0, 660.0], 0.4, 10000);
    let b = sine(44100, &[880.0, 220.0], 0.4, 10000);
    let mut fresh = Converter::new(44100, 2, 48000).unwrap();
    let want = convert(&mut fresh, &b, 4096, 4096);
    // Half of stream A, then a seek: reset, then stream B.
    let mut c = Converter::new(44100, 2, 48000).unwrap();
    let mut buf = vec![0f32; 8192];
    c.process(&a[..10000], &mut buf);
    c.reset();
    assert_eq!(convert(&mut c, &b, 4096, 4096), want);
    // Processing after a flush starts a new stream too.
    assert_eq!(convert(&mut c, &b, 1000, 1000), want);
}

#[test]
fn gapless_streams_join_seamlessly() {
    // Two tracks of the same format through one converter (no reset):
    // identical to converting the joined signal.
    let joined = sine(44100, &[440.0, 660.0], 0.4, 20000);
    let (t1, t2) = joined.split_at(2 * 12345);
    let mut c = Converter::new(44100, 2, 48000).unwrap();
    let mut out = Vec::new();
    let mut buf = vec![0f32; 4096];
    for track in [t1, t2] {
        let mut pos = 0;
        while pos < track.len() / 2 {
            let (used, made) = c.process(&track[pos * 2..], &mut buf);
            out.extend_from_slice(&buf[..made * 2]);
            pos += used;
        }
    }
    loop {
        let n = c.flush(&mut buf);
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n * 2]);
    }
    let mut d = Converter::new(44100, 2, 48000).unwrap();
    assert_eq!(out, convert(&mut d, &joined, 20000, 30000));
}

#[test]
fn odd_rate_uses_sinc_resampler() {
    let input = sine(44101, &[1000.0, 2000.0], 0.5, 44101);
    let mut c = Converter::new(44101, 2, 48000).unwrap();
    let out = convert(&mut c, &input, 4096, 4096);
    let n = out.len() / 2;
    assert_eq!(n, 48000);
    let mid = n / 10..n - n / 10;
    // The sinc resampler's delay is compensated to within one frame.
    let (d, e) = fit_offset(&out, 0, 48000, 1000.0, 0.5, mid.clone());
    assert!(d.abs() <= 1.0 && e < 2e-3, "offset {d} error {e}");
    assert!((level(&out, 1, 48000, 2000.0, mid) - 0.5).abs() < 0.003);
}

/// A file may declare any sample rate. Converting 1 Hz to 48 kHz with the
/// FFT resampler would need blocks of ~49 M frames (gigabytes): ratios far
/// beyond any real conversion are refused, and every rate pair the engine
/// can meet (1 kHz ..= 768 kHz on both sides) stays small and still works.
#[test]
fn extreme_rate_ratios_are_refused_or_stay_small() {
    for (in_rate, out_rate) in [
        (1u32, 48_000u32),
        (48_000, 1),
        (100, 768_000),
        (768_000, 100),
    ] {
        let before = allocated_bytes();
        assert_eq!(
            Converter::new(in_rate, 2, out_rate).err(),
            Some(ConverterError::Unsupported),
            "{in_rate} -> {out_rate}"
        );
        assert!(
            allocated_bytes() - before < 1 << 20,
            "{in_rate} -> {out_rate}"
        );
    }
    for (in_rate, out_rate) in [
        (1000u32, 768_000u32),
        (1013, 768_000), // prime: no common block
        (8000, 768_000),
        (8191, 768_000),
        (11_025, 768_000),
        (768_000, 1000),
        (768_000, 1013),
        (1000, 48_000),
        (705_600, 44_100),
    ] {
        let before = allocated_bytes();
        let mut c = Converter::new(in_rate, 2, out_rate).unwrap();
        let bytes = allocated_bytes() - before;
        assert!(bytes < 32 << 20, "{in_rate} -> {out_rate}: {bytes} bytes");
        let frames = (in_rate / 10) as usize; // 0.1 s
        let input = sine(in_rate, &[100.0, 150.0], 0.3, frames);
        let out = convert(&mut c, &input, 997, 4096);
        assert_eq!(
            out.len() / 2,
            expected_len(frames, in_rate, out_rate),
            "{in_rate} -> {out_rate}"
        );
    }
}

#[test]
fn no_allocation_while_processing() {
    for (in_rate, ch) in [
        (44100u32, 2u32),
        (44100, 6),
        (22050, 1),
        (44101, 2),
        (48000, 2),
    ] {
        let mut c = Converter::new(in_rate, ch, 48000).unwrap();
        let input = vec![0.25f32; 4096 * ch as usize];
        let mut out = vec![0f32; 3000 * 2];
        // Warm up, then measure the steady state.
        c.process(&input, &mut out);
        let before = allocations();
        for _ in 0..50 {
            let mut pos = 0;
            while pos < 4096 {
                let (used, _) = c.process(&input[pos * ch as usize..], &mut out);
                pos += used;
            }
        }
        while c.flush(&mut out) > 0 {}
        c.reset();
        c.process(&input, &mut out);
        assert_eq!(allocations(), before, "{in_rate} Hz, {ch} ch");
    }
}

/// Converts 60 s of stereo and returns the cost in ns per output frame.
fn bench(in_rate: u32, out_rate: u32) -> f64 {
    let seconds = 60usize;
    let n = in_rate as usize;
    let input = sine(in_rate, &[440.0, 660.0], 0.4, n);
    let mut out = vec![0f32; 4096 * 2];
    let mut c = Converter::new(in_rate, 2, out_rate).unwrap();
    let start = std::time::Instant::now();
    let mut made_total = 0usize;
    for _ in 0..seconds {
        let mut pos = 0;
        while pos < n {
            let end = (pos + 4096).min(n);
            let (used, made) = c.process(&input[pos * 2..end * 2], &mut out);
            pos += used;
            made_total += made;
        }
    }
    std::hint::black_box(&out);
    start.elapsed().as_nanos() as f64 / made_total as f64
}

/// Cost of 44.1 kHz to 48 kHz stereo (FFT), and of the sinc fallback for
/// comparison. Run with
/// `cargo test --release -p wp-audio bench_ -- --ignored --nocapture`.
#[test]
#[ignore]
fn bench_44k_to_48k() {
    eprintln!(
        "44.1 kHz -> 48 kHz (FFT): {:.1} ns per output frame",
        bench(44100, 48000)
    );
    eprintln!(
        "44.101 kHz -> 48 kHz (sinc): {:.1} ns per output frame",
        bench(44101, 48000)
    );
    eprintln!(
        "48 kHz -> 48 kHz (pass-through): {:.1} ns per output frame",
        bench(48000, 48000)
    );
}

/// NaN or infinite input must not make the FFT resampler panic (rubato's
/// transform refuses non-finite data); it is converted as silence, and the
/// stream carries on.
#[test]
fn non_finite_input_does_not_break_the_resampler() {
    for in_rate in [44_100u32, 44_101] {
        let mut c = Converter::new(in_rate, 2, 48_000).unwrap();
        let mut input = sine(in_rate, &[440.0, 440.0], 0.5, 20_000);
        input[2 * 5000] = f32::NAN;
        input[2 * 6000 + 1] = f32::INFINITY;
        input[2 * 7000] = f32::NEG_INFINITY;
        let out = convert(&mut c, &input, 1000, 1000);
        assert_eq!(out.len() / 2, expected_len(20_000, in_rate, 48_000));
        assert!(out.iter().all(|v| !v.is_nan()), "{in_rate}");
    }
}
