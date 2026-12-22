//! Playlist files: M3U / M3U8 / PLS / CUE reading, M3U8 writing, and
//! expanding dropped or opened paths (files, folders, playlists) into entries.
//!
//! # Reading
//!
//! [`load_playlist_file`] reads any supported playlist. Encoding: `.m3u8` is
//! UTF-8 unless it is not valid UTF-8; everything else goes through
//! [`text::decode_auto`], so old GBK `.m3u` / `.cue` files and Notepad's
//! UTF-16 read correctly. Relative paths are resolved against the playlist's
//! folder; `\` and `/` separators both work; `file://` URLs are
//! percent-decoded and accepted; `http(s)://` and other URLs are skipped.
//! Entries pointing to missing files are kept (the UI marks them missing).
//! The parsers on already-decoded text ([`parse_m3u`], [`parse_pls`],
//! [`parse_cue`]) are public too.
//!
//! # Writing
//!
//! [`save_m3u8`] writes UTF-8 M3U8 without a BOM, CRLF line ends on Windows
//! and LF elsewhere:
//!
//! ```text
//! #EXTM3U
//! #EXTINF:<seconds>,<Artist - Title>
//! #EXTALB:<album>                    (when known)
//! #WP-CUE:<start>,<end>,<track_no>   (CUE sub-tracks; ignored by other players)
//! <path>                             (relative to the playlist folder when inside
//!                                     it and `relative_paths`, else absolute)
//! ```
//!
//! [`parse_m3u`] understands `#EXTALB` and `#WP-CUE`, so our own lists
//! round-trip. The output is byte-for-byte what the C++ WinPlayer wrote.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt::{self, Write as _};
use std::io;

use crate::formats::is_supported_audio;
use crate::paths;
use crate::text;
use crate::track::TrackInfo;

#[cfg(test)]
#[path = "playlist_io_tests.rs"]
mod tests;

/// Playlist files larger than this (16 MiB) are refused.
pub const MAX_PLAYLIST_BYTES: u64 = 16 << 20;

const NEWLINE: &str = if cfg!(windows) { "\r\n" } else { "\n" };
const SEP: char = paths::SEPARATOR;

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// One item read from a playlist file: an audio file path plus the hints the
/// playlist carried about it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlaylistEntry {
    /// UTF-8 absolute audio file path (a Windows drive path read on another
    /// platform is kept as written, with `/` separators).
    pub path: String,
    /// Hint from `#EXTINF`, PLS `TitleN` or CUE `TITLE`; may be empty.
    pub title: String,
    /// Hint; may be empty.
    pub artist: String,
    /// Hint from `#EXTALB` or the CUE album title; may be empty.
    pub album: String,
    /// Hint in seconds; `None` = unknown. Always `> 0` when present.
    pub duration: Option<f64>,
    /// CUE track number, 0 = unknown.
    pub track_no: i32,
    /// Year from a CUE sheet's `REM DATE` (the track's own, else the
    /// disc's), 0 = unknown.
    pub year: i32,
    /// CUE sheet sub-track: plays `[start, end)` seconds of `path`.
    pub cue: bool,
    /// CUE start in seconds.
    pub start: f64,
    /// CUE end in seconds; 0 = to the end of the file.
    pub end: f64,
}

impl PlaylistEntry {
    /// An entry for a plain audio file with no hints.
    pub fn new(path: impl Into<String>) -> PlaylistEntry {
        PlaylistEntry {
            path: path.into(),
            ..PlaylistEntry::default()
        }
    }

    /// The initial [`TrackInfo`] for this entry (id 0, state `Unloaded`): the
    /// hints become the title, artist, album and duration; a CUE range is
    /// sanitised (negative or non-finite start → 0, an end not after the start
    /// → 0) and gives the duration when the hint is missing.
    pub fn to_track(&self) -> TrackInfo {
        let mut t = TrackInfo {
            path: self.path.clone(),
            title: self.title.clone(),
            artist: self.artist.clone(),
            album: self.album.clone(),
            track_no: self.track_no.max(0),
            year: self.year.max(0),
            cue: self.cue,
            ..TrackInfo::default()
        };
        if self.cue {
            t.start = if self.start > 0.0 && self.start.is_finite() {
                self.start
            } else {
                0.0
            };
            t.end = if self.end > t.start && self.end.is_finite() {
                self.end
            } else {
                0.0
            };
        }
        let mut d = self.duration.unwrap_or(-1.0);
        if (d <= 0.0 || d.is_nan()) && t.cue && t.end > 0.0 {
            d = t.end - t.start;
        }
        t.duration = if d > 0.0 && d.is_finite() { d } else { 0.0 };
        t
    }
}

/// Why a playlist file could not be read or written.
#[derive(Debug)]
pub enum PlaylistError {
    /// The file does not exist or is not a regular file.
    NotFound,
    /// The file is larger than [`MAX_PLAYLIST_BYTES`].
    TooLarge,
    /// The path to write to is empty.
    InvalidPath,
    /// The file exists but reading it failed.
    Read(io::Error),
    /// Writing the file failed (the previous content is left untouched).
    Write(io::Error),
}

impl fmt::Display for PlaylistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlaylistError::NotFound => f.write_str("playlist file not found"),
            PlaylistError::TooLarge => f.write_str("playlist file is too large (over 16 MB)"),
            PlaylistError::InvalidPath => f.write_str("invalid playlist path"),
            PlaylistError::Read(e) => write!(f, "cannot read playlist file: {e}"),
            PlaylistError::Write(e) => write!(f, "cannot write playlist file: {e}"),
        }
    }
}

