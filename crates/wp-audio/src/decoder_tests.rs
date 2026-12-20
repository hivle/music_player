//! Tests for the symphonia decoders and the fallback hook (port of
//! `winplayer/tests/test_decoder.cpp`). Fixtures are in `tests/data`
//! (`gen.py`); WAVs that must be bit-exact are written by the tests.

use super::*;
use std::f64::consts::PI;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

const AMP: f64 = 12000.0 / 32768.0;

/// Seek accuracy for AAC (see `m4a_aac_edit_list_length_and_seek`).
const AAC_SEEK_TOL: f64 = 5e-3;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
        .join(name)
}

/// A directory under the system temp dir, unique to the test, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(test: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("wp_audio_decoder_{}_{}", std::process::id(), test));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The fixture signal: left 440 Hz, right 660 Hz, amplitude 12000/32768.
fn tone(frame: u64, channel: usize, rate: u32) -> f64 {
    let f = if channel == 0 { 440.0 } else { 660.0 };
    AMP * (2.0 * PI * f * frame as f64 / f64::from(rate)).sin()
}

/// 16-bit PCM WAV with the fixture signal.
fn write_wav16(path: &Path, rate: u32, ch: u16, frames: u32) {
    let mut data = Vec::with_capacity(frames as usize * ch as usize * 2);
    for i in 0..frames {
        for c in 0..ch {
            let v = (tone(u64::from(i), c as usize, rate) * 32768.0).round() as i16;
            data.extend_from_slice(&v.to_le_bytes());
        }
    }
    let mut s = Vec::with_capacity(44 + data.len());
    s.extend_from_slice(b"RIFF");
    s.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    s.extend_from_slice(b"WAVEfmt ");
    s.extend_from_slice(&16u32.to_le_bytes());
    s.extend_from_slice(&1u16.to_le_bytes());
    s.extend_from_slice(&ch.to_le_bytes());
    s.extend_from_slice(&rate.to_le_bytes());
    s.extend_from_slice(&(rate * u32::from(ch) * 2).to_le_bytes());
    s.extend_from_slice(&(ch * 2).to_le_bytes());
    s.extend_from_slice(&16u16.to_le_bytes());
    s.extend_from_slice(b"data");
    s.extend_from_slice(&(data.len() as u32).to_le_bytes());
    s.extend_from_slice(&data);
    std::fs::write(path, s).unwrap();
}

fn decode_all(d: &mut dyn Decoder) -> Vec<f32> {
    let ch = d.info().channels as usize;
    let mut out = Vec::new();
    let mut buf = vec![0f32; 4096 * ch];
    loop {
        let n = d.read(&mut buf);
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n * ch]);
    }
    out
}

fn max_diff(a: &[f32], b: &[f32]) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(x, y)| f64::from((x - y).abs()))
        .fold(0.0, f64::max)
}

