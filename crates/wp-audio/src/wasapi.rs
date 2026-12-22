//! The WASAPI output backend (Windows): one shared-mode, event-driven stream
//! of stereo `f32` frames on the system default device.
//!
//! Implements [`Output`] (see `output.rs` for the threading contract):
//!
//! * **Format.** 32-bit float stereo at the device's mix rate, so the
//!   system mixer never resamples. When the mix format is not float stereo
//!   (a 5.1 device, a 24-bit mix) the stream asks the audio engine to
//!   convert (`AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM`).
//! * **Buffer.** About 100 ms, ten times the default, because efficiency
//!   matters more than latency in a music player. The audio engine signals
//!   the stream's event once per device period (10 ms); the render thread
//!   tops the buffer up, then sleeps until only about 50 ms are left before
//!   it serves the event again. So it wakes about 20 times a second instead
//!   of 100, and still has 50 ms of slack against scheduling delays.
//! * **Render thread.** One per started stream, registered with MMCSS as an
//!   "Audio" task, COM initialised (multithreaded apartment). It only waits,
//!   asks the device for space and calls [`Renderer::render`] straight into
//!   the device buffer.
//! * **Paused or stopped means stopped.** [`Output::stop`] lets the device
//!   play what is already queued (the engine's fade-out and the end of the
//!   last track; at most one buffer), then stops the stream and resets it,
//!   so nothing runs while paused.
//! * **Latency.** While the bars are on, each fill tells the renderer when its
//!   first frame will be heard: the frames written so far less the stream's
//!   `IAudioClock` position, which is the frame at the speakers as far as the
//!   driver knows. Without a usable clock: what is queued plus
//!   `GetStreamLatency`. While they are off no such call is made.
//! * **Device changes.** An `IMMNotificationClient` reports a new default
//!   output device (console role) or the open device leaving the active
//!   state through [`DeviceEvents::default_device_changed`]; the engine then
//!   reopens on the new default device and keeps playing. A failing stream
//!   (`AUDCLNT_E_DEVICE_INVALIDATED` and any other render error, or a device
//!   that stops signalling) is reported with [`DeviceEvents::device_lost`].
//! * **COM and priority.** The engine calls the backend on its decode
//!   thread only: the first [`Output::open`] enters the multithreaded
//!   apartment there and raises the thread above normal priority (as the
//!   C++ engine did, so the ring is refilled in time on a busy system);
//!   `Drop` undoes both. The render thread has its own COM initialisation;
//!   notification callbacks arrive on threads COM owns.
//! * **Shutdown.** `stop` signals the render thread and joins it; `close`
//!   unregisters the notification client and releases everything. Nothing
//!   blocks on a lock that a notification or render callback could hold.

use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::{Duration, Instant};

use windows::core::{implement, w, GUID, HRESULT, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, PROPERTYKEY, RPC_E_CHANGED_MODE, WAIT_EVENT, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Media::Audio::{
    eConsole, eRender, EDataFlow, ERole, IAudioClient, IAudioClock, IAudioRenderClient,
    IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE, DEVICE_STATE_ACTIVE, WAVEFORMATEX,
    WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW, GetCurrentThread,
    GetThreadPriority, ResetEvent, SetEvent, SetThreadPriority, WaitForMultipleObjects,
    WaitForSingleObject, INFINITE, THREAD_PRIORITY, THREAD_PRIORITY_ABOVE_NORMAL,
};

use crate::output::{lock, DeviceEvents, Output, OutputError, Renderer, StartError};
use crate::resample::OUT_CHANNELS;

/// Requested device buffer, in 100-ns units (100 ms).
const BUFFER_HNS: i64 = 1_000_000;
/// The render thread sleeps until this much audio is left in the buffer.
const HEADROOM_MS: u64 = 50;
/// A device that has not signalled for this long is treated as lost.
const DEVICE_TIMEOUT_MS: u32 = 2000;
/// Extra time `stop` waits for the queued audio to play out.
const DRAIN_SLACK_MS: u64 = 100;

const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
/// `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT`.
const SUBTYPE_IEEE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
/// `SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT`.
const STEREO_MASK: u32 = 0x3;
/// `cbSize` of a `WAVEFORMATEXTENSIBLE`.
const EXTENSIBLE_EXTRA: u16 =
    (std::mem::size_of::<WAVEFORMATEXTENSIBLE>() - std::mem::size_of::<WAVEFORMATEX>()) as u16;

/// The WASAPI output: plays the engine's stream on the system default
/// device. Create it on any thread and hand it to the engine:
///
/// ```no_run
/// use wp_audio::engine::{AudioEngine, Callbacks, EngineOptions};
/// use wp_audio::wasapi::WasapiOutput;
///
/// let engine = AudioEngine::new(
///     Callbacks::default(),
///     EngineOptions::device(Box::new(WasapiOutput::new())),
/// )
/// .unwrap();
/// # drop(engine);
/// ```
///
/// Creating it does nothing; the device is opened by the engine.
pub struct WasapiOutput {
    /// The decode thread's COM initialisation (from the first `open`).
    com: Option<ComApartment>,
    /// The decode thread's raised priority (from the first `open`).
    priority: Option<ThreadPriority>,
    dev: Option<Device>,
    stream: Option<JoinHandle<Option<Renderer>>>,
}

// SAFETY: the engine moves the backend to its decode thread before calling
// any method and uses and drops it only there (the `Output` contract), so
// the COM objects inside are created, used and released on that one thread
// of the multithreaded apartment. WASAPI and MMDevice objects are
// free-threaded besides. Before the first `open` it holds no COM object.
unsafe impl Send for WasapiOutput {}

impl WasapiOutput {
    /// A closed output. The engine opens the device on its own thread.
    pub fn new() -> Self {
        WasapiOutput {
            com: None,
            priority: None,
            dev: None,
            stream: None,
        }
    }
}

impl Default for WasapiOutput {
    fn default() -> Self {
        WasapiOutput::new()
    }
}

impl fmt::Debug for WasapiOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WasapiOutput")
            .field("open", &self.dev.is_some())
            .field("rate", &self.dev.as_ref().map(|d| d.rate))
            .field("buffer_frames", &self.dev.as_ref().map(|d| d.buffer_frames))
            .field("started", &self.stream.is_some())
            .finish()
    }
}