impl std::error::Error for PlaylistError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PlaylistError::Read(e) | PlaylistError::Write(e) => Some(e),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Small lexical helpers
// ---------------------------------------------------------------------------

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n' | '\x0b' | '\x0c')
}

/// Trims ASCII whitespace (space, tab, CR, LF, VT, FF).
fn trim_ws(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// True if `s` starts with the ASCII `prefix`, ignoring ASCII case. When it
/// does, `prefix.len()` is a char boundary of `s`.
fn starts_with_ci(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

#[cfg(windows)]
fn is_sep_byte(b: u8) -> bool {
    b == b'/' || b == b'\\'
}

/// Extension (with the dot) of the last path component, as written; empty if
/// none. Both separators count; a leading dot is not an extension.
fn ext_of(path: &str) -> &str {
    let start = path.rfind(['/', '\\']).map_or(0, |i| i + 1);
    match path.rfind('.') {
        Some(dot) if dot > start => &path[dot..],
        _ => "",
    }
}

/// File name without directory and extension (both separators; dot-files
/// kept whole).
fn stem_of(path: &str) -> &str {
    let name = match path.rfind(['/', '\\']) {
        Some(i) => &path[i + 1..],
        None => path,
    };
    match name.rfind('.') {
        Some(dot) if dot > 0 => &name[..dot],
        _ => name,
    }
}

fn is_cue_path(path: &str) -> bool {
    ext_of(path).eq_ignore_ascii_case(".cue")
}

/// The non-empty, whitespace-trimmed lines of `text`, without a leading BOM.
/// CR, LF and CRLF all end a line.
fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.strip_prefix('\u{FEFF}')
        .unwrap_or(text)
        .split(['\r', '\n'])
        .map(trim_ws)
        .filter(|l| !l.is_empty())
}

/// Locale-independent decimal number: `[+-]digits[.digits]` or `[+-].digits`,
/// surrounding whitespace allowed. Digits beyond 1e-18 are ignored.
fn parse_number(s: &str) -> Option<f64> {
    let b = trim_ws(s).as_bytes();
    let mut i = 0;
    let neg = match b.first() {
        Some(b'-') => {
            i = 1;
            true
        }
        Some(b'+') => {
            i = 1;
            false
        }
        _ => false,
    };
    let mut any = false;
    let mut v = 0.0f64;
    while i < b.len() && b[i].is_ascii_digit() {
        v = v * 10.0 + f64::from(b[i] - b'0');
        any = true;
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let (mut frac, mut scale) = (0u64, 1u64);
        while i < b.len() && b[i].is_ascii_digit() {
            any = true;
            if scale < 1_000_000_000_000_000_000 {
                frac = frac * 10 + u64::from(b[i] - b'0');
                scale *= 10;
            }
            i += 1;
        }
        v += frac as f64 / scale as f64;
    }
    if !any || i != b.len() || !v.is_finite() {
        return None;
    }
    Some(if neg { -v } else { v })
}

/// A [`parse_number`] that is a whole number in the `i32` range (±2147483647).
fn parse_int(s: &str) -> Option<i32> {
    let d = parse_number(s)?;
    if d != d.floor() || !(-2_147_483_647.0..=2_147_483_647.0).contains(&d) {
        return None;
    }
    Some(d as i32)
}

/// Appends seconds with up to microsecond precision (`12`, `33.44`,
/// `0.013333`); `0` for non-positive or non-finite values; at most 1e9.
fn push_seconds(out: &mut String, v: f64) {
    if v <= 0.0 || !v.is_finite() {
        out.push('0');
        return;
    }
    let us = (v.min(1e9) * 1e6).round() as i64;
    let _ = write!(out, "{}", us / 1_000_000);
    let mut frac = us % 1_000_000;
    if frac == 0 {
        return;
    }
    let mut digits = 6;
    while frac % 10 == 0 {
        frac /= 10;
        digits -= 1;
    }
    let _ = write!(out, ".{frac:0digits$}");
}

/// Appends `s` with CR and LF replaced by spaces (one line in the file).
fn push_one_line(out: &mut String, s: &str) {
    for (i, part) in s.split(['\r', '\n']).enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(part);
    }
}

/// `"Artist - Title"` → (artist, title), split at the first `" - "`, each
/// trimmed (ideographic spaces included). `"Artist - "` keeps `"Artist"` as
/// the title.
fn split_artist_title(display: &str) -> (String, String) {
    let t = text::trim(display);
    let Some(dash) = t.find(" - ") else {
        return (String::new(), t.to_owned());
    };
    let artist = text::trim(&t[..dash]);
    let title = text::trim(&t[dash + 3..]);
    if title.is_empty() {
        (String::new(), artist.to_owned())
    } else {
        (artist.to_owned(), title.to_owned())
    }
}

/// The key under which two spellings of one file compare equal: the path
/// itself, or on Windows (case-insensitive file systems) its
/// [`windows_case_key`].
fn path_key(p: &str) -> Cow<'_, str> {
    if cfg!(windows) {
        Cow::Owned(windows_case_key(p))
    } else {
        Cow::Borrowed(p)
    }
}

/// `p` with `/` turned into `\` and every character replaced by its simple
/// upper-case form, as NTFS compares names. Used for duplicate detection on
/// Windows.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn windows_case_key(p: &str) -> String {
    let mut k = String::with_capacity(p.len());
    for c in p.chars() {
        k.push(match c {
            '/' => '\\',
            c if c.is_ascii() => c.to_ascii_uppercase(),
            c => {
                let mut up = c.to_uppercase();
                match (up.next(), up.next()) {
                    (Some(u), None) => u,
                    _ => c,
                }
            }
        });
    }
    k
}