/// Opens a fixture and checks format, length, content and seek accuracy.
fn check_format(
    name: &str,
    codec: &str,
    rate: u32,
    channels: u32,
    frames: u64,
    len_tol: u64,
    seek_tol: f64,
) {
    let mut d = open(fixture(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    let info = d.info().clone();
    assert_eq!(info.codec, codec, "{name}");
    assert_eq!(info.sample_rate, rate, "{name}");
    assert_eq!(info.channels, channels, "{name}");
    assert!(
        info.length_frames.abs_diff(frames) <= len_tol,
        "{name}: length {} (want {frames})",
        info.length_frames
    );
    assert!(info.bitrate_kbps > 0, "{name}");
    let ch = channels as usize;
    let all = decode_all(d.as_mut());
    assert_eq!(all.len() % ch, 0);
    assert_eq!(
        (all.len() / ch) as u64,
        info.length_frames,
        "{name}: decoded length"
    );
    // Content: a sine of amplitude ~0.366 that starts at frame 0 (encoder
    // delay trimmed). Lossy codecs ring where the tone starts and stops
    // abruptly, so the level is measured away from both ends.
    let peak = all[2048 * ch..all.len() - 2048 * ch]
        .iter()
        .step_by(ch)
        .map(|v| f64::from(v.abs()))
        .fold(0.0, f64::max);
    assert!((peak - AMP).abs() < 0.03, "{name}: peak {peak}");
    for frame in [1000u64, 1001, 5000] {
        for c in 0..ch {
            let got = f64::from(all[frame as usize * ch + c]);
            let want = tone(frame, c, rate);
            assert!(
                (got - want).abs() < 0.03,
                "{name}: frame {frame} ch {c}: {got} vs {want}"
            );
        }
    }
    // Seeks (forward, backward, far, start, near the end) land on the same
    // samples as the linear decode.
    let len = info.length_frames;
    for target in [
        30000u64.min(len - 300),
        1234,
        40000.min(len - 250),
        0,
        len - 200,
        1,
        777,
    ] {
        assert!(d.seek(target), "{name}: seek {target}");
        let mut buf = vec![0f32; 200 * ch];
        let n = d.read(&mut buf);
        assert_eq!(n, 200, "{name}: read after seek {target}");
        let at = target as usize * ch;
        let diff = max_diff(&buf, &all[at..at + 200 * ch]);
        assert!(diff <= seek_tol, "{name}: seek {target} differs by {diff}");
    }
    // Reading on after a seek continues the linear stream.
    assert!(d.seek(len / 3));
    let rest = decode_all(d.as_mut());
    assert_eq!(rest.len(), all.len() - (len / 3) as usize * ch, "{name}");
    assert!(
        max_diff(&rest, &all[(len / 3) as usize * ch..]) <= seek_tol,
        "{name}"
    );
    // Seeking to the very end yields EOF, not an error; beyond is clamped.
    assert!(d.seek(len));
    let mut b2 = vec![0f32; 64 * ch];
    assert_eq!(d.read(&mut b2), 0);
    assert!(d.seek(len + 100_000));
    assert_eq!(d.read(&mut b2), 0);
    // And the stream is still usable afterwards.
    assert!(d.seek(10));
    assert_eq!(d.read(&mut b2), 64);
}

#[test]
fn wav_decodes_exactly() {
    let tmp = TempDir::new("wav_exact");
    let p = tmp.path("src.wav");
    write_wav16(&p, 44100, 2, 44100);
    let mut d = open(&p).unwrap();
    assert_eq!(d.info().codec, "WAV");
    assert_eq!(d.info().length_frames, 44100);
    assert!(d.info().bitrate_kbps.abs_diff(1411) <= 2); // file size incl. header
    let all = decode_all(d.as_mut());
    assert_eq!(all.len(), 44100 * 2);
    // Bit-exact 16-bit to float conversion.
    for (i, v) in all.iter().enumerate().take(2000) {
        let want = (tone(i as u64 / 2, i % 2, 44100) * 32768.0).round() / 32768.0;
        assert_eq!(f64::from(*v), want, "sample {i}");
    }
    assert!(d.seek(12345));
    let mut b = [0f32; 20];
    assert_eq!(d.read(&mut b), 10);
    assert_eq!(max_diff(&b, &all[12345 * 2..12355 * 2]), 0.0);
}

#[test]
fn flac_length_and_seek_exact() {
    check_format("tone_44k_stereo.flac", "FLAC", 44100, 2, 44100, 0, 0.0);
    check_format("tone_48k_mono.flac", "FLAC", 48000, 1, 48000, 0, 0.0);
}

#[test]
fn mp3_gapless_length_and_seek() {
    check_format("tone_44k_stereo.mp3", "MP3", 44100, 2, 44100, 0, 1e-4);
    check_format("tone_48k_mono.mp3", "MP3", 48000, 1, 48000, 0, 1e-4);
}

#[test]
fn ogg_vorbis_length_and_seek() {
    check_format("tone_44k_stereo.ogg", "OGG", 44100, 2, 44100, 1, 1e-3);
    check_format("tone_48k_mono.ogg", "OGG", 48000, 1, 48000, 1, 1e-3);
}

#[test]
fn m4a_aac_edit_list_length_and_seek() {
    // AAC perceptual noise substitution draws from a random generator whose
    // state a seek cannot reproduce, so seeks match to the noise level.
    check_format(
        "tone_44k_stereo_aac.m4a",
        "AAC",
        44100,
        2,
        44100,
        0,
        AAC_SEEK_TOL,
    );
}

#[test]
fn m4a_aac_itunsmpb_length_and_seek() {
    check_format(
        "tone_48k_mono_aac_itunsmpb.m4a",
        "AAC",
        48000,
        1,
        48000,
        0,
        AAC_SEEK_TOL,
    );
}

#[test]
fn m4a_alac_length_and_seek_exact() {
    check_format("tone_44k_stereo_alac.m4a", "ALAC", 44100, 2, 44100, 0, 0.0);
}

#[test]
fn aiff_and_short_wav_fixtures() {
    check_format("tone_48k_mono.aiff", "AIFF", 48000, 1, 24000, 0, 0.0);
    check_format("tone_44k_stereo.wav", "WAV", 44100, 2, 11025, 0, 0.0);
}

#[test]
fn adts_aac_without_length() {
    // Raw ADTS carries no length or delay: length unknown, the encoder
    // delay is played (as by every other player).
    let mut d = open(fixture("tone_44k_stereo.aac")).unwrap();
    assert_eq!(d.info().codec, "AAC");
    assert_eq!(d.info().sample_rate, 44100);
    assert_eq!(d.info().channels, 2);
    assert_eq!(d.info().length_frames, 0);
    assert_eq!(d.info().bitrate_kbps, 0);
    let all = decode_all(d.as_mut());
    let frames = all.len() / 2;
    assert!((44100..44100 + 3000).contains(&frames), "{frames}");
    // Seeks are still exact.
    for target in [20000u64, 500, 0] {
        assert!(d.seek(target));
        let mut buf = [0f32; 400];
        assert_eq!(d.read(&mut buf), 200);
        let at = target as usize * 2;
        assert!(
            max_diff(&buf, &all[at..at + 400]) <= AAC_SEEK_TOL,
            "seek {target}"
        );
    }
    // Beyond the end of a stream of unknown length: at the end.
    assert!(d.seek(10_000_000));
    let mut buf = [0f32; 64];
    assert_eq!(d.read(&mut buf), 0);
}

#[test]
fn mp3_cbr_without_info_tag_and_bitrate() {
    let mut d = open(fixture("tone_44k_stereo_noinfo.mp3")).unwrap();
    // No gapless info: length is a header estimate (encoder delay included).
    let len = d.info().length_frames;
    assert!(len >= 44100, "{len}");
    assert!(len < 44100 + 3000, "{len}");
    assert!(d.info().bitrate_kbps.abs_diff(128) <= 8);
    let all = decode_all(d.as_mut());
    assert_eq!((all.len() / 2) as u64, len);
}

#[test]
fn mono_and_other_rates() {
    let tmp = TempDir::new("mono22k");
    let p = tmp.path("mono22k.wav");
    write_wav16(&p, 22050, 1, 22050);
    let d = open(&p).unwrap();
    assert_eq!(d.info().channels, 1);
    assert_eq!(d.info().sample_rate, 22050);
    assert_eq!(d.info().length_frames, 22050);
}

#[test]
fn cjk_file_names() {
    let tmp = TempDir::new("cjk");
    let dir = tmp.path("音乐 ミュージック 음악");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("夜曲 テスト (한국어).flac");
    std::fs::copy(fixture("tone_44k_stereo.flac"), &p).unwrap();
    let mut d = open(&p).unwrap();
    assert_eq!(d.info().length_frames, 44100);
    assert_eq!(decode_all(d.as_mut()).len(), 88200);
    // The same through a &str path, as the engine passes it.
    let s: &str = p.to_str().unwrap();
    assert!(open(s).is_ok());
}

#[test]
fn wrong_extension_falls_back_to_content() {
    let tmp = TempDir::new("wrong_ext");
    let wav_as_ogg = tmp.path("actually_wav.ogg");
    write_wav16(&wav_as_ogg, 44100, 2, 4410);
    let w = open(&wav_as_ogg).unwrap();
    assert_eq!(w.info().codec, "WAV");
    assert_eq!(w.info().length_frames, 4410);

    let disguised = tmp.path("actually_flac.mp3");
    std::fs::copy(fixture("tone_44k_stereo.flac"), &disguised).unwrap();
    let d = open(&disguised).unwrap();
    assert_eq!(d.info().codec, "FLAC");
    assert_eq!(d.info().length_frames, 44100);

    let mp3_as_m4a = tmp.path("actually_mp3.m4a");
    std::fs::copy(fixture("tone_44k_stereo.mp3"), &mp3_as_m4a).unwrap();
    let m = open(&mp3_as_m4a).unwrap();
    assert_eq!(m.info().codec, "MP3");
    assert_eq!(m.info().length_frames, 44100);

    let m4a_as_wav = tmp.path("actually_alac.wav");
    std::fs::copy(fixture("tone_44k_stereo_alac.m4a"), &m4a_as_wav).unwrap();
    assert_eq!(open(&m4a_as_wav).unwrap().info().codec, "ALAC");

    // No extension at all.
    let noext = tmp.path("noextension");
    std::fs::copy(fixture("tone_44k_stereo.flac"), &noext).unwrap();
    assert_eq!(open(&noext).unwrap().info().codec, "FLAC");
}

#[test]
fn missing_and_corrupt_files_fail_cleanly() {
    let tmp = TempDir::new("corrupt");
    assert_eq!(
        open(tmp.path("does_not_exist.mp3")).err(),
        Some(DecodeError::NotFound)
    );
    assert_eq!(open("").err(), Some(DecodeError::NotFound));
    // A directory is not a file.
    assert_eq!(open(&tmp.0).err(), Some(DecodeError::NotFound));

    let junk = tmp.path("junk.mp3");
    let mut text = String::new();
    for i in 0..2000 {
        text.push_str(&format!("not audio at all, just text line {i}\n"));
    }
    std::fs::write(&junk, text).unwrap();
    let err = open(&junk).err().unwrap();
    assert!(!err.to_string().is_empty());

    let empty = tmp.path("empty.flac");
    std::fs::write(&empty, b"").unwrap();
    assert!(open(&empty).is_err());

    // Truncated WAV header.
    let trunc = tmp.path("trunc.wav");
    std::fs::write(&trunc, b"RIFF\x10\0\0\0WAVEfmt ").unwrap();
    assert!(open(&trunc).is_err());

    // Random bytes.
    let noise = tmp.path("noise.flac");
    let mut x: u32 = 0x1234_5678;
    let bytes: Vec<u8> = (0..65536)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 24) as u8
        })
        .collect();
    std::fs::write(&noise, bytes).unwrap();
    if let Ok(mut d) = open(&noise) {
        // Whatever was recognised must decode without panicking.
        decode_all(d.as_mut());
    }
}