impl Output for WasapiOutput {
    fn open(&mut self, events: DeviceEvents) -> Result<u32, OutputError> {
        if self.dev.is_some() {
            // Not done by the engine; keep the object consistent anyway.
            drop(self.stop());
            self.close();
        }
        if self.com.is_none() {
            self.com =
                Some(ComApartment::enter().map_err(|e| {
                    OutputError::new(format!("cannot initialise COM ({})", hex(e)))
                })?);
            // The engine calls the backend on its decode thread: raise it
            // above normal, as the C++ engine does, so that a busy UI or a
            // CPU-heavy program cannot starve the ring into an underrun.
            self.priority = ThreadPriority::raise();
        }
        let dev = Device::open(events)?;
        let rate = dev.rate;
        self.dev = Some(dev);
        Ok(rate)
    }

    fn start(&mut self, mut renderer: Renderer) -> Result<(), StartError> {
        let fail = |renderer, msg: String| {
            Err(StartError {
                error: OutputError::new(msg),
                renderer,
            })
        };
        if self.stream.is_some() {
            return fail(renderer, "the audio stream is already running".to_owned());
        }
        let Some(dev) = self.dev.as_ref() else {
            return fail(renderer, "the audio device is not open".to_owned());
        };
        dev.stop_event.reset();
        dev.audio_event.reset();
        // Pre-fill the whole buffer so playback starts with audio.
        let mut scratch = Vec::new();
        let mut timing = dev.timing.clone();
        if let Err(e) = fill(
            &dev.client,
            &dev.render,
            dev.buffer_frames,
            &mut timing,
            &mut renderer,
            &mut scratch,
        ) {
            return fail(renderer, describe("cannot fill the audio buffer", &e));
        }
        // SAFETY: plain COM call on an initialised client.
        if let Err(e) = unsafe { dev.client.Start() } {
            dev.reset_stream();
            return fail(renderer, describe("cannot start the audio stream", &e));
        }
        let slot = Arc::new(Mutex::new(Some(renderer)));
        let ctx = RenderCtx {
            client: dev.client.clone(),
            render: dev.render.clone(),
            audio_event: Arc::clone(&dev.audio_event),
            stop_event: Arc::clone(&dev.stop_event),
            buffer_frames: dev.buffer_frames,
            rate: dev.rate,
            timing,
            events: dev.events.clone(),
            slot: Arc::clone(&slot),
        };
        match thread::Builder::new()
            .name("wp-audio-render".to_owned())
            .spawn(move || render_main(ctx))
        {
            Ok(handle) => {
                self.stream = Some(handle);
                Ok(())
            }
            Err(e) => {
                dev.reset_stream();
                match lock(&slot).take() {
                    Some(r) => fail(r, format!("cannot start the audio thread: {e}")),
                    // Unreachable: the thread never ran. Should it happen,
                    // the engine treats a panic like a lost renderer.
                    None => panic!("audio thread failed to start and lost the renderer"),
                }
            }
        }
    }

    fn stop(&mut self) -> Option<Renderer> {
        let handle = self.stream.take()?;
        if let Some(dev) = self.dev.as_ref() {
            dev.stop_event.set();
        }
        // The thread lets the queued audio play out (at most one buffer),
        // then returns the renderer. Err = it panicked: the renderer is lost.
        let renderer = handle.join().ok().flatten();
        if let Some(dev) = self.dev.as_ref() {
            dev.reset_stream();
        }
        renderer
    }

    fn close(&mut self) {
        if self.stream.is_some() {
            drop(self.stop());
        }
        if let Some(dev) = self.dev.take() {
            dev.close();
        }
    }
}

impl Drop for WasapiOutput {
    fn drop(&mut self) {
        self.close();
        self.priority = None;
        // Leave the apartment last, after every COM object is released.
        self.com = None;
    }
}

// ---------------------------------------------------------------------------
// Small Win32 helpers
// ---------------------------------------------------------------------------

fn hex(hr: HRESULT) -> String {
    format!("0x{:08X}", hr.0 as u32)
}

/// "what: system message (0x…)" for the user.
fn describe(what: &str, e: &windows::core::Error) -> String {
    if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
        return "the audio device was removed or disabled".to_owned();
    }
    let msg = e.message();
    let msg = msg.trim();
    if msg.is_empty() {
        format!("{what} ({})", hex(e.code()))
    } else {
        format!("{what}: {msg} ({})", hex(e.code()))
    }
}

/// COM (multithreaded apartment) on the current thread, left on drop when
/// it was entered here.
struct ComApartment {
    thread: ThreadId,
    entered: bool,
}

