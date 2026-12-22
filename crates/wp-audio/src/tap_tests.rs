// Tests for the ring between the output callback and the bars.

use super::*;

use std::sync::Arc;
use std::thread;
use std::time::Instant;

const RATE: u32 = 48_000;
const SECOND: u64 = 1_000_000_000;

fn tap() -> (Tap, TapWriter) {
    let t = Tap::new();
    t.set_on(true);
    (t, TapWriter::default())
}

/// Stereo frames whose mean is `from`, `from + 1`, …
fn ramp(from: usize, frames: usize) -> Vec<f32> {
    (from..from + frames)
        .flat_map(|i| [i as f32 - 3.0, i as f32 + 3.0])
        .collect()
}

fn read(t: &Tap, now_ns: u64, len: usize) -> Option<Vec<f32>> {
    let mut out = vec![9.0; len];
    let live = t.read(now_ns, RATE, &mut out);
    if !live {
        assert!(out.iter().all(|&v| v == 0.0));
    }
    live.then_some(out)
}

#[test]
fn off_is_silent_and_holds_no_memory() {
    let t = Tap::new();
    TapWriter::default().write(&t, &ramp(1, 100), RATE, None);
    assert!(t.ring.get().is_none());
    assert_eq!(read(&t, 0, 64), None);
    let (t, mut w) = tap();
    assert_eq!(read(&t, 0, 64), None, "nothing written yet");
    w.write(&t, &ramp(1, 100), RATE, None);
    assert!(read(&t, 0, 64).is_some());
    t.set_on(false);
    assert_eq!(read(&t, 0, 64), None);
}

#[test]
fn without_a_clock_the_newest_samples_are_heard() {
    let (t, mut w) = tap();
    w.write(&t, &ramp(1, 30), RATE, None);
    let v = read(&t, 0, 40).unwrap();
    assert!(
        v[..10].iter().all(|&x| x == 0.0),
        "nothing before the start"
    );
    assert_eq!(
        v[10..],
        ramp(1, 30)
            .chunks(2)
            .map(|f| f[0] + 3.0)
            .collect::<Vec<_>>()
    );
    // Many times round the ring.
    let mut n = 31;
    for frames in [1, 0, 479, 4800, 12_345].iter().cycle().take(100) {
        w.write(&t, &ramp(n, *frames), RATE, None);
        n += frames;
        let v = read(&t, 0, 16).unwrap();
        assert!(v.iter().rev().zip(1..).all(|(&x, i)| x == (n - i) as f32));
    }
}

#[test]
fn the_window_is_centred_on_what_is_heard() {
    let (t, mut w) = tap();
    // A callback at 1 s writes samples 0.. of which the first is heard
    // 80 ms later; the next one 50 ms after it.
    w.set_ahead(SECOND, Duration::from_millis(80));
    w.write(&t, &ramp(0, 4800), RATE, Some(SECOND));
    let ms = |ms: u64| SECOND + ms * 1_000_000;
    let centre = |now| read(&t, now, 1000).map(|v| v[500]);
    // Not heard yet: nothing, or the first half of the window.
    assert_eq!(read(&t, ms(0), 1000), None);
    assert_eq!(centre(ms(80)), Some(0.0));
    assert_eq!(centre(ms(90)), Some(480.0));
    assert_eq!(centre(ms(130)), Some(2400.0));
    // Less than half a window ahead: the newest samples.
    let v = read(&t, ms(175), 1000).unwrap();
    assert_eq!(v[999], 4799.0);
    // All heard and a little more: still those, whole. Then silence.
    let v = read(&t, ms(185), 1000).unwrap();
    assert_eq!((v[0], v[999]), (3800.0, 4799.0));
    assert_eq!(read(&t, ms(210), 1000), None);
    assert_eq!(read(&t, ms(100_000), 1000), None);
}

