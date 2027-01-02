//! Tag reading (lofty), cover art, embedded lyrics, the tag cache and the
//! background tag loader.
//!
//! # Reading
//!
//! [`read`] returns the title, artist, album, album artist, year, disc and
//! track numbers and the audio properties of a file, or `None` when the file
//! cannot be read as audio (the caller then shows the file name).
//! Supported: MP3 (ID3v2, APE, ID3v1), FLAC, Ogg Vorbis, Opus, Speex, MP4 /
//! M4A, WAV (RIFF INFO or ID3v2), AIFF (ID3v2), AAC (ADTS), Monkey's Audio,
//! WavPack and Musepack. WMA is not supported by lofty: `read` returns `None`.
//!
//! Where a file carries several tags, ID3v2 wins over APE, which wins over
//! ID3v1, field by field: an empty ID3v2 title falls back to the next tag.
//! Control characters become spaces; surrounding whitespace and NULs are
//! trimmed.
//!
//! # Legacy CJK text
//!
//! ID3v1, ID3v2 frames declared ISO-8859-1, and RIFF INFO chunks written by
//! old Chinese or Japanese software hold GBK, Big5 or Shift-JIS bytes. lofty
//! decodes ISO-8859-1 one byte per code point (U+0000..U+00FF), so the
//! original bytes are recovered exactly and decoded again: ASCII and UTF-8 as
//! they are, a confidently detected CJK code page, else Windows-1252 (so
//! `"Don’t"` written by Windows keeps its curly quote). lofty drops RIFF INFO
//! values that are not UTF-8, so WAV INFO chunks are read here directly. A
//! 30-byte ID3v1 field that cut a double-byte character in half loses only
//! the broken half.
//!
//! Every text field then goes through [`text::repair_latin1_mojibake`], which
//! also fixes legacy text that old converters stored as "Unicode" (UTF-16 or
//! UTF-8 ID3v2 frames, APE, Vorbis comments, MP4 atoms) and leaves real
//! Western text such as `"Renée"` alone.
//!
//! # Robustness
//!
//! Every lofty call runs inside `catch_unwind`: a corrupt file can make the
//! parser panic, never the app. lofty rejects a file's whole tag when one
//! item is malformed (a frame declared UTF-8 that holds GBK, a bad encoding
//! byte, UTF-16 without a BOM); [`read`] then takes the audio properties from
//! lofty and salvages the ID3v2 text frames and the ID3v1 tag itself.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use lofty::aac::AacFile;
use lofty::ape::{ApeFile, ApeTag};
use lofty::config::{ParseOptions, ParsingMode};
use lofty::file::{AudioFile, FileType};
use lofty::flac::FlacFile;
use lofty::id3::v1::Id3v1Tag;
use lofty::id3::v2::{
    Frame, Id3v2Tag, SyncTextContentType, SynchronizedTextFrame, TimestampFormat,
};
use lofty::iff::aiff::AiffFile;
use lofty::iff::wav::WavFile;
use lofty::mp4::{AtomData, AtomIdent, Ilst, Mp4File};
use lofty::mpeg::MpegFile;
use lofty::musepack::MpcFile;
use lofty::ogg::tag::VorbisComments;
use lofty::ogg::{OggPictureStorage, OpusFile, SpeexFile, VorbisFile};
use lofty::picture::{Picture, PictureType};
use lofty::probe::Probe;
use lofty::properties::FileProperties;
use lofty::tag::{Accessor, ItemValue};
use lofty::wavpack::WavPackFile;
use lofty::TextEncoding;

use crate::ogg;
use crate::paths::{self, FileStat};
use crate::text::{self, Encoding};
use crate::track::TagFields;

#[cfg(test)]
#[path = "tags_tests.rs"]
mod tests;

/// Folder images larger than this are ignored.
const MAX_FOLDER_IMAGE: u64 = 16 << 20;

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// Cover art: the encoded image and its MIME type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cover {
    /// The encoded image (JPEG, PNG, BMP, GIF or WebP).
    pub bytes: Vec<u8>,
    /// `"image/jpeg"`, `"image/png"`, `"image/bmp"`, `"image/gif"` or
    /// `"image/webp"`, from the magic bytes. An embedded picture whose magic
    /// is unknown keeps the `image/*` type its tag declares (lower-cased).
    pub mime: String,
}

// ---------------------------------------------------------------------------
// Small text helpers
// ---------------------------------------------------------------------------

/// The bytes behind text lofty decoded as ISO-8859-1 (one byte per code
/// point), or `None` if `s` has a code point above U+00FF.
fn latin1_bytes(s: &str) -> Option<Vec<u8>> {
    s.chars().map(|c| u8::try_from(u32::from(c)).ok()).collect()
}

/// Decodes a field that claims to be Latin-1 (ID3v1, ID3v2 encoding 0, RIFF
/// INFO). Old Chinese / Japanese software wrote the ANSI code page there and
/// some software writes UTF-8, so: ASCII / UTF-8 as is, a confidently
/// detected CJK encoding, else Windows-1252. `fixed_width` = ID3v1-style
/// field padded to a fixed size, where a long CJK string may be cut in the
/// middle of a character. The field ends at the first NUL.
fn decode_8bit_field(raw: &[u8], fixed_width: bool) -> String {
    let nul = raw.iter().position(|&b| b == 0);
    let full = nul.is_none();
    let raw = &raw[..nul.unwrap_or(raw.len())];
    if let Ok(s) = std::str::from_utf8(raw) {
        return s.to_owned();
    }
    let enc = text::detect(raw);
    if fixed_width
        && full
        && raw.len() >= 3
        && raw[raw.len() - 1] >= 0x81
        && enc != Encoding::Gbk
        && enc != Encoding::Big5
    {
        // The field may have cut a double-byte character in half. Then the
        // whole field is not valid GBK / Big5 and detect() settles for a poor
        // reading (Shift-JIS halfwidth katakana, Latin-1). Accept the reading
        // without the last byte if, in that encoding, exactly the last byte
        // was the problem.
        let cut = &raw[..raw.len() - 1];
        let cut_enc = text::detect(cut);
        if cut_enc.is_cjk() && cut_enc != enc {
            let whole = text::decode(raw, cut_enc);
            if whole.ends_with(char::REPLACEMENT_CHARACTER) {
                let head = text::decode(cut, cut_enc);
                if !head.contains(char::REPLACEMENT_CHARACTER) {
                    return head.into_owned();
                }
            }
        }
    }
    if enc.is_cjk() {
        text::decode(raw, enc).into_owned()
    } else {
        text::decode(raw, Encoding::Latin1).into_owned()
    }
}

/// [`decode_8bit_field`] for text lofty decoded as ISO-8859-1. Several
/// NUL-separated values (ID3v2.4) are decoded one by one and joined with a
/// space.
fn decode_latin1_text(s: &str, fixed_width: bool) -> String {
    let Some(raw) = latin1_bytes(s) else {
        return s.to_owned();
    };
    if !raw.contains(&0) {
        return decode_8bit_field(&raw, fixed_width);
    }
    let mut out = String::new();
    for part in raw.split(|&b| b == 0).filter(|p| !p.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&decode_8bit_field(part, false));
    }
    out
}

/// A display field: repairs legacy CJK text that reached the tag as
/// "Unicode", turns control characters into spaces and trims.
fn clean_field(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    let repaired = if s.is_ascii() {
        Cow::Borrowed(s)
    } else {
        text::repair_latin1_mojibake(s)
    };
    let trimmed = text::trim(&repaired);
    if !trimmed.chars().any(char::is_control) {
        return trimmed.to_owned();
    }
    let spaced: String = trimmed
        .chars()
        .map(|c| if u32::from(c) < 0x20 { ' ' } else { c })
        .collect();
    text::trim(&spaced).to_owned()
}

/// Leading decimal number of `"3"`, `" 3/12"`, `"03 of 12"` (after spaces and
/// tabs); `None` if there is none. Saturates instead of overflowing.
fn leading_digits(s: &str) -> Option<u64> {
    let digits = s
        .trim_start_matches([' ', '\t'])
        .bytes()
        .take_while(u8::is_ascii_digit);
    let mut any = false;
    let mut v: u64 = 0;
    for d in digits {
        any = true;
        v = v.saturating_mul(10).saturating_add(u64::from(d - b'0'));
    }
    any.then_some(v)
}

/// [`leading_digits`], or 0 if there is none or it exceeds `max`.
fn leading_number(s: &str, max: u64) -> i32 {
    match leading_digits(s) {
        Some(v) if v <= max => i32::try_from(v).unwrap_or(0),
        _ => 0,
    }
}

/// A track number: [`leading_digits`] clamped to 9999.
fn track_number(s: &str) -> i32 {
    leading_digits(s).map_or(0, |v| v.min(9999) as i32)
}

/// Year of a date string: the first run of exactly four digits (`"2004"`,
/// `"2004-05-01"`, `"05/01/2004"`); 0 if none.
fn year_of(s: &str) -> i32 {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i - start == 4 {
            let y = leading_number(&s[start..i], 9999);
            if y > 0 {
                return y;
            }
        }
    }
    0
}

/// A year from a tag's year / date value as TagLib reads it (the leading
/// number), 0 unless it is in 1..=9999.
fn year_number(s: &str) -> i32 {
    leading_number(s, 9999)
}

/// Joins values with `sep`, skipping empty ones.
fn join_nonempty<'a>(values: impl Iterator<Item = &'a str>, sep: &str) -> String {
    let mut out = String::new();
    for v in values.filter(|v| !v.is_empty()) {
        if !out.is_empty() {
            out.push_str(sep);
        }
        out.push_str(v);
    }
    out
}

/// The first value that is not empty once cleaned.
fn first_clean<'a>(values: impl Iterator<Item = &'a str>) -> String {
    values
        .map(clean_field)
        .find(|v| !v.is_empty())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Opening files
// ---------------------------------------------------------------------------

/// Why a file yielded nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadError {
    /// Could not be opened (missing, locked, permissions, a directory): may
    /// work next time, so it is not cached.
    Io,
    /// Opened, but not audio lofty can read.
    Unsupported,
}

