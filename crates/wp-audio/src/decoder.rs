//! Audio file decoding: one [`Decoder`] per open file, producing interleaved
//! `f32` frames at the file's own sample rate and channel count.
//!
//! [`open`] decodes MP3, FLAC, WAV, AIFF, Ogg Vorbis, MP4 / M4A (AAC and
//! ALAC) and raw ADTS AAC with symphonia. The container is recognised by its
//! content, so a file with a wrong or missing extension still opens. When
//! symphonia cannot open a file, the platform decoders registered with
//! [`register_fallback`] are tried in registration order (Windows registers
//! Media Foundation for `.wma`, `.opus` and `.ac3`).
//!
//! Lengths are exact whenever the file carries the information: encoder delay
//! and padding are removed for MP3 (LAME / Xing / Info header), Ogg Vorbis
//! (granule positions) and MP4 (edit list, or the iTunes `iTunSMPB` tag), so
//! the first frame returned is the first frame of the original recording and
//! gapless playback has no clicks or gaps. An MP3 without a Xing / Info /
//! VBRI header carries no such data: it plays as encoded, and its length is
//! counted from its frame headers. Seeking is frame-exact: after `seek(n)`
//! the next [`Decoder::read`] returns frame `n`, the same samples a linear
//! decode produces there (AAC's perceptual noise substitution draws random
//! noise, so there the samples match to the noise level).
//!
//! symphonia runs on arbitrary user files, so every call into it is fenced
//! with `catch_unwind`: a panic in a parser becomes an error (on open) or the
//! end of the stream (on read). A damaged packet is skipped and decoding
//! continues; after [`MAX_CONSECUTIVE_ERRORS`] bad packets in a row the
//! stream is treated as ended.

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use symphonia::core::codecs::audio::well_known::{
    CODEC_ID_AAC, CODEC_ID_ALAC, CODEC_ID_FLAC, CODEC_ID_MP1, CODEC_ID_MP2, CODEC_ID_MP3,
    CODEC_ID_VORBIS,
};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::CodecParameters;
use symphonia::core::common::Limit;
use symphonia::core::errors::{Error as SymError, SeekErrorKind};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::well_known::{
    FORMAT_ID_ADTS, FORMAT_ID_AIFF, FORMAT_ID_ISOMP4, FORMAT_ID_WAVE,
};
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, Track, TrackType};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{TimeBase, Timestamp};

/// Bad packets in a row after which a stream is treated as ended.
pub const MAX_CONSECUTIVE_ERRORS: u32 = 64;

/// What a decoder knows about its stream once it is open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DecoderInfo {
    /// Sample rate in Hz (> 0 for every open decoder).
    pub sample_rate: u32,
    /// Interleaved channels per frame (> 0 for every open decoder).
    pub channels: u32,
    /// Exact length in frames after gapless trimming; 0 = unknown.
    pub length_frames: u64,
    /// Average bit rate in kbit/s (file size over duration); 0 = unknown.
    pub bitrate_kbps: u32,
    /// Short codec name for display: "MP3", "FLAC", "WAV", "AIFF", "OGG"
    /// (Vorbis), "AAC", "ALAC", "MP2", "PCM", or a platform decoder's name
    /// such as "WMA".
    pub codec: &'static str,
}

/// An open audio stream. Produces interleaved `f32` frames at the file's
/// native sample rate and channel count ([`Decoder::info`]).
///
/// Not thread-safe internally; one thread uses it at a time, but it can be
/// moved to another thread (the engine's decode thread).
pub trait Decoder: Send {
    /// Stream format and length. Does not change while the decoder is open.
    fn info(&self) -> &DecoderInfo;

    /// Reads up to `out.len() / channels` frames into `out` (interleaved).
    /// Returns the number of frames written; 0 means end of stream (or an
    /// unrecoverable error). Never returns more frames than the stream has
    /// left when the length is known.
    fn read(&mut self, out: &mut [f32]) -> usize;

    /// Moves to the absolute frame `frame` (clamped to the length when it is
    /// known). Frame-exact: the next [`read`](Decoder::read) starts at that
    /// frame. Seeking to the length (the end) succeeds and the next read
    /// returns 0. Returns false when the stream cannot seek there; the
    /// position is then unspecified (reopen or seek again).
    fn seek(&mut self, frame: u64) -> bool;
}