// ---------------------------------------------------------------------------
// Path resolution
// ---------------------------------------------------------------------------

fn hex_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Percent-decodes `s` into `out`; invalid escapes are kept literally.
fn percent_decode(s: &str, out: &mut Vec<u8>) {
    let b = s.as_bytes();
    out.reserve(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(hi), Some(lo)) = (hex_value(b[i + 1]), hex_value(b[i + 2])) {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
}

/// `scheme://...` with a scheme of two or more characters (so `C://x` is not
/// a URL).
fn has_url_scheme(s: &str) -> bool {
    let b = s.as_bytes();
    if b.is_empty() || !b[0].is_ascii_alphabetic() {
        return false;
    }
    let mut i = 1;
    while i < b.len() && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'+' | b'-' | b'.')) {
        i += 1;
    }
    i >= 2 && b[i..].starts_with(b"://")
}

/// `C:` or the old `C|`.
fn is_drive_spec(b: &[u8]) -> bool {
    b.len() == 2 && b[0].is_ascii_alphabetic() && (b[1] == b':' || b[1] == b'|')
}

/// `file:` URL → local path (UTF-8). Handles `file:///C:/x`, `file:///home/x`,
/// `file://localhost/x`, `file:/x`, the sloppy `file://C:/x` and UNC
/// `file://server/share/x`. `None` for an empty path or an encoded NUL.
fn file_url_to_path(url: &str) -> Option<String> {
    let rest = &url[5..]; // after "file:" (ASCII, checked by the caller)
    let mut p = Vec::new();
    if let Some(rest) = rest.strip_prefix("//") {
        let (host, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
            percent_decode(path, &mut p);
        } else if is_drive_spec(host.as_bytes()) {
            p.push(host.as_bytes()[0]);
            p.push(b':');
            percent_decode(path, &mut p);
        } else {
            p.extend_from_slice(b"//");
            percent_decode(host, &mut p);
            percent_decode(path, &mut p);
        }
    } else {
        percent_decode(rest, &mut p);
    }
    if p.is_empty() || p.contains(&0) {
        return None;
    }
    // Percent-encoded bytes are UTF-8 by RFC 3986; very old tools encoded the
    // ANSI code page instead.
    #[allow(unused_mut)]
    let mut s = match String::from_utf8(p) {
        Ok(s) => s,
        Err(e) => text::decode_auto(e.as_bytes()).into_owned(),
    };
    #[cfg(windows)]
    {
        // "/C:/x" (or the old "/C|/x") → "C:/x"
        if s.len() >= 3 && s.as_bytes()[0] == b'/' && is_drive_spec(&s.as_bytes()[1..3]) {
            s.remove(0);
        }
        if s.len() >= 2 && is_drive_spec(&s.as_bytes()[..2]) {
            s.replace_range(1..2, ":");
        }
    }
    Some(s)
}

/// The drive (`E:`) or share (`\\server\share`) an absolute Windows
/// directory lives on.
#[cfg(windows)]
fn windows_root(dir: &str) -> Option<&str> {
    let b = dir.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return Some(&dir[..2]);
    }
    if b.len() > 2 && is_sep_byte(b[0]) && is_sep_byte(b[1]) && !is_sep_byte(b[2]) {
        let next_sep = |from: usize| {
            b[from..]
                .iter()
                .position(|&c| is_sep_byte(c))
                .map_or(b.len(), |i| from + i)
        };
        let server_end = next_sep(2);
        if server_end >= b.len() {
            return Some(dir);
        }
        return Some(&dir[..next_sep(server_end + 1)]);
    }
    None
}

/// Turns a playlist path line into an absolute UTF-8 path. `None` for URLs
/// that are not local files and for empty entries.
fn resolve_entry_path(raw: &str, base_dir: &str) -> Option<String> {
    let mut raw = trim_ws(raw);
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        raw = trim_ws(&raw[1..raw.len() - 1]);
    }
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let p: Cow<'_, str> = if starts_with_ci(raw, "file:") {
        Cow::Owned(file_url_to_path(raw)?)
    } else if has_url_scheme(raw) {
        return None;
    } else {
        Cow::Borrowed(raw)
    };
    #[cfg(not(windows))]
    {
        // A drive-letter path written on Windows cannot be resolved here;
        // keep it as written (with '/' separators) so the entry shows as
        // missing rather than as a bogus path under base_dir.
        let b = p.as_bytes();
        if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
            return Some(p.replace('\\', "/"));
        }
        // Nor can a share (\\server\share\a.mp3). Exactly as written: with
        // '/' it would be a folder of this system, and lost for Windows
        // when the list is saved.
        if b.starts_with(b"\\\\") {
            return Some(p.into_owned());
        }
    }
    #[cfg(windows)]
    {
        // Root-relative "\Music\a.mp3": on the playlist's drive or share
        // (paths::join would hand it to the current directory's drive).
        let b = p.as_bytes();
        if !b.is_empty() && is_sep_byte(b[0]) && !(b.len() >= 2 && is_sep_byte(b[1])) {
            if let Some(root) = windows_root(base_dir) {
                let out = paths::absolute(&format!("{root}{p}"));
                return (!out.is_empty()).then_some(out);
            }
        }
    }
    // join() keeps `p` when it is absolute.
    let out = if base_dir.is_empty() {
        paths::absolute(&p)
    } else {
        paths::absolute(&paths::join(base_dir, &p))
    };
    (!out.is_empty()).then_some(out)
}

