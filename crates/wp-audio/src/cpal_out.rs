//! The cpal output backend (everything but Windows): one stream of stereo
//! frames on the system default device, through ALSA on Linux and CoreAudio
//! on macOS.
//!
//! Implements [`Output`] (see `output.rs` for the threading contract):
//!
//! * **Device and rate.** [`Output::open`] asks cpal for the default output
//!   device and its default configuration and returns that rate. On Linux
//!   the device is the ALSA `default` PCM, which a desktop routes to its
//!   sound server (PipeWire or PulseAudio, through their ALSA plugins), and
//!   the server moves the stream itself when the user picks another output.
//!   A hardware PCM reports its own rate. A sound-server PCM accepts any
//!   rate, and then cpal's choice is 48 kHz (the PipeWire default); a
//!   server that mixes at another rate resamples.
//! * **Format.** 32-bit float stereo when the device takes it; then the
//!   engine renders straight into the device buffer. Any other sample
//!   format (16-bit on plain hardware) or channel count is converted in the
//!   callback from a buffer allocated when the stream starts: stereo goes to
//!   the first two channels of a wider device and is averaged for a mono one.
//! * **Buffer.** It asks for 50 ms periods; cpal queues two of them (100 ms,
//!   the WASAPI backend's buffer), so the audio thread wakes about 20 times
//!   a second. The PulseAudio ALSA plugin wants three periods in a buffer
//!   and makes them 33 ms. A device that refuses the size picks its own.
//! * **Paused or stopped means no stream.** `open` only reads the device's
//!   configuration. [`Output::start`] opens the PCM and [`Output::stop`]
//!   closes it, so a paused player holds no stream on the sound server and
//!   the device can sleep. Before closing, `stop` lets the audio already
//!   queued play out (the engine's fade-out, the end of the last track):
//!   the callback writes silence from then on and reports how much audio was
//!   still ahead of it, and `stop` waits that long.
//! * **Audio thread.** cpal owns it. The callback takes the renderer from a
//!   mutex with `try_lock` (it is only ever contended by `stop` taking the
//!   renderer back, and then silence is the right output), calls
//!   [`Renderer::render`] and converts. It never blocks or allocates.
//! * **Latency.** For the bars, the callback passes on when its first frame
//!   will be heard, as cpal reports it ([`Renderer::set_ahead`]).
//! * **Errors.** An underrun is recovered by cpal and ignored. A device
//!   that is gone (unplugged, the sound server stopped) is reported once
//!   with [`DeviceEvents::device_lost`]; the callback then stops rendering
//!   and keeps the renderer for `stop`. Any other stream error is only
//!   fatal when it keeps coming for half a second without the device
//!   asking for audio in between: the PulseAudio ALSA plugin fails a few
//!   calls with an I/O error right after a stream starts (it has no timing
//!   data yet) and then works. The engine reopens the
//!   device; when that fails it pauses and reports the error, and the next
//!   `resume` or `play` tries again, so playback comes back once the device
//!   does. On macOS a stream that CoreAudio moved to a new default device
//!   is reported with [`DeviceEvents::default_device_changed`], so the
//!   engine reopens at the new device's rate. Without a stream nothing
//!   says so: `start` looks whether the default device is still the one
//!   that was opened, starts on the new one if not, and reports the change.

use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, TryLockError};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, ErrorKind, FromSample, OutputCallbackInfo, Sample, SampleFormat, SizedSample,
    StreamConfig, SupportedBufferSize, I24, U24,
};

use crate::output::{lock, DeviceEvents, Output, OutputError, Renderer, StartError};
use crate::resample::OUT_CHANNELS;