/// Why a file could not be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// The path is empty, does not exist, or is not a regular file.
    NotFound,
    /// The file exists but could not be read.
    Io(io::ErrorKind),
    /// No decoder recognises the content (not audio, or an unsupported
    /// codec / container).
    Unsupported,
    /// The format was recognised but the stream is damaged or invalid.
    Corrupt(&'static str),
    /// A platform (fallback) decoder failed with this message.
    Platform(String),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::NotFound => f.write_str("file not found"),
            DecodeError::Io(kind) => write!(f, "cannot read file: {kind}"),
            DecodeError::Unsupported => f.write_str("unsupported audio format"),
            DecodeError::Corrupt(what) => write!(f, "corrupt audio file: {what}"),
            DecodeError::Platform(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for DecodeError {}

/// A platform decoder factory: opens `path` or explains why not.
pub type FallbackFactory = fn(&Path) -> Result<Box<dyn Decoder>, DecodeError>;

static FALLBACKS: Mutex<Vec<(String, FallbackFactory)>> = Mutex::new(Vec::new());

/// Registers a platform decoder that [`open`] tries when symphonia cannot
/// open a file. Factories are tried in registration order. Registering a
/// `name` again replaces that entry in place (registration is idempotent).
pub fn register_fallback(name: &str, factory: FallbackFactory) {
    let mut list = FALLBACKS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = list.iter_mut().find(|(n, _)| n == name) {
        entry.1 = factory;
    } else {
        list.push((name.to_owned(), factory));
    }
}

/// Opens an audio file for decoding.
///
/// The format is recognised by content (the extension is only a hint), so
/// renamed files open too. If symphonia cannot open the file, every
/// registered fallback is tried. On failure the most specific error is
/// returned: a damaged or unreadable file reports that, rather than
/// "unsupported".
pub fn open<P: AsRef<Path>>(path: P) -> Result<Box<dyn Decoder>, DecodeError> {
    let path = path.as_ref();
    if path.as_os_str().is_empty() {
        return Err(DecodeError::NotFound);
    }
    let size = match std::fs::metadata(path) {
        Ok(m) if m.is_file() => m.len(),
        Ok(_) => return Err(DecodeError::NotFound),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(DecodeError::NotFound),
        Err(e) => return Err(DecodeError::Io(e.kind())),
    };
    let native = match catch_unwind(AssertUnwindSafe(|| SymphoniaDecoder::open(path, size))) {
        Ok(Ok(d)) => return Ok(Box::new(d)),
        Ok(Err(e)) => e,
        Err(_) => DecodeError::Corrupt("decoder crashed while opening the file"),
    };
    // Copy the list so factories run without the lock (one may register).
    // A factory registered under several names is tried once.
    let fallbacks: Vec<FallbackFactory> = {
        let list = FALLBACKS.lock().unwrap_or_else(|e| e.into_inner());
        let mut v: Vec<FallbackFactory> = Vec::with_capacity(list.len());
        for (_, f) in list.iter() {
            if !v.iter().any(|g| *g as usize == *f as usize) {
                v.push(*f);
            }
        }
        v
    };
    let mut best = native;
    for factory in fallbacks {
        match catch_unwind(AssertUnwindSafe(|| factory(path))) {
            Ok(Ok(d)) => {
                let i = d.info();
                if i.sample_rate > 0 && i.channels > 0 {
                    return Ok(d);
                }
                if best == DecodeError::Unsupported {
                    best = DecodeError::Corrupt("invalid stream format");
                }
            }
            Ok(Err(e)) => {
                if best == DecodeError::Unsupported {
                    best = e;
                }
            }
            Err(_) => {
                if best == DecodeError::Unsupported {
                    best = DecodeError::Platform("platform decoder crashed".to_owned());
                }
            }
        }
    }
    Err(best)
}

// ---------------------------------------------------------------------------
// symphonia decoder
// ---------------------------------------------------------------------------

fn map_open_error(e: SymError) -> DecodeError {
    match e {
        SymError::IoError(io) if io.kind() == io::ErrorKind::UnexpectedEof => {
            DecodeError::Corrupt("unexpected end of file")
        }
        SymError::IoError(io) => DecodeError::Io(io.kind()),
        SymError::Unsupported(_) => DecodeError::Unsupported,
        SymError::DecodeError(what) => DecodeError::Corrupt(what),
        SymError::LimitError(what) => DecodeError::Corrupt(what),
        SymError::SeekError(_) => DecodeError::Corrupt("seek failed"),
        SymError::ResetRequired => DecodeError::Corrupt("stream changed"),
        _ => DecodeError::Corrupt("unknown error"),
    }
}

/// Converts between stream timestamps (track time base) and frames.
#[derive(Debug, Clone, Copy)]
struct TsScale {
    /// frames = ts * num / den (num = tb.numer * rate, den = tb.denom).
    num: u64,
    den: u64,
}

impl TsScale {
    fn new(tb: Option<TimeBase>, rate: u32) -> Self {
        match tb {
            Some(tb) if !(tb.numer.get() == 1 && tb.denom.get() == rate) => TsScale {
                num: u64::from(tb.numer.get()) * u64::from(rate),
                den: u64::from(tb.denom.get()),
            },
            _ => TsScale { num: 1, den: 1 },
        }
    }

    fn identity(&self) -> bool {
        self.num == self.den
    }

    fn ts_to_frames(&self, ts: i64) -> i64 {
        if self.identity() {
            return ts;
        }
        let v = i128::from(ts) * i128::from(self.num) / i128::from(self.den);
        v.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }

    /// Largest timestamp whose frame is at or before `frames` (rounds down).
    fn frames_to_ts(&self, frames: i64) -> i64 {
        if self.identity() {
            return frames;
        }
        let v = (i128::from(frames) * i128::from(self.den)).div_euclid(i128::from(self.num));
        v.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }

    fn dur_to_frames(&self, dur: u64) -> u64 {
        if self.identity() {
            return dur;
        }
        let v = u128::from(dur) * u128::from(self.num) / u128::from(self.den);
        u64::try_from(v).unwrap_or(u64::MAX)
    }
}

/// Frames decoded before a seek target so that codecs with overlapping
/// transforms reproduce exactly the samples of a linear decode.
fn seek_preroll(codec: &'static str) -> u64 {
    match codec {
        "MP3" | "MP2" => 2 * 1152,
        "AAC" => 2 * 1024,
        "OGG" => 8192,
        _ => 0,
    }
}

/// A probed file: the reader and its default audio track.
type Probed = (Box<dyn FormatReader>, Track);

struct SymphoniaDecoder {
    path: PathBuf,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    /// The decoder trims encoder delay and padding.
    gapless: bool,
    /// The stream had damage (a reader or decoder error): some readers
    /// cannot seek reliably afterwards, so the next seek reopens the file.
    reader_errors: bool,
    track_id: u32,
    info: DecoderInfo,
    scale: TsScale,
    /// Stream frame (after codec trimming) that is caller frame 0.
    origin: i64,
    /// Length in caller frames; 0 = unknown.
    length: u64,
    /// Caller frame of the next frame `read` returns.
    pos: u64,
    /// Readable window `[buf_start, buf_end)` of `decoder.last_decoded()`.
    buf_start: usize,
    buf_end: usize,
    /// Stream frame of the next decoded frame; `None` = take it from the
    /// next packet's timestamp (after open, a seek or a damaged packet).
    next_frame: Option<i64>,
    preroll: u64,
    eof: bool,
    failed: bool,
}

impl SymphoniaDecoder {
    /// Opens and probes `path`; returns the reader and its default audio
    /// track.
    fn probe(path: &Path) -> Result<Probed, DecodeError> {
        let file = File::open(path).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => DecodeError::NotFound,
            k => DecodeError::Io(k),
        })?;
        let mss = MediaSourceStream::new(Box::new(file), MediaSourceStreamOptions::default());
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        // Tags are read by the tag module; skip cover art here.
        let meta_opts = MetadataOptions::default().limit_visual_bytes(Limit::Maximum(0));
        let format = symphonia::default::get_probe()
            .probe(&hint, mss, FormatOptions::default(), meta_opts)
            .map_err(map_open_error)?;
        let track = format
            .default_track(TrackType::Audio)
            .ok_or(DecodeError::Unsupported)?
            .clone();
        Ok((format, track))
    }

    /// Creates a decoder for `track`. With `gapless`, the codec drops the
    /// encoder delay and padding the reader marked on the packets.
    fn make_decoder(track: &Track, gapless: bool) -> Result<Box<dyn AudioDecoder>, DecodeError> {
        let Some(CodecParameters::Audio(params)) = track.codec_params.as_ref() else {
            return Err(DecodeError::Unsupported);
        };
        symphonia::default::get_codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default().gapless(gapless))
            .map_err(map_open_error)
    }

    fn open(path: &Path, file_size: u64) -> Result<Self, DecodeError> {
        let (format, track) = Self::probe(path)?;
        let Some(CodecParameters::Audio(params)) = track.codec_params.as_ref() else {
            return Err(DecodeError::Unsupported);
        };
        let container = format.format_info().format;
        // An MP3 without a Xing / Info / VBRI header has no gapless data and
        // only an estimated length, at which symphonia would also cut the
        // stream: count its frames instead and let it play to the end. A
        // Xing / Info header without a frame count leaves the length unknown:
        // count the frames too (and keep its LAME delay and padding, if any).
        let mp3_frames = if params.codec == CODEC_ID_MP3
            && (track.delay.is_none() || track.num_frames.is_none())
        {
            mp3_scan(path)
        } else {
            None
        };
        // Without delay information symphonia trims nothing anyway; turning
        // gapless off also stops it from cutting at an estimated length.
        let gapless = mp3_frames.is_none() || track.delay.is_some();
        let decoder = Self::make_decoder(&track, gapless)?;
        let codec = match params.codec {
            CODEC_ID_MP3 => "MP3",
            CODEC_ID_MP2 | CODEC_ID_MP1 => "MP2",
            CODEC_ID_FLAC => "FLAC",
            CODEC_ID_VORBIS => "OGG",
            CODEC_ID_AAC => "AAC",
            CODEC_ID_ALAC => "ALAC",
            _ if container == FORMAT_ID_WAVE => "WAV",
            _ if container == FORMAT_ID_AIFF => "AIFF",
            _ => "PCM",
        };
        let dparams = decoder.codec_params();
        let sample_rate = dparams.sample_rate.or(params.sample_rate).unwrap_or(0);
        let channels = dparams
            .channels
            .as_ref()
            .or(params.channels.as_ref())
            .map(|c| c.count() as u32)
            .unwrap_or(0);

        let mut d = SymphoniaDecoder {
            path: path.to_path_buf(),
            format,
            decoder,
            gapless,
            reader_errors: false,
            track_id: track.id,
            info: DecoderInfo {
                sample_rate,
                channels,
                length_frames: 0,
                bitrate_kbps: 0,
                codec,
            },
            scale: TsScale::new(track.time_base, sample_rate.max(1)),
            origin: 0,
            length: 0,
            pos: 0,
            buf_start: 0,
            buf_end: 0,
            next_frame: None,
            preroll: seek_preroll(codec),
            eof: false,
            failed: false,
        };
        // Some streams only tell their format once decoding starts.
        if d.info.sample_rate == 0 || d.info.channels == 0 {
            d.decode_next();
            if d.info.sample_rate == 0 || d.info.channels == 0 {
                return Err(DecodeError::Corrupt("invalid stream format"));
            }
            d.scale = TsScale::new(track.time_base, d.info.sample_rate);
        }
        let rate = d.info.sample_rate;

        // Gapless window: where caller frame 0 is and how many frames follow.
        // A negative start is encoder delay that the codec already trims
        // (Vorbis); a positive one is a stream that starts later.
        d.origin = d.scale.ts_to_frames(track.start_ts.get()).max(0);
        let mut length = track
            .num_frames
            .map(|n| d.scale.dur_to_frames(n))
            .unwrap_or(0);
        if let Some(frames) = mp3_frames {
            let trim = u64::from(track.delay.unwrap_or(0)) + u64::from(track.padding.unwrap_or(0));
            length = frames.saturating_sub(trim);
        }
        if container == FORMAT_ID_ISOMP4 {
            // symphonia ignores MP4 edit lists and iTunSMPB: trim here.
            if let Some(g) = read_mp4_gapless(path, track.id) {
                let to_frames = |v: u64| -> u64 {
                    if g.timescale == 0 || g.timescale == rate {
                        v
                    } else {
                        let f = u128::from(v) * u128::from(rate) / u128::from(g.timescale);
                        u64::try_from(f).unwrap_or(u64::MAX)
                    }
                };
                let lead = to_frames(g.lead);
                d.origin = d
                    .origin
                    .saturating_add(i64::try_from(lead).unwrap_or(i64::MAX));
                if let Some(len) = g.length {
                    let len = to_frames(len);
                    length = if length > lead {
                        len.min(length - lead)
                    } else {
                        len
                    };
                } else if length > lead {
                    length -= lead;
                }
            }
        }
        if container == FORMAT_ID_ADTS && codec == "AAC" {
            // ADTS has no length field: symphonia's estimate is only a guess
            // and must not cut the stream short.
            length = 0;
        }
        d.length = length;
        d.info.length_frames = length;
        if length > 0 && file_size > 0 {
            let secs = length as f64 / f64::from(rate);
            let kbps = (file_size as f64 * 8.0 / secs / 1000.0).round();
            d.info.bitrate_kbps = kbps.clamp(0.0, 100_000.0) as u32;
        }
        // The buffer primed above (if any) must be re-windowed with the
        // final origin and length: simplest is to restart from frame 0.
        if d.buf_end > 0 || d.next_frame.is_some() {
            d.buf_start = 0;
            d.buf_end = 0;
            if !d.seek_inner(0) {
                return Err(DecodeError::Corrupt("cannot rewind stream"));
            }
        }
        Ok(d)
    }

    /// Decodes packets until a buffer with frames at or after `pos` is
    /// available (sets the readable window) or the stream ends.
    fn decode_next(&mut self) -> bool {
        let mut errors = 0u32;
        loop {
            if errors >= MAX_CONSECUTIVE_ERRORS {
                self.failed = true;
                return false;
            }
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => {
                    self.eof = true;
                    return false;
                }
                Err(SymError::IoError(e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    self.eof = true;
                    return false;
                }
                Err(SymError::IoError(_)) | Err(SymError::ResetRequired) => {
                    self.reader_errors = true;
                    self.failed = true;
                    return false;
                }
                Err(_) => {
                    self.reader_errors = true;
                    errors += 1;
                    self.next_frame = None;
                    continue;
                }
            };
            if packet.track_id != self.track_id {
                continue;
            }
            let pts = packet.pts.get();
            let trim_start = packet.trim_start.get();
            let block = packet.block_dur().get();
            let (frames, planes, rate) = match self.decoder.decode(&packet) {
                Ok(buf) => (
                    buf.frames(),
                    buf.spec().channels().count(),
                    buf.spec().rate(),
                ),
                Err(SymError::ResetRequired) => {
                    self.decoder.reset();
                    self.reader_errors = true;
                    errors += 1;
                    self.next_frame = None;
                    continue;
                }
                Err(_) => {
                    self.reader_errors = true;
                    errors += 1;
                    self.next_frame = None;
                    continue;
                }
            };
            if self.info.channels == 0 {
                self.info.channels = planes as u32;
            }
            if self.info.sample_rate == 0 {
                self.info.sample_rate = rate;
            }
            if planes != self.info.channels as usize || planes == 0 {
                // A channel-count change mid-stream: skip what cannot be
                // returned in the announced layout.
                errors += 1;
                self.next_frame = None;
                continue;
            }
            errors = 0;
            if frames == 0 {
                continue;
            }
            let start = match self.next_frame {
                Some(f) => f,
                None => {
                    // The decoder dropped `trim_start` frames if what it
                    // returned fits the packet's trimmed duration.
                    let trimmed =
                        trim_start > 0 && (frames as u64).saturating_add(trim_start) <= block;
                    let ts = if trimmed {
                        pts.saturating_add(i64::try_from(trim_start).unwrap_or(i64::MAX))
                    } else {
                        pts
                    };
                    self.scale.ts_to_frames(ts)
                }
            };
            self.next_frame = Some(start.saturating_add(frames as i64));
            // Window of this buffer in caller frames.
            let first = start.saturating_sub(self.origin); // caller frame of buffer[0]
            let pos = i64::try_from(self.pos).unwrap_or(i64::MAX);
            let lo = pos.saturating_sub(first).max(0);
            let mut hi = frames as i64;
            if self.length > 0 {
                let len = i64::try_from(self.length).unwrap_or(i64::MAX);
                if first >= len {
                    self.eof = true;
                    return false;
                }
                hi = hi.min(len - first);
            }
            if lo < hi {
                self.buf_start = lo as usize;
                self.buf_end = hi as usize;
                return true;
            }
        }
    }

    fn seek_inner(&mut self, frame: u64) -> bool {
        let frame = if self.length > 0 {
            frame.min(self.length)
        } else {
            frame
        };
        self.buf_start = 0;
        self.buf_end = 0;
        self.failed = false;
        if self.length > 0 && frame == self.length {
            self.pos = frame;
            self.eof = true;
            return true;
        }
        let target = i64::try_from(frame)
            .unwrap_or(i64::MAX)
            .saturating_add(self.origin)
            .saturating_sub(i64::try_from(self.preroll).unwrap_or(0))
            .max(0);
        if self.reader_errors && !self.reopen() {
            self.failed = true;
            return false;
        }
        let ts = Timestamp::new(self.scale.frames_to_ts(target));
        let to = SeekTo::Timestamp {
            ts,
            track_id: self.track_id,
        };
        match self.format.seek(SeekMode::Accurate, to) {
            Ok(_) => {}
            Err(SymError::SeekError(SeekErrorKind::OutOfRange)) if self.length == 0 => {
                // Beyond the end of a stream of unknown length.
                self.pos = frame;
                self.eof = true;
                return true;
            }
            Err(_) => {
                // The reader refused (e.g. a target beyond an estimated
                // length): start over and decode forward to the target.
                if !self.reopen() {
                    self.failed = true;
                    return false;
                }
            }
        }
        self.decoder.reset();
        self.next_frame = None;
        self.pos = frame;
        self.eof = false;
        true
    }

    /// Replaces the reader and decoder with fresh ones for the same file.
    fn reopen(&mut self) -> bool {
        let Ok((format, track)) = Self::probe(&self.path) else {
            return false;
        };
        if track.id != self.track_id {
            return false;
        }
        let Ok(decoder) = Self::make_decoder(&track, self.gapless) else {
            return false;
        };
        self.format = format;
        self.decoder = decoder;
        self.reader_errors = false;
        true
    }
}

