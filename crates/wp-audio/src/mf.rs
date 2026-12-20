//! The Media Foundation fallback decoder (Windows): `IMFSourceReader` with
//! 32-bit float output. Port of `core/mf_decoder.cpp`.
//!
//! symphonia decodes everything WinPlayer plays natively (MP3, FLAC, WAV,
//! AIFF, Ogg Vorbis, AAC and ALAC in MP4). Media Foundation covers the rest
//! that Windows can decode — WMA, Opus, AC-3, … — and is the last resort for
//! any file symphonia failed to open. [`register`] adds it to
//! [`decoder::open`](crate::decoder::open) through
//! [`decoder::register_fallback`](crate::decoder::register_fallback); the app
//! calls it once at startup.
//!
//! * **Format.** Interleaved `f32` at the stream's own rate and channel
//!   count (the source reader inserts the decoder and converts to float).
//! * **Length and bit rate** come from the presentation descriptor
//!   (`MF_PD_DURATION`, `MF_PD_AUDIO_ENCODING_BITRATE`); without the latter
//!   the bit rate is file size over duration. Reads never go past the
//!   length when it is known (the [`Decoder`] contract).
//! * **Exact seek.** `SetCurrentPosition` lands on a sync point at or
//!   before the target; decoded frames before the target are dropped using
//!   the sample time stamps, so the next read starts at the requested frame.
//! * **Start-up.** `MFStartup` runs once per process and is never undone
//!   (decoders may live on other threads until the process exits). COM is
//!   initialised (multithreaded apartment) on every thread that opens a
//!   decoder and released when that thread exits; a thread that is already
//!   in a single-threaded apartment (a UI thread) can use the decoder too.
//!   The process also holds one reference on the multithreaded apartment,
//!   so a decoder moved to another thread stays valid after the thread that
//!   opened it has exited.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use windows::core::{GUID, HRESULT, PCWSTR};
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Media::MediaFoundation::{
    IMFMediaBuffer, IMFSourceReader, MFAudioFormat_Float, MFCreateMediaType,
    MFCreateSourceReaderFromURL, MFMediaType_Audio, MFStartup, MFSTARTUP_LITE,
    MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_PD_AUDIO_ENCODING_BITRATE, MF_PD_DURATION,
    MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READERF_ERROR, MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_FIRST_AUDIO_STREAM,
    MF_SOURCE_READER_MEDIASOURCE, MF_VERSION,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PROPVARIANT};
use windows::Win32::System::Com::{
    CoIncrementMTAUsage, CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED,
};
use windows::Win32::System::Variant::{VT_I8, VT_UI4, VT_UI8};

use crate::decoder::{self, DecodeError, Decoder, DecoderInfo};

/// The first audio stream of the source.
const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
/// 100-ns units per second (Media Foundation time).
const HNS: u64 = 10_000_000;
/// Samples without data (stream ticks, gaps) skipped in a row before the
/// stream is treated as ended.
const MAX_EMPTY_SAMPLES: u32 = 1000;
/// Most channels accepted (the C++ limit).
const MAX_CHANNELS: u32 = 32;

/// Serialises `MFCreateSourceReaderFromURL`. Wine's Media Foundation
/// deadlocks when several threads create source readers at the same time;
/// opening is rare (once per track), so the lock costs nothing on Windows.
static OPEN_LOCK: Mutex<()> = Mutex::new(());

/// Registers Media Foundation with [`decoder::open`]: it is tried for every
/// file symphonia cannot open (WMA, Opus, AC-3, …, and damaged or unusual
/// files of the usual formats). Idempotent; call once at startup.
pub fn register() {
    decoder::register_fallback("mediafoundation", open_boxed);
}

/// Opens `path` with Media Foundation directly (no symphonia attempt).
/// [`register`] is the usual way in; this is for callers that need Media
/// Foundation specifically.
pub fn open(path: &Path) -> Result<Box<dyn Decoder>, DecodeError> {
    open_boxed(path)
}

fn open_boxed(path: &Path) -> Result<Box<dyn Decoder>, DecodeError> {
    MfDecoder::open(path).map(|d| Box::new(d) as Box<dyn Decoder>)
}

fn platform(msg: &str) -> DecodeError {
    DecodeError::Platform(msg.to_owned())
}

