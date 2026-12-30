//! The gapless playback engine.
//!
//! ```text
//!  decode thread ──────► ring buffer (≈0.7 s) ──────► output callback
//!   (decoders,            f32 stereo frames at          (fades, volume
//!    resampling,          the output rate                ramp, mute)
//!    gapless switch,
//!    seek, CUE ranges)
//! ```
//!
//! * **Gapless.** When a track's decoder reaches its end (or the CUE end),
//!   the decode thread asks [`Callbacks::next_track`] and keeps writing the
//!   next track into the same ring with no gap. Track boundaries are
//!   recorded as positions in the output stream, so
//!   [`EngineEvent::TrackStarted`] fires exactly when the new track becomes
//!   audible and [`AudioEngine::position`] is exact.
//! * **Real-time safe.** The output callback ([`Renderer::render`]) never
//!   blocks, locks, allocates, logs or does I/O.
//! * **No clicks.** Short (10 ms) fades on pause, resume, seek and stop;
//!   volume changes are ramped over 20 ms.
//! * **Power.** The output device is stopped while paused or stopped and
//!   started again on resume; an idle decode thread blocks without a timeout.
//! * **Failures are skipped.** A track that cannot be opened or decoded is
//!   reported with [`EngineEvent::TrackFailed`] and the engine asks
//!   `next_track` for the following one. After 25 consecutive failures
//!   playback stops. A stream format no real file has (a sample rate
//!   outside 1 kHz ..= 768 kHz, more than 255 channels: a damaged header)
//!   counts as a failure.
//! * **Bad samples are contained.** Decoded audio is made safe before it is
//!   converted: NaN becomes silence and values beyond ±8 (+18 dBFS) are
//!   clamped, so a damaged float file cannot break the resampler or reach
//!   the system mixer.
//! * **One gain per track.** The app may give every track a gain
//!   ([`Callbacks::with_gain`]; the loudness of the file, `loudness.rs`), see
//!   "Gain" below. Without one the samples stay as they are, bit for bit.
//!
//! # Design
//!
//! ## Threads
//!
//! * **API callers** (the UI thread, possibly others): every call is cheap
//!   and never waits for the decode thread. Requests are recorded under the
//!   command mutex and the decode thread is woken.
//! * **The decode thread** owns the decoders, the sample-rate converter, the
//!   producer side of the ring and the output backend (open / start / stop /
//!   reopen). It emits every [`EngineEvent`], so events arrive in a
//!   consistent order from one thread, and it calls the callbacks.
//! * **The output callback** ([`Renderer::render`], on the backend's audio
//!   thread) is the consumer side of the ring: fades, volume ramp, the
//!   position clock. It only uses atomics, lock-free queues and a
//!   non-blocking wake of the decode thread.
//!
//! The consumer state ([`Renderer`]) has exactly one owner at a time: the
//! output backend while the device runs (between `Output::start` and
//! `Output::stop`), the decode thread otherwise. While it owns it, the
//! decode thread runs the same consumer code itself (activating markers,
//! discarding stale audio), so commands take effect while paused.
//!
//! ## Stream model
//!
//! The ring ([`rtrb`]) holds stereo frames at the output rate. Read and
//! write positions are monotonically increasing 64-bit frame counters
//! ("stream positions"). Everything the consumer must know about the stream
//! travels in a second lock-free queue of segment markers, each tagged with
//! the stream position of its first frame and a flush generation:
//!
//! * `Track` – a new track starts here (`play()` or a gapless transition);
//! * `Seek` – the same track continues from a new offset;
//! * `Eos` – no more audio (`next_track` returned `None`, or 25 failures).
//!
//! A marker is pushed before the ring commit that publishes its first frame,
//! so a consumer that sees a frame always sees its marker. Each marker
//! refers to a slot (track, stream info, offset, stream position) written
//! by the decode thread under the slot mutex; API readers take the same
//! mutex, the callback never touches slots.
//!
//! ## Generations (consumer-side flush)
//!
//! `play()`, `seek()` and `stop()` increment the flush generation. The
//! callback compares it with the generation it is playing; on a mismatch it
//! fades the old audio out (10 ms), then discards ring data and markers of
//! older generations and jumps to the first marker of the new one (or
//! outputs silence until it arrives). A seek never waits for the decode
//! thread to drain anything, and stale audio is never heard.
//!
//! ## Exact timing
//!
//! The callback activates a marker when its read position reaches it: it
//! publishes the audible slot and pushes the activation into a third queue
//! (callback to decode thread), which the decode thread turns into
//! `TrackStarted` (and `PlaybackFinished` for `Eos`). So events fire when
//! the boundary frame is rendered, not when it is decoded. `position()` is
//! the slot's offset plus the frames consumed since the slot's stream
//! position, interpolated between callbacks with a seqlock-published (read
//! position, time) pair.
//!
//! ## Gapless and resampling
//!
//! At EOF / CUE end the decode thread asks `next_track` and continues
//! writing into the same ring. If the next track has the same source format
//! the converter (resampler state included) is kept, so even resampled
//! output is continuous; the boundary is then placed at output frame
//! `round(input frames so far × out rate / in rate)` of the converter, which
//! is exact because the converter removes its own delay. If the format
//! changes, the old converter is flushed into the ring first (the end of the
//! old track is not lost). A `Track` marker is pushed only once the new track
//! has produced audio, so a file that opens but yields nothing is reported
//! as `TrackFailed` and never "starts".
//!
//! ## Gain
//!
//! A track's gain is asked for when it is opened, and the decode thread
//! applies it to the track's own samples, before the converter and the ring.
//! So it changes exactly at a gapless boundary, also where the converter (and
//! what it holds of the track before) is kept, and the callback knows nothing
//! of it. Only where a CUE sheet cuts one recording, whose sound goes on over
//! the boundary, the step is spread over 10 ms: it would click.
//! [`GainSignal::changed`] asks again for the track being decoded: its
//! gain then glides there within a second ([`Gain`]), which is heard once the
//! audio already in the ring has played. A seek or a reopened device starts
//! a new stream with a fade; it starts at the final gain.
//!
//! ## Pause, resume, stop, device changes
//!
//! Pausing makes the callback fade out (10 ms), then output silence and
//! raise `faded`; the decode thread then stops the device and takes the
//! renderer back. Resume starts the device again and the callback fades in
//! from silence. If the device reopens at a different rate (default device
//! changed, or lost and reopened), the ring is rebuilt and the audible track
//! is decoded again from its current position.
//!
//! ## Order of work in the decode thread
//!
//! Each pass of the decode loop:
//!
//! 1. device events: a lost device or a new default device is reopened; a
//!    reopen at another rate restarts the stream in a new flush generation;
//! 2. the commands recorded since the last pass, handled in the current
//!    generation (so a reopen in step 1 never makes them stale);
//! 3. decoding into the ring;
//! 4. `TrackStarted` / `PlaybackFinished` for the markers the consumer
//!    reached;
//! 5. starting or stopping the device to match the state. It is started
//!    only once every command recorded so far has been handled (an API call
//!    bumps the command sequence before it changes the state), so it starts
//!    with the audio of the latest `play()` or `resume()`.
//!
//! ## The bars (spectrum analyser)
//!
//! What a UI needs, cheap enough to call 25 to 30 times a second:
//!
//! | call | what it does |
//! |---|---|
//! | [`AudioEngine::set_visual`] | turns the tap in the callback on / off (off at first) |
//! | [`AudioEngine::update_spectrum`] | feeds a [`Spectrum`] with what is heard now; says whether anything still moves |
//! | [`Spectrum::levels`], [`Spectrum::peaks`] | bars and peak caps, 0..=1 |
//! | [`AudioEngine::visual_samples`], [`AudioEngine::visual_rate`] | the samples themselves (an oscilloscope, another analysis) |
//!
//! With the tap on, the callback copies what it rendered, mixed to mono and
//! before volume and mute, into a lock-free ring (`tap.rs`) together with
//! the time it will be heard, which the backend tells through
//! [`Renderer::set_ahead`]. All analysis runs in the caller's thread. Off,
//! the callback does one relaxed load, and nothing is allocated before the
//! first `set_visual(true)`.
//!
//! ## Efficiency
//!
//! The decode thread blocks with no timeout while the ring is full or
//! nothing is to be done. The callback wakes it at most once per refill
//! cycle (when the fill level drops below half) or when a marker is
//! activated: a few wakeups per second while playing, none while paused or
//! stopped.

use std::fmt;
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{fence, AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle, Thread, ThreadId};
use std::time::{Duration, Instant};

use crate::decoder::{self, Decoder, DecoderInfo};
use crate::output::{lock, OfflineOutput, OfflineSlot, Output, OutputError, StartError};
use crate::resample::{Converter, OUT_CHANNELS};
use crate::spectrum::Spectrum;
use crate::tap::{tap_rate, Tap, TapWriter};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// How long [`AudioEngine::shutdown`] waits for the decode thread, which
/// ends within a fraction of a second unless the output device hangs.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);
/// How long [`AudioEngine::new`] waits for the output device.
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);
const FADE_MS: u32 = 10;
/// How long the gain of a track takes to a new value.
const GAIN_GLIDE_SECS: f64 = 1.0;
/// ...and from one song of a CUE sheet to the next in the same recording.
const GAIN_SEAM_SECS: f64 = 0.01;
/// Gains the app may ask for (-60 ..= +18 dB).
const GAIN_RANGE: std::ops::RangeInclusive<f32> = 0.001..=8.0;
const VOLUME_RAMP_MS: u32 = 20;
const MAX_CONSECUTIVE_FAILURES: u32 = 25;
/// Segment markers in flight (decode thread to callback).
const SEG_QUEUE: usize = 32;
/// Slots: more than the queued markers plus the audible one.
const SLOT_COUNT: usize = SEG_QUEUE + 4;
/// Activations in flight (callback to decode thread).
const ACT_QUEUE: usize = 64;
/// Source frames decoded per read.
const DECODE_CHUNK: usize = 4096;
/// Smallest write into the ring.
const MIN_WRITE: usize = 512;
/// Smallest ring, in frames.
const MIN_RING: usize = 8192;
/// Safety net if the callback stops running during a fade-out.
const FADE_WAIT: Duration = Duration::from_millis(300);
const SHUTDOWN_FADE_WAIT: Duration = Duration::from_millis(60);
/// `render_offline` waits at most this long for the decode thread.
const OFFLINE_IDLE_WAIT: Duration = Duration::from_secs(5);
/// `render_offline` renders in periods of this many frames (about 21 ms at
/// 48 kHz, like a device) and lets the decode thread catch up in between.
const OFFLINE_PERIOD_FRAMES: usize = 1024;
const DEFAULT_RATE: u32 = 48_000;
/// Output rates, and source rates the engine converts from.
const MIN_RATE: u32 = 1_000;
const MAX_RATE: u32 = 768_000;
/// Most source channels accepted (what Ogg and most formats can declare;
/// WAV allows 65 535). Decoders report what the file declares; the decode
/// buffer holds `DECODE_CHUNK` frames of them (4 MB at 255).
pub(crate) const MAX_SOURCE_CHANNELS: u32 = 255;
/// Seconds from the API or a playlist are clamped to this.
const MAX_SECONDS: f64 = 1e7;
const RENDER_GUARD: usize = 256;
const FILL_GUARD: usize = 100_000;
const DEVICE_LOST_MESSAGE: &str = "audio output device lost";

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// Transport state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlayState {
    /// Nothing is playing; the output device is stopped.
    #[default]
    Stopped,
    /// Playing (or about to: the device is starting).
    Playing,
    /// Paused at the current position; the output device is stopped.
    Paused,
}

impl PlayState {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => PlayState::Playing,
            2 => PlayState::Paused,
            _ => PlayState::Stopped,
        }
    }

    fn to_u8(self) -> u8 {
        match self {
            PlayState::Stopped => 0,
            PlayState::Playing => 1,
            PlayState::Paused => 2,
        }
    }
}

/// A track to play: a file, or a CUE range of one.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EngineTrack {
    /// The caller's identifier, echoed in events and by
    /// [`AudioEngine::current_id`]. 0 means "none" in queries, so use
    /// non-zero ids.
    pub id: u64,
    /// UTF-8 file path.
    pub path: String,
    /// CUE start in seconds (0 = start of the file).
    pub start: f64,
    /// CUE end in seconds (0 = end of the file).
    pub end: f64,
}

impl EngineTrack {
    /// A whole file.
    pub fn new(id: u64, path: impl Into<String>) -> Self {
        EngineTrack {
            id,
            path: path.into(),
            start: 0.0,
            end: 0.0,
        }
    }

    /// A CUE range of a file, in seconds (`end` 0 = to the end of the file).
    pub fn range(id: u64, path: impl Into<String>, start: f64, end: f64) -> Self {
        EngineTrack {
            id,
            path: path.into(),
            start,
            end,
        }
    }
}

/// What the audible track's stream is.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct StreamInfo {
    /// Short codec name ("MP3", "FLAC", "WAV", ...).
    pub codec: &'static str,
    /// Source sample rate in Hz.
    pub sample_rate: u32,
    /// Source channels.
    pub channels: u32,
    /// Average bit rate in kbit/s (0 = unknown).
    pub bitrate_kbps: u32,
    /// Duration in seconds (for a CUE range: end - start; 0 = unknown).
    pub duration: f64,
}

/// Something the app should know about. Delivered by [`Callbacks::on_event`]
/// on the decode thread, in the order things happened.
#[derive(Debug, Clone, PartialEq)]
pub enum EngineEvent {
    /// Track `id` is now audible (after `play()` or a gapless transition).
    TrackStarted {
        /// The track's id.
        id: u64,
    },
    /// Track `id` could not be opened or decoded and was skipped.
    TrackFailed {
        /// The track's id.
        id: u64,
        /// Why, for the user.
        message: String,
    },
    /// Ran out of tracks; the state is now [`PlayState::Stopped`].
    PlaybackFinished,
    /// The transport state changed.
    StateChanged {
        /// The new state.
        state: PlayState,
        /// The audible track at the time (0 when stopped or none yet).
        id: u64,
    },
    /// The output device was lost or failed. If it cannot be reopened the
    /// state becomes [`PlayState::Paused`]; `resume()` or `play()` retries.
    DeviceError {
        /// Why, for the user.
        message: String,
        /// There is no output now: nothing can be heard until a later
        /// `resume()` or `play()` opens one. (False: it was lost, and is
        /// about to be opened again.)
        silent: bool,
    },
}

