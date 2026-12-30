// Tests for the audio engine. Almost everything runs in offline mode
// (EngineOptions::offline + render_offline), which executes the output
// callback on the test thread and makes the output deterministic. A few
// tests use `NullOutput` below: a real-time paced output with its own audio
// thread, which can also simulate a lost device and a default-device change.
//
// Most fixtures are float WAV files whose left channel encodes the source
// frame index ((index + 1) / 2^20) and whose right channel is 1.0, so the
// source frame of every output frame can be recovered exactly as L / R even
// while a fade is applied.

use super::*;
use crate::decoder::{register_fallback, DecodeError};
use crate::output::{Output, OutputError, StartError};

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Once;

const SCALE: f64 = 1_048_576.0; // 2^20
const RATE: u32 = 48_000;

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// A directory under the system temp dir, unique to the test, removed on
/// drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(test: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("wp_audio_engine_{}_{}", std::process::id(), test));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// IEEE float WAV.
fn write_wav(path: &str, rate: u32, ch: u16, data: &[f32]) {
    let bytes = (data.len() * 4) as u32;
    let mut s = Vec::with_capacity(44 + data.len() * 4);
    s.extend_from_slice(b"RIFF");
    s.extend_from_slice(&(36 + bytes).to_le_bytes());
    s.extend_from_slice(b"WAVEfmt ");
    s.extend_from_slice(&16u32.to_le_bytes());
    s.extend_from_slice(&3u16.to_le_bytes()); // WAVE_FORMAT_IEEE_FLOAT
    s.extend_from_slice(&ch.to_le_bytes());
    s.extend_from_slice(&rate.to_le_bytes());
    s.extend_from_slice(&(rate * u32::from(ch) * 4).to_le_bytes());
    s.extend_from_slice(&(ch * 4).to_le_bytes());
    s.extend_from_slice(&32u16.to_le_bytes());
    s.extend_from_slice(b"data");
    s.extend_from_slice(&bytes.to_le_bytes());
    for v in data {
        s.extend_from_slice(&v.to_le_bytes());
    }
    std::fs::write(path, s).unwrap();
}

/// Index-encoded stereo file: L = (base + i + 1) / 2^20, R = 1.
fn index_file(dir: &TempDir, name: &str, frames: u32, base: u32, rate: u32) -> String {
    let mut d = Vec::with_capacity(frames as usize * 2);
    for i in 0..frames {
        d.push((f64::from(base + i + 1) / SCALE) as f32);
        d.push(1.0);
    }
    let p = dir.path(name);
    write_wav(&p, rate, 2, &d);
    p
}

fn sine_file(
    dir: &TempDir,
    name: &str,
    rate: u32,
    ch: u16,
    freq: f64,
    secs: f64,
    amp: f32,
) -> String {
    let frames = (secs * f64::from(rate)) as usize;
    let mut d = Vec::with_capacity(frames * ch as usize);
    for i in 0..frames {
        let v = amp * (2.0 * std::f64::consts::PI * freq * i as f64 / f64::from(rate)).sin() as f32;
        for _ in 0..ch {
            d.push(v);
        }
    }
    let p = dir.path(name);
    write_wav(&p, rate, ch, &d);
    p
}

fn const_file(dir: &TempDir, name: &str, frames: usize, v: f32) -> String {
    let p = dir.path(name);
    write_wav(&p, RATE, 2, &vec![v; frames * 2]);
    p
}

fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
        .join(name)
        .to_str()
        .unwrap()
        .to_owned()
}

/// Source frame index of output frame `k`, or -1 for silence.
fn idx(out: &[f32], k: usize) -> i64 {
    let (l, r) = (out[2 * k], out[2 * k + 1]);
    if r < 1e-4 {
        return -1;
    }
    (f64::from(l) / f64::from(r) * SCALE).round() as i64 - 1
}

fn trk(id: u64, path: &str) -> EngineTrack {
    EngineTrack::new(id, path)
}

// ---------------------------------------------------------------------------
// A synthetic decoder: slow to open, optionally not seekable
// ---------------------------------------------------------------------------

/// Files named `*.wpfake` hold `key=value` words: `rate`, `ch`, `frames`,
/// `base` (index offset), `delay` (ms spent in open), `seek` (0 = cannot
/// seek), `len` (0 = length unknown), `rdelay` (µs spent in every read). They decode to index-encoded audio
/// like `index_file` (mono: the index channel only).
struct FakeDecoder {
    info: DecoderInfo,
    frames: u64,
    base: u64,
    pos: u64,
    seekable: bool,
    /// Microseconds spent in every `read`.
    read_delay: u64,
}

impl Decoder for FakeDecoder {
    fn info(&self) -> &DecoderInfo {
        &self.info
    }

    fn read(&mut self, out: &mut [f32]) -> usize {
        if self.read_delay > 0 {
            thread::sleep(Duration::from_micros(self.read_delay));
        }
        let ch = self.info.channels as usize;
        let n = ((out.len() / ch) as u64).min(self.frames - self.pos) as usize;
        for (i, f) in out[..n * ch].chunks_exact_mut(ch).enumerate() {
            f[0] = ((self.base + self.pos + i as u64 + 1) as f64 / SCALE) as f32;
            for c in &mut f[1..] {
                *c = 1.0;
            }
        }
        self.pos += n as u64;
        n
    }

    fn seek(&mut self, frame: u64) -> bool {
        if !self.seekable {
            self.pos = self.frames / 3; // "unspecified"
            return false;
        }
        self.pos = frame.min(self.frames);
        true
    }
}

fn fake_factory(path: &Path) -> Result<Box<dyn Decoder>, DecodeError> {
    if path.extension().and_then(|e| e.to_str()) != Some("wpfake") {
        return Err(DecodeError::Unsupported);
    }
    let text = std::fs::read_to_string(path).map_err(|_| DecodeError::NotFound)?;
    let get = |key: &str, default: u64| {
        text.split_whitespace()
            .filter_map(|w| w.split_once('='))
            .find(|(k, _)| *k == key)
            .and_then(|(_, v)| v.parse().ok())
            .unwrap_or(default)
    };
    let delay = get("delay", 0);
    if delay > 0 {
        // Tell the test the slow open has begun (see `wait_opening`).
        let mut marker = path.as_os_str().to_owned();
        marker.push(".opening");
        let _ = std::fs::write(marker, b"");
        thread::sleep(Duration::from_millis(delay));
    }
    let frames = get("frames", 48_000);
    Ok(Box::new(FakeDecoder {
        info: DecoderInfo {
            sample_rate: get("rate", 48_000) as u32,
            channels: get("ch", 2) as u32,
            length_frames: if get("len", 1) == 0 { 0 } else { frames },
            bitrate_kbps: 0,
            codec: "FAKE",
        },
        frames,
        base: get("base", 0),
        pos: 0,
        seekable: get("seek", 1) != 0,
        read_delay: get("rdelay", 0),
    }))
}

/// Waits until the decode thread has started opening the slow fake file
/// `path`.
fn wait_opening(path: &str) {
    let marker = format!("{path}.opening");
    let until = Instant::now() + Duration::from_secs(10);
    while !Path::new(&marker).exists() && Instant::now() < until {
        thread::sleep(Duration::from_millis(1));
    }
    assert!(Path::new(&marker).exists(), "the open never started");
}

fn fake_file(dir: &TempDir, name: &str, params: &str) -> String {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| register_fallback("engine-test-fake", fake_factory));
    let p = dir.path(&format!("{name}.wpfake"));
    std::fs::write(&p, format!("WPFAKE {params}\n")).unwrap();
    p
}

// ---------------------------------------------------------------------------
// A real-time paced output with no device
// ---------------------------------------------------------------------------

/// Controls and observes a `NullOutput` from a test.
#[derive(Default)]
struct NullCtl {
    /// Rate of the next `open`.
    rate: AtomicU32,
    fail_open: AtomicBool,
    fail_start: AtomicBool,
    /// Simulate a lost device at the next period.
    lose: AtomicBool,
    /// Stop calling `render` (a stream that stopped signalling), without
    /// reporting anything, until stopped.
    hang: AtomicBool,
    opens: AtomicU32,
    closes: AtomicU32,
    starts: AtomicU32,
    stops: AtomicU32,
    renders: AtomicU64,
    /// What the backend says of the delay to the speakers, in ms (0 = it
    /// says nothing).
    ahead_ms: AtomicU32,
    /// Largest absolute sample of the latest period (f32 bits).
    peak: AtomicU32,
    events: Mutex<Option<DeviceEvents>>,
}

impl NullCtl {
    fn new(rate: u32) -> Arc<Self> {
        let c = NullCtl::default();
        c.rate.store(rate, Ordering::SeqCst);
        Arc::new(c)
    }

    fn peak(&self) -> f32 {
        f32::from_bits(self.peak.load(Ordering::SeqCst))
    }

    /// The system default device changes to one running at `rate`.
    fn change_default(&self, rate: u32) {
        self.rate.store(rate, Ordering::SeqCst);
        if let Some(e) = lock(&self.events).as_ref() {
            e.default_device_changed();
        }
    }
}

struct Running {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<Renderer>,
}

/// Renders 10 ms periods on its own thread, paced by the wall clock, and
/// discards them. The reference implementation of the `Output` threading
/// contract.
struct NullOutput {
    ctl: Arc<NullCtl>,
    rate: u32,
    running: Option<Running>,
}

impl NullOutput {
    fn new(ctl: Arc<NullCtl>) -> Self {
        NullOutput {
            ctl,
            rate: 0,
            running: None,
        }
    }
}

impl Output for NullOutput {
    fn open(&mut self, events: DeviceEvents) -> Result<u32, OutputError> {
        self.ctl.opens.fetch_add(1, Ordering::SeqCst);
        if self.ctl.fail_open.load(Ordering::SeqCst) {
            return Err(OutputError::new("no output device (simulated)"));
        }
        self.rate = self.ctl.rate.load(Ordering::SeqCst);
        *lock(&self.ctl.events) = Some(events);
        Ok(self.rate)
    }

    fn start(&mut self, mut renderer: Renderer) -> Result<(), StartError> {
        self.ctl.starts.fetch_add(1, Ordering::SeqCst);
        if self.ctl.fail_start.load(Ordering::SeqCst) {
            return Err(StartError {
                error: OutputError::new("device busy (simulated)"),
                renderer,
            });
        }
        let stop = Arc::new(AtomicBool::new(false));
        let ctl = Arc::clone(&self.ctl);
        let events = lock(&self.ctl.events).clone();
        let period_frames = (self.rate / 100).max(1) as usize;
        let period = Duration::from_secs_f64(period_frames as f64 / f64::from(self.rate));
        let thread_stop = Arc::clone(&stop);
        let handle = thread::Builder::new()
            .name("null-output".to_owned())
            .spawn(move || {
                let mut buf = vec![0f32; period_frames * 2];
                let t0 = Instant::now();
                let mut n = 0u32;
                while !thread_stop.load(Ordering::SeqCst) {
                    let lose = ctl.lose.swap(false, Ordering::SeqCst);
                    if lose || ctl.hang.swap(false, Ordering::SeqCst) {
                        if let Some(e) = events.as_ref().filter(|_| lose) {
                            e.device_lost("device unplugged (simulated)");
                        }
                        while !thread_stop.load(Ordering::SeqCst) {
                            thread::park();
                        }
                        break;
                    }
                    let ahead = ctl.ahead_ms.load(Ordering::SeqCst);
                    if ahead > 0 && renderer.wants_ahead() {
                        renderer.set_ahead(Duration::from_millis(ahead.into()));
                    }
                    renderer.render(&mut buf);
                    let peak = buf.iter().fold(0f32, |m, x| m.max(x.abs()));
                    ctl.peak.store(peak.to_bits(), Ordering::SeqCst);
                    ctl.renders.fetch_add(1, Ordering::Relaxed);
                    n += 1;
                    let next = t0 + period * n;
                    let now = Instant::now();
                    if next > now {
                        thread::park_timeout(next - now);
                    }
                }
                renderer
            })
            .expect("spawn null output");
        self.running = Some(Running { stop, handle });
        Ok(())
    }

    fn stop(&mut self) -> Option<Renderer> {
        let r = self.running.take()?;
        self.ctl.stops.fetch_add(1, Ordering::SeqCst);
        r.stop.store(true, Ordering::SeqCst);
        r.handle.thread().unpark();
        r.handle.join().ok()
    }

    fn close(&mut self) {
        self.ctl.closes.fetch_add(1, Ordering::SeqCst);
        *lock(&self.ctl.events) = None;
    }
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

#[derive(Default)]
struct HState {
    events: Vec<EngineEvent>,
    /// Playlist order.
    queue: Vec<EngineTrack>,
    next_calls: Vec<u64>,
    /// "Repeat one" on the last entry.
    repeat_last: bool,
    /// By track id; the others play as they are.
    gains: HashMap<u64, f32>,
}

/// Mimics the app: next_track(finished) returns the playlist entry after
/// `finished` (asking twice about the same finished track gives the same
/// answer).
struct Harness {
    eng: AudioEngine,
    st: Arc<Mutex<HState>>,
}

impl Harness {
    fn new() -> Self {
        Self::with(EngineOptions::offline(RATE))
    }

    fn with_output(o: NullOutput) -> Self {
        Self::with(EngineOptions::device(Box::new(o)))
    }

    fn with(options: EngineOptions) -> Self {
        let st = Arc::new(Mutex::new(HState::default()));
        let (a, b) = (Arc::clone(&st), Arc::clone(&st));
        let cb = Callbacks::new(
            move |finished| {
                let mut s = lock(&a);
                s.next_calls.push(finished);
                if s.repeat_last && s.queue.last().is_some_and(|t| t.id == finished) {
                    return s.queue.last().cloned();
                }
                let i = s.queue.iter().position(|t| t.id == finished)?;
                s.queue.get(i + 1).cloned()
            },
            move |e| lock(&b).events.push(e),
        );
        let c = Arc::clone(&st);
        let cb = cb.with_gain(move |t| lock(&c).gains.get(&t.id).copied().unwrap_or(1.0));
        let eng = AudioEngine::new(cb, options).expect("engine");
        Harness { eng, st }
    }

    /// From now on track `id` has this gain; the engine is told.
    fn set_gain(&self, id: u64, gain: f32) {
        lock(&self.st).gains.insert(id, gain);
        self.eng.gain_signal().changed();
    }

    fn enqueue(&self, t: EngineTrack) {
        lock(&self.st).queue.push(t);
    }

    fn count(&self, f: impl Fn(&EngineEvent) -> bool) -> usize {
        lock(&self.st).events.iter().filter(|e| f(e)).count()
    }

    fn started(&self, id: u64) -> usize {
        self.count(|e| matches!(e, EngineEvent::TrackStarted { id: i } if *i == id))
    }

    fn failed(&self, id: u64) -> usize {
        self.count(|e| matches!(e, EngineEvent::TrackFailed { id: i, .. } if *i == id))
    }