/// Requested callback period. The device queues two of them.
const PERIOD_MS: u32 = 50;
/// How long `stop` waits for the callback to notice it, beyond two periods.
const DRAIN_SLACK_MS: u64 = 100;
/// The longest `stop` lets queued audio play out.
const DRAIN_MAX_MS: u64 = 300;
/// How often cpal's ALSA thread looks at the device state when the device
/// is silent (it normally wakes for every period, much earlier).
const POLL_TIMEOUT: Duration = Duration::from_secs(2);
/// A stream error other than a lost device is fatal once errors have kept
/// coming for this long with no data callback in between.
const ERROR_GRACE: Duration = Duration::from_millis(500);
/// Pause after each such error, so that a failing device does not make
/// cpal's loop spin while the grace period runs.
const ERROR_PAUSE: Duration = Duration::from_millis(5);
/// Frames converted per step when the device format is not float stereo.
const SCRATCH_FRAMES: usize = 1024;
/// The largest `f32` below 1.0: full scale for the integer conversions,
/// which map 1.0 one step past the largest integer.
const BELOW_ONE: f32 = 1.0 - f32::EPSILON / 2.0;

/// The cpal output: plays the engine's stream on the system default device.
/// Create it on any thread and hand it to the engine:
///
/// ```no_run
/// use wp_audio::cpal_out::CpalOutput;
/// use wp_audio::engine::{AudioEngine, Callbacks, EngineOptions};
///
/// let engine = AudioEngine::new(
///     Callbacks::default(),
///     EngineOptions::device(Box::new(CpalOutput::new())),
/// )
/// .unwrap();
/// # drop(engine);
/// ```
///
/// Creating it does nothing; the device is opened by the engine.
pub struct CpalOutput {
    dev: Option<Device>,
    stream: Option<Running>,
}

impl CpalOutput {
    /// A closed output. The engine opens the device on its own thread.
    pub fn new() -> Self {
        CpalOutput {
            dev: None,
            stream: None,
        }
    }
}

impl Default for CpalOutput {
    fn default() -> Self {
        CpalOutput::new()
    }
}

impl fmt::Debug for CpalOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let dev = self.dev.as_ref();
        f.debug_struct("CpalOutput")
            .field("open", &dev.is_some())
            .field("rate", &dev.map(|d| d.config.sample_rate))
            .field("channels", &dev.map(|d| d.config.channels))
            .field("format", &dev.map(|d| d.format))
            .field("started", &self.stream.is_some())
            .finish()
    }
}

/// The open device: what `open` learned, used by every `start`.
struct Device {
    device: cpal::Device,
    config: StreamConfig,
    format: SampleFormat,
    events: DeviceEvents,
}

/// A started stream.
struct Running {
    stream: cpal::Stream,
    shared: Arc<Shared>,
    /// Two callback periods: within this time the device calls back again.
    queue: Duration,
}

/// What the audio thread and the decode thread share while started.
struct Shared {
    /// The renderer. The callback borrows it with `try_lock`; `stop` takes
    /// it back.
    slot: Mutex<Option<Renderer>>,
    events: DeviceEvents,
    /// `stop` asked: write silence and report the queued audio.
    draining: AtomicBool,
    /// Set by the first silent callback after `draining`: the audio queued
    /// ahead of it, in nanoseconds, plus one (0 = not seen yet).
    drain_ns: AtomicU64,
    /// When the current run of stream errors began: nanoseconds since
    /// `created`, plus one (0 = the device asked for audio since).
    erring_since: AtomicU64,
    /// When the stream was created.
    created: Instant,
    /// The stream failed and was reported: render no more.
    failed: AtomicBool,
    /// `render` panicked: the renderer is unusable.
    panicked: AtomicBool,
    /// The decode thread, parked in `stop` while it waits for `drain_ns`.
    waiter: Thread,
}

