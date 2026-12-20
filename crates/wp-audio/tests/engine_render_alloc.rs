//! The engine's output callback (`Renderer::render`) must never touch the
//! heap. This test binary has its own counting global allocator (the unit
//! tests already install one for the resampler), and drives the engine
//! through the public `Output` trait with a real-time paced output whose
//! audio thread registers its stack around every `render` call.

use std::alloc::{GlobalAlloc, Layout, System};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use wp_audio::engine::{
    AudioEngine, Callbacks, EngineEvent, EngineOptions, EngineTrack, PlayState,
};
use wp_audio::output::{DeviceEvents, Output, OutputError, Renderer, StartError};

// -- allocation counter --------------------------------------------------------

/// Counts heap operations made while the current stack address lies in
/// `[STACK_LO, STACK_HI)`: the render thread registers its own stack around
/// each `render` call. A stack-address check needs no thread-local storage
/// (which can itself allocate on first use on some targets).
struct CountingAlloc;

static STACK_LO: AtomicUsize = AtomicUsize::new(0);
static STACK_HI: AtomicUsize = AtomicUsize::new(0);
static RENDER_HEAP_OPS: AtomicUsize = AtomicUsize::new(0);

#[inline(always)]
fn note_heap_op() {
    let lo = STACK_LO.load(Ordering::Relaxed);
    if lo == 0 {
        return;
    }
    let probe = 0u8;
    let here = std::hint::black_box(&probe) as *const u8 as usize;
    if here >= lo && here < STACK_HI.load(Ordering::Relaxed) {
        RENDER_HEAP_OPS.fetch_add(1, Ordering::Relaxed);
    }
}

// SAFETY: every method forwards to the system allocator with the caller's
// arguments unchanged; the bookkeeping only reads and bumps atomics.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note_heap_op();
        // SAFETY: forwarded unchanged; the caller upholds `alloc`'s contract.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note_heap_op();
        // SAFETY: `ptr` was allocated by `System` (through this allocator)
        // with `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note_heap_op();
        // SAFETY: forwarded unchanged.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note_heap_op();
        // SAFETY: forwarded unchanged; `ptr` was allocated by `System` with
        // `layout`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

// -- a paced output whose render thread is watched ------------------------------

const STACK: usize = 1 << 20;
const RATE: u32 = 48_000;

struct Running {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<Renderer>,
}

struct WatchedOutput {
    renders: Arc<AtomicU64>,
    running: Option<Running>,
}

impl Output for WatchedOutput {
    fn open(&mut self, _events: DeviceEvents) -> Result<u32, OutputError> {
        Ok(RATE)
    }

    fn start(&mut self, mut renderer: Renderer) -> Result<(), StartError> {
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_stop, renders) = (Arc::clone(&stop), Arc::clone(&self.renders));
        let handle = thread::Builder::new()
            .name("watched-output".to_owned())
            .stack_size(STACK)
            .spawn(move || {
                // Odd period sizes on purpose: the callback handles any size.
                let mut buf = vec![0f32; 2 * 1024];
                let sizes = [480usize, 441, 1024, 1, 0, 960, 333];
                let marker = 0u8;
                let top = std::hint::black_box(&marker) as *const u8 as usize;
                // Well inside this thread's own stack.
                let (lo, hi) = (top - STACK + (128 << 10), top + 256);
                let t0 = Instant::now();
                let mut rendered = 0u64;
                let mut i = 0;
                while !thread_stop.load(Ordering::SeqCst) {
                    let n = sizes[i % sizes.len()];
                    i += 1;
                    STACK_HI.store(hi, Ordering::SeqCst);
                    STACK_LO.store(lo, Ordering::SeqCst);
                    renderer.render(&mut buf[..2 * n]);
                    STACK_LO.store(0, Ordering::SeqCst);
                    renders.fetch_add(1, Ordering::Relaxed);
                    rendered += n as u64;
                    let due = t0 + Duration::from_secs_f64(rendered as f64 / f64::from(RATE));
                    let now = Instant::now();
                    if due > now {
                        thread::park_timeout(due - now);
                    }
                }
                renderer
            })
            .expect("spawn render thread");
        self.running = Some(Running { stop, handle });
        Ok(())
    }

    fn stop(&mut self) -> Option<Renderer> {
        let r = self.running.take()?;
        r.stop.store(true, Ordering::SeqCst);
        r.handle.thread().unpark();
        r.handle.join().ok()
    }

    fn close(&mut self) {}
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

fn wait_until(timeout: Duration, f: impl Fn() -> bool) -> bool {
    let until = Instant::now() + timeout;
    while Instant::now() < until {
        if f() {
            return true;
        }
        thread::sleep(Duration::from_millis(2));
    }
    f()
}

#[test]
fn render_path_never_allocates() {
    // 44.1 kHz stereo (resampled), then 48 kHz mono (a format change), then
    // 44.1 kHz again: gapless transitions with a converter flush.
    let a = fixture("tone_44k_stereo.flac");
    let b = fixture("tone_48k_mono.flac");
    let queue = [
        EngineTrack::new(1, a.clone()),
        EngineTrack::new(2, b.clone()),
        EngineTrack::new(3, a.clone()),
    ];
    let events = Arc::new(Mutex::new(Vec::<EngineEvent>::new()));
    let ev = Arc::clone(&events);
    let cb = Callbacks::new(
        move |finished| {
            let i = queue.iter().position(|t| t.id == finished)?;
            queue.get(i + 1).cloned()
        },
        move |e| ev.lock().unwrap().push(e),
    );
    let renders = Arc::new(AtomicU64::new(0));
    let out = WatchedOutput {
        renders: Arc::clone(&renders),
        running: None,
    };
    let eng = AudioEngine::new(cb, EngineOptions::device(Box::new(out))).unwrap();
    let started = |id: u64| {
        events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| matches!(e, EngineEvent::TrackStarted { id: i } if *i == id))
            .count()
    };
    eng.play(EngineTrack::new(1, a.clone()), 0.75);
    // Seek, volume ramps, mute, pause / resume, gapless transitions, stop,
    // a new play, and the end of the stream.
    assert!(wait_until(Duration::from_secs(2), || started(1) == 1));
    thread::sleep(Duration::from_millis(60));
    eng.seek(0.8);
    eng.set_volume(0.3);
    thread::sleep(Duration::from_millis(40));
    eng.set_muted(true);
    eng.pause();
    thread::sleep(Duration::from_millis(60));
    eng.set_muted(false);
    eng.resume();
    assert!(wait_until(Duration::from_secs(3), || started(2) == 1));
    eng.seek(0.9);
    assert!(wait_until(Duration::from_secs(3), || started(3) == 1));
    eng.stop();
    thread::sleep(Duration::from_millis(40));
    eng.play(EngineTrack::new(3, a), 0.9);
    assert!(wait_until(Duration::from_secs(3), || eng.state() == PlayState::Stopped));
    drop(eng);
    let n = renders.load(Ordering::SeqCst);
    assert!(n > 50, "only {n} callbacks");
    assert_eq!(RENDER_HEAP_OPS.load(Ordering::SeqCst), 0);
}