    fn all_failed(&self) -> usize {
        self.count(|e| matches!(e, EngineEvent::TrackFailed { .. }))
    }

    fn finished(&self) -> usize {
        self.count(|e| matches!(e, EngineEvent::PlaybackFinished))
    }

    fn state_changes(&self) -> usize {
        self.count(|e| matches!(e, EngineEvent::StateChanged { .. }))
    }

    fn device_errors(&self) -> usize {
        self.count(|e| matches!(e, EngineEvent::DeviceError { .. }))
    }

    fn events(&self) -> Vec<EngineEvent> {
        lock(&self.st).events.clone()
    }

    fn render(&self, frames: usize) -> (Vec<f32>, usize) {
        let mut v = vec![123.0f32; frames * 2];
        let n = self.eng.render_offline(&mut v);
        (v, n)
    }

    fn out(&self, frames: usize) -> Vec<f32> {
        self.render(frames).0
    }

    fn settle(&self) {
        self.eng.render_offline(&mut []);
    }

    /// Renders until PlaybackFinished (bounded); returns all output.
    fn render_to_end(&self, chunk: usize, max_frames: usize) -> Vec<f32> {
        let mut all = Vec::new();
        let mut total = 0;
        while total < max_frames {
            all.extend_from_slice(&self.out(chunk));
            total += chunk;
            self.settle();
            if self.finished() > 0 {
                break;
            }
        }
        all
    }