#[test]
fn unsupported_codec_is_unsupported() {
    // Ogg Opus: symphonia has no Opus decoder (Media Foundation's job).
    let err = open(fixture("tone_48k_mono.opus")).err().unwrap();
    assert_eq!(err, DecodeError::Unsupported);
    assert_eq!(err.to_string(), "unsupported audio format");
}

/// Corrupts `len` bytes at `at` (fraction of the file) of a fixture copy.
fn damaged_copy(tmp: &TempDir, name: &str, at: f64, len: usize) -> PathBuf {
    let mut bytes = std::fs::read(fixture(name)).unwrap();
    let start = (bytes.len() as f64 * at) as usize;
    for (i, b) in bytes[start..start + len].iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(37) ^ 0x5A;
    }
    let p = tmp.path(&format!("damaged_{name}"));
    std::fs::write(&p, bytes).unwrap();
    p
}

#[test]
fn damaged_packets_are_skipped() {
    let tmp = TempDir::new("damaged");
    for (name, ch) in [
        ("tone_44k_stereo.mp3", 2usize),
        ("tone_44k_stereo.flac", 2),
        // (Not the Ogg fixtures: a one-second Ogg file is a single page,
        // and a page with a bad checksum is dropped whole.)
        ("tone_44k_stereo_aac.m4a", 2),
        ("tone_44k_stereo_alac.m4a", 2),
        ("tone_44k_stereo.aac", 2),
    ] {
        let p = damaged_copy(&tmp, name, 0.5, 600);
        let mut d = open(&p).unwrap_or_else(|e| panic!("{name}: {e}"));
        let all = decode_all(d.as_mut());
        let frames = all.len() / ch;
        // Most of the audio survives the damage.
        assert!(frames > 30000, "{name}: only {frames} frames");
        assert!(all.iter().all(|v| v.is_finite()), "{name}");
        // Seeking across the damage still works.
        assert!(d.seek(1000), "{name}");
        let mut buf = vec![0f32; 100 * ch];
        assert_eq!(d.read(&mut buf), 100, "{name}");
    }
}