/// What to parse.
#[derive(Debug, Clone, Copy)]
struct Want {
    properties: bool,
    tags: bool,
    pictures: bool,
}

/// A file parsed by lofty, by container.
enum Parsed {
    Mpeg(MpegFile),
    Flac(FlacFile),
    Vorbis(VorbisFile),
    Opus(OpusFile),
    Speex(SpeexFile),
    Mp4(Mp4File),
    Wav(WavFile),
    Aiff(AiffFile),
    Aac(AacFile),
    Ape(ApeFile),
    WavPack(WavPackFile),
    Mpc(MpcFile),
    /// An Ogg file whose tags [`crate::ogg`] read.
    Ogg(VorbisComments, FileProperties),
}

impl Parsed {
    fn id3v2(&self) -> Option<&Id3v2Tag> {
        match self {
            Parsed::Mpeg(f) => f.id3v2(),
            Parsed::Flac(f) => f.id3v2(),
            Parsed::Wav(f) => f.id3v2(),
            Parsed::Aiff(f) => f.id3v2(),
            Parsed::Aac(f) => f.id3v2(),
            Parsed::Ape(f) => f.id3v2(),
            Parsed::Mpc(f) => f.id3v2(),
            _ => None,
        }
    }

    fn id3v1(&self) -> Option<&Id3v1Tag> {
        match self {
            Parsed::Mpeg(f) => f.id3v1(),
            Parsed::Aac(f) => f.id3v1(),
            Parsed::Ape(f) => f.id3v1(),
            Parsed::WavPack(f) => f.id3v1(),
            Parsed::Mpc(f) => f.id3v1(),
            _ => None,
        }
    }

    fn ape(&self) -> Option<&ApeTag> {
        match self {
            Parsed::Mpeg(f) => f.ape(),
            Parsed::Ape(f) => f.ape(),
            Parsed::WavPack(f) => f.ape(),
            Parsed::Mpc(f) => f.ape(),
            _ => None,
        }
    }

    fn xiph(&self) -> Option<&VorbisComments> {
        match self {
            Parsed::Flac(f) => f.vorbis_comments(),
            Parsed::Vorbis(f) => Some(f.vorbis_comments()),
            Parsed::Opus(f) => Some(f.vorbis_comments()),
            Parsed::Speex(f) => Some(f.vorbis_comments()),
            Parsed::Ogg(tags, _) => Some(tags),
            _ => None,
        }
    }

    fn mp4(&self) -> Option<&Ilst> {
        match self {
            Parsed::Mp4(f) => f.ilst(),
            _ => None,
        }
    }

    /// FLAC PICTURE blocks (pictures in Vorbis comments are on the tag).
    fn flac_pictures(&self) -> impl Iterator<Item = &Picture> {
        let pictures = match self {
            Parsed::Flac(f) => f.pictures(),
            _ => &[],
        };
        pictures.iter().map(|(p, _)| p)
    }

    fn properties(&self) -> FileProperties {
        match self {
            Parsed::Mpeg(f) => (*f.properties()).into(),
            Parsed::Flac(f) => (*f.properties()).into(),
            Parsed::Vorbis(f) => (*f.properties()).into(),
            Parsed::Opus(f) => (*f.properties()).into(),
            Parsed::Speex(f) => (*f.properties()).into(),
            Parsed::Mp4(f) => f.properties().clone().into(),
            Parsed::Wav(f) => (*f.properties()).into(),
            Parsed::Aiff(f) => f.properties().clone().into(),
            Parsed::Aac(f) => (*f.properties()).into(),
            Parsed::Ape(f) => f.properties().clone().into(),
            Parsed::WavPack(f) => (*f.properties()).into(),
            Parsed::Mpc(f) => f.properties().clone().into(),
            Parsed::Ogg(_, p) => p.clone(),
        }
    }

    /// `r` is an Ogg file that lofty does not know (`known` is `None`) or
    /// found no tags in: what [`crate::ogg`] reads, with the properties that
    /// are known.
    fn ogg<R: Read + Seek>(r: &mut R, known: Option<&Parsed>) -> Option<Parsed> {
        if !ogg::is_ogg(r) {
            return None;
        }
        let t = ogg::read(r)?;
        let properties = known.map_or_else(
            || {
                let duration = Duration::from_secs_f64(t.duration);
                let some = |n: u32| (n > 0).then_some(n);
                let channels = (t.channels > 0).then_some(t.channels);
                FileProperties::new(
                    duration,
                    None,
                    None,
                    some(t.sample_rate),
                    (t.bits > 0).then_some(t.bits),
                    channels,
                    None,
                )
            },
            Parsed::properties,
        );
        let mut tags = VorbisComments::default();
        for (k, v) in t.comments {
            tags.push(k, v);
        }
        Some(Parsed::Ogg(tags, properties))
    }
}

/// An opened file: lofty's view plus the RIFF INFO chunk read here.
struct Opened {
    parsed: Parsed,
    /// Raw RIFF INFO items of a WAV file (id, value bytes), in file order.
    riff_info: Vec<([u8; 4], Vec<u8>)>,
    /// Set when lofty rejected the tags: what [`salvage_id3`] recovered.
    salvaged: Option<Salvaged>,
}

fn parse_as<R: Read + Seek>(
    file_type: FileType,
    reader: &mut R,
    options: ParseOptions,
) -> Option<Parsed> {
    fn ok<T, E>(r: Result<T, E>) -> Option<T> {
        r.ok()
    }
    Some(match file_type {
        FileType::Mpeg => Parsed::Mpeg(ok(MpegFile::read_from(reader, options))?),
        FileType::Flac => Parsed::Flac(ok(FlacFile::read_from(reader, options))?),
        FileType::Vorbis => Parsed::Vorbis(ok(VorbisFile::read_from(reader, options))?),
        FileType::Opus => Parsed::Opus(ok(OpusFile::read_from(reader, options))?),
        FileType::Speex => Parsed::Speex(ok(SpeexFile::read_from(reader, options))?),
        FileType::Mp4 => Parsed::Mp4(ok(Mp4File::read_from(reader, options))?),
        FileType::Wav => Parsed::Wav(ok(WavFile::read_from(reader, options))?),
        FileType::Aiff => Parsed::Aiff(ok(AiffFile::read_from(reader, options))?),
        FileType::Aac => Parsed::Aac(ok(AacFile::read_from(reader, options))?),
        FileType::Ape => Parsed::Ape(ok(ApeFile::read_from(reader, options))?),
        FileType::WavPack => Parsed::WavPack(ok(WavPackFile::read_from(reader, options))?),
        FileType::Mpc => Parsed::Mpc(ok(MpcFile::read_from(reader, options))?),
        _ => return None,
    })
}

/// Opens and parses `path` read-only; the container is recognised by content
/// first, by extension second. If lofty rejects the tags (when both tags and
/// properties are wanted), the file is parsed again without them and the ID3
/// text is salvaged, so one malformed frame does not hide the others.
fn open(path: &str, want: Want) -> Result<Opened, ReadError> {
    if path.is_empty() {
        return Err(ReadError::Io);
    }
    // std opens with full sharing on Windows, so the decoder can open the
    // same file meanwhile.
    let file = File::open(Path::new(path)).map_err(|_| ReadError::Io)?;
    match file.metadata() {
        Ok(m) if m.is_file() => {}
        _ => return Err(ReadError::Io),
    }
    let mut options = ParseOptions::new()
        .parsing_mode(ParsingMode::Relaxed)
        .read_properties(want.properties)
        .read_tags(want.tags)
        .read_cover_art(want.pictures);

    let mut probe = Probe::new(BufReader::new(file)).options(options);
    if let Some(by_ext) = FileType::from_path(Path::new(path)) {
        probe = probe.set_file_type(by_ext);
    }
    // Content first, extension as the fallback.
    let probe = probe.guess_file_type().map_err(|_| ReadError::Io)?;
    let file_type = probe.file_type();
    let mut reader = probe.into_inner();

    if reader.seek(SeekFrom::Start(0)).is_err() {
        return Err(ReadError::Io);
    }
    let mut salvaged = None;
    let parsed = file_type.and_then(|t| parse_as(t, &mut reader, options));
    let untagged = |p: &Parsed| p.xiph().is_some_and(|x| x.items().len() == 0);
    let parsed = match parsed {
        Some(p) if want.tags && untagged(&p) => {
            Some(Parsed::ogg(&mut reader, Some(&p)).unwrap_or(p))
        }
        None => Parsed::ogg(&mut reader, None),
        p => p,
    };
    let parsed = match (parsed, file_type) {
        (Some(p), _) => p,
        // lofty rejects the whole file when one tag item is malformed (a
        // frame declared UTF-8 holding GBK, a bad encoding byte, UTF-16
        // without a BOM). Read the audio without tags and salvage the
        // ID3 text frames here.
        (None, Some(file_type)) if want.properties && want.tags => {
            if reader.seek(SeekFrom::Start(0)).is_err() {
                return Err(ReadError::Io);
            }
            let p = parse_as(file_type, &mut reader, options.read_tags(false))
                .ok_or(ReadError::Unsupported)?;
            salvaged = Some(salvage_id3(&mut reader));
            p
        }
        (None, _) => return Err(ReadError::Unsupported),
    };

    let riff_info = if want.tags && matches!(parsed, Parsed::Wav(_)) {
        read_riff_info(&mut reader).unwrap_or_default()
    } else {
        Vec::new()
    };
    Ok(Opened {
        parsed,
        riff_info,
        salvaged,
    })
}

/// Runs `f`, turning a panic inside (lofty on a corrupt file) into `None`.
fn fenced<T>(f: impl FnOnce() -> T) -> Option<T> {
    panic::catch_unwind(AssertUnwindSafe(f)).ok()
}