/// The engine's callbacks into the app.
///
/// Both run on the engine's decode thread, never while the engine holds a
/// lock, so they may call any [`AudioEngine`] method (except
/// `render_offline`, which would wait for the decode thread itself).
/// Dropping or shutting down the engine from inside a callback only requests
/// the stop; the thread finishes once the callback returns. A panic in a
/// callback is caught: a panicking `next_track` counts as `None`.
pub struct Callbacks {
    /// The track to continue with after `finished_id` ended (or failed);
    /// `None` ends playback. Called on the decode thread, ahead of time (the
    /// next track is decoded while the current one still plays). It may be
    /// asked again about the same finished track (after a seek, for
    /// example), and must give the same answer until the app sees
    /// `TrackStarted` for the next track.
    pub next_track: Box<dyn FnMut(u64) -> Option<EngineTrack> + Send>,
    /// Receives every event. Must not block for long (typically it posts a
    /// message to the UI thread).
    pub on_event: Box<dyn FnMut(EngineEvent) + Send>,
    /// The gain of a track (a factor, 1 = as it is), see
    /// [`with_gain`](Callbacks::with_gain).
    pub gain: Box<dyn FnMut(&EngineTrack) -> f32 + Send>,
}

impl Callbacks {
    /// Callbacks from two closures.
    pub fn new(
        next_track: impl FnMut(u64) -> Option<EngineTrack> + Send + 'static,
        on_event: impl FnMut(EngineEvent) + Send + 'static,
    ) -> Self {
        Callbacks {
            next_track: Box::new(next_track),
            on_event: Box::new(on_event),
            gain: Box::new(|_| 1.0),
        }
    }

    /// Plays every track with the gain `gain` answers for it (a factor, not
    /// decibels; clamped to -60 ..= +18 dB). Asked whenever a track is
    /// opened, so it has to answer at once, and again after
    /// [`GainSignal::changed`].
    pub fn with_gain(mut self, gain: impl FnMut(&EngineTrack) -> f32 + Send + 'static) -> Self {
        self.gain = Box::new(gain);
        self
    }
}

impl Default for Callbacks {
    /// No next track; events are ignored.
    fn default() -> Self {
        Callbacks::new(|_| None, |_| {})
    }
}

impl fmt::Debug for Callbacks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Callbacks { .. }")
    }
}

/// Where the engine's audio goes.
pub enum EngineOutput {
    /// Real-time playback through a platform backend.
    Device(Box<dyn Output>),
    /// Tests: no device at all. The output callback runs only inside
    /// [`AudioEngine::render_offline`] on the caller's thread, at
    /// `sample_rate` (0 = 48000); the decode thread runs normally.
    Offline {
        /// Output rate in Hz (0 = 48000).
        sample_rate: u32,
    },
}

impl fmt::Debug for EngineOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineOutput::Device(_) => f.write_str("Device(..)"),
            EngineOutput::Offline { sample_rate } => f
                .debug_struct("Offline")
                .field("sample_rate", sample_rate)
                .finish(),
        }
    }
}

/// How to create an [`AudioEngine`].
#[derive(Debug)]
pub struct EngineOptions {
    /// Where the audio goes.
    pub output: EngineOutput,
}

impl EngineOptions {
    /// Real-time playback through `output`.
    pub fn device(output: Box<dyn Output>) -> Self {
        EngineOptions {
            output: EngineOutput::Device(output),
        }
    }

    /// Offline rendering at `sample_rate` (0 = 48000); see
    /// [`EngineOutput::Offline`].
    pub fn offline(sample_rate: u32) -> Self {
        EngineOptions {
            output: EngineOutput::Offline { sample_rate },
        }
    }
}

/// Why an engine could not be created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineError {
    /// The offline sample rate is outside 1 kHz ..= 768 kHz.
    InvalidSampleRate(u32),
    /// The decode thread could not be started.
    Thread(io::ErrorKind),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::InvalidSampleRate(r) => write!(f, "invalid output sample rate: {r} Hz"),
            EngineError::Thread(kind) => write!(f, "cannot start the audio thread: {kind}"),
        }
    }
}

impl std::error::Error for EngineError {}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

/// Seconds from the API or a playlist: NaN, negatives and -inf become 0,
/// +inf and absurd values are clamped.
fn sane_seconds(s: f64) -> f64 {
    if s.is_nan() || s <= 0.0 {
        0.0
    } else {
        s.min(MAX_SECONDS)
    }
}

/// `seconds` (already sane) as a frame count at `rate`.
fn frames_of(seconds: f64, rate: f64) -> u64 {
    (seconds * rate).round() as u64
}

fn slot_index(seq: u64) -> usize {
    (seq % SLOT_COUNT as u64) as usize
}

/// Ring capacity in frames: half a second at `rate`, rounded up to a power
/// of two as in the C++ engine (0.68 s at 48 kHz, 0.74 s at 44.1 kHz). The
/// margin matters at gapless transitions: the next file is opened when the
/// current one has been decoded to its end, with at most this much audio
/// left to play (a slow disk, a network share or a cold Media Foundation
/// start must not cause a gap).
fn ring_capacity(rate: u32) -> usize {
    (rate as usize / 2).max(MIN_RING).next_power_of_two()
}

pub(crate) fn valid_rate(rate: u32) -> bool {
    (MIN_RATE..=MAX_RATE).contains(&rate)
}

// ---------------------------------------------------------------------------
// Wakeup of the decode thread
// ---------------------------------------------------------------------------

/// Auto-reset wakeup for the decode thread. `post` is real-time safe (an
/// atomic swap and, at most once per wait, a non-blocking unpark);
/// redundant posts are coalesced by the `pending` flag.
struct Wakeup {
    pending: AtomicBool,
    thread: OnceLock<Thread>,
}

impl Wakeup {
    fn new() -> Self {
        Wakeup {
            pending: AtomicBool::new(false),
            thread: OnceLock::new(),
        }
    }

    fn post(&self) {
        if !self.pending.swap(true, Ordering::AcqRel) {
            if let Some(t) = self.thread.get() {
                t.unpark();
            }
        }
    }

    fn pending(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }

    /// Clears the pending flag; everything posted before is visible after.
    fn consume(&self) -> bool {
        self.pending.swap(false, Ordering::AcqRel)
    }

    /// Decode thread only: makes its main loop run again without waiting.
    fn rearm(&self) {
        self.pending.store(true, Ordering::Release);
    }

