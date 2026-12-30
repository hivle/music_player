// Tests for the loudness meter. The expected values are those of the EBU's
// test signals (Tech 3341), or were read from ffmpeg's `ebur128` filter.

use super::*;
use std::f64::consts::TAU;
use std::path::PathBuf;

/// Parts of (seconds, dBFS) of a stereo sine.
fn sine(rate: u32, freq: f64, parts: &[(f64, f64)]) -> Vec<f32> {
    let mut out = Vec::new();
    for &(secs, db) in parts {
        let amp = 10f64.powf(db / 20.0);
        for _ in 0..(secs * f64::from(rate)) as usize {
            let i = (out.len() / 2) as f64;
            let v = (amp * (TAU * freq * i / f64::from(rate)).sin()) as f32;
            out.extend([v, v]);
        }
    }
    out
}

fn meter(rate: u32, stereo: &[f32]) -> Loudness {
    let mut m = Meter::new(rate);
    m.add(stereo);
    m.finish()
}

fn assert_lufs(l: Loudness, want: f32) {
    let got = l.lufs.unwrap_or(f32::NEG_INFINITY);
    assert!((got - want).abs() <= 0.1, "{got} instead of {want}");
}

fn fixture(name: &str) -> PathBuf {
    [env!("CARGO_MANIFEST_DIR"), "tests", "data", name]
        .iter()
        .collect()
}

fn whole(path: &Path) -> Result<Loudness, MeasureError> {
    measure(path, 0.0, 0.0, &mut || true)
}

#[test]
fn ebu_signals_read_what_they_should_at_every_rate() {
    for rate in [22_050, 44_100, 96_000] {
        let lufs = |parts: &[(f64, f64)]| meter(rate, &sine(rate, 1000.0, parts));
        // Tech 3341, cases 1, 2, 4 and 5 (shortened).
        assert_lufs(lufs(&[(2.0, -23.0)]), -23.0);
        assert_lufs(lufs(&[(2.0, -33.0)]), -33.0);
        let gated = [(1.0, -72.0), (1.0, -36.0), (20.0, -23.0), (1.0, -36.0)];
        assert_lufs(lufs(&gated), -23.0);
        assert_lufs(lufs(&[(4.0, -26.0), (4.02, -20.0), (4.0, -26.0)]), -23.0);
    }
}

#[test]
fn the_filter_is_that_of_the_standard() {
    let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-8, "{a} {b}");
    let [shelf, high_pass] = Biquad::k_weighting(48_000.0);
    near(shelf.b[0], 1.535_124_859_586_97);
    near(shelf.b[1], -2.691_696_189_406_38);
    near(shelf.b[2], 1.198_392_810_852_85);
    near(shelf.a[0], -1.690_659_293_182_41);
    near(shelf.a[1], 0.732_480_774_215_85);
    near(high_pass.a[0], -1.990_047_454_833_98);
    near(high_pass.a[1], 0.990_072_250_366_21);
}

#[test]
fn portions_do_not_matter() {
    let s = sine(44_100, 440.0, &[(1.0, -20.0), (2.0, -8.0)]);
    let all = meter(44_100, &s);
    let mut m = Meter::new(44_100);
    let (mut at, mut n) = (0, 2);
    while at < s.len() {
        let end = (at + n).min(s.len());
        m.add(&s[at..end]);
        (at, n) = (end, (n * 7 + 2) % 30_000 / 2 * 2 + 2);
    }
    assert_eq!(m.finish(), all);
    assert!((all.peak - 0.398).abs() < 0.001, "{all:?}");
}

#[test]
fn short_and_silent_signals() {
    // Under 400 ms: as loud as the same sound going on.
    let long = meter(48_000, &sine(48_000, 1000.0, &[(2.0, -20.0)]));
    for secs in [0.05, 0.1, 0.25, 0.399, 0.4, 0.45] {
        let l = meter(48_000, &sine(48_000, 1000.0, &[(secs, -20.0)]));
        assert_lufs(l, long.lufs.unwrap());
    }
    for quiet in [vec![], vec![0.0; 100_000], vec![1e-5; 100_000]] {
        let l = meter(48_000, &quiet);
        assert_eq!((l.lufs, l.gain_db(), l.gain()), (None, 0.0, 1.0));
    }
    // Rates nobody uses do not break the filter.
    for rate in [0, 1, 1000, 3363, 8000, 768_000] {
        let l = meter(rate, &sine(rate.max(1), 200.0, &[(1.0, -10.0)]));
        assert!(l.lufs.is_none_or(|l| (-60.0..0.0).contains(&l)), "{l:?}");
    }
}

