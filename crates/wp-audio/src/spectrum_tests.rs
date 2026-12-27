// Tests for the analyser behind the bars, on invented sound.

use super::*;

#[path = "../examples/spectrum-view/synth.rs"]
#[allow(dead_code)]
mod synth;
use synth::{acoustic, bass, pink, pop, sine, speech, sweep, wall, white};

const RATES: [f32; 3] = [44_100.0, 48_000.0, 96_000.0];
const DT: f32 = 1.0 / 30.0;

/// Plays `samples` at `fps` and calls `f` after every update.
fn play(s: &mut Spectrum, samples: &[f32], rate: f32, fps: f32, mut f: impl FnMut(f32, &Spectrum)) {
    let frames = (samples.len() as f32 / rate * fps) as usize;
    for i in 1..=frames {
        let now = (i as f32 / fps * rate) as usize;
        s.update(&samples[..now.min(samples.len())], rate, 1.0 / fps);
        f(i as f32 / fps, s);
    }
}

fn highest(v: &[f32]) -> usize {
    (0..v.len()).max_by(|&a, &b| v[a].total_cmp(&v[b])).unwrap()
}

/// The band `freq` belongs to.
fn band_of(s: &Spectrum, rate: f32, freq: f32) -> usize {
    let edges = s.band_edges(rate);
    (0..edges.len() - 1)
        .find(|&b| freq >= edges[b] && freq < edges[b + 1])
        .unwrap()
}

/// Average levels over the second half.
fn averages(samples: &[f32], rate: f32, bands: usize) -> Vec<f32> {
    let mut s = Spectrum::new(bands);
    let half = samples.len() as f32 / rate / 2.0;
    let (mut sum, mut n) = (vec![0.0; bands], 0.0);
    play(&mut s, samples, rate, 30.0, |t, s| {
        if t > half {
            n += 1.0;
            for (a, l) in sum.iter_mut().zip(s.levels()) {
                *a += l;
            }
        }
    });
    sum.iter().map(|a| a / n).collect()
}

#[test]
fn the_window_lasts_the_same_at_every_rate() {
    assert_eq!(Spectrum::window_len(44_100.0), 2048);
    assert_eq!(Spectrum::window_len(48_000.0), 2048);
    assert_eq!(Spectrum::window_len(96_000.0), 4096);
    assert_eq!(Spectrum::window_len(8_000.0), 256);
    assert_eq!(Spectrum::window_len(768_000.0), 16_384);
    for bad in [0.0, -1.0, 999.0, f32::NAN, f32::INFINITY] {
        assert_eq!(Spectrum::window_len(bad), 0, "{bad}");
    }
}

#[test]
fn bands_cover_the_range_and_no_two_show_the_same_bin() {
    for rate in RATES {
        for n in [1, 8, 20, 48, MAX_BANDS] {
            let s = Spectrum::new(n);
            let edges = s.band_edges(rate);
            let bin = rate / Spectrum::window_len(rate) as f32;
            assert_eq!(edges.len(), n + 1);
            assert_eq!(edges[0], 50.0);
            assert!((edges[n] - 16_000.0).abs() < 20.0, "{}", edges[n]);
            for e in edges.windows(2) {
                assert!(e[1] - e[0] > bin * 0.999, "{n} bands at {rate}: {e:?}");
            }
        }
    }
    // Fewer bins than bands: still in order, still inside.
    let edges = Spectrum::new(MAX_BANDS).band_edges(1000.0);
    assert!(edges.windows(2).all(|e| e[1] > e[0]));
    assert!(edges[MAX_BANDS] < 451.0);
}

#[test]
fn the_number_of_bands_is_clamped_and_can_change() {
    let mut s = Spectrum::new(0);
    assert_eq!(s.levels().len(), 1);
    s.set_bands(1000);
    assert_eq!((s.levels().len(), s.peaks().len()), (MAX_BANDS, MAX_BANDS));
    let tone = sine(48_000.0, 1000.0, 0.5, 0.2);
    assert!(s.update(&tone, 48_000.0, DT));
    s.set_bands(12);
    assert!(s.at_rest());
    s.update(&tone, 48_000.0, DT);
    assert_eq!(highest(s.levels()), band_of(&s, 48_000.0, 1000.0));
    s.reset();
    assert!(s.at_rest());
}