// ---------------------------------------------------------------------------
// M3U
// ---------------------------------------------------------------------------

/// `#EXTINF:` payload: `<duration>[ attr="v" ...],<display>`.
fn parse_extinf(s: &str, e: &mut PlaylistEntry) {
    let mut quoted = false;
    let comma = s.bytes().position(|c| {
        if c == b'"' {
            quoted = !quoted;
        }
        c == b',' && !quoted
    });
    let mut info = trim_ws(&s[..comma.unwrap_or(s.len())]);
    if let Some(sp) = info.find([' ', '\t']) {
        info = &info[..sp]; // IPTV-style attributes
    }
    e.duration = parse_number(info).filter(|&d| d > 0.0);
    match comma {
        Some(c) => (e.artist, e.title) = split_artist_title(&s[c + 1..]),
        None => {
            e.artist.clear();
            e.title.clear();
        }
    }
}

/// `#WP-CUE:<start>,<end>,<track_no>`
fn parse_wp_cue(s: &str, e: &mut PlaylistEntry) {
    let mut parts = s.splitn(3, ',');
    let (Some(a), Some(b), Some(c)) = (parts.next(), parts.next(), parts.next()) else {
        return;
    };
    let (Some(start), Some(end), Some(no)) = (parse_number(a), parse_number(b), parse_int(c))
    else {
        return;
    };
    if start < 0.0 || end < 0.0 {
        return;
    }
    e.cue = true;
    e.start = start;
    e.end = if end > start { end } else { 0.0 };
    e.track_no = no.max(0);
}

/// Parses M3U / M3U8 text. `#EXTINF`, `#EXTALB`, `#EXTART` and `#WP-CUE`
/// hints apply to the next path line only (also when that line is skipped,
/// e.g. a URL). Relative paths are resolved against `base_dir`.
pub fn parse_m3u(text: &str, base_dir: &str) -> Vec<PlaylistEntry> {
    let mut out = Vec::new();
    let mut pending = PlaylistEntry::default();
    let mut extart = String::new();
    for line in lines(text) {
        if line.starts_with('#') {
            if starts_with_ci(line, "#EXTINF:") {
                parse_extinf(&line[8..], &mut pending);
            } else if starts_with_ci(line, "#EXTALB:") {
                pending.album = text::trim(&line[8..]).to_owned();
            } else if starts_with_ci(line, "#EXTART:") {
                extart = text::trim(&line[8..]).to_owned();
            } else if starts_with_ci(line, "#WP-CUE:") {
                parse_wp_cue(&line[8..], &mut pending);
            }
            continue; // #EXTM3U, #PLAYLIST, #EXTGRP, comments
        }
        let mut entry = std::mem::take(&mut pending);
        if let Some(path) = resolve_entry_path(line, base_dir) {
            entry.path = path;
            if entry.artist.is_empty() && !extart.is_empty() {
                entry.artist = std::mem::take(&mut extart);
            }
            out.push(entry);
        }
        extart.clear();
    }
    out
}

// ---------------------------------------------------------------------------
// PLS
// ---------------------------------------------------------------------------