/// `MFStartup` once per process, never shut down: the process exit cleans
/// up, and decoders may be alive on other threads until then. Also takes a
/// process-lifetime reference on the multithreaded apartment.
fn ensure_mf() -> bool {
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(|| {
        // SAFETY: plain calls with no pointer arguments. The MTA cookie is
        // deliberately never released (process lifetime).
        unsafe {
            let _ = CoIncrementMTAUsage();
            MFStartup(MF_VERSION, MFSTARTUP_LITE).is_ok()
        }
    })
}

/// COM on the calling thread, released when the thread exits.
struct ComInit(HRESULT);

impl Drop for ComInit {
    fn drop(&mut self) {
        if self.0.is_ok() {
            // SAFETY: balances the successful CoInitializeEx made on this
            // same thread (thread-local destructor).
            unsafe { CoUninitialize() };
        }
    }
}

/// COM for the calling thread. A thread that already is in a
/// single-threaded apartment (`RPC_E_CHANGED_MODE`) can use Media
/// Foundation objects as well.
fn ensure_com() -> bool {
    thread_local! {
        // SAFETY: CoInitializeEx with no reserved pointer; balanced by
        // ComInit::drop at thread exit when it succeeded.
        static COM: ComInit = ComInit(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) });
    }
    COM.try_with(|c| c.0.is_ok() || c.0 == RPC_E_CHANGED_MODE)
        .unwrap_or(false)
}

/// Display name of a Media Foundation audio subtype. Audio subtypes are
/// `{XXXXXXXX-0000-0010-8000-00AA00389B71}` with `XXXXXXXX` the
/// `WAVE_FORMAT_*` tag or FourCC. Empty when unknown.
fn codec_name(g: &GUID) -> &'static str {
    const BASE_DATA4: [u8; 8] = [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71];
    if g.data2 != 0 || g.data3 != 0x0010 || g.data4 != BASE_DATA4 {
        return "";
    }
    match g.data1 {
        0x1610 | 0x00FF | 0x1602 => "AAC", // HE-AAC, raw AAC, ADTS
        0x6C61_6C61 | 0x6D4C => "ALAC",    // 'alac'
        0x0160..=0x0163 => "WMA",
        0x0055 => "MP3",
        0x0050 => "MP2",
        0xF1AC => "FLAC",
        0x704F => "OPUS",
        0x0001 | 0x0003 => "WAV",
        0x2000 => "AC3",
        0x2001 => "DTS",
        _ => "",
    }
}

/// A `PROPVARIANT` that is cleared when dropped.
struct PropVar(PROPVARIANT);

impl PropVar {
    fn vt(&self) -> u16 {
        // SAFETY: every PROPVARIANT starts with the `vt` tag; reading it is
        // valid for any (also zeroed) value.
        unsafe { self.0.Anonymous.Anonymous.vt.0 }
    }

    fn u64(&self) -> Option<u64> {
        // SAFETY: the union member read matches the checked tag.
        (self.vt() == VT_UI8.0).then(|| unsafe { self.0.Anonymous.Anonymous.Anonymous.uhVal })
    }

    fn u32(&self) -> Option<u32> {
        // SAFETY: the union member read matches the checked tag.
        (self.vt() == VT_UI4.0).then(|| unsafe { self.0.Anonymous.Anonymous.Anonymous.ulVal })
    }
}

impl Drop for PropVar {
    fn drop(&mut self) {
        // SAFETY: the value is a valid PROPVARIANT (from Media Foundation or
        // built here); clearing frees whatever it owns exactly once.
        unsafe {
            let _ = PropVariantClear(&mut self.0);
        }
    }
}

fn i8_propvariant(v: i64) -> PropVar {
    let mut pv = PROPVARIANT::default();
    // SAFETY: writes the tag and the matching union member of a zeroed
    // PROPVARIANT (no owned data).
    unsafe {
        let inner = &mut pv.Anonymous.Anonymous;
        inner.vt = VT_I8;
        inner.Anonymous.hVal = v;
    }
    PropVar(pv)
}

/// The Media Foundation decoder.
struct MfDecoder {
    reader: IMFSourceReader,
    info: DecoderInfo,
    /// The current decoded sample (interleaved), reused between samples.
    buf: Vec<f32>,
    /// Next unread frame in `buf`, and frames in `buf`.
    left_off: usize,
    left_frames: usize,
    /// Frame index of the next frame `read` returns.
    pos: u64,
    /// After a seek: drop decoded frames before this one.
    discard_until: u64,
    discarding: bool,
    eof: bool,
}