/// The device says less than its real delay and a callback comes late: the
/// window must not end in the middle, or a pure tone would raise all bars.
#[test]
fn a_late_callback_does_not_make_the_bars_jump() {
    let (t, mut w) = tap();
    let mut bars = crate::spectrum::Spectrum::new(20);
    let tone: Vec<f32> = (0..9600)
        .flat_map(|i| [(i as f32 * 0.02).sin() * 0.5; 2]) // 153 Hz
        .collect();
    w.set_ahead(SECOND, Duration::ZERO);
    w.write(&t, &tone, RATE, Some(SECOND));
    let mut out = vec![0.0; 2048];
    for ms in (60..=300).step_by(5) {
        let live = t.read(SECOND + ms * 1_000_000, RATE, &mut out);
        assert_eq!(live, ms <= 221, "{ms} ms"); // 200 ms and half a window
        bars.update(if live { &out } else { &[] }, RATE as f32, 0.005);
        let highest = bars.levels()[9..].iter().fold(0f32, |m, &l| m.max(l));
        assert!(highest < 0.05, "{highest} far above the tone at {ms} ms");
    }
}

#[test]
fn a_backend_that_does_not_tell_gets_a_fixed_delay() {
    let (t, mut w) = tap();
    w.write(&t, &ramp(0, 4800), RATE, Some(SECOND));
    let v = read(&t, SECOND + 60_000_000, 100).unwrap();
    assert_eq!(v[50], 480.0); // 60 - 50 ms
}

#[test]
fn several_renders_for_one_device_period_follow_on() {
    let (t, mut w) = tap();
    w.set_ahead(SECOND, Duration::from_millis(20));
    for i in 0..4 {
        w.write(&t, &ramp(i * 480, 480), RATE, Some(SECOND + i as u64));
    }
    let v = read(&t, SECOND + 50_000_000, 100).unwrap();
    assert!((v[50] - 1440.0).abs() <= 1.0, "{}", v[50]);
}

#[test]
fn a_new_stream_does_not_show_the_end_of_the_old_one() {
    let (t, mut w) = tap();
    w.write(&t, &ramp(1, 1000), RATE, None);
    w.interrupt();
    w.write(&t, &ramp(5001, 10), RATE, None);
    let v = read(&t, 0, 20).unwrap();
    assert!(v[..10].iter().all(|&x| x == 0.0));
    assert_eq!((v[10], v[19]), (5001.0, 5010.0));
}

#[test]
fn high_rates_are_brought_down() {
    assert_eq!(tap_rate(44_100), 44_100.0);
    assert_eq!(tap_rate(48_000), 48_000.0);
    assert_eq!(tap_rate(88_200), 44_100.0);
    assert_eq!(tap_rate(96_000), 48_000.0);
    assert_eq!(tap_rate(192_000), 48_000.0);
    assert_eq!(tap_rate(8_000), 8_000.0);
    for rate in (1_000..=768_000).step_by(1_000) {
        let r = tap_rate(rate);
        assert!(rate < 36_000 || (36_000.0..72_000.0).contains(&r), "{rate}");
    }
    let (t, mut w) = tap();
    // Odd callbacks: the frames of one sample come from two of them.
    let all = ramp(0, 4000);
    for part in all.chunks(2 * 333) {
        w.write(&t, part, 192_000, None);
    }
    let mut v = vec![0.0; 100];
    assert!(t.read(0, 192_000, &mut v));
    assert!(v
        .iter()
        .rev()
        .zip(1..)
        .all(|(&x, i)| x == 4000.0 - 4.0 * i as f32 + 1.5));
    // Written at another rate than the output has now: silence.
    assert!(!t.read(0, 48_000, &mut v));
}