// ---------------------------------------------------------------------------
// RIFF INFO
// ---------------------------------------------------------------------------

/// Largest INFO list read; real ones are a few hundred bytes.
const MAX_RIFF_INFO: u32 = 1 << 20;
/// Chunks walked before giving up on a malformed file.
const MAX_RIFF_CHUNKS: usize = 4096;

/// The items of the first `LIST`/`INFO` chunk of a RIFF WAVE file, values as
/// raw bytes (lofty drops values that are not UTF-8).
fn read_riff_info<R: Read + Seek>(r: &mut R) -> io::Result<Vec<([u8; 4], Vec<u8>)>> {
    let mut items = Vec::new();
    r.seek(SeekFrom::Start(0))?;
    let mut head = [0u8; 12];
    r.read_exact(&mut head)?;
    if &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
        return Ok(items);
    }
    for _ in 0..MAX_RIFF_CHUNKS {
        let mut ch = [0u8; 8];
        if r.read_exact(&mut ch).is_err() {
            break;
        }
        let size = u32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]);
        let padded = u64::from(size) + u64::from(size & 1);
        if &ch[0..4] == b"LIST" && size >= 4 && size - 4 <= MAX_RIFF_INFO {
            let mut body = vec![0u8; size as usize];
            if r.read_exact(&mut body).is_err() {
                break;
            }
            if size & 1 == 1 {
                let _ = r.seek(SeekFrom::Current(1));
            }
            if &body[0..4] == b"INFO" {
                parse_info_items(&body[4..], &mut items);
                break;
            }
            continue;
        }
        let Ok(offset) = i64::try_from(padded) else {
            break;
        };
        if r.seek(SeekFrom::Current(offset)).is_err() {
            break;
        }
    }
    Ok(items)
}

fn parse_info_items(mut b: &[u8], items: &mut Vec<([u8; 4], Vec<u8>)>) {
    while b.len() >= 8 {
        let id = [b[0], b[1], b[2], b[3]];
        let size = u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as usize;
        b = &b[8..];
        let value = &b[..size.min(b.len())];
        if id.iter().all(|c| c.is_ascii_graphic() || *c == b' ') {
            items.push((id, value.to_vec()));
        }
        let skip = size.saturating_add(size & 1);
        if skip >= b.len() {
            break;
        }
        b = &b[skip..];
    }
}

fn riff_value<'a>(info: &'a [([u8; 4], Vec<u8>)], id: &[u8; 4]) -> Option<&'a [u8]> {
    info.iter()
        .find(|(k, v)| k == id && v.iter().any(|&b| b != 0))
        .map(|(_, v)| v.as_slice())
}

// ---------------------------------------------------------------------------
// Salvage: ID3 text when lofty rejects a file's tags
// ---------------------------------------------------------------------------

/// Largest ID3v2 tag read by the salvage reader (covers usually come after
/// the text frames; the rest of a bigger tag is ignored).
const MAX_SALVAGE_TAG: usize = 4 << 20;

/// ID3 text recovered without lofty.
#[derive(Debug, Default)]
struct Salvaged {
    /// ID3v2 text frames (v2.2 ids upgraded, `TYER` → `TDRC`), decoded but
    /// not cleaned, in file order.
    frames: Vec<([u8; 4], String)>,
    /// The raw ID3v1 block (128 bytes starting with `TAG`), if any.
    id3v1: Option<Vec<u8>>,
}

impl Salvaged {
    fn text(&self, id: &[u8; 4]) -> String {
        first_clean(
            self.frames
                .iter()
                .filter(|(k, _)| k == id)
                .map(|(_, v)| v.as_str()),
        )
    }

    /// An ID3v1 field (offset into the 128-byte block, 30 bytes).
    fn v1_field(&self, offset: usize) -> String {
        self.id3v1.as_ref().map_or_else(String::new, |b| {
            let raw = &b[offset..offset + 30];
            clean_field(&decode_8bit_field(raw, true))
        })
    }

    fn v1_year(&self) -> i32 {
        self.id3v1
            .as_ref()
            .map_or(0, |b| match std::str::from_utf8(&b[93..97]) {
                Ok(y) if y.bytes().all(|c| c.is_ascii_digit()) => year_number(y),
                _ => 0,
            })
    }

    fn v1_track(&self) -> i32 {
        self.id3v1
            .as_ref()
            .map_or(0, |b| if b[125] == 0 { i32::from(b[126]) } else { 0 })
    }
}

/// Removes ID3v2 unsynchronisation (`FF 00` → `FF`).
fn unsynchronise(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut prev_ff = false;
    for &b in data {
        if !(prev_ff && b == 0) {
            out.push(b);
        }
        prev_ff = b == 0xFF;
    }
    out
}

fn synchsafe(b: &[u8]) -> usize {
    b.iter()
        .fold(0usize, |acc, &x| (acc << 7) | usize::from(x & 0x7F))
}

/// Decodes UTF-16 that may hold several BOM-prefixed, NUL-separated strings.
fn decode_utf16_values(data: &[u8], mut big_endian: bool) -> String {
    let mut out = String::new();
    for value in data
        .chunks_exact(2)
        .collect::<Vec<_>>()
        .split(|u| u == &[0, 0])
    {
        let mut units = value;
        match units.first() {
            Some([0xFF, 0xFE]) => {
                big_endian = false;
                units = &units[1..];
            }
            Some([0xFE, 0xFF]) => {
                big_endian = true;
                units = &units[1..];
            }
            _ => {}
        }
        if units.is_empty() {
            continue;
        }
        let words = units.iter().map(|u| {
            if big_endian {
                u16::from_be_bytes([u[0], u[1]])
            } else {
                u16::from_le_bytes([u[0], u[1]])
            }
        });
        if !out.is_empty() {
            out.push(' ');
        }
        out.extend(char::decode_utf16(words).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)));
    }
    out
}

/// The text of an ID3v2 text frame body (encoding byte + text). Frames that
/// declare UTF-8 but are not get the legacy 8-bit treatment.
fn decode_id3_text(body: &[u8]) -> String {
    let Some((&enc, data)) = body.split_first() else {
        return String::new();
    };
    match enc {
        1 => decode_utf16_values(data, false),
        2 => decode_utf16_values(data, true),
        _ => {
            let mut out = String::new();
            for part in data.split(|&b| b == 0).filter(|p| !p.is_empty()) {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(&decode_8bit_field(part, false));
            }
            out
        }
    }
}

/// The v2.4 id of a v2.2 / v2.3 text frame the reader uses.
fn upgrade_frame_id(id: &[u8]) -> Option<[u8; 4]> {
    Some(*match id {
        b"TT2" => b"TIT2",
        b"TP1" => b"TPE1",
        b"TAL" => b"TALB",
        b"TRK" => b"TRCK",
        b"TP2" => b"TPE2",
        b"TPA" => b"TPOS",
        b"TYE" | b"TYER" | b"TDRC" => b"TDRC",
        b"TIT2" | b"TPE1" | b"TALB" | b"TRCK" | b"TPE2" | b"TPOS" => {
            return id.try_into().ok();
        }
        _ => return None,
    })
}

/// Reads the ID3v2 text frames at the start of the file and the ID3v1 block
/// at its end, tolerating what lofty rejects. Compressed and encrypted
/// frames are skipped.
fn salvage_id3<R: Read + Seek>(r: &mut R) -> Salvaged {
    let mut out = Salvaged::default();
    if let Some(frames) = salvage_id3v2(r) {
        out.frames = frames;
    }
    let mut v1 = vec![0u8; 128];
    if r.seek(SeekFrom::End(-128)).is_ok()
        && r.read_exact(&mut v1).is_ok()
        && v1.starts_with(b"TAG")
    {
        out.id3v1 = Some(v1);
    }
    out
}

fn salvage_id3v2<R: Read + Seek>(r: &mut R) -> Option<Vec<([u8; 4], String)>> {
    r.seek(SeekFrom::Start(0)).ok()?;
    let mut head = [0u8; 10];
    r.read_exact(&mut head).ok()?;
    if &head[0..3] != b"ID3" || !(2..=4).contains(&head[3]) {
        return None;
    }
    let version = head[3];
    let flags = head[5];
    let size = synchsafe(&head[6..10]).min(MAX_SALVAGE_TAG);
    let mut tag = Vec::new();
    r.take(size as u64).read_to_end(&mut tag).ok()?;
    if flags & 0x80 != 0 && version < 4 {
        tag = unsynchronise(&tag);
    }
    let mut pos = 0usize;
    if flags & 0x40 != 0 && version >= 3 {
        let ext = tag.get(0..4)?;
        pos = if version == 3 {
            4 + u32::from_be_bytes([ext[0], ext[1], ext[2], ext[3]]) as usize
        } else {
            synchsafe(ext)
        };
    }
    let (id_len, header_len) = if version == 2 { (3, 6) } else { (4, 10) };
    let mut frames = Vec::new();
    while pos + header_len <= tag.len() {
        let h = &tag[pos..pos + header_len];
        let id = &h[..id_len];
        if !id
            .iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        {
            break; // padding or junk
        }
        let size = match version {
            2 => usize::from(h[3]) << 16 | usize::from(h[4]) << 8 | usize::from(h[5]),
            3 => u32::from_be_bytes([h[4], h[5], h[6], h[7]]) as usize,
            _ => synchsafe(&h[4..8]),
        };
        let start = pos + header_len;
        let end = start.saturating_add(size).min(tag.len());
        pos = start.saturating_add(size);
        let Some(new_id) = upgrade_frame_id(id) else {
            continue;
        };
        let mut body = &tag[start..end];
        let fflags = if version == 2 {
            0
        } else {
            u16::from_be_bytes([h[8], h[9]])
        };
        let owned;
        if version == 3 {
            if fflags & 0x00C0 != 0 {
                continue; // compressed / encrypted
            }
            if fflags & 0x0020 != 0 {
                body = body.get(1..).unwrap_or_default();
            }
        } else if version == 4 {
            if fflags & 0x000C != 0 {
                continue; // compressed / encrypted
            }
            if fflags & 0x0040 != 0 {
                body = body.get(1..).unwrap_or_default();
            }
            if fflags & 0x0001 != 0 {
                body = body.get(4..).unwrap_or_default();
            }
            if fflags & 0x0002 != 0 || flags & 0x80 != 0 {
                owned = unsynchronise(body);
                body = &owned;
            }
        }
        frames.push((new_id, decode_id3_text(body)));
    }
    Some(frames)
}