impl Shared {
    /// One callback: runs `render` with the renderer and returns true, or
    /// returns false when the callback must write silence instead (stopping,
    /// failed, or the renderer is being taken back). Never blocks.
    fn with_renderer(&self, info: &OutputCallbackInfo, render: impl FnOnce(&mut Renderer)) -> bool {
        if self.failed.load(Ordering::Relaxed) {
            return false;
        }
        // The device asks for audio: whatever failed before has passed.
        self.erring_since.store(0, Ordering::Relaxed);
        if self.draining.load(Ordering::Acquire) {
            if self.drain_ns.load(Ordering::Relaxed) == 0 {
                // Everything rendered so far is queued ahead of this
                // callback's (silent) buffer and plays within this delay.
                let ns = u64::try_from(ahead(info).as_nanos()).unwrap_or(u64::MAX - 1);
                self.drain_ns.store(ns.saturating_add(1), Ordering::Release);
                self.waiter.unpark();
            }
            return false;
        }
        let mut guard = match self.slot.try_lock() {
            Ok(g) => g,
            // Only `render` runs under this lock and its panics are caught
            // below, so the value is intact.
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => return false,
        };
        let Some(renderer) = guard.as_mut() else {
            return false;
        };
        if renderer.wants_ahead() {
            renderer.set_ahead(ahead(info));
        }
        if catch_unwind(AssertUnwindSafe(|| render(renderer))).is_ok() {
            return true;
        }
        drop(guard);
        self.panicked.store(true, Ordering::SeqCst);
        if !self.failed.swap(true, Ordering::SeqCst) {
            self.events.device_lost("audio output error");
        }
        false
    }

    /// cpal's error callback (on its audio thread, between data callbacks).
    fn on_error(&self, err: &cpal::Error) {
        match err.kind() {
            // An underrun: cpal has already restarted the stream. A refused
            // real-time priority is only a notice.
            ErrorKind::Xrun | ErrorKind::RealtimeDenied => {}
            // CoreAudio moved the stream to the new default device; reopen
            // to learn its rate.
            ErrorKind::DeviceChanged => self.events.default_device_changed(),
            ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated => self.fail(err),
            _ => {
                // Possibly passing (see the module documentation): cpal's
                // loop tries again at once, so wait a little, and give up
                // only when the errors do not stop.
                let now = u64::try_from(self.created.elapsed().as_nanos()).unwrap_or(u64::MAX - 1);
                let since = match self.erring_since.load(Ordering::Relaxed) {
                    0 => {
                        self.erring_since.store(now + 1, Ordering::Relaxed);
                        now
                    }
                    t => t - 1,
                };
                if Duration::from_nanos(now.saturating_sub(since)) >= ERROR_GRACE {
                    self.fail(err);
                }
                thread::sleep(ERROR_PAUSE);
            }
        }
    }

    /// Reports the lost device once; from then on the callback writes
    /// silence and keeps the renderer for `stop`.
    fn fail(&self, err: &cpal::Error) {
        if !self.failed.swap(true, Ordering::SeqCst) {
            self.events.device_lost(&describe(err));
        }
    }
}

/// How long until the first frame of this callback's buffer is heard. ALSA:
/// `snd_pcm_delay`, what is queued in the PCM and, through the PulseAudio
/// and PipeWire plugins, in the server. CoreAudio: the depth of the device
/// buffer, its safety offset and the latency the device reports.
fn ahead(info: &OutputCallbackInfo) -> Duration {
    let t = info.timestamp();
    t.playback.saturating_duration_since(t.callback)
}

/// A stream error for the user.
fn describe(err: &cpal::Error) -> String {
    match err.kind() {
        ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated => {
            "the audio device was removed or disabled".to_owned()
        }
        _ => format!("audio output error: {err}"),
    }
}

fn open_error(what: &str, err: &cpal::Error) -> OutputError {
    OutputError::new(format!("{what}: {err}"))
}