impl ComApartment {
    fn enter() -> Result<ComApartment, HRESULT> {
        // SAFETY: no reserved pointer; balanced in Drop on this thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() || hr == RPC_E_CHANGED_MODE {
            // RPC_E_CHANGED_MODE: an STA thread; WASAPI works there too,
            // and that initialisation is not ours to undo.
            Ok(ComApartment {
                thread: thread::current().id(),
                entered: hr.is_ok(),
            })
        } else {
            Err(hr)
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        // Leaving COM from another thread would unbalance both threads;
        // the engine always drops the backend on its own thread.
        if self.entered && thread::current().id() == self.thread {
            // SAFETY: balances the successful CoInitializeEx on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// The calling thread raised to above-normal priority; the previous
/// priority is restored on drop (on the same thread).
struct ThreadPriority {
    thread: ThreadId,
    previous: i32,
}

impl ThreadPriority {
    /// `None` if the thread already runs above normal or the call failed.
    fn raise() -> Option<ThreadPriority> {
        /// `THREAD_PRIORITY_ERROR_RETURN`.
        const ERROR: i32 = i32::MAX;
        // SAFETY: the pseudo handle of the calling thread is always valid.
        let previous = unsafe { GetThreadPriority(GetCurrentThread()) };
        if previous == ERROR || previous >= THREAD_PRIORITY_ABOVE_NORMAL.0 {
            return None;
        }
        // SAFETY: as above.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) }.ok()?;
        Some(ThreadPriority {
            thread: thread::current().id(),
            previous,
        })
    }
}

impl Drop for ThreadPriority {
    fn drop(&mut self) {
        if thread::current().id() == self.thread {
            // SAFETY: the pseudo handle of the calling thread.
            let _ =
                unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY(self.previous)) };
        }
    }
}

/// A Win32 event, closed on drop.
struct Event(HANDLE);

// SAFETY: an event handle is a process-wide kernel object reference; any
// thread may set, reset or wait on it.
unsafe impl Send for Event {}
// SAFETY: as above; the handle value is never changed after creation.
unsafe impl Sync for Event {}

impl Event {
    /// An unsignalled event (auto-reset unless `manual`).
    fn new(manual: bool) -> windows::core::Result<Event> {
        // SAFETY: no security attributes, no name.
        unsafe { CreateEventW(None, manual, false, PCWSTR::null()) }.map(Event)
    }

    fn set(&self) {
        // SAFETY: a valid event handle owned by self.
        let _ = unsafe { SetEvent(self.0) };
    }

    fn reset(&self) {
        // SAFETY: a valid event handle owned by self.
        let _ = unsafe { ResetEvent(self.0) };
    }

    /// Waits up to `ms` milliseconds; true if signalled.
    fn wait(&self, ms: u32) -> bool {
        // SAFETY: a valid event handle owned by self.
        unsafe { WaitForSingleObject(self.0, ms) == WAIT_OBJECT_0 }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by self and closed exactly once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Memory from `CoTaskMemAlloc` (a mix format), freed on drop.
struct CoTaskMem<T>(*mut T);

impl<T> Drop for CoTaskMem<T> {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a COM allocation and is freed once.
        unsafe { CoTaskMemFree(Some(self.0 as *const _)) };
    }
}

// ---------------------------------------------------------------------------
// Device-change notifications
// ---------------------------------------------------------------------------

/// Receives endpoint notifications on a COM thread and forwards the ones
/// that matter to the engine (lock-free).
#[implement(IMMNotificationClient)]
struct Notifier {
    events: DeviceEvents,
    /// Endpoint id of the open device (no terminating NUL).
    device_id: Vec<u16>,
}

impl Notifier {
    fn is_ours(&self, id: &PCWSTR) -> bool {
        // SAFETY: COM passes a valid NUL-terminated string (or null, which
        // is checked first) that lives for the duration of the callback.
        !id.is_null() && unsafe { id.as_wide() } == self.device_id.as_slice()
    }
}

impl IMMNotificationClient_Impl for Notifier_Impl {
    fn OnDeviceStateChanged(&self, id: &PCWSTR, state: DEVICE_STATE) -> windows::core::Result<()> {
        // The open device was disabled or unplugged: reopen on whatever the
        // default is now (the engine reports an error if there is none).
        if state != DEVICE_STATE_ACTIVE && self.is_ours(id) {
            self.events.default_device_changed();
        }
        Ok(())
    }

    fn OnDeviceAdded(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        id: &PCWSTR,
    ) -> windows::core::Result<()> {
        // The device is opened for the console role; the multimedia and
        // communications roles report separately. A null id means there is
        // no output device any more.
        if flow == eRender && role == eConsole && !self.is_ours(id) {
            self.events.default_device_changed();
        }
        Ok(())
    }

    fn OnPropertyValueChanged(
        &self,
        _id: &PCWSTR,
        _key: &PROPERTYKEY,
    ) -> windows::core::Result<()> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The open device
// ---------------------------------------------------------------------------

struct Device {
    enumerator: IMMDeviceEnumerator,
    /// Registered with `enumerator` (None if registration failed).
    notifier: Option<IMMNotificationClient>,
    client: IAudioClient,
    render: IAudioRenderClient,
    /// Of a stream that has not started.
    timing: Timing,
    /// Signalled by the audio engine once per device period.
    audio_event: Arc<Event>,
    /// Manual-reset: asks the render thread to finish.
    stop_event: Arc<Event>,
    buffer_frames: u32,
    rate: u32,
    events: DeviceEvents,
}

/// What the mix format says about the stream to open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MixInfo {
    rate: u32,
    channels: u16,
    float32: bool,
}

/// Reads the interesting parts of a (possibly extensible) mix format.
///
/// # Safety
///
/// `p` must point to a valid `WAVEFORMATEX` followed by `cbSize` bytes.
unsafe fn mix_info(p: *const WAVEFORMATEX) -> MixInfo {
    // SAFETY: valid per the caller; the struct is packed, so read unaligned.
    let wf = unsafe { std::ptr::read_unaligned(p) };
    let tag = wf.wFormatTag;
    let float = if tag == WAVE_FORMAT_EXTENSIBLE && wf.cbSize >= EXTENSIBLE_EXTRA {
        // SAFETY: cbSize says the extensible part is present.
        let ext = unsafe { std::ptr::read_unaligned(p.cast::<WAVEFORMATEXTENSIBLE>()) };
        let sub = ext.SubFormat;
        sub == SUBTYPE_IEEE_FLOAT
    } else {
        tag == WAVE_FORMAT_IEEE_FLOAT
    };
    MixInfo {
        rate: wf.nSamplesPerSec,
        channels: wf.nChannels,
        float32: float && wf.wBitsPerSample == 32,
    }
}

/// 32-bit float stereo at `rate`.
fn float_stereo(rate: u32) -> WAVEFORMATEXTENSIBLE {
    let block = (OUT_CHANNELS * std::mem::size_of::<f32>()) as u16;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE,
            nChannels: OUT_CHANNELS as u16,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate.saturating_mul(u32::from(block)),
            nBlockAlign: block,
            wBitsPerSample: 32,
            cbSize: EXTENSIBLE_EXTRA,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: 32,
        },
        dwChannelMask: STEREO_MASK,
        SubFormat: SUBTYPE_IEEE_FLOAT,
    }
}