impl Decoder for SymphoniaDecoder {
    fn info(&self) -> &DecoderInfo {
        &self.info
    }

    fn read(&mut self, out: &mut [f32]) -> usize {
        let ch = self.info.channels as usize;
        if ch == 0 || self.failed {
            return 0;
        }
        let mut want = out.len() / ch;
        if self.length > 0 {
            want = want
                .min(usize::try_from(self.length.saturating_sub(self.pos)).unwrap_or(usize::MAX));
        }
        let mut done = 0usize;
        while done < want {
            if self.buf_start < self.buf_end {
                let n = (self.buf_end - self.buf_start).min(want - done);
                let (a, b) = (self.buf_start, self.buf_start + n);
                let dst = &mut out[done * ch..(done + n) * ch];
                let decoder = &self.decoder;
                let ok = catch_unwind(AssertUnwindSafe(|| {
                    let buf = decoder.last_decoded();
                    if buf.frames() >= b {
                        buf.slice(a..b).copy_to_slice_interleaved(dst);
                        true
                    } else {
                        false
                    }
                }))
                .unwrap_or(false);
                if !ok {
                    self.failed = true;
                    break;
                }
                self.buf_start = b;
                self.pos += n as u64;
                done += n;
                continue;
            }
            if self.eof || self.failed {
                break;
            }
            let more = match catch_unwind(AssertUnwindSafe(|| self.decode_next())) {
                Ok(more) => more,
                Err(_) => {
                    // A parser bug: end this read; a seek starts afresh.
                    self.reader_errors = true;
                    false
                }
            };
            if !more {
                if !self.eof {
                    self.failed = true;
                }
                break;
            }
        }
        done
    }