#[test]
fn truncated_files_decode_what_is_there() {
    let tmp = TempDir::new("truncated");
    for name in [
        "tone_44k_stereo.mp3",
        "tone_44k_stereo.flac",
        "tone_44k_stereo.ogg",
        "tone_44k_stereo.wav",
        "tone_44k_stereo_alac.m4a",
    ] {
        let bytes = std::fs::read(fixture(name)).unwrap();
        let p = tmp.path(&format!("half_{name}"));
        std::fs::write(&p, &bytes[..bytes.len() / 2]).unwrap();
        match open(&p) {
            Ok(mut d) => {
                let all = decode_all(d.as_mut());
                assert!(all.len() / 2 < 44100, "{name}");
                // Seeking past the real end does not hang or panic.
                let len = d.info().length_frames;
                d.seek(len.saturating_sub(10));
                let mut buf = [0f32; 64];
                d.read(&mut buf);
            }
            Err(e) => assert!(!e.to_string().is_empty()),
        }
    }
}

#[test]
fn small_and_odd_read_buffers() {
    let mut d = open(fixture("tone_44k_stereo.flac")).unwrap();
    let all = decode_all(d.as_mut());
    assert!(d.seek(0));
    // One frame at a time for a while, then a buffer that is not a whole
    // number of frames: only whole frames are written.
    let mut got = Vec::new();
    let mut one = [0f32; 2];
    for _ in 0..5000 {
        assert_eq!(d.read(&mut one), 1);
        got.extend_from_slice(&one);
    }
    let mut odd = [0f32; 7];
    assert_eq!(d.read(&mut odd), 3);
    got.extend_from_slice(&odd[..6]);
    assert_eq!(odd[6], 0.0);
    assert_eq!(&got[..], &all[..got.len()]);
    // A buffer smaller than one frame reads nothing but is not EOF.
    assert_eq!(d.read(&mut one[..1]), 0);
    assert_eq!(d.read(&mut one), 1);
    assert_eq!(&one[..], &all[got.len()..got.len() + 2]);
}

// -- fallback hook ----------------------------------------------------------

/// A decoder that yields `frames` frames of silence (fallback tests).
struct Silence {
    info: DecoderInfo,
    pos: u64,
}

impl Decoder for Silence {
    fn info(&self) -> &DecoderInfo {
        &self.info
    }
    fn read(&mut self, out: &mut [f32]) -> usize {
        let ch = self.info.channels as usize;
        let n = ((out.len() / ch) as u64).min(self.info.length_frames - self.pos) as usize;
        out[..n * ch].fill(0.0);
        self.pos += n as u64;
        n
    }
    fn seek(&mut self, frame: u64) -> bool {
        self.pos = frame.min(self.info.length_frames);
        true
    }
}

static REFUSALS: AtomicUsize = AtomicUsize::new(0);
static ACCEPTS: AtomicUsize = AtomicUsize::new(0);

fn is_marked(path: &Path, marker: &str) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.contains(marker))
}

fn refusing_factory(path: &Path) -> Result<Box<dyn Decoder>, DecodeError> {
    if is_marked(path, "fallback-test") {
        REFUSALS.fetch_add(1, Ordering::SeqCst);
        return Err(DecodeError::Platform("fake decoder refuses".to_owned()));
    }
    Err(DecodeError::Unsupported)
}

fn accepting_factory(path: &Path) -> Result<Box<dyn Decoder>, DecodeError> {
    if is_marked(path, "fallback-test-accept") {
        ACCEPTS.fetch_add(1, Ordering::SeqCst);
        return Ok(Box::new(Silence {
            info: DecoderInfo {
                sample_rate: 48000,
                channels: 2,
                length_frames: 480,
                bitrate_kbps: 0,
                codec: "FAKE",
            },
            pos: 0,
        }));
    }
    Err(DecodeError::Unsupported)
}

fn late_factory(_: &Path) -> Result<Box<dyn Decoder>, DecodeError> {
    Err(DecodeError::Unsupported)
}

fn panicking_factory(path: &Path) -> Result<Box<dyn Decoder>, DecodeError> {
    if is_marked(path, "fallback-test-panic") {
        panic!("platform decoder bug");
    }
    Err(DecodeError::Unsupported)
}