// SAFETY: the source reader is created in the multithreaded apartment (or
// used from an STA thread that created it); Media Foundation source readers
// are free-threaded, and the decoder is used by one thread at a time (the
// `Decoder` contract), so moving it to another thread is sound.
unsafe impl Send for MfDecoder {}

impl MfDecoder {
    fn open(path: &Path) -> Result<MfDecoder, DecodeError> {
        if path.as_os_str().is_empty() {
            return Err(DecodeError::NotFound);
        }
        let size = match std::fs::metadata(path) {
            Ok(m) if m.is_file() => m.len(),
            Ok(_) => return Err(DecodeError::NotFound),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(DecodeError::NotFound)
            }
            Err(e) => return Err(DecodeError::Io(e.kind())),
        };
        if !ensure_com() {
            return Err(platform("COM initialisation failed"));
        }
        if !ensure_mf() {
            return Err(platform("Media Foundation unavailable"));
        }
        let full = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let mut wide: Vec<u16> = full.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(DecodeError::NotFound);
        }
        wide.push(0);

        // Source readers are created one at a time (see OPEN_LOCK).
        let reader = {
            let _serial = crate::output::lock(&OPEN_LOCK);
            // SAFETY: `wide` is NUL-terminated and outlives the call.
            unsafe { MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), None) }
        }
        .map_err(|_| platform("Media Foundation cannot open the file"))?;
        // SAFETY: plain COM calls on a valid reader.
        unsafe {
            let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
            reader
                .SetStreamSelection(AUDIO, true)
                .map_err(|_| platform("no audio stream"))?;
        }

        let mut info = DecoderInfo::default();
        // SAFETY: plain COM calls on valid objects; GUID out-pointers are
        // handled by the bindings.
        unsafe {
            if let Ok(native) = reader.GetNativeMediaType(AUDIO, 0) {
                if let Ok(sub) = native.GetGUID(&MF_MT_SUBTYPE) {
                    info.codec = codec_name(&sub);
                }
            }
            let want = MFCreateMediaType()
                .and_then(|t| {
                    t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                    t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
                    Ok(t)
                })
                .map_err(|_| platform("no float PCM decoder for this stream"))?;
            reader
                .SetCurrentMediaType(AUDIO, None, &want)
                .map_err(|_| platform("no float PCM decoder for this stream"))?;
        }
        let mut d = MfDecoder {
            reader,
            info,
            buf: Vec::new(),
            left_off: 0,
            left_frames: 0,
            pos: 0,
            discard_until: 0,
            discarding: false,
            eof: false,
        };
        if !d.read_format() {
            return Err(platform("unsupported output format"));
        }

        let rate = u64::from(d.info.sample_rate);
        let source = MF_SOURCE_READER_MEDIASOURCE.0 as u32;
        // SAFETY: plain COM calls; the returned PROPVARIANTs are owned and
        // cleared by PropVar.
        let duration = unsafe { d.reader.GetPresentationAttribute(source, &MF_PD_DURATION) }
            .ok()
            .map(PropVar)
            .and_then(|v| v.u64())
            .unwrap_or(0);
        if duration > 0 {
            // Rounded to the nearest frame, in integers (exact for any
            // duration a file can hold).
            let frames =
                (u128::from(duration) * u128::from(rate) + u128::from(HNS / 2)) / u128::from(HNS);
            d.info.length_frames = u64::try_from(frames).unwrap_or(u64::MAX);
        }
        // SAFETY: as above.
        let bitrate = unsafe {
            d.reader
                .GetPresentationAttribute(source, &MF_PD_AUDIO_ENCODING_BITRATE)
        }
        .ok()
        .map(PropVar)
        .and_then(|v| v.u32())
        .unwrap_or(0);
        if bitrate > 0 {
            d.info.bitrate_kbps = bitrate.saturating_add(500) / 1000;
        } else if duration > 0 && size > 0 {
            let secs = duration as f64 / HNS as f64;
            d.info.bitrate_kbps = (size as f64 * 8.0 / secs / 1000.0)
                .round()
                .min(u32::MAX as f64) as u32;
        }
        if d.info.codec.is_empty() {
            d.info.codec = "MF";
        }
        Ok(d)
    }

    /// Reads the reader's current output type into `info`. False if it is
    /// not 32-bit float or (after the first call) the rate or channel count
    /// changed.
    fn read_format(&mut self) -> bool {
        // SAFETY: plain COM calls on a valid reader / media type.
        let fmt = unsafe {
            self.reader.GetCurrentMediaType(AUDIO).and_then(|cur| {
                let sub = cur.GetGUID(&MF_MT_SUBTYPE)?;
                let ch = cur.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?;
                let rate = cur.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?;
                let bits = cur.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE)?;
                Ok((sub, ch, rate, bits))
            })
        };
        let Ok((sub, ch, rate, bits)) = fmt else {
            return false;
        };
        if sub != MFAudioFormat_Float || bits != 32 || ch == 0 || ch > MAX_CHANNELS || rate == 0 {
            return false;
        }
        if self.info.channels != 0 && (self.info.channels != ch || self.info.sample_rate != rate) {
            return false;
        }
        self.info.channels = ch;
        self.info.sample_rate = rate;
        true
    }

    /// Reads the next decoded sample into `buf`. False at the end or on an
    /// error (the stream is then over).
    fn fetch(&mut self) -> bool {
        let ch = self.info.channels as usize;
        for _ in 0..MAX_EMPTY_SAMPLES {
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample = None;
            // SAFETY: the out-pointers are valid locals for the call.
            let hr = unsafe {
                self.reader.ReadSample(
                    AUDIO,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample),
                )
            };
            let flags = flags as i32;
            if hr.is_err() || flags & MF_SOURCE_READERF_ERROR.0 != 0 {
                self.eof = true;
                return false;
            }
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 != 0 && !self.read_format() {
                self.eof = true; // format changed mid-stream: not supported
                return false;
            }
            let end = flags & MF_SOURCE_READERF_ENDOFSTREAM.0 != 0;
            let Some(sample) = sample else {
                if end {
                    self.eof = true;
                    return false;
                }
                continue; // stream tick / gap
            };
            // SAFETY: plain COM call on a valid sample.
            let Ok(mb) = (unsafe { sample.ConvertToContiguousBuffer() }) else {
                continue;
            };
            let Some(n) = self.copy_buffer(&mb, ch) else {
                continue;
            };
            self.left_off = 0;
            self.left_frames = n;
            if self.discarding {
                let rate = i128::from(self.info.sample_rate);
                let hns = i128::from(HNS);
                let first = ((i128::from(ts) * rate + hns / 2).div_euclid(hns)).max(0);
                let first = u64::try_from(first).unwrap_or(u64::MAX);
                if first.saturating_add(n as u64) <= self.discard_until {
                    self.left_frames = 0; // entirely before the target
                    if end {
                        self.eof = true;
                        return false;
                    }
                    continue;
                }
                if first < self.discard_until {
                    self.left_off = (self.discard_until - first) as usize;
                }
                self.discarding = false;
            }
            if end {
                self.eof = true;
            }
            if self.left_off < self.left_frames {
                return true;
            }
            if self.eof {
                return false;
            }
        }
        self.eof = true;
        false
    }

    /// Copies a locked media buffer into `buf`; returns its frame count.
    /// The buffer's bytes need not be aligned for `f32`.
    fn copy_buffer(&mut self, mb: &IMFMediaBuffer, ch: usize) -> Option<usize> {
        let mut p: *mut u8 = std::ptr::null_mut();
        let mut len = 0u32;
        // SAFETY: the out-pointers are valid locals; on success the buffer
        // stays locked (and `p` valid for `len` bytes) until Unlock below.
        unsafe { mb.Lock(&mut p, None, Some(&mut len)) }.ok()?;
        let frames = len as usize / (std::mem::size_of::<f32>() * ch);
        let samples = frames * ch;
        if self.buf.len() < samples {
            self.buf.resize(samples, 0.0);
        }
        if samples > 0 && !p.is_null() {
            // SAFETY: `p` is valid for `len` >= samples * 4 bytes while
            // locked; `buf` holds at least `samples` f32s; a byte copy needs
            // no alignment and the regions cannot overlap.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    p,
                    self.buf.as_mut_ptr().cast::<u8>(),
                    samples * std::mem::size_of::<f32>(),
                );
            }
        }
        // SAFETY: balances the successful Lock above.
        let _ = unsafe { mb.Unlock() };
        Some(if p.is_null() { 0 } else { frames })
    }
}