impl Device {
    fn open(events: DeviceEvents) -> Result<Device, OutputError> {
        fn err(what: &'static str) -> impl Fn(windows::core::Error) -> OutputError {
            move |e| OutputError::new(describe(what, &e))
        }
        // SAFETY (whole block): plain COM calls on objects created here; the
        // out-pointers and the format pointer refer to live locals, and the
        // COM-allocated id and mix format are freed exactly once.
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(err("cannot list audio devices"))?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(err("no audio output device"))?;
            let device_id = match device.GetId() {
                Ok(p) => {
                    let id = p.as_wide().to_vec();
                    CoTaskMemFree(Some(p.0 as *const _));
                    id
                }
                Err(_) => Vec::new(),
            };
            let client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(err("cannot open the audio device"))?;
            let mix = CoTaskMem(
                client
                    .GetMixFormat()
                    .map_err(err("cannot read the audio device format"))?,
            );
            if mix.0.is_null() {
                return Err(OutputError::new("cannot read the audio device format"));
            }
            let info = mix_info(mix.0);
            if info.rate == 0 {
                return Err(OutputError::new("the audio device reports no sample rate"));
            }
            // Float stereo mix: use it exactly as given (its own channel
            // mask). Anything else: float stereo, converted by the system.
            let mut format = float_stereo(info.rate);
            let mut flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
            if info.float32 && usize::from(info.channels) == OUT_CHANNELS {
                let wf = std::ptr::read_unaligned(mix.0);
                if wf.wFormatTag == WAVE_FORMAT_EXTENSIBLE && wf.cbSize >= EXTENSIBLE_EXTRA {
                    format = std::ptr::read_unaligned(mix.0.cast::<WAVEFORMATEXTENSIBLE>());
                    format.Format.cbSize = EXTENSIBLE_EXTRA;
                } else {
                    format.Format = wf;
                    format.Format.cbSize = 0;
                }
            } else {
                flags |=
                    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            }
            drop(mix);
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    flags,
                    BUFFER_HNS,
                    0,
                    (&raw const format).cast::<WAVEFORMATEX>(),
                    None,
                )
                .map_err(err("cannot open the audio stream"))?;
            let audio_event = Event::new(false).map_err(err("cannot create an event"))?;
            let stop_event = Event::new(true).map_err(err("cannot create an event"))?;
            client
                .SetEventHandle(audio_event.0)
                .map_err(err("cannot open the audio stream"))?;
            let buffer_frames = client
                .GetBufferSize()
                .map_err(err("cannot open the audio stream"))?;
            if buffer_frames == 0 {
                return Err(OutputError::new("the audio device has no buffer"));
            }
            let render: IAudioRenderClient = client
                .GetService()
                .map_err(err("cannot open the audio stream"))?;
            let timing = Timing::new(&client, info.rate);
            // Following the default device is best effort: without it the
            // stream still plays (and reports a lost device).
            let notifier: IMMNotificationClient = Notifier {
                events: events.clone(),
                device_id,
            }
            .into();
            let notifier = enumerator
                .RegisterEndpointNotificationCallback(&notifier)
                .is_ok()
                .then_some(notifier);
            Ok(Device {
                enumerator,
                notifier,
                client,
                render,
                timing,
                audio_event: Arc::new(audio_event),
                stop_event: Arc::new(stop_event),
                buffer_frames,
                rate: info.rate,
                events,
            })
        }
    }

    /// Stops the stream and drops whatever is queued (after the render
    /// thread has finished).
    fn reset_stream(&self) {
        // SAFETY: plain COM calls on an initialised client; errors (a lost
        // device) leave nothing to undo.
        unsafe {
            let _ = self.client.Stop();
            let _ = self.client.Reset();
        }
    }

    fn close(self) {
        if let Some(n) = self.notifier.as_ref() {
            // Waits for callbacks in progress; they never block.
            // SAFETY: the same client that was registered on this
            // enumerator.
            let _ = unsafe { self.enumerator.UnregisterEndpointNotificationCallback(n) };
        }
        self.reset_stream();
        // Everything else is released by dropping self.
    }
}

// ---------------------------------------------------------------------------
// The render thread
// ---------------------------------------------------------------------------

/// What the render thread needs; the device keeps its own references.
struct RenderCtx {
    client: IAudioClient,
    render: IAudioRenderClient,
    audio_event: Arc<Event>,
    stop_event: Arc<Event>,
    buffer_frames: u32,
    rate: u32,
    timing: Timing,
    events: DeviceEvents,
    /// The renderer, taken by the thread when it starts (and by `start`
    /// again if the thread cannot be created).
    slot: Arc<Mutex<Option<Renderer>>>,
}