// ---------------------------------------------------------------------------
// Tag sources
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Title,
    Artist,
    Album,
}

/// One tag of a file. The basic fields come from the first source that has
/// them, in the order of [`sources`].
#[derive(Clone, Copy)]
enum Source<'a> {
    Id3v2(&'a Id3v2Tag),
    Ape(&'a ApeTag),
    Id3v1(&'a Id3v1Tag),
    Xiph(&'a VorbisComments),
    Mp4(&'a Ilst),
    Info(&'a [([u8; 4], Vec<u8>)]),
    Salvaged(&'a Salvaged),
}

/// The tags of a file in priority order: Xiph (FLAC, Ogg) and MP4 first, then
/// ID3v2, APE, ID3v1 and RIFF INFO. For Monkey's Audio, WavPack and Musepack
/// the APE tag comes before ID3v2.
fn sources(o: &Opened) -> Vec<Source<'_>> {
    let p = &o.parsed;
    let mut out = Vec::with_capacity(4);
    out.extend(p.xiph().map(Source::Xiph));
    out.extend(p.mp4().map(Source::Mp4));
    let ape_first = matches!(p, Parsed::Ape(_) | Parsed::WavPack(_) | Parsed::Mpc(_));
    if ape_first {
        out.extend(p.ape().map(Source::Ape));
    }
    out.extend(p.id3v2().map(Source::Id3v2));
    if !ape_first {
        out.extend(p.ape().map(Source::Ape));
    }
    out.extend(p.id3v1().map(Source::Id3v1));
    if !o.riff_info.is_empty() {
        out.push(Source::Info(&o.riff_info));
    }
    out.extend(o.salvaged.as_ref().map(Source::Salvaged));
    out
}

/// Text of an ID3v2 text frame, Latin-1 frames re-decoded.
fn id3v2_frame_text<'a>(frame: &'a Frame<'_>) -> Option<Cow<'a, str>> {
    match frame {
        Frame::Text(t) if t.encoding == TextEncoding::Latin1 => {
            Some(Cow::Owned(decode_latin1_text(&t.value, false)))
        }
        Frame::Text(t) => Some(Cow::Borrowed(&t.value)),
        _ => None,
    }
}

/// First non-empty (cleaned) text of the frames with `id`.
fn id3v2_text(tag: &Id3v2Tag, id: &str) -> String {
    tag.into_iter()
        .filter(|f| f.id_str() == id)
        .filter_map(id3v2_frame_text)
        .map(|t| clean_field(&t))
        .find(|t| !t.is_empty())
        .unwrap_or_default()
}

/// Year of the ID3v2 recording time (TDRC; lofty folds v2.3 TYER into it).
fn id3v2_year(tag: &Id3v2Tag) -> i32 {
    for f in tag {
        if f.id_str() != "TDRC" {
            continue;
        }
        match f {
            Frame::Timestamp(ts) if (1..=9999).contains(&ts.timestamp.year) => {
                return i32::from(ts.timestamp.year);
            }
            Frame::Text(_) => {
                let y = id3v2_frame_text(f).map_or(0, |t| year_of(&t));
                if y > 0 {
                    return y;
                }
            }
            _ => {}
        }
    }
    0
}

fn ape_text_values<'a>(tag: &'a ApeTag, key: &str) -> Option<impl Iterator<Item = &'a str>> {
    tag.get(key).and_then(|item| item.text_values())
}

fn ape_text(tag: &ApeTag, key: &str) -> String {
    ape_text_values(tag, key).map_or_else(String::new, |v| clean_field(&join_nonempty(v, " ")))
}

fn ape_first(tag: &ApeTag, key: &str) -> String {
    ape_text_values(tag, key).map_or_else(String::new, first_clean)
}

fn xiph_text(tag: &VorbisComments, key: &str) -> String {
    clean_field(&join_nonempty(tag.get_all(key), " "))
}

fn xiph_first(tag: &VorbisComments, key: &str) -> String {
    first_clean(tag.get_all(key))
}

fn mp4_strings<'a>(tag: &'a Ilst, fourcc: &[u8; 4]) -> impl Iterator<Item = &'a str> {
    tag.get(&AtomIdent::Fourcc(*fourcc))
        .into_iter()
        .flat_map(|atom| atom.data())
        .filter_map(|d| match d {
            AtomData::UTF8(s) | AtomData::UTF16(s) => Some(s.as_str()),
            _ => None,
        })
}

fn id3v1_field(v: Option<&str>) -> String {
    v.map_or_else(String::new, |s| {
        // lofty cuts a field at its first NUL: 30 characters means the field
        // was full and may end in half a character.
        let full = s.chars().count() >= 30;
        clean_field(&decode_latin1_text(s, full))
    })
}

impl Source<'_> {
    fn text(self, field: Field) -> String {
        match self {
            Source::Id3v2(t) => id3v2_text(
                t,
                match field {
                    Field::Title => "TIT2",
                    Field::Artist => "TPE1",
                    Field::Album => "TALB",
                },
            ),
            Source::Ape(t) => ape_text(
                t,
                match field {
                    Field::Title => "Title",
                    Field::Artist => "Artist",
                    Field::Album => "Album",
                },
            ),
            Source::Id3v1(t) => id3v1_field(match field {
                Field::Title => t.title.as_deref(),
                Field::Artist => t.artist.as_deref(),
                Field::Album => t.album.as_deref(),
            }),
            Source::Xiph(t) => xiph_text(
                t,
                match field {
                    Field::Title => "TITLE",
                    Field::Artist => "ARTIST",
                    Field::Album => "ALBUM",
                },
            ),
            Source::Mp4(t) => clean_field(&join_nonempty(
                mp4_strings(
                    t,
                    match field {
                        Field::Title => b"\xA9nam",
                        Field::Artist => b"\xA9ART",
                        Field::Album => b"\xA9alb",
                    },
                ),
                " ",
            )),
            Source::Info(info) => riff_value(
                info,
                match field {
                    Field::Title => b"INAM",
                    Field::Artist => b"IART",
                    Field::Album => b"IPRD",
                },
            )
            .map_or_else(String::new, |raw| {
                clean_field(&decode_8bit_field(raw, false))
            }),
            Source::Salvaged(s) => {
                let (id, v1_offset) = match field {
                    Field::Title => (b"TIT2", 3),
                    Field::Artist => (b"TPE1", 33),
                    Field::Album => (b"TALB", 63),
                };
                let v2 = s.text(id);
                if v2.is_empty() {
                    s.v1_field(v1_offset)
                } else {
                    v2
                }
            }
        }
    }

    fn track(self) -> i32 {
        match self {
            Source::Id3v2(t) => track_number(&id3v2_text(t, "TRCK")),
            Source::Ape(t) => track_number(&ape_first(t, "Track")),
            Source::Id3v1(t) => t.track_number.map_or(0, i32::from),
            Source::Xiph(t) => {
                let n = track_number(&xiph_first(t, "TRACKNUMBER"));
                if n > 0 {
                    n
                } else {
                    track_number(&xiph_first(t, "TRACKNUM"))
                }
            }
            Source::Mp4(t) => t.track().map_or(0, |n| n.min(9999) as i32),
            Source::Info(info) => [b"IPRT", b"ITRK"]
                .into_iter()
                .filter_map(|id| riff_value(info, id))
                .map(|raw| track_number(&decode_8bit_field(raw, false)))
                .find(|&n| n > 0)
                .unwrap_or(0),
            Source::Salvaged(s) => match track_number(&s.text(b"TRCK")) {
                0 => s.v1_track(),
                n => n,
            },
        }
    }

    fn year(self) -> i32 {
        match self {
            Source::Id3v2(t) => id3v2_year(t),
            Source::Ape(t) => year_number(&ape_first(t, "Year")),
            Source::Id3v1(t) => t
                .year
                .map_or(0, |y| if y <= 9999 { i32::from(y) } else { 0 }),
            Source::Xiph(t) => {
                let y = year_number(&xiph_first(t, "DATE"));
                if y > 0 {
                    y
                } else {
                    year_number(&xiph_first(t, "YEAR"))
                }
            }
            Source::Mp4(t) => year_number(&first_clean(mp4_strings(t, b"\xA9day"))),
            Source::Info(info) => riff_value(info, b"ICRD")
                .map_or(0, |raw| year_number(&decode_8bit_field(raw, false))),
            Source::Salvaged(s) => match year_of(&s.text(b"TDRC")) {
                0 => s.v1_year(),
                y => y,
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Album fields: album artist, disc number, year fallback
// ---------------------------------------------------------------------------

#[derive(Default)]
struct AlbumFields {
    album_artist: String,
    /// Raw disc value, e.g. `"1/2"`.
    disc: String,
    /// Raw date, only used when no tag gave a year.
    date: String,
}

fn offer(dst: &mut String, v: String) {
    if dst.is_empty() && !v.is_empty() {
        *dst = v;
    }
}

impl AlbumFields {
    fn id3v2(&mut self, t: &Id3v2Tag) {
        offer(&mut self.album_artist, id3v2_text(t, "TPE2"));
        offer(&mut self.disc, id3v2_text(t, "TPOS"));
        let y = id3v2_year(t);
        if y > 0 {
            offer(&mut self.date, y.to_string());
        }
    }

    fn xiph(&mut self, t: &VorbisComments) {
        for key in ["ALBUMARTIST", "ALBUM ARTIST", "ALBUM_ARTIST"] {
            offer(&mut self.album_artist, xiph_first(t, key));
        }
        offer(&mut self.disc, xiph_first(t, "DISCNUMBER"));
        offer(&mut self.disc, xiph_first(t, "DISC"));
        offer(&mut self.date, xiph_first(t, "DATE"));
        offer(&mut self.date, xiph_first(t, "YEAR"));
    }

    fn mp4(&mut self, t: &Ilst) {
        offer(&mut self.album_artist, first_clean(mp4_strings(t, b"aART")));
        if let Some(d) = t.disk().filter(|d| (1..1000).contains(d)) {
            offer(&mut self.disc, d.to_string());
        }
        offer(&mut self.date, first_clean(mp4_strings(t, b"\xA9day")));
    }

    fn ape(&mut self, t: &ApeTag) {
        offer(&mut self.album_artist, ape_first(t, "Album Artist"));
        offer(&mut self.album_artist, ape_first(t, "AlbumArtist"));
        offer(&mut self.disc, ape_first(t, "Disc"));
        offer(&mut self.disc, ape_first(t, "DiscNumber"));
        offer(&mut self.date, ape_first(t, "Year"));
    }
}

fn read_impl(path: &str) -> Result<TagFields, ReadError> {
    let o = open(
        path,
        Want {
            properties: true,
            tags: true,
            pictures: false,
        },
    )?;
    let srcs = sources(&o);
    let text = |field| {
        srcs.iter()
            .map(|s| s.text(field))
            .find(|t| !t.is_empty())
            .unwrap_or_default()
    };
    let mut r = TagFields {
        title: text(Field::Title),
        artist: text(Field::Artist),
        album: text(Field::Album),
        track_no: srcs.iter().map(|s| s.track()).find(|&n| n > 0).unwrap_or(0),
        year: srcs.iter().map(|s| s.year()).find(|&y| y > 0).unwrap_or(0),
        ..TagFields::default()
    };

    // ID3v2 wins over APE, like the other fields.
    let p = &o.parsed;
    let mut a = AlbumFields::default();
    if let Some(t) = p.id3v2() {
        a.id3v2(t);
    }
    if let Some(t) = p.xiph() {
        a.xiph(t);
    }
    if let Some(t) = p.mp4() {
        a.mp4(t);
    }
    if let Some(t) = p.ape() {
        a.ape(t);
    }
    if let Some(s) = &o.salvaged {
        offer(&mut a.album_artist, s.text(b"TPE2"));
        offer(&mut a.disc, s.text(b"TPOS"));
        offer(&mut a.date, s.text(b"TDRC"));
    }
    r.album_artist = a.album_artist;
    r.disc_no = leading_number(&a.disc, 999);
    if r.year <= 0 || r.year > 9999 {
        r.year = year_of(&a.date);
    }

    let props = p.properties();
    let ms = props.duration().as_millis();
    r.duration = if ms > 0 { ms as f64 / 1000.0 } else { 0.0 };
    let clamp = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
    r.bitrate = clamp(
        props
            .audio_bitrate()
            .filter(|&b| b > 0)
            .or(props.overall_bitrate())
            .unwrap_or(0),
    );
    r.sample_rate = clamp(props.sample_rate().unwrap_or(0));
    r.channels = props.channels().map_or(0, i32::from);
    let bits = props.bit_depth().or_else(|| match p {
        // Not AAC, or ALAC it did not understand.
        Parsed::Mp4(f) if f.properties().codec().is_none() => {
            let file = File::open(Path::new(path)).ok()?;
            crate::alac::bits(&mut BufReader::new(file))
        }
        _ => None,
    });
    r.bits = bits.map_or(0, i32::from);
    Ok(r)
}

/// Reads the tags and audio properties of `path`.
///
/// Returns `None` if the file cannot be opened or is not audio lofty can
/// read (the caller then shows the file name). Legacy CJK text in ID3v1,
/// Latin-1 ID3v2 frames, APE and RIFF INFO is repaired (see the module
/// documentation). ID3v2 wins over APE and ID3v1, field by field. Text fields
/// are trimmed of whitespace and NULs. `year` is 0 unless in 1..=9999,
/// `disc_no` unless in 1..=999, `track_no` is clamped to 9999.
pub fn read(path: &str) -> Option<TagFields> {
    fenced(|| read_impl(path).ok()).flatten()
}

// ---------------------------------------------------------------------------
// Cover art
// ---------------------------------------------------------------------------

/// The image type from magic bytes: JPEG, PNG, GIF, BMP or WebP.
fn sniff_image(d: &[u8]) -> Option<&'static str> {
    if d.starts_with(b"\xFF\xD8\xFF") {
        Some("image/jpeg")
    } else if d.starts_with(b"\x89PNG\r\n\x1A\n") {
        Some("image/png")
    } else if d.starts_with(b"GIF87a") || d.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if d.len() >= 26 && d.starts_with(b"BM") {
        Some("image/bmp")
    } else if d.len() >= 12 && d.starts_with(b"RIFF") && &d[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Best embedded picture: front cover, then "other", then any type; the
/// first one seen wins within a rank. Holds borrowed bytes until the end.
#[derive(Default)]
struct CoverPick<'a> {
    best: Option<(u8, &'a [u8], Cow<'static, str>)>,
}

impl<'a> CoverPick<'a> {
    fn offer(&mut self, data: &'a [u8], kind: PictureType, declared_mime: Option<&str>) {
        if data.is_empty() {
            return;
        }
        let rank = match kind {
            PictureType::CoverFront => 0,
            PictureType::Other => 1,
            _ => 2,
        };
        if self.best.as_ref().is_some_and(|(r, _, _)| rank >= *r) {
            return;
        }
        let mime = match sniff_image(data) {
            Some(m) => Cow::Borrowed(m),
            None => {
                // Unknown magic: trust an image/* type (WIC may still decode
                // it); anything else ("-->" = URL link, junk) is not a picture.
                let m = declared_mime.unwrap_or("").to_ascii_lowercase();
                if !m.starts_with("image/") || m.len() <= 6 {
                    return;
                }
                Cow::Owned(m)
            }
        };
        self.best = Some((rank, data, mime));
    }

    fn offer_picture(&mut self, p: &'a Picture) {
        self.offer(p.data(), p.pic_type(), p.mime_type().map(|m| m.as_str()));
    }

    fn take(self) -> Option<Cover> {
        self.best.map(|(_, data, mime)| Cover {
            bytes: data.to_vec(),
            mime: mime.into_owned(),
        })
    }
}

fn offer_ape_cover<'a>(pick: &mut CoverPick<'a>, ape: &'a ApeTag, key: &str, kind: PictureType) {
    let Some(item) = ape.get(key) else {
        return;
    };
    // Binary cover items are "<file name>\0<image bytes>".
    if let ItemValue::Binary(v) = item.value() {
        if let Some(nul) = v.iter().position(|&b| b == 0) {
            pick.offer(&v[nul + 1..], kind, None);
        }
    }
}

/// The pictures of an Ogg file, read by [`crate::ogg`].
fn ogg_cover(path: &str) -> Option<Cover> {
    let mut r = BufReader::new(File::open(Path::new(path)).ok()?);
    if !ogg::is_ogg(&mut r) {
        return None;
    }
    let t = ogg::read(&mut r)?;
    let mut pick = CoverPick::default();
    for (kind, data) in &t.pictures {
        pick.offer(data, PictureType::from_u8(*kind), None);
    }
    pick.take()
}

fn embedded_cover(path: &str) -> Option<Cover> {
    lofty_cover(path).or_else(|| ogg_cover(path))
}

fn lofty_cover(path: &str) -> Option<Cover> {
    let o = open(
        path,
        Want {
            properties: false,
            tags: true,
            pictures: true,
        },
    )
    .ok()?;
    let p = &o.parsed;
    let mut pick = CoverPick::default();
    if let Some(t) = p.id3v2() {
        for f in t {
            if let Frame::Picture(apic) = f {
                pick.offer_picture(&apic.picture);
            }
        }
    }
    for pic in p.flac_pictures() {
        pick.offer_picture(pic);
    }
    if let Some(x) = p.xiph() {
        for (pic, _) in x.pictures() {
            pick.offer_picture(pic);
        }
    }
    if let Some(pics) = p.mp4().and_then(Ilst::pictures) {
        for pic in pics {
            // covr has no picture type: it is the cover.
            pick.offer(pic.data(), PictureType::CoverFront, None);
        }
    }
    if let Some(ape) = p.ape() {
        offer_ape_cover(&mut pick, ape, "Cover Art (Front)", PictureType::CoverFront);
        offer_ape_cover(&mut pick, ape, "Cover Art (Other)", PictureType::Other);
    }
    pick.take()
}

/// Rank of a folder image by its lower-case extension; `None` = not an image.
fn image_ext_rank(ext_lower: &str) -> Option<u8> {
    match ext_lower {
        ".jpg" => Some(0),
        ".jpeg" => Some(1),
        ".png" => Some(2),
        ".bmp" => Some(3),
        _ => None,
    }
}

/// Preference of a folder image by its lower-case stem; `None` = not a cover
/// name.
fn cover_name_rank(stem: &str) -> Option<u8> {
    match stem {
        "cover" => Some(0),
        "folder" => Some(1),
        "front" => Some(2),
        "album" => Some(3),
        // Windows Media Player: AlbumArt_{GUID}_Large.jpg / AlbumArtSmall.jpg.
        s if s.starts_with("albumart") => Some(if s.contains("large") {
            4
        } else if s.contains("small") {
            6
        } else {
            5
        }),
        _ => None,
    }
}

fn folder_cover(path: &str) -> Option<Cover> {
    let dir = paths::parent(path);
    if dir.is_empty() {
        return None;
    }
    let images = paths::list_files(dir, false, |p| {
        image_ext_rank(&paths::extension_lower(p)).is_some()
    });
    if images.is_empty() {
        return None;
    }
    let mut cands: Vec<(u8, u8, usize)> = images
        .iter()
        .enumerate()
        .filter_map(|(i, img)| {
            let name = cover_name_rank(&paths::stem(img).to_ascii_lowercase())?;
            let ext = image_ext_rank(&paths::extension_lower(img))?;
            Some((name, ext, i))
        })
        .collect();
    if cands.is_empty() && images.len() == 1 {
        cands.push((0, 0, 0));
    }
    cands.sort_unstable();
    cands.into_iter().find_map(|(_, _, i)| {
        let bytes = paths::read_file(&images[i], MAX_FOLDER_IMAGE).ok()?;
        let mime = sniff_image(&bytes)?;
        Some(Cover {
            bytes,
            mime: mime.to_owned(),
        })
    })
}

/// Cover art for `path`: the embedded front cover (any embedded picture if
/// there is no front cover), else an image file in the same folder:
/// `cover.*`, `folder.*`, `front.*`, `album.*`, `AlbumArt*.*` (Large before
/// plain before Small), else the folder's only image whatever its name.
/// Names compare case-insensitively; extensions `.jpg`, `.jpeg`, `.png`,
/// `.bmp` in that order; folder images over 16 MiB or that are not images
/// are skipped. `None` if there is no cover.
pub fn read_cover(path: &str) -> Option<Cover> {
    fenced(|| embedded_cover(path).or_else(|| folder_cover(path))).flatten()
}

// ---------------------------------------------------------------------------
// Lyrics
// ---------------------------------------------------------------------------

/// True if some `[m:ss` time tag occurs in `s`.
fn looks_like_lrc(s: &str) -> bool {
    let b = s.as_bytes();
    b.iter()
        .enumerate()
        .filter(|(_, &c)| c == b'[')
        .any(|(i, _)| {
            let mut j = i + 1;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            j > i + 1
                && j + 2 < b.len()
                && b[j] == b':'
                && b[j + 1].is_ascii_digit()
                && b[j + 2].is_ascii_digit()
        })
}

fn push_time_tag(out: &mut String, ms: u32, open: char, close: char) {
    let _ = write!(
        out,
        "{open}{:02}:{:02}.{:02}{close}",
        ms / 60_000,
        (ms / 1000) % 60,
        (ms % 1000) / 10
    );
}

fn starts_line(s: &str) -> bool {
    s.starts_with(['\n', '\r'])
}

/// SYLT → LRC. ID3v2 marks a new line with a leading `"\n"`; writers that
/// time whole lines usually omit it. When only some entries start a line,
/// the others are syllables and become enhanced-LRC word tags for karaoke.
fn sylt_to_lrc(entries: &[(u32, String)]) -> String {
    let line_starts = entries
        .iter()
        .skip(1)
        .filter(|(_, t)| starts_line(t))
        .count();
    let syllables = line_starts > 0 && line_starts + 1 < entries.len();

    let mut out = String::new();
    for (i, (time, t)) in entries.iter().enumerate() {
        let new_line = !syllables || i == 0 || starts_line(t);
        let t = t
            .trim_start_matches(['\n', '\r'])
            .replace(['\n', '\r'], " ");
        if new_line {
            if !out.is_empty() {
                out.push('\n');
            }
            push_time_tag(&mut out, *time, '[', ']');
        }
        if syllables {
            push_time_tag(&mut out, *time, '<', '>');
            out.push_str(&t);
        } else {
            out.push_str(text::trim(&t));
        }
    }
    out
}

fn id3v2_lyrics(tag: &Id3v2Tag) -> String {
    let mut plain = String::new();
    for f in tag {
        let Frame::UnsynchronizedText(u) = f else {
            continue;
        };
        if u.content.is_empty() {
            continue;
        }
        let s = if u.encoding == TextEncoding::Latin1 {
            decode_latin1_text(&u.content, false)
        } else {
            u.content.to_string()
        };
        if looks_like_lrc(&s) {
            return s; // already synced: best possible
        }
        if plain.is_empty() && !text::trim(&s).is_empty() {
            plain = s;
        }
    }
    // Timed lyrics beat plain text; prefer the "lyrics" content type.
    let mut best: Option<(u8, SynchronizedTextFrame<'_>)> = None;
    for f in tag {
        let Frame::Binary(b) = f else {
            continue;
        };
        if b.id().as_str() != "SYLT" {
            continue;
        }
        let Ok(s) = SynchronizedTextFrame::parse(&b.data, ParsingMode::Relaxed, b.flags()) else {
            continue;
        };
        if s.timestamp_format != TimestampFormat::MS || s.content.is_empty() {
            continue;
        }
        let rank = match s.content_type {
            SyncTextContentType::Lyrics => 0,
            SyncTextContentType::TextTranscription => 1,
            SyncTextContentType::Other => 2,
            _ => continue, // chords, events, URLs, trivia
        };
        if best.as_ref().is_none_or(|(r, _)| rank < *r) {
            best = Some((rank, s));
        }
    }
    if let Some((_, s)) = best {
        let lrc = sylt_to_lrc(&s.content);
        if !text::trim(&lrc).is_empty() {
            return lrc;
        }
    }
    plain
}

/// CRLF / CR → LF, NULs dropped, mojibake repaired, outer whitespace trimmed.
fn finish_lyrics(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                out.push('\n');
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
            }
            '\0' => {}
            c => out.push(c),
        }
    }
    let repaired = if out.is_ascii() {
        Cow::Borrowed(out.as_str())
    } else {
        text::repair_latin1_mojibake(&out)
    };
    text::trim(&repaired).to_owned()
}

fn embedded_lyrics(path: &str) -> String {
    let Ok(o) = open(
        path,
        Want {
            properties: false,
            tags: true,
            pictures: false,
        },
    ) else {
        return String::new();
    };
    let p = &o.parsed;
    let mut s = p.id3v2().map(id3v2_lyrics).unwrap_or_default();
    if s.is_empty() {
        if let Some(x) = p.xiph() {
            s = ["LYRICS", "UNSYNCEDLYRICS"]
                .into_iter()
                .map(|k| join_nonempty(x.get_all(k), "\n"))
                .find(|v| !v.is_empty())
                .unwrap_or_default();
        }
    }
    if s.is_empty() {
        if let Some(t) = p.mp4() {
            s = join_nonempty(mp4_strings(t, b"\xA9lyr"), "\n");
        }
    }
    if s.is_empty() {
        if let Some(v) = p.ape().and_then(|t| ape_text_values(t, "Lyrics")) {
            s = join_nonempty(v, "\n");
        }
    }
    if s.is_empty() {
        s
    } else {
        finish_lyrics(&s)
    }
}

/// Embedded lyrics as UTF-8 text (LRC or plain): ID3v2 USLT (one that is
/// already LRC first), ID3v2 SYLT with millisecond timestamps (converted to
/// LRC lines, syllables to enhanced-LRC word tags), Vorbis `LYRICS` /
/// `UNSYNCEDLYRICS`, MP4 `©lyr`, APE `Lyrics`. Line ends become `\n`, legacy
/// CJK mojibake is repaired, outer whitespace trimmed. `None` if the file
/// has none (or cannot be read).
pub fn read_embedded_lyrics(path: &str) -> Option<String> {
    fenced(|| embedded_lyrics(path)).filter(|s| !s.is_empty())
}

// ---------------------------------------------------------------------------
// TagCache
// ---------------------------------------------------------------------------

/// File name of the tag cache in the app data directory. New in the Rust
/// version: the C++ app's `tagcache.txt` is never read or written.
pub const CACHE_FILE_NAME: &str = "tagcache.rs.txt";

/// First line of a cache file. The C++ app's `tagcache.txt` used
/// `WPTAGCACHE 2`; this format lives in a separate file and is never mixed.
const CACHE_HEADER: &str = "WPTAGCACHE-RS 2";
/// Versions up to 2.1.26: records without the last field.
const CACHE_HEADER_1: &str = "WPTAGCACHE-RS 1";
const CACHE_FIELDS: usize = 16;
/// Entries for files not seen in this session (deleted, moved, in playlists
/// that were removed) pile up as a library changes. Once a cache is this
/// large and mostly such entries, `save` drops them.
const CACHE_PRUNE_MIN: usize = 20_000;
/// Cache files larger than this are not loaded.
const CACHE_READ_LIMIT: u64 = 512 << 20;

#[derive(Debug, Clone)]
struct CacheEntry {
    size: u64,
    mtime: i64,
    tags: Option<TagFields>,
    /// Looked up or stored in this session.
    used: bool,
}

#[derive(Debug, Default)]
struct CacheState {
    map: HashMap<String, CacheEntry>,
    file: String,
    /// Bumped by every change.
    generation: u64,
    /// `generation` as of the last successful load / save.
    saved_generation: u64,
}

/// On-disk cache: `(path, size, mtime)` → the result of [`read`].
///
/// A compact UTF-8 text file (`tagcache.rs.txt` in the app data directory):
/// a versioned header line, then one tab-separated, `\`-escaped record per
/// file. Corrupt records, a file cut short by a crash and files of another
/// version are ignored. Thread-safe: the [`TagLoader`] and the library scan
/// share one cache.
#[derive(Debug, Default)]
pub struct TagCache {
    state: Mutex<CacheState>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn duration_ms(seconds: f64) -> i64 {
    // Also rejects NaN.
    if seconds.is_nan() || seconds <= 0.0 || seconds > 1e9 {
        return 0;
    }
    (seconds * 1000.0).round() as i64
}

fn same_tags(a: &Option<TagFields>, b: &Option<TagFields>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.title == b.title
                && a.artist == b.artist
                && a.album == b.album
                && a.album_artist == b.album_artist
                && a.year == b.year
                && a.disc_no == b.disc_no
                && a.track_no == b.track_no
                && duration_ms(a.duration) == duration_ms(b.duration)
                && a.bitrate == b.bitrate
                && a.sample_rate == b.sample_rate
                && a.channels == b.channels
                && a.bits == b.bits
        }
        _ => false,
    }
}