    /// Decode thread only: blocks until posted (or the timeout). A return
    /// from `park` is only a hint: a token left by a `post` the thread did
    /// not sleep through, or a spurious return, parks again rather than run
    /// the main loop for nothing.
    fn wait(&self, timeout: Option<Duration>) {
        let deadline = timeout.map(|d| Instant::now() + d);
        while !self.pending() {
            match deadline {
                None => thread::park(),
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return;
                    }
                    thread::park_timeout(deadline - now);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// State shared by the API, the decode thread and the callback
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SegKind {
    Track,
    Seek,
    Eos,
}

#[derive(Debug, Clone, Copy)]
struct Segment {
    stream_pos: u64,
    gen: u64,
    /// Slot sequence (0 for `Eos`).
    seq: u64,
    kind: SegKind,
}

#[derive(Debug, Clone, Copy)]
struct Activation {
    seq: u64,
    gen: u64,
    kind: SegKind,
}

#[derive(Debug, Clone, Default)]
struct Slot {
    /// 0 = never used.
    seq: u64,
    gen: u64,
    stream_pos: u64,
    /// Which opened decoder produced it.
    instance: u64,
    /// Track-relative seconds of the first frame.
    offset: f64,
    track: EngineTrack,
    info: StreamInfo,
}

#[derive(Debug)]
struct PlayReq {
    track: EngineTrack,
    offset: f64,
}

#[derive(Debug, Clone, Copy)]
struct SeekReq {
    pos: f64,
    /// The audible slot when `seek()` was called.
    audible: u64,
}

#[derive(Debug, Default)]
struct Commands {
    play: Option<PlayReq>,
    seek: Option<SeekReq>,
    stop: bool,
    quit: bool,
}

#[derive(Debug, Default)]
struct IdleState {
    /// The decode thread is about to block (offline mode only).
    idle: bool,
    /// The decode thread has exited.
    exited: bool,
}

pub(crate) struct Shared {
    cmd: Mutex<Commands>,
    cmd_seq: AtomicU64,
    processed_seq: AtomicU64,
    flush_gen: AtomicU64,
    state: AtomicU8,
    quitting: AtomicBool,
    seek_override_gen: AtomicU64,
    seek_override_pos: AtomicU64,

    // Output-path controls.
    run_req: AtomicBool,
    volume: AtomicU32,
    muted: AtomicBool,
    out_rate: AtomicU32,
    /// What the bars look at.
    tap: Tap,
    /// The app has a new gain, perhaps for the track being decoded.
    gain_changed: AtomicBool,

    // Published by the consumer.
    audible_seq: AtomicU64,
    read_pos: AtomicU64,
    faded: AtomicBool,
    refill: AtomicBool,
    underruns: AtomicU64,
    clk_seq: AtomicU32,
    clk_pos: AtomicU64,
    clk_frames: AtomicU64,
    clk_time: AtomicU64,
    dev_running: AtomicBool,

    // Device notifications.
    /// Which `Output::open` is current (from 1; bumped by every open).
    dev_epoch: AtomicU64,
    /// The epoch whose device was reported lost (0 = none).
    dev_lost: AtomicU64,
    /// The epoch during which the default device changed (0 = none).
    dev_changed: AtomicU64,
    /// The reason given with `dev_lost`, and its epoch.
    dev_reason: Mutex<Option<(u64, String)>>,

    slots: Mutex<[Slot; SLOT_COUNT]>,
    wake: Wakeup,
    epoch: Instant,
    offline: bool,
    idle: Mutex<IdleState>,
    idle_cv: Condvar,
    decode_thread: OnceLock<ThreadId>,
    /// Decode-loop iterations (diagnostics: proves an idle engine sleeps).
    loops: AtomicU64,
}

impl Shared {
    fn new(rate: u32, offline: bool) -> Self {
        Shared {
            cmd: Mutex::new(Commands::default()),
            cmd_seq: AtomicU64::new(0),
            processed_seq: AtomicU64::new(0),
            flush_gen: AtomicU64::new(0),
            state: AtomicU8::new(PlayState::Stopped.to_u8()),
            quitting: AtomicBool::new(false),
            seek_override_gen: AtomicU64::new(0),
            seek_override_pos: AtomicU64::new(0f64.to_bits()),
            run_req: AtomicBool::new(false),
            volume: AtomicU32::new(1f32.to_bits()),
            muted: AtomicBool::new(false),
            out_rate: AtomicU32::new(rate),
            tap: Tap::new(),
            gain_changed: AtomicBool::new(false),
            audible_seq: AtomicU64::new(0),
            read_pos: AtomicU64::new(0),
            faded: AtomicBool::new(true),
            refill: AtomicBool::new(false),
            underruns: AtomicU64::new(0),
            clk_seq: AtomicU32::new(0),
            clk_pos: AtomicU64::new(0),
            clk_frames: AtomicU64::new(0),
            clk_time: AtomicU64::new(0),
            dev_running: AtomicBool::new(false),
            dev_epoch: AtomicU64::new(0),
            dev_lost: AtomicU64::new(0),
            dev_changed: AtomicU64::new(0),
            dev_reason: Mutex::new(None),
            slots: Mutex::new(std::array::from_fn(|_| Slot::default())),
            wake: Wakeup::new(),
            epoch: Instant::now(),
            offline,
            idle: Mutex::new(IdleState::default()),
            idle_cv: Condvar::new(),
            decode_thread: OnceLock::new(),
            loops: AtomicU64::new(0),
        }
    }

    fn state(&self) -> PlayState {
        PlayState::from_u8(self.state.load(Ordering::SeqCst))
    }

    fn set_state(&self, s: PlayState) {
        self.state.store(s.to_u8(), Ordering::SeqCst);
    }

    fn now_ns(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    /// Calls `f` with the audible slot, if any.
    fn with_audible_slot<R>(&self, f: impl FnOnce(&Slot) -> R) -> Option<R> {
        let seq = self.audible_seq.load(Ordering::Acquire);
        if seq == 0 {
            return None;
        }
        let slots = lock(&self.slots);
        let s = &slots[slot_index(seq)];
        (s.seq == seq).then(|| f(s))
    }

    fn current_id(&self) -> u64 {
        self.with_audible_slot(|s| s.track.id).unwrap_or(0)
    }

    /// Seconds into the audible track.
    fn current_position(&self) -> Option<f64> {
        let (stream_pos, gen, offset, duration) =
            self.with_audible_slot(|s| (s.stream_pos, s.gen, s.offset, s.info.duration))?;
        if self.seek_override_gen.load(Ordering::SeqCst) > gen {
            return Some(f64::from_bits(
                self.seek_override_pos.load(Ordering::SeqCst),
            ));
        }
        let rate = f64::from(self.out_rate.load(Ordering::SeqCst));
        let frames = if self.offline || !self.dev_running.load(Ordering::SeqCst) {
            self.read_pos.load(Ordering::Acquire)
        } else {
            self.clock_frames(rate)
        };
        let sec = if frames > stream_pos {
            (frames - stream_pos) as f64 / rate
        } else {
            0.0
        };
        let pos = offset + sec;
        Some(if duration > 0.0 && pos > duration {
            duration
        } else {
            pos
        })
    }

    /// The stream position playing now: the last callback's read position,
    /// interpolated within the chunk it rendered.
    fn clock_frames(&self, rate: f64) -> u64 {
        for attempt in 0..1000 {
            let s1 = self.clk_seq.load(Ordering::Acquire);
            if s1 & 1 == 1 {
                if attempt > 16 {
                    thread::yield_now();
                } else {
                    std::hint::spin_loop();
                }
                continue;
            }
            let p = self.clk_pos.load(Ordering::Relaxed);
            let n = self.clk_frames.load(Ordering::Relaxed);
            let t = self.clk_time.load(Ordering::Relaxed);
            fence(Ordering::Acquire);
            if self.clk_seq.load(Ordering::Relaxed) != s1 {
                continue;
            }
            let adv = if t > 0 && n > 0 {
                let elapsed = self.now_ns().saturating_sub(t) as f64 * 1e-9;
                (elapsed * rate).clamp(0.0, n as f64) as u64
            } else {
                0
            };
            return p.saturating_sub(n) + adv;
        }
        self.read_pos.load(Ordering::Acquire)
    }

    /// A device notification for the current device waits to be handled.
    fn device_event_pending(&self) -> bool {
        let epoch = self.dev_epoch.load(Ordering::SeqCst);
        epoch != 0
            && (self.dev_lost.load(Ordering::SeqCst) == epoch
                || self.dev_changed.load(Ordering::SeqCst) == epoch)
    }

    fn set_idle(&self, idle: bool) {
        let mut g = lock(&self.idle);
        g.idle = idle;
        if idle {
            self.idle_cv.notify_all();
        }
    }
}

// ---------------------------------------------------------------------------
// Gain
// ---------------------------------------------------------------------------

/// Tells the engine that the answers of [`Callbacks::with_gain`] changed.
/// Usable from any thread, also after the engine is gone.
#[derive(Clone)]
pub struct GainSignal {
    shared: Arc<Shared>,
}

impl GainSignal {
    /// The gain of the track being decoded is asked for again, and glides to
    /// the answer. Cheap; never blocks.
    pub fn changed(&self) {
        self.shared.gain_changed.store(true, Ordering::Release);
        self.shared.wake.post();
    }
}

impl fmt::Debug for GainSignal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GainSignal")
    }
}

/// The gain of the open source. A glide is even in decibels and moves with
/// every frame, so it cannot be heard as steps.
#[derive(Debug, Clone, Copy)]
struct Gain {
    now: f64,
    target: f64,
    /// Factor per frame while `left` frames of a glide remain.
    step: f64,
    left: u32,
}

impl Gain {
    fn at(gain: f32) -> Gain {
        let g = f64::from(gain);
        Gain {
            now: g,
            target: g,
            step: 1.0,
            left: 0,
        }
    }

    /// Goes to `gain` from here on, within `secs` at `rate` frames per second.
    fn glide(&mut self, gain: f32, secs: f64, rate: u32) {
        let to = f64::from(gain);
        if to == self.target {
            return;
        }
        let frames = (secs * f64::from(rate)).max(1.0);
        self.target = to;
        self.step = (to / self.now).powf(1.0 / frames);
        self.left = frames as u32;
    }

    fn finish(&mut self) {
        self.now = self.target;
        self.left = 0;
    }

    /// Applies it to whole frames of `ch` channels. At a gain of 1 no sample
    /// is touched.
    fn apply(&mut self, samples: &mut [f32], ch: usize) {
        let gliding = samples.len().min(self.left as usize * ch);
        let (glide, rest) = samples.split_at_mut(gliding);
        if !glide.is_empty() {
            for frame in glide.chunks_exact_mut(ch) {
                self.now *= self.step;
                for v in frame {
                    *v *= self.now as f32;
                }
            }
            self.left -= (gliding / ch) as u32;
            if self.left == 0 {
                self.finish();
            }
        }
        if self.now != 1.0 {
            let g = self.now as f32;
            for v in rest {
                *v *= g;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Device notifications
// ---------------------------------------------------------------------------

/// The handle an [`Output`] backend uses to tell the engine about its
/// device. `Clone + Send + Sync`; usable from any thread, but never from
/// inside [`Renderer::render`]. Notifications from a device that has since
/// been reopened are ignored.
#[derive(Clone)]
pub struct DeviceEvents {
    shared: Arc<Shared>,
    epoch: u64,
}

impl DeviceEvents {
    /// The system default output device changed: the engine reopens the
    /// output on the new default device and carries on. Lock-free and
    /// non-blocking.
    pub fn default_device_changed(&self) {
        if self.is_current() {
            // Tagged with the epoch: should the device be reopened right
            // now, the flag is stale and ignored. `fetch_max`, not a store:
            // a late call from the previous device (it passed the check
            // above just before the reopen) must not overwrite the new
            // device's notification.
            self.shared
                .dev_changed
                .fetch_max(self.epoch, Ordering::SeqCst);
            self.shared.wake.post();
        }
    }

    /// The stream failed (device unplugged or invalidated, driver error).
    /// The backend has stopped calling `render` and keeps the renderer for
    /// [`Output::stop`]. The engine reports [`EngineEvent::DeviceError`]
    /// with `reason` (or a generic message if it is empty) and reopens the
    /// default device. May allocate and lock briefly.
    pub fn device_lost(&self, reason: &str) {
        if self.is_current() {
            if !reason.is_empty() {
                let mut r = lock(&self.shared.dev_reason);
                if r.as_ref().is_none_or(|(e, _)| *e <= self.epoch) {
                    *r = Some((self.epoch, reason.to_owned()));
                }
            }
            self.shared.dev_lost.fetch_max(self.epoch, Ordering::SeqCst);
            self.shared.wake.post();
        }
    }

    fn is_current(&self) -> bool {
        self.shared.dev_epoch.load(Ordering::SeqCst) == self.epoch
    }
}

impl fmt::Debug for DeviceEvents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceEvents")
            .field("epoch", &self.epoch)
            .finish()
    }
}

// ---------------------------------------------------------------------------
// The consumer side: the output callback
// ---------------------------------------------------------------------------

/// The engine's output callback: the consumer side of the ring. An
/// [`Output`] backend receives it in [`Output::start`], calls
/// [`render`](Renderer::render) from its audio thread, and hands it back in
/// [`Output::stop`]. A small handle (one pointer), cheap to move between
/// threads.
pub struct Renderer {
    st: Box<RenderState>,
}

impl fmt::Debug for Renderer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Renderer")
            .field("rate", &self.st.rate)
            .field("read_pos", &self.st.rp)
            .finish_non_exhaustive()
    }
}

impl Renderer {
    /// Fills `out` with interleaved stereo frames (`out.len() / 2` of them;
    /// a trailing odd sample is zeroed). Real-time safe: never blocks,
    /// locks, allocates, logs or does I/O; besides reading the monotonic
    /// clock, its only system call is a non-blocking wake of the decode
    /// thread. Any length, including 0.
    pub fn render(&mut self, out: &mut [f32]) {
        self.st.render(out);
    }

    /// Whether [`set_ahead`](Renderer::set_ahead) is of use now (the bars
    /// are on). One relaxed atomic load; ask before measuring.
    pub fn wants_ahead(&self) -> bool {
        self.st.shared.tap.on()
    }

    /// Before [`render`](Renderer::render): how long from now until the
    /// first frame it writes is heard, that is the audio queued before it
    /// plus the delay of the device. It lets the bars move with the sound,
    /// not with the callback. A backend that cannot tell does not call it
    /// (50 ms are assumed then). Real-time safe.
    pub fn set_ahead(&mut self, ahead: Duration) {
        self.st.tap.set_ahead(self.st.shared.now_ns(), ahead);
    }
}

/// The consumer state behind a [`Renderer`].
struct RenderState {
    shared: Arc<Shared>,
    ring: rtrb::Consumer<[f32; OUT_CHANNELS]>,
    segs: rtrb::Consumer<Segment>,
    acts: rtrb::Producer<Activation>,
    cap: usize,
    /// Stream position of the next frame in the ring.
    rp: u64,
    rate: u32,
    fade_step: f32,
    ramp_frames: u32,
    /// Publish the wall-clock time of each callback (real-time outputs).
    clock: bool,
    c_gen: u64,
    c_eos: bool,
    c_fade: f32,
    // Volume ramp.
    gain: f32,
    gain_step: f32,
    gain_target: f32,
    ramp_left: u32,
    last_vol: f32,
    last_muted: bool,
    tap: TapWriter,
}

impl RenderState {
    fn set_rate(&mut self, rate: u32) {
        self.rate = rate;
        self.fade_step = 1.0 / (rate * FADE_MS / 1000).max(1) as f32;
        self.ramp_frames = (rate * VOLUME_RAMP_MS / 1000).max(1);
    }

    fn render(&mut self, out: &mut [f32]) {
        let frames = out.len() / OUT_CHANNELS;
        let (out, extra) = out.split_at_mut(frames * OUT_CHANNELS);
        extra.fill(0.0);
        if frames == 0 {
            return;
        }
        let run = self.shared.run_req.load(Ordering::Acquire);
        let fg = self.shared.flush_gen.load(Ordering::Acquire);
        let mut rp = self.rp;
        let mut done = 0usize;
        let mut content = 0u64;

        for _ in 0..RENDER_GUARD {
            if done >= frames {
                break;
            }
            // Frames first, then markers: the marker of any frame seen here
            // was pushed before that frame was committed.
            let wpos = rp + self.ring.slots() as u64;
            if self.c_gen != fg && self.c_fade <= 0.0 {
                self.flush(fg, wpos, &mut rp);
                if self.c_gen != fg {
                    break; // the new audio is not there yet
                }
                continue;
            }
            let mut limit = wpos;
            while let Ok(&e) = self.segs.peek() {
                if self.c_gen == fg {
                    if e.gen < self.c_gen {
                        let _ = self.segs.pop();
                        continue;
                    }
                    if e.gen == self.c_gen && e.stream_pos <= rp {
                        let _ = self.segs.pop();
                        self.activate(e);
                        continue;
                    }
                } else if e.gen < fg && e.stream_pos <= rp {
                    let _ = self.segs.pop(); // stale boundary passed while fading out
                    continue;
                }
                limit = limit.min(e.stream_pos);
                break;
            }
            let live = self.c_gen == fg && !self.c_eos;
            let target = if run && live { 1.0 } else { 0.0 };
            let avail = if limit > rp && (live || self.c_gen != fg) {
                (limit - rp) as usize
            } else {
                0
            };
            if avail == 0 {
                if self.c_gen != fg {
                    self.c_fade = 0.0; // old audio exhausted: flush right away
                    continue;
                }
                if live && run {
                    self.shared.underruns.fetch_add(1, Ordering::Relaxed);
                }
                break;
            }
            if self.c_fade <= 0.0 && target <= 0.0 {
                break; // faded out: silence, keep the data
            }
            let mut n = (frames - done).min(avail);
            if self.c_fade != target {
                let steps = ((target - self.c_fade).abs() / self.fade_step).ceil() as usize;
                n = n.min(steps.max(1));
            }
            let Ok(chunk) = self.ring.read_chunk(n) else {
                break;
            };
            let o = &mut out[done * OUT_CHANNELS..(done + n) * OUT_CHANNELS];
            let (a, b) = chunk.as_slices();
            let (a, b) = (a.as_flattened(), b.as_flattened());
            o[..a.len()].copy_from_slice(a);
            o[a.len()..].copy_from_slice(b);
            chunk.commit_all();
            if self.c_fade != target {
                // Fade-in: step, then apply (the first frame is above 0);
                // fade-out: apply, then step (the last frame is above 0).
                // No frame is consumed at gain 0.
                let step = self.fade_step;
                let mut g = self.c_fade;
                if target > g {
                    for f in o.chunks_exact_mut(OUT_CHANNELS) {
                        g = (g + step).min(target);
                        f[0] *= g;
                        f[1] *= g;
                    }
                } else {
                    for f in o.chunks_exact_mut(OUT_CHANNELS) {
                        f[0] *= g;
                        f[1] *= g;
                        g = (g - step).max(target);
                    }
                }
                self.c_fade = g;
            }
            rp += n as u64;
            done += n;
            content += n as u64;
        }
        if done < frames {
            out[done * OUT_CHANNELS..].fill(0.0);
            if self.c_gen == fg {
                self.c_fade = 0.0; // silence: the next audio fades in
            }
        }
        self.rp = rp;
        self.shared.read_pos.store(rp, Ordering::Release);

        // Refill request: once per drop below half.
        if self.ring.slots() < self.cap / 2 && !self.shared.refill.swap(true, Ordering::AcqRel) {
            self.shared.wake.post();
        }

        // Pause / stop completion, or silent at the end of the stream.
        if self.c_fade <= 0.0 && (!run || (self.c_eos && self.c_gen == fg)) {
            if !self.shared.faded.load(Ordering::Relaxed) {
                self.shared.faded.store(true, Ordering::Release);
                self.shared.wake.post();
            }
        } else if self.shared.faded.load(Ordering::Relaxed) {
            self.shared.faded.store(false, Ordering::Release);
        }

        let now = if self.clock { self.shared.now_ns() } else { 0 };
        // Before volume and mute: the bars move at any volume.
        if self.shared.tap.on() {
            let clock = self.clock.then_some(now);
            self.tap.write(&self.shared.tap, out, self.rate, clock);
        } else {
            self.tap.interrupt();
        }

        self.apply_gain(out);
        self.publish_clock(rp, content, now);
    }

    fn apply_gain(&mut self, out: &mut [f32]) {
        let v = f32::from_bits(self.shared.volume.load(Ordering::Relaxed));
        let m = self.shared.muted.load(Ordering::Relaxed);
        if v != self.last_vol || m != self.last_muted {
            let first = self.last_vol < 0.0;
            self.last_vol = v;
            self.last_muted = m;
            self.gain_target = if m { 0.0 } else { v * v * v };
            if first {
                self.gain = self.gain_target;
                self.ramp_left = 0;
            } else {
                self.ramp_left = self.ramp_frames;
                self.gain_step = (self.gain_target - self.gain) / self.ramp_left as f32;
            }
        }
        let mut frames = out.chunks_exact_mut(OUT_CHANNELS);
        while self.ramp_left > 0 {
            let Some(f) = frames.next() else {
                return;
            };
            self.gain += self.gain_step;
            self.ramp_left -= 1;
            if self.ramp_left == 0 {
                self.gain = self.gain_target;
            }
            f[0] *= self.gain;
            f[1] *= self.gain;
        }
        if self.gain == 1.0 {
            return;
        }
        let g = self.gain;
        for f in frames {
            f[0] *= g;
            f[1] *= g;
        }
    }

    /// Seqlock write of the position clock (single writer: the owner).
    fn publish_clock(&self, rp: u64, frames: u64, now_ns: u64) {
        let sh = &*self.shared;
        let s = sh.clk_seq.load(Ordering::Relaxed);
        sh.clk_seq.store(s.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        sh.clk_pos.store(rp, Ordering::Relaxed);
        sh.clk_frames.store(frames, Ordering::Relaxed);
        sh.clk_time.store(now_ns, Ordering::Relaxed);
        sh.clk_seq.store(s.wrapping_add(2), Ordering::Release);
    }

    fn activate(&mut self, e: Segment) {
        if e.kind == SegKind::Eos {
            self.c_eos = true;
        } else {
            self.c_eos = false;
            self.shared.audible_seq.store(e.seq, Ordering::Release);
        }
        // Full: only an event is lost.
        let _ = self.acts.push(Activation {
            seq: e.seq,
            gen: e.gen,
            kind: e.kind,
        });
        self.shared.wake.post();
    }

    /// Discards ring frames up to stream position `to` (never past what is
    /// committed).
    fn skip_to(&mut self, to: u64, rp: &mut u64) {
        if to <= *rp {
            return;
        }
        let n = ((to - *rp) as usize).min(self.ring.slots());
        if n > 0 {
            if let Ok(chunk) = self.ring.read_chunk(n) {
                chunk.commit_all();
                *rp += n as u64;
            }
        }
    }

    /// Drops data and markers older than generation `fg` and jumps to the
    /// first marker of `fg`. `wpos` is the write position seen before the
    /// markers were looked at.
    fn flush(&mut self, fg: u64, wpos: u64, rp: &mut u64) {
        while let Ok(&e) = self.segs.peek() {
            if e.gen == fg {
                let _ = self.segs.pop();
                self.skip_to(e.stream_pos, rp);
                self.c_gen = fg;
                self.c_fade = 0.0;
                self.activate(e);
                return;
            }
            if e.gen > fg {
                // A newer command already: drop up to it, wait for it.
                self.skip_to(e.stream_pos.min(wpos), rp);
                return;
            }
            let _ = self.segs.pop();
        }
        self.skip_to(wpos, rp);
    }

    /// Decode thread, device stopped: the consumer work that does not
    /// produce audio (flush to the current generation, activate markers
    /// that were reached).
    fn sync(&mut self) {
        let fg = self.shared.flush_gen.load(Ordering::Acquire);
        let mut rp = self.rp;
        let wpos = rp + self.ring.slots() as u64;
        if self.c_gen != fg {
            self.flush(fg, wpos, &mut rp);
        }
        if self.c_gen == fg {
            while let Ok(&e) = self.segs.peek() {
                if e.gen < self.c_gen {
                    let _ = self.segs.pop();
                    continue;
                }
                if e.gen == self.c_gen && e.stream_pos <= rp {
                    let _ = self.segs.pop();
                    self.activate(e);
                    continue;
                }
                break;
            }
        }
        self.rp = rp;
        self.shared.read_pos.store(rp, Ordering::Release);
        self.publish_clock(rp, 0, 0);
    }
}

/// The decode thread's side of the ring and queues.
struct ProducerSide {
    ring: rtrb::Producer<[f32; OUT_CHANNELS]>,
    segs: rtrb::Producer<Segment>,
    acts: rtrb::Consumer<Activation>,
    cap: usize,
}

/// Creates a ring and queues for `rate`, starting at stream position `pos`.
fn new_pipeline(
    shared: &Arc<Shared>,
    rate: u32,
    pos: u64,
    clock: bool,
) -> (ProducerSide, Renderer) {
    let cap = ring_capacity(rate);
    let (ring_p, ring_c) = rtrb::RingBuffer::new(cap);
    let (seg_p, seg_c) = rtrb::RingBuffer::new(SEG_QUEUE);
    let (act_p, act_c) = rtrb::RingBuffer::new(ACT_QUEUE);
    let mut r = RenderState {
        shared: Arc::clone(shared),
        ring: ring_c,
        segs: seg_c,
        acts: act_p,
        cap,
        rp: pos,
        rate,
        fade_step: 0.0,
        ramp_frames: 1,
        clock,
        c_gen: shared.flush_gen.load(Ordering::SeqCst),
        c_eos: false,
        c_fade: 0.0,
        gain: 1.0,
        gain_step: 0.0,
        gain_target: 1.0,
        ramp_left: 0,
        last_vol: -1.0,
        last_muted: false,
        tap: TapWriter::default(),
    };
    r.set_rate(rate);
    (
        ProducerSide {
            ring: ring_p,
            segs: seg_p,
            acts: act_c,
            cap,
        },
        Renderer { st: Box::new(r) },
    )
}

// ---------------------------------------------------------------------------
// The decode thread
// ---------------------------------------------------------------------------

/// The open source (decode thread only).
struct Source {
    dec: Box<dyn Decoder>,
    track: EngineTrack,
    info: DecoderInfo,
    instance: u64,
    start_frame: u64,
    /// 0 = until EOF.
    end_frame: u64,
    /// Absolute source frame of the next read.
    pos: u64,
    /// Marker not pushed yet.
    pending: bool,
    pending_kind: SegKind,
    pending_offset: f64,
    /// A seek / offset at the very end is not a failure.
    allow_empty: bool,
    gain: Gain,
}

fn effective_end(s: &Source) -> u64 {
    let len = s.info.length_frames;
    if s.end_frame > 0 {
        if len > 0 {
            s.end_frame.min(len)
        } else {
            s.end_frame
        }
    } else {
        len
    }
}

/// Largest sample magnitude passed on (+18 dBFS: real masters with
/// inter-sample overs stay untouched).
const MAX_SAMPLE: f32 = 8.0;

/// Makes decoded samples safe for the converter and the device: NaN
/// becomes silence, infinities and absurd values are clamped. Float PCM
/// files carry raw IEEE values, so a damaged one can hold anything; NaN
/// would make the FFT resampler fail (and the stream end), and in a float
/// output stream it can break the system mixer's filters. One compare per
/// sample on the decode thread (vectorised).
pub(crate) fn sanitize(samples: &mut [f32]) {
    for v in samples {
        *v = if v.is_nan() {
            0.0
        } else {
            v.clamp(-MAX_SAMPLE, MAX_SAMPLE)
        };
    }
}

fn ensure_len(buf: &mut Vec<f32>, len: usize) {
    if buf.len() < len {
        buf.resize(len, 0.0);
    }
}

/// Positions `src` at absolute frame `frame`. When the decoder cannot seek
/// there, reopens the file and reads forward; that stops (false) as soon as
/// generation `gen` is superseded by a newer command or the engine shuts
/// down.
fn seek_source(
    src: &mut Source,
    frame: u64,
    scratch: &mut Vec<f32>,
    shared: &Shared,
    gen: u64,
) -> bool {
    if src.dec.seek(frame) {
        src.pos = frame;
        return true;
    }
    // The decoder's position is now unspecified: start over.
    let Ok(mut dec) = decoder::open(Path::new(&src.track.path)) else {
        return false;
    };
    if dec.info().sample_rate != src.info.sample_rate || dec.info().channels != src.info.channels {
        return false;
    }
    let ch = src.info.channels as usize;
    ensure_len(scratch, DECODE_CHUNK * ch);
    let mut pos = 0u64;
    while pos < frame {
        if shared.quitting.load(Ordering::Relaxed)
            || shared.flush_gen.load(Ordering::Relaxed) != gen
        {
            return false;
        }
        let want = (frame - pos).min(DECODE_CHUNK as u64) as usize;
        let n = dec.read(&mut scratch[..want * ch]);
        if n == 0 {
            return false;
        }
        pos += n as u64;
    }
    src.dec = dec;
    src.pos = frame;
    true
}

/// Writes the slot for `src` and pushes its marker at stream position `pos`.
fn push_marker(
    segs: &mut rtrb::Producer<Segment>,
    shared: &Shared,
    next_seq: &mut u64,
    src: &Source,
    gen: u64,
    pos: u64,
) -> bool {
    if segs.is_full() {
        return false;
    }
    let seq = *next_seq;
    *next_seq += 1;
    {
        let mut slots = lock(&shared.slots);
        let sl = &mut slots[slot_index(seq)];
        sl.seq = seq;
        sl.gen = gen;
        sl.stream_pos = pos;
        sl.instance = src.instance;
        sl.offset = src.pending_offset;
        sl.track.id = src.track.id;
        sl.track.path.clone_from(&src.track.path);
        sl.track.start = src.track.start;
        sl.track.end = src.track.end;
        let end = effective_end(src);
        sl.info = StreamInfo {
            codec: src.info.codec,
            sample_rate: src.info.sample_rate,
            channels: src.info.channels,
            bitrate_kbps: src.info.bitrate_kbps,
            duration: if end > src.start_frame {
                (end - src.start_frame) as f64 / f64::from(src.info.sample_rate)
            } else {
                0.0
            },
        };
    }
    segs.push(Segment {
        stream_pos: pos,
        gen,
        seq,
        kind: src.pending_kind,
    })
    .is_ok()
}

enum OpenResult {
    Ok,
    Failed(String),
    AtEnd,
}

/// The `play()` most recently handled: a `seek()` issued before it became
/// audible refers to it.
struct LastPlay {
    /// The track it starts: the requested one, or the successor
    /// `next_track` gave when that failed.
    track: EngineTrack,
    /// Offset in seconds into `track`.
    offset: f64,
    gen: u64,
    /// The decoder playing `track`; 0 = none open yet (a newer command
    /// interrupted the open: a seek reopens `track`).
    instance: u64,
    /// The track and every successor failed: nothing to seek in.
    ended: bool,
}

/// What `restart_stream` continues with on the new pipeline.
enum Restart {
    /// Seek to this many seconds into the track of this audible slot (0 =
    /// the pending `play()`'s track).
    At(f64, u64),
    /// Nothing to continue: end the stream (PlaybackFinished).
    Finish,
    /// Stopped, or a pending command decides.
    Nothing,
}

struct Worker {
    shared: Arc<Shared>,
    cb: Callbacks,
    output: Box<dyn Output>,
    offline: bool,

    // Device.
    device_open: bool,
    device_running: bool,
    /// The consumer side while the device is not running.
    renderer: Option<Renderer>,
    fade_deadline: Option<Instant>,
    ring_rate: u32,

    // Producer side of the pipeline.
    ring: rtrb::Producer<[f32; OUT_CHANNELS]>,
    segs: rtrb::Producer<Segment>,
    acts: rtrb::Consumer<Activation>,
    ring_cap: usize,
    /// Stream position at which the current ring started.
    ring_base: u64,
    /// Stream position of the next frame to commit.
    wp: u64,

    // Source and conversion.
    cur: Option<Source>,
    conv: Option<Converter>,
    /// Input frames fed to `conv` since its last reset.
    conv_in: u64,
    /// Stream position of `conv`'s first output frame since its last reset.
    conv_epoch: u64,
    /// The previous track's converter, still to be flushed into the ring.
    tail: Option<Converter>,
    srcbuf: Vec<f32>,
    src_off: usize,
    src_len: usize,

    prod_gen: u64,
    instance_counter: u64,
    fail_count: u32,
    eos_pending: bool,
    finish_gen: Option<u64>,
    last_state: PlayState,
    snapshot_seq: u64,
    next_seq: u64,
    last_play: Option<LastPlay>,
    /// The track of the latest `TrackStarted` (0 = none yet).
    announced: u64,
}

impl Worker {
    // ------------------------------------------------------------------
    // Callbacks
    // ------------------------------------------------------------------

    fn emit(&mut self, e: EngineEvent) {
        let f = &mut self.cb.on_event;
        let _ = catch_unwind(AssertUnwindSafe(|| f(e)));
    }

    fn ask_next(&mut self, finished: u64) -> Option<EngineTrack> {
        let f = &mut self.cb.next_track;
        catch_unwind(AssertUnwindSafe(|| f(finished))).unwrap_or(None)
    }

    fn ask_gain(&mut self, t: &EngineTrack) -> f32 {
        let f = &mut self.cb.gain;
        let g = catch_unwind(AssertUnwindSafe(|| f(t))).unwrap_or(1.0);
        if g.is_nan() {
            1.0
        } else {
            g.clamp(*GAIN_RANGE.start(), *GAIN_RANGE.end())
        }
    }

    /// The app said that gains changed.
    fn update_gain(&mut self) {
        if !self.shared.gain_changed.load(Ordering::Relaxed)
            || !self.shared.gain_changed.swap(false, Ordering::AcqRel)
        {
            return;
        }
        // (Out of `self` for the call.)
        let Some(mut src) = self.cur.take() else {
            return; // asked for when the next one is opened
        };
        let gain = self.ask_gain(&src.track);
        if src.pending {
            src.gain = Gain::at(gain); // nothing of it was played yet
        } else {
            src.gain.glide(gain, GAIN_GLIDE_SECS, src.info.sample_rate);
        }
        self.cur = Some(src);
    }

    fn superseded(&self, gen: u64) -> bool {
        self.shared.flush_gen.load(Ordering::SeqCst) != gen
            || self.shared.quitting.load(Ordering::SeqCst)
    }

    fn commands_pending(&self) -> bool {
        let sh = &*self.shared;
        sh.cmd_seq.load(Ordering::Relaxed) != self.snapshot_seq
            || sh.device_event_pending()
            || sh.quitting.load(Ordering::Relaxed)
    }

    // ------------------------------------------------------------------
    // Pipeline and device
    // ------------------------------------------------------------------

    /// Replaces the ring and queues (the device is stopped). The new ring
    /// starts at the current write position; nothing old survives.
    fn rebuild_pipeline(&mut self, rate: u32) {
        let (p, mut r) = new_pipeline(&self.shared, rate, self.wp, !self.offline);
        if let Some(old) = self.renderer.take() {
            let (new, old) = (&mut r.st, &old.st);
            new.c_gen = old.c_gen;
            // A volume ramp in progress ends at its target: the new stream
            // fades in from silence, so the jump is inaudible.
            new.gain = old.gain_target;
            new.gain_target = old.gain_target;
            new.last_vol = old.last_vol;
            new.last_muted = old.last_muted;
        }
        self.ring = p.ring;
        self.segs = p.segs;
        self.acts = p.acts;
        self.ring_cap = p.cap;
        self.ring_base = self.wp;
        self.renderer = Some(r);
        self.shared.read_pos.store(self.wp, Ordering::Release);
    }

    fn open_output(&mut self) -> Result<(), OutputError> {
        let sh = &self.shared;
        // Notifications about the device being replaced are moot now.
        sh.dev_lost.store(0, Ordering::SeqCst);
        sh.dev_changed.store(0, Ordering::SeqCst);
        let epoch = sh.dev_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let events = DeviceEvents {
            shared: Arc::clone(sh),
            epoch,
        };
        let output = &mut self.output;
        let rate = match catch_unwind(AssertUnwindSafe(|| output.open(events))) {
            Ok(Ok(rate)) => rate,
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(OutputError::new("audio output crashed while opening")),
        };
        if !valid_rate(rate) {
            let output = &mut self.output;
            let _ = catch_unwind(AssertUnwindSafe(|| output.close()));
            return Err(OutputError::new(format!(
                "unsupported output sample rate: {rate} Hz"
            )));
        }
        self.device_open = true;
        self.on_rate_maybe_changed(rate);
        Ok(())
    }

    fn close_output(&mut self) {
        if self.device_open {
            let output = &mut self.output;
            let _ = catch_unwind(AssertUnwindSafe(|| output.close()));
            self.device_open = false;
        }
    }

    fn start_device(&mut self) -> bool {
        if self.device_running {
            return true;
        }
        if !self.device_open {
            if let Err(e) = self.open_output() {
                self.device_failed(e.message());
                return false;
            }
        }
        if self.renderer.is_none() {
            let rate = self.ring_rate;
            self.restart_stream(rate);
        }
        let Some(renderer) = self.renderer.take() else {
            return false;
        };
        self.shared.faded.store(false, Ordering::SeqCst);
        self.shared.run_req.store(true, Ordering::SeqCst);
        let output = &mut self.output;
        match catch_unwind(AssertUnwindSafe(|| output.start(renderer))) {
            Ok(Ok(())) => {
                self.device_running = true;
                self.shared.dev_running.store(true, Ordering::SeqCst);
                true
            }
            Ok(Err(StartError { error, renderer })) => {
                self.renderer = Some(renderer);
                self.close_output();
                self.device_failed(&format!("cannot start output device: {error}"));
                false
            }
            Err(_) => {
                // The renderer went down with the backend's panic.
                self.close_output();
                let rate = self.ring_rate;
                self.restart_stream(rate);
                self.device_failed("audio output crashed while starting");
                false
            }
        }
    }

    fn stop_device(&mut self) {
        if !self.device_running {
            return;
        }
        let output = &mut self.output;
        let back = catch_unwind(AssertUnwindSafe(|| output.stop())).unwrap_or(None);
        self.device_running = false;
        self.shared.dev_running.store(false, Ordering::SeqCst);
        self.fade_deadline = None;
        match back {
            Some(r) => self.renderer = Some(r),
            None if self.shared.quitting.load(Ordering::SeqCst) => {
                // Shutting down: nothing to restart (and no callbacks).
                let rate = self.ring_rate;
                self.rebuild_pipeline(rate);
            }
            None => {
                // The backend lost the consumer side: start a new stream at
                // the current position.
                let rate = self.ring_rate;
                self.restart_stream(rate);
            }
        }
        if let Some(r) = self.renderer.as_mut() {
            r.st.c_fade = 0.0;
            r.st.tap.interrupt();
            // Publish the exact position now that the clock is not running.
            r.st.publish_clock(r.st.rp, 0, 0);
        }
    }

    fn device_failed(&mut self, why: &str) {
        {
            let _cmd = lock(&self.shared.cmd);
            if self.shared.state() == PlayState::Playing {
                self.shared.set_state(PlayState::Paused);
            }
            self.shared.run_req.store(false, Ordering::SeqCst);
        }
        let message = if why.is_empty() {
            "audio output device error".to_owned()
        } else {
            why.to_owned()
        };
        self.emit(EngineEvent::DeviceError {
            message,
            silent: true,
        });
    }

    /// Decode thread, device running: waits (bounded) until the callback
    /// has faded out after `run_req` was cleared.
    fn wait_faded(&mut self, timeout: Duration) {
        if self.offline {
            return; // the test drives the callback
        }
        let start = Instant::now();
        loop {
            // Consume first: whatever was posted before (the callback's
            // `faded`, a shutdown) is visible below; a later post unparks.
            self.shared.wake.consume();
            if self.shared.faded.load(Ordering::Acquire) {
                break;
            }
            // A failed stream no longer calls the renderer: nothing will
            // fade.
            let epoch = self.shared.dev_epoch.load(Ordering::SeqCst);
            if self.shared.dev_lost.load(Ordering::SeqCst) == epoch {
                break;
            }
            // Shutting down: wait no longer than the shutdown fade.
            let limit = if self.shared.quitting.load(Ordering::SeqCst) {
                timeout.min(SHUTDOWN_FADE_WAIT)
            } else {
                timeout
            };
            let now = Instant::now();
            let deadline = start + limit;
            if now >= deadline {
                break;
            }
            self.shared.wake.wait(Some(deadline - now));
        }
        // Wakeups consumed here may have been meant for the main loop.
        self.shared.wake.rearm();
    }

    fn handle_device_lost(&mut self, epoch: u64) {
        let reason = lock(&self.shared.dev_reason)
            .take()
            .filter(|(e, _)| *e == epoch);
        let message = reason.map_or_else(|| DEVICE_LOST_MESSAGE.to_owned(), |(_, r)| r);
        self.emit(EngineEvent::DeviceError {
            message,
            silent: false,
        });
        self.stop_device();
        self.close_output();
        self.reopen_output();
    }

    /// Opens the output again after `close_output`, unless the engine is
    /// shutting down.
    fn reopen_output(&mut self) {
        if self.shared.quitting.load(Ordering::SeqCst) {
            return;
        }
        if let Err(e) = self.open_output() {
            self.device_failed(e.message());
        }
    }

    fn handle_device_changed(&mut self) {
        if !self.device_open {
            return; // the next start opens the new default device
        }
        if self.device_running {
            self.shared.run_req.store(false, Ordering::SeqCst);
            self.wait_faded(FADE_WAIT);
        }
        self.stop_device();
        self.close_output();
        self.reopen_output();
    }

    /// After the device was (re)opened at `rate`: if the output rate
    /// changed, the ring holds audio at the wrong rate. Decode the audible
    /// track again from its position.
    fn on_rate_maybe_changed(&mut self, rate: u32) {
        if rate != self.ring_rate {
            self.restart_stream(rate);
        }
    }

    /// Device stopped: rebuilds the pipeline for `rate` (publishing it as
    /// the output rate) and restarts what was playing (or about to) from
    /// where it is.
    ///
    /// This starts a new flush generation. Commands not handled yet are
    /// handled after it, with that generation (see `run`): a pending
    /// `play()` or `stop()` replaces the restart, a pending `seek()` moves
    /// it.
    fn restart_stream(&mut self, rate: u32) {
        // TrackStarted for markers activated just before the device went
        // away; the old activation queue is replaced below.
        self.drain_activations();
        let (restart, gen) = {
            // Decided under the command lock, so that no play(), seek() or
            // stop() slips in between choosing the restart point and
            // starting the generation (lock order: commands, then slots).
            let cmd = lock(&self.shared.cmd);
            let sh = &*self.shared;
            let restart = if cmd.play.is_some() || cmd.stop || sh.state() == PlayState::Stopped {
                // Stopped, or the pending command decides.
                Restart::Nothing
            } else {
                // A play() that has not become audible yet restarts at its
                // offset (or where a later seek() sent it); otherwise the
                // audible track restarts at its position. handle_seek()
                // picks the same track by the same rule.
                let aseq = sh.audible_seq.load(Ordering::SeqCst);
                let audible_gen = sh.with_audible_slot(|s| s.gen);
                let override_gen = sh.seek_override_gen.load(Ordering::SeqCst);
                let play_pending = self.last_play.as_ref().and_then(|lp| {
                    audible_gen.is_none_or(|g| lp.gen > g).then(|| {
                        if override_gen > lp.gen {
                            f64::from_bits(sh.seek_override_pos.load(Ordering::SeqCst))
                        } else {
                            lp.offset
                        }
                    })
                });
                match play_pending {
                    Some(off) => Restart::At(off, 0),
                    None => match sh.current_position() {
                        Some(p) if aseq != 0 => Restart::At(p, aseq),
                        // Nothing audible and nothing pending.
                        _ => Restart::Finish,
                    },
                }
            };
            // Still under the lock: a seek() cannot interleave its own
            // override with this one.
            let gen = sh.flush_gen.fetch_add(1, Ordering::SeqCst) + 1;
            if let Restart::At(pos, _) = restart {
                sh.seek_override_pos.store(pos.to_bits(), Ordering::SeqCst);
                sh.seek_override_gen.store(gen, Ordering::SeqCst);
            }
            // The position above was measured at the old rate; from here on
            // everything is at the new one. (Stored after the override, so
            // that position() never scales the old stream by the new rate.)
            sh.out_rate.store(rate, Ordering::SeqCst);
            drop(cmd);
            (restart, gen)
        };
        self.ring_rate = rate;
        self.rebuild_pipeline(rate);
        self.conv = None;
        self.tail = None;
        self.conv_in = 0;
        self.src_off = 0;
        self.src_len = 0;
        self.prod_gen = gen;
        if let Some((rate_in, ch)) = self
            .cur
            .as_ref()
            .map(|s| (s.info.sample_rate, s.info.channels))
        {
            if !self.setup_converter(rate_in, ch, false) {
                self.close_source();
            }
        }
        // Decode the new stream before the main loop sleeps again.
        self.shared.wake.rearm();
        match restart {
            Restart::At(pos, seq) => self.handle_seek(pos, seq, gen),
            Restart::Finish => {
                self.close_source();
                self.eos_pending = true;
            }
            Restart::Nothing => self.close_source(),
        }
    }

    // ------------------------------------------------------------------
    // Producer
    // ------------------------------------------------------------------

    fn close_source(&mut self) {
        self.cur = None;
        self.src_off = 0;
        self.src_len = 0;
    }

    /// Forgets the previous track's unflushed converter (a new generation
    /// started); keeps it for reuse if there is no current converter.
    fn discard_tail(&mut self) {
        if let Some(mut t) = self.tail.take() {
            if self.conv.is_none() {
                t.reset();
                self.conv = Some(t);
                self.conv_in = 0;
            }
        }
    }

    /// Makes `conv` convert (`in_rate`, `in_ch`) to the output format.
    /// `keep`: a gapless continuation; a matching converter keeps its state,
    /// a converter that holds audio of the previous track is kept as the
    /// tail to flush.
    fn setup_converter(&mut self, in_rate: u32, in_ch: u32, keep: bool) -> bool {
        let out_rate = self.shared.out_rate.load(Ordering::SeqCst);
        if let Some(c) = self.conv.as_mut() {
            if c.matches(in_rate, in_ch, out_rate) {
                if !keep {
                    c.reset();
                    self.conv_in = 0;
                }
                return true;
            }
        }
        if let Some(old) = self.conv.take() {
            if keep && self.conv_in > 0 && !old.is_passthrough() && self.tail.is_none() {
                self.tail = Some(old);
            }
        }
        self.conv_in = 0;
        match Converter::new(in_rate, in_ch, out_rate) {
            Ok(c) => {
                self.conv = Some(c);
                ensure_len(&mut self.srcbuf, DECODE_CHUNK * in_ch as usize);
                true
            }
            Err(_) => false,
        }
    }

    fn open_source(&mut self, t: EngineTrack, offset: f64, keep: bool) -> OpenResult {
        self.close_source();
        let dec = match decoder::open(Path::new(&t.path)) {
            Ok(d) => d,
            Err(e) => return OpenResult::Failed(e.to_string()),
        };
        let info = dec.info().clone();
        if info.sample_rate == 0 || info.channels == 0 {
            return OpenResult::Failed("invalid stream format".to_owned());
        }
        // A damaged header can declare any rate or channel count; the
        // converter's and the decode buffer's sizes follow them.
        if !valid_rate(info.sample_rate) {
            return OpenResult::Failed(format!("unsupported sample rate: {} Hz", info.sample_rate));
        }
        if info.channels > MAX_SOURCE_CHANNELS {
            return OpenResult::Failed(format!("unsupported channel count: {}", info.channels));
        }
        self.instance_counter += 1;
        let rate = f64::from(info.sample_rate);
        let start = sane_seconds(t.start);
        let stop = sane_seconds(t.end);
        let offset = sane_seconds(offset);
        let start_frame = frames_of(start, rate);
        let end_frame = if stop > start {
            frames_of(stop, rate)
        } else {
            0
        };
        let len = info.length_frames;
        if len > 0 && start_frame >= len {
            return OpenResult::Failed("CUE start is beyond the end of the file".to_owned());
        }
        if !self.setup_converter(info.sample_rate, info.channels, keep) {
            return OpenResult::Failed("unsupported stream format".to_owned());
        }
        let gain = Gain::at(self.ask_gain(&t));
        let mut src = Source {
            dec,
            track: t,
            info,
            instance: self.instance_counter,
            start_frame,
            end_frame,
            pos: 0,
            pending: true,
            pending_kind: SegKind::Track,
            pending_offset: 0.0,
            allow_empty: offset > 0.0,
            gain,
        };
        let target = start_frame.saturating_add(if offset > 0.0 {
            frames_of(offset, rate)
        } else {
            0
        });
        let end = effective_end(&src);
        if offset > 0.0 && end > 0 && target >= end {
            return OpenResult::AtEnd;
        }
        if target > 0
            && !seek_source(
                &mut src,
                target,
                &mut self.srcbuf,
                &self.shared,
                self.prod_gen,
            )
        {
            if (offset > 0.0 && start_frame == 0) || self.superseded(self.prod_gen) {
                // At the end, or interrupted by a newer command (the caller
                // sees that and stops): not a broken file.
                return OpenResult::AtEnd;
            }
            return OpenResult::Failed("seek failed".to_owned());
        }
        self.src_off = 0;
        self.src_len = 0;
        src.pending_offset = (target - start_frame) as f64 / rate;
        self.cur = Some(src);
        OpenResult::Ok
    }

    /// Opens `t` (following `next_track` on failures) as the new source.
    /// Returns true if `t` itself (not a successor) is now the source.
    fn open_chain(&mut self, mut t: EngineTrack, mut offset: f64, gen: u64, keep: bool) -> bool {
        let mut first = true;
        loop {
            if self.superseded(gen) {
                self.close_source();
                return false;
            }
            let id = t.id;
            match self.open_source(t, offset, keep) {
                OpenResult::Ok => return first,
                OpenResult::Failed(message) => {
                    self.emit(EngineEvent::TrackFailed { id, message });
                    self.fail_count += 1;
                    if self.fail_count >= MAX_CONSECUTIVE_FAILURES {
                        self.eos_pending = true;
                        return false;
                    }
                }
                OpenResult::AtEnd => {}
            }
            if self.superseded(gen) {
                return false;
            }
            match self.ask_next(id) {
                Some(next) => {
                    t = next;
                    offset = 0.0;
                    first = false;
                }
                None => {
                    self.eos_pending = true;
                    return false;
                }
            }
        }
    }

    /// The current source reached its end (or produced nothing).
    fn track_ended(&mut self) {
        let Some(src) = self.cur.take() else {
            return;
        };
        let finished = src.track.id;
        let empty = src.pending && !src.allow_empty;
        let (before, gain) = (src.track, src.gain.now);
        drop(src.dec);
        self.close_source();
        if empty {
            self.emit(EngineEvent::TrackFailed {
                id: finished,
                message: "no audio data".to_owned(),
            });
            self.fail_count += 1;
            if self.fail_count >= MAX_CONSECUTIVE_FAILURES {
                self.eos_pending = true;
                return;
            }
        }
        match self.ask_next(finished) {
            Some(next) => {
                let gen = self.prod_gen;
                self.open_chain(next, 0.0, gen, true);
                if let Some(s) = self.cur.as_mut() {
                    // The same recording goes on: see "Gain" above.
                    let t = &s.track;
                    let seam = before.end > 0.0 && (t.start - before.end).abs() < 0.001;
                    if seam && t.path == before.path {
                        let to = s.gain.target as f32;
                        s.gain = Gain::at(gain as f32);
                        s.gain.glide(to, GAIN_SEAM_SECS, s.info.sample_rate);
                    }
                }
            }
            None => self.eos_pending = true,
        }
    }

    /// Writes decoded audio into the ring until it is full enough, the
    /// stream ends, or a command arrives.
    fn fill(&mut self) {
        let cap = self.ring_cap;
        for _ in 0..FILL_GUARD {
            self.update_gain();
            if self.eos_pending
                && self.tail.is_none()
                && self.conv_in > 0
                && self.conv.as_ref().is_some_and(|c| !c.is_passthrough())
            {
                // The end of the stream: flush the converter first.
                self.tail = self.conv.take();
                self.conv_in = 0;
            }
            if self.tail.is_none() {
                if self.eos_pending {
                    if !self.segs.is_full() {
                        let eos = Segment {
                            stream_pos: self.wp,
                            gen: self.prod_gen,
                            seq: 0,
                            kind: SegKind::Eos,
                        };
                        let _ = self.segs.push(eos);
                        self.eos_pending = false;
                    }
                    return;
                }
                if self.cur.is_none() {
                    return;
                }
            }
            if self.commands_pending() {
                return;
            }
            let pending = self.tail.is_none() && self.cur.as_ref().is_some_and(|s| s.pending);
            let free = self.ring.slots();
            // The last quarter of the ring is reserved for the start of a
            // new generation (play / seek while playing): its first frames
            // are then already in the ring when the callback finishes
            // fading out the old audio, so the switch costs no extra
            // silence.
            let reserve = if pending { MIN_WRITE } else { cap / 4 };
            if free < reserve + if pending { 0 } else { MIN_WRITE } {
                self.shared.refill.store(false, Ordering::SeqCst);
                if self.ring.slots() < cap / 2 {
                    return; // the callback wakes us below half
                }
                continue;
            }
            if pending && self.segs.is_full() {
                return; // the consumer pops on activation and wakes us
            }
            // A new generation's first chunk takes at most half of the free
            // space, so several quick commands (seek-bar dragging) each get
            // their start into the ring.
            let writable = if pending {
                MIN_WRITE.max(free / 2)
            } else {
                free - reserve
            };
            let idx = ((self.wp - self.ring_base) % cap as u64) as usize;
            let contiguous = writable.min(cap - idx);
            if self.tail.is_some() {
                self.drain_tail(contiguous);
                continue;
            }
            if !self.decode_step(contiguous) {
                return;
            }
        }
        // Guard hit: come back after looking at commands.
        self.shared.wake.rearm();
    }

    /// Flushes the previous track's converter into the ring.
    fn drain_tail(&mut self, max_frames: usize) {
        let Some(tail) = self.tail.as_mut() else {
            return;
        };
        let Ok(mut chunk) = self.ring.write_chunk(max_frames) else {
            return;
        };
        let (first, _) = chunk.as_mut_slices();
        let n = tail.flush(first.as_flattened_mut());
        chunk.commit(n);
        self.wp += n as u64;
        if n == 0 {
            if let Some(mut t) = self.tail.take() {
                if self.conv.is_none() {
                    t.reset();
                    self.conv = Some(t);
                    self.conv_in = 0;
                }
            }
        }
    }

    /// Decodes and converts one chunk into at most `contiguous` frames of
    /// ring space. Returns false to stop filling for now.
    fn decode_step(&mut self, contiguous: usize) -> bool {
        let (Some(src), Some(conv)) = (self.cur.as_mut(), self.conv.as_mut()) else {
            self.close_source();
            self.eos_pending = true;
            return true;
        };
        let ch = src.info.channels as usize;
        let end = effective_end(src);
        let remaining = if end > 0 {
            usize::try_from(end.saturating_sub(src.pos)).unwrap_or(usize::MAX)
        } else {
            usize::MAX
        };

        if conv.is_passthrough() && ch == OUT_CHANNELS {
            // Same rate, stereo: decode straight into the ring.
            let want = contiguous.min(DECODE_CHUNK * 2).min(remaining);
            let mut n = 0;
            if want > 0 {
                let Ok(mut chunk) = self.ring.write_chunk(want) else {
                    return false;
                };
                let (first, _) = chunk.as_mut_slices();
                let samples = first.as_flattened_mut();
                n = src.dec.read(samples).min(want);
                if n > 0 {
                    sanitize(&mut samples[..n * OUT_CHANNELS]);
                    src.gain.apply(&mut samples[..n * OUT_CHANNELS], ch);
                    if src.pending {
                        if push_marker(
                            &mut self.segs,
                            &self.shared,
                            &mut self.next_seq,
                            src,
                            self.prod_gen,
                            self.wp,
                        ) && src.pending_kind == SegKind::Track
                        {
                            self.fail_count = 0;
                        }
                        src.pending = false;
                    }
                    chunk.commit(n);
                }
            }
            if n == 0 {
                self.track_ended();
                return true;
            }
            src.pos += n as u64;
            self.wp += n as u64;
            self.conv_in += n as u64;
            return true;
        }

        if self.src_off == self.src_len {
            let want = DECODE_CHUNK.min(remaining);
            let n = if want > 0 {
                src.dec.read(&mut self.srcbuf[..want * ch]).min(want)
            } else {
                0
            };
            if n == 0 {
                self.track_ended();
                return true;
            }
            sanitize(&mut self.srcbuf[..n * ch]);
            src.gain.apply(&mut self.srcbuf[..n * ch], ch);
            src.pos += n as u64;
            self.src_off = 0;
            self.src_len = n;
        }
        if self.conv_in == 0 {
            self.conv_epoch = self.wp;
        }
        if src.pending {
            // The new track's first input frame lands on this output frame:
            // the converter removes its own delay, so input frame k of this
            // converter's stream is output frame k * out / in.
            let boundary = if conv.is_passthrough() || self.conv_in == 0 {
                self.wp
            } else {
                let num = u128::from(self.conv_in) * u128::from(conv.out_rate())
                    + u128::from(conv.in_rate() / 2);
                let at = u64::try_from(num / u128::from(conv.in_rate())).unwrap_or(u64::MAX);
                self.conv_epoch.saturating_add(at).max(self.wp)
            };
            if push_marker(
                &mut self.segs,
                &self.shared,
                &mut self.next_seq,
                src,
                self.prod_gen,
                boundary,
            ) && src.pending_kind == SegKind::Track
            {
                self.fail_count = 0;
            }
            src.pending = false;
        }
        // Bounded output chunk: input left over stays in `srcbuf`.
        let Ok(mut chunk) = self.ring.write_chunk(contiguous.min(DECODE_CHUNK * 2)) else {
            return false;
        };
        let (first, _) = chunk.as_mut_slices();
        let input = &self.srcbuf[self.src_off * ch..self.src_len * ch];
        let (used, written) = conv.process(input, first.as_flattened_mut());
        chunk.commit(written);
        self.src_off += used;
        self.conv_in += used as u64;
        self.wp += written as u64;
        if used == 0 && written == 0 {
            // A converter that neither takes input nor gives output with
            // free space has failed (cannot happen with rubato working as
            // documented). Never spin on it, and never just return: the
            // refill request is still raised, so nothing would wake this
            // thread again and playback would stall in silence. Drop the
            // converter (the next track gets a fresh one) and move on.
            self.conv = None;
            self.conv_in = 0;
            self.track_ended();
        }
        true
    }

    // ------------------------------------------------------------------
    // Commands
    // ------------------------------------------------------------------

    fn handle_play(&mut self, req: PlayReq, gen: u64) {
        self.close_source();
        self.discard_tail();
        self.eos_pending = false;
        self.prod_gen = gen;
        self.fail_count = 0;
        let offset = sane_seconds(req.offset);
        self.last_play = Some(LastPlay {
            track: req.track.clone(),
            offset,
            gen,
            instance: 0,
            ended: false,
        });
        let first = self.open_chain(req.track, offset, gen, false);
        self.note_play_source(first);
    }

    /// After the open of a `play()` (or its reopen for a seek): records
    /// which source now plays it, so that a seek before it is audible
    /// applies there and never reopens a track that already failed.
    fn note_play_source(&mut self, first: bool) {
        let Some(lp) = self.last_play.as_mut() else {
            return;
        };
        match self.cur.as_ref() {
            Some(s) => {
                lp.instance = s.instance;
                if !first {
                    // Failed (or started at its end): the successor plays.
                    lp.track.clone_from(&s.track);
                    lp.offset = 0.0;
                }
            }
            // Ended, or interrupted by a newer command before anything
            // opened (then a seek reopens the track).
            None => lp.ended = self.eos_pending,
        }
    }

    fn handle_seek(&mut self, pos: f64, captured: u64, gen: u64) {
        self.prod_gen = gen;
        self.eos_pending = false;
        self.discard_tail();
        let pos = sane_seconds(pos);
        // The track to seek in: the one audible when seek() was called...
        let audible = self.shared.audible_seq.load(Ordering::SeqCst);
        let target = {
            let slots = lock(&self.shared.slots);
            [captured, audible].into_iter().find_map(|s| {
                let sl = &slots[slot_index(s)];
                (s != 0 && sl.seq == s).then(|| (sl.gen, sl.instance, sl.track.clone()))
            })
        };
        // ...unless a play() newer than that is still on its way to the
        // speakers: then the seek is meant for the new track (which also
        // still has to report TrackStarted).
        let use_play = match (&self.last_play, &target) {
            (Some(lp), Some((tgen, _, _))) => lp.gen > *tgen,
            (Some(_), None) => true,
            (None, _) => false,
        };
        let mut kind = if use_play {
            SegKind::Track
        } else {
            SegKind::Seek
        };
        let want = if use_play {
            self.last_play
                .as_ref()
                .filter(|lp| !lp.ended)
                .map(|lp| (lp.instance, lp.track.clone()))
        } else if let Some((_, inst, track)) = target {
            Some((inst, track))
        } else {
            self.cur.as_ref().map(|s| (s.instance, s.track.clone()))
        };
        let Some((want_instance, want_track)) = want else {
            self.close_source();
            self.eos_pending = true; // nothing to seek in
            return;
        };
        if !self
            .cur
            .as_ref()
            .is_some_and(|s| s.instance == want_instance)
        {
            self.reopen_at(want_track, pos, gen, kind, use_play);
            return;
        }
        let Some(src) = self.cur.as_mut() else {
            return;
        };
        let rate = f64::from(src.info.sample_rate);
        let frame = src.start_frame.saturating_add(frames_of(pos, rate));
        let end = effective_end(src);
        if end > 0 && frame >= end {
            // Past the end: continue with the next track.
            let finished = src.track.id;
            self.close_source();
            match self.ask_next(finished) {
                Some(next) => {
                    self.fail_count = 0;
                    self.open_chain(next, 0.0, gen, false);
                }
                None => self.eos_pending = true,
            }
            return;
        }
        if !seek_source(src, frame, &mut self.srcbuf, &self.shared, gen) {
            // Cannot get there in this decoder: reopen and read up.
            let t = src.track.clone();
            self.reopen_at(t, pos, gen, kind, use_play);
            return;
        }
        if src.pending && src.pending_kind == SegKind::Track {
            kind = SegKind::Track; // never started yet
        }
        src.pending = true;
        src.pending_kind = kind;
        src.pending_offset = (frame - src.start_frame) as f64 / rate;
        src.allow_empty = true;
        src.gain.finish();
        if let Some(c) = self.conv.as_mut() {
            c.reset();
        }
        self.conv_in = 0;
        self.src_off = 0;
        self.src_len = 0;
    }

    fn reopen_at(&mut self, t: EngineTrack, pos: f64, gen: u64, kind: SegKind, is_play: bool) {
        self.close_source();
        self.fail_count = 0;
        let first = self.open_chain(t, pos, gen, false);
        if first {
            if let Some(s) = self.cur.as_mut() {
                if s.pending {
                    s.pending_kind = kind;
                }
            }
        }
        if is_play {
            self.note_play_source(first);
        }
    }

    fn handle_stop(&mut self, gen: u64) {
        self.close_source();
        self.discard_tail();
        self.eos_pending = false;
        self.prod_gen = gen;
        self.last_play = None;
    }

    // ------------------------------------------------------------------
    // Events and state
    // ------------------------------------------------------------------

    fn consumer_sync(&mut self) {
        if !self.device_running {
            if let Some(r) = self.renderer.as_mut() {
                r.st.sync();
            }
        }
    }

    /// Turns the markers the consumer reached into events.
    ///
    /// A `Seek` marker of a track other than the one last reported also
    /// reports it: the app must always learn which track it hears. (A seek
    /// targets the track audible when `seek()` was called. A gapless
    /// boundary that the output callback crosses in the same instant is
    /// reported, yet the seek continues in the track before it; and an
    /// activation can be lost to a full queue in pathological playlists of
    /// tiny files.)
    ///
    /// A track that became audible as another was asked for with `play()` is
    /// not reported: the app has left it, and the report could come after
    /// the `TrackFailed` of the new one.
    fn drain_activations(&mut self) {
        let asked = self.last_play.as_ref().map_or(0, |p| p.gen);
        while let Ok(a) = self.acts.pop() {
            if a.kind == SegKind::Eos {
                self.finish_gen = Some(a.gen);
                continue;
            }
            if a.gen < asked {
                continue;
            }
            let id = {
                let slots = lock(&self.shared.slots);
                let sl = &slots[slot_index(a.seq)];
                (sl.seq == a.seq).then_some(sl.track.id)
            };
            let Some(id) = id else {
                continue;
            };
            if a.kind == SegKind::Track || id != self.announced {
                self.announced = id;
                self.emit(EngineEvent::TrackStarted { id });
            }
        }
    }

    fn check_finish(&mut self) {
        let Some(fgen) = self.finish_gen.take() else {
            return;
        };
        let finished = {
            let cmd = lock(&self.shared.cmd);
            let sh = &*self.shared;
            if sh.flush_gen.load(Ordering::SeqCst) == fgen
                && cmd.play.is_none()
                && sh.state() != PlayState::Stopped
            {
                sh.set_state(PlayState::Stopped);
                sh.run_req.store(false, Ordering::SeqCst);
                true
            } else {
                false
            }
        };
        if finished {
            self.close_source();
            if !self.device_running {
                self.shared.audible_seq.store(0, Ordering::SeqCst);
            }
            self.emit_state();
            self.emit(EngineEvent::PlaybackFinished);
        }
    }

    fn emit_state(&mut self) {
        let s = self.shared.state();
        if s == self.last_state {
            return;
        }
        self.last_state = s;
        let id = if s == PlayState::Stopped {
            0
        } else {
            self.shared.current_id()
        };
        self.emit(EngineEvent::StateChanged { state: s, id });
    }

    /// Starts or stops the device to match the state. Returns the wait
    /// timeout (None = until woken).
    fn update_device(&mut self) -> Option<Duration> {
        let st = self.shared.state();
        if st == PlayState::Playing {
            self.shared.run_req.store(true, Ordering::SeqCst);
            self.fade_deadline = None;
            // play() and resume() set the state before the decode thread
            // takes their command: start the device only once the commands
            // are handled (the main loop runs again at once), so that it
            // starts with the new audio, and offline rendering does not
            // depend on when the command arrived. (Read after the state:
            // `AudioEngine::command` bumps the sequence before the state.)
            let commands_waiting = self.shared.cmd_seq.load(Ordering::SeqCst) != self.snapshot_seq;
            if !self.device_running && !commands_waiting {
                self.start_device();
            }
            return None;
        }
        self.shared.run_req.store(false, Ordering::SeqCst);
        if self.device_running {
            let faded = self.shared.faded.load(Ordering::Acquire);
            if !faded && !self.offline {
                let now = Instant::now();
                let deadline = *self.fade_deadline.get_or_insert(now + FADE_WAIT);
                if now < deadline {
                    return Some(deadline - now + Duration::from_millis(1));
                }
            } else if !faded {
                return None; // offline: the test drives the callback
            }
            self.stop_device();
        }
        if st == PlayState::Stopped {
            self.shared.audible_seq.store(0, Ordering::SeqCst);
            self.consumer_sync();
        }
        None
    }

    // ------------------------------------------------------------------
    // Main loop
    // ------------------------------------------------------------------

    fn iteration(
        &mut self,
        play: Option<PlayReq>,
        seek: Option<SeekReq>,
        stop: bool,
        gen: u64,
    ) -> Option<Duration> {
        let sh = Arc::clone(&self.shared);
        if stop {
            self.handle_stop(gen);
        }
        if let Some(p) = play {
            self.handle_play(p, gen);
        } else if let Some(s) = seek {
            self.handle_seek(s.pos, s.audible, gen);
        }
        sh.processed_seq.store(self.snapshot_seq, Ordering::SeqCst);
        self.emit_state();
        let wp_before = self.wp;
        self.consumer_sync();
        self.fill();
        self.consumer_sync();
        self.drain_activations();
        self.check_finish();
        let timeout = self.update_device();
        if !self.device_running {
            self.consumer_sync();
            self.drain_activations();
            self.check_finish();
            // Device stopped (paused): keep the ring topped up so resume
            // starts with plenty of audio. Only while that makes progress.
            if self.wp != wp_before && self.ring.slots() > self.ring_cap / 2 {
                sh.wake.rearm();
            }
        }
        self.emit_state();
        timeout
    }

    /// After a panic in the engine itself (a bug): drop the source and end
    /// the stream cleanly rather than leave the thread dead.
    fn recover(&mut self) {
        self.close_source();
        self.tail = None;
        self.conv = None;
        self.conv_in = 0;
        self.eos_pending = self.shared.state() != PlayState::Stopped;
        if self.renderer.is_none() && !self.device_running {
            let rate = self.ring_rate;
            self.rebuild_pipeline(rate);
        }
    }

    /// A lost device or a new default device: reopen the output. Runs
    /// before the commands are taken, because a reopen at another rate
    /// starts a new flush generation, and the commands must be handled in
    /// it (with an older generation they would be discarded as stale).
    /// Notifications about an earlier device (one that has been reopened
    /// since) are dropped.
    fn device_events(&mut self) {
        let sh = Arc::clone(&self.shared);
        let epoch = sh.dev_epoch.load(Ordering::SeqCst);
        let lost = sh.dev_lost.swap(0, Ordering::SeqCst);
        let changed = sh.dev_changed.swap(0, Ordering::SeqCst);
        if epoch == 0 {
            return;
        }
        if lost == epoch {
            // Reopening also follows a default-device change.
            self.handle_device_lost(epoch);
        } else if changed == epoch {
            self.handle_device_changed();
        }
    }

    fn run(&mut self) {
        loop {
            self.shared.wake.consume();
            self.shared.loops.fetch_add(1, Ordering::Relaxed);
            if self.shared.quitting.load(Ordering::SeqCst) {
                break;
            }
            if catch_unwind(AssertUnwindSafe(|| self.device_events())).is_err() {
                self.recover();
            }
            let (play, seek, stop, gen) = {
                let mut cmd = lock(&self.shared.cmd);
                if cmd.quit {
                    break;
                }
                let play = cmd.play.take();
                let seek = cmd.seek.take();
                let stop = std::mem::take(&mut cmd.stop);
                let gen = self.shared.flush_gen.load(Ordering::SeqCst);
                self.snapshot_seq = self.shared.cmd_seq.load(Ordering::SeqCst);
                (play, seek, stop, gen)
            };
            let timeout =
                match catch_unwind(AssertUnwindSafe(|| self.iteration(play, seek, stop, gen))) {
                    Ok(t) => t,
                    Err(_) => {
                        self.recover();
                        None
                    }
                };
            let sh = &*self.shared;
            if sh.cmd_seq.load(Ordering::SeqCst) != self.snapshot_seq
                || !self.acts.is_empty()
                || sh.device_event_pending()
            {
                continue;
            }
            if self.offline {
                sh.set_idle(true);
            }
            if !sh.wake.pending() {
                sh.wake.wait(timeout);
            }
            if self.offline {
                sh.set_idle(false);
            }
        }
        // Shutdown: short fade, then stop.
        if self.device_running {
            self.shared.run_req.store(false, Ordering::SeqCst);
            self.wait_faded(SHUTDOWN_FADE_WAIT);
            self.stop_device();
        }
        self.close_source();
        self.tail = None;
        self.close_output();
    }
}

fn worker_main(
    shared: Arc<Shared>,
    cb: Callbacks,
    output: Box<dyn Output>,
    ready: mpsc::SyncSender<()>,
) {
    let body_shared = Arc::clone(&shared);
    // Each loop iteration contains its own panics; this only guards setup
    // and shutdown, so that `render_offline` never waits for a dead thread.
    let _ = catch_unwind(AssertUnwindSafe(move || {
        worker_body(body_shared, cb, output, ready);
    }));
    let mut g = lock(&shared.idle);
    g.exited = true;
    g.idle = true;
    shared.idle_cv.notify_all();
}

fn worker_body(
    shared: Arc<Shared>,
    cb: Callbacks,
    mut output: Box<dyn Output>,
    ready: mpsc::SyncSender<()>,
) {
    let _ = shared.wake.thread.set(thread::current());
    let _ = shared.decode_thread.set(thread::current().id());
    let offline = shared.offline;

    // Open the device first to learn its rate. Failing is not fatal: play()
    // retries and reports DeviceError, so the app starts without audio
    // hardware.
    let epoch = shared.dev_epoch.fetch_add(1, Ordering::SeqCst) + 1;
    let events = DeviceEvents {
        shared: Arc::clone(&shared),
        epoch,
    };
    let opened = match catch_unwind(AssertUnwindSafe(|| output.open(events))) {
        Ok(Ok(rate)) if valid_rate(rate) => Some(rate),
        Ok(Ok(_)) => {
            let _ = catch_unwind(AssertUnwindSafe(|| output.close()));
            None
        }
        _ => None,
    };
    if let Some(rate) = opened {
        shared.out_rate.store(rate, Ordering::SeqCst);
    }
    let rate = shared.out_rate.load(Ordering::SeqCst);
    let (p, r) = new_pipeline(&shared, rate, 0, !offline);
    let mut w = Worker {
        shared: Arc::clone(&shared),
        cb,
        output,
        offline,
        device_open: opened.is_some(),
        device_running: false,
        renderer: Some(r),
        fade_deadline: None,
        ring_rate: rate,
        ring: p.ring,
        segs: p.segs,
        acts: p.acts,
        ring_cap: p.cap,
        ring_base: 0,
        wp: 0,
        cur: None,
        conv: None,
        conv_in: 0,
        conv_epoch: 0,
        tail: None,
        srcbuf: Vec::new(),
        src_off: 0,
        src_len: 0,
        prod_gen: 0,
        instance_counter: 0,
        fail_count: 0,
        eos_pending: false,
        finish_gen: None,
        last_state: PlayState::Stopped,
        snapshot_seq: 0,
        next_seq: 1,
        last_play: None,
        announced: 0,
    };
    let _ = ready.send(());
    drop(ready);
    w.run();
}

// ---------------------------------------------------------------------------
// The public engine
// ---------------------------------------------------------------------------

/// The audio engine: plays tracks gaplessly through an [`Output`].
///
/// Every method takes `&self` and may be called from any thread; the engine
/// is `Send + Sync`, so it can be shared (`Arc<AudioEngine>`). Commands are
/// cheap and never wait for the decode thread: their effect is visible in
/// [`state`](AudioEngine::state) at once and audible within a few
/// milliseconds. Dropping the engine stops playback (with a short fade) and
/// joins its threads.
pub struct AudioEngine {
    shared: Arc<Shared>,
    thread: Mutex<Option<DecodeThread>>,
    offline: Option<Arc<OfflineSlot>>,
}

struct DecodeThread {
    handle: JoinHandle<()>,
    /// Disconnected when the thread is done (its output closed too).
    ended: mpsc::Receiver<()>,
}

impl fmt::Debug for AudioEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AudioEngine")
            .field("state", &self.state())
            .field("output_sample_rate", &self.output_sample_rate())
            .finish_non_exhaustive()
    }
}

impl AudioEngine {
    /// Creates the engine and starts its decode thread, which opens the
    /// output device. Fails only if the thread cannot be started (or the
    /// offline rate is invalid). A missing or failing output device is not
    /// fatal: `play()` retries opening it and reports
    /// [`EngineEvent::DeviceError`] (the state becomes Paused) if that
    /// fails.
    pub fn new(callbacks: Callbacks, options: EngineOptions) -> Result<AudioEngine, EngineError> {
        let (output, slot, rate): (Box<dyn Output>, _, u32) = match options.output {
            EngineOutput::Device(o) => (o, None, DEFAULT_RATE),
            EngineOutput::Offline { sample_rate } => {
                let rate = if sample_rate == 0 {
                    DEFAULT_RATE
                } else {
                    sample_rate
                };
                if !valid_rate(rate) {
                    return Err(EngineError::InvalidSampleRate(sample_rate));
                }
                let (o, slot) = OfflineOutput::new(rate);
                (Box::new(o), Some(slot), rate)
            }
        };
        let shared = Arc::new(Shared::new(rate, slot.is_some()));
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let (ended_tx, ended) = mpsc::channel::<()>();
        let thread_shared = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("wp-audio-decode".to_owned())
            .spawn(move || {
                let _ended = ended_tx;
                worker_main(thread_shared, callbacks, output, ready_tx);
            })
            .map_err(|e| EngineError::Thread(e.kind()))?;
        // Wait until the device has been opened (or not). A sound server
        // that hangs must not keep the app from starting: the thread goes
        // on by itself then.
        let _ = ready_rx.recv_timeout(OPEN_TIMEOUT);
        Ok(AudioEngine {
            shared,
            thread: Mutex::new(Some(DecodeThread { handle, ended })),
            offline: slot,
        })
    }