#[test]
fn registry_priority_and_fallback() {
    let tmp = TempDir::new("fallback");
    register_fallback("test-refuse", refusing_factory);
    // symphonia opens what it can without asking the fallbacks.
    let wav = tmp.path("fallback-test.wav");
    write_wav16(&wav, 44100, 2, 1000);
    let before = REFUSALS.load(Ordering::SeqCst);
    assert!(open(&wav).is_ok());
    assert_eq!(REFUSALS.load(Ordering::SeqCst), before);

    // A file symphonia cannot decode goes to the fallbacks; the platform
    // decoder's explanation beats "unsupported".
    let opus = tmp.path("fallback-test.opus");
    std::fs::copy(fixture("tone_48k_mono.opus"), &opus).unwrap();
    let err = open(&opus).err().unwrap();
    assert_eq!(REFUSALS.load(Ordering::SeqCst), before + 1);
    assert_eq!(
        err,
        DecodeError::Platform("fake decoder refuses".to_owned())
    );
    assert_eq!(err.to_string(), "fake decoder refuses");

    // A factory registered under two names is tried once.
    register_fallback("test-refuse-again", refusing_factory);
    assert!(open(&opus).is_err());
    assert_eq!(REFUSALS.load(Ordering::SeqCst), before + 2);

    // A fallback that can open it wins.
    register_fallback("test-accept", accepting_factory);
    let wma = tmp.path("fallback-test-accept.wma");
    std::fs::copy(fixture("tone_48k_mono.opus"), &wma).unwrap();
    let mut d = open(&wma).unwrap();
    assert_eq!(d.info().codec, "FAKE");
    let mut buf = [1f32; 1000];
    assert_eq!(d.read(&mut buf), 480);
    assert_eq!(ACCEPTS.load(Ordering::SeqCst), 1);

    // Re-registering a name replaces it: the refusing factory is gone.
    register_fallback("test-refuse", late_factory);
    register_fallback("test-refuse-again", late_factory);
    let n = REFUSALS.load(Ordering::SeqCst);
    assert_eq!(open(&opus).err(), Some(DecodeError::Unsupported));
    assert_eq!(REFUSALS.load(Ordering::SeqCst), n);

    // A panicking platform decoder is contained.
    register_fallback("test-panic", panicking_factory);
    let bad = tmp.path("fallback-test-panic.ac3");
    std::fs::write(&bad, b"not really ac3").unwrap();
    assert!(open(&bad).is_err());
}

#[test]
fn concurrent_open() {
    let tmp = TempDir::new("concurrent");
    let wav = tmp.path("src.wav");
    write_wav16(&wav, 44100, 2, 44100);
    let ok = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for t in 0..4 {
            let (wav, ok) = (&wav, &ok);
            s.spawn(move || {
                for i in 0..10 {
                    if t == 0 && i == 5 {
                        register_fallback("late", late_factory);
                    }
                    let flac = open(fixture("tone_44k_stereo.flac"));
                    if let (Ok(d), Ok(f)) = (open(wav), flac) {
                        if d.info().length_frames == 44100 && f.info().length_frames == 44100 {
                            ok.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                }
            });
        }
    });
    assert_eq!(ok.load(Ordering::SeqCst), 40);
}

#[test]
fn decoders_move_between_threads() {
    let mut d = open(fixture("tone_44k_stereo.mp3")).unwrap();
    let n = std::thread::spawn(move || decode_all(d.as_mut()).len())
        .join()
        .unwrap();
    assert_eq!(n, 88200);
}

// -- MP4 gapless parsing ----------------------------------------------------

#[test]
fn itunsmpb_parsing() {
    let text = b" 00000000 00000840 000001CA 00000000003F31F6 00000000 00000000";
    assert_eq!(parse_itunsmpb(text), Some((0x840, 0x1CA, 0x3F31F6)));
    assert_eq!(parse_itunsmpb(b""), None);
    assert_eq!(parse_itunsmpb(b" 00000000 zz 00 00"), None);
    assert_eq!(parse_itunsmpb(&[0xFF, 0xFE]), None);
}

#[test]
fn mp4_gapless_rules() {
    let track = Mp4Track {
        id: 1,
        media_timescale: 44100,
        media_duration: 45124,
        edit: Some((1000, 1024)),
    };
    let scan = Mp4Scan {
        movie_timescale: 1000,
        tracks: Vec::new(),
        itunsmpb: None,
    };
    // A millisecond edit list: the exact length is the media duration.
    assert_eq!(
        mp4_gapless_from(&scan, &track),
        Some(Mp4Gapless {
            timescale: 44100,
            lead: 1024,
            length: Some(44100)
        })
    );
    // A shorter edit really cuts.
    let cut = Mp4Track {
        edit: Some((500, 1024)),
        ..track
    };
    let g = mp4_gapless_from(&scan, &cut).unwrap();
    assert_eq!(g.length, Some(22050));
    // No edit: iTunSMPB.
    let plain = Mp4Track {
        id: 1,
        media_timescale: 48000,
        media_duration: 49152,
        edit: None,
    };
    let tagged = Mp4Scan {
        itunsmpb: Some((1024, 128, 48000)),
        ..scan
    };
    assert_eq!(
        mp4_gapless_from(&tagged, &plain),
        Some(Mp4Gapless {
            timescale: 48000,
            lead: 1024,
            length: Some(48000)
        })
    );
    // An edit list with no delay defers to iTunSMPB.
    let zero_edit = Mp4Track {
        edit: Some((1000, 0)),
        ..plain
    };
    assert_eq!(mp4_gapless_from(&tagged, &zero_edit).unwrap().lead, 1024);
    // Nothing known.
    let bare = Mp4Scan::default();
    assert_eq!(mp4_gapless_from(&bare, &plain), None);
    // Missing timescale.
    let broken = Mp4Track {
        media_timescale: 0,
        ..plain
    };
    assert_eq!(mp4_gapless_from(&tagged, &broken), None);
}