    fn seek(&mut self, frame: u64) -> bool {
        match catch_unwind(AssertUnwindSafe(|| self.seek_inner(frame))) {
            Ok(ok) => ok,
            Err(_) => {
                self.failed = true;
                self.reader_errors = true;
                self.buf_start = 0;
                self.buf_end = 0;
                false
            }
        }
    }
}

// ---------------------------------------------------------------------------
// MP3 frame scan (files without a Xing / Info / VBRI header)
// ---------------------------------------------------------------------------

/// An MPEG audio frame header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MpegHeader {
    /// 3 = MPEG-1, 2 = MPEG-2, 0 = MPEG-2.5.
    version: u8,
    /// 1 = Layer III, 2 = Layer II, 3 = Layer I.
    layer: u8,
    sample_rate: u32,
    mono: bool,
    /// Whole frame in bytes, header included.
    size: u32,
    /// PCM frames the frame decodes to.
    samples: u32,
}

impl MpegHeader {
    fn parse(h: [u8; 4]) -> Option<Self> {
        if h[0] != 0xFF || h[1] & 0xE0 != 0xE0 {
            return None;
        }
        let version = (h[1] >> 3) & 3;
        let layer = (h[1] >> 1) & 3;
        let br_idx = usize::from(h[2] >> 4);
        let sr_idx = usize::from((h[2] >> 2) & 3);
        if version == 1 || layer == 0 || br_idx == 0 || br_idx == 15 || sr_idx == 3 {
            return None;
        }
        const RATES: [[u32; 3]; 4] = [
            [11025, 12000, 8000],
            [0, 0, 0],
            [22050, 24000, 16000],
            [44100, 48000, 32000],
        ];
        // kbit/s by bitrate index 1..=14.
        const BR_V1: [[u32; 14]; 3] = [
            [
                32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
            ], // Layer III
            [
                32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384,
            ], // Layer II
            [
                32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448,
            ], // Layer I
        ];
        const BR_V2: [[u32; 14]; 2] = [
            [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160], // Layers II, III
            [
                32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256,
            ], // Layer I
        ];
        let mpeg1 = version == 3;
        let kbps = if mpeg1 {
            BR_V1[usize::from(layer - 1)][br_idx - 1]
        } else {
            BR_V2[usize::from(layer == 3)][br_idx - 1]
        };
        let sample_rate = RATES[usize::from(version)][sr_idx];
        let pad = u32::from((h[2] >> 1) & 1);
        let bps = kbps * 1000;
        let (size, samples) = match layer {
            3 => ((12 * bps / sample_rate + pad) * 4, 384),
            2 => (144 * bps / sample_rate + pad, 1152),
            _ if mpeg1 => (144 * bps / sample_rate + pad, 1152),
            _ => (72 * bps / sample_rate + pad, 576),
        };
        Some(MpegHeader {
            version,
            layer,
            sample_rate,
            mono: h[3] >> 6 == 3,
            size,
            samples,
        })
    }

