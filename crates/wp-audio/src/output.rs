//! Audio output: the [`Output`] trait a platform backend implements (WASAPI
//! on Windows, cpal elsewhere), [`system_output`] to make this platform's
//! backend, and the offline backend used by tests.
//!
//! # Model
//!
//! An output plays one stream of interleaved stereo `f32` frames on the
//! system default device, at the device's own sample rate (shared mode: the
//! rate of the system mixer, so the system never resamples). The engine does
//! all decoding, resampling and fading; the backend only moves frames from
//! the engine's [`Renderer`] to the device:
//!
//! ```text
//!   engine decode thread                       backend audio thread
//!   ───────────────────                        ────────────────────
//!   open(events) ──► rate
//!   start(renderer) ─────── renderer moves ──► loop { wait for the device;
//!                                                     renderer.render(buf) }
//!   stop() ◄─────────────── renderer moves back ◄──┘
//!   close()
//! ```
//!
//! # Threading contract
//!
//! * **One thread calls the backend.** The engine moves the backend to its
//!   decode thread when the engine is created, calls every [`Output`] method
//!   there, one call at a time, for the engine's whole life, and drops the
//!   backend there too. Per-thread setup (COM in the multithreaded apartment,
//!   thread priority) can be done in the first [`Output::open`] and undone in
//!   `Drop`. (Only if the engine cannot start its thread at all is the
//!   backend dropped on the caller's thread, with no method called.)
//! * **Call order.** `open`, then any number of `start` / `stop` pairs, then
//!   `close`; after `close` the engine may `open` again (after a lost device
//!   or a default-device change). The engine never calls `start` while
//!   started, `open` while open, or `close` while started.
//! * **`start` hands the [`Renderer`] over.** From then on only the
//!   backend's audio thread uses it: it calls [`Renderer::render`] whenever
//!   the device wants frames (any number of frames per call, also 0) and
//!   gives the device exactly what `render` wrote. `render` fills the whole
//!   slice, never blocks, locks, allocates, logs or does I/O, so it is safe
//!   on a real-time (MMCSS "Pro Audio") thread; besides reading the
//!   monotonic clock (`QueryPerformanceCounter`), its only system call is a
//!   non-blocking wake of the decode thread (a futex wake or
//!   `WakeByAddressSingle`, the equivalent of `SetEvent`). It takes a few
//!   microseconds per 10 ms period. `start` may also call `render` itself,
//!   on the decode thread, to pre-fill the device buffer before the stream
//!   starts. On failure `start` returns the renderer inside [`StartError`].
//! * **When it is heard.** The bars must move with the sound, which leaves
//!   the speakers later than `render` runs. If [`Renderer::wants_ahead`],
//!   the audio thread calls [`Renderer::set_ahead`] just before `render`
//!   with the time until the first of its frames is heard. Optional, and
//!   as real-time safe as `render`.
//! * **`stop` hands it back.** `stop` stops the stream and returns the
//!   renderer. When `stop` returns, the audio thread has finished its last
//!   `render` call and will not make another, and the hand-back
//!   synchronises with it (joining the audio thread, or passing the renderer
//!   through a channel or a mutex, does). `stop` should return within about
//!   one device period. It returns `None` only if the backend lost the
//!   renderer (its audio thread panicked); the engine then rebuilds its
//!   buffers and carries on from the current position.
//! * **Device events.** `open` receives a [`DeviceEvents`] handle. It is
//!   `Clone + Send + Sync` and may be used from any thread (the audio thread,
//!   a COM notification thread), but never from inside `render`:
//!   * [`DeviceEvents::default_device_changed`] when the system default
//!     output device changes (WASAPI: `IMMNotificationClient::
//!     OnDefaultDeviceChanged` for `eRender` and the `eConsole` /
//!     `eMultimedia` role). Lock-free. The engine fades out, then calls
//!     `stop`, `close` and `open` (which opens the new default device,
//!     possibly at another rate) and starts again if it was playing.
//!   * [`DeviceEvents::device_lost`] when the stream fails (WASAPI:
//!     `AUDCLNT_E_DEVICE_INVALIDATED` and other errors from the render loop).
//!     The audio thread stops calling `render` and keeps the renderer for
//!     `stop`. The engine reports `EngineEvent::DeviceError`, then calls
//!     `stop`, `close` and `open`.
//!
//!   Events from an earlier `open` are ignored once the device has been
//!   reopened, so a backend need not guard against late notifications.
//!
//! # Shared-mode WASAPI in these terms
//!
//! `open`: `IMMDeviceEnumerator::GetDefaultAudioEndpoint(eRender, eConsole)`,
//! `IAudioClient::GetMixFormat` (its rate is the one returned),
//! `Initialize` in shared mode with `AUDCLNT_STREAMFLAGS_EVENTCALLBACK`
//! (and `AUTOCONVERTPCM` to get float stereo, or map stereo into the mix
//! format's channels yourself), `SetEventHandle`, register the notification
//! client. `start`: pre-fill the buffer with `render`, `IAudioClient::Start`,
//! spawn the audio thread (wait on the event, `GetCurrentPadding`,
//! `GetBuffer`, `render`, `ReleaseBuffer`). `stop`: signal and join the
//! audio thread, `IAudioClient::Stop` + `Reset`, return the renderer.
//! `close`: unregister the notification client and release everything.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