    /// Records a command and wakes the decode thread. Under the command
    /// lock: `accept` decides whether the command applies (from the
    /// state), then the command sequence is bumped, then `apply` records it.
    ///
    /// The bump comes first: whoever sees an effect of `apply` (the new
    /// state, the new flush generation) also sees that a command is
    /// waiting. The decode thread relies on it: it never starts the device
    /// for a Playing state whose command it has not handled yet.
    fn command(
        &self,
        accept: impl FnOnce(&Shared) -> bool,
        apply: impl FnOnce(&Shared, &mut Commands),
    ) {
        let sh = &*self.shared;
        {
            let mut cmd = lock(&sh.cmd);
            if cmd.quit || !accept(sh) {
                return;
            }
            sh.cmd_seq.fetch_add(1, Ordering::SeqCst);
            apply(sh, &mut cmd);
        }
        sh.wake.post();
    }

    /// Starts playing `track` immediately (discarding anything queued), from
    /// `offset` seconds into it (NaN or negative = 0). The state becomes
    /// Playing at once; [`EngineEvent::TrackStarted`] follows when it is
    /// audible.
    pub fn play(&self, track: EngineTrack, offset: f64) {
        self.command(
            |_| true,
            |sh, cmd| {
                cmd.play = Some(PlayReq {
                    track,
                    offset: sane_seconds(offset),
                });
                cmd.stop = false;
                cmd.seek = None;
                sh.flush_gen.fetch_add(1, Ordering::SeqCst);
                sh.set_state(PlayState::Playing);
                sh.run_req.store(true, Ordering::SeqCst);
            },
        );
    }