fn push_escaped(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
}

fn unescape(s: &str) -> Option<String> {
    if !s.contains('\\') {
        return Some(s.to_owned());
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        out.push(match chars.next()? {
            '\\' => '\\',
            't' => '\t',
            'n' => '\n',
            'r' => '\r',
            _ => return None,
        });
    }
    Some(out)
}

/// Strict decimal: optional `-`, then digits only (no `+`, no spaces).
fn parse_i64(s: &str) -> Option<i64> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// A non-negative `i32` field.
fn parse_count(s: &str) -> Option<i32> {
    parse_i64(s)
        .and_then(|v| i32::try_from(v).ok())
        .filter(|&v| v >= 0)
}

/// One record: path size mtime ok title artist album track duration_ms
/// bitrate sample_rate channels album_artist year disc_no bits. `old`: without
/// the bits.
fn parse_record(line: &str, old: bool) -> Option<(String, CacheEntry)> {
    let mut f = [""; CACHE_FIELDS];
    let fields = CACHE_FIELDS - usize::from(old);
    let mut n = 0;
    for part in line.split('\t') {
        if n == fields {
            return None;
        }
        f[n] = part;
        n += 1;
    }
    if n != fields {
        return None;
    }
    let path = unescape(f[0]).filter(|p| !p.is_empty())?;
    let size = u64::try_from(parse_i64(f[1])?).ok()?;
    let mtime = parse_i64(f[2])?;
    let ok = match f[3] {
        "1" => true,
        "0" => false,
        _ => return None,
    };
    let fields = TagFields {
        title: unescape(f[4])?,
        artist: unescape(f[5])?,
        album: unescape(f[6])?,
        track_no: parse_count(f[7])?,
        duration: {
            let ms = parse_i64(f[8]).filter(|&v| v >= 0)?;
            ms as f64 / 1000.0
        },
        bitrate: parse_count(f[9])?,
        sample_rate: parse_count(f[10])?,
        channels: parse_count(f[11])?,
        album_artist: unescape(f[12])?,
        year: parse_count(f[13])?,
        disc_no: parse_count(f[14])?,
        bits: if old { 0 } else { parse_count(f[15])? },
    };
    Some((
        path,
        CacheEntry {
            size,
            mtime,
            tags: ok.then_some(fields),
            used: false,
        },
    ))
}