    /// Same stream parameters (a real next frame, not a false sync).
    fn compatible(&self, o: &MpegHeader) -> bool {
        self.version == o.version && self.layer == o.layer && self.sample_rate == o.sample_rate
    }

    /// Bytes of Layer III side information after the header (and CRC).
    fn side_info_len(&self) -> usize {
        match (self.version == 3, self.mono) {
            (true, true) => 17,
            (true, false) => 32,
            (false, true) => 9,
            (false, false) => 17,
        }
    }
}

/// What the first MPEG frame of a stream is, as symphonia sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mp3Tag {
    /// Audio: symphonia decodes it and only estimates the length.
    Audio,
    /// A Xing / Info or VBRI header with a frame count: the length is exact.
    Counted,
    /// A Xing / Info header without a frame count: skipped by symphonia,
    /// which then does not know the length.
    Uncounted,
}

/// Classifies the first frame (`frame` starts at its header) exactly as
/// symphonia's MP3 reader does, so the frame scan and the decoder agree on
/// where the audio starts: Layer III only, the tag right after the side
/// information (symphonia does not shift it for a CRC), the side information
/// all zero, and every field the flags announce present.
fn mp3_tag(frame: &[u8], h: &MpegHeader) -> Mp3Tag {
    if h.layer != 1 {
        return Mp3Tag::Audio;
    }
    let crc = frame.get(1).is_some_and(|b| b & 1 == 0);
    let header_size = if crc { 6 } else { 4 };
    let zeroed = |end: usize| {
        frame
            .get(header_size..end)
            .is_some_and(|s| s.iter().all(|&b| b == 0))
    };
    let at = 4 + h.side_info_len();
    if frame
        .get(at..at + 4)
        .is_some_and(|id| id == b"Xing" || id == b"Info")
        && zeroed(at)
    {
        let Some(flags) = be_u32(frame, at + 4) else {
            return Mp3Tag::Audio;
        };
        let fields = [(1, 4), (2, 4), (4, 100), (8, 4)]
            .iter()
            .filter(|(bit, _)| flags & bit != 0)
            .map(|(_, len)| len)
            .sum::<usize>();
        return if at + 8 + fields > frame.len() {
            Mp3Tag::Audio // truncated: symphonia ignores the tag
        } else if flags & 1 != 0 {
            Mp3Tag::Counted
        } else {
            Mp3Tag::Uncounted
        };
    }
    const VBRI_AT: usize = 4 + 32;
    if frame.get(VBRI_AT..VBRI_AT + 4) == Some(b"VBRI".as_slice())
        && frame.len() >= VBRI_AT + 26
        && zeroed(VBRI_AT)
        && frame.get(VBRI_AT + 4..VBRI_AT + 6) == Some([0u8, 1].as_slice())
    {
        return Mp3Tag::Counted;
    }
    Mp3Tag::Audio
}