    /// Pauses (with a short fade) if playing.
    pub fn pause(&self) {
        self.command(
            |sh| sh.state() == PlayState::Playing,
            |sh, _| {
                sh.set_state(PlayState::Paused);
                sh.run_req.store(false, Ordering::SeqCst);
            },
        );
    }

    /// Resumes (with a short fade-in) if paused.
    pub fn resume(&self) {
        self.command(
            |sh| sh.state() == PlayState::Paused,
            |sh, _| {
                sh.set_state(PlayState::Playing);
                sh.run_req.store(true, Ordering::SeqCst);
            },
        );
    }

    /// Pauses if playing, resumes if paused.
    pub fn toggle_pause(&self) {
        match self.state() {
            PlayState::Playing => self.pause(),
            PlayState::Paused => self.resume(),
            PlayState::Stopped => {}
        }
    }

    /// Stops playback (with a short fade). No `PlaybackFinished` follows.
    pub fn stop(&self) {
        self.command(
            |_| true,
            |sh, cmd| {
                cmd.play = None;
                cmd.seek = None;
                cmd.stop = true;
                sh.flush_gen.fetch_add(1, Ordering::SeqCst);
                sh.set_state(PlayState::Stopped);
                sh.run_req.store(false, Ordering::SeqCst);
            },
        );
    }