#[test]
fn sines_land_in_their_band_at_every_rate() {
    for rate in RATES {
        for n in [8, 20, 48] {
            let mut s = Spectrum::new(n);
            let edges = s.band_edges(rate);
            for b in 0..n {
                let freq = (edges[b] * edges[b + 1]).sqrt();
                s.reset();
                for _ in 0..5 {
                    s.update(&sine(rate, freq, 0.3, 0.1), rate, DT);
                }
                assert_eq!(
                    highest(s.levels()),
                    b,
                    "{freq} Hz of {n} at {rate}: {:?}",
                    s.levels()
                );
                // Bands well away from it stay down.
                for (i, l) in s.levels().iter().enumerate() {
                    let far = edges[i] > freq * 2.0 + 100.0 || edges[i + 1] < freq / 2.0 - 100.0;
                    assert!(!far || *l < 0.25, "{freq} Hz raises band {i} to {l}");
                }
            }
        }
    }
}

#[test]
fn the_same_tone_is_as_high_at_every_rate() {
    let level = |rate: f32| {
        let mut s = Spectrum::new(16);
        for _ in 0..20 {
            s.update(&sine(rate, 1000.0, 0.1, 0.1), rate, DT);
        }
        s.levels()[band_of(&s, rate, 1000.0)]
    };
    let at48 = level(48_000.0);
    assert!((0.5..0.95).contains(&at48), "{at48}");
    for rate in [22_050.0, 44_100.0, 96_000.0, 192_000.0] {
        assert!((level(rate) - at48).abs() < 0.03, "{rate}");
    }
}

#[test]
fn a_sweep_moves_from_left_to_right() {
    for rate in RATES {
        let mut s = Spectrum::new(24);
        let mut seen = Vec::new();
        let sound = sweep(rate, 55.0, 15_000.0, 0.4, 4.0);
        // Without the slow fall: which band rose last.
        play(&mut s, &sound, rate, 30.0, |_, s| {
            seen.push(highest(&s.db));
        });
        assert!(seen.windows(2).all(|w| w[1] >= w[0]), "{rate}: {seen:?}");
        assert!(seen[0] <= 1 && seen[seen.len() - 1] >= 22);
        seen.dedup();
        assert!(seen.len() >= 23, "bands left out at {rate}: {seen:?}");
    }
}

#[test]
fn noise_looks_level() {
    for rate in RATES {
        let l = averages(&pink(rate, 0.5, 8.0), rate, 20);
        let (lo, hi) = l
            .iter()
            .fold((1f32, 0f32), |(a, b), &v| (a.min(v), b.max(v)));
        // Kellet's filter is for 44.1 kHz; at 96 kHz it is off by some dB.
        assert!(lo > 0.3 && hi < 0.95, "pink at {rate}: {l:?}");
        assert!(hi - lo < 0.4, "pink at {rate}: {l:?}");
        // White noise has 3 dB more in each octave: a smooth slope.
        let l = averages(&white(rate, 0.5, 8.0), rate, 20);
        assert!(l[0] > 0.01 && l[19] < 0.98, "white at {rate}: {l:?}");
        for w in l.windows(2) {
            assert!((-0.03..0.09).contains(&(w[1] - w[0])), "{rate}: {l:?}");
        }
    }
}

#[test]
fn every_kind_of_sound_moves_the_bars() {
    const RATE: f32 = 48_000.0;
    // How many of 20 bands move by a quarter of the height.
    for (name, sound, lively) in [
        ("pop", pop(RATE, 8.0), 12),
        ("acoustic", acoustic(RATE, 8.0), 12),
        ("bass", bass(RATE, 8.0), 9),
        ("speech", speech(RATE, 8.0), 20),
        ("wall", wall(RATE, 8.0), 14),
    ] {
        let mut s = Spectrum::new(20);
        let mut frames = Vec::new();
        play(&mut s, &sound, RATE, 30.0, |t, s| {
            if t > 3.0 {
                frames.push(s.levels().to_vec());
            }
        });
        let tallest: f32 = frames.iter().map(|f| f[highest(f)]).sum::<f32>() / frames.len() as f32;
        assert!((0.55..0.95).contains(&tallest), "{name}: {tallest}");
        let all = (frames.len() * 20) as f32;
        let at_top = frames.iter().flatten().filter(|l| **l > 0.99).count() as f32 / all;
        assert!(at_top < 0.01, "{name}: {at_top} at the top");
        let moving = (0..20)
            .filter(|&b| {
                let mut v: Vec<f32> = frames.iter().map(|f| f[b]).collect();
                v.sort_by(f32::total_cmp);
                v[v.len() * 95 / 100] - v[v.len() * 5 / 100] > 0.25
            })
            .count();
        assert!(moving >= lively, "{name}: only {moving} bands move");
    }
}