#[test]
fn mp4_scan_of_fixtures() {
    let g = read_mp4_gapless(&fixture("tone_44k_stereo_aac.m4a"), 1).unwrap();
    assert_eq!((g.lead, g.length), (1024, Some(44100)));
    let g = read_mp4_gapless(&fixture("tone_48k_mono_aac_itunsmpb.m4a"), 1).unwrap();
    assert_eq!((g.lead, g.length), (1024, Some(48000)));
    // Not an MP4 at all: nothing found, no error.
    assert_eq!(read_mp4_gapless(&fixture("tone_44k_stereo.flac"), 1), None);
}

#[test]
fn error_display() {
    assert_eq!(DecodeError::NotFound.to_string(), "file not found");
    assert_eq!(
        DecodeError::Corrupt("bad header").to_string(),
        "corrupt audio file: bad header"
    );
    assert!(DecodeError::Io(io::ErrorKind::PermissionDenied)
        .to_string()
        .starts_with("cannot read file"));
}

/// An ID3v2.3 tag holding a "picture" full of MPEG frame-sync look-alikes.
fn id3v2_with_fake_picture() -> Vec<u8> {
    let mut apic = Vec::new();
    apic.push(0u8); // text encoding
    apic.extend_from_slice(b"image/jpeg\0");
    apic.push(3); // front cover
    apic.push(0); // empty description
    for i in 0..20000u32 {
        apic.extend_from_slice(&[0xFF, 0xFB, 0x90, (i % 251) as u8]);
    }
    let mut frame = Vec::new();
    frame.extend_from_slice(b"APIC");
    frame.extend_from_slice(&(apic.len() as u32).to_be_bytes());
    frame.extend_from_slice(&[0, 0]);
    frame.extend_from_slice(&apic);
    let title = "夜曲 テスト".as_bytes();
    frame.extend_from_slice(b"TIT2");
    frame.extend_from_slice(&(title.len() as u32 + 1).to_be_bytes());
    frame.extend_from_slice(&[0, 0, 3]); // flags, UTF-8
    frame.extend_from_slice(title);
    let n = frame.len() as u32;
    let mut tag = b"ID3\x03\x00\x00".to_vec();
    tag.extend_from_slice(&[
        ((n >> 21) & 0x7F) as u8,
        ((n >> 14) & 0x7F) as u8,
        ((n >> 7) & 0x7F) as u8,
        (n & 0x7F) as u8,
    ]);
    tag.extend_from_slice(&frame);
    tag
}

#[test]
fn mp3_with_large_id3_tags() {
    let tmp = TempDir::new("id3");
    let mut bytes = id3v2_with_fake_picture();
    bytes.extend_from_slice(&std::fs::read(fixture("tone_44k_stereo.mp3")).unwrap());
    let mut v1 = b"TAG".to_vec();
    v1.resize(128, b' ');
    bytes.extend_from_slice(&v1);
    let p = tmp.path("tagged.mp3");
    std::fs::write(&p, bytes).unwrap();
    let mut d = open(&p).unwrap();
    assert_eq!(d.info().codec, "MP3");
    assert_eq!(d.info().length_frames, 44100);
    let all = decode_all(d.as_mut());
    assert_eq!(all.len(), 88200);
    assert!((f64::from(all[2000]) - tone(1000, 0, 44100)).abs() < 0.03);
    assert!(d.seek(20000));
    let mut buf = [0f32; 200];
    assert_eq!(d.read(&mut buf), 100);
    assert!(max_diff(&buf, &all[40000..40200]) <= 1e-4);
}

/// A tagless MP3 of silent frames: `big` frames at 320 kbit/s, then
/// `small` frames at 32 kbit/s (44.1 kHz stereo), then an ID3v1 tag.
fn synthetic_mp3(big: usize, small: usize) -> Vec<u8> {
    let mut v = Vec::new();
    for (count, idx, size) in [(big, 14u8, 1044usize), (small, 1, 104)] {
        for _ in 0..count {
            let start = v.len();
            v.extend_from_slice(&[0xFF, 0xFB, idx << 4, 0x00]);
            v.resize(start + size, 0);
        }
    }
    let mut tag = b"TAG".to_vec();
    tag.resize(128, b' ');
    v.extend_from_slice(&tag);
    v
}

#[test]
fn mpeg_header_parsing() {
    let h = MpegHeader::parse([0xFF, 0xFB, 0x90, 0x64]).unwrap(); // 128k 44.1k
    assert_eq!(
        (h.version, h.layer, h.sample_rate, h.size, h.samples),
        (3, 1, 44100, 417, 1152)
    );
    let h = MpegHeader::parse([0xFF, 0xFB, 0x92, 0xC4]).unwrap(); // padded, mono
    assert_eq!((h.size, h.mono), (418, true));
    let h = MpegHeader::parse([0xFF, 0xF3, 0x84, 0xC4]).unwrap(); // MPEG-2 64k 24k
    assert_eq!(
        (h.version, h.sample_rate, h.size, h.samples),
        (2, 24000, 192, 576)
    );
    for bad in [
        [0xFF, 0xFB, 0xF0, 0x00], // bitrate 15
        [0xFF, 0xFB, 0x0C, 0x00], // sample rate 3
        [0xFF, 0xEB, 0x90, 0x00], // reserved version
        [0xFF, 0xF9, 0x90, 0x00], // reserved layer
        [0xFE, 0xFB, 0x90, 0x00], // no sync
        *b"TAG ",
    ] {
        assert_eq!(MpegHeader::parse(bad), None, "{bad:?}");
    }
}