fn push_record(out: &mut String, path: &str, e: &CacheEntry) {
    let empty = TagFields::default();
    let t = e.tags.as_ref().unwrap_or(&empty);
    push_escaped(out, path);
    let _ = write!(
        out,
        "\t{}\t{}\t{}\t",
        e.size,
        e.mtime,
        u8::from(e.tags.is_some())
    );
    push_escaped(out, &t.title);
    out.push('\t');
    push_escaped(out, &t.artist);
    out.push('\t');
    push_escaped(out, &t.album);
    let _ = write!(
        out,
        "\t{}\t{}\t{}\t{}\t{}\t",
        t.track_no.max(0),
        duration_ms(t.duration),
        t.bitrate.max(0),
        t.sample_rate.max(0),
        t.channels.max(0)
    );
    push_escaped(out, &t.album_artist);
    let _ = writeln!(
        out,
        "\t{}\t{}\t{}",
        t.year.max(0),
        t.disc_no.max(0),
        t.bits.max(0)
    );
}

/// An Ogg file in which nothing was found. Versions up to 2.1.12 overlooked
/// the tags of some ([`crate::ogg`]): such a file is read again. There are
/// few, and it takes no time.
fn untagged_ogg(path: &str, tags: &Option<TagFields>) -> bool {
    let nothing = |t: &TagFields| t.title.is_empty() && t.artist.is_empty();
    tags.as_ref().is_none_or(nothing)
        && matches!(
            paths::extension_lower(path).as_str(),
            ".ogg" | ".oga" | ".opus"
        )
}