/// Bytes of ID3v2 tags at the start of the file (there may be several).
fn id3v2_len<R: Read + Seek>(f: &mut R) -> io::Result<u64> {
    let mut start = 0u64;
    for _ in 0..4 {
        let mut b = [0u8; 10];
        f.seek(SeekFrom::Start(start))?;
        if f.read_exact(&mut b).is_err()
            || &b[..3] != b"ID3"
            || (b[6] | b[7] | b[8] | b[9]) & 0x80 != 0
        {
            break;
        }
        let size = (u64::from(b[6]) << 21)
            | (u64::from(b[7]) << 14)
            | (u64::from(b[8]) << 7)
            | u64::from(b[9]);
        start += 10 + size + if b[5] & 0x10 != 0 { 10 } else { 0 };
    }
    Ok(start)
}

/// Finds the first frame in `buf` that is followed by a compatible frame
/// (or by the end of `buf`): returns its offset and header.
fn find_frame(buf: &[u8]) -> Option<(usize, MpegHeader)> {
    for i in 0..buf.len().saturating_sub(3) {
        let Some(h) = MpegHeader::parse([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]) else {
            continue;
        };
        let next = i + h.size as usize;
        let confirmed = match buf.get(next..next + 4) {
            Some(n) => {
                MpegHeader::parse([n[0], n[1], n[2], n[3]]).is_some_and(|n| n.compatible(&h))
            }
            None => next >= buf.len(),
        };
        if confirmed {
            return Some((i, h));
        }
    }
    None
}