    /// Seeks to `seconds` into the current track (the audible one, or the
    /// one a pending `play()` is about to start). Ignored when stopped or
    /// for NaN; negative = 0; past the end continues with the next track.
    /// [`position`](AudioEngine::position) shows the target at once.
    pub fn seek(&self, seconds: f64) {
        if seconds.is_nan() {
            return;
        }
        let seconds = sane_seconds(seconds);
        self.command(
            |sh| sh.state() != PlayState::Stopped,
            |sh, cmd| {
                if let Some(p) = cmd.play.as_mut() {
                    p.offset = seconds;
                } else {
                    cmd.seek = Some(SeekReq {
                        pos: seconds,
                        audible: sh.audible_seq.load(Ordering::SeqCst),
                    });
                }
                let gen = sh.flush_gen.fetch_add(1, Ordering::SeqCst) + 1;
                sh.seek_override_pos
                    .store(seconds.to_bits(), Ordering::SeqCst);
                sh.seek_override_gen.store(gen, Ordering::SeqCst);
            },
        );
    }

    /// The transport state.
    pub fn state(&self) -> PlayState {
        self.shared.state()
    }

    /// The audible track's id (0 = none).
    pub fn current_id(&self) -> u64 {
        if self.state() == PlayState::Stopped {
            return 0;
        }
        self.shared.current_id()
    }