/// On real frames of music, not only a steady tone: the bars of 25 and of
/// 60 frames a second are the same on average.
#[test]
fn music_looks_the_same_at_every_frame_rate() {
    const RATE: f32 = 48_000.0;
    for sound in [pop(RATE, 6.0), speech(RATE, 6.0), bass(RATE, 6.0)] {
        let mean = |fps: f32| {
            let mut s = Spectrum::new(12);
            let (mut sum, mut n) = ([0f32; 24], 0.0);
            play(&mut s, &sound, RATE, fps, |t, s| {
                if t > 2.0 {
                    n += 1.0;
                    for (a, v) in sum.iter_mut().zip(s.levels().iter().chain(s.peaks())) {
                        *a += v;
                    }
                }
            });
            sum.map(|a| a / n)
        };
        let (slow, fast) = (mean(25.0), mean(60.0));
        for (i, (a, b)) in slow.iter().zip(&fast).enumerate() {
            // Caps keep the highest moment, and a click shorter than a frame
            // is caught at its best more or less by chance.
            let near = if i < 12 { 0.06 } else { 0.12 };
            assert!((a - b).abs() < near, "{slow:?}\n{fast:?}");
        }
    }
}

#[test]
fn quieter_music_looks_quieter_but_not_dead() {
    const RATE: f32 = 48_000.0;
    let sound = pop(RATE, 10.0);
    let at = |gain: f32| {
        let v: Vec<f32> = sound.iter().map(|x| x * gain).collect();
        let l = averages(&v, RATE, 16);
        l.iter().sum::<f32>() / 16.0
    };
    let (loud, soft, faint) = (at(1.0), at(0.05), at(0.00001));
    assert!(soft < loud && soft > loud * 0.6, "{loud} {soft}");
    assert_eq!(faint, 0.0, "noise 100 dB down is silence");
}

/// Songs are turned down to one loudness (`loudness.rs`), loud ones by 6 to
/// 8 dB: the bars stand nearly as high and jump as much.
#[test]
fn a_song_turned_down_is_as_lively() {
    for music in [pop(48_000.0, 10.0), wall(48_000.0, 10.0)] {
        let look = |gain: f32| {
            let samples: Vec<f32> = music.iter().map(|v| v * gain).collect();
            let mut s = Spectrum::new(16);
            let (mut sum, mut moved, mut n) = (0.0, 0.0, 0.0f32);
            let mut before = vec![0.0; 16];
            play(&mut s, &samples, 48_000.0, 30.0, |t, s| {
                if t > 3.0 {
                    n += 16.0;
                    sum += s.levels().iter().sum::<f32>();
                    let pairs = s.levels().iter().zip(&before);
                    moved += pairs.map(|(a, b)| (a - b).abs()).sum::<f32>();
                }
                before.copy_from_slice(s.levels());
            });
            (sum / n, moved / n)
        };
        let ((high, lively), (high2, lively2)) = (look(1.0), look(0.4));
        assert!(high2 > high - 0.06, "{high2} of {high}");
        assert!(lively2 > lively * 0.9, "{lively2} of {lively}");
    }
}

#[test]
fn silence_rests_at_zero() {
    let mut s = Spectrum::new(20);
    assert!(s.at_rest());
    let zeros = vec![0.0; 2048];
    for input in [&zeros[..], &[]] {
        for _ in 0..50 {
            assert!(!s.update(input, 48_000.0, DT));
        }
        assert!(s.levels().iter().chain(s.peaks()).all(|&v| v == 0.0));
    }
}

#[test]
fn everything_comes_to_rest_after_the_sound() {
    let mut s = Spectrum::new(20);
    play(
        &mut s,
        &white(48_000.0, 0.9, 1.0),
        48_000.0,
        30.0,
        |_, _| {},
    );
    let mut t = 0.0;
    while s.update(&[], 48_000.0, DT) {
        t += DT;
        assert!(t < 2.0, "{s:?}");
        for (l, p) in s.levels().iter().zip(s.peaks()) {
            assert!(p >= l && (0.0..=1.0).contains(p) && *l >= 0.0);
        }
    }
    assert!(s.at_rest() && t > 0.5);
    // And stays.
    assert!(!s.update(&[], 48_000.0, DT));
}

/// Level and cap of a tone's band, `secs` after the start of an update
/// sequence with the given steps. The tone lasts `on` seconds.
fn trace(fps: f32, on: f32, secs: f32) -> (f32, f32) {
    let tone = sine(48_000.0, 1000.0, 0.25, 0.1);
    let mut s = Spectrum::new(16);
    let band = band_of(&s, 48_000.0, 1000.0);
    s.loudness = LOUD_DB; // the range as it settled in music
    s.depth = 48.0;
    let (on, end) = ((on * fps).round() as u32, (secs * fps).round() as u32);
    for i in 0..end {
        s.update(if i < on { &tone } else { &[] }, 48_000.0, 1.0 / fps);
    }
    (s.levels()[band], s.peaks()[band])
}