impl Decoder for MfDecoder {
    fn info(&self) -> &DecoderInfo {
        &self.info
    }

    fn read(&mut self, out: &mut [f32]) -> usize {
        let ch = self.info.channels as usize;
        let mut want = out.len() / ch;
        if self.info.length_frames > 0 {
            want = want.min(
                usize::try_from(self.info.length_frames.saturating_sub(self.pos))
                    .unwrap_or(usize::MAX),
            );
        }
        let mut done = 0;
        while done < want {
            if self.left_off < self.left_frames {
                let n = (want - done).min(self.left_frames - self.left_off);
                out[done * ch..(done + n) * ch]
                    .copy_from_slice(&self.buf[self.left_off * ch..(self.left_off + n) * ch]);
                self.left_off += n;
                done += n;
                continue;
            }
            if self.eof || !self.fetch() {
                break;
            }
        }
        self.pos += done as u64;
        done
    }

    fn seek(&mut self, frame: u64) -> bool {
        let len = self.info.length_frames;
        let frame = if len > 0 { frame.min(len) } else { frame };
        self.left_off = 0;
        self.left_frames = 0;
        if len > 0 && frame == len {
            // At the end: nothing more to read.
            self.pos = frame;
            self.eof = true;
            self.discarding = false;
            return true;
        }
        let rate = u128::from(self.info.sample_rate);
        let hns = u128::from(frame) * u128::from(HNS) / rate;
        let var = i8_propvariant(i64::try_from(hns).unwrap_or(i64::MAX));
        let guid_null = GUID::zeroed();
        // SAFETY: both pointers refer to live locals for the call.
        if unsafe { self.reader.SetCurrentPosition(&guid_null, &var.0) }.is_err() {
            return false;
        }
        self.pos = frame;
        self.eof = false;
        // The reader lands on a sync point at or before the target: drop
        // decoded frames before the exact target using sample time stamps.
        self.discard_until = frame;
        self.discarding = true;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("data")
            .join(name)
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wp-audio-mf-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn read_all(d: &mut dyn Decoder) -> Vec<f32> {
        let ch = d.info().channels as usize;
        let mut all = Vec::new();
        let mut buf = vec![0.0f32; 1000 * ch];
        loop {
            let n = d.read(&mut buf);
            if n == 0 {
                break;
            }
            all.extend_from_slice(&buf[..n * ch]);
        }
        all
    }

    #[test]
    fn codec_names_from_subtypes() {
        let sub = |d1: u32| GUID::from_values(d1, 0, 0x10, [0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
        assert_eq!(codec_name(&sub(0x0161)), "WMA");
        assert_eq!(codec_name(&sub(0x0163)), "WMA");
        assert_eq!(codec_name(&sub(0x1610)), "AAC");
        assert_eq!(codec_name(&sub(0x6C61_6C61)), "ALAC");
        assert_eq!(codec_name(&sub(0x704F)), "OPUS");
        assert_eq!(codec_name(&sub(0x2000)), "AC3");
        assert_eq!(codec_name(&sub(0x0003)), "WAV");
        assert_eq!(codec_name(&sub(0x1234)), "");
        assert_eq!(codec_name(&MFMediaType_Audio), "");
        assert_eq!(codec_name(&GUID::zeroed()), "");
    }

    #[test]
    fn missing_and_empty_paths_are_not_found() {
        assert_eq!(open(Path::new("")).err(), Some(DecodeError::NotFound));
        let d = temp_dir("missing");
        assert_eq!(
            open(&d.join("no such file.wma")).err(),
            Some(DecodeError::NotFound)
        );
        assert_eq!(open(&d).err(), Some(DecodeError::NotFound)); // a directory
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn non_audio_file_fails_cleanly() {
        let d = temp_dir("garbage");
        let p = d.join("曲名 noise.wma");
        std::fs::write(&p, b"this is not audio at all, just some text bytes").unwrap();
        assert!(open(&p).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// WAV through Media Foundation matches symphonia sample for sample.
    #[test]
    fn wav_decodes_like_symphonia() {
        let path = fixture("tone_44k_stereo.wav");
        let mut mf = open(&path).expect("Media Foundation opens a WAV file");
        let mut sym = decoder::open(&path).unwrap();
        assert_eq!(mf.info().sample_rate, 44_100);
        assert_eq!(mf.info().channels, 2);
        assert_eq!(mf.info().codec, "WAV");
        assert_eq!(mf.info().length_frames, sym.info().length_frames);
        assert!(mf.info().bitrate_kbps > 0);
        let a = read_all(mf.as_mut());
        let b = read_all(sym.as_mut());
        assert_eq!(a.len(), b.len());
        let worst = a
            .iter()
            .zip(&b)
            .map(|(x, y)| (x - y).abs())
            .fold(0.0f32, f32::max);
        assert!(worst < 1e-4, "worst difference {worst}");
    }

    #[test]
    fn seek_is_frame_exact() {
        let path = fixture("tone_44k_stereo.wav");
        let mut d = open(&path).unwrap();
        let whole = read_all(d.as_mut());
        let ch = 2;
        for target in [0u64, 1, 4410, 7777, 11_000] {
            assert!(d.seek(target));
            let mut buf = vec![0.0f32; 256 * ch];
            let n = d.read(&mut buf);
            assert!(n > 0, "read after seek to {target}");
            let at = target as usize * ch;
            let expect = &whole[at..at + n * ch];
            let worst = buf[..n * ch]
                .iter()
                .zip(expect)
                .map(|(x, y)| (x - y).abs())
                .fold(0.0f32, f32::max);
            assert!(worst < 1e-4, "seek to {target}: worst difference {worst}");
        }
    }

    #[test]
    fn seek_to_end_then_read_returns_nothing() {
        let mut d = open(&fixture("tone_44k_stereo.wav")).unwrap();
        let len = d.info().length_frames;
        assert!(len > 0);
        assert!(d.seek(len));
        let mut buf = [0.0f32; 64];
        assert_eq!(d.read(&mut buf), 0);
        assert!(d.seek(len + 1000)); // clamped to the end
        assert_eq!(d.read(&mut buf), 0);
        assert!(d.seek(0));
        assert!(d.read(&mut buf) > 0);
    }

    #[test]
    fn read_never_passes_the_length_and_tolerates_odd_buffers() {
        let mut d = open(&fixture("tone_44k_stereo.wav")).unwrap();
        let len = d.info().length_frames;
        let mut total = 0u64;
        let mut buf = [0.0f32; 7]; // 3 frames and a stray sample
        loop {
            let n = d.read(&mut buf);
            if n == 0 {
                break;
            }
            assert!(n <= 3);
            total += n as u64;
        }
        assert_eq!(total, len);
        assert_eq!(d.read(&mut []), 0);
    }

    /// Opus is not decoded by symphonia: the registered fallback takes it.
    #[test]
    fn registered_fallback_opens_what_symphonia_cannot() {
        register();
        register(); // idempotent
        let path = fixture("tone_48k_mono.opus");
        let mut d = decoder::open(&path).expect("Media Foundation decodes Opus");
        assert_eq!(d.info().channels, 1);
        assert!(d.info().sample_rate > 0);
        let pcm = read_all(d.as_mut());
        assert!(pcm.len() > 10_000);
        assert!(pcm.iter().any(|s| s.abs() > 0.05));
    }

    #[test]
    fn unicode_path_opens() {
        let d = temp_dir("unicode");
        let p = d.join("音乐 노래 うた.wav");
        std::fs::copy(fixture("tone_44k_stereo.wav"), &p).unwrap();
        let dec = open(&p).expect("non-ASCII path");
        assert_eq!(dec.info().channels, 2);
        drop(dec);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn decoder_moves_to_another_thread() {
        let d = open(&fixture("tone_44k_stereo.wav")).unwrap();
        let n = std::thread::spawn(move || {
            let mut d = d;
            read_all(d.as_mut()).len()
        })
        .join()
        .unwrap();
        assert!(n > 0);
    }

    /// Several threads opening at once (Wine deadlocks without OPEN_LOCK).
    #[test]
    fn concurrent_opens_complete() {
        let path = fixture("tone_44k_stereo.wav");
        let threads: Vec<_> = (0..6)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let mut d = open(&path).unwrap();
                    read_all(d.as_mut()).len()
                })
            })
            .collect();
        for t in threads {
            assert_eq!(t.join().unwrap(), 11_025 * 2);
        }
    }
}