impl Output for CpalOutput {
    fn open(&mut self, events: DeviceEvents) -> Result<u32, OutputError> {
        if self.dev.is_some() {
            // Not done by the engine; keep the object consistent anyway.
            drop(self.stop());
            self.close();
        }
        let device = cpal::default_host()
            .default_output_device()
            .ok_or_else(|| OutputError::new("no audio output device"))?;
        // On ALSA this opens the PCM for a moment to read what it supports
        // (stereo and float preferred), so a missing device or sound server
        // fails here.
        let supported = device
            .default_output_config()
            .map_err(|e| open_error("cannot open the audio device", &e))?;
        let format = supported.sample_format();
        if !format_supported(format) {
            return Err(OutputError::new(format!(
                "unsupported audio device sample format: {format}"
            )));
        }
        let mut config = supported.config();
        if config.channels == 0 || config.sample_rate == 0 {
            return Err(OutputError::new("the audio device reports no format"));
        }
        config.buffer_size = match *supported.buffer_size() {
            SupportedBufferSize::Range { min, max } if min <= max => {
                BufferSize::Fixed((config.sample_rate / (1000 / PERIOD_MS)).clamp(min, max))
            }
            _ => BufferSize::Default,
        };
        let rate = config.sample_rate;
        self.dev = Some(Device {
            device,
            config,
            format,
            events,
        });
        Ok(rate)
    }

    fn start(&mut self, renderer: Renderer) -> Result<(), StartError> {
        let fail = |renderer, msg: String| {
            Err(StartError {
                error: OutputError::new(msg),
                renderer,
            })
        };
        if self.stream.is_some() {
            return fail(renderer, "the audio stream is already running".to_owned());
        }
        let Some(dev) = self.dev.as_mut() else {
            return fail(renderer, "the audio device is not open".to_owned());
        };
        // Since `open` the user may have picked another device, or
        // unplugged this one. CoreAudio converts from the old rate until
        // the engine has reopened.
        #[cfg(target_os = "macos")]
        let moved = match cpal::default_host().default_output_device() {
            Some(d) if d != dev.device => {
                dev.device = d;
                true
            }
            _ => false,
        };
        let dev = &*dev;
        let shared = Arc::new(Shared {
            slot: Mutex::new(Some(renderer)),
            events: dev.events.clone(),
            draining: AtomicBool::new(false),
            drain_ns: AtomicU64::new(0),
            erring_since: AtomicU64::new(0),
            created: Instant::now(),
            failed: AtomicBool::new(false),
            panicked: AtomicBool::new(false),
            waiter: thread::current(),
        });
        // The preferred period first; a device that refuses it picks its own.
        let mut built = build_stream(dev, dev.config, &shared);
        if built.is_err() && dev.config.buffer_size != BufferSize::Default {
            let config = StreamConfig {
                buffer_size: BufferSize::Default,
                ..dev.config
            };
            built = build_stream(dev, config, &shared);
        }
        let started = built
            .map_err(|e| format!("cannot open the audio stream: {e}"))
            .and_then(|stream| match stream.play() {
                Ok(()) => Ok(stream),
                Err(e) => Err(format!("cannot start the audio stream: {e}")),
            });
        match started {
            Ok(stream) => {
                let period = stream
                    .buffer_size()
                    .unwrap_or(dev.config.sample_rate / (1000 / PERIOD_MS));
                let queue = Duration::from_secs_f64(
                    2.0 * f64::from(period) / f64::from(dev.config.sample_rate.max(1)),
                );
                #[cfg(target_os = "macos")]
                if moved {
                    dev.events.default_device_changed();
                }
                self.stream = Some(Running {
                    stream,
                    shared,
                    queue,
                });
                Ok(())
            }
            // The failed stream is gone (and its thread joined), so nothing
            // else holds the slot.
            Err(msg) => match lock(&shared.slot).take() {
                Some(r) => fail(r, msg),
                // Unreachable: only `stop` takes the renderer. Should it
                // happen, the engine treats a panic like a lost renderer.
                None => panic!("the audio stream failed to start and lost the renderer"),
            },
        }
    }

    fn stop(&mut self) -> Option<Renderer> {
        let Running {
            stream,
            shared,
            queue,
        } = self.stream.take()?;
        if !shared.failed.load(Ordering::SeqCst) {
            drain(&shared, queue);
        }
        // Closes the PCM and joins cpal's audio thread: no callback runs
        // after this. Taking the renderer under the lock synchronises with
        // the last one in any case.
        drop(stream);
        let renderer = lock(&shared.slot).take();
        if shared.panicked.load(Ordering::SeqCst) {
            // Its state may be inconsistent; the engine rebuilds it.
            return None;
        }
        renderer
    }