#[test]
fn the_gain_reaches_the_target_and_never_clips() {
    let gain = |lufs: f32, peak_db: f32| {
        let peak = db_to_gain(peak_db);
        let l = Loudness {
            lufs: Some(lufs),
            peak,
        };
        assert!(l.gain() <= 1.0 || peak * l.gain() <= db_to_gain(-0.99));
        (l.gain_db() * 100.0).round() / 100.0
    };
    assert_eq!(gain(-8.0, 0.0), -8.0);
    assert_eq!(gain(-16.0, -3.0), 0.0);
    assert_eq!(gain(-20.0, -10.0), 4.0);
    // Quiet, but with a loud moment.
    assert_eq!(gain(-24.0, -3.0), 2.0);
    assert_eq!(gain(-20.0, 0.0), -1.0);
    // The ends of the range.
    assert_eq!(gain(-60.0, -50.0), 12.0);
    assert_eq!(gain(10.0, 18.0), -24.0);
    let bad = Loudness {
        lufs: Some(f32::NAN),
        peak: f32::NAN,
    };
    assert_eq!(bad.gain(), 1.0);
}

#[test]
fn files_of_every_kind_measure_as_in_ffmpeg() {
    for (file, want) in FFMPEG {
        assert_lufs(whole(&fixture(file)).unwrap(), want);
    }
}