/// Whether files of this kind may have bits per sample ([`TagFields::bits`]),
/// which versions up to 2.1.26 did not read: one of those is read again.
pub(crate) fn may_have_bits(path: &str) -> bool {
    matches!(
        paths::extension_lower(path).as_str(),
        ".flac"
            | ".wav"
            | ".wave"
            | ".aif"
            | ".aiff"
            | ".alac"
            | ".m4a"
            | ".m4b"
            | ".mp4"
            | ".ogg"
            | ".oga"
    )
}

impl TagCache {
    /// An empty cache with no file.
    pub fn new() -> TagCache {
        TagCache::default()
    }

    /// Sets the cache file to `file` and merges its entries in (entries
    /// already stored win: they are newer). Fails if the file is missing,
    /// unreadable or not a cache of this version (`InvalidData`); the file is
    /// still remembered, so the next [`save`](Self::save) replaces it.
    /// Corrupt records are skipped. Of a cache of the version before, the
    /// files that version did not read all of are left out. A cache that was clean stays clean.
    pub fn load(&self, file: &str) -> io::Result<()> {
        lock(&self.state).file = file.to_owned();
        let data = paths::read_file(file, CACHE_READ_LIMIT)?;
        let mut lines = data.split(|&b| b == b'\n');
        let header = lines.next().unwrap_or_default();
        let header = header.strip_suffix(b"\r").unwrap_or(header);
        let old = header == CACHE_HEADER_1.as_bytes();
        if !old && header != CACHE_HEADER.as_bytes() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not a tag cache of this version",
            ));
        }
        // split() yields the text after the last '\n' last: a line without
        // '\n' was cut short by a crash, so it is skipped.
        let mut records: Vec<&[u8]> = lines.collect();
        records.pop();

        let mut st = lock(&self.state);
        let was_clean = st.generation == st.saved_generation;
        st.map.reserve(records.len());
        for line in records {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let Ok(line) = std::str::from_utf8(line) else {
                continue;
            };
            if let Some((path, entry)) = parse_record(line, old) {
                let lacks_bits = old && entry.tags.is_some() && may_have_bits(&path);
                if lacks_bits || untagged_ogg(&path, &entry.tags) {
                    continue;
                }
                st.map.entry(path).or_insert(entry);
            }
        }
        if was_clean {
            st.saved_generation = st.generation;
        }
        Ok(())
    }

    /// Writes the cache atomically to the file given to [`load`](Self::load).
    /// Does nothing (successfully) if nothing changed since the last load or
    /// save. Fails if no file was set or the write failed. Large caches drop
    /// entries not used in this session when those are the majority.
    pub fn save(&self) -> io::Result<()> {
        let (data, file, generation) = {
            let mut st = lock(&self.state);
            if st.file.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "no cache file set",
                ));
            }
            if st.generation == st.saved_generation {
                return Ok(());
            }
            if st.map.len() > CACHE_PRUNE_MIN {
                let used = st.map.values().filter(|e| e.used).count();
                if used < st.map.len() / 2 {
                    st.map.retain(|_, e| e.used);
                }
            }
            let mut data = String::with_capacity(CACHE_HEADER.len() + 1 + st.map.len() * 160);
            data.push_str(CACHE_HEADER);
            data.push('\n');
            for (path, e) in &st.map {
                push_record(&mut data, path, e);
            }
            (data, st.file.clone(), st.generation)
        };
        paths::write_file_atomic(&file, data.as_bytes())?;
        let mut st = lock(&self.state);
        if st.file == file {
            st.saved_generation = generation;
        }
        Ok(())
    }

    /// The cached result of [`read`] for `path` if its size and modification
    /// time still match: `Some(Some(tags))`, or `Some(None)` for a file known
    /// not to be readable audio. `None` = not cached or stale.
    pub fn lookup(&self, path: &str, stat: FileStat) -> Option<Option<TagFields>> {
        let mut st = lock(&self.state);
        let e = st.map.get_mut(path)?;
        if e.size != stat.size || e.mtime != stat.mtime {
            return None;
        }
        e.used = true;
        Some(e.tags.clone())
    }

    /// Remembers the result of [`read`] (`None` = not readable audio) for
    /// `path` at `stat`. An empty path is ignored; storing what is already
    /// there does not make the cache dirty.
    pub fn store(&self, path: &str, stat: FileStat, tags: Option<&TagFields>) {
        if path.is_empty() {
            return;
        }
        let mut st = lock(&self.state);
        let tags = tags.cloned();
        if let Some(e) = st.map.get_mut(path) {
            e.used = true;
            if e.size == stat.size && e.mtime == stat.mtime && same_tags(&e.tags, &tags) {
                return;
            }
            e.size = stat.size;
            e.mtime = stat.mtime;
            e.tags = tags;
        } else {
            st.map.insert(
                path.to_owned(),
                CacheEntry {
                    size: stat.size,
                    mtime: stat.mtime,
                    tags,
                    used: true,
                },
            );
        }
        st.generation += 1;
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        lock(&self.state).map.len()
    }

    /// True if the cache has no entries.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

// ---------------------------------------------------------------------------
// TagLoader
// ---------------------------------------------------------------------------

/// A file for the [`TagLoader`] to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    /// The caller's id for the file (a track id); unique among pending jobs.
    pub id: u64,
    /// UTF-8 path.
    pub path: String,
}

/// What the [`TagLoader`] found for a [`Job`].
#[derive(Debug, Clone, PartialEq)]
pub struct LoadResult {
    /// The job's id.
    pub id: u64,
    /// The job's path.
    pub path: String,
    /// The result of [`read`]: `None` if the file is missing or not readable
    /// audio.
    pub tags: Option<TagFields>,
    /// The file does not exist (or is not a regular file).
    pub missing: bool,
}