#[test]
fn extreme_lengths_and_delays_are_harmless() {
    let (t, mut w) = tap();
    w.set_ahead(SECOND, Duration::MAX);
    w.write(&t, &ramp(0, 100), RATE, Some(SECOND));
    assert_eq!(read(&t, SECOND, 64), None);
    // A callback longer than the ring keeps its end, at the right time.
    w.interrupt();
    w.set_ahead(SECOND, Duration::ZERO);
    w.write(&t, &ramp(0, 3 * CAPACITY), RATE, Some(SECOND));
    let now = SECOND + (3 * CAPACITY as u64 - 1000) * SECOND / 48_000;
    let v = read(&t, now, 100).unwrap();
    assert!((v[50] - (3 * CAPACITY - 1000) as f32).abs() <= 1.0);
    // A device further behind than the ring reaches: its oldest samples.
    w.interrupt();
    let mut n = 0;
    for i in 0..100u64 {
        let now = SECOND + i * 10_000_000;
        w.set_ahead(now, Duration::from_millis(900));
        w.write(&t, &ramp(n, 480), RATE, Some(now));
        n += 480;
    }
    let v = read(&t, 2 * SECOND, 100).unwrap();
    assert_eq!(v[0], (n as i64 - USABLE) as f32);
    assert!(t.read(0, RATE, &mut []) || t.window(0, RATE, &mut []).is_none());
}

/// One thread writes as fast as it can, others read: every window must be
/// a run of consecutive samples that end at or before what was written.
#[test]
fn windows_are_never_torn() {
    let (t, mut w) = tap();
    let t = Arc::new(t);
    // Whole numbers below 2^24 are exact in f32.
    const WRAP: usize = 1 << 22;
    let until = Instant::now() + Duration::from_millis(if cfg!(miri) { 1 } else { 600 });
    let readers: Vec<_> = (0..3)
        .map(|_| {
            let t = Arc::clone(&t);
            thread::spawn(move || {
                let mut out = vec![0.0; 2048];
                let mut good = 0u32;
                let mut newest = 0;
                while Instant::now() < until {
                    let before = t.head.load(Ordering::Acquire) as usize;
                    if !t.read(0, RATE, &mut out) {
                        continue;
                    }
                    if before < out.len() {
                        continue; // zeros before the start
                    }
                    let first = out[0] as usize;
                    for (i, &v) in out.iter().enumerate() {
                        assert_eq!(v, ((first + i) % WRAP) as f32, "sample {i} of {first}…");
                    }
                    // Not older than what was complete before the call.
                    let end = (first + out.len()) % WRAP;
                    let after = t.head.load(Ordering::Acquire) as usize;
                    let age = (after % WRAP + WRAP - end) % WRAP;
                    assert!(age <= after - before, "{age} old, {before}..{after}");
                    newest = newest.max(after);
                    good += 1;
                }
                (good, newest)
            })
        })
        .collect();
    let mut n = 0;
    let mut buf = Vec::new();
    while Instant::now() < until {
        // Up to a third of the ring at once, to provoke laps.
        let frames = [480, 1, 4800, 10_000][n % 4];
        buf.clear();
        buf.extend((n..n + frames).flat_map(|i| [(i % WRAP) as f32; 2]));
        w.write(&t, &buf, RATE, None);
        n += frames;
    }
    for r in readers {
        let (good, newest) = r.join().unwrap();
        assert!(good > 100, "only {good} windows");
        assert!(newest > CAPACITY * 3);
    }
}

/// Run with `cargo test --release -p wp-audio cost_of -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark"]
fn cost_of_the_tap() {
    const N: u32 = 20_000;
    for (rate, frames) in [(48_000, 2400), (192_000, 9600)] {
        let (t, mut w) = tap();
        let buf = vec![0.1f32; 2 * frames];
        let start = Instant::now();
        for i in 0..N {
            w.set_ahead(u64::from(i), Duration::ZERO);
            w.write(&t, std::hint::black_box(&buf), rate, Some(u64::from(i)));
        }
        let write = start.elapsed() / N;
        let mut out = vec![0.0; 2048];
        let start = Instant::now();
        for _ in 0..N {
            t.read(u64::from(N), rate, std::hint::black_box(&mut out));
        }
        println!(
            "{rate} Hz: {write:?} per 50 ms callback of {frames} frames; {:?} per read of 2048",
            start.elapsed() / N
        );
    }
}