#[test]
fn a_cue_range_is_measured_alone() {
    let dir = std::env::temp_dir().join(format!("wp_loudness_cue_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.wav");
    let rate = 8000u32;
    let s = sine(rate, 1000.0, &[(3.0, -30.0), (3.0, -10.0), (3.0, -20.0)]);
    write_wav(&file, rate, 2, &s);
    let part = |start, end| measure(&file, start, end, &mut || true).unwrap();
    let db = |l: Loudness| 20.0 * l.peak.log10();
    let (a, b, c) = (part(0.0, 3.0), part(3.0, 6.0), part(6.0, 0.0));
    assert!((db(a) + 30.0).abs() < 0.1 && (db(b) + 10.0).abs() < 0.1);
    assert!((db(c) + 20.0).abs() < 0.1);
    assert_lufs(b, a.lufs.unwrap() + 20.0);
    assert_lufs(c, a.lufs.unwrap() + 10.0);
    // Beyond the end, backwards, nonsense.
    assert_eq!(part(20.0, 30.0), Loudness::default());
    assert_eq!(part(3.0, 1.0), part(3.0, 0.0));
    assert_eq!(part(f64::NAN, -1.0), part(0.0, 0.0));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn it_stops_when_told() {
    let file = fixture("tone_44k_stereo.flac");
    for after in 0..3 {
        let mut asked = 0;
        let mut go_on = || {
            asked += 1;
            asked <= after
        };
        let r = measure(&file, 0.0, 0.0, &mut go_on);
        assert_eq!(r, Err(MeasureError::Cancelled));
        assert_eq!(asked, after + 1);
    }
}

#[test]
fn damaged_files_do_no_harm() {
    let dir = std::env::temp_dir().join(format!("wp_loudness_bad_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let missing = whole(&dir.join("none.mp3"));
    assert_eq!(missing, Err(MeasureError::Open(DecodeError::NotFound)));
    std::fs::write(dir.join("text.mp3"), b"no music at all").unwrap();
    assert!(matches!(
        whole(&dir.join("text.mp3")),
        Err(MeasureError::Open(_))
    ));
    // NaN and infinities in a float file; a header that promises more.
    let nan = dir.join("nan.wav");
    let mut s = sine(8000, 500.0, &[(2.0, -20.0)]);
    for (i, v) in s.iter_mut().enumerate().step_by(997) {
        *v = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY][i % 3];
    }
    write_wav(&nan, 8000, 2, &s);
    let l = whole(&nan).unwrap();
    assert!(l.lufs.is_some_and(f32::is_finite) && l.peak == 8.0, "{l:?}");
    // Bytes knocked over in the middle, and files cut short.
    for name in [
        "tone_44k_stereo.mp3",
        "tone_44k_stereo.flac",
        "tone_44k_stereo.ogg",
        "tone_44k_stereo_aac.m4a",
        "tone_44k_stereo.wav",
    ] {
        let good = std::fs::read(fixture(name)).unwrap();
        let file = dir.join(name);
        let mut x = 7u32;
        for round in 0..12 {
            let mut bad = good.clone();
            for _ in 0..round * 4 {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let at = x as usize % bad.len();
                bad[at] ^= (x >> 24) as u8;
            }
            bad.truncate(good.len() * (12 - round) / 12);
            std::fs::write(&file, bad).unwrap();
            if let Ok(l) = whole(&file) {
                assert!(l.lufs.is_none_or(f32::is_finite) && l.peak.is_finite());
                assert!(GAIN_DB.contains(&l.gain_db()), "{name}: {l:?}");
            }
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

fn write_wav(path: &Path, rate: u32, ch: u16, data: &[f32]) {
    let bytes = (data.len() * 4) as u32;
    let mut s = b"RIFF".to_vec();
    s.extend((36 + bytes).to_le_bytes());
    s.extend(b"WAVEfmt \x10\0\0\0\x03\0"); // float
    s.extend(ch.to_le_bytes());
    s.extend(rate.to_le_bytes());
    s.extend((rate * u32::from(ch) * 4).to_le_bytes());
    s.extend((ch * 4).to_le_bytes());
    s.extend(b"\x20\0data");
    s.extend(bytes.to_le_bytes());
    s.extend(data.iter().flat_map(|v| v.to_le_bytes()));
    std::fs::write(path, s).unwrap();
}

/// `ffmpeg -i FILE -af ebur128=dualmono=true -f null -`
const FFMPEG: [(&str, f32); 11] = [
    ("tone_44k_stereo.aac", -9.4),
    ("tone_44k_stereo.flac", -9.3),
    ("tone_44k_stereo.mp3", -9.8),
    ("tone_44k_stereo.ogg", -9.3),
    ("tone_44k_stereo_aac.m4a", -9.4),
    ("tone_44k_stereo_alac.m4a", -9.3),
    ("tone_44k_stereo_noinfo.mp3", -9.8),
    ("tone_48k_mono.aiff", -9.4),
    ("tone_48k_mono.flac", -9.4),
    ("tone_48k_mono.mp3", -9.9),
    ("tone_48k_mono.ogg", -9.3),
];

#[test]
fn songs_together_are_as_loud_as_one_recording_of_them() {
    let l = |lufs: f32, peak| Loudness {
        lufs: Some(lufs),
        peak,
    };
    let near = |got: Loudness, lufs: f32, peak: f32| {
        assert!((got.lufs.unwrap() - lufs).abs() < 0.01, "{got:?} {lufs}");
        assert_eq!(got.peak, peak);
    };
    near(Loudness::together(&[(l(-9.0, 0.5), 200.0)]), -9.0, 0.5);
    let both = [(l(-10.0, 0.5), 100.0), (l(-16.0, 1.0), 100.0)];
    near(Loudness::together(&both), -12.04, 1.0);
    // By length; one without a length counts as an average one.
    let long = [(l(-10.0, 0.5), 300.0), (l(-16.0, 1.0), 100.0)];
    near(Loudness::together(&long), -10.90, 1.0);
    let unknown = [(l(-10.0, 0.5), 100.0), (l(-16.0, 1.0), 0.0)];
    near(Loudness::together(&unknown), -12.04, 1.0);
    let odd = [(l(-10.0, 0.5), f64::NAN), (l(-16.0, 1.0), -1.0)];
    near(Loudness::together(&odd), -12.04, 1.0);
    // Silence and what is hardly there do not count, but their peaks do.
    let quiet = [
        (l(-10.0, 0.5), 100.0),
        (l(-40.0, 0.7), 900.0),
        (Loudness::default(), 900.0),
    ];
    near(Loudness::together(&quiet), -10.0, 0.7);
    let silent = Loudness::together(&[(Loudness::default(), 1.0); 2]);
    assert_eq!((silent.lufs, silent.gain()), (None, 1.0));
    assert_eq!(Loudness::together(&[]), Loudness::default());

    // Against the meter itself, over both signals in one go.
    let rate = 48_000;
    let tone = |amp: f32, secs: usize| -> Vec<f32> {
        (0..rate as usize * secs)
            .flat_map(|i| {
                let v = amp * (i as f32 * 997.0 * std::f32::consts::TAU / rate as f32).sin();
                [v, v]
            })
            .collect()
    };
    let of = |parts: &[&[f32]]| {
        let mut m = Meter::new(rate);
        parts.iter().for_each(|p| m.add(p));
        m.finish()
    };
    let (a, b) = (tone(0.5, 20), tone(0.25, 10));
    let whole = of(&[&a, &b]);
    let parts = Loudness::together(&[(of(&[&a]), 20.0), (of(&[&b]), 10.0)]);
    assert!((whole.lufs.unwrap() - parts.lufs.unwrap()).abs() < 0.1);
    assert_eq!(whole.peak, parts.peak);
}