    /// Seconds into the audible track (0 when stopped).
    pub fn position(&self) -> f64 {
        if self.state() == PlayState::Stopped {
            return 0.0;
        }
        self.shared.current_position().unwrap_or(0.0)
    }

    /// The audible track's duration in seconds (0 = unknown or stopped).
    pub fn duration(&self) -> f64 {
        if self.state() == PlayState::Stopped {
            return 0.0;
        }
        self.shared
            .with_audible_slot(|s| s.info.duration)
            .unwrap_or(0.0)
    }

    /// The audible track's stream (default when stopped).
    pub fn stream_info(&self) -> StreamInfo {
        if self.state() == PlayState::Stopped {
            return StreamInfo::default();
        }
        self.shared
            .with_audible_slot(|s| s.info)
            .unwrap_or_default()
    }

    /// Sets the volume slider value, 0..=1 (clamped; NaN is ignored). The
    /// gain is `v³` (perceptual); changes are ramped over 20 ms.
    pub fn set_volume(&self, v: f32) {
        if v.is_nan() {
            return;
        }
        self.shared
            .volume
            .store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    /// The volume slider value.
    pub fn volume(&self) -> f32 {
        f32::from_bits(self.shared.volume.load(Ordering::Relaxed))
    }

    /// Mutes or unmutes (ramped like a volume change).
    pub fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Ordering::Relaxed);
    }