    /// Real-time tests: waits until `f` holds (bounded).
    fn wait_until(&self, timeout: Duration, f: impl Fn(&Harness) -> bool) -> bool {
        let until = Instant::now() + timeout;
        while Instant::now() < until {
            if f(self) {
                return true;
            }
            thread::sleep(Duration::from_millis(2));
        }
        f(self)
    }
}

fn near(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

// ---------------------------------------------------------------------------
// Ported from test_engine.cpp
// ---------------------------------------------------------------------------

#[test]
fn play_to_end_emits_events_in_order() {
    let dir = TempDir::new("play_to_end");
    let a = index_file(&dir, "a.wav", RATE / 2, 0, RATE);
    let h = Harness::new();
    assert_eq!(h.eng.output_sample_rate(), RATE);
    assert_eq!(h.eng.state(), PlayState::Stopped);
    h.eng.play(trk(7, &a), 0.0);
    assert_eq!(h.eng.state(), PlayState::Playing);
    let out = h.render_to_end(1024, 20 * RATE as usize);
    let (mut last, mut audible) = (-2i64, 0i64);
    for k in 0..out.len() / 2 {
        let i = idx(&out, k);
        if i >= 0 {
            audible += 1;
            if last >= 0 {
                assert_eq!(i, last + 1, "frame {k}");
            }
            last = i;
        }
    }
    assert_eq!(audible, i64::from(RATE / 2));
    assert_eq!(last, i64::from(RATE / 2 - 1));
    let ev = h.events();
    assert!(ev.len() >= 4, "{ev:?}");
    assert_eq!(
        ev[0],
        EngineEvent::StateChanged {
            state: PlayState::Playing,
            id: 0
        }
    );
    assert_eq!(ev[1], EngineEvent::TrackStarted { id: 7 });
    assert_eq!(
        ev[ev.len() - 2],
        EngineEvent::StateChanged {
            state: PlayState::Stopped,
            id: 0
        }
    );
    assert_eq!(ev[ev.len() - 1], EngineEvent::PlaybackFinished);
    assert_eq!(h.eng.state(), PlayState::Stopped);
    assert_eq!(h.eng.current_id(), 0);
    assert_eq!(h.eng.position(), 0.0);
    h.settle();
    let (_, got) = h.render(256);
    assert_eq!(got, 0); // virtual device stopped after the fade
}

#[test]
fn gapless_is_sample_exact_and_track_started_fires_when_audible() {
    let dir = TempDir::new("gapless");
    let (na, nb) = (24_000u32, 30_000u32);
    let a = index_file(&dir, "ga.wav", na, 0, RATE);
    let b = index_file(&dir, "gb.wav", nb, na, RATE); // continues the index ramp
    let h = Harness::new();
    h.enqueue(trk(1, &a));
    h.enqueue(trk(2, &b));
    h.eng.play(trk(1, &a), 0.0);
    let mut all = Vec::new();
    let mut rendered = 0usize;
    let mut started_early = false;
    while rendered + 1000 <= na as usize {
        all.extend_from_slice(&h.out(1000));
        rendered += 1000;
        h.settle();
        // B has long been decoded into the ring, but is not audible yet.
        started_early |= h.started(2) > 0;
    }
    assert!(!started_early);
    assert_eq!(h.eng.current_id(), 1);
    assert!(near(h.eng.duration(), 0.5, 1e-9));
    all.extend_from_slice(&h.out(1000)); // crosses the boundary at frame 24000
    rendered += 1000;
    h.settle();
    assert_eq!(h.started(2), 1);
    assert_eq!(h.eng.current_id(), 2);
    assert!(near(
        h.eng.position(),
        (rendered - na as usize) as f64 / f64::from(RATE),
        1e-9
    ));
    assert!(near(
        h.eng.duration(),
        f64::from(nb) / f64::from(RATE),
        1e-9
    ));
    all.extend_from_slice(&h.render_to_end(1024, 20 * RATE as usize));
    // Every source frame of A then B exactly once, no gap, no duplicate.
    let (mut expect, mut gaps) = (0i64, 0);
    for k in 0..all.len() / 2 {
        let i = idx(&all, k);
        if i < 0 {
            if expect > 0 && expect < i64::from(na + nb) {
                gaps += 1;
            }
            continue;
        }
        assert_eq!(i, expect, "output frame {k}");
        expect += 1;
    }
    assert_eq!(expect, i64::from(na + nb));
    assert_eq!(gaps, 0);
    // Away from the initial fade-in, output equals input bit for bit.
    assert_eq!(all[2 * 30_000], (30_001.0 / SCALE) as f32);
    assert_eq!(all[2 * 30_000 + 1], 1.0);
    let calls = lock(&h.st).next_calls.clone();
    assert!(
        calls.len() >= 2 && calls[0] == 1 && calls[1] == 2,
        "{calls:?}"
    );
}

#[test]
fn cue_ranges_play_exact_frames_and_continue_gaplessly() {
    let dir = TempDir::new("cue");
    let f = index_file(&dir, "cue.wav", RATE, 0, RATE); // 1 s
    let h = Harness::new();
    h.enqueue(EngineTrack::range(10, &f, 0.25, 0.5));
    h.enqueue(EngineTrack::range(11, &f, 0.5, 0.75));
    h.eng.play(EngineTrack::range(10, &f, 0.25, 0.5), 0.0);
    h.settle();
    assert!(near(h.eng.duration(), 0.25, 1e-9));
    let si = h.eng.stream_info();
    assert_eq!(si.codec, "WAV");
    assert_eq!(si.sample_rate, RATE);
    assert_eq!(si.channels, 2);
    let all = h.render_to_end(1000, 20 * RATE as usize);
    let (mut first, mut last, mut n) = (-1i64, -1i64, 0);
    for k in 0..all.len() / 2 {
        let i = idx(&all, k);
        if i < 0 {
            continue;
        }
        if first < 0 {
            first = i;
        } else {
            assert_eq!(i, last + 1);
        }
        last = i;
        n += 1;
    }
    assert_eq!(first, 12_000);
    assert_eq!(last, 35_999);
    assert_eq!(n, 24_000);
    assert_eq!(h.started(10), 1);
    assert_eq!(h.started(11), 1);
}

#[test]
fn seek_is_sample_accurate_and_position_follows() {
    let dir = TempDir::new("seek");
    let f = index_file(&dir, "seek.wav", 2 * RATE, 0, RATE);
    let h = Harness::new();
    h.eng.play(trk(1, &f), 0.0);
    h.out(4800);
    assert!(near(h.eng.position(), 0.1, 1e-9));
    h.eng.seek(1.234);
    assert!(near(h.eng.position(), 1.234, 1e-9)); // shown immediately
    let v = h.out(4800);
    // The old audio fades out, then the new audio starts at exactly
    // round(1.234 * 48000).
    let (mut first_new, mut at) = (-1i64, 0usize);
    for k in 0..4800 {
        let i = idx(&v, k);
        if i >= 50_000 {
            first_new = i;
            at = k;
            break;
        }
        if i >= 0 {
            assert!(i < 4800 + 600);
        }
    }
    assert_eq!(first_new, 59_232);
    for k in at..4800 {
        assert_eq!(idx(&v, k), 59_232 + (k - at) as i64);
    }
    let expect = 1.234 + (4800 - at) as f64 / f64::from(RATE);
    assert!(near(h.eng.position(), expect, 1e-3)); // seek accuracy within 1 ms
    assert!(near(h.eng.position(), expect, 1e-6));
    assert_eq!(h.started(1), 1); // a seek is not a new track
}

#[test]
fn seek_past_end_continues_with_next_track() {
    let dir = TempDir::new("seek_past_end");
    let a = index_file(&dir, "spa.wav", RATE / 2, 0, RATE);
    let b = index_file(&dir, "spb.wav", RATE / 2, 100_000, RATE);
    let h = Harness::new();
    h.enqueue(trk(1, &a));
    h.enqueue(trk(2, &b));
    h.eng.play(trk(1, &a), 0.0);
    h.out(2000);
    h.eng.seek(30.0);
    let v = h.out(4000);
    h.settle();
    assert_eq!(h.started(2), 1);
    assert_eq!(h.eng.current_id(), 2);
    let first_b = (0..4000).map(|k| idx(&v, k)).find(|&i| i >= 100_000);
    assert_eq!(first_b, Some(100_000));
}

#[test]
fn seek_during_gapless_transition_stays_in_audible_track() {
    let dir = TempDir::new("seek_transition");
    let na = 12_000u32;
    let a = index_file(&dir, "sga.wav", na, 0, RATE);
    let b = index_file(&dir, "sgb.wav", 24_000, 200_000, RATE);
    let h = Harness::new();
    h.enqueue(trk(1, &a));
    h.enqueue(trk(2, &b));
    h.eng.play(trk(1, &a), 0.0);
    h.out(na as usize - 1200); // A still audible, B already decoded behind it
    h.settle();
    assert_eq!(h.eng.current_id(), 1);
    h.eng.seek(0.1);
    let v = h.out(2400);
    let first_new = (0..2400)
        .map(|k| idx(&v, k))
        .find(|&i| (4800..10_000).contains(&i));
    assert_eq!(first_new, Some(4800)); // back in A at 0.1 s, not in B
    h.settle();
    assert_eq!(h.eng.current_id(), 1);
    assert_eq!(h.started(2), 0);
    h.render_to_end(1000, 20 * RATE as usize);
    assert_eq!(h.started(2), 1); // asked again after A's new end
}

#[test]
fn pause_and_resume_fade_stop_the_device_and_lose_nothing() {
    let dir = TempDir::new("pause");
    let f = index_file(&dir, "pause.wav", RATE, 0, RATE);
    let h = Harness::new();
    h.eng.play(trk(1, &f), 0.0);
    let v1 = h.out(4800);
    assert_eq!(idx(&v1, 4799), 4799);
    h.eng.pause();
    assert_eq!(h.eng.state(), PlayState::Paused);
    let (v2, got) = h.render(2400);
    assert_eq!(got, 2400);
    // ~10 ms fade (gain = R channel) then exact silence.
    assert!(v2[1] > 0.9);
    let mut fade_frames = 0;
    for k in 0..2400 {
        if v2[2 * k + 1] > 0.0 {
            fade_frames += 1;
            if k > 0 {
                assert!(v2[2 * k + 1] <= v2[2 * k - 1]);
            }
        }
    }
    assert!((470..=490).contains(&fade_frames), "{fade_frames}");
    for k in 600..2400 {
        assert!(v2[2 * k] == 0.0 && v2[2 * k + 1] == 0.0);
    }
    let last_faded = idx(&v2, fade_frames - 1);
    h.settle();
    let (_, got) = h.render(1000);
    assert_eq!(got, 0); // device stopped while paused
    assert_eq!(h.state_changes(), 2);
    let pos_paused = h.eng.position();
    assert!(near(
        pos_paused,
        (last_faded + 1) as f64 / f64::from(RATE),
        1e-9
    ));
    h.eng.resume();
    assert_eq!(h.eng.state(), PlayState::Playing);
    let (v3, got) = h.render(2400);
    assert_eq!(got, 2400);
    assert!(v3[1] < 0.01); // fades in
    assert_eq!(v3[2 * 1000 + 1], 1.0);
    assert_eq!(idx(&v3, 0), last_faded + 1); // continues exactly where the fade ended
    for k in 1..2400 {
        assert_eq!(idx(&v3, k), idx(&v3, k - 1) + 1);
    }
    assert_eq!(h.state_changes(), 3);
}

#[test]
fn stop_silences_and_resets() {
    let dir = TempDir::new("stop");
    let f = index_file(&dir, "stop.wav", RATE, 0, RATE);
    let h = Harness::new();
    h.eng.play(trk(1, &f), 0.0);
    h.out(2000);
    h.eng.stop();
    assert_eq!(h.eng.state(), PlayState::Stopped);
    assert_eq!(h.eng.current_id(), 0);
    let v = h.out(2000);
    for k in 600..2000 {
        assert!(v[2 * k] == 0.0 && v[2 * k + 1] == 0.0);
    }
    h.settle();
    let (_, got) = h.render(100);
    assert_eq!(got, 0);
    assert_eq!(h.finished(), 0);
    // Stop -> play again works from the start.
    h.eng.play(trk(2, &f), 0.5);
    let w = h.out(2000);
    assert_eq!(idx(&w, 1000), 24_000 + 1000);
    h.settle();
    assert_eq!(h.started(2), 1);
    assert!(near(h.eng.position(), 0.5 + 2000.0 / f64::from(RATE), 1e-9));
}

#[test]
fn rapid_play_calls_only_start_the_last_track() {
    let dir = TempDir::new("rapid_play");
    let a = index_file(&dir, "ra.wav", RATE, 0, RATE);
    let b = index_file(&dir, "rb.wav", RATE, 300_000, RATE);
    let h = Harness::new();
    h.eng.play(trk(1, &a), 0.0);
    h.eng.play(trk(2, &b), 0.0);
    h.eng.seek(0.25); // folded into the pending play of B (or applied to B)
    let v = h.out(4800);
    h.settle();
    // Nothing of A is heard. (Usually A never starts at all; but if this
    // thread is descheduled between the two calls, the decode thread
    // handles the first play() alone and, with the device not running yet,
    // makes A current at once, as the C++ engine does. Then A's
    // TrackStarted comes first and B's follows.)
    assert!((0..4800).all(|k| idx(&v, k) < 0 || idx(&v, k) >= 300_000));
    assert_eq!(idx(&v, 1000), 300_000 + 12_000 + 1000);
    assert_eq!(h.started(2), 1);
    let order: Vec<u64> = h
        .events()
        .into_iter()
        .filter_map(|e| match e {
            EngineEvent::TrackStarted { id } => Some(id),
            _ => None,
        })
        .collect();
    assert!(order == [2] || order == [1, 2], "{order:?}");
    // Switching while playing: the old track fades, the new one starts.
    h.eng.play(trk(3, &a), 0.0);
    let w = h.out(4800);
    h.settle();
    assert_eq!(h.started(3), 1);
    assert!((0..4800).contains(&idx(&w, 4000)));
}

#[test]
fn seek_right_after_play_targets_the_new_track() {
    let dir = TempDir::new("seek_after_play");
    let a = index_file(&dir, "sra.wav", RATE, 0, RATE);
    let b = index_file(&dir, "srb.wav", RATE, 400_000, RATE);
    let h = Harness::new();
    h.eng.play(trk(1, &a), 0.0);
    h.out(2400);
    // The seek races with the decode thread picking up play(); whatever the
    // interleaving, it must apply to the new track.
    for round in 0..40u64 {
        let id = 100 + round;
        let to_b = round % 2 == 0;
        let base: i64 = if to_b { 400_000 } else { 0 };
        h.eng.play(trk(id, if to_b { &b } else { &a }), 0.0);
        if round % 3 == 1 {
            thread::sleep(Duration::from_micros(50 * round));
        }
        let target = 0.1 + 0.01 * round as f64;
        h.eng.seek(target);
        let v = h.out(2400);
        let want = base + (target * f64::from(RATE)).round() as i64;
        let found = (0..2400)
            .map(|k| idx(&v, k))
            .find(|&i| i >= base && i < base + i64::from(RATE));
        assert_eq!(found, Some(want), "round {round}");
        h.settle();
        assert_eq!(h.started(id), 1, "round {round}");
        assert_eq!(h.eng.current_id(), id);
    }
}

#[test]
fn random_api_calls_from_another_thread_are_safe() {
    let dir = TempDir::new("random_api");
    let a = index_file(&dir, "fa.wav", RATE / 4, 0, RATE);
    let b = index_file(&dir, "fb.wav", RATE / 4, 500_000, RATE);
    let bad = dir.path("fbad.ogg");
    std::fs::write(&bad, b"garbage").unwrap();
    let h = Harness::new();
    h.enqueue(trk(1, &a));
    h.enqueue(trk(2, &bad));
    h.enqueue(trk(3, &b));
    let done = AtomicBool::new(false);
    thread::scope(|s| {
        s.spawn(|| {
            let mut x = 12345u32;
            let mut rnd = || {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                x >> 8
            };
            for _ in 0..400 {
                match rnd() % 8 {
                    0 => {
                        let id = 1 + u64::from(rnd() % 3);
                        let p = if rnd() % 2 == 1 { &a } else { &b };
                        h.eng.play(trk(id, p), f64::from(rnd() % 100) / 400.0);
                    }
                    1 => h.eng.seek(f64::from(rnd() % 400) / 1000.0),
                    2 => h.eng.pause(),
                    3 => h.eng.resume(),
                    4 => h.eng.toggle_pause(),
                    5 => {
                        if rnd() % 4 == 0 {
                            h.eng.stop();
                        }
                    }
                    6 => {
                        h.eng.set_volume((rnd() % 101) as f32 / 100.0);
                        h.eng.set_muted(rnd() % 5 == 0);
                    }
                    _ => {
                        let _ = h.eng.position();
                        let _ = h.eng.duration();
                        let _ = h.eng.stream_info();
                        let _ = h.eng.current_id();
                    }
                }
                if rnd() % 8 == 0 {
                    thread::sleep(Duration::from_micros(200));
                }
            }
            done.store(true, Ordering::SeqCst);
        });
        let mut buf = vec![0f32; 512 * 2];
        while !done.load(Ordering::SeqCst) {
            h.eng.render_offline(&mut buf);
            assert!(buf.iter().all(|f| f.abs() <= 1.0));
        }
    });
    let p = h.eng.position();
    assert!((0.0..=0.25 + 1e-9).contains(&p), "{p}");
    // Still fully functional afterwards.
    h.eng.set_volume(1.0);
    h.eng.set_muted(false);
    h.eng.stop();
    h.out(2400); // stop fade
    h.eng.play(trk(9, &b), 0.0);
    let v = h.out(2400);
    // (A gain ramp may still run for 20 ms if the device was stopped while
    // the volume changed: compare after it.)
    assert_eq!(idx(&v, 1000), 501_000);
    assert_eq!(idx(&v, 2000), 502_000);
    h.settle();
    assert_eq!(h.eng.current_id(), 9);
}

#[test]
fn volume_ramps_linearly_and_mute_works() {
    let dir = TempDir::new("volume");
    let f = const_file(&dir, "const.wav", RATE as usize, 0.5);
    let h = Harness::new();
    h.eng.play(trk(1, &f), 0.0);
    let v0 = h.out(2400);
    assert_eq!(v0[2 * 2000], 0.5);
    h.eng.set_volume(0.5); // gain 0.125
    assert_eq!(h.eng.volume(), 0.5);
    let v = h.out(2400);
    let ramp = (RATE * 20 / 1000) as f64;
    for k in [0usize, 100, 480, 900] {
        let g = 1.0 + (0.125 - 1.0) * (k + 1) as f64 / ramp;
        assert!(
            near(f64::from(v[2 * k]), 0.5 * g, 1e-4),
            "{k}: {}",
            v[2 * k]
        );
        assert!(near(f64::from(v[2 * k + 1]), 0.5 * g, 1e-4));
    }
    assert!(near(f64::from(v[2 * 1500]), 0.0625, 1e-7));
    h.eng.set_muted(true);
    assert!(h.eng.muted());
    let m = h.out(2400);
    assert!(m[0] > 0.0); // ramps, no click
    assert_eq!(m[2 * 2000], 0.0);
    h.eng.set_muted(false);
    h.eng.set_volume(1.0);
    let u = h.out(2400);
    assert_eq!(u[2 * 2000], 0.5);
    assert_eq!(u[2 * 2000 + 1], 0.5);
}

#[test]
fn corrupt_and_missing_files_are_skipped() {
    let dir = TempDir::new("corrupt");
    let bad = dir.path("corrupt.mp3");
    std::fs::write(
        &bad,
        b"this is definitely not an audio file, just some text\n",
    )
    .unwrap();
    let good = index_file(&dir, "good.wav", 4800, 0, RATE);
    let h = Harness::new();
    h.enqueue(trk(1, &bad));
    h.enqueue(trk(2, &dir.path("missing.flac")));
    h.enqueue(trk(3, &good));
    h.eng.play(trk(1, &bad), 0.0);
    let out = h.render_to_end(1000, 20 * RATE as usize);
    assert_eq!(h.failed(1), 1);
    assert_eq!(h.failed(2), 1);
    assert_eq!(h.started(3), 1);
    assert_eq!(h.started(1), 0);
    assert_eq!(h.finished(), 1);
    let n = (0..out.len() / 2).filter(|&k| idx(&out, k) >= 0).count();
    assert_eq!(n, 4800);
    for e in h.events() {
        if let EngineEvent::TrackFailed { message, .. } = e {
            assert!(!message.is_empty());
        }
    }
}

/// A song starts just as another one, which fails, is chosen: its start
/// must not be told after the failure, as if it came after it.
#[test]
fn a_song_left_as_it_starts_does_not_start_after_the_one_that_fails() {
    let dir = TempDir::new("late_start");
    let good = index_file(&dir, "good.wav", 48000, 0, RATE);
    let gone = dir.path("gone.wav");
    let h = Harness::new();
    for i in 0..400u64 {
        lock(&h.st).events.clear();
        h.eng.play(trk(1, &good), 0.0);
        // Its first samples, and at once the other one.
        h.eng.render_offline(&mut [0f32; 8]);
        h.eng.play(trk(2, &gone), 0.0);
        let end = Instant::now() + Duration::from_secs(10);
        while h.finished() == 0 {
            assert!(Instant::now() < end, "round {i}: {:?}", h.events());
            h.eng.render_offline(&mut [0f32; 256]);
        }
        let ev = h.events();
        let failed = ev
            .iter()
            .position(|e| matches!(e, EngineEvent::TrackFailed { .. }))
            .expect("the file is not there");
        assert!(
            !ev[failed..]
                .iter()
                .any(|e| matches!(e, EngineEvent::TrackStarted { .. })),
            "round {i}: {ev:?}"
        );
    }
}

#[test]
fn stops_after_25_consecutive_failures() {
    let dir = TempDir::new("25_failures");
    let h = Harness::new();
    lock(&h.st).repeat_last = true;
    let nope = dir.path("nope.wav");
    h.enqueue(trk(5, &nope));
    h.eng.play(trk(5, &nope), 0.0);
    h.render_to_end(1000, 10 * RATE as usize);
    assert_eq!(h.all_failed(), 25);
    assert_eq!(h.finished(), 1);
    assert_eq!(h.eng.state(), PlayState::Stopped);
}

#[test]
fn resamples_44k1_mono_to_48k_stereo() {
    let dir = TempDir::new("resample_mono");
    let f = sine_file(&dir, "mono441.wav", 44_100, 1, 1000.0, 1.0, 0.5);
    let h = Harness::new();
    h.eng.play(trk(1, &f), 0.0);
    h.settle();
    let si = h.eng.stream_info();
    assert_eq!(si.sample_rate, 44_100);
    assert_eq!(si.channels, 1);
    let out = h.render_to_end(4800, 20 * RATE as usize);
    let n = out.len() / 2;
    let (mut first, mut last, mut any) = (0usize, 0usize, false);
    for k in 0..n {
        if out[2 * k].abs() > 1e-6 {
            if !any {
                first = k;
            }
            any = true;
            last = k;
        }
        assert_eq!(out[2 * k], out[2 * k + 1]); // mono -> both channels
    }
    assert!(any);
    assert!(
        near((last - first + 1) as f64, 48_000.0, 60.0),
        "{}",
        last - first + 1
    );
    // Frequency preserved: count rising zero crossings over 0.5 s.
    let crossings = (first + 4800..first + 4800 + 24_000)
        .filter(|&k| out[2 * (k - 1)] < 0.0 && out[2 * k] >= 0.0)
        .count();
    assert!((499..=501).contains(&crossings), "{crossings}");
    let peak = (first + 4800..first + 28_800)
        .map(|k| out[2 * k].abs())
        .fold(0f32, f32::max);
    assert!(near(f64::from(peak), 0.5, 0.01));
}

#[test]
fn mono_at_device_rate_is_duplicated_exactly() {
    let dir = TempDir::new("mono48");
    let d: Vec<f32> = (0..4800).map(|i| ((i + 1) as f64 / SCALE) as f32).collect();
    let f = dir.path("mono48.wav");
    write_wav(&f, RATE, 1, &d);
    let h = Harness::new();
    h.eng.play(trk(1, &f), 0.0);
    let v = h.out(4800);
    assert_eq!(v[2 * 3000], d[3000]);
    assert_eq!(v[2 * 3000 + 1], d[3000]);
}

#[test]
fn seek_while_paused_applies_on_resume() {
    let dir = TempDir::new("seek_paused");
    let f = index_file(&dir, "sp.wav", 2 * RATE, 0, RATE);
    let h = Harness::new();
    h.eng.play(trk(1, &f), 0.0);
    h.out(4800);
    h.eng.pause();
    h.out(2400);
    h.settle();
    h.eng.seek(1.5);
    assert!(near(h.eng.position(), 1.5, 1e-9));
    h.settle();
    assert!(near(h.eng.position(), 1.5, 1e-9));
    assert_eq!(h.eng.state(), PlayState::Paused);
    h.eng.resume();
    let v = h.out(2400);
    assert_eq!(idx(&v, 0), 72_000);
    assert_eq!(idx(&v, 2399), 72_000 + 2399);
    assert!(near(h.eng.position(), 1.5 + 0.05, 1e-9));
}

#[test]
fn engine_shutdown_while_playing_and_reinit() {
    let dir = TempDir::new("shutdown");
    let f = index_file(&dir, "sd.wav", RATE, 0, RATE);
    {
        let h = Harness::new();
        h.eng.play(trk(1, &f), 0.0);
        h.out(1000);
        h.eng.play(trk(2, &f), 0.0); // dropped with a command in flight
    }
    let h = Harness::new();
    h.eng.shutdown();
    h.eng.shutdown(); // idempotent
    h.eng.play(trk(1, &f), 0.0); // ignored after shutdown
    assert_eq!(h.eng.state(), PlayState::Stopped);
    let (_, got) = h.render(100);
    assert_eq!(got, 0);
}

/// Ending the app must not hang with the sound server.
#[test]
fn shutdown_leaves_a_hung_output_behind() {
    struct Stuck(mpsc::Receiver<()>, mpsc::Sender<()>);
    impl Output for Stuck {
        fn open(&mut self, _: DeviceEvents) -> Result<u32, OutputError> {
            Ok(RATE)
        }
        fn start(&mut self, _: Renderer) -> Result<(), StartError> {
            unreachable!("never played")
        }
        fn stop(&mut self) -> Option<Renderer> {
            None
        }
        fn close(&mut self) {
            let _ = self.0.recv(); // hangs until the test lets go
            let _ = self.1.send(());
        }
    }
    let (release, hang) = mpsc::channel();
    let (tx, closed) = mpsc::channel();
    let h = Harness::with(EngineOptions::device(Box::new(Stuck(hang, tx))));
    let t = Instant::now();
    h.eng.shutdown_within(Duration::from_millis(100));
    assert!(t.elapsed() < Duration::from_secs(5));
    assert!(closed.try_recv().is_err(), "still hanging");
    h.eng.shutdown(); // nothing left to wait for
    assert!(t.elapsed() < Duration::from_secs(5));
    // The thread ends by itself once the device answers.
    release.send(()).unwrap();
    closed.recv_timeout(Duration::from_secs(10)).unwrap();
}

#[test]
fn realtime_null_output_plays_and_finishes() {
    let dir = TempDir::new("realtime");
    let a = index_file(&dir, "rt_a.wav", RATE / 2, 0, RATE);
    let b = index_file(&dir, "rt_b.wav", RATE / 2, 30_000, RATE);
    let ctl = NullCtl::new(RATE);
    let h = Harness::with_output(NullOutput::new(Arc::clone(&ctl)));
    assert_eq!(h.eng.output_sample_rate(), RATE);
    h.enqueue(trk(1, &a));
    h.enqueue(trk(2, &b));
    h.eng.play(trk(1, &a), 0.0);
    let t0 = Instant::now();
    let mut mid = -1.0;
    while t0.elapsed() < Duration::from_secs(4) {
        thread::sleep(Duration::from_millis(20));
        if mid < 0.0 && h.started(2) == 1 {
            mid = h.eng.position();
        }
        if h.finished() > 0 {
            break;
        }
    }
    let secs = t0.elapsed().as_secs_f64();
    assert_eq!(h.started(1), 1);
    assert_eq!(h.started(2), 1);
    assert_eq!(h.finished(), 1);
    assert!(secs > 0.9 && secs < 3.0, "{secs}");
    assert!((0.0..0.3).contains(&mid), "{mid}");
    assert_eq!(h.eng.state(), PlayState::Stopped);
    // The device is stopped after the end, and was started exactly once.
    assert!(
        h.wait_until(Duration::from_secs(1), |_| ctl.stops.load(Ordering::SeqCst)
            == 1)
    );
    assert_eq!(ctl.starts.load(Ordering::SeqCst), 1);
    assert_eq!(ctl.opens.load(Ordering::SeqCst), 1);
}

#[test]
fn callbacks_may_call_back_into_the_engine() {
    let dir = TempDir::new("reentrant");
    let a = index_file(&dir, "cb_a.wav", 4800, 0, RATE);
    let b = index_file(&dir, "cb_b.wav", 4800, 10_000, RATE);
    let slot: Arc<OnceLock<Arc<AudioEngine>>> = Arc::new(OnceLock::new());
    let started = Arc::new(AtomicU32::new(0));
    let finished = Arc::new(AtomicU32::new(0));
    let dur = Arc::new(Mutex::new(0.0f64));
    let (s1, s2) = (Arc::clone(&slot), Arc::clone(&slot));
    let (st, fi, du) = (
        Arc::clone(&started),
        Arc::clone(&finished),
        Arc::clone(&dur),
    );
    let cb = Callbacks::new(
        move |finished_id| {
            let eng = s1.get()?;
            let _ = eng.position(); // re-entrant queries must not deadlock
            let _ = eng.state();
            (finished_id == 1).then(|| trk(2, &b))
        },
        move |e| {
            let Some(eng) = s2.get() else {
                return;
            };
            match e {
                EngineEvent::TrackStarted { .. } => {
                    st.fetch_add(1, Ordering::SeqCst);
                    *lock(&du) = eng.duration();
                    let _ = eng.stream_info();
                    let _ = eng.current_id();
                }
                EngineEvent::PlaybackFinished => {
                    fi.fetch_add(1, Ordering::SeqCst);
                    eng.shutdown(); // from the decode thread: must not self-join
                }
                _ => {}
            }
        },
    );
    let eng = Arc::new(AudioEngine::new(cb, EngineOptions::offline(RATE)).unwrap());
    let _ = slot.set(Arc::clone(&eng));
    eng.play(trk(1, &a), 0.0);
    let mut buf = vec![0f32; 2 * 2400];
    for _ in 0..20 {
        if finished.load(Ordering::SeqCst) > 0 {
            break;
        }
        eng.render_offline(&mut buf);
        eng.render_offline(&mut []);
    }
    assert_eq!(started.load(Ordering::SeqCst), 2);
    assert_eq!(finished.load(Ordering::SeqCst), 1);
    assert!(near(*lock(&dur), 0.1, 1e-9));
    eng.shutdown(); // joins the thread that asked itself to quit
    assert_eq!(eng.state(), PlayState::Stopped);
}

#[test]
fn non_finite_and_absurd_inputs_are_harmless() {
    let dir = TempDir::new("non_finite");
    let f = index_file(&dir, "nf.wav", RATE, 0, RATE);
    let h = Harness::new();
    h.eng.play(trk(1, &f), f64::NAN);
    let v = h.out(2400);
    assert_eq!(idx(&v, 1000), 1000);
    h.eng.seek(f64::NAN);
    h.eng.seek(-5.0);
    let w = h.out(2400);
    assert!((0..2400).contains(&idx(&w, 2000))); // seek(-5) -> 0
    h.eng.set_volume(f32::NAN);
    assert_eq!(h.eng.volume(), 1.0);
    h.eng.set_volume(7.0);
    assert_eq!(h.eng.volume(), 1.0);
    h.eng.set_volume(-1.0);
    assert_eq!(h.eng.volume(), 0.0);
    h.eng.set_volume(1.0);
    h.eng.seek(f64::INFINITY); // past the end -> finished (no next track)
    h.render_to_end(2400, 20 * RATE as usize);
    assert_eq!(h.finished(), 1);
    let bad = EngineTrack::range(2, &f, -1.0, f64::NAN);
    h.eng.play(bad, 1e300); // offset beyond the end: nothing to play
    h.render_to_end(2400, 20 * RATE as usize);
    assert_eq!(h.finished(), 2);
    let inf = EngineTrack::range(3, &f, f64::INFINITY, f64::NEG_INFINITY);
    h.eng.play(inf, f64::NEG_INFINITY); // CUE start beyond the end: fails
    h.render_to_end(2400, 20 * RATE as usize);
    assert_eq!(h.failed(3), 1);
    assert_eq!(h.finished(), 3);
}

#[test]
fn mp3_through_the_engine_is_gapless_and_resampled() {
    // The fixture: 1 s at 44.1 kHz, left 440 Hz, right 660 Hz, amplitude
    // 12000/32768, LAME gapless info. Two copies back to back = 2 s of
    // continuous sines at 48 kHz.
    let mp3 = fixture("tone_44k_stereo.mp3");
    let h = Harness::new();
    h.enqueue(trk(1, &mp3));
    h.enqueue(trk(2, &mp3));
    h.eng.play(trk(1, &mp3), 0.0);
    h.settle();
    let si = h.eng.stream_info();
    assert_eq!(si.codec, "MP3");
    assert!(near(si.duration, 1.0, 1e-9));
    let out = h.render_to_end(4800, 20 * RATE as usize);
    let audible: Vec<usize> = (0..out.len() / 2)
        .filter(|&k| out[2 * k].abs() > 1e-3)
        .collect();
    let (first, last) = (audible[0], *audible.last().unwrap());
    assert!(
        near((last - first + 1) as f64, 96_000.0, 60.0),
        "{}",
        last - first + 1
    );
    // No gap or click: a 440 Hz sine of amplitude 0.37 at 48 kHz changes by
    // at most 0.021 per frame (660 Hz: 0.032).
    let amp = 12_000.0 / 32_768.0;
    let max_step = |f: f64| 2.0 * std::f64::consts::PI * f / 48_000.0 * amp * 1.3;
    for k in first + 480..last - 480 {
        let dl = f64::from((out[2 * k] - out[2 * k - 2]).abs());
        let dr = f64::from((out[2 * k + 1] - out[2 * k - 1]).abs());
        assert!(dl < max_step(440.0) + 0.01, "left jump {dl} at {k}");
        assert!(dr < max_step(660.0) + 0.01, "right jump {dr} at {k}");
    }
    let mut quiet_run = 0;
    let mut max_quiet = 0;
    for k in first..=last {
        quiet_run = if out[2 * k].abs() < 1e-3 {
            quiet_run + 1
        } else {
            0
        };
        max_quiet = max_quiet.max(quiet_run);
    }
    assert!(max_quiet < 4, "{max_quiet}");
    assert_eq!(h.started(2), 1);
}

// ---------------------------------------------------------------------------
// Rust-specific cases
// ---------------------------------------------------------------------------

#[test]
fn offline_rendering_does_not_depend_on_when_play_arrives() {
    // play() right after new(): the decode thread may still be in its first
    // loop iteration. Whatever the interleaving, once settled the track is
    // audible (the device starts only after the command is handled).
    let dir = TempDir::new("play_timing");
    let f = index_file(&dir, "f.wav", 4800, 0, RATE);
    for round in 0..150 {
        let h = Harness::new();
        if round % 3 == 1 {
            thread::yield_now();
        }
        h.eng.play(trk(1, &f), 0.0);
        h.settle();
        assert_eq!(h.started(1), 1, "round {round}");
        assert_eq!(h.eng.current_id(), 1, "round {round}");
        assert!(near(h.eng.duration(), 0.1, 1e-9), "round {round}");
        let v = h.out(100);
        assert_eq!(idx(&v, 99), 99, "round {round}");
    }
}

#[test]
fn engine_types_are_thread_safe() {
    fn send_sync<T: Send + Sync>() {}
    fn send<T: Send>() {}
    send_sync::<AudioEngine>();
    send_sync::<DeviceEvents>();
    send::<Renderer>();
    send::<Callbacks>();
    assert!(std::mem::size_of::<Renderer>() <= std::mem::size_of::<usize>());
}

#[test]
fn offline_rate_is_validated() {
    let e = AudioEngine::new(Callbacks::default(), EngineOptions::offline(5)).err();
    assert_eq!(e, Some(EngineError::InvalidSampleRate(5)));
    assert!(!e.unwrap().to_string().is_empty());
    let eng = AudioEngine::new(Callbacks::default(), EngineOptions::offline(0)).unwrap();
    assert_eq!(eng.output_sample_rate(), 48_000);
    let eng = AudioEngine::new(Callbacks::default(), EngineOptions::offline(44_100)).unwrap();
    assert_eq!(eng.output_sample_rate(), 44_100);
}

#[test]
fn render_handles_empty_and_odd_buffers() {
    let dir = TempDir::new("odd_buffers");
    let f = index_file(&dir, "odd.wav", RATE, 0, RATE);
    let h = Harness::new();
    h.eng.play(trk(1, &f), 0.0);
    assert_eq!(h.eng.render_offline(&mut []), 0);
    let mut odd = vec![9.0f32; 2 * 100 + 1];
    assert_eq!(h.eng.render_offline(&mut odd), 100);
    assert_eq!(odd[200], 0.0); // the trailing half frame is zeroed
    let mut one = [9.0f32; 1];
    assert_eq!(h.eng.render_offline(&mut one), 0);
    assert_eq!(one[0], 0.0);
    let v = h.out(1000);
    assert_eq!(idx(&v, 500), 600); // nothing lost to the odd buffers
}

#[test]
fn track_started_is_exact_across_a_resampled_gapless_transition() {
    // Two 0.5 s 1 kHz sines at 44.1 kHz (500 whole cycles each, so B
    // continues A's phase): the kept converter makes the 48 kHz output one
    // continuous sine, and B starts at output frame round(22050 * 48000 /
    // 44100) = 24000 exactly.
    let dir = TempDir::new("resampled_gapless");
    let f = sine_file(&dir, "s441.wav", 44_100, 2, 1000.0, 0.5, 0.5);
    let h = Harness::new();
    h.enqueue(trk(1, &f));
    h.enqueue(trk(2, &f));
    h.eng.play(trk(1, &f), 0.0);
    let mut all = Vec::new();
    for n in [1000; 23].into_iter().chain([999]) {
        all.extend_from_slice(&h.out(n));
    }
    h.settle();
    assert_eq!(h.started(2), 0);
    all.extend_from_slice(&h.out(1));
    h.settle();
    assert_eq!(h.started(2), 0); // frame 23999 was still A's
    all.extend_from_slice(&h.out(1));
    h.settle();
    assert_eq!(h.started(2), 1); // B's first frame was just rendered
    assert_eq!(h.eng.current_id(), 2);
    assert!(near(h.eng.position(), 1.0 / f64::from(RATE), 1e-12));
    all.extend_from_slice(&h.render_to_end(1000, 4 * RATE as usize));
    // One continuous sine: compare with the ideal 48 kHz signal, away from
    // the fade-in and the very end.
    let mut worst = 0f64;
    for k in 480..47_000 {
        let ideal = 0.5 * (2.0 * std::f64::consts::PI * 1000.0 * k as f64 / 48_000.0).sin();
        worst = worst.max((f64::from(all[2 * k]) - ideal).abs());
        assert_eq!(all[2 * k], all[2 * k + 1]);
    }
    assert!(worst < 2e-3, "max deviation {worst}");
    // Exactly 2 * 24000 frames in total.
    let n = (0..all.len() / 2)
        .rposition(|k| all[2 * k].abs() > 1e-6)
        .unwrap()
        + 1;
    assert!((47_990..=48_000).contains(&n), "{n}");
}

#[test]
fn gapless_format_change_flushes_the_resampler_tail() {
    // A: 0.5 s sine at 44.1 kHz (resampled), B: index file at 48 kHz (not
    // resampled). A's converter must be flushed before B: A yields exactly
    // round(22050 * 48000 / 44100) = 24000 frames, its last ones intact,
    // and B starts right after.
    let dir = TempDir::new("format_change");
    let a = sine_file(&dir, "a441.wav", 44_100, 2, 1000.0, 0.5, 0.5);
    let b = index_file(&dir, "b48.wav", 4800, 0, RATE);
    let h = Harness::new();
    h.enqueue(trk(1, &a));
    h.enqueue(trk(2, &b));
    h.eng.play(trk(1, &a), 0.0);
    let all = h.render_to_end(1000, 4 * RATE as usize);
    let is_b = |k: usize| all[2 * k + 1] == 1.0 && (0..4800).contains(&idx(&all, k));
    let first_b = (0..all.len() / 2).find(|&k| is_b(k)).unwrap();
    assert_eq!(first_b, 24_000);
    assert_eq!(idx(&all, first_b), 0);
    for k in 23_000..24_000 {
        let ideal = 0.5 * (2.0 * std::f64::consts::PI * 1000.0 * k as f64 / 48_000.0).sin();
        assert!(near(f64::from(all[2 * k]), ideal, 2e-3), "{k}");
    }
    for k in 0..4800 {
        assert_eq!(idx(&all, first_b + k), k as i64);
    }
    assert_eq!(h.started(2), 1);
}

#[test]
fn play_while_an_earlier_play_is_still_opening() {
    let dir = TempDir::new("play_during_open");
    let slow = fake_file(&dir, "slow", "delay=500 frames=48000 base=700000");
    let b = index_file(&dir, "b.wav", RATE, 300_000, RATE);
    let h = Harness::new();
    h.eng.play(trk(1, &slow), 0.0);
    wait_opening(&slow); // the decode thread is inside open()
    h.eng.play(trk(2, &b), 0.25);
    assert_eq!(h.eng.state(), PlayState::Playing);
    let v = h.out(4800);
    h.settle();
    assert_eq!(idx(&v, 1000), 300_000 + 12_000 + 1000);
    assert_eq!(h.started(1), 0);
    assert_eq!(h.failed(1), 0);
    assert_eq!(h.started(2), 1);
    assert_eq!(h.eng.current_id(), 2);
}

#[test]
fn seek_while_play_is_still_opening_targets_the_new_track() {
    let dir = TempDir::new("seek_during_open");
    let a = index_file(&dir, "a.wav", RATE, 0, RATE);
    let slow = fake_file(&dir, "slow", "delay=400 frames=96000 base=600000");
    let h = Harness::new();
    h.eng.play(trk(1, &a), 0.0);
    h.out(2400);
    h.eng.play(trk(2, &slow), 0.0);
    wait_opening(&slow);
    h.eng.seek(1.5);
    assert!(near(h.eng.position(), 1.5, 1e-9));
    let v = h.out(4800);
    h.settle();
    let first = (0..4800).map(|k| idx(&v, k)).find(|&i| i >= 600_000);
    assert_eq!(first, Some(600_000 + 72_000));
    assert_eq!(h.started(2), 1);
    assert_eq!(h.eng.current_id(), 2);
}

#[test]
fn stop_during_open_leaves_nothing_playing() {
    let dir = TempDir::new("stop_during_open");
    let slow = fake_file(&dir, "slow", "delay=500");
    let good = index_file(&dir, "good.wav", RATE, 0, RATE);
    let h = Harness::new();
    h.enqueue(trk(1, &slow));
    h.enqueue(trk(2, &good));
    h.eng.play(trk(1, &slow), 0.0);
    wait_opening(&slow);
    h.eng.stop();
    h.settle();
    // Nothing is audible. (Had this thread been descheduled for longer than
    // the open, the virtual device would have started and needs one
    // callback to report its fade-out; either way it is stopped after it.)
    let (v, _) = h.render(1000);
    assert!(v.iter().all(|&x| x == 0.0));
    h.settle();
    let (v, got) = h.render(1000);
    assert_eq!(got, 0);
    assert!(v.iter().all(|&x| x == 0.0));
    assert_eq!(h.eng.state(), PlayState::Stopped);
    assert_eq!(h.started(1), 0);
    assert_eq!(h.started(2), 0);
    assert_eq!(h.finished(), 0);
    // And it plays again afterwards.
    h.eng.play(trk(2, &good), 0.0);
    let w = h.out(1000);
    assert_eq!(idx(&w, 500), 500);
}

#[test]
fn drop_during_open_and_failure_chains_is_prompt() {
    let dir = TempDir::new("drop_during_open");
    let slow = fake_file(&dir, "slow", "delay=300");
    {
        let h = Harness::new();
        h.eng.play(trk(1, &slow), 0.0);
        wait_opening(&slow);
        let t0 = Instant::now();
        drop(h);
        // Waits for the open in progress (cannot be interrupted), no more.
        assert!(
            t0.elapsed() < Duration::from_millis(1500),
            "{:?}",
            t0.elapsed()
        );
    }
    // A long chain of slow failures stops at the next check.
    let failing = fake_file(&dir, "failing", "delay=40 frames=0");
    let h = Harness::new();
    lock(&h.st).repeat_last = true;
    h.enqueue(trk(5, &failing));
    h.eng.play(trk(5, &failing), 0.0);
    thread::sleep(Duration::from_millis(100));
    let t0 = Instant::now();
    drop(h);
    assert!(
        t0.elapsed() < Duration::from_millis(1000),
        "{:?}",
        t0.elapsed()
    );
}

#[test]
fn drop_while_playing_in_real_time_at_any_moment() {
    let dir = TempDir::new("drop_realtime");
    // Short tracks so drops also land in gapless transitions.
    let a = index_file(&dir, "a.wav", 2400, 0, RATE);
    let b = index_file(&dir, "b.wav", 2400, 10_000, RATE);
    for i in 0..12u64 {
        let ctl = NullCtl::new(RATE);
        let h = Harness::with_output(NullOutput::new(Arc::clone(&ctl)));
        lock(&h.st).repeat_last = true;
        h.enqueue(trk(1, &a));
        h.enqueue(trk(2, &b));
        h.eng.play(trk(1, &a), 0.0);
        thread::sleep(Duration::from_millis(i * 9));
        if i % 3 == 1 {
            h.eng.seek(0.01);
        }
        if i % 4 == 2 {
            h.eng.pause();
        }
        if i % 5 == 3 {
            ctl.change_default(44_100); // drop during the reopen
        }
        let t0 = Instant::now();
        drop(h);
        assert!(
            t0.elapsed() < Duration::from_millis(1000),
            "{i}: {:?}",
            t0.elapsed()
        );
        // Everything was released: the device stopped and closed.
        assert_eq!(
            ctl.starts.load(Ordering::SeqCst),
            ctl.stops.load(Ordering::SeqCst)
        );
        assert_eq!(
            ctl.opens.load(Ordering::SeqCst),
            ctl.closes.load(Ordering::SeqCst)
        );
    }
}

#[test]
fn consecutive_failure_count_resets_after_a_good_track() {
    let dir = TempDir::new("failure_reset");
    let good = index_file(&dir, "good.wav", 480, 0, RATE);
    let h = Harness::new();
    let mut id = 1;
    for round in 0..3 {
        for _ in 0..20 {
            h.enqueue(trk(id, &dir.path(&format!("missing{id}.mp3"))));
            id += 1;
        }
        let _ = round;
        h.enqueue(trk(id, &good));
        id += 1;
    }
    h.eng.play(trk(1, &dir.path("missing1.mp3")), 0.0);
    h.render_to_end(1000, 10 * RATE as usize);
    assert_eq!(h.all_failed(), 60);
    assert_eq!(
        h.count(|e| matches!(e, EngineEvent::TrackStarted { .. })),
        3
    );
    assert_eq!(h.finished(), 1);
}

#[test]
fn panicking_callbacks_are_contained() {
    let dir = TempDir::new("panics");
    let a = index_file(&dir, "a.wav", 2400, 0, RATE);
    let events = Arc::new(AtomicU32::new(0));
    let ev = Arc::clone(&events);
    let cb = Callbacks::new(
        |_| panic!("next_track bug (expected by the test)"),
        move |e| {
            ev.fetch_add(1, Ordering::SeqCst);
            if matches!(e, EngineEvent::TrackStarted { .. }) {
                panic!("on_event bug (expected by the test)");
            }
        },
    );
    let eng = AudioEngine::new(cb, EngineOptions::offline(RATE)).unwrap();
    eng.play(trk(1, &a), 0.0);
    let mut buf = vec![0f32; 2 * 1000];
    for _ in 0..10 {
        eng.render_offline(&mut buf);
    }
    eng.render_offline(&mut []);
    // The panicking next_track counted as "no next track": playback ended.
    assert_eq!(eng.state(), PlayState::Stopped);
    assert!(events.load(Ordering::SeqCst) >= 4);
    // Still works.
    eng.play(trk(1, &a), 0.0);
    assert_eq!(eng.render_offline(&mut buf), 1000);
}

#[test]
fn idle_engine_does_not_wake_up() {
    let dir = TempDir::new("idle");
    let a = index_file(&dir, "a.wav", 4800, 0, RATE);
    // Offline: after the end, the decode thread sleeps.
    let h = Harness::new();
    h.eng.play(trk(1, &a), 0.0);
    h.render_to_end(1000, RATE as usize);
    h.settle();
    let before = h.eng.decode_loops();
    thread::sleep(Duration::from_millis(200));
    assert_eq!(h.eng.decode_loops(), before);
    // Real time: paused (device stopped) is silent too.
    let b = index_file(&dir, "b.wav", 2 * RATE, 0, RATE);
    let ctl = NullCtl::new(RATE);
    let h = Harness::with_output(NullOutput::new(Arc::clone(&ctl)));
    h.eng.play(trk(1, &b), 0.0);
    assert!(h.wait_until(Duration::from_secs(2), |h| h.started(1) == 1));
    thread::sleep(Duration::from_millis(100));
    // Playing: a handful of wakeups per second, not one per callback.
    let (l0, r0) = (h.eng.decode_loops(), ctl.renders.load(Ordering::SeqCst));
    thread::sleep(Duration::from_millis(500));
    let (l1, r1) = (h.eng.decode_loops(), ctl.renders.load(Ordering::SeqCst));
    assert!(r1 - r0 >= 20, "{} callbacks", r1 - r0);
    assert!(l1 - l0 <= 12, "{} wakeups in 0.5 s", l1 - l0);
    h.eng.pause();
    assert!(
        h.wait_until(Duration::from_secs(2), |_| ctl.stops.load(Ordering::SeqCst)
            == 1)
    );
    thread::sleep(Duration::from_millis(50));
    let before = h.eng.decode_loops();
    let renders = ctl.renders.load(Ordering::SeqCst);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(h.eng.decode_loops(), before);
    assert_eq!(ctl.renders.load(Ordering::SeqCst), renders);
    assert_eq!(h.eng.underruns(), 0);
}

#[test]
fn device_lost_reports_error_and_continues_on_the_new_device() {
    let dir = TempDir::new("device_lost");
    let f = index_file(&dir, "f.wav", RATE, 0, RATE);
    let ctl = NullCtl::new(RATE);
    let h = Harness::with_output(NullOutput::new(Arc::clone(&ctl)));
    h.eng.play(trk(1, &f), 0.0);
    assert!(h.wait_until(Duration::from_secs(2), |h| h.eng.position() > 0.2));
    ctl.lose.store(true, Ordering::SeqCst);
    assert!(h.wait_until(Duration::from_secs(2), |h| h.device_errors() == 1));
    let msg = h.events().into_iter().find_map(|e| match e {
        EngineEvent::DeviceError { message, silent } => {
            assert!(!silent, "it is opened again");
            Some(message)
        }
        _ => None,
    });
    assert_eq!(msg.as_deref(), Some("device unplugged (simulated)"));
    // Reopened and restarted; playback continues where it was.
    assert!(h.wait_until(Duration::from_secs(2), |_| ctl
        .starts
        .load(Ordering::SeqCst)
        == 2));
    assert_eq!(ctl.opens.load(Ordering::SeqCst), 2);
    assert_eq!(h.eng.state(), PlayState::Playing);
    let p = h.eng.position();
    assert!(p > 0.2 && p < 0.9, "{p}");
    assert!(h.wait_until(Duration::from_secs(3), |h| h.finished() == 1));
    assert_eq!(h.started(1), 1);
    assert_eq!(h.device_errors(), 1);
}

#[test]
fn default_device_change_to_another_rate_continues_at_the_position() {
    let dir = TempDir::new("device_change");
    let f = index_file(&dir, "f.wav", RATE, 0, RATE);
    let ctl = NullCtl::new(RATE);
    let h = Harness::with_output(NullOutput::new(Arc::clone(&ctl)));
    h.eng.play(trk(1, &f), 0.0);
    assert!(h.wait_until(Duration::from_secs(2), |h| h.eng.position() > 0.3));
    ctl.change_default(44_100);
    assert!(
        h.wait_until(Duration::from_secs(2), |h| h.eng.output_sample_rate()
            == 44_100)
    );
    assert!(h.wait_until(Duration::from_secs(2), |_| ctl
        .starts
        .load(Ordering::SeqCst)
        == 2));
    let p = h.eng.position();
    assert!(p > 0.3 && p < 0.9, "{p}");
    thread::sleep(Duration::from_millis(50));
    assert!(h.eng.position() >= p);
    assert!(h.wait_until(Duration::from_secs(3), |h| h.finished() == 1));
    assert_eq!(h.device_errors(), 0);
    assert_eq!(h.started(1), 1); // continued, not restarted
    assert_eq!(ctl.opens.load(Ordering::SeqCst), 2);
    assert_eq!(ctl.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn rate_change_while_paused_resumes_at_the_position() {
    let dir = TempDir::new("change_paused");
    let f = index_file(&dir, "f.wav", RATE, 0, RATE);
    let ctl = NullCtl::new(RATE);
    let h = Harness::with_output(NullOutput::new(Arc::clone(&ctl)));
    h.eng.play(trk(1, &f), 0.0);
    assert!(h.wait_until(Duration::from_secs(2), |h| h.eng.position() > 0.2));
    h.eng.pause();
    assert!(
        h.wait_until(Duration::from_secs(2), |_| ctl.stops.load(Ordering::SeqCst)
            == 1)
    );
    thread::sleep(Duration::from_millis(30));
    let p = h.eng.position();
    ctl.change_default(96_000);
    assert!(
        h.wait_until(Duration::from_secs(2), |h| h.eng.output_sample_rate()
            == 96_000)
    );

    assert!(h.wait_until(Duration::from_secs(2), |h| near(h.eng.position(), p, 1e-6)));
    assert_eq!(h.eng.state(), PlayState::Paused);
    assert_eq!(ctl.starts.load(Ordering::SeqCst), 1); // still paused: not started
    h.eng.resume();
    assert!(h.wait_until(Duration::from_secs(3), |h| h.finished() == 1));
    assert_eq!(h.started(1), 1);
}

#[test]
fn device_change_racing_a_track_switch_starts_the_new_track_at_its_offset() {
    let dir = TempDir::new("change_racing_play");
    let a = index_file(&dir, "a.wav", 2 * RATE, 0, RATE);
    let b = index_file(&dir, "b.wav", 2 * RATE, 200_000, RATE);
    for (round, gap_ms) in [0u64, 1, 3, 8, 20].into_iter().enumerate() {
        let ctl = NullCtl::new(RATE);
        let h = Harness::with_output(NullOutput::new(Arc::clone(&ctl)));
        h.eng.play(trk(1, &a), 1.2);
        assert!(h.wait_until(Duration::from_secs(2), |h| h.eng.position() > 1.25));
        let id = 10 + round as u64;
        h.eng.play(trk(id, &b), 0.25);
        thread::sleep(Duration::from_millis(gap_ms));
        ctl.change_default(if round % 2 == 0 { 44_100 } else { 96_000 });
        assert!(
            h.wait_until(Duration::from_secs(2), |h| h.started(id) == 1),
            "round {round}: {:?}",
            h.events()
        );
        assert!(h.wait_until(Duration::from_secs(2), |_| ctl
            .starts
            .load(Ordering::SeqCst)
            >= 2));
        thread::sleep(Duration::from_millis(30));
        let p = h.eng.position();
        assert_eq!(h.eng.current_id(), id, "round {round}");
        assert!((0.25..0.75).contains(&p), "round {round}: position {p}");
        assert_eq!(h.started(id), 1, "round {round}");
        assert_eq!(h.device_errors(), 0);
    }
}

#[test]
fn device_change_racing_a_seek_continues_at_the_seek_target() {
    let dir = TempDir::new("change_racing_seek");
    let a = index_file(&dir, "a.wav", 3 * RATE, 0, RATE);
    for (round, gap_ms) in [0u64, 1, 4, 12].into_iter().enumerate() {
        let ctl = NullCtl::new(RATE);
        let h = Harness::with_output(NullOutput::new(Arc::clone(&ctl)));
        h.eng.play(trk(1, &a), 0.0);
        assert!(h.wait_until(Duration::from_secs(2), |h| h.eng.position() > 0.1));
        h.eng.seek(1.5);
        thread::sleep(Duration::from_millis(gap_ms));
        ctl.change_default(if round % 2 == 0 { 44_100 } else { 96_000 });
        // Plays on from the seek target at the new rate (a seek handled
        // in the generation before the reopen would be discarded: silence,
        // position stuck at 1.5).
        assert!(
            h.wait_until(Duration::from_secs(2), |h| h.eng.position() > 1.56),
            "round {round}: position {}",
            h.eng.position()
        );
        let p = h.eng.position();
        assert!(p < 1.5 + 0.5, "round {round}: position {p}");
        // (On a busy machine it may get there before the device changes.)
        assert!(
            h.wait_until(Duration::from_secs(2), |_| ctl
                .starts
                .load(Ordering::SeqCst)
                == 2),
            "round {round}"
        );
        assert_eq!(h.started(1), 1, "round {round}"); // a seek is not a new track
        assert_eq!(h.device_errors(), 0);
    }
}

#[test]
fn volume_ramp_cut_by_a_device_change_ends_at_its_target() {
    let dir = TempDir::new("ramp_device_change");
    let f = const_file(&dir, "c.wav", 3 * RATE as usize, 0.5);
    let ctl = NullCtl::new(RATE);
    let h = Harness::with_output(NullOutput::new(Arc::clone(&ctl)));
    h.eng.play(trk(1, &f), 0.0);
    assert!(h.wait_until(Duration::from_secs(2), |h| h.eng.position() > 0.1));
    assert!(near(f64::from(ctl.peak()), 0.5, 1e-6));
    // The 20 ms ramp starts while the device fades out for the reopen.
    ctl.change_default(44_100);
    h.eng.set_volume(0.5); // gain 0.125
    assert!(h.wait_until(Duration::from_secs(2), |_| ctl
        .starts
        .load(Ordering::SeqCst)
        == 2));
    let p = h.eng.position();
    assert!(h.wait_until(Duration::from_secs(2), |h| h.eng.position() > p + 0.1));
    let peak = f64::from(ctl.peak());
    assert!(near(peak, 0.0625, 1e-3), "gain stuck: peak {peak}");
}

#[test]
fn seek_right_after_playing_a_broken_file_does_not_retry_it() {
    let dir = TempDir::new("seek_after_broken");
    let bad = dir.path("bad.mp3");
    std::fs::write(&bad, b"not audio at all").unwrap();
    let good = index_file(&dir, "good.wav", RATE, 0, RATE);
    let other = index_file(&dir, "other.wav", RATE, 500_000, RATE);
    let h = Harness::new();
    h.enqueue(trk(1, &bad));
    h.enqueue(trk(2, &good));
    h.eng.play(trk(9, &other), 0.0);
    h.out(2400);
    h.eng.play(trk(1, &bad), 0.0);
    h.settle(); // 1 failed; 2 is decoded behind 9's fade-out, not audible
    assert_eq!(h.failed(1), 1);
    assert_eq!(h.started(2), 0);
    // The seek applies to the track play() is about to start: the
    // successor. The broken file is not opened (and reported) again.
    h.eng.seek(0.25);
    let v = h.out(2400);
    h.settle();
    let first = (0..2400).map(|k| idx(&v, k)).find(|&i| i < 500_000);
    assert_eq!(first, Some(12_000));
    assert_eq!(h.failed(1), 1);
    assert_eq!(h.started(2), 1);
    assert_eq!(h.eng.current_id(), 2);
    assert_eq!(lock(&h.st).next_calls, vec![1]);
}

#[test]
fn seek_after_a_play_that_found_nothing_to_play_finishes_once() {
    let dir = TempDir::new("seek_after_nothing");
    let missing = dir.path("missing.flac");
    let other = index_file(&dir, "other.wav", RATE, 0, RATE);
    let h = Harness::new();
    h.eng.play(trk(9, &other), 0.0);
    h.out(2400);
    h.eng.play(trk(1, &missing), 0.0);
    h.settle(); // failed; the end of the stream is not rendered yet
    assert_eq!(h.failed(1), 1);
    assert_eq!(h.eng.state(), PlayState::Playing);
    h.eng.seek(0.5);
    h.render_to_end(1000, RATE as usize);
    assert_eq!(h.failed(1), 1);
    assert_eq!(h.finished(), 1);
    assert_eq!(h.eng.state(), PlayState::Stopped);
}

#[test]
fn unplug_reopens_once_and_stale_notifications_are_ignored() {
    let dir = TempDir::new("unplug");
    let f = index_file(&dir, "f.wav", 2 * RATE, 0, RATE);
    let ctl = NullCtl::new(RATE);
    let h = Harness::with_output(NullOutput::new(Arc::clone(&ctl)));
    h.eng.play(trk(1, &f), 0.0);
    assert!(h.wait_until(Duration::from_secs(2), |h| h.eng.position() > 0.1));
    // Unplugging the device in use: Windows reports a new default device
    // and the stream fails, at about the same time. One reopen handles
    // both. (If the decode thread reopens before the loss is reported, the
    // loss is about the replaced device and is ignored: no DeviceError.)
    let first = lock(&ctl.events).clone().expect("open");
    first.default_device_changed();
    first.device_lost("unplugged (simulated)");
    assert!(h.wait_until(Duration::from_secs(2), |_| ctl
        .starts
        .load(Ordering::SeqCst)
        == 2));
    thread::sleep(Duration::from_millis(50));
    let errors = h.device_errors();
    assert!(errors <= 1, "{errors}");
    assert_eq!(ctl.opens.load(Ordering::SeqCst), 2);
    // Late notifications about the replaced device change nothing.
    first.device_lost("late (simulated)");
    first.default_device_changed();
    thread::sleep(Duration::from_millis(100));
    assert_eq!(h.device_errors(), errors);
    assert_eq!(ctl.opens.load(Ordering::SeqCst), 2);
    assert_eq!(h.eng.state(), PlayState::Playing);
    let p = h.eng.position();
    assert!(h.wait_until(Duration::from_secs(2), |h| h.eng.position() > p + 0.05));
    assert_eq!(h.started(1), 1);
}

#[test]
fn missing_device_reports_device_error_and_pauses_until_it_returns() {
    let dir = TempDir::new("no_device");
    let f = index_file(&dir, "f.wav", RATE / 4, 0, RATE);
    let ctl = NullCtl::new(44_100);
    ctl.fail_open.store(true, Ordering::SeqCst);
    let h = Harness::with_output(NullOutput::new(Arc::clone(&ctl)));
    assert_eq!(h.eng.output_sample_rate(), 48_000); // no device yet
    h.eng.play(trk(1, &f), 0.0);
    assert!(h.wait_until(Duration::from_secs(2), |h| h.device_errors() == 1));
    assert!(h.wait_until(Duration::from_secs(1), |h| h.eng.state()
        == PlayState::Paused));
    let silent = |e: &EngineEvent| matches!(e, EngineEvent::DeviceError { silent: true, .. });
    assert_eq!(h.count(silent), 1);
    // The device comes back (at another rate): resume plays from the start.
    ctl.fail_open.store(false, Ordering::SeqCst);
    h.eng.resume();
    assert!(h.wait_until(Duration::from_secs(3), |h| h.finished() == 1));
    assert_eq!(h.eng.output_sample_rate(), 44_100);
    assert_eq!(h.started(1), 1);
    // A failing start is reported the same way.
    ctl.fail_start.store(true, Ordering::SeqCst);
    h.eng.play(trk(2, &f), 0.0);
    assert!(h.wait_until(Duration::from_secs(2), |h| h.device_errors() == 2));
    assert!(h.wait_until(Duration::from_secs(1), |h| h.eng.state()
        == PlayState::Paused));
}

#[test]
fn non_seekable_decoder_reads_forward() {
    let dir = TempDir::new("non_seekable");
    let f = fake_file(&dir, "noseek", "frames=96000 seek=0");
    let h = Harness::new();
    h.eng.play(trk(1, &f), 1.0);
    let v = h.out(2400);
    assert_eq!(idx(&v, 0), 48_000);
    h.eng.seek(0.5);
    let w = h.out(4800);
    let first = (0..4800).map(|k| idx(&w, k)).find(|&i| i < 40_000);
    assert_eq!(first, Some(24_000));
    h.settle();
    assert!(near(
        h.eng.position(),
        0.5 + (4800 - 480) as f64 / f64::from(RATE),
        0.011
    ));
}

/// A decoder that cannot seek is reopened and read forward to the target,
/// which can take long (a long file, a slow decoder). A newer command
/// interrupts it at once instead of waiting for the read to finish.
#[test]
fn a_new_command_interrupts_reading_forward_to_a_seek_target() {
    let dir = TempDir::new("interrupt_read_forward");
    // 10 minutes, not seekable, 2 ms per read of 4096 frames: reading
    // forward to 9 minutes takes about 13 s.
    let slow = fake_file(&dir, "slow_noseek", "frames=28800000 seek=0 rdelay=2000");
    let good = index_file(&dir, "good.wav", RATE, 100_000, RATE);
    let h = Harness::new();
    h.eng.play(trk(1, &slow), 0.0);
    h.out(1000);
    h.eng.seek(540.0);
    thread::sleep(Duration::from_millis(50)); // the decode thread reads forward
    let t0 = Instant::now();
    h.eng.play(trk(2, &good), 0.0);
    let v = h.out(2400);
    let took = t0.elapsed();
    assert!(
        took < Duration::from_secs(2),
        "the new track waited {took:?}"
    );
    // The old track fades out (10 ms), then the new one starts at its
    // beginning.
    let first = (0..2400).find(|&k| idx(&v, k) >= 100_000).unwrap();
    assert!(first <= 600, "{first}");
    assert_eq!(idx(&v, first), 100_000);
    assert_eq!(idx(&v, 2399), 100_000 + (2399 - first) as i64);
    h.settle();
    assert_eq!(h.eng.current_id(), 2);
    assert_eq!(h.failed(1), 0); // interrupted, not broken
}

#[test]
fn cue_end_applies_when_the_length_is_unknown() {
    let dir = TempDir::new("unknown_length");
    let f = fake_file(&dir, "nolen", "frames=96000 len=0");
    let h = Harness::new();
    h.eng.play(EngineTrack::range(1, &f, 0.5, 1.0), 0.0);
    h.settle();
    assert!(near(h.eng.duration(), 0.5, 1e-9));
    let all = h.render_to_end(1000, 4 * RATE as usize);
    let got: Vec<i64> = (0..all.len() / 2)
        .map(|k| idx(&all, k))
        .filter(|&i| i >= 0)
        .collect();
    assert_eq!(got.len(), 24_000);
    assert_eq!(got[0], 24_000);
    assert_eq!(*got.last().unwrap(), 47_999);
}

#[test]
fn unicode_paths_play() {
    let dir = TempDir::new("unicode");
    let f = index_file(&dir, "歌曲 노래 うた.wav", 4800, 0, RATE);
    let h = Harness::new();
    h.eng.play(trk(1, &f), 0.0);
    let out = h.render_to_end(1000, RATE as usize);
    assert_eq!(h.started(1), 1);
    assert_eq!(h.all_failed(), 0);
    assert_eq!(
        (0..out.len() / 2).filter(|&k| idx(&out, k) >= 0).count(),
        4800
    );
}

/// Float PCM files carry raw IEEE samples: a damaged one (or a buggy
/// encoder) can hold NaN, infinities or absurd values. None of it may reach
/// the output (NaN in a float stream can break the system mixer's filters
/// until the stream restarts) or poison the resampler, whose state is kept
/// across a gapless transition: the next track plays clean.
#[test]
fn non_finite_and_huge_samples_never_reach_the_output() {
    let dir = TempDir::new("nan_samples");
    let rate = 44_100u32;
    let mut bad = Vec::new();
    for i in 0..rate / 2 {
        let v = match i % 1000 {
            100 => f32::NAN,
            200 => f32::INFINITY,
            300 => f32::NEG_INFINITY,
            400 => 1e30,
            500 => -3e38,
            _ => 0.25 * (i as f32 * 0.05).sin(),
        };
        bad.extend_from_slice(&[v, v]);
    }
    let a = dir.path("bad_float.wav");
    write_wav(&a, rate, 2, &bad);
    let b = sine_file(&dir, "clean.wav", rate, 2, 1000.0, 0.5, 0.5);
    let h = Harness::new();
    h.enqueue(trk(1, &a));
    h.enqueue(trk(2, &b));
    h.eng.play(trk(1, &a), 0.0);
    let all = h.render_to_end(1000, 4 * RATE as usize);
    assert_eq!(h.started(2), 1);
    let worst = all.iter().fold(
        0f32,
        |m, v| if v.is_nan() { f32::NAN } else { m.max(v.abs()) },
    );
    assert!(worst.is_finite() && worst <= 8.0, "worst sample {worst}");
    // B (from output frame 24000 on) is a clean 1 kHz sine.
    let mut err = 0f64;
    for k in 24_000 + 2400..47_000 {
        let t = (k - 24_000) as f64 / 48_000.0;
        let ideal = 0.5 * (2.0 * std::f64::consts::PI * 1000.0 * t).sin();
        err = err.max((f64::from(all[2 * k]) - ideal).abs());
    }
    assert!(err < 2e-3, "B deviates by {err}");
}

/// The ring is sized as in the C++ engine: half a second rounded up to a
/// power of two (the margin for opening the next file at a gapless
/// transition).
#[test]
fn ring_holds_at_least_half_a_second_rounded_up_like_the_cpp_engine() {
    for (rate, frames) in [
        (8_000u32, 8192usize),
        (22_050, 16_384),
        (44_100, 32_768),
        (48_000, 32_768),
        (96_000, 65_536),
        (192_000, 131_072),
        (768_000, 524_288),
    ] {
        assert_eq!(ring_capacity(rate), frames, "{rate} Hz");
    }
}

/// A damaged or hostile file can declare any sample rate (WAV stores a free
/// 32-bit field) or channel count. Converting 1 Hz to 48 kHz would build a
/// resampler with gigabyte-sized blocks, and a huge channel count a
/// gigabyte decode buffer: the process would abort on the allocation. Such
/// tracks are reported as failed and skipped.
#[test]
fn absurd_source_rates_and_channel_counts_fail_cleanly() {
    let dir = TempDir::new("absurd_format");
    let tiny = fake_file(&dir, "tiny_rate", "rate=1 frames=10");
    let huge_ch = fake_file(&dir, "huge_channels", "ch=1000000 frames=10");
    let wav = dir.path("one_hz.wav");
    write_wav(&wav, 1, 2, &[0.25; 2 * 64]);
    let good = index_file(&dir, "good.wav", 4800, 0, RATE);
    let h = Harness::new();
    h.enqueue(trk(1, &tiny));
    h.enqueue(trk(2, &huge_ch));
    h.enqueue(trk(3, &wav));
    h.enqueue(trk(4, &good));
    let t0 = Instant::now();
    h.eng.play(trk(1, &tiny), 0.0);
    let all = h.render_to_end(1000, RATE as usize);
    assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
    for id in 1..=3 {
        assert_eq!(h.failed(id), 1, "track {id}: {:?}", h.events());
        assert_eq!(h.started(id), 0, "track {id}");
    }
    assert_eq!(h.started(4), 1);
    assert_eq!(
        (0..all.len() / 2).filter(|&k| idx(&all, k) >= 0).count(),
        4800
    );
    let msg = h.events().into_iter().find_map(|e| match e {
        EngineEvent::TrackFailed { id: 1, message } => Some(message),
        _ => None,
    });
    assert_eq!(msg.as_deref(), Some("unsupported sample rate: 1 Hz"));
}

/// A default-device change waits (at most 300 ms) for the output to fade
/// out before reopening. A stream that has failed meanwhile never will: as
/// soon as the failure is reported, the reopen goes ahead.
#[test]
fn device_change_does_not_wait_for_a_fade_from_a_failed_stream() {
    let dir = TempDir::new("change_failed_stream");
    let f = index_file(&dir, "f.wav", 3 * RATE, 0, RATE);
    let ctl = NullCtl::new(RATE);
    let h = Harness::with_output(NullOutput::new(Arc::clone(&ctl)));
    h.eng.play(trk(1, &f), 0.0);
    assert!(h.wait_until(Duration::from_secs(2), |h| h.eng.position() > 0.1));
    let events = lock(&ctl.events).clone().expect("open");
    ctl.hang.store(true, Ordering::SeqCst);
    assert!(h.wait_until(Duration::from_secs(1), |_| {
        let r = ctl.renders.load(Ordering::SeqCst);
        thread::sleep(Duration::from_millis(25));
        ctl.renders.load(Ordering::SeqCst) == r
    }));
    let t0 = Instant::now();
    events.default_device_changed(); // the fade-out never comes
    thread::sleep(Duration::from_millis(30));
    events.device_lost("stream failed (simulated)");
    assert!(
        h.wait_until(Duration::from_secs(2), |_| ctl.opens.load(Ordering::SeqCst)
            == 2)
    );
    let took = t0.elapsed();
    assert!(took < Duration::from_millis(200), "reopened after {took:?}");
    // Playback carries on from where it was on the new device.
    assert!(h.wait_until(Duration::from_secs(2), |_| ctl
        .starts
        .load(Ordering::SeqCst)
        == 2));
    let p = h.eng.position();
    assert!(h.wait_until(Duration::from_secs(2), |h| h.eng.position() > p + 0.05));
    assert_eq!(h.eng.state(), PlayState::Playing);
    assert_eq!(h.started(1), 1);
}

/// Random commands from two threads, racing real-time rendering, device
/// changes at other rates, lost devices and failing opens. Afterwards the
/// engine must be consistent and fully working: a final play() is heard
/// from its offset, the device is started and stopped in pairs, and the
/// engine drops promptly.
#[test]
fn random_commands_and_device_events_in_real_time_leave_a_working_engine() {
    let dir = TempDir::new("random_rt");
    let a = index_file(&dir, "a.wav", RATE / 5, 0, RATE);
    let b = index_file(&dir, "b.wav", 2 * RATE, 500_000, RATE);
    let c = sine_file(&dir, "c441.wav", 44_100, 1, 440.0, 0.3, 0.5);
    let bad = dir.path("bad.mp3");
    std::fs::write(&bad, b"not audio").unwrap();
    for seed in 1..=3u32 {
        let ctl = NullCtl::new(RATE);
        let h = Harness::with_output(NullOutput::new(Arc::clone(&ctl)));
        lock(&h.st).repeat_last = true;
        for (id, p) in [(1, &a), (2, &bad), (3, &c), (4, &a), (5, &b)] {
            h.enqueue(trk(id, p));
        }
        thread::scope(|s| {
            for worker in 0..2u32 {
                let (h, ctl, files) = (&h, &ctl, [&a, &b, &c, &bad]);
                s.spawn(move || {
                    let mut x = seed * 7919 + worker * 104_729;
                    let mut rnd = move || {
                        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        x >> 8
                    };
                    for _ in 0..150 {
                        match rnd() % 12 {
                            0 | 1 => {
                                let id = 1 + u64::from(rnd() % 5);
                                let f = files[(rnd() % 4) as usize];
                                h.eng.play(trk(id, f), f64::from(rnd() % 100) / 200.0);
                            }
                            2 | 3 => h.eng.seek(f64::from(rnd() % 2500) / 1000.0),
                            4 => h.eng.pause(),
                            5 => h.eng.resume(),
                            6 => h.eng.toggle_pause(),
                            7 if rnd() % 3 == 0 => h.eng.stop(),
                            8 if worker == 0 => {
                                let rates = [44_100, 48_000, 96_000, 22_050];
                                ctl.change_default(rates[(rnd() % 4) as usize]);
                            }
                            9 if worker == 0 && rnd() % 3 == 0 => {
                                ctl.lose.store(true, Ordering::SeqCst);
                            }
                            10 if worker == 0 => {
                                ctl.fail_open.store(rnd() % 4 == 0, Ordering::SeqCst);
                            }
                            _ => {
                                let p = h.eng.position();
                                assert!(p.is_finite() && p >= 0.0, "{p}");
                                let d = h.eng.duration();
                                assert!(d.is_finite() && d >= 0.0, "{d}");
                                let _ = (h.eng.stream_info(), h.eng.current_id());
                            }
                        }
                        thread::sleep(Duration::from_micros(u64::from(rnd() % 4000)));
                    }
                });
            }
        });
        // Settle: a working device, then one last play().
        ctl.fail_open.store(false, Ordering::SeqCst);
        ctl.lose.store(false, Ordering::SeqCst);
        h.eng.stop();
        let before = h.events().len();
        h.eng.play(trk(99, &b), 0.5);
        assert!(
            h.wait_until(Duration::from_secs(3), |h| h.eng.current_id() == 99
                && h.eng.position() > 0.55),
            "seed {seed}: state {:?}, id {}, position {}, events {:?}",
            h.eng.state(),
            h.eng.current_id(),
            h.eng.position(),
            &h.events()[before..]
        );
        let p = h.eng.position();
        assert!(p < 1.5, "seed {seed}: position {p}");
        assert_eq!(h.eng.state(), PlayState::Playing, "seed {seed}");
        // (Events come from another thread, on a busy machine a little later.)
        let new = EngineEvent::TrackStarted { id: 99 };
        h.wait_until(Duration::from_secs(1), |h| {
            h.events()[before..].contains(&new)
        });
        let later = h.events()[before..].to_vec();
        let started: Vec<_> = later
            .iter()
            .filter(|e| matches!(e, EngineEvent::TrackStarted { .. }))
            .collect();
        assert_eq!(
            started.last(),
            Some(&&EngineEvent::TrackStarted { id: 99 }),
            "seed {seed}: {later:?}"
        );
        assert!(h.wait_until(Duration::from_secs(1), |h| h.eng.position() > p + 0.05));
        let t0 = Instant::now();
        drop(h);
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "seed {seed}: {:?}",
            t0.elapsed()
        );
        assert_eq!(
            ctl.starts.load(Ordering::SeqCst),
            ctl.stops.load(Ordering::SeqCst),
            "seed {seed}"
        );
        // Closed: every successful open was followed by a close.
        assert!(lock(&ctl.events).is_none(), "seed {seed}");
    }
}

#[test]
fn position_advances_smoothly_in_real_time() {
    let dir = TempDir::new("position_rt");
    let f = index_file(&dir, "f.wav", RATE, 0, RATE);
    let ctl = NullCtl::new(RATE);
    let h = Harness::with_output(NullOutput::new(Arc::clone(&ctl)));
    h.eng.play(trk(1, &f), 0.0);
    assert!(h.wait_until(Duration::from_secs(2), |h| h.started(1) == 1));
    let t0 = Instant::now();
    let p0 = h.eng.position();
    let mut last = p0;
    while t0.elapsed() < Duration::from_millis(300) {
        let p = h.eng.position();
        assert!(p >= last, "position went back: {last} -> {p}");
        last = p;
        thread::sleep(Duration::from_millis(3));
    }
    let advanced = last - p0;
    let wall = t0.elapsed().as_secs_f64();
    assert!(near(advanced, wall, 0.08), "advanced {advanced} in {wall}");
}

// ---------------------------------------------------------------------------
// The tap for the bars
// ---------------------------------------------------------------------------

/// The mono mix of rendered stereo frames.
fn mono(out: &[f32]) -> Vec<f32> {
    out.chunks(2).map(|f| (f[0] + f[1]) * 0.5).collect()
}

fn visual(h: &Harness, len: usize) -> Option<Vec<f32>> {
    let mut v = vec![7.0; len];
    let live = h.eng.visual_samples(&mut v);
    assert!(live || v.iter().all(|&x| x == 0.0));
    live.then_some(v)
}

#[test]
fn visual_samples_are_exactly_what_was_rendered_last() {
    let dir = TempDir::new("visual");
    // Gapless into a mono file at another rate, with a seek on the way.
    let a = sine_file(&dir, "a.wav", RATE, 2, 440.0, 1.0, 0.5);
    let b = sine_file(&dir, "b.wav", 44_100, 1, 880.0, 1.0, 0.5);
    let h = Harness::new();
    h.enqueue(trk(1, &a));
    h.enqueue(trk(2, &b));
    assert!(!h.eng.visual());
    h.eng.set_visual(true);
    assert!(h.eng.visual());
    assert_eq!(h.eng.visual_rate(), 48_000.0);
    assert_eq!(visual(&h, 512), None, "stopped");
    h.eng.play(trk(1, &a), 0.0);
    let mut all = vec![0.0; 2048];
    for i in 0..60 {
        if i == 10 {
            h.eng.seek(0.6);
        }
        all.extend(mono(&h.out(777)));
        assert_eq!(
            visual(&h, 2048).unwrap(),
            all[all.len() - 2048..],
            "period {i}"
        );
    }
    assert_eq!(h.started(2), 1);
    h.eng.stop();
    h.out(2048);
    h.settle();
    assert_eq!(visual(&h, 512), None, "stopped again");
}

#[test]
fn bars_do_not_follow_volume_and_mute_but_do_follow_a_pause() {
    let dir = TempDir::new("visual_volume");
    let a = sine_file(&dir, "a.wav", RATE, 2, 1000.0, 5.0, 0.5);
    let h = Harness::new();
    h.eng.set_visual(true);
    h.eng.set_volume(0.05);
    let mut bars = Spectrum::new(16);
    let frame = |bars: &mut Spectrum| {
        h.out(1600);
        h.eng.update_spectrum(bars, 1.0 / 30.0)
    };
    h.eng.play(trk(1, &a), 0.0);
    for _ in 0..10 {
        assert!(frame(&mut bars));
    }
    let top = |b: &Spectrum| b.levels().iter().fold(0f32, |m, &l| m.max(l));
    assert!(top(&bars) > 0.7, "{bars:?}");
    h.eng.set_muted(true);
    for _ in 0..30 {
        frame(&mut bars);
    }
    assert!(top(&bars) > 0.7, "{bars:?}");
    assert!(h.out(100).iter().all(|&v| v == 0.0));
    // Paused: everything falls, and update_spectrum says when it lies.
    h.eng.pause();
    let frames = (1..100).find(|_| !frame(&mut bars));
    assert!(frames.is_some_and(|n| (15..60).contains(&n)), "{frames:?}");
    assert!(bars.at_rest());
    assert_eq!(visual(&h, 2048), None);
    // Resumed: nothing of what came before the pause.
    h.eng.resume();
    h.out(100);
    let v = visual(&h, 2048).unwrap();
    assert!(v[..1948].iter().all(|&x| x == 0.0));
    assert!(v[1948..].iter().any(|&x| x != 0.0));
    assert!(frame(&mut bars));
}

#[test]
fn the_tap_can_be_switched_at_any_time() {
    let dir = TempDir::new("visual_switch");
    let a = sine_file(&dir, "a.wav", 44_100, 2, 300.0, 5.0, 0.5);
    let play = |switch: bool| {
        let h = Harness::new();
        h.eng.play(trk(1, &a), 0.0);
        let mut all = Vec::new();
        for i in 0..100 {
            if switch {
                h.eng.set_visual(i % 7 < 3);
            }
            let out = h.out(1000);
            if switch {
                let v = visual(&h, 3000);
                assert_eq!(v.is_some(), i % 7 < 3, "period {i}");
                if let Some(v) = v {
                    // From where it was switched on, not a sample earlier.
                    let known = (i % 7 + 1) * 1000;
                    assert!(v[..3000 - known].iter().all(|&x| x == 0.0));
                    assert_eq!(v[2000..], mono(&out));
                }
            }
            all.extend(out);
        }
        all
    };
    // What is played is the same with it and without it.
    assert_eq!(play(false), play(true));
}

#[test]
fn visual_samples_at_a_high_rate_come_at_about_48_khz() {
    let dir = TempDir::new("visual_rate");
    let a = sine_file(&dir, "a.wav", 96_000, 2, 1000.0, 1.0, 0.5);
    for (rate, expected) in [(96_000, 48_000.0), (192_000, 48_000.0), (22_050, 22_050.0)] {
        let h = Harness::with(EngineOptions::offline(rate));
        h.eng.set_visual(true);
        assert_eq!(h.eng.visual_rate(), expected);
        h.eng.play(trk(1, &a), 0.0);
        let mut bars = Spectrum::new(20);
        for _ in 0..10 {
            h.out(rate as usize / 30);
            assert!(h.eng.update_spectrum(&mut bars, 1.0 / 30.0));
        }
        let edges = bars.band_edges(expected);
        let band = (0..20).max_by(|&a, &b| bars.levels()[a].total_cmp(&bars.levels()[b]));
        let band = band.unwrap();
        assert!(edges[band] <= 1000.0 && edges[band + 1] > 1000.0, "{rate}");
    }
}

/// In real time: the middle of the window is what leaves the speakers now,
/// by the delay the backend tells.
#[test]
fn bars_show_what_is_heard_not_what_is_rendered() {
    let dir = TempDir::new("visual_latency");
    let a = index_file(&dir, "a.wav", 10 * RATE, 0, RATE);
    // Told, or the fallback of 50 ms.
    for (told, delay) in [(150, 0.150), (300, 0.300), (0, 0.050)] {
        let ctl = NullCtl::new(RATE);
        ctl.ahead_ms.store(told, Ordering::SeqCst);
        let h = Harness::with_output(NullOutput::new(Arc::clone(&ctl)));
        h.eng.set_visual(true);
        h.eng.play(trk(1, &a), 0.0);
        assert!(h.wait_until(Duration::from_secs(5), |h| h.eng.position() > 0.4));
        let mut off = Vec::new();
        for _ in 0..40 {
            thread::sleep(Duration::from_millis(7));
            // `position` is where the callback is.
            let rendered = h.eng.position();
            let Some(v) = visual(&h, 512) else { continue };
            // The mono mix of an index file is ((index + 1) / 2^20 + 1) / 2.
            let index = (f64::from(v[256]) * 2.0 - 1.0) * SCALE - 1.0;
            off.push(rendered - delay - index / f64::from(RATE));
        }
        assert!(off.len() > 30, "{} windows", off.len());
        off.sort_by(f64::total_cmp);
        // The median: a busy machine delays single callbacks.
        let off = off[off.len() / 2];
        assert!(off.abs() < 0.020, "{told} ms told: off by {off} s");
        // Paused: soon nothing.
        h.eng.pause();
        assert!(h.wait_until(Duration::from_secs(2), |h| visual(h, 512).is_none()));
    }
}

#[test]
fn bars_go_on_after_a_device_change_to_another_rate() {
    let dir = TempDir::new("visual_device");
    let a = sine_file(&dir, "a.wav", RATE, 2, 1000.0, 20.0, 0.5);
    let ctl = NullCtl::new(RATE);
    let h = Harness::with_output(NullOutput::new(Arc::clone(&ctl)));
    h.eng.set_visual(true);
    h.eng.play(trk(1, &a), 0.0);
    let limit = Duration::from_secs(5);
    assert!(h.wait_until(limit, |h| visual(h, 512).is_some()));
    for rate in [96_000, 44_100] {
        ctl.change_default(rate);
        assert!(h.wait_until(limit, |h| h.eng.output_sample_rate() == rate));
        assert!(h.wait_until(limit, |h| visual(h, 512).is_some()), "{rate}");
    }
    ctl.lose.store(true, Ordering::SeqCst);
    assert!(h.wait_until(limit, |h| h.device_errors() == 1));
    assert!(h.wait_until(limit, |h| visual(h, 512).is_some()));
}

// ---------------------------------------------------------------------------
// Gain
// ---------------------------------------------------------------------------

/// The gain of every output frame of index files (their right channel is 1).
fn gains_of(out: &[f32]) -> Vec<f32> {
    out.chunks_exact(2).map(|f| f[1]).collect()
}

#[test]
fn a_tracks_gain_starts_and_ends_exactly_with_it() {
    let dir = TempDir::new("gain_gapless");
    let n = RATE / 2;
    let h = Harness::new();
    for (id, gain) in [(1, 0.5), (2, 0.25), (3, 1.0), (4, 2.0)] {
        let f = index_file(&dir, &format!("{id}.wav"), n, 0, RATE);
        h.set_gain(id, gain);
        h.enqueue(trk(id, &f));
    }
    let first = lock(&h.st).queue[0].clone();
    h.eng.play(first, 0.0);
    let out = h.out(4 * n as usize);
    let fade = RATE as usize / 100;
    for (k, g) in gains_of(&out).into_iter().enumerate().skip(fade) {
        let want = [0.5, 0.25, 1.0, 2.0][k / n as usize];
        assert_eq!(g, want, "frame {k}");
        assert_eq!(idx(&out, k), (k % n as usize) as i64);
    }
}

/// Two songs of a CUE sheet are one recording: a step of the gain in the
/// middle of its sound would click.
#[test]
fn the_gain_does_not_jump_where_a_cue_sheet_cuts_a_recording() {
    let dir = TempDir::new("gain_cue");
    let f = index_file(&dir, "a.wav", 2 * RATE, 0, RATE);
    let h = Harness::new();
    h.set_gain(1, 0.25);
    h.set_gain(2, 1.0);
    h.enqueue(EngineTrack::range(1, f.clone(), 0.0, 1.0));
    h.enqueue(EngineTrack::range(2, f, 1.0, 0.0));
    let first = lock(&h.st).queue[0].clone();
    h.eng.play(first, 0.0);
    let out = h.out(2 * RATE as usize);
    let g = gains_of(&out);
    let (cut, fade) = (RATE as usize, RATE as usize / 100);
    assert!(g[fade..cut].iter().all(|&g| g == 0.25));
    assert!(g[cut - 1..cut + fade]
        .windows(2)
        .all(|w| w[1] > w[0] && w[1] < w[0] * 1.01));
    assert!(g[cut + fade..].iter().all(|&g| g == 1.0));
}

/// The resampler goes on over the boundary and holds audio of both tracks:
/// the gain still changes at the boundary.
#[test]
fn the_gain_changes_at_a_resampled_boundary() {
    let dir = TempDir::new("gain_resampled");
    let h = Harness::new();
    for (id, gain) in [(1, 0.5), (2, 0.2)] {
        let f = dir.path(&format!("{id}.wav"));
        write_wav(&f, 44_100, 1, &[1.0; 44_100]);
        h.set_gain(id, gain);
        h.enqueue(trk(id, &f));
    }
    let first = lock(&h.st).queue[0].clone();
    h.eng.play(first, 0.0);
    let out = gains_of(&h.out(2 * RATE as usize - 2000));
    let near_enough = |v: &[f32], g: f32| v.iter().all(|x| (x - g).abs() < 0.002);
    assert!(near_enough(&out[2000..47_400], 0.5));
    assert!(near_enough(&out[48_600..], 0.2));
    let half_way = out.iter().skip(2000).position(|&g| g < 0.35).unwrap() + 2000;
    assert!((47_999..=48_001).contains(&half_way), "{half_way}");
}

#[test]
fn a_new_gain_is_reached_in_a_smooth_glide() {
    let dir = TempDir::new("gain_glide");
    let a = index_file(&dir, "a.wav", 10 * RATE, 0, RATE);
    let h = Harness::new();
    h.set_gain(1, 0.5);
    h.eng.play(trk(1, &a), 0.0);
    let mut out = h.out(RATE as usize);
    h.set_gain(1, 0.9);
    out.extend(h.out(RATE as usize / 2));
    // Another one on the way there, and the same once more (no news).
    h.set_gain(1, 1.0);
    h.set_gain(1, 1.0);
    out.extend(h.out(4 * RATE as usize));
    let g = gains_of(&out);
    let fade = RATE as usize / 100;
    let ring = ring_capacity(RATE);
    let from = g.iter().skip(fade).position(|&g| g != 0.5).unwrap() + fade;
    assert!((RATE as usize..RATE as usize + ring).contains(&from));
    let done = g.iter().position(|&g| g == 1.0).unwrap();
    assert!(done - from <= 2 * RATE as usize, "{from}..{done}");
    for (k, w) in g.windows(2).enumerate().skip(fade) {
        // Upwards only, and never by more than what a second needs.
        assert!(w[1] >= w[0] && w[1] <= w[0] * 1.00002, "frame {k}: {w:?}");
    }
    // Arrived: bit for bit what is in the file.
    for k in done..g.len() {
        assert_eq!(out[2 * k], ((k + 1) as f64 / SCALE) as f32);
        assert_eq!(out[2 * k + 1], 1.0);
    }
}

#[test]
fn after_a_seek_or_a_pause_the_gain_is_right() {
    let dir = TempDir::new("gain_seek");
    let a = index_file(&dir, "a.wav", 20 * RATE, 0, RATE);
    let h = Harness::new();
    h.set_gain(1, 0.5);
    h.eng.play(trk(1, &a), 0.0);
    h.out(RATE as usize);
    // A seek in the middle of a glide, and one that comes with the news.
    for (gain, wait, to) in [(0.25, RATE as usize, 5.0), (0.75, 0, 10.0)] {
        h.set_gain(1, gain);
        h.out(wait);
        h.eng.seek(to);
        let out = gains_of(&h.out(RATE as usize));
        assert!(out[2 * RATE as usize / 100..].iter().all(|&g| g == gain));
    }
    // While paused: nothing jumps on resume, and it gets there.
    h.eng.pause();
    h.out(4096);
    h.set_gain(1, 0.5);
    h.settle();
    h.eng.resume();
    let out = gains_of(&h.out(3 * RATE as usize));
    let fade = RATE as usize / 100;
    assert_eq!(out[fade], 0.75);
    assert!(out[fade..]
        .windows(2)
        .all(|w| w[1] <= w[0] && w[1] > w[0] * 0.9999));
    assert_eq!(out.last(), Some(&0.5));
}

#[test]
fn repeat_one_asks_for_the_gain_again() {
    let dir = TempDir::new("gain_repeat");
    let a = index_file(&dir, "a.wav", RATE, 0, RATE);
    let h = Harness::new();
    h.enqueue(trk(1, &a));
    lock(&h.st).repeat_last = true;
    lock(&h.st).gains.insert(1, 0.5);
    h.eng.play(trk(1, &a), 0.0);
    h.out(RATE as usize / 10);
    lock(&h.st).gains.insert(1, 0.8); // (without telling)
    let g = gains_of(&h.out(2 * RATE as usize));
    let boundary = RATE as usize - RATE as usize / 10;
    assert_eq!((g[boundary - 1], g[boundary]), (0.5, 0.8));
}

#[test]
fn a_reopened_device_plays_at_the_gain() {
    let dir = TempDir::new("gain_device");
    let a = const_file(&dir, "a.wav", 20 * RATE as usize, 0.8);
    let ctl = NullCtl::new(RATE);
    let h = Harness::with_output(NullOutput::new(Arc::clone(&ctl)));
    h.set_gain(1, 0.25);
    h.eng.play(trk(1, &a), 0.0);
    let limit = Duration::from_secs(5);
    let right = |_: &Harness| (ctl.peak() - 0.2).abs() < 0.001;
    assert!(h.wait_until(limit, right));
    ctl.change_default(44_100);
    assert!(h.wait_until(limit, |h| h.eng.output_sample_rate() == 44_100));
    assert!(h.wait_until(limit, right));
    assert!(h.eng.position() > 0.0);
}

#[test]
fn a_gain_that_is_none_is_harmless() {
    let dir = TempDir::new("gain_bad");
    let a = index_file(&dir, "a.wav", RATE, 0, RATE);
    let last = RATE as usize / 10 - 1;
    for (gain, want) in [
        (f32::NAN, 1.0),
        (-1.0, 0.001),
        (0.0, 0.001),
        (f32::INFINITY, 8.0),
    ] {
        let h = Harness::new();
        h.set_gain(1, gain);
        h.eng.play(trk(1, &a), 0.0);
        assert_eq!(gains_of(&h.out(last + 1))[last], want);
    }
    let cb = Callbacks::default().with_gain(|_| panic!("in the gain callback"));
    let eng = AudioEngine::new(cb, EngineOptions::offline(RATE)).unwrap();
    eng.play(trk(1, &a), 0.0);
    let mut out = vec![0f32; 2 * (last + 1)];
    eng.render_offline(&mut out);
    assert_eq!(gains_of(&out)[last], 1.0);
    // The signal may outlive the engine.
    let signal = eng.gain_signal();
    drop(eng);
    signal.changed();
}

/// The whole of it: a loud and a quiet file, measured, come out equal.
#[test]
fn measured_files_play_equally_loud() {
    use crate::loudness::{measure, Meter, TARGET_LUFS};
    let dir = TempDir::new("gain_measured");
    let h = Harness::new();
    let mut x = 1u32;
    for (id, rate, amp) in [(1, 44_100, 0.9f32), (2, 48_000, 0.12), (3, 22_050, 0.4)] {
        // Noise that swells, so that there are loud and quiet blocks.
        let d: Vec<f32> = (0..8 * rate)
            .map(|i| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let swell = 0.6 + 0.4 * (i as f32 / rate as f32 * 2.0).sin();
                amp * swell * (x as i32 as f32 / 2_147_483_648.0)
            })
            .collect();
        let f = dir.path(&format!("{id}.wav"));
        write_wav(&f, rate, 1, &d);
        let l = measure(Path::new(&f), 0.0, 0.0, &mut || true).unwrap();
        assert!((l.lufs.unwrap() - TARGET_LUFS).abs() > 3.0, "{l:?}");
        h.set_gain(id, l.gain());
        h.enqueue(trk(id, &f));
    }
    let first = lock(&h.st).queue[0].clone();
    h.eng.play(first, 0.0);
    for _ in 0..3 {
        let mut m = Meter::new(RATE);
        m.add(&h.out(8 * RATE as usize));
        let l = m.finish();
        assert!((l.lufs.unwrap() - TARGET_LUFS).abs() < 0.5, "{l:?}");
        assert!(l.peak < 1.0, "{l:?}");
    }
}

/// CPU cost of the decode thread and the render path for a 44.1 kHz MP3
/// played at 48 kHz (decode + resample + ring + callback). Run with
/// `cargo test --release -p wp-audio cpu_cost -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark"]
fn cpu_cost_mp3_44k1_to_48k() {
    #[cfg(target_os = "linux")]
    {
        fn task_cpu_ns(tid: &str) -> u64 {
            std::fs::read_to_string(format!("/proc/self/task/{tid}/schedstat"))
                .ok()
                .and_then(|s| s.split_whitespace().next()?.parse().ok())
                .unwrap_or(0)
        }
        fn find_task(name: &str) -> Option<String> {
            std::fs::read_dir("/proc/self/task")
                .ok()?
                .flatten()
                .find_map(|e| {
                    let comm = std::fs::read_to_string(e.path().join("comm")).ok()?;
                    (comm.trim() == name).then(|| e.file_name().to_string_lossy().into_owned())
                })
        }
        let me = std::fs::read_link("/proc/thread-self")
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap();
        const SECONDS: u32 = 60;
        let mp3 = fixture("tone_44k_stereo.mp3");
        let left = Arc::new(AtomicU32::new(SECONDS - 1));
        let (l, p) = (Arc::clone(&left), mp3.clone());
        let cb = Callbacks::new(
            move |_| (l.fetch_sub(1, Ordering::SeqCst) > 0).then(|| EngineTrack::new(2, p.clone())),
            |_| {},
        );
        let eng = AudioEngine::new(cb, EngineOptions::offline(RATE)).unwrap();
        let decode = find_task("wp-audio-decode").unwrap();
        let (d0, r0) = (task_cpu_ns(&decode), task_cpu_ns(&me));
        let t0 = Instant::now();
        eng.play(EngineTrack::new(1, mp3), 0.0);
        let mut buf = vec![0f32; 480 * 2]; // 10 ms periods, like a device
        let mut frames = 0u64;
        while eng.state() != PlayState::Stopped && frames < u64::from(SECONDS + 5) * u64::from(RATE)
        {
            frames += eng.render_offline(&mut buf) as u64;
        }
        let wall = t0.elapsed();
        let (d1, r1) = (task_cpu_ns(&decode), task_cpu_ns(&me));
        let audio = frames as f64 / f64::from(RATE);
        let per_s = |ns: u64| ns as f64 / 1e6 / audio;
        println!(
            "audio {audio:.1} s, wall {wall:?}: decode thread {:.3} ms CPU per s of audio ({:.3} %), \
             render path {:.3} ms per s ({:.3} %)",
            per_s(d1 - d0),
            per_s(d1 - d0) / 10.0,
            per_s(r1 - r0),
            per_s(r1 - r0) / 10.0
        );
        assert!(audio > f64::from(SECONDS) - 1.0);
    }
}