/// Counts the PCM frames of an MP3 by walking its frame headers (reading
/// four bytes per frame). Returns `None` if the first frame is a Xing /
/// Info / VBRI header with a frame count (symphonia then knows the exact
/// length) or the file is not MPEG audio. A Xing / Info header without a
/// count is not audio and is not counted. Damage is skipped by
/// resynchronising on the next good frame; trailing ID3v1 / APE / Lyrics3
/// tags end the count.
fn mp3_scan(path: &Path) -> Option<u64> {
    let file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut f = io::BufReader::with_capacity(1 << 16, file);
    let start = id3v2_len(&mut f).ok()?;
    let mut window = vec![0u8; 1 << 16];
    f.seek(SeekFrom::Start(start)).ok()?;
    let n = read_full(&mut f, &mut window).ok()?;
    let (first_at, first) = find_frame(&window[..n])?;
    let frame_end = n.min(first_at + first.size as usize);
    let mut pos = start + first_at as u64;
    match mp3_tag(&window[first_at..frame_end], &first) {
        Mp3Tag::Counted => return None,
        Mp3Tag::Uncounted => pos += u64::from(first.size),
        Mp3Tag::Audio => {}
    }
    let mut total = 0u64;
    f.seek(SeekFrom::Start(pos)).ok()?;
    let mut hdr = [0u8; 4];
    let mut resync = Vec::with_capacity(8192 + 3);
    // `f` is positioned at `pos` at the top of the loop.
    while pos + 4 <= len {
        if f.read_exact(&mut hdr).is_err() {
            break;
        }
        match MpegHeader::parse(hdr) {
            Some(h) if h.compatible(&first) && pos + u64::from(h.size) <= len => {
                total += u64::from(h.samples);
                pos += u64::from(h.size);
                f.seek_relative(i64::from(h.size) - 4).ok()?;
            }
            _ => {
                // Trailing tags end the audio; anything else is damage:
                // look for the next good frame within 8 KiB.
                if &hdr[..3] == b"TAG" || &hdr == b"APET" || &hdr == b"LYRI" {
                    break;
                }
                let k = read_full(&mut f, &mut window[..8192]).ok()?;
                resync.clear();
                resync.extend_from_slice(&hdr[1..]);
                resync.extend_from_slice(&window[..k]);
                match find_frame(&resync) {
                    Some((i, h)) if h.compatible(&first) => {
                        pos += 1 + i as u64;
                        f.seek(SeekFrom::Start(pos)).ok()?;
                    }
                    _ => break,
                }
            }
        }
    }
    (total > 0).then_some(total)
}

/// Reads until `buf` is full or the end of the input; returns bytes read.
fn read_full<R: Read>(f: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

// ---------------------------------------------------------------------------
// MP4 gapless information (edit list / iTunSMPB)
// ---------------------------------------------------------------------------

/// Encoder delay and real length of an MP4 audio track, in media time units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Mp4Gapless {
    /// Media timescale (`mdhd`) the values below are in.
    timescale: u32,
    /// Leading media frames to drop (encoder delay).
    lead: u64,
    /// Frames to keep after the lead; `None` = until the end.
    length: Option<u64>,
}

#[derive(Debug, Default)]
struct Mp4Track {
    id: u32,
    media_timescale: u32,
    media_duration: u64,
    /// First non-empty edit: (segment duration in movie units, media time).
    edit: Option<(u64, i64)>,
}

#[derive(Debug, Default)]
struct Mp4Scan {
    movie_timescale: u32,
    tracks: Vec<Mp4Track>,
    /// (delay, padding, length) from the iTunSMPB tag.
    itunsmpb: Option<(u64, u64, u64)>,
}

/// Largest leaf box read into memory; bigger ones are skipped.
const MP4_MAX_LEAF: u64 = 1 << 20;

fn read_mp4_gapless(path: &Path, track_id: u32) -> Option<Mp4Gapless> {
    let mut f = File::open(path).ok()?;
    let end = f.metadata().ok()?.len();
    let mut scan = Mp4Scan::default();
    let mut leaf = Vec::new();
    mp4_walk(&mut f, 0, end, 0, &mut scan, &mut leaf, None).ok()?;
    let track = scan.tracks.iter().find(|t| t.id == track_id)?;
    mp4_gapless_from(&scan, track)
}

fn mp4_gapless_from(scan: &Mp4Scan, track: &Mp4Track) -> Option<Mp4Gapless> {
    let timescale = track.media_timescale;
    if timescale == 0 {
        return None;
    }
    let from_edit = |(seg, media_time): (u64, i64)| -> Mp4Gapless {
        let lead = u64::try_from(media_time).unwrap_or(0);
        let avail = track.media_duration.saturating_sub(lead);
        let mt = scan.movie_timescale;
        let length = if mt == 0 || seg == 0 {
            None
        } else {
            // Segment duration is in movie units, often milliseconds: when
            // that rounding explains the difference to the media duration,
            // the media duration is the exact value.
            let conv = u128::from(seg) * u128::from(timescale) / u128::from(mt);
            let conv = u64::try_from(conv).unwrap_or(u64::MAX);
            let tick = u64::from(timescale).div_ceil(u64::from(mt));
            if avail > 0 && conv.abs_diff(avail) <= tick {
                Some(avail)
            } else if avail > 0 {
                Some(conv.min(avail))
            } else {
                Some(conv)
            }
        };
        Mp4Gapless {
            timescale,
            lead,
            length,
        }
    };
    match (track.edit, scan.itunsmpb) {
        (Some(edit), _) if edit.1 > 0 => Some(from_edit(edit)),
        (_, Some((delay, _padding, length))) if delay > 0 || length > 0 => Some(Mp4Gapless {
            timescale,
            lead: delay,
            length: (length > 0).then_some(length),
        }),
        (Some(edit), _) => Some(from_edit(edit)),
        _ => None,
    }
}

fn be_u32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4)
        .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be_u64(b: &[u8], at: usize) -> Option<u64> {
    let hi = be_u32(b, at)?;
    let lo = be_u32(b, at + 4)?;
    Some((u64::from(hi) << 32) | u64::from(lo))
}