// SAFETY: the audio client and render client were created in the
// multithreaded apartment and WASAPI objects are free-threaded; the render
// thread joins the MTA before using them, and `stop` joins the thread
// before the device releases them.
unsafe impl Send for RenderCtx {}

/// MMCSS registration of the current thread, reverted on drop.
struct Mmcss(HANDLE);

impl Mmcss {
    fn register(task: PCWSTR) -> Option<Mmcss> {
        let mut index = 0u32;
        // SAFETY: `task` is a static NUL-terminated string; `index` is a
        // live local.
        unsafe { AvSetMmThreadCharacteristicsW(task, &mut index) }
            .ok()
            .filter(|h| !h.is_invalid())
            .map(Mmcss)
    }
}

impl Drop for Mmcss {
    fn drop(&mut self) {
        // SAFETY: the handle from AvSetMmThreadCharacteristicsW, on the
        // same thread.
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}

/// How the render loop ended.
enum Ended {
    /// `stop` asked: play out what is queued.
    Stopped,
    /// The stream failed (already reported); wait for `stop`.
    Failed,
    /// `render` panicked: the renderer is unusable.
    Panicked,
}

fn render_main(ctx: RenderCtx) -> Option<Renderer> {
    let com = ComApartment::enter();
    // Everything that holds COM objects (`ctx`) is released inside, before
    // the thread leaves the apartment.
    let renderer = render_with(ctx, com.as_ref().err().copied());
    drop(com);
    renderer
}

fn render_with(mut ctx: RenderCtx, com_error: Option<HRESULT>) -> Option<Renderer> {
    let mut renderer = lock(&ctx.slot).take()?;
    let mmcss = Mmcss::register(w!("Audio"));
    // Only used if the device buffer is not aligned for f32 (never seen).
    let mut scratch = Vec::with_capacity(ctx.buffer_frames as usize * OUT_CHANNELS);

    let ended = match com_error {
        None => render_loop(&mut ctx, &mut renderer, &mut scratch),
        Some(hr) => {
            ctx.events
                .device_lost(&format!("cannot initialise COM for audio ({})", hex(hr)));
            Ended::Failed
        }
    };
    match ended {
        Ended::Stopped => drain(&ctx),
        Ended::Failed => {
            ctx.stop_event.wait(INFINITE);
        }
        Ended::Panicked => {
            ctx.events.device_lost("audio output error");
            ctx.stop_event.wait(INFINITE);
        }
    }
    drop(mmcss);
    match ended {
        // Its state may be inconsistent; the engine rebuilds it.
        Ended::Panicked => None,
        _ => Some(renderer),
    }
}

fn render_loop(ctx: &mut RenderCtx, renderer: &mut Renderer, scratch: &mut Vec<f32>) -> Ended {
    let handles = [ctx.stop_event.0, ctx.audio_event.0];
    let stop = WAIT_OBJECT_0;
    let audio = WAIT_EVENT(WAIT_OBJECT_0.0 + 1);
    loop {
        // SAFETY: both handles are valid events kept alive by `ctx`.
        let w = unsafe { WaitForMultipleObjects(&handles, false, DEVICE_TIMEOUT_MS) };
        if w == stop {
            return Ended::Stopped;
        }
        if w == WAIT_TIMEOUT {
            ctx.events
                .device_lost("the audio device stopped responding");
            return Ended::Failed;
        }
        if w != audio {
            ctx.events.device_lost("audio output error (wait failed)");
            return Ended::Failed;
        }
        let queued = match catch_unwind(AssertUnwindSafe(|| {
            fill(
                &ctx.client,
                &ctx.render,
                ctx.buffer_frames,
                &mut ctx.timing,
                renderer,
                scratch,
            )
        })) {
            Ok(Ok(q)) => q,
            Ok(Err(e)) => {
                ctx.events.device_lost(&describe("audio output error", &e));
                return Ended::Failed;
            }
            Err(_) => return Ended::Panicked,
        };
        // Coalesce wakeups: sleep until only HEADROOM_MS is left queued.
        let queued_ms = u64::from(queued) * 1000 / u64::from(ctx.rate.max(1));
        let sleep = queued_ms.saturating_sub(HEADROOM_MS);
        if sleep > 0 && ctx.stop_event.wait(sleep as u32) {
            return Ended::Stopped;
        }
    }
}

/// Knows how far a stream's writes are ahead of the speakers.
#[derive(Clone)]
struct Timing {
    /// The stream's clock and its frequency, if the system has one.
    clock: Option<(IAudioClock, u64)>,
    /// `GetStreamLatency`.
    latency: Duration,
    rate: u32,
    /// Frames written since the stream was reset. (The clock counts from
    /// there too.)
    written: u64,
}

impl Timing {
    /// For a client that has just been initialised.
    fn new(client: &IAudioClient, rate: u32) -> Timing {
        // SAFETY: plain COM calls on an initialised client.
        unsafe {
            let clock = client.GetService::<IAudioClock>().ok();
            let clock = clock.and_then(|c| match c.GetFrequency() {
                Ok(f) if f > 0 => Some((c, f)),
                _ => None,
            });
            let latency = client.GetStreamLatency().unwrap_or(0); // 100-ns units
            Timing {
                clock,
                latency: Duration::from_nanos(u64::try_from(latency).unwrap_or(0) * 100),
                rate,
                written: 0,
            }
        }
    }