#[test]
fn mp3_without_info_header_is_counted_exactly() {
    let tmp = TempDir::new("mp3scan");
    // The fixture: symphonia only estimates, the scan counts 40 frames.
    assert_eq!(
        mp3_scan(&fixture("tone_44k_stereo_noinfo.mp3")),
        Some(40 * 1152)
    );
    // With an Info header the scan defers to symphonia.
    assert_eq!(mp3_scan(&fixture("tone_44k_stereo.mp3")), None);
    assert_eq!(mp3_scan(&fixture("tone_44k_stereo.flac")), None);

    // Big frames first make symphonia's bitrate estimate far too short;
    // the whole stream must still play and seek.
    let p = tmp.path("vbr_like.mp3");
    std::fs::write(&p, synthetic_mp3(20, 200)).unwrap();
    assert_eq!(mp3_scan(&p), Some(220 * 1152));
    let mut d = open(&p).unwrap();
    assert_eq!(d.info().length_frames, 220 * 1152);
    let all = decode_all(d.as_mut());
    assert_eq!(all.len() / 2, 220 * 1152);
    assert!(d.seek(210 * 1152));
    let mut buf = vec![0f32; 2 * 2000];
    assert_eq!(d.read(&mut buf), 2000);
    assert!(d.seek(5));
    assert_eq!(d.read(&mut buf), 2000);

    // Damage between frames is skipped by the scan.
    let mut bytes = synthetic_mp3(0, 100);
    bytes.splice(50 * 104..50 * 104, [0x12u8; 37]);
    let p = tmp.path("gap.mp3");
    std::fs::write(&p, bytes).unwrap();
    assert_eq!(mp3_scan(&p), Some(100 * 1152));
}

/// A 320 kbit/s 44.1 kHz stereo frame holding a Xing header without a frame
/// count, with a LAME extension carrying `(delay, padding)` if given.
fn xing_frame_without_count(lame: Option<(u32, u32)>) -> Vec<u8> {
    let mut v = vec![0xFF, 0xFB, 0xE0, 0x00];
    v.resize(4 + 32, 0); // side information, all zero
    v.extend_from_slice(b"Xing");
    v.extend_from_slice(&0u32.to_be_bytes()); // flags: no fields
    if let Some((delay, padding)) = lame {
        v.extend_from_slice(b"LAME3.100");
        v.extend_from_slice(&[0, 0]); // revision, lowpass
        v.extend_from_slice(&[0; 4 + 2 + 2]); // peak, radio and audiophile gain
        v.extend_from_slice(&[0, 0]); // encoding flags, ABR rate
        let trim = (delay << 12) | padding;
        v.extend_from_slice(&trim.to_be_bytes()[1..]);
        v.extend_from_slice(&[0; 1 + 1 + 2 + 4 + 2]); // misc .. music CRC
        v.extend_from_slice(&[0, 0]); // tag CRC 0: "not checked"
    }
    v.resize(1044, 0);
    v
}

#[test]
fn mp3_xing_without_frame_count_is_counted() {
    let tmp = TempDir::new("xing_nocount");
    let audio = synthetic_mp3(0, 100);
    // Plain Xing header: it is not audio, the 100 frames after it are.
    let mut bytes = xing_frame_without_count(None);
    bytes.extend_from_slice(&audio);
    let p = tmp.path("xing.mp3");
    std::fs::write(&p, &bytes).unwrap();
    assert_eq!(mp3_scan(&p), Some(100 * 1152));
    let mut d = open(&p).unwrap();
    assert_eq!(d.info().length_frames, 100 * 1152);
    assert_eq!(decode_all(d.as_mut()).len() / 2, 100 * 1152);
    assert!(d.seek(50 * 1152));
    let mut buf = [0f32; 200];
    assert_eq!(d.read(&mut buf), 100);

    // With a LAME extension, its delay and padding are trimmed (symphonia
    // adds the 529-frame decoder delay to both).
    let mut bytes = xing_frame_without_count(Some((576, 1000)));
    bytes.extend_from_slice(&audio);
    let p = tmp.path("lame.mp3");
    std::fs::write(&p, &bytes).unwrap();
    let mut d = open(&p).unwrap();
    let want = 100 * 1152 - 576 - 1000;
    assert_eq!(d.info().length_frames, want);
    assert_eq!(decode_all(d.as_mut()).len() / 2, want as usize);
    assert!(d.seek(want - 10));
    assert_eq!(d.read(&mut buf), 10);
}

#[test]
fn mp3_first_frame_classification() {
    let first = MpegHeader::parse([0xFF, 0xFB, 0xE0, 0x00]).unwrap();
    let plain = xing_frame_without_count(None);
    assert_eq!(mp3_tag(&plain, &first), Mp3Tag::Uncounted);
    // With a frame count (flag 1 and the field).
    let mut counted = plain.clone();
    counted[40..44].copy_from_slice(&1u32.to_be_bytes());
    counted[44..48].copy_from_slice(&100u32.to_be_bytes());
    assert_eq!(mp3_tag(&counted, &first), Mp3Tag::Counted);
    // Fields announced but cut off: symphonia ignores such a tag.
    counted[40..44].copy_from_slice(&15u32.to_be_bytes());
    assert_eq!(mp3_tag(&counted[..100], &first), Mp3Tag::Audio);
    // Side information that is not zero: audio, not a tag.
    let mut audio = plain.clone();
    audio[10] = 1;
    assert_eq!(mp3_tag(&audio, &first), Mp3Tag::Audio);
    // VBRI (version 1) 32 bytes after the header.
    let mut vbri = vec![0u8; 1044];
    vbri[..4].copy_from_slice(&[0xFF, 0xFB, 0xE0, 0x00]);
    vbri[36..40].copy_from_slice(b"VBRI");
    vbri[41] = 1;
    assert_eq!(mp3_tag(&vbri, &first), Mp3Tag::Counted);
    vbri[41] = 2;
    assert_eq!(mp3_tag(&vbri, &first), Mp3Tag::Audio);
    // Layer II frames never carry these tags.
    let layer2 = MpegHeader::parse([0xFF, 0xFD, 0xE0, 0x00]).unwrap();
    assert_eq!(mp3_tag(&plain, &layer2), Mp3Tag::Audio);
}