    fn close(&mut self) {
        if self.stream.is_some() {
            drop(self.stop());
        }
        self.dev = None;
    }
}

impl Drop for CpalOutput {
    fn drop(&mut self) {
        self.close();
    }
}

/// Lets the queued audio play out before the stream is closed (closing
/// drops it, which would cut the engine's fade-out short): asks the callback
/// for silence, waits for it to say how much audio is still ahead, and
/// waits that long. Bounded: a device that stopped calling back is not
/// waited for.
fn drain(shared: &Shared, queue: Duration) {
    shared.draining.store(true, Ordering::Release);
    let seen = Instant::now() + queue + Duration::from_millis(DRAIN_SLACK_MS);
    let ahead = loop {
        match shared.drain_ns.load(Ordering::Acquire) {
            0 => {}
            ns => break Duration::from_nanos(ns - 1),
        }
        let now = Instant::now();
        if now >= seen || shared.failed.load(Ordering::SeqCst) {
            return;
        }
        thread::park_timeout(seen - now);
    };
    thread::sleep(ahead.min(Duration::from_millis(DRAIN_MAX_MS)));
}

/// The sample formats [`build_stream`] can write.
fn format_supported(format: SampleFormat) -> bool {
    use SampleFormat::*;
    matches!(
        format,
        F32 | F64 | I8 | I16 | I24 | I32 | I64 | U8 | U16 | U24 | U32 | U64
    )
}

/// Opens the device's stream in its own sample format. The stream does not
/// call back before `play`.
fn build_stream(
    dev: &Device,
    config: StreamConfig,
    shared: &Arc<Shared>,
) -> Result<cpal::Stream, cpal::Error> {
    let channels = usize::from(config.channels);
    if dev.format == SampleFormat::F32 && channels == OUT_CHANNELS {
        // The engine's own format: render straight into the device buffer.
        let cb = Arc::clone(shared);
        let err = Arc::clone(shared);
        return dev.device.build_output_stream(
            config,
            move |out: &mut [f32], info: &OutputCallbackInfo| {
                if !cb.with_renderer(info, |r| r.render(out)) {
                    out.fill(0.0);
                }
            },
            move |e| err.on_error(&e),
            Some(POLL_TIMEOUT),
        );
    }
    match dev.format {
        SampleFormat::F32 => build_converting::<f32>(dev, config, shared),
        SampleFormat::F64 => build_converting::<f64>(dev, config, shared),
        SampleFormat::I8 => build_converting::<i8>(dev, config, shared),
        SampleFormat::I16 => build_converting::<i16>(dev, config, shared),
        SampleFormat::I24 => build_converting::<I24>(dev, config, shared),
        SampleFormat::I32 => build_converting::<i32>(dev, config, shared),
        SampleFormat::I64 => build_converting::<i64>(dev, config, shared),
        SampleFormat::U8 => build_converting::<u8>(dev, config, shared),
        SampleFormat::U16 => build_converting::<u16>(dev, config, shared),
        SampleFormat::U24 => build_converting::<U24>(dev, config, shared),
        SampleFormat::U32 => build_converting::<u32>(dev, config, shared),
        SampleFormat::U64 => build_converting::<u64>(dev, config, shared),
        other => Err(cpal::Error::with_message(
            ErrorKind::UnsupportedConfig,
            format!("unsupported sample format: {other}"),
        )),
    }
}