/// Walks the boxes in `[start, end)`. `freeform` collects the children of a
/// `----` box: (mean, name) seen so far.
fn mp4_walk(
    f: &mut File,
    start: u64,
    end: u64,
    depth: u32,
    scan: &mut Mp4Scan,
    leaf: &mut Vec<u8>,
    mut freeform: Option<&mut (bool, bool)>,
) -> io::Result<()> {
    if depth > 8 {
        return Ok(());
    }
    let mut at = start;
    while at.checked_add(8).is_some_and(|x| x <= end) {
        let mut hdr = [0u8; 16];
        f.seek(SeekFrom::Start(at))?;
        f.read_exact(&mut hdr[..8])?;
        let mut size = u64::from(u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]));
        let kind = [hdr[4], hdr[5], hdr[6], hdr[7]];
        let mut hlen = 8u64;
        if size == 1 {
            if at + 16 > end {
                break;
            }
            f.read_exact(&mut hdr[8..16])?;
            size = u64::from_be_bytes([
                hdr[8], hdr[9], hdr[10], hdr[11], hdr[12], hdr[13], hdr[14], hdr[15],
            ]);
            hlen = 16;
        } else if size == 0 {
            size = end - at;
        }
        if size < hlen || at.checked_add(size).is_none_or(|x| x > end) {
            break; // damaged box: stop, keep what was found
        }
        let body = at + hlen;
        let box_end = at + size;
        match &kind {
            b"moov" | b"mdia" | b"edts" | b"udta" | b"ilst" => {
                mp4_walk(f, body, box_end, depth + 1, scan, leaf, None)?;
            }
            b"trak" => {
                scan.tracks.push(Mp4Track::default());
                mp4_walk(f, body, box_end, depth + 1, scan, leaf, None)?;
            }
            b"meta" => {
                // ISO meta is a full box (4 bytes of version/flags before
                // the children); QuickTime's is not.
                let mut peek = [0u8; 8];
                f.seek(SeekFrom::Start(body))?;
                let full = f.read_exact(&mut peek).is_ok() && &peek[4..8] != b"hdlr";
                let child = if full { body + 4 } else { body };
                mp4_walk(f, child, box_end, depth + 1, scan, leaf, None)?;
            }
            b"----" => {
                let mut seen = (false, false);
                mp4_walk(f, body, box_end, depth + 1, scan, leaf, Some(&mut seen))?;
            }
            b"mvhd" | b"tkhd" | b"mdhd" | b"elst" | b"mean" | b"name" | b"data" => {
                let len = box_end - body;
                if len <= MP4_MAX_LEAF {
                    leaf.clear();
                    leaf.resize(len as usize, 0);
                    f.seek(SeekFrom::Start(body))?;
                    f.read_exact(leaf)?;
                    mp4_leaf(&kind, leaf, scan, freeform.as_deref_mut());
                }
            }
            _ => {}
        }
        at = box_end;
    }
    Ok(())
}

fn mp4_leaf(kind: &[u8; 4], b: &[u8], scan: &mut Mp4Scan, freeform: Option<&mut (bool, bool)>) {
    let version = b.first().copied().unwrap_or(0);
    match kind {
        b"mvhd" => {
            let ts = if version == 1 {
                be_u32(b, 20)
            } else {
                be_u32(b, 12)
            };
            scan.movie_timescale = ts.unwrap_or(0);
        }
        b"tkhd" => {
            let id = if version == 1 {
                be_u32(b, 20)
            } else {
                be_u32(b, 12)
            };
            if let (Some(t), Some(id)) = (scan.tracks.last_mut(), id) {
                t.id = id;
            }
        }
        b"mdhd" => {
            let (ts, dur) = if version == 1 {
                (be_u32(b, 20), be_u64(b, 24))
            } else {
                (be_u32(b, 12), be_u32(b, 16).map(u64::from))
            };
            if let Some(t) = scan.tracks.last_mut() {
                t.media_timescale = ts.unwrap_or(0);
                t.media_duration = dur.unwrap_or(0);
            }
        }
        b"elst" => {
            let Some(t) = scan.tracks.last_mut() else {
                return;
            };
            let count = be_u32(b, 4).unwrap_or(0) as usize;
            let entry = if version == 1 { 20 } else { 12 };
            for i in 0..count.min(b.len() / entry) {
                let at = 8 + i * entry;
                let (seg, media_time) = if version == 1 {
                    match (be_u64(b, at), be_u64(b, at + 8)) {
                        (Some(s), Some(m)) => (s, m as i64),
                        _ => break,
                    }
                } else {
                    match (be_u32(b, at), be_u32(b, at + 4)) {
                        (Some(s), Some(m)) => (u64::from(s), i64::from(m as i32)),
                        _ => break,
                    }
                };
                if media_time >= 0 {
                    t.edit = Some((seg, media_time));
                    break; // first non-empty edit
                }
            }
        }
        b"mean" => {
            if let Some(ff) = freeform {
                ff.0 = b.get(4..) == Some(b"com.apple.iTunes".as_slice());
            }
        }
        b"name" => {
            if let Some(ff) = freeform {
                ff.1 = b.get(4..) == Some(b"iTunSMPB".as_slice());
            }
        }
        b"data" => {
            if let Some(&mut (true, true)) = freeform {
                if let Some(v) = b.get(8..).and_then(parse_itunsmpb) {
                    scan.itunsmpb = Some(v);
                }
            }
        }
        _ => {}
    }
}

/// Parses " 00000000 DELAY PADDING LENGTH ..." (hexadecimal fields).
fn parse_itunsmpb(text: &[u8]) -> Option<(u64, u64, u64)> {
    let text = std::str::from_utf8(text).ok()?;
    let mut it = text.split_ascii_whitespace();
    let _zero = it.next()?;
    let delay = u64::from_str_radix(it.next()?, 16).ok()?;
    let padding = u64::from_str_radix(it.next()?, 16).ok()?;
    let length = u64::from_str_radix(it.next()?, 16).ok()?;
    Some((delay, padding, length))
}

#[cfg(test)]
#[path = "decoder_tests.rs"]
mod tests;