/// Open and seek timings for long files named in `WP_BENCH_FILES`
/// (separated by `;`). Run with
/// `WP_BENCH_FILES=a.mp3;b.flac cargo test --release -p wp-audio bench_decoder -- --ignored --nocapture`.
#[test]
#[ignore]
fn bench_decoder_open_and_seek() {
    let Ok(files) = std::env::var("WP_BENCH_FILES") else {
        return;
    };
    for f in files.split(';').filter(|f| !f.is_empty()) {
        let t = std::time::Instant::now();
        let mut d = match open(f) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("{f}: {e}");
                continue;
            }
        };
        let open_ms = t.elapsed().as_secs_f64() * 1e3;
        let len = d.info().length_frames;
        let ch = d.info().channels as usize;
        let mut buf = vec![0f32; 1024 * ch];
        let targets = [len * 9 / 10, len / 10, len / 2, 1000, len * 3 / 4, len / 4];
        let t = std::time::Instant::now();
        for &target in &targets {
            assert!(d.seek(target));
            assert!(d.read(&mut buf) > 0);
        }
        let seek_ms = t.elapsed().as_secs_f64() * 1e3 / targets.len() as f64;
        let t = std::time::Instant::now();
        assert!(d.seek(0));
        let mut frames = 0u64;
        loop {
            let n = d.read(&mut buf);
            if n == 0 {
                break;
            }
            frames += n as u64;
        }
        let secs = t.elapsed().as_secs_f64();
        eprintln!(
            "{f}: {} {} Hz {} ch, {} frames (decoded {frames}), {} kbps; open {open_ms:.1} ms, \
             seek {seek_ms:.2} ms, decode {:.0}x real time",
            d.info().codec,
            d.info().sample_rate,
            ch,
            len,
            d.info().bitrate_kbps,
            frames as f64 / f64::from(d.info().sample_rate) / secs
        );
    }
}

/// Random damage anywhere in every fixture (overwritten runs, cut tails,
/// flipped header bytes): `open`, `read` and `seek` always return (no
/// panic escapes the fence, no endless loop), reads keep the contract (never
/// past the length, whole frames, finite samples) and an open decoder
/// reports a usable format.
#[test]
fn random_damage_never_panics_or_hangs() {
    let tmp = TempDir::new("random_damage");
    let names = [
        "tone_44k_stereo.mp3",
        "tone_44k_stereo_noinfo.mp3",
        "tone_44k_stereo.flac",
        "tone_44k_stereo.ogg",
        "tone_44k_stereo.wav",
        "tone_44k_stereo.aac",
        "tone_44k_stereo_aac.m4a",
        "tone_44k_stereo_alac.m4a",
        "tone_48k_mono.aiff",
        "tone_48k_mono_aac_itunsmpb.m4a",
    ];
    let mut x = 0x2545_F491u32;
    let mut rnd = move || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x
    };
    let t0 = std::time::Instant::now();
    for round in 0..12 {
        for name in names {
            let mut bytes = std::fs::read(fixture(name)).unwrap();
            let len = bytes.len();
            match round % 4 {
                // A run of garbage somewhere (the headers included).
                0 | 1 => {
                    let at = rnd() as usize % len;
                    let n = (1 + rnd() as usize % 2000).min(len - at);
                    for b in &mut bytes[at..at + n] {
                        *b = rnd() as u8;
                    }
                }
                // A few flipped bytes in the first 4 KiB (headers, tables).
                2 => {
                    for _ in 0..8 {
                        let at = rnd() as usize % len.min(4096);
                        bytes[at] ^= 1 << (rnd() % 8);
                    }
                }
                // Cut anywhere.
                _ => bytes.truncate(rnd() as usize % len),
            }
            let p = tmp.path(&format!("r{round}_{name}"));
            std::fs::write(&p, &bytes).unwrap();
            let Ok(mut d) = open(&p) else {
                continue;
            };
            let info = d.info().clone();
            assert!(info.sample_rate > 0 && info.channels > 0, "{round} {name}");
            let ch = info.channels as usize;
            let mut buf = vec![0f32; 999 * ch + 1];
            let mut total = 0u64;
            for _ in 0..10_000 {
                let n = d.read(&mut buf);
                if n == 0 {
                    break;
                }
                assert!(n <= buf.len() / ch, "{round} {name}");
                assert!(
                    buf[..n * ch].iter().all(|v| v.is_finite()),
                    "{round} {name}"
                );
                total += n as u64;
            }
            if info.length_frames > 0 {
                assert!(total <= info.length_frames, "{round} {name}");
            }
            for _ in 0..4 {
                let target = u64::from(rnd()) % (info.length_frames.max(1) * 2);
                if d.seek(target) {
                    let n = d.read(&mut buf);
                    if info.length_frames > 0 {
                        let at = target.min(info.length_frames);
                        assert!(n as u64 <= info.length_frames - at, "{round} {name}");
                    }
                }
            }
        }
    }
    assert!(t0.elapsed().as_secs() < 60, "{:?}", t0.elapsed());
}