/// A stream whose callback renders stereo `f32` into a scratch buffer and
/// converts it to the device's sample type and channel count.
fn build_converting<T>(
    dev: &Device,
    config: StreamConfig,
    shared: &Arc<Shared>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32> + Send + 'static,
{
    let channels = usize::from(config.channels).max(1);
    let cb = Arc::clone(shared);
    let err = Arc::clone(shared);
    let mut scratch = vec![0.0f32; SCRATCH_FRAMES * OUT_CHANNELS].into_boxed_slice();
    dev.device.build_output_stream(
        config,
        move |out: &mut [T], info: &OutputCallbackInfo| {
            let rendered = cb.with_renderer(info, |r| {
                for chunk in out.chunks_mut(SCRATCH_FRAMES * channels) {
                    let stereo = &mut scratch[..chunk.len() / channels * OUT_CHANNELS];
                    r.render(stereo);
                    convert(stereo, chunk, channels);
                }
            });
            if !rendered {
                out.fill(T::EQUILIBRIUM);
            }
        },
        move |e| err.on_error(&e),
        Some(POLL_TIMEOUT),
    )
}

/// Writes interleaved stereo `src` to `dst`, which has `channels` samples
/// per frame of type `T`: mono gets the average of left and right; a wider
/// layout gets left and right in its first two channels (front left and
/// right in every standard layout) and silence in the others. Out-of-range
/// input is clipped. Whatever of `dst` lies beyond the frames in `src` is
/// silenced; frames of `src` beyond `dst` are dropped.
fn convert<T>(src: &[f32], dst: &mut [T], channels: usize)
where
    T: Sample + FromSample<f32>,
{
    let to = |x: f32| T::from_sample_(x.clamp(-1.0, BELOW_ONE));
    let mut frames = src.chunks_exact(OUT_CHANNELS);
    match channels {
        0 => dst.fill(T::EQUILIBRIUM),
        1 => {
            for o in dst.iter_mut() {
                *o = frames
                    .next()
                    .map_or(T::EQUILIBRIUM, |f| to((f[0] + f[1]) * 0.5));
            }
        }
        _ => {
            let mut out = dst.chunks_exact_mut(channels);
            for o in &mut out {
                let Some(f) = frames.next() else {
                    o.fill(T::EQUILIBRIUM);
                    continue;
                };
                o[0] = to(f[0]);
                o[1] = to(f[1]);
                o[OUT_CHANNELS..].fill(T::EQUILIBRIUM);
            }
            out.into_remainder().fill(T::EQUILIBRIUM);
        }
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
    fn stereo_float_passes_through_and_clips() {
        let src = [0.25f32, -0.5, 2.0, -3.0];
        let mut dst = [9.0f32; 4];
        convert(&src, &mut dst, 2);
        assert_eq!(dst, [0.25, -0.5, BELOW_ONE, -1.0]);
    }

    #[test]
    fn integer_formats_use_the_full_range_without_wrapping() {
        let src = [1.0f32, -1.0, 0.0, 0.5, 7.0, -7.0];
        let mut s16 = [1i16; 6];
        convert(&src, &mut s16, 2);
        assert_eq!(s16, [32767, -32768, 0, 16384, 32767, -32768]);

        let mut s32 = [1i32; 6];
        convert(&src, &mut s32, 2);
        assert_eq!(s32[..4], [2_147_483_520, i32::MIN, 0, 1 << 30]);
        assert_eq!(s32[4..], [2_147_483_520, i32::MIN]);

        let mut s24 = [I24::EQUILIBRIUM; 6];
        convert(&src, &mut s24, 2);
        let v: Vec<i32> = s24.iter().map(|s| s.inner()).collect();
        assert_eq!(
            v,
            [8_388_607, -8_388_608, 0, 4_194_304, 8_388_607, -8_388_608]
        );

        let mut u8s = [0u8; 6];
        convert(&src, &mut u8s, 2);
        assert_eq!(u8s, [255, 0, 128, 192, 255, 0]);

        let mut u16s = [0u16; 6];
        convert(&src, &mut u16s, 2);
        assert_eq!(u16s, [65535, 0, 32768, 49152, 65535, 0]);

        let mut f64s = [0.0f64; 2];
        convert(&src[2..4], &mut f64s, 2);
        assert_eq!(f64s, [0.0, 0.5]);
    }

    #[test]
    fn mono_is_the_average_of_left_and_right() {
        let src = [0.5f32, 0.25, -1.0, 1.0, 1.0, 1.0];
        let mut dst = [7i16; 3];
        convert(&src, &mut dst, 1);
        assert_eq!(dst, [12288, 0, 32767]);
    }

    #[test]
    fn wide_layouts_get_stereo_in_front_and_silence_elsewhere() {
        let src = [0.5f32, -0.5, 0.25, -0.25];
        let mut dst = [7i16; 12];
        convert(&src, &mut dst, 6);
        assert_eq!(
            dst,
            [16384, -16384, 0, 0, 0, 0, 8192, -8192, 0, 0, 0, 0],
            "5.1: front left, front right, the rest silent"
        );
        // Unsigned silence is the midpoint, not zero.
        let mut u = [0u8; 6];
        convert(&src[..2], &mut u, 3);
        assert_eq!(u, [192, 64, 128, 128, 128, 128]);
    }

    #[test]
    fn lengths_that_do_not_match_are_handled() {
        // More device frames than rendered ones (the callback sizes both
        // alike): the rest is silence, a partial trailing frame too.
        let src = [0.5f32, 0.5];
        let mut dst = [7i16; 7];
        convert(&src, &mut dst, 3);
        assert_eq!(dst, [16384, 16384, 0, 0, 0, 0, 0]);
        let mut mono = [7u8; 3];
        convert(&src, &mut mono, 1);
        assert_eq!(mono, [192, 128, 128]);
        // Fewer device frames than rendered ones: no overrun.
        let mut one = [7i16; 2];
        convert(&[0.5, 0.5, 0.25, 0.25, 0.125, 0.125], &mut one, 2);
        assert_eq!(one, [16384, 16384]);
        let mut none: [i16; 0] = [];
        convert(&src, &mut none, 2);
        convert(&src, &mut one, 0);
        assert_eq!(one, [0, 0]);
    }

    #[test]
    fn every_sized_format_is_accepted() {
        use SampleFormat::*;
        for f in [F32, F64, I8, I16, I24, I32, I64, U8, U16, U24, U32, U64] {
            assert!(format_supported(f), "{f}");
        }
        assert!(!format_supported(DsdU8));
    }

    #[test]
    fn new_output_is_closed_and_drops_cleanly() {
        let mut o = CpalOutput::default();
        assert!(format!("{o:?}").contains("open: false"));
        assert!(o.stop().is_none());
        o.close();
        fn assert_send<T: Send>() {}
        assert_send::<CpalOutput>();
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
    /// `cargo test -p wp-audio -- --ignored cpal_out::` (with a sound
    /// server, for example PulseAudio with a null sink).
    #[test]
    #[ignore = "needs an audio output device"]
    fn plays_pauses_and_finishes_on_the_default_device() {
        let dir = std::env::temp_dir().join(format!("wp-cpal-{}", std::process::id()));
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
            AudioEngine::new(cb, EngineOptions::device(Box::new(CpalOutput::new()))).unwrap();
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
                        thread::sleep(Duration::from_millis(400));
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
        // 1 s of audio plus a 0.7 s pause, in real time.
        assert!(wall > 1.5 && wall < 4.0, "played in {wall:.2} s");
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn open_fds() -> usize {
        std::fs::read_dir("/proc/self/fd").map_or(0, |d| d.count())
    }

    /// Real device test: many pause / resume cycles (each one closes the
    /// stream and opens a new one) leak no file descriptors or threads.
    #[test]
    #[ignore = "needs an audio output device"]
    fn pause_resume_cycles_leak_nothing() {
        let dir = std::env::temp_dir().join(format!("wp-cpal-leak-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("loop.wav");
        write_wav(&a, 48_000, 48_000 * 30);
        let engine = AudioEngine::new(
            Callbacks::default(),
            EngineOptions::device(Box::new(CpalOutput::new())),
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
        cycle(3); // warm up
        thread::sleep(Duration::from_millis(600));
        let before = open_fds();
        cycle(20);
        thread::sleep(Duration::from_millis(600));
        let after = open_fds();
        assert_eq!(engine.state(), PlayState::Playing);
        assert!(after <= before + 2, "file descriptors {before} -> {after}");
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