    /// How long until the next frame written is heard, with `padding`
    /// frames queued in the buffer.
    fn ahead(&self, padding: u32) -> Duration {
        let played = self.clock.as_ref().and_then(|(clock, frequency)| {
            let mut position = 0u64;
            // SAFETY: the out-pointer is a live local; the second one is
            // optional.
            unsafe { clock.GetPosition(&mut position, None) }.ok()?;
            Some(position as f64 / *frequency as f64)
        });
        ahead_of(self.written, self.rate, played, padding, self.latency)
    }
}

/// The time from `played` seconds (the clock) to the frame after `written`.
/// The clock is believed as long as it has started and is not ahead of what
/// has left the buffer (one 10 ms device period of tolerance) or a second
/// behind it; otherwise it is the time the queued frames take, plus `latency`.
fn ahead_of(
    written: u64,
    rate: u32,
    played: Option<f64>,
    padding: u32,
    latency: Duration,
) -> Duration {
    let rate = f64::from(rate.max(1));
    let queued = f64::from(padding) / rate;
    let by_clock = played
        .filter(|_| written > 0)
        .map(|p| written as f64 / rate - p);
    match by_clock {
        Some(a) if (queued - 0.01..=queued + 1.0).contains(&a) => {
            Duration::from_secs_f64(a.max(0.0))
        }
        _ => Duration::from_secs_f64(queued) + latency.min(Duration::from_secs(1)),
    }
}

/// Tops the device buffer up with `renderer`. Returns the frames queued in
/// the device afterwards.
fn fill(
    client: &IAudioClient,
    render: &IAudioRenderClient,
    buffer_frames: u32,
    timing: &mut Timing,
    renderer: &mut Renderer,
    scratch: &mut Vec<f32>,
) -> windows::core::Result<u32> {
    // SAFETY: plain COM call on an initialised client.
    let padding = unsafe { client.GetCurrentPadding() }?;
    let avail = buffer_frames.saturating_sub(padding);
    if avail == 0 {
        return Ok(padding);
    }
    if renderer.wants_ahead() {
        renderer.set_ahead(timing.ahead(padding));
    }
    timing.written += u64::from(avail);
    // SAFETY: `avail` frames fit in the buffer (size minus padding).
    let p = unsafe { render.GetBuffer(avail) }?;
    let samples = avail as usize * OUT_CHANNELS;
    if p.is_null() {
        // SAFETY: releases the buffer obtained above, as silence.
        unsafe { render.ReleaseBuffer(avail, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) }?;
        return Ok(padding + avail);
    }
    if p.align_offset(std::mem::align_of::<f32>()) == 0 {
        // SAFETY: GetBuffer returned room for `avail` frames of the stream
        // format (2 x f32 each), suitably aligned (checked), exclusively ours
        // until ReleaseBuffer.
        let out = unsafe { std::slice::from_raw_parts_mut(p.cast::<f32>(), samples) };
        renderer.render(out);
    } else {
        if scratch.len() < samples {
            scratch.resize(samples, 0.0);
        }
        renderer.render(&mut scratch[..samples]);
        // SAFETY: `p` is valid for `samples * 4` bytes (see above); a byte
        // copy needs no alignment; the regions are distinct.
        unsafe {
            std::ptr::copy_nonoverlapping(
                scratch.as_ptr().cast::<u8>(),
                p,
                samples * std::mem::size_of::<f32>(),
            );
        }
    }
    // SAFETY: releases exactly the frames obtained from GetBuffer.
    unsafe { render.ReleaseBuffer(avail, 0) }?;
    Ok(padding + avail)
}

/// Lets the queued audio play out (the engine's fade-out, the end of the
/// last track) before the stream is stopped: at most one buffer plus some
/// slack.
fn drain(ctx: &RenderCtx) {
    let rate = u64::from(ctx.rate.max(1));
    let limit = u64::from(ctx.buffer_frames) * 1000 / rate + DRAIN_SLACK_MS;
    let deadline = Instant::now() + Duration::from_millis(limit);
    loop {
        // SAFETY: plain COM call on an initialised client.
        let Ok(padding) = (unsafe { ctx.client.GetCurrentPadding() }) else {
            return;
        };
        if padding == 0 {
            return;
        }
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        let left = (deadline - now).as_millis() as u64;
        let ms = (u64::from(padding) * 1000)
            .div_ceil(rate)
            .clamp(1, left.max(1));
        // The event fires every device period; a timeout is fine too.
        ctx.audio_event.wait(ms as u32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{
        AudioEngine, Callbacks, EngineEvent, EngineOptions, EngineTrack, PlayState,
    };
    use std::sync::mpsc;

    #[test]
    fn float_stereo_format_is_consistent() {
        let f = float_stereo(48_000);
        let wf = f.Format;
        assert_eq!({ wf.wFormatTag }, WAVE_FORMAT_EXTENSIBLE);
        assert_eq!({ wf.nChannels }, 2);
        assert_eq!({ wf.nSamplesPerSec }, 48_000);
        assert_eq!({ wf.nBlockAlign }, 8);
        assert_eq!({ wf.nAvgBytesPerSec }, 384_000);
        assert_eq!({ wf.wBitsPerSample }, 32);
        assert_eq!({ wf.cbSize }, 22);
        assert_eq!({ f.dwChannelMask }, STEREO_MASK);
        assert_eq!({ f.SubFormat }, SUBTYPE_IEEE_FLOAT);
        // SAFETY: the union member written by float_stereo.
        assert_eq!(unsafe { f.Samples.wValidBitsPerSample }, 32);
    }

    #[test]
    fn mix_info_reads_plain_and_extensible_formats() {
        let ext = float_stereo(44_100);
        // SAFETY: a complete WAVEFORMATEXTENSIBLE.
        let i = unsafe { mix_info((&raw const ext).cast()) };
        assert_eq!(
            i,
            MixInfo {
                rate: 44_100,
                channels: 2,
                float32: true
            }
        );

        let mut pcm = ext;
        pcm.SubFormat = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
        pcm.Format.nChannels = 6;
        pcm.Format.wBitsPerSample = 24;
        // SAFETY: as above.
        let i = unsafe { mix_info((&raw const pcm).cast()) };
        assert_eq!(i.channels, 6);
        assert!(!i.float32);

        let plain = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
            nChannels: 2,
            nSamplesPerSec: 96_000,
            nAvgBytesPerSec: 768_000,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        // SAFETY: a complete WAVEFORMATEX with no extra bytes.
        let i = unsafe { mix_info(&plain) };
        assert_eq!(i.rate, 96_000);
        assert!(i.float32);

        // An extensible tag with a short cbSize is not trusted.
        let mut short = plain;
        short.wFormatTag = WAVE_FORMAT_EXTENSIBLE;
        // SAFETY: as above.
        assert!(!unsafe { mix_info(&short) }.float32);
    }

    #[test]
    fn the_clock_tells_how_far_ahead_the_writes_are() {
        let ms = Duration::from_millis;
        let near = |a: Duration, b: Duration| a.abs_diff(b) < Duration::from_micros(10);
        // 1 s written, 50 ms of it queued, 30 ms more on the way.
        let a = ahead_of(48_000, 48_000, Some(0.92), 2400, ms(10));
        assert!(near(a, ms(80)), "{a:?}");
        // No clock, one that stands still, one ahead of the buffer.
        for clock in [None, Some(-5.0), Some(7.0), Some(f64::NAN)] {
            let a = ahead_of(48_000, 48_000, clock, 2400, ms(10));
            assert!(near(a, ms(60)), "{clock:?}: {a:?}");
        }
        // Before the start.
        assert_eq!(ahead_of(0, 48_000, Some(0.0), 0, ms(10)), ms(10));
    }

    /// Counts opens and keeps the latest `DeviceEvents`; no device.
    struct ProbeOutput {
        opens: Arc<std::sync::atomic::AtomicU32>,
        events: Arc<Mutex<Option<DeviceEvents>>>,
        parked: Option<Renderer>,
    }

    impl Output for ProbeOutput {
        fn open(&mut self, events: DeviceEvents) -> Result<u32, OutputError> {
            *lock(&self.events) = Some(events);
            self.opens.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(48_000)
        }
        fn start(&mut self, renderer: Renderer) -> Result<(), StartError> {
            self.parked = Some(renderer);
            Ok(())
        }
        fn stop(&mut self) -> Option<Renderer> {
            self.parked.take()
        }
        fn close(&mut self) {}
    }

    /// The notification client asks for a reopen only when the console
    /// default render device really changes (or ours stops being active).
    #[test]
    fn notifier_reports_default_device_changes() {
        use std::sync::atomic::{AtomicU32, Ordering};
        use windows::Win32::Media::Audio::{eCapture, eMultimedia, DEVICE_STATE_UNPLUGGED};

        let opens = Arc::new(AtomicU32::new(0));
        let events = Arc::new(Mutex::new(None));
        let probe = ProbeOutput {
            opens: Arc::clone(&opens),
            events: Arc::clone(&events),
            parked: None,
        };
        let engine =
            AudioEngine::new(Callbacks::default(), EngineOptions::device(Box::new(probe))).unwrap();
        let wait_opens = |n: u32| {
            let t = Instant::now();
            while opens.load(Ordering::SeqCst) < n && t.elapsed() < Duration::from_secs(5) {
                thread::sleep(Duration::from_millis(5));
            }
            opens.load(Ordering::SeqCst)
        };
        assert_eq!(wait_opens(1), 1);
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let ours = wide("{0.0.0.00000000}.{aaaa}");
        let other = wide("{0.0.0.00000000}.{bbbb}");
        let notifier = |id: &[u16]| -> IMMNotificationClient {
            Notifier {
                events: lock(&events).clone().unwrap(),
                device_id: id[..id.len() - 1].to_vec(),
            }
            .into()
        };

        let n = notifier(&ours);
        // SAFETY: NUL-terminated strings that outlive the calls.
        unsafe {
            n.OnDefaultDeviceChanged(eRender, eConsole, PCWSTR(ours.as_ptr()))
                .unwrap();
            n.OnDefaultDeviceChanged(eRender, eMultimedia, PCWSTR(other.as_ptr()))
                .unwrap();
            n.OnDefaultDeviceChanged(eCapture, eConsole, PCWSTR(other.as_ptr()))
                .unwrap();
            n.OnDeviceStateChanged(PCWSTR(other.as_ptr()), DEVICE_STATE_UNPLUGGED)
                .unwrap();
            n.OnDeviceAdded(PCWSTR(other.as_ptr())).unwrap();
            n.OnDeviceRemoved(PCWSTR(other.as_ptr())).unwrap();
        }
        thread::sleep(Duration::from_millis(100));
        assert_eq!(
            opens.load(Ordering::SeqCst),
            1,
            "no reopen for other roles or devices"
        );

        // SAFETY: as above.
        unsafe { n.OnDefaultDeviceChanged(eRender, eConsole, PCWSTR(other.as_ptr())) }.unwrap();
        assert_eq!(wait_opens(2), 2, "a new console default reopens");

        // Our device unplugged: reopen on the current default.
        let n = notifier(&other);
        // SAFETY: as above.
        unsafe { n.OnDeviceStateChanged(PCWSTR(other.as_ptr()), DEVICE_STATE_UNPLUGGED) }.unwrap();
        assert_eq!(wait_opens(3), 3);

        // No default device left (null id): reopen (which reports the
        // error when it fails).
        let n = notifier(&other);
        // SAFETY: a null string is allowed by the interface.
        unsafe { n.OnDefaultDeviceChanged(eRender, eConsole, PCWSTR::null()) }.unwrap();
        assert_eq!(wait_opens(4), 4);
        drop(engine);
    }

    /// The decode thread runs above normal priority while the backend
    /// lives (as in the C++ engine) and gets its old priority back.
    #[test]
    fn decode_thread_priority_is_raised_and_restored() {
        thread::spawn(|| {
            // SAFETY: the pseudo handle of the calling thread.
            let now = || unsafe { GetThreadPriority(GetCurrentThread()) };
            let before = now();
            let p = ThreadPriority::raise().expect("raise");
            assert_eq!(now(), THREAD_PRIORITY_ABOVE_NORMAL.0);
            assert!(ThreadPriority::raise().is_none(), "already raised");
            drop(p);
            assert_eq!(now(), before);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn new_output_is_closed_and_drops_cleanly() {
        let o = WasapiOutput::default();
        assert!(format!("{o:?}").contains("open: false"));
        drop(o); // no COM was entered: nothing to undo
    }

    fn write_wav(path: &std::path::Path, rate: u32, frames: u32) {
        let mut data = Vec::with_capacity(frames as usize * 4);
        for i in 0..frames {
            let s =
                ((i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 8000.0) as i16;
            data.extend_from_slice(&s.to_le_bytes());
            data.extend_from_slice(&s.to_le_bytes());
        }
        let mut f = Vec::new();
        f.extend_from_slice(b"RIFF");
        f.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        f.extend_from_slice(b"WAVEfmt ");
        f.extend_from_slice(&16u32.to_le_bytes());
        f.extend_from_slice(&1u16.to_le_bytes());
        f.extend_from_slice(&2u16.to_le_bytes());
        f.extend_from_slice(&rate.to_le_bytes());
        f.extend_from_slice(&(rate * 4).to_le_bytes());
        f.extend_from_slice(&4u16.to_le_bytes());
        f.extend_from_slice(&16u16.to_le_bytes());
        f.extend_from_slice(b"data");
        f.extend_from_slice(&(data.len() as u32).to_le_bytes());
        f.extend_from_slice(&data);
        std::fs::write(path, f).unwrap();
    }

    /// Real device test: plays two short files gaplessly, pauses and
    /// resumes. Needs an audio output device, so it is ignored by default:
    /// `cargo test --target x86_64-pc-windows-gnu -p wp-audio -- --ignored
    /// wasapi::` (under Wine, with a PulseAudio null sink).
    #[test]
    #[ignore = "needs an audio output device"]
    fn plays_pauses_and_finishes_on_the_default_device() {
        let dir = std::env::temp_dir().join(format!("wp-wasapi-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("一 first.wav");
        let b = dir.join("二 second.wav");
        write_wav(&a, 44_100, 44_100 / 2);
        write_wav(&b, 48_000, 48_000 / 2);
        let next = b.to_str().unwrap().to_owned();
        let (tx, rx) = mpsc::channel();
        let cb = Callbacks::new(
            move |id| (id == 1).then(|| EngineTrack::new(2, next.clone())),
            move |e| {
                let _ = tx.send(e);
            },
        );
        let engine =
            AudioEngine::new(cb, EngineOptions::device(Box::new(WasapiOutput::new()))).unwrap();
        assert!(engine.output_sample_rate() >= 8000);
        let t0 = Instant::now();
        engine.play(EngineTrack::new(1, a.to_str().unwrap()), 0.0);
        let mut started = Vec::new();
        let mut paused = false;
        loop {
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(EngineEvent::TrackStarted { id }) => {
                    started.push(id);
                    if id == 1 && !paused {
                        thread::sleep(Duration::from_millis(150));
                        engine.pause();
                        assert_eq!(engine.state(), PlayState::Paused);
                        let p = engine.position();
                        thread::sleep(Duration::from_millis(300));
                        assert!(
                            (engine.position() - p).abs() < 0.02,
                            "position moves while paused"
                        );
                        engine.resume();
                        paused = true;
                    }
                }
                Ok(EngineEvent::PlaybackFinished) => break,
                Ok(EngineEvent::TrackFailed { message, .. }) => panic!("track failed: {message}"),
                Ok(EngineEvent::DeviceError { message, .. }) => panic!("device error: {message}"),
                Ok(_) => {}
                Err(_) => panic!("no event for 5 s"),
            }
        }
        let wall = t0.elapsed().as_secs_f64();
        assert_eq!(started, vec![1, 2]);
        // 1 s of audio plus a 0.3 s pause, in real time.
        assert!(wall > 1.1 && wall < 3.0, "played in {wall:.2} s");
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn handle_count() -> u32 {
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
        let mut n = 0;
        // SAFETY: the current-process pseudo handle and a live out-pointer.
        unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut n) }.unwrap();
        n
    }

    /// Real device test: many pause / resume cycles (each one stops the
    /// stream and starts a new render thread) and a reopen leak nothing.
    #[test]
    #[ignore = "needs an audio output device"]
    fn pause_resume_cycles_leak_nothing() {
        let dir = std::env::temp_dir().join(format!("wp-wasapi-leak-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("loop.wav");
        write_wav(&a, 48_000, 48_000 * 8);
        let engine = AudioEngine::new(
            Callbacks::default(),
            EngineOptions::device(Box::new(WasapiOutput::new())),
        )
        .unwrap();
        let cycle = |n: usize| {
            for _ in 0..n {
                engine.pause();
                thread::sleep(Duration::from_millis(40));
                engine.resume();
                thread::sleep(Duration::from_millis(40));
            }
        };
        engine.play(EngineTrack::new(1, a.to_str().unwrap()), 0.0);
        cycle(3); // warm up (lazy system allocations)
        thread::sleep(Duration::from_millis(300));
        let before = handle_count();
        cycle(20);
        thread::sleep(Duration::from_millis(300));
        let after = handle_count();
        assert_eq!(engine.state(), PlayState::Playing);
        assert!(after <= before + 2, "handles {before} -> {after}");
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