pub use crate::engine::{DeviceEvents, Renderer};

/// Why an output device could not be opened or started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputError {
    message: String,
}

impl OutputError {
    /// An error with a human-readable reason (shown to the user in
    /// `EngineEvent::DeviceError`).
    pub fn new(message: impl Into<String>) -> Self {
        OutputError {
            message: message.into(),
        }
    }

    /// The reason.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for OutputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for OutputError {}

/// [`Output::start`] failed: the reason, and the renderer handed back.
#[derive(Debug)]
pub struct StartError {
    /// Why the stream could not start.
    pub error: OutputError,
    /// The renderer passed to `start`, returned unused.
    pub renderer: Renderer,
}

/// A platform audio output: one shared-mode stream of interleaved stereo
/// `f32` frames on the system default device. See the module documentation
/// for the threading contract.
pub trait Output: Send {
    /// Opens the system default output device and prepares a stream at the
    /// device's own sample rate. Returns that rate in frames per second.
    /// Called on the engine's decode thread; `events` reports device loss
    /// and default-device changes from now until the next `close`.
    fn open(&mut self, events: DeviceEvents) -> Result<u32, OutputError>;

    /// Starts the stream: from now on the backend's audio thread calls
    /// [`Renderer::render`] whenever the device needs frames. On failure the
    /// renderer is handed back in the error and the engine closes the
    /// device.
    fn start(&mut self, renderer: Renderer) -> Result<(), StartError>;

    /// Stops the stream and hands the renderer back. When this returns the
    /// audio thread no longer touches it. `None` only if the renderer was
    /// lost (the audio thread panicked).
    fn stop(&mut self) -> Option<Renderer>;

    /// Releases the device. The engine stops the stream first.
    fn close(&mut self);
}

/// This platform's output for the system default device: WASAPI on Windows
/// (`wasapi::WasapiOutput`), cpal elsewhere (`cpal_out::CpalOutput`: ALSA on
/// Linux, CoreAudio on macOS). Creating it does nothing; hand it to the
/// engine, which opens the device on its own thread:
///
/// ```no_run
/// use wp_audio::engine::{AudioEngine, Callbacks, EngineOptions};
///
/// let engine = AudioEngine::new(
///     Callbacks::default(),
///     EngineOptions::device(wp_audio::output::system_output()),
/// )
/// .unwrap();
/// # drop(engine);
/// ```
pub fn system_output() -> Box<dyn Output> {
    #[cfg(windows)]
    let output = crate::wasapi::WasapiOutput::new();
    #[cfg(not(windows))]
    let output = crate::cpal_out::CpalOutput::new();
    Box::new(output)
}

/// Locks a mutex, ignoring poisoning: every value guarded in this crate
/// stays consistent even if a holder panicked.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where the offline backend keeps the renderer while "started": the
/// caller of `AudioEngine::render_offline` renders from here on its own
/// thread, exactly as a device callback would.
#[derive(Debug, Default)]
pub(crate) struct OfflineSlot {
    renderer: Mutex<Option<Renderer>>,
}

impl OfflineSlot {
    /// One device period: renders `out` if the virtual device is started
    /// and returns true; otherwise writes silence and returns false.
    pub(crate) fn render(&self, out: &mut [f32]) -> bool {
        let mut guard = lock(&self.renderer);
        match guard.as_mut() {
            Some(r) => {
                r.render(out);
                true
            }
            None => {
                out.fill(0.0);
                false
            }
        }
    }
}

/// The offline backend: no device. `start` parks the renderer in an
/// [`OfflineSlot`] shared with the engine, whose `render_offline` drives it
/// on the caller's thread.
#[derive(Debug)]
pub(crate) struct OfflineOutput {
    slot: Arc<OfflineSlot>,
    rate: u32,
}

impl OfflineOutput {
    pub(crate) fn new(rate: u32) -> (Self, Arc<OfflineSlot>) {
        let slot = Arc::new(OfflineSlot::default());
        (
            OfflineOutput {
                slot: Arc::clone(&slot),
                rate,
            },
            slot,
        )
    }
}

impl Output for OfflineOutput {
    fn open(&mut self, _events: DeviceEvents) -> Result<u32, OutputError> {
        Ok(self.rate)
    }

    fn start(&mut self, renderer: Renderer) -> Result<(), StartError> {
        *lock(&self.slot.renderer) = Some(renderer);
        Ok(())
    }

    fn stop(&mut self) -> Option<Renderer> {
        lock(&self.slot.renderer).take()
    }

    fn close(&mut self) {}
}