type Notify = Arc<dyn Fn() + Send + Sync>;
type ThreadInit = Box<dyn FnOnce() + Send>;

struct PendingJob {
    path: String,
    seq: u64,
}

#[derive(Default)]
struct LoaderState {
    /// Queue entries are invalidated lazily: an entry `(id, seq)` is live
    /// only while `jobs` holds `id` with the same `seq`, so `prioritize` and
    /// `cancel` never search the queue.
    jobs: HashMap<u64, PendingJob>,
    queue: VecDeque<(u64, u64)>,
    next_seq: u64,
    results: Vec<LoadResult>,
    notify: Option<Notify>,
    /// `notify` fired and `take_results` was not called since.
    notified: bool,
    stop: bool,
    /// A job is being processed outside the lock.
    busy: bool,
    busy_id: u64,
    busy_cancelled: bool,
    worker: Option<JoinHandle<()>>,
    thread_init: Option<ThreadInit>,
}

impl LoaderState {
    fn is_live(&self, (id, seq): (u64, u64)) -> bool {
        self.jobs.get(&id).is_some_and(|j| j.seq == seq)
    }

    /// Drops stale queue entries once they dominate (frequent `prioritize`
    /// while scrolling would otherwise grow the queue without bound).
    fn compact(&mut self) {
        if self.queue.len() <= 2 * self.jobs.len() + 1024 {
            return;
        }
        let queue = std::mem::take(&mut self.queue);
        self.queue = queue.into_iter().filter(|&e| self.is_live(e)).collect();
    }

    fn take_seq(&mut self) -> u64 {
        self.next_seq += 1;
        self.next_seq
    }

    /// The next live job, removed from `jobs`.
    fn pop_job(&mut self) -> Option<(u64, String)> {
        while let Some(entry) = self.queue.pop_front() {
            if self.is_live(entry) {
                let job = self.jobs.remove(&entry.0)?;
                return Some((entry.0, job.path));
            }
        }
        None
    }
}

struct Shared {
    state: Mutex<LoaderState>,
    wake: Condvar,
    cache: Option<Arc<TagCache>>,
}

/// Reads tags on one background worker thread.
///
/// Jobs are processed FIFO, except that [`prioritize`](Self::prioritize)
/// moves the given ids to the front (visible rows first). Results collect in
/// a list the UI thread takes with [`take_results`](Self::take_results); the
/// notify callback (see [`set_notify`](Self::set_notify)) tells it when there
/// is something to take. Results come from the [`TagCache`] when the file's
/// size and modification time match, otherwise from [`read`], and are then
/// stored in the cache (files that could not even be opened are not, as they
/// may work next time; missing files are not either).
///
/// The worker starts with the first job. Dropping the loader stops it after
/// the file it is reading, however many jobs are pending.
pub struct TagLoader {
    shared: Arc<Shared>,
}

impl TagLoader {
    /// A loader that reads through `cache` (if any).
    pub fn new(cache: Option<Arc<TagCache>>) -> TagLoader {
        TagLoader {
            shared: Arc::new(Shared {
                state: Mutex::new(LoaderState::default()),
                wake: Condvar::new(),
                cache,
            }),
        }
    }

    /// Like [`new`](Self::new); `thread_init` runs first thing on the worker
    /// thread (the app lowers the thread's priority there on Windows).
    pub fn with_thread_init(
        cache: Option<Arc<TagCache>>,
        thread_init: impl FnOnce() + Send + 'static,
    ) -> TagLoader {
        let loader = TagLoader::new(cache);
        lock(&loader.shared.state).thread_init = Some(Box::new(thread_init));
        loader
    }

    /// Sets the callback run on the worker thread when results become
    /// available. It is coalesced: after it fires it does not fire again
    /// until [`take_results`](Self::take_results) has been called. It runs
    /// without any lock held, so it may call the loader. It must not wait for
    /// the thread that drops the loader (dropping joins the worker): post a
    /// message to the UI thread rather than send one. `None` removes it.
    pub fn set_notify(&self, notify: Option<Box<dyn Fn() + Send + Sync>>) {
        lock(&self.shared.state).notify = notify.map(Notify::from);
    }

    /// Adds jobs at the back of the queue. Re-enqueueing an id that is still
    /// pending keeps its place and takes the new path.
    pub fn enqueue(&self, jobs: impl IntoIterator<Item = Job>) {
        let mut st = lock(&self.shared.state);
        let before = st.jobs.len();
        for job in jobs {
            if let Some(pending) = st.jobs.get_mut(&job.id) {
                pending.path = job.path;
                continue;
            }
            let seq = st.take_seq();
            st.queue.push_back((job.id, seq));
            st.jobs.insert(
                job.id,
                PendingJob {
                    path: job.path,
                    seq,
                },
            );
        }
        if st.jobs.len() == before {
            return;
        }
        self.start_worker(&mut st);
        drop(st);
        self.shared.wake.notify_one();
    }

    fn start_worker(&self, st: &mut LoaderState) {
        if st.worker.is_some() || st.stop {
            return;
        }
        let shared = Arc::clone(&self.shared);
        let init = st.thread_init.take();
        let spawned = thread::Builder::new()
            .name("wp-tag-loader".to_owned())
            .spawn(move || {
                if let Some(init) = init {
                    let _ = panic::catch_unwind(AssertUnwindSafe(init));
                }
                run_worker(&shared);
            });
        // On failure, the next enqueue() tries again.
        st.worker = spawned.ok();
    }

    /// Moves the pending jobs with these ids to the front of the queue,
    /// `ids[0]` first. Unknown or finished ids are ignored.
    pub fn prioritize(&self, ids: &[u64]) {
        if ids.is_empty() {
            return;
        }
        let mut st = lock(&self.shared.state);
        for &id in ids.iter().rev() {
            if !st.jobs.contains_key(&id) {
                continue;
            }
            let seq = st.take_seq();
            if let Some(job) = st.jobs.get_mut(&id) {
                job.seq = seq;
            }
            st.queue.push_front((id, seq));
        }
        st.compact();
    }

    /// Drops the jobs with these ids, and their results not yet taken: after
    /// this returns, no result for them is ever delivered (until they are
    /// enqueued again).
    pub fn cancel(&self, ids: &[u64]) {
        if ids.is_empty() {
            return;
        }
        let mut st = lock(&self.shared.state);
        for id in ids {
            st.jobs.remove(id);
            if st.busy && st.busy_id == *id {
                st.busy_cancelled = true;
            }
        }
        if !st.results.is_empty() {
            if ids.len() <= 16 {
                st.results.retain(|r| !ids.contains(&r.id));
            } else {
                let set: HashSet<u64> = ids.iter().copied().collect();
                st.results.retain(|r| !set.contains(&r.id));
            }
        }
        st.compact();
    }

    /// Drops every pending job and every result not yet taken.
    pub fn cancel_all(&self) {
        let mut st = lock(&self.shared.state);
        st.jobs.clear();
        st.queue.clear();
        st.results.clear();
        if st.busy {
            st.busy_cancelled = true;
        }
    }

    /// The results produced since the last call, in processing order, and
    /// re-arms the notify callback.
    pub fn take_results(&self) -> Vec<LoadResult> {
        let mut st = lock(&self.shared.state);
        st.notified = false;
        std::mem::take(&mut st.results)
    }

    /// Jobs not finished yet (queued, or being read and not cancelled).
    pub fn pending(&self) -> usize {
        let st = lock(&self.shared.state);
        st.jobs.len() + usize::from(st.busy && !st.busy_cancelled)
    }
}

impl Drop for TagLoader {
    fn drop(&mut self) {
        let worker = {
            let mut st = lock(&self.shared.state);
            st.stop = true;
            st.worker.take()
        };
        self.shared.wake.notify_all();
        if let Some(worker) = worker {
            // Dropped from inside the notify callback: the worker cannot join
            // itself. It ends on its own when the callback returns.
            if worker.thread().id() != thread::current().id() {
                let _ = worker.join();
            }
        }
    }
}

fn process(id: u64, path: String, cache: Option<&TagCache>) -> LoadResult {
    let mut res = LoadResult {
        id,
        path,
        tags: None,
        missing: false,
    };
    let Some(stat) = paths::file_stat(&res.path) else {
        res.missing = true;
        return res;
    };
    if let Some(hit) = cache.and_then(|c| c.lookup(&res.path, stat)) {
        res.tags = hit;
        return res;
    }
    match fenced(|| read_impl(&res.path)) {
        Some(Ok(tags)) => {
            if let Some(c) = cache {
                c.store(&res.path, stat, Some(&tags));
            }
            res.tags = Some(tags);
        }
        Some(Err(ReadError::Unsupported)) | None => {
            if let Some(c) = cache {
                c.store(&res.path, stat, None);
            }
        }
        // Locked or unreadable right now: may work next time, not cached.
        Some(Err(ReadError::Io)) => {}
    }
    res
}

fn run_worker(shared: &Shared) {
    let mut st = lock(&shared.state);
    loop {
        while !st.stop && st.jobs.is_empty() {
            st = shared.wake.wait(st).unwrap_or_else(PoisonError::into_inner);
        }
        if st.stop {
            return;
        }
        let Some((id, path)) = st.pop_job() else {
            // Cannot happen while the queue invariant holds; never spin.
            st.jobs.clear();
            st.queue.clear();
            continue;
        };
        st.busy = true;
        st.busy_id = id;
        st.busy_cancelled = false;
        drop(st);

        let res = process(id, path, shared.cache.as_deref());

        st = lock(&shared.state);
        st.busy = false;
        if st.stop {
            return;
        }
        if st.busy_cancelled {
            continue;
        }
        st.results.push(res);
        if !st.notified {
            if let Some(notify) = st.notify.clone() {
                st.notified = true;
                drop(st);
                let _ = panic::catch_unwind(AssertUnwindSafe(|| notify()));
                st = lock(&shared.state);
            }
        }
    }
}