#[test]
fn motion_does_not_depend_on_the_frame_rate() {
    // All times are whole frames at 20 frames a second.
    for (on, secs) in [
        (0.05, 0.05),
        (0.5, 0.5),
        (0.5, 0.6),
        (0.5, 0.75),
        (0.5, 0.95),
        (0.5, 1.2),
        (0.5, 1.4),
        (0.5, 1.6),
        (0.5, 3.0),
    ] {
        let (level, peak) = trace(20.0, on, secs);
        for fps in [40.0, 60.0, 100.0, 140.0, 500.0] {
            let (l, p) = trace(fps, on, secs);
            assert!(
                (l - level).abs() < 0.01 && (p - peak).abs() < 0.02,
                "{secs} s: {level} {peak} at 20, {l} {p} at {fps}"
            );
        }
    }
}

#[test]
fn bars_rise_fast_and_fall_smoothly_and_caps_hang_then_drop() {
    let top = trace(100.0, 0.5, 0.5).0;
    assert!(top > 0.7, "{top}");
    assert!(trace(100.0, 0.5, 0.05).0 > 0.9 * top, "slow attack");
    let after = |t: f32| trace(100.0, 0.5, 0.5 + t);
    // The bar: always falling, down after about half a second.
    let bar: Vec<f32> = (0..=70).map(|i| after(i as f32 / 100.0).0).collect();
    assert!(bar.windows(2).all(|w| w[1] < w[0] || w[1] == 0.0));
    assert!(bar.windows(2).all(|w| w[0] - w[1] < 0.04), "{bar:?}");
    assert!(bar[10] > 0.4 * top && bar[60] == 0.0, "{bar:?}");
    // The cap: stays, then falls faster and faster.
    assert_eq!(after(0.44).1, top);
    let drops: Vec<f32> = (45..80)
        .map(|i| after(i as f32 / 100.0).1 - after((i + 1) as f32 / 100.0).1)
        .collect();
    assert!(drops.windows(2).all(|w| w[1] > w[0] - 1e-5), "{drops:?}");
    assert_eq!(after(1.5).1, 0.0);
}

#[test]
fn no_input_makes_anything_but_numbers_from_0_to_1() {
    let mut noise = synth::Noise::new(3);
    let nasty = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        f32::MIN_POSITIVE / 8.0,
        -0.0,
        1e-30,
        1.0,
    ];
    let mut s = Spectrum::new(48);
    let steps = [DT, 0.0, -1.0, f32::NAN, f32::INFINITY, 1e-20, 1e20, DT];
    let rates = [
        48_000.0,
        44_100.0,
        0.0,
        f32::NAN,
        -5.0,
        1000.0,
        7000.0,
        1e30,
        f32::MIN_POSITIVE,
        96_000.0,
    ];
    let check = |s: &Spectrum| {
        for v in s.levels().iter().chain(s.peaks()) {
            assert!((0.0..=1.0).contains(v), "{s:?}");
        }
        assert!(s.loudness.is_finite() && s.depth.is_finite());
    };
    for round in 0..400usize {
        let len = [0, 1, 100, 2048, 5000][round % 5];
        let all_one = round % 7 == 0;
        let input: Vec<f32> = (0..len)
            .map(|i| {
                if all_one {
                    nasty[round / 7 % 8]
                } else if i % 97 == 0 {
                    nasty[(i / 97 + round) % 8]
                } else {
                    noise.next() * 10.0
                }
            })
            .collect();
        s.update(&input, rates[round % rates.len()], steps[round / 3 % 8]);
        check(&s);
    }
    // And it still works.
    s.reset();
    for _ in 0..5 {
        s.update(&sine(48_000.0, 1000.0, 0.5, 0.1), 48_000.0, DT);
    }
    assert_eq!(highest(s.levels()), band_of(&s, 48_000.0, 1000.0));
}

/// Run with `cargo test --release -p wp-audio cost_of -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark"]
fn cost_of_an_update() {
    for (rate, bands) in [(48_000.0, 20), (48_000.0, 48), (96_000.0, 20)] {
        let sound = pop(rate, 2.0);
        let mut s = Spectrum::new(bands);
        s.update(&sound, rate, DT);
        const N: usize = 20_000;
        let t = std::time::Instant::now();
        for i in 0..N {
            let end = 5000 + i * 7 % (sound.len() - 5000);
            s.update(std::hint::black_box(&sound[..end]), rate, DT);
        }
        let update = t.elapsed() / N as u32;
        let t = std::time::Instant::now();
        for _ in 0..N {
            s.update(std::hint::black_box(&[]), rate, DT);
        }
        println!(
            "{bands} bands at {rate}: {update:?} per update, {:?} in silence",
            t.elapsed() / N as u32
        );
    }
}