    /// Whether muted.
    pub fn muted(&self) -> bool {
        self.shared.muted.load(Ordering::Relaxed)
    }

    /// What tells this engine that gains changed ([`Callbacks::with_gain`]).
    pub fn gain_signal(&self) -> GainSignal {
        GainSignal {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Turns the tap for the bars on or off (off at first). Cheap, and may
    /// change at any time; on, it applies from the next output callback.
    /// Off, the callback does nothing for it but look at this flag. See
    /// [`update_spectrum`](AudioEngine::update_spectrum).
    pub fn set_visual(&self, on: bool) {
        self.shared.tap.set_on(on);
    }

    /// Whether the tap for the bars is on.
    pub fn visual(&self) -> bool {
        self.shared.tap.on()
    }

    /// The sample rate of [`visual_samples`](AudioEngine::visual_samples):
    /// the output rate, or for one from 72 kHz on a fraction of it near
    /// 48 kHz.
    pub fn visual_rate(&self) -> f32 {
        tap_rate(self.output_sample_rate())
    }

    /// Fills `out` with what is heard now: mono samples at
    /// [`visual_rate`](AudioEngine::visual_rate), oldest first, before
    /// volume and mute.
    ///
    /// The output callback runs 50 to 100 ms ahead of the speakers. The
    /// backend says how far, and the middle of `out` is the sample being
    /// heard; where the callback is not ahead by half of `out`, `out` ends
    /// with the newest sample instead.
    ///
    /// Returns false, with `out` all zeros, when there is nothing: the tap
    /// is off, or the engine is paused or stopped. After a pause the sound
    /// already on its way to the speakers is still shown until it has been
    /// heard (about 0.1 s). Never blocks; for at most 16 384 samples.
    pub fn visual_samples(&self, out: &mut [f32]) -> bool {
        let sh = &*self.shared;
        if sh.dev_running.load(Ordering::SeqCst) {
            let rate = sh.out_rate.load(Ordering::SeqCst);
            return sh.tap.read(sh.now_ns(), rate, out);
        }
        out.fill(0.0);
        false
    }

    /// Advances `spectrum` by `dt` seconds (the time since the previous
    /// call) with what is heard now. Returns whether any bar or cap is still
    /// up. Meant for the UI thread, 25 to 30 times a second.
    ///
    /// A UI that costs nothing when there is nothing to see:
    ///
    /// * [`set_visual(true)`](AudioEngine::set_visual) while the bars are on
    ///   screen, `false` when they are hidden, covered or switched off;
    /// * a timer that starts when the state becomes [`PlayState::Playing`]
    ///   (and when the bars appear while it is), and at each tick calls this
    ///   and paints [`Spectrum::levels`] and [`Spectrum::peaks`];
    /// * the timer stops when this returns false and the state is not
    ///   `Playing`: the last bar has come to rest. (False while `Playing` is
    ///   silence in the music, or the start of it: keep the timer, paint
    ///   nothing new.)
    ///
    /// ```no_run
    /// # fn paint(_: &[f32], _: &[f32]) {}
    /// # fn stop_timer() {}
    /// use wp_audio::engine::{AudioEngine, PlayState};
    /// use wp_audio::spectrum::Spectrum;
    ///
    /// fn tick(engine: &AudioEngine, bars: &mut Spectrum, seconds: f32) {
    ///     let up = engine.update_spectrum(bars, seconds);
    ///     paint(bars.levels(), bars.peaks());
    ///     if !up && engine.state() != PlayState::Playing {
    ///         stop_timer();
    ///     }
    /// }
    /// ```
    pub fn update_spectrum(&self, spectrum: &mut Spectrum, dt: f32) -> bool {
        let rate = self.visual_rate();
        let mut samples = std::mem::take(&mut spectrum.samples);
        samples.resize(Spectrum::window_len(rate), 0.0);
        let live = self.visual_samples(&mut samples);
        let up = spectrum.update(if live { &samples } else { &[] }, rate, dt);
        spectrum.samples = samples;
        up
    }

    /// The output sample rate in use (the device's rate, or the offline
    /// rate).
    pub fn output_sample_rate(&self) -> u32 {
        self.shared.out_rate.load(Ordering::SeqCst)
    }

    /// Offline mode only ([`EngineOutput::Offline`]): first waits (up to
    /// about 5 s) until the decode thread has handled every earlier call
    /// and is idle, then renders `out.len() / 2` stereo frames exactly as
    /// the device callback would, on the caller's thread. Returns the frames
    /// rendered, or 0 (and writes silence) while the virtual device is
    /// stopped (paused or stopped). An empty `out` only waits. Outside
    /// offline mode it writes silence and returns 0.
    ///
    /// The output is deterministic: it is rendered in device-sized periods,
    /// and between periods the decode thread handles what the previous one
    /// asked of it (a refill, a track boundary), as it would keep up with a
    /// real device. Once the fade-out after `pause()` or `stop()` is done,
    /// the device stops and the rest of `out` is silence.
    pub fn render_offline(&self, out: &mut [f32]) -> usize {
        let Some(slot) = self.offline.as_ref() else {
            out.fill(0.0);
            return 0;
        };
        self.wait_idle();
        let mut running = false;
        for (i, period) in out
            .chunks_mut(OFFLINE_PERIOD_FRAMES * OUT_CHANNELS)
            .enumerate()
        {
            if i > 0 {
                self.wait_idle();
            }
            // The slot lock is not held across the wait: the decode thread
            // takes it to stop the device.
            running |= slot.render(period);
        }
        if running {
            out.len() / OUT_CHANNELS
        } else {
            0
        }
    }

    /// Offline mode: waits until the decode thread has handled every
    /// command and wakeup so far and is blocked.
    fn wait_idle(&self) {
        let sh = &*self.shared;
        let deadline = Instant::now() + OFFLINE_IDLE_WAIT;
        let mut g = lock(&sh.idle);
        loop {
            if g.exited {
                return;
            }
            if g.idle
                && !sh.wake.pending()
                && sh.processed_seq.load(Ordering::SeqCst) == sh.cmd_seq.load(Ordering::SeqCst)
            {
                return;
            }
            let now = Instant::now();
            if now >= deadline {
                return;
            }
            g = match sh.idle_cv.wait_timeout(g, deadline - now) {
                Ok((g, _)) => g,
                Err(e) => e.into_inner().0,
            };
        }
    }

    /// Stops playback and the engine's threads; afterwards every command is
    /// ignored. Idempotent. Called from inside a callback (on the decode
    /// thread) it only requests the stop; dropping the engine (or calling
    /// `shutdown` again from another thread) then joins. A thread stuck in
    /// an output device that hangs is left behind after a few seconds.
    pub fn shutdown(&self) {
        self.shutdown_within(SHUTDOWN_TIMEOUT);
    }

    fn shutdown_within(&self, limit: Duration) {
        let sh = &*self.shared;
        {
            let mut cmd = lock(&sh.cmd);
            cmd.quit = true;
            sh.quitting.store(true, Ordering::SeqCst);
            sh.cmd_seq.fetch_add(1, Ordering::SeqCst);
        }
        sh.wake.post();
        if sh.decode_thread.get().copied() == Some(thread::current().id()) {
            return; // cannot join ourselves
        }
        let thread = lock(&self.thread).take();
        if let Some(t) = thread {
            // A sound server that hangs keeps the thread in the output for
            // ever: leave it behind then (it owns all it uses).
            if t.ended.recv_timeout(limit) != Err(mpsc::RecvTimeoutError::Timeout) {
                let _ = t.handle.join();
            }
        }
    }

    /// Diagnostics for tests: decode-loop iterations so far.
    #[cfg(test)]
    fn decode_loops(&self) -> u64 {
        self.shared.loops.load(Ordering::Relaxed)
    }

    /// Diagnostics for tests: callbacks that ran out of audio while playing.
    #[cfg(test)]
    fn underruns(&self) -> u64 {
        self.shared.underruns.load(Ordering::Relaxed)
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