/// Parses PLS text (`FileN`, `TitleN`, `LengthN` in any order, keys
/// case-insensitive). Entries come out in `N` order; items without a usable
/// `FileN` are dropped.
pub fn parse_pls(text: &str, base_dir: &str) -> Vec<PlaylistEntry> {
    #[derive(Default)]
    struct Item<'a> {
        file: &'a str,
        title: &'a str,
        length: Option<f64>,
    }
    let mut items: BTreeMap<u32, Item<'_>> = BTreeMap::new();
    for line in lines(text) {
        if line.starts_with(['[', ';', '#']) {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (trim_ws(key), trim_ws(value));
        let (field, num) = if starts_with_ci(key, "File") {
            (0, &key[4..])
        } else if starts_with_ci(key, "Title") {
            (1, &key[5..])
        } else if starts_with_ci(key, "Length") {
            (2, &key[6..])
        } else {
            continue;
        };
        if num.is_empty() || num.len() > 9 || !num.bytes().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(n) = num.parse::<u32>() else {
            continue;
        };
        let item = items.entry(n).or_default();
        match field {
            0 => item.file = value,
            1 => item.title = value,
            _ => {
                if let Some(d) = parse_number(value) {
                    item.length = (d > 0.0).then_some(d);
                }
            }
        }
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items.values() {
        if item.file.is_empty() {
            continue;
        }
        let Some(path) = resolve_entry_path(item.file, base_dir) else {
            continue;
        };
        let (artist, title) = split_artist_title(item.title);
        out.push(PlaylistEntry {
            path,
            title,
            artist,
            duration: item.length,
            ..PlaylistEntry::default()
        });
    }
    out
}

// ---------------------------------------------------------------------------
// CUE
// ---------------------------------------------------------------------------

/// TITLE / PERFORMER argument: `"quoted"` (to the last quote, so stray inner
/// quotes survive) or the bare rest of the line.
fn cue_string(args: &str) -> String {
    let mut args = trim_ws(args);
    if let Some(inner) = args.strip_prefix('"') {
        args = match inner.rfind('"') {
            Some(last) => &inner[..last],
            None => inner,
        };
    }
    text::trim(args).to_owned()
}

/// The year of a `REM DATE 1998` line (also `"1998"`, `1998-05-12`,
/// `1998/05`): its leading four digits, if they are a year in 1..=9999.
/// `args` is what follows `REM`.
fn cue_rem_date(args: &str) -> Option<i32> {
    let sp = args.find([' ', '\t'])?;
    let (key, value) = (&args[..sp], &args[sp..]);
    if !key.eq_ignore_ascii_case("DATE") {
        return None;
    }
    let value = cue_string(value);
    let digits = value.bytes().take_while(u8::is_ascii_digit).count();
    if digits != 4 {
        return None;
    }
    value[..4].parse().ok().filter(|&y| y > 0)
}

/// FILE argument: `"name with spaces.flac" WAVE`, or `name.flac WAVE`.
fn cue_file_name(args: &str) -> &str {
    let args = trim_ws(args);
    if let Some(inner) = args.strip_prefix('"') {
        return match inner.find('"') {
            Some(close) => &inner[..close],
            None => inner,
        };
    }
    match args.rfind([' ', '\t']) {
        Some(sp) => trim_ws(&args[..sp]), // drop the file type
        None => args,
    }
}

/// `mm:ss:ff` (75 frames per second; minutes may exceed 99).
fn parse_msf(s: &str) -> Option<f64> {
    let b = trim_ws(s).as_bytes();
    let mut part = [0u64; 3];
    let mut i = 0;
    for (n, slot) in part.iter_mut().enumerate() {
        if i >= b.len() || !b[i].is_ascii_digit() {
            return None;
        }
        let mut v = 0u64;
        while i < b.len() && b[i].is_ascii_digit() {
            v = v * 10 + u64::from(b[i] - b'0');
            if v > 100_000_000 {
                return None;
            }
            i += 1;
        }
        *slot = v;
        if n < 2 {
            if i >= b.len() || b[i] != b':' {
                return None;
            }
            i += 1;
        }
    }
    if i != b.len() {
        return None;
    }
    Some(part[0] as f64 * 60.0 + part[1] as f64 + part[2] as f64 / 75.0)
}

/// Audio extensions tried when a cue's FILE does not exist (the sheet was
/// made for a .wav that was later compressed, or the reverse). Only those
/// that [`is_supported_audio`] accepts are used.
const CUE_ALT_EXTS: &[&str] = &[
    ".flac", ".ape", ".wv", ".wav", ".tta", ".tak", ".m4a", ".mp3", ".ogg", ".opus", ".wma",
    ".aiff", ".aif", ".alac", ".mp4",
];

fn is_absolute_dir(dir: &str) -> bool {
    if cfg!(windows) {
        !dir.is_empty() // paths::absolute() output
    } else {
        dir.starts_with('/') // not a Windows "C:/..." kept as written
    }
}

/// Finds the audio file a cue sheet's FILE line means.
struct CueFileResolver {
    cue_dir: String,
    cue_stem: String,
    listed_dir: Option<String>,
    listing: Vec<String>,
}

impl CueFileResolver {
    fn new(cue_dir: String, cue_stem: String) -> CueFileResolver {
        CueFileResolver {
            cue_dir,
            cue_stem,
            listed_dir: None,
            listing: Vec::new(),
        }
    }

    /// The path for FILE `name`: as written if it exists, else a file with
    /// the same stem and another audio extension (or letter case) in its
    /// folder or next to the sheet, else for a one-file sheet the audio file
    /// named like the sheet; failing all that, the path as written (missing).
    fn resolve(&mut self, name: &str, single_file: bool) -> Option<String> {
        let p = resolve_entry_path(name, &self.cue_dir)?;
        if paths::is_file(&p) {
            return Some(p);
        }
        let stem = stem_of(&p);
        let ext = ext_of(&p);
        if !stem.is_empty() {
            // Same folder as written, other extensions / letter case.
            let dir = paths::parent(&p);
            if is_absolute_dir(dir) {
                if let Some(found) = self.find_stem(dir, stem, ext) {
                    return Some(found);
                }
            }
            // FILE with a folder that no longer applies ("C:\CD\image.wav",
            // "..\rip\image.wav"): look next to the sheet.
            if !self.cue_dir.is_empty() && !paths::same_path(dir, &self.cue_dir) {
                let here = paths::join(&self.cue_dir, &format!("{stem}{ext}"));
                if paths::is_file(&here) {
                    return Some(here);
                }
                let cue_dir = self.cue_dir.clone();
                if let Some(found) = self.find_stem(&cue_dir, stem, ext) {
                    return Some(found);
                }
            }
        }
        // A one-file sheet usually belongs to the audio file named like the
        // sheet itself ("Album.cue" + "Album.flac" while FILE says
        // "CDImage.wav").
        if single_file && !self.cue_stem.is_empty() && !self.cue_dir.is_empty() {
            let (dir, stem) = (self.cue_dir.clone(), self.cue_stem.clone());
            if let Some(found) = self.find_stem(&dir, &stem, "") {
                return Some(found);
            }
        }
        Some(p) // missing: kept so the UI can show it
    }

    fn find_stem(&mut self, dir: &str, stem: &str, orig_ext: &str) -> Option<String> {
        let mut name = String::with_capacity(stem.len() + 6);
        for ext in CUE_ALT_EXTS {
            if ext.eq_ignore_ascii_case(orig_ext) {
                continue;
            }
            name.clear();
            name.push_str(stem);
            name.push_str(ext);
            let cand = paths::join(dir, &name);
            if is_supported_audio(&cand) && paths::is_file(&cand) {
                return Some(cand);
            }
        }
        // Case-insensitive match ("CDImage.wav" vs "cdimage.FLAC" on
        // case-sensitive file systems).
        if self.listed_dir.as_deref() != Some(dir) {
            self.listed_dir = Some(dir.to_owned());
            self.listing = paths::list_files(dir, false, is_supported_audio);
        }
        let want = text::fold_case(stem);
        let mut any = None;
        for f in &self.listing {
            if text::fold_case(stem_of(f)) != want {
                continue;
            }
            if ext_of(f).eq_ignore_ascii_case(orig_ext) {
                return Some(f.clone());
            }
            if any.is_none() {
                any = Some(f);
            }
        }
        any.cloned()
    }
}

/// Parses a CUE sheet. `cue_path` is the sheet's own path: FILE names are
/// resolved against its folder (trying other audio extensions and letter
/// case when the named file does not exist, see the module docs), and a
/// one-file sheet falls back to the audio file named like the sheet.
///
/// Every AUDIO track with a start (INDEX 01, else INDEX 00) inside a FILE
/// becomes an entry; a track ends where the next one in the same file starts
/// (else `end` = 0, to the end of the file). Track PERFORMER overrides the
/// disc's; a missing TITLE gives `"Track NN"`.
pub fn parse_cue(text: &str, cue_path: &str) -> Vec<PlaylistEntry> {
    #[derive(Default)]
    struct Track {
        number: i32,
        audio: bool,
        title: String,
        performer: String,
        year: i32,
        index0: Option<f64>,
        index1: Option<f64>,
        /// FILE current at the TRACK line.
        file_at_track: Option<usize>,
        /// FILE current at INDEX 01.
        file: Option<usize>,
    }
    let mut files: Vec<&str> = Vec::new();
    let mut tracks: Vec<Track> = Vec::new();
    let (mut album, mut disc_performer) = (String::new(), String::new());
    let mut disc_year = 0;

    for line in lines(text) {
        let (cmd, args) = match line.find([' ', '\t']) {
            Some(sp) => (&line[..sp], trim_ws(&line[sp..])),
            None => (line, ""),
        };
        let current_file = files.len().checked_sub(1);
        if cmd.eq_ignore_ascii_case("FILE") {
            files.push(cue_file_name(args));
        } else if cmd.eq_ignore_ascii_case("TRACK") {
            let (no, kind) = match args.find([' ', '\t']) {
                Some(sp) => (&args[..sp], trim_ws(&args[sp..])),
                None => (args, ""),
            };
            tracks.push(Track {
                number: parse_int(no).filter(|&n| n > 0).unwrap_or(0),
                audio: kind.is_empty() || kind.eq_ignore_ascii_case("AUDIO"),
                file_at_track: current_file,
                ..Track::default()
            });
        } else if cmd.eq_ignore_ascii_case("TITLE") {
            match tracks.last_mut() {
                Some(t) => t.title = cue_string(args),
                None => album = cue_string(args),
            }
        } else if cmd.eq_ignore_ascii_case("PERFORMER") {
            match tracks.last_mut() {
                Some(t) => t.performer = cue_string(args),
                None => disc_performer = cue_string(args),
            }
        } else if cmd.eq_ignore_ascii_case("REM") {
            if let Some(year) = cue_rem_date(args) {
                match tracks.last_mut() {
                    Some(t) => t.year = year,
                    None => disc_year = year,
                }
            }
        } else if cmd.eq_ignore_ascii_case("INDEX") {
            let Some(cur) = tracks.last_mut() else {
                continue;
            };
            let Some(sp) = args.find([' ', '\t']) else {
                continue;
            };
            let (Some(no), Some(t)) = (parse_int(&args[..sp]), parse_msf(&args[sp..])) else {
                continue;
            };
            if no == 1 {
                cur.index1 = Some(t);
                // EAC gap layouts put INDEX 01 after the next FILE.
                cur.file = current_file;
            } else if no == 0 {
                cur.index0 = Some(t);
            }
        }
        // Other REM lines, FLAGS, ISRC, CATALOG, PREGAP, POSTGAP, SONGWRITER: ignored.
    }

    // Usable tracks: a start (INDEX 01, else INDEX 00) inside a FILE.
    struct Usable<'a> {
        track: &'a Track,
        file: usize,
        start: f64,
    }
    let usable: Vec<Usable<'_>> = tracks
        .iter()
        .filter_map(|t| match (t.index1, t.file, t.index0, t.file_at_track) {
            (Some(start), Some(file), _, _) => Some(Usable {
                track: t,
                file,
                start,
            }),
            (_, _, Some(start), Some(file)) => Some(Usable {
                track: t,
                file,
                start,
            }),
            _ => None,
        })
        .collect();
    if usable.is_empty() {
        return Vec::new();
    }

    let abs_cue = if cue_path.is_empty() {
        String::new()
    } else {
        paths::absolute(cue_path)
    };
    let (cue_dir, cue_stem) = if abs_cue.is_empty() {
        (String::new(), String::new())
    } else {
        (
            paths::parent(&abs_cue).to_owned(),
            stem_of(&abs_cue).to_owned(),
        )
    };
    let mut resolver = CueFileResolver::new(cue_dir, cue_stem);
    let mut resolved: Vec<Option<Option<String>>> = vec![None; files.len()];
    let single = files.len() == 1;

    let mut out = Vec::with_capacity(usable.len());
    for (k, u) in usable.iter().enumerate() {
        if !u.track.audio {
            continue;
        }
        let path = resolved[u.file].get_or_insert_with(|| resolver.resolve(files[u.file], single));
        let Some(path) = path else {
            continue;
        };
        let end = match usable.get(k + 1) {
            Some(next) if next.file == u.file && next.start > u.start => next.start,
            _ => 0.0,
        };
        let title = if u.track.title.is_empty() {
            format!("Track {:02}", u.track.number)
        } else {
            u.track.title.clone()
        };
        let performer = if u.track.performer.is_empty() {
            &disc_performer
        } else {
            &u.track.performer
        };
        out.push(PlaylistEntry {
            path: path.clone(),
            title,
            artist: performer.clone(),
            album: album.clone(),
            duration: (end > 0.0).then_some(end - u.start),
            track_no: u.track.number,
            year: if u.track.year > 0 {
                u.track.year
            } else {
                disc_year
            },
            cue: true,
            start: u.start,
            end,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Loading
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    M3u,
    Pls,
    Cue,
}

/// Content sniffing for unknown extensions: `[playlist]` on the first line
/// is PLS; FILE and TRACK lines make a cue sheet; anything else is M3U.
fn sniff_kind(text: &str) -> Kind {
    let (mut has_file, mut has_track) = (false, false);
    for (i, line) in lines(text).enumerate() {
        if i == 0 && line.eq_ignore_ascii_case("[playlist]") {
            return Kind::Pls;
        }
        has_file |= starts_with_ci(line, "FILE ");
        has_track |= starts_with_ci(line, "TRACK ");
        if has_file && has_track {
            return Kind::Cue;
        }
    }
    Kind::M3u
}

/// True if `path` has a playlist extension: `.m3u`, `.m3u8`, `.pls` or
/// `.cue` (any case).
pub fn is_playlist_file(path: &str) -> bool {
    let e = ext_of(path);
    [".m3u", ".m3u8", ".pls", ".cue"]
        .iter()
        .any(|x| e.eq_ignore_ascii_case(x))
}

/// Reads any supported playlist file (see the module docs for encodings and
/// path rules). The format follows the extension; an unknown extension is
/// sniffed from the content. An empty file gives an empty list.
///
/// Fails if the file does not exist or is not a regular file, is larger than
/// [`MAX_PLAYLIST_BYTES`], or cannot be read.
pub fn load_playlist_file(path: &str) -> Result<Vec<PlaylistEntry>, PlaylistError> {
    let abs = paths::absolute(path);
    let stat = paths::file_stat(&abs).ok_or(PlaylistError::NotFound)?;
    if stat.size > MAX_PLAYLIST_BYTES {
        return Err(PlaylistError::TooLarge);
    }
    let data = paths::read_file(&abs, MAX_PLAYLIST_BYTES).map_err(PlaylistError::Read)?;
    let ext = ext_of(&abs);
    let text: Cow<'_, str> = match std::str::from_utf8(&data) {
        Ok(s) if ext.eq_ignore_ascii_case(".m3u8") && !data.contains(&0) => Cow::Borrowed(s),
        _ => text::decode_auto(&data),
    };
    let base = paths::parent(&abs);
    let kind = if ext.eq_ignore_ascii_case(".pls") {
        Kind::Pls
    } else if ext.eq_ignore_ascii_case(".cue") {
        Kind::Cue
    } else if ext.eq_ignore_ascii_case(".m3u") || ext.eq_ignore_ascii_case(".m3u8") {
        Kind::M3u
    } else {
        sniff_kind(&text)
    };
    Ok(match kind {
        Kind::Pls => parse_pls(&text, base),
        Kind::Cue => parse_cue(&text, &abs),
        Kind::M3u => parse_m3u(&text, base),
    })
}

// ---------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------

/// The whole seconds `#EXTINF` holds for a duration; -1 = unknown. Two
/// durations with the same value here give the same saved file.
pub(crate) fn extinf_seconds(duration: f64) -> i64 {
    if duration > 0.0 && duration.is_finite() {
        duration.round() as i64
    } else {
        -1
    }
}

/// The M3U8 text [`save_m3u8`] writes for a playlist in folder `dir`.
fn render_m3u8(dir: &str, tracks: &[TrackInfo], relative_paths: bool) -> String {
    let mut prefix = String::with_capacity(dir.len() + 1);
    prefix.push_str(dir);
    if !prefix.ends_with(SEP) {
        prefix.push(SEP);
    }
    let mut out = String::with_capacity(16 + tracks.len() * 160);
    out.push_str("#EXTM3U");
    out.push_str(NEWLINE);
    for t in tracks {
        if t.path.is_empty() || t.path.contains(['\r', '\n']) {
            continue;
        }
        let _ = write!(out, "#EXTINF:{},", extinf_seconds(t.duration));
        push_one_line(&mut out, &t.display_name());
        out.push_str(NEWLINE);
        if !t.album.is_empty() {
            out.push_str("#EXTALB:");
            push_one_line(&mut out, &t.album);
            out.push_str(NEWLINE);
        }
        if t.cue {
            out.push_str("#WP-CUE:");
            push_seconds(&mut out, t.start);
            out.push(',');
            push_seconds(&mut out, t.end);
            let _ = write!(out, ",{}", t.track_no);
            out.push_str(NEWLINE);
        }
        let rel: Option<Cow<'_, str>> = if !relative_paths {
            None
        } else if t.path.len() > prefix.len()
            && t.path.starts_with(&prefix)
            && !t.path[prefix.len()..].contains("..")
        {
            // Fast path for the usual already-normalised absolute path.
            Some(Cow::Borrowed(&t.path[prefix.len()..]))
        } else {
            paths::relative_to(&t.path, dir).map(Cow::Owned)
        };
        match rel.filter(|r| !r.is_empty()) {
            Some(rel) => {
                // "#1 Hit.mp3" would read back as a comment, " x.mp3" as "x.mp3".
                if rel.starts_with('#') || rel.starts_with(is_space) {
                    out.push('.');
                    out.push(SEP);
                }
                out.push_str(&rel);
            }
            None => out.push_str(&t.path),
        }
        out.push_str(NEWLINE);
    }
    out
}

/// Writes `tracks` as UTF-8 M3U8 (format in the module docs) to `path`,
/// atomically (a temporary file renamed over the target). With
/// `relative_paths`, tracks inside the playlist's folder are written relative
/// to it; everything else is absolute. Tracks with an empty path or a line
/// break in the path are left out; line breaks in titles become spaces.
pub fn save_m3u8(
    path: &str,
    tracks: &[TrackInfo],
    relative_paths: bool,
) -> Result<(), PlaylistError> {
    let abs = paths::absolute(path);
    if abs.is_empty() {
        return Err(PlaylistError::InvalidPath);
    }
    let text = render_m3u8(paths::parent(&abs), tracks, relative_paths);
    paths::write_file_atomic(&abs, text.as_bytes()).map_err(PlaylistError::Write)
}

// ---------------------------------------------------------------------------
// Expanding dropped / opened paths
// ---------------------------------------------------------------------------

/// One directory's files (natural order): cue sheets replace the audio files
/// they reference, at the position of the first such file (or of the sheet).
/// Takes the strings out of `files`.
fn expand_dir_files(files: &mut [String], out: &mut Vec<PlaylistEntry>) {
    if !files.iter().any(|f| is_cue_path(f)) {
        out.extend(
            files
                .iter_mut()
                .map(|f| PlaylistEntry::new(std::mem::take(f))),
        );
        return;
    }

    struct Sheet {
        pos: usize,
        tracks: Vec<PlaylistEntry>,
    }
    let mut sheets: Vec<Sheet> = Vec::new();
    let mut covered: HashMap<String, usize> = HashMap::new(); // audio key → sheet index
    for (i, f) in files.iter().enumerate() {
        if !is_cue_path(f) {
            continue;
        }
        let tracks = match load_playlist_file(f) {
            Ok(t) if !t.is_empty() => t,
            _ => continue,
        };
        let mut keys: Vec<String> = Vec::new();
        let (mut new_file, mut any_exists) = (false, false);
        for t in &tracks {
            let k = path_key(&t.path);
            if keys.iter().any(|x| *x == *k) {
                continue;
            }
            new_file |= !covered.contains_key(&*k);
            any_exists = any_exists || paths::is_file(&t.path);
            keys.push(k.into_owned());
        }
        // Skip sheets for audio that is not there, and second copies of a
        // sheet (downloads often carry the same .cue in two encodings).
        if !any_exists || !new_file {
            continue;
        }
        for k in keys {
            covered.entry(k).or_insert(sheets.len());
        }
        sheets.push(Sheet { pos: i, tracks });
    }

    let mut hidden = vec![false; files.len()];
    for (i, f) in files.iter().enumerate() {
        if is_cue_path(f) {
            continue;
        }
        if let Some(&s) = covered.get(&*path_key(f)) {
            hidden[i] = true;
            sheets[s].pos = sheets[s].pos.min(i);
        }
    }
    let mut order: Vec<usize> = (0..sheets.len()).collect();
    order.sort_by_key(|&k| sheets[k].pos); // stable

    let mut next = 0;
    for i in 0..files.len() {
        while next < order.len() && sheets[order[next]].pos == i {
            out.append(&mut sheets[order[next]].tracks);
            next += 1;
        }
        if !hidden[i] && !is_cue_path(&files[i]) {
            out.push(PlaylistEntry::new(std::mem::take(&mut files[i])));
        }
    }
}

fn expand_folder(dir: &str, out: &mut Vec<PlaylistEntry>) {
    let mut files = paths::list_files(dir, true, |p| is_cue_path(p) || is_supported_audio(p));
    // list_files emits each directory's files contiguously.
    let mut i = 0;
    while i < files.len() {
        let d = paths::parent(&files[i]);
        let mut j = i + 1;
        while j < files.len() && paths::parent(&files[j]) == d {
            j += 1;
        }
        expand_dir_files(&mut files[i..j], out);
        i = j;
    }
}

/// Expands user-supplied paths, in order, into playlist entries:
///
/// * an audio file ([`is_supported_audio`]) → one entry (also when it does
///   not exist: it is shown as missing);
/// * a playlist file → its entries (a `.cue` expands into its tracks);
/// * a folder → a recursive scan in natural order; inside each folder, audio
///   files referenced by a `.cue` sheet in that folder are replaced by the
///   sheet's tracks; other playlist files inside folders are ignored.
///
/// Anything else (empty strings, other files, unreadable playlists) is
/// skipped. Duplicate paths are kept (the caller may dedupe).
pub fn expand_paths<S: AsRef<str>>(paths_in: &[S]) -> Vec<PlaylistEntry> {
    let mut out = Vec::new();
    for raw in paths_in {
        let raw = raw.as_ref();
        if raw.is_empty() {
            continue;
        }
        let p = paths::absolute(raw);
        if p.is_empty() {
            continue;
        }
        if paths::is_dir(&p) {
            expand_folder(&p, &mut out);
        } else if is_playlist_file(&p) {
            if let Ok(mut v) = load_playlist_file(&p) {
                if out.is_empty() {
                    out = v;
                } else {
                    out.append(&mut v);
                }
            }
        } else if is_supported_audio(&p) {
            out.push(PlaylistEntry::new(p));
        }
    }
    out
}
