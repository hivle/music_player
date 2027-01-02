//! Music library: the tracks found in the user's music folders, grouped into
//! albums.
//!
//! A [`Library`] is owned by the UI thread. Scanning happens on one
//! background thread ([`Library::start_scan`]) and its results are merged
//! into the snapshot by [`Library::apply_scan_results`], which the UI calls
//! after the scan's notify callback asked it to.
//!
//! # Scan
//!
//! Incremental and cheap on restart:
//!
//! 1. List the audio files ([`formats::is_supported_audio`]) and `.cue`
//!    sheets under every folder, recursively, in the order of
//!    [`paths::list_files`]. Folders that overlap are listed once. A sheet
//!    expands to virtual tracks and hides the audio file it covers (the
//!    folder rules of [`playlist_io::expand_paths`]: a sheet whose audio is
//!    missing, or that adds no file not already taken by an earlier sheet of
//!    the folder, is ignored).
//! 2. For each file: stat it; a [`TagCache`] hit on (path, size, mtime) opens
//!    nothing, otherwise [`tags::read`] runs and the cache stores the result.
//!    A file that was in the snapshot with the same mtime and hits the cache
//!    is unchanged: nothing is published for it.
//! 3. Results are published in batches (about every 250 tracks or 300 ms),
//!    so a first scan of a big library fills the UI progressively. The notify
//!    callback is coalesced: it fires when a batch arrives while nothing was
//!    pending.
//! 4. A finished scan publishes a marker that removes the tracks it did not
//!    see (deleted files, folders no longer listed). A cancelled scan removes
//!    nothing.
//!
//! The previous library is shown at start-up from the index file
//! ([`Library::load_index`], [`INDEX_FILE_NAME`]) before a scan confirms it.
//!
//! # Album grouping ([`Library::album_key`])
//!
//! * The *album folder* of a file is its parent folder, or the grandparent
//!   when the parent is a disc folder (`CD1`, `Disc 2`, `disk-3`,
//!   `CD 01 - Live`: cd / disc / disk, optional separators ` -_.`, one or two
//!   digits, then the end or a character that is not an ASCII letter or
//!   digit), so multi-disc albums ripped into sub-folders stay one album.
//! * Album tag empty: `"folder:"` + album folder (compared like paths:
//!   case-insensitive with either separator on Windows, written lower-case
//!   with `\` there as the C++ app did; exact elsewhere). The album title is
//!   that folder's name.
//! * Album artist set: folded album artist + `'\x1f'` + folded album. Guests
//!   in it ("A feat. B", "A (ft. B)", "A featuring B") are left out, so that
//!   the songs of A's album with guests stay in it. Track
//!   artists ("feat." tracks, compilations with an album artist) and folders
//!   do not matter.
//! * Album artist empty: `"dir:"` + album folder + `'\x1f'` + folded album.
//!   Tracks with the same album title in the same album folder are one album
//!   whatever their track artists (compilations without an album artist);
//!   the same title in different folders gives different albums.
//!
//! * Then albums of the same title by "A" and "A, B" ("A; B", "A、B"), or by
//!   "A, B" and "A, C", are joined to one of A, if the library has an artist A
//!   without others. (So "Earth, Wind & Fire" stays one name. An album all by
//!   "A, B" stays theirs.) [`Library::album_key`] does not know of this; look
//!   the album up in the library.
//!
//! "Folded" is [`text::fold_case`] of the [`text::trim`]med tag, so case,
//! fullwidth forms and katakana / hiragana do not split an album.
//!
//! The album's artist is its album artist tag; else the track artist of more
//! than half of the tracks that have one (both without guests, unless all have
//! the same); else [`VARIOUS_ARTISTS`] (or `""`
//! when no track has an artist).
//!
//! # Snapshot order
//!
//! Albums by artist (natural order), title (natural), key; the tracks of an
//! album by disc, track number, file name (natural), path, CUE start. The
//! track list is laid out album by album, so an album's tracks are
//! consecutive.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::hash::{BuildHasherDefault, Hasher};
use std::io;
use std::ops::Range;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[cfg(doc)]
use crate::formats;
use crate::formats::is_supported_audio;
use crate::paths::{self, FileStat};
use crate::playlist_io::{self, PlaylistEntry};
use crate::tags::{self, TagCache};
use crate::text;
use crate::track::{TagFields, TrackInfo, TrackState};

#[cfg(test)]
#[path = "library_tests.rs"]
mod tests;

/// File name of the library index in the app data directory. New in the
/// Rust version: the C++ app's `library.idx` is never read or written.
pub const INDEX_FILE_NAME: &str = "library.rs.idx";

/// The album artist shown for an album whose tracks have different artists
/// and no album artist tag (the UI may translate it).
pub const VARIOUS_ARTISTS: &str = "Various Artists";

/// First line of an index file. The C++ app wrote `WPLIBINDEX 1` to
/// `library.idx`; this format lives in its own file and is never mixed.
const INDEX_HEADER: &str = "WPLIBINDEX-RS 2";
/// Versions up to 2.1.26: records without the last field.
const INDEX_HEADER_1: &str = "WPLIBINDEX-RS 1";
const INDEX_FIELDS: usize = 17;
/// Index files larger than this are not loaded (20 000 tracks take ~4 MB).
const INDEX_READ_LIMIT: u64 = 256 << 20;
/// Times and durations above this (ms, ~31 years) are corrupt.
const MAX_INDEX_MS: i64 = 1_000_000_000_000;

const BATCH_TRACKS: usize = 250;
const BATCH_INTERVAL: Duration = Duration::from_millis(300);

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// One album of the snapshot.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Album {
    /// [`Library::album_key`] of its tracks.
    pub key: String,
    /// The album tag (trimmed); the album folder's name if untagged.
    pub title: String,
    /// The album artist; else the most common track artist (more than half
    /// of the tracks that have one); else [`VARIOUS_ARTISTS`], or `""` when no
    /// track has an artist.
    pub artist: String,
    /// The highest year among its tracks; 0 = unknown.
    pub year: i32,
    /// Sum of the track durations, seconds.
    pub duration: f64,
    /// Newest file modification time among its tracks (seconds since the
    /// Unix epoch), for "recently added".
    pub added: i64,
    /// Indices into [`Library::tracks`], in album order (disc, track, file
    /// name). Never empty, and consecutive.
    pub tracks: Vec<usize>,
    /// Path of the track whose cover represents the album (its first track).
    pub cover_path: String,
}

/// Orders for [`Library::sorted_albums`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AlbumSort {
    /// Artist (natural order), then year, oldest first.
    #[default]
    Artist,
    /// Title (natural order).
    Title,
    /// Year, newest first.
    Year,
    /// [`Album::added`], newest first.
    RecentlyAdded,
}

/// Progress of the current (or last) scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Progress {
    /// Files to read (audio files, a CUE image counting once), known once the
    /// folders have been listed.
    pub files_found: usize,
    /// Files read so far.
    pub files_done: usize,
    /// The scan ran to the end (it was not cancelled).
    pub finished: bool,
}

/// The notify callback of [`Library::start_scan`].
pub type ScanNotify = Box<dyn Fn() + Send + Sync>;

// ---------------------------------------------------------------------------
// Hashing
// ---------------------------------------------------------------------------

/// Hasher for keys that are already well-mixed 64-bit hashes.
#[derive(Default)]
struct IdHasher(u64);

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = mix64(self.0 ^ u64::from(b));
        }
    }

    fn write_u64(&mut self, v: u64) {
        self.0 = v;
    }
}

type IdBuild = BuildHasherDefault<IdHasher>;
type IdSet = HashSet<u64, IdBuild>;
type IdMap<V> = HashMap<u64, V, IdBuild>;

/// splitmix64 finaliser.
fn mix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// 64-bit string hash, 8 bytes per step.
struct WordHash {
    h: u64,
    word: u64,
    n: u32,
    len: u64,
}

impl WordHash {
    fn new() -> WordHash {
        WordHash {
            h: 0x9E37_79B9_7F4A_7C15,
            word: 0,
            n: 0,
            len: 0,
        }
    }

    fn step(&mut self, w: u64) {
        self.h = (self.h ^ w).wrapping_mul(0xC6A4_A793_5BD1_E995);
        self.h ^= self.h >> 29;
    }

    fn byte(&mut self, b: u8) {
        self.word |= u64::from(b) << (8 * self.n);
        self.n += 1;
        self.len += 1;
        if self.n == 8 {
            self.step(self.word);
            self.word = 0;
            self.n = 0;
        }
    }

    fn bytes(&mut self, s: &[u8]) {
        let mut rest = s;
        if self.n == 0 {
            let mut chunks = s.chunks_exact(8);
            for c in &mut chunks {
                let mut w = [0u8; 8];
                w.copy_from_slice(c);
                self.step(u64::from_le_bytes(w));
            }
            rest = chunks.remainder();
            self.len += (s.len() - rest.len()) as u64;
        }
        for &b in rest {
            self.byte(b);
        }
    }

    fn finish(mut self) -> u64 {
        if self.n != 0 {
            let w = self.word;
            self.step(w);
        }
        mix64(self.h ^ self.len.wrapping_mul(0xFF51_AFD7_ED55_8CCD))
    }
}

fn str_hash(s: &str) -> u64 {
    let mut h = WordHash::new();
    h.bytes(s.as_bytes());
    h.finish()
}

// ---------------------------------------------------------------------------
// Path comparison
// ---------------------------------------------------------------------------
//
// Paths compare like `paths::same_path` on already normalised absolute
// paths: on Windows case-insensitively (simple upper-case mapping, as NTFS)
// with either separator; elsewhere exactly. Album keys and hashes use the
// same canonical form, so spellings that compare equal key and hash alike.

/// The canonical form of one path character on Windows: `/` → `\`, then
/// the lower-case form of the simple upper-case mapping (characters whose
/// mappings are not single characters stay as they are). Spellings NTFS
/// treats as equal get the same form, and keys read like the C++ app's
/// (`c:\music\été`; it lower-cased ASCII only, so a key restored from its
/// `session.source.album` still matches unless the folder name has
/// upper-case non-ASCII letters).
#[cfg(windows)]
fn path_canon(c: char) -> char {
    if c.is_ascii() {
        return if c == '/' {
            '\\'
        } else {
            c.to_ascii_lowercase()
        };
    }
    let mut up = c.to_uppercase();
    let Some(u) = (match (up.next(), up.next()) {
        (Some(u), None) => Some(u),
        _ => None,
    }) else {
        return c;
    };
    let mut low = u.to_lowercase();
    match (low.next(), low.next()) {
        (Some(l), None) => l,
        _ => u,
    }
}

#[cfg(windows)]
fn path_equal(a: &str, b: &str) -> bool {
    a == b || a.chars().map(path_canon).eq(b.chars().map(path_canon))
}

#[cfg(not(windows))]
fn path_equal(a: &str, b: &str) -> bool {
    a == b
}

#[cfg(windows)]
fn path_hash(p: &str) -> u64 {
    let mut h = WordHash::new();
    let mut buf = [0u8; 4];
    for c in p.chars() {
        for &b in path_canon(c).encode_utf8(&mut buf).as_bytes() {
            h.byte(b);
        }
    }
    h.finish()
}

#[cfg(not(windows))]
fn path_hash(p: &str) -> u64 {
    str_hash(p)
}

/// Appends the canonical form of `dir` (see [`path_equal`]).
#[cfg(windows)]
fn push_path_key(out: &mut String, dir: &str) {
    out.extend(dir.chars().map(path_canon));
}

#[cfg(not(windows))]
fn push_path_key(out: &mut String, dir: &str) {
    out.push_str(dir);
}

/// Milliseconds of a time in seconds; 0 for negative, NaN or absurd values.
fn to_ms(seconds: f64) -> i64 {
    if seconds.is_nan() || seconds <= 0.0 || seconds > 1e9 {
        return 0;
    }
    (seconds * 1000.0).round() as i64
}

/// Identity of a track: path + CUE start (ms).
fn track_hash(path: &str, start: f64) -> u64 {
    mix64(path_hash(path) ^ mix64(to_ms(start) as u64))
}

fn album_hash(key: &str) -> u64 {
    str_hash(key)
}

fn same_track_id(t: &TrackInfo, path: &str, start: f64) -> bool {
    to_ms(t.start) == to_ms(start) && path_equal(&t.path, path)
}

// ---------------------------------------------------------------------------
// Lexical helpers
// ---------------------------------------------------------------------------

fn is_sep(c: char) -> bool {
    c == '/' || c == '\\'
}

fn trim_seps(mut p: &str) -> &str {
    while p.len() > 1 && p.ends_with(is_sep) {
        p = &p[..p.len() - 1];
    }
    p
}

/// Lexical parent accepting both separators: `"/a/b"` → `"/a"`, `"/a"` →
/// `"/"`, `"a"` → `""`.
fn parent_of(p: &str) -> &str {
    let p = trim_seps(p);
    match p.rfind(is_sep) {
        None => "",
        Some(0) => &p[..1],
        Some(s) => &p[..s],
    }
}

/// Lexical last component accepting both separators.
fn name_of(p: &str) -> &str {
    let p = trim_seps(p);
    match p.rfind(is_sep) {
        None => p,
        Some(s) => &p[s + 1..],
    }
}

/// `CD1`, `cd 2`, `Disc 01`, `DISK-3`, `CD2 - Bonus`: a disc sub-folder.
fn is_disc_folder(name: &str) -> bool {
    let b = name.as_bytes();
    let prefix = ["disc", "disk", "cd"].iter().find_map(|w| {
        (b.len() >= w.len() && b[..w.len()].eq_ignore_ascii_case(w.as_bytes())).then_some(w.len())
    });
    let Some(mut i) = prefix else {
        return false;
    };
    while i < b.len() && matches!(b[i], b' ' | b'-' | b'_' | b'.') {
        i += 1;
    }
    let digits = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i == digits || i - digits > 2 {
        return false;
    }
    i == b.len() || !b[i].is_ascii_alphanumeric()
}

/// The folder that represents the album of a file (see the module docs).
fn album_folder(path: &str) -> &str {
    let dir = parent_of(path);
    if is_disc_folder(name_of(dir)) {
        let up = parent_of(dir);
        if !up.is_empty() && up != dir {
            return up;
        }
    }
    dir
}

pub(crate) fn fold(s: &str) -> String {
    text::fold_case(text::trim(s))
}

/// The words between an artist and the guests.
const GUEST_WORDS: [&str; 3] = ["featuring", "feat", "ft"];

/// `name` without its guests: what comes before "feat.", "ft." or
/// "featuring" (a word of its own, also after a bracket; fullwidth ones too).
/// All of it if there are none, or nothing before them.
pub(crate) fn without_guests(name: &str) -> &str {
    let name = text::trim(name);
    // Every character as a plain small one.
    let plain = |c: char| match c {
        '\u{FF01}'..='\u{FF5E}' => (c as u32 - 0xFEE0) as u8 as char,
        '\u{3000}' => ' ',
        c => c,
    };
    let chars: Vec<(usize, char)> = name
        .char_indices()
        .map(|(at, c)| (at, plain(c).to_ascii_lowercase()))
        .collect();
    // What follows a guest word at `i`.
    let after = |i: usize| {
        GUEST_WORDS.iter().find_map(|word| {
            let end = i + word.len();
            let here = chars.get(i..end)?.iter().map(|c| c.1).eq(word.chars());
            (here && matches!(chars.get(end)?.1, '.' | ' ')).then_some(end)
        })
    };
    for i in 1..chars.len() {
        if !matches!(chars[i - 1].1, ' ' | '(' | '[') {
            continue;
        }
        let Some(end) = after(i) else { continue };
        // "Little Feat feat. ...": the first one is of the name.
        let next = (end..chars.len()).find(|&k| !matches!(chars[k].1, '.' | ' ' | '(' | '['));
        if next.is_some_and(|k| after(k).is_some()) {
            continue;
        }
        let main =
            name[..chars[i].0].trim_end_matches(|c| matches!(plain(c), '(' | '[' | ' ' | ','));
        return if has_text(main) { main } else { name };
    }
    name
}

/// The first "vs", "vs." or "versus" between two names, as in "A Vs. B": a
/// word of its own with something on both sides, in any letter case.
pub(crate) fn versus(name: &str) -> Option<Range<usize>> {
    let mut from = 0;
    for word in name.split_whitespace() {
        let at = from + name[from..].find(word)?;
        let end = at + word.len();
        from = end;
        let is = ["vs", "vs.", "versus"]
            .iter()
            .any(|w| word.eq_ignore_ascii_case(w));
        if is && has_text(&name[..at]) && has_text(&name[end..]) {
            return Some(at..end);
        }
    }
    None
}

/// The first of several artists in a folded name ("a, b", "a; b", "a、b",
/// "a vs. b"), or `None` if there is one only.
fn first_of_several(folded: &str) -> Option<&str> {
    let comma = folded.find([',', ';', '、']).map(|i| {
        let len = folded[i..].chars().next().map_or(0, char::len_utf8);
        i..i + len
    });
    let at = comma
        .into_iter()
        .chain(versus(folded))
        .min_by_key(|r| r.start)?;
    let (first, rest) = (&folded[..at.start], &folded[at.end..]);
    let first = text::trim(first);
    (has_text(first) && has_text(rest)).then_some(first)
}

/// The first artists of the names in `tracks` that list several, if they are
/// there on their own too: "a, b" is then a with b. (Nobody is called
/// "earth" where "earth, wind & fire" is one name.) Folded.
fn leaders(tracks: &[TrackInfo]) -> HashSet<String> {
    let mut names: HashSet<&str> = HashSet::new();
    for t in tracks {
        names.insert(&t.artist);
        names.insert(&t.album_artist);
    }
    let folded: HashSet<String> = names
        .iter()
        .map(|n| without_guests(&text::fold_case(n)).to_owned())
        .collect();
    folded
        .iter()
        .filter_map(|n| first_of_several(n))
        .filter(|&n| folded.contains(n))
        .map(str::to_owned)
        .collect()
}

/// The first artist of the folded `name` if it is one of `leaders`.
fn leader<'a>(name: &'a str, leaders: &HashSet<String>) -> Option<&'a str> {
    first_of_several(name).filter(|&n| leaders.contains(n))
}

/// Whether both albums have a song at the same place: then they are two
/// recordings of one title, not parts of one album.
fn same_places(tracks: &[TrackInfo], a: &[usize], b: &[usize]) -> bool {
    // (Discs without a number of their own: by their folder, "CD2".)
    let folder = |t: &TrackInfo| -> String {
        let name = name_of(parent_of(&t.path));
        if t.disc_no <= 0 && is_disc_folder(name) {
            fold(name)
        } else {
            String::new()
        }
    };
    let places = |mem: &[usize]| -> HashSet<(i32, String, i32)> {
        (mem.iter().map(|&i| &tracks[i]))
            .filter(|t| t.track_no > 0)
            .map(|t| (t.disc_no.max(1), folder(t), t.track_no))
            .collect()
    };
    !places(a).is_disjoint(&places(b))
}

/// How the first of several artists is written in `name`.
fn first_as_written(name: &str) -> &str {
    let comma = name.find([',', '，', ';', '；', '、', '､']);
    let end = comma.into_iter().chain(versus(name).map(|r| r.start)).min();
    text::trim(&name[..end.unwrap_or(name.len())])
}

/// The one name for spellings that differ in their guests only: one that has
/// none, else the one they all are, else what they share.
fn main_name<'a>(names: &[&'a str]) -> &'a str {
    let first = names.first().map_or("", |n| text::trim(n));
    if let Some(n) = names.iter().find(|n| without_guests(n) == text::trim(n)) {
        return text::trim(n);
    }
    if names.iter().all(|n| text::trim(n) == first) {
        return first;
    }
    without_guests(first)
}

fn has_text(s: &str) -> bool {
    !text::trim(s).is_empty()
}

/// A `.cue` file name (a bare `.cue` dot-file is not one).
fn is_cue_file(p: &str) -> bool {
    let name = name_of(p).as_bytes();
    name.len() > 4 && name[name.len() - 4..].eq_ignore_ascii_case(b".cue")
}

// ---------------------------------------------------------------------------
// Track construction
// ---------------------------------------------------------------------------

fn positive(v: i32) -> i32 {
    v.max(0)
}

/// The album fields and audio properties every track takes from its file.
fn take_props(t: &mut TrackInfo, r: &TagFields) {
    t.album_artist.clone_from(&r.album_artist);
    if t.year <= 0 {
        t.year = positive(r.year);
    }
    t.disc_no = positive(r.disc_no);
    t.bitrate = positive(r.bitrate);
    t.sample_rate = positive(r.sample_rate);
    t.channels = positive(r.channels);
    t.bits = positive(r.bits);
    t.state = TrackState::Loaded;
}

fn track_from_tags(path: String, r: &TagFields) -> TrackInfo {
    let mut t = TrackInfo {
        path,
        title: r.title.clone(), // empty: display_name() falls back to the file name
        artist: r.artist.clone(),
        album: r.album.clone(),
        track_no: positive(r.track_no),
        duration: if r.duration > 0.0 && r.duration.is_finite() {
            r.duration
        } else {
            0.0
        },
        ..TrackInfo::default()
    };
    take_props(&mut t, r);
    t
}

/// CUE sub-track: title, performer, album, number and year (`REM DATE`) from
/// the sheet; album artist, disc and audio properties, and whatever the sheet
/// lacks, from the audio file's tags.
fn track_from_cue(e: PlaylistEntry, r: &TagFields) -> TrackInfo {
    let start = if e.start > 0.0 && e.start.is_finite() {
        e.start
    } else {
        0.0
    };
    let end = if e.end > start && e.end.is_finite() {
        e.end
    } else {
        0.0
    };
    let duration = if end > 0.0 {
        end - start
    } else if r.duration > start && r.duration.is_finite() {
        r.duration - start
    } else {
        0.0
    };
    let mut t = TrackInfo {
        path: e.path,
        cue: true,
        start,
        end,
        title: e.title,
        artist: if e.artist.is_empty() {
            r.artist.clone()
        } else {
            e.artist
        },
        album: if e.album.is_empty() {
            r.album.clone()
        } else {
            e.album
        },
        track_no: positive(e.track_no),
        year: positive(e.year),
        duration,
        ..TrackInfo::default()
    };
    take_props(&mut t, r);
    t
}

/// Equal as far as the library and the index are concerned.
fn same_track(a: &TrackInfo, b: &TrackInfo) -> bool {
    a.path == b.path
        && a.title == b.title
        && a.artist == b.artist
        && a.album == b.album
        && a.album_artist == b.album_artist
        && a.year == b.year
        && a.disc_no == b.disc_no
        && a.track_no == b.track_no
        && to_ms(a.duration) == to_ms(b.duration)
        && a.cue == b.cue
        && to_ms(a.start) == to_ms(b.start)
        && to_ms(a.end) == to_ms(b.end)
        && a.bitrate == b.bitrate
        && a.sample_rate == b.sample_rate
        && a.channels == b.channels
        && a.bits == b.bits
        && a.state == b.state
}

// ---------------------------------------------------------------------------
// Search
// ---------------------------------------------------------------------------

/// Folded search text of every track or album, in one buffer.
#[derive(Debug, Default)]
struct Hay {
    text: String,
    ends: Vec<usize>,
}

impl Hay {
    fn iter(&self) -> impl Iterator<Item = &str> {
        let mut start = 0;
        self.ends.iter().map(move |&end| {
            let s = &self.text[start..end];
            start = end;
            s
        })
    }
}

/// The folded terms of a query, split at ASCII spaces, tabs and the
/// ideographic space.
fn query_terms(query: &str) -> Vec<String> {
    text::fold_case(query)
        .split([' ', '\t', '\u{3000}'])
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect()
}

fn search(hay: &Hay, terms: &[String]) -> Vec<usize> {
    hay.iter()
        .enumerate()
        .filter(|(_, h)| terms.iter().all(|t| text::contains_folded(h, t)))
        .map(|(i, _)| i)
        .collect()
}

// ---------------------------------------------------------------------------
// Scan thread
// ---------------------------------------------------------------------------

/// One scanned track, as published by the scan thread.
struct Scanned {
    track: TrackInfo,
    mtime: i64,
    /// `track_hash(path, start)`
    hash: u64,
}

/// A batch of results. The finish marker carries the hashes of every track
/// the scan saw.
#[derive(Default)]
struct Chunk {
    tracks: Vec<Scanned>,
    finish: Option<IdSet>,
}

/// State of one scan, shared with its thread.
#[derive(Default)]
struct ScanState {
    cancel: AtomicBool,
    running: AtomicBool,
    finished: AtomicBool,
    found: AtomicUsize,
    done: AtomicUsize,
}

impl ScanState {
    fn cancelled(&self) -> bool {
        self.cancel.load(AtomicOrdering::Relaxed)
    }
}

type Pending = Mutex<Vec<Chunk>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The scan was cancelled.
struct Cancelled;

/// `known` values: `mtime * 2 + (CUE sub-track ? 1 : 0)`, so a file whose
/// sheet appeared or vanished never counts as unchanged.
fn known_value(mtime: i64, cue: bool) -> i64 {
    mtime.wrapping_mul(2).wrapping_add(i64::from(cue))
}

/// A CUE sheet's tracks over one audio file.
struct Sheet {
    file: String,
    entries: Vec<PlaylistEntry>,
}

/// One file to read: a plain audio file, or the audio file of a sheet.
struct Item {
    path: String,
    sheet: Option<Sheet>,
}

struct ScanJob {
    folders: Vec<String>,
    cache: Option<Arc<TagCache>>,
    notify: Option<ScanNotify>,
    /// Track hash → `known_value` of the snapshot's tracks when the scan
    /// started.
    known: IdMap<i64>,
    state: Arc<ScanState>,
    pending: Arc<Pending>,
}

impl ScanJob {
    fn check(&self) -> Result<(), Cancelled> {
        if self.state.cancelled() {
            Err(Cancelled)
        } else {
            Ok(())
        }
    }

    fn publish(&self, chunk: Chunk) {
        let was_empty = {
            let mut p = lock(&self.pending);
            let was_empty = p.is_empty();
            p.push(chunk);
            was_empty
        };
        if was_empty {
            if let Some(notify) = &self.notify {
                let _ = panic::catch_unwind(AssertUnwindSafe(notify));
            }
        }
    }

    fn run(&self) -> Result<(), Cancelled> {
        let items = self.list()?;
        self.state.found.store(items.len(), AtomicOrdering::SeqCst);
        self.read(items)
    }

    /// Steps 1 and 2 of the module docs: the files to read.
    fn list(&self) -> Result<Vec<Item>, Cancelled> {
        let mut items = Vec::new();
        let mut covered_all = IdSet::default();
        let mut visited = HashSet::new();
        for dir in &self.folders {
            if dir.is_empty() {
                continue;
            }
            walk(dir, &self.state, &mut visited, |files| {
                self.expand_dir(files, &mut items, &mut covered_all)
            })?;
        }
        if !covered_all.is_empty() {
            // A sheet may reference audio in another folder.
            items.retain(|it| it.sheet.is_some() || !covered_all.contains(&path_hash(&it.path)));
        }
        Ok(items)
    }

    /// One folder's files (natural order) → items. CUE sheets hide the audio
    /// files they reference.
    fn expand_dir(
        &self,
        files: Vec<String>,
        items: &mut Vec<Item>,
        covered_all: &mut IdSet,
    ) -> Result<(), Cancelled> {
        let plain = |path| Item { path, sheet: None };
        if !files.iter().any(|f| is_cue_file(f)) {
            items.extend(files.into_iter().map(plain));
            return Ok(());
        }
        // Audio paths taken by the sheets of this folder.
        let mut covered: Vec<String> = Vec::new();
        let is_covered = |covered: &[String], p: &str| covered.iter().any(|c| path_equal(c, p));
        for f in files.iter().filter(|f| is_cue_file(f)) {
            self.check()?;
            let entries = playlist_io::load_playlist_file(f).unwrap_or_default();
            // Group by audio file, in sheet order.
            let mut groups: Vec<(String, Vec<PlaylistEntry>)> = Vec::new();
            for e in entries.into_iter().filter(|e| e.cue) {
                match groups.iter_mut().find(|g| path_equal(&g.0, &e.path)) {
                    Some(g) => g.1.push(e),
                    None => groups.push((e.path.clone(), vec![e])),
                }
            }
            let new_file = groups.iter().any(|g| !is_covered(&covered, &g.0));
            if !new_file || !groups.iter().any(|g| paths::is_file(&g.0)) {
                continue;
            }
            for (path, entries) in groups {
                if is_covered(&covered, &path) {
                    continue;
                }
                covered_all.insert(path_hash(&path));
                covered.push(path.clone());
                if is_supported_audio(&path) {
                    items.push(Item {
                        path,
                        sheet: Some(Sheet {
                            file: f.clone(),
                            entries,
                        }),
                    });
                }
            }
        }
        items.extend(
            files
                .into_iter()
                .filter(|f| !is_cue_file(f) && !is_covered(&covered, f))
                .map(plain),
        );
        Ok(())
    }

    /// Steps 2 and 3: tags (cache first), published in batches; then the
    /// finish marker.
    fn read(&self, items: Vec<Item>) -> Result<(), Cancelled> {
        let cache = self.cache.as_deref();
        let mut seen =
            IdSet::with_capacity_and_hasher(items.len() + items.len() / 4, IdBuild::default());
        let mut batch: Vec<Scanned> = Vec::new();
        let mut last = Instant::now();
        let empty = TagFields::default();
        let add = |seen: &mut IdSet, batch: &mut Vec<Scanned>, track: TrackInfo, mtime| {
            let hash = track_hash(&track.path, track.start);
            if seen.insert(hash) {
                batch.push(Scanned { track, mtime, hash });
            }
        };
        for it in items {
            self.check()?;
            if let Some(stat) = paths::file_stat(&it.path) {
                let (tags, hit) = read_tags(&it.path, stat, cache);
                let r = tags.as_ref().unwrap_or(&empty);
                match it.sheet {
                    None => {
                        let h = track_hash(&it.path, 0.0);
                        if hit && self.known.get(&h) == Some(&known_value(stat.mtime, false)) {
                            seen.insert(h); // unchanged
                        } else {
                            add(
                                &mut seen,
                                &mut batch,
                                track_from_tags(it.path, r),
                                stat.mtime,
                            );
                        }
                    }
                    Some(sheet) => {
                        // Sub-tracks carry the newer of the audio file's and
                        // the sheet's mtime, so an edited sheet is read again.
                        let mut mtime = stat.mtime;
                        if let Some(s) = paths::file_stat(&sheet.file) {
                            mtime = mtime.max(s.mtime);
                        }
                        let kv = known_value(mtime, true);
                        let unchanged = hit
                            && sheet.entries.iter().all(|e| {
                                self.known.get(&track_hash(&e.path, e.start)) == Some(&kv)
                            });
                        for e in sheet.entries {
                            if unchanged {
                                seen.insert(track_hash(&e.path, e.start));
                            } else {
                                add(&mut seen, &mut batch, track_from_cue(e, r), mtime);
                            }
                        }
                    }
                }
            }
            self.state.done.fetch_add(1, AtomicOrdering::SeqCst);
            let now = Instant::now();
            if batch.len() >= BATCH_TRACKS
                || (!batch.is_empty() && now.duration_since(last) >= BATCH_INTERVAL)
            {
                self.publish(Chunk {
                    tracks: std::mem::take(&mut batch),
                    finish: None,
                });
                last = now;
            }
        }
        self.check()?;
        if !batch.is_empty() {
            self.publish(Chunk {
                tracks: batch,
                finish: None,
            });
        }
        self.state.finished.store(true, AtomicOrdering::SeqCst);
        self.publish(Chunk {
            tracks: Vec::new(),
            finish: Some(seen),
        });
        Ok(())
    }
}

/// Tags of `path` from the cache, else from the file (then cached). Returns
/// the tags (`None`: not readable audio) and whether the cache answered.
/// A file that cannot even be opened (locked, permissions) is not cached: it
/// may work next time.
fn read_tags(path: &str, stat: FileStat, cache: Option<&TagCache>) -> (Option<TagFields>, bool) {
    if let Some(hit) = cache.and_then(|c| c.lookup(path, stat)) {
        return (hit, true);
    }
    let tags = tags::read(path);
    if let Some(c) = cache {
        if tags.is_some() || fs::File::open(path).is_ok() {
            c.store(path, stat, tags.as_ref());
        }
    }
    (tags, false)
}

/// Canonical form of a directory for "already listed" checks.
fn dir_key(dir: &str) -> String {
    let mut k = String::with_capacity(dir.len());
    push_path_key(&mut k, dir);
    k
}

/// Natural order; byte order breaks ties (as `paths::list_files`).
fn sort_names(names: &mut [String]) {
    names.sort_unstable_by(|a, b| text::natural_compare(a, b).then_with(|| a.cmp(b)));
}

/// Lists the audio files and CUE sheets under `root` like
/// [`paths::list_files`] (absolute normalised paths, natural order per
/// folder, a folder's files before its sub-folders, depth-first, links to
/// folders not followed, non-Unicode names skipped), calling `each_dir` with
/// the files of every folder that has some. Folders already in `visited`
/// (overlapping library folders) are skipped with their sub-folders.
/// Unlike `list_files` it stops as soon as the scan is cancelled.
fn walk(
    root: &str,
    state: &ScanState,
    visited: &mut HashSet<String>,
    mut each_dir: impl FnMut(Vec<String>) -> Result<(), Cancelled>,
) -> Result<(), Cancelled> {
    let root = paths::absolute(root);
    if root.is_empty() {
        return Ok(());
    }
    let mut stack = vec![root];
    let (mut names, mut dirs) = (Vec::new(), Vec::new());
    while let Some(cur) = stack.pop() {
        if state.cancelled() {
            return Err(Cancelled);
        }
        if !visited.insert(dir_key(&cur)) {
            continue;
        }
        names.clear();
        dirs.clear();
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            if state.cancelled() {
                return Err(Cancelled);
            }
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let wanted = |n: &str| is_cue_file(n) || is_supported_audio(n);
            if kind.is_symlink() {
                // Followed only to see whether it is a file; links to folders
                // are skipped so a link back up the tree cannot loop.
                if wanted(&name) && fs::metadata(entry.path()).is_ok_and(|m| m.is_file()) {
                    names.push(name);
                }
            } else if kind.is_file() {
                if wanted(&name) {
                    names.push(name);
                }
            } else if kind.is_dir() {
                dirs.push(name);
            }
        }
        if !names.is_empty() {
            sort_names(&mut names);
            each_dir(names.iter().map(|n| paths::join(&cur, n)).collect())?;
        }
        sort_names(&mut dirs);
        stack.extend(dirs.iter().rev().map(|n| paths::join(&cur, n)));
    }
    Ok(())
}

type ThreadInit = Arc<dyn Fn() + Send + Sync>;

// ---------------------------------------------------------------------------
// Library
// ---------------------------------------------------------------------------

/// Per-track side data, parallel to `Library::tracks`.
#[derive(Debug, Clone, Copy, Default)]
struct Meta {
    /// File modification time (seconds).
    mtime: i64,
    /// `track_hash(path, start)`
    hash: u64,
    /// `album_hash(album_key)`
    album: u64,
}

impl Meta {
    fn new(t: &TrackInfo, mtime: i64, hash: u64) -> Meta {
        Meta {
            mtime,
            hash,
            album: album_hash(&Library::album_key(t)),
        }
    }
}

/// The music library: a snapshot of tracks and albums owned by the UI
/// thread, and the background scan that refreshes it. See the module docs.
pub struct Library {
    folders: Vec<String>,
    tracks: Vec<TrackInfo>,
    albums: Vec<Album>,
    /// Track index → album index.
    track_album: Vec<usize>,
    version: u64,
    meta: Vec<Meta>,
    /// (track hash, index), sorted.
    lookup: Vec<(u64, usize)>,
    /// Album hash → index.
    album_index: IdMap<usize>,
    /// Search text, built on the first search after a change.
    track_hay: OnceLock<Hay>,
    album_hay: OnceLock<Hay>,

    pending: Arc<Pending>,
    scan: Arc<ScanState>,
    worker: Option<JoinHandle<()>>,
    thread_init: Option<ThreadInit>,
}

impl Default for Library {
    fn default() -> Library {
        Library::new()
    }
}

impl std::fmt::Debug for Library {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Library")
            .field("folders", &self.folders)
            .field("tracks", &self.tracks.len())
            .field("albums", &self.albums.len())
            .field("version", &self.version)
            .field("scanning", &self.scanning())
            .finish_non_exhaustive()
    }
}

impl Drop for Library {
    /// Cancels and joins a running scan.
    fn drop(&mut self) {
        self.stop();
    }
}

impl Library {
    /// An empty library with no folders.
    pub fn new() -> Library {
        Library {
            folders: Vec::new(),
            tracks: Vec::new(),
            albums: Vec::new(),
            track_album: Vec::new(),
            version: 0,
            meta: Vec::new(),
            lookup: Vec::new(),
            album_index: IdMap::default(),
            track_hay: OnceLock::new(),
            album_hay: OnceLock::new(),
            pending: Arc::default(),
            scan: Arc::default(),
            worker: None,
            thread_init: None,
        }
    }

    /// Like [`new`](Self::new); `thread_init` runs first thing on every scan
    /// thread (the app lowers the thread's priority there on Windows).
    pub fn with_thread_init(thread_init: impl Fn() + Send + Sync + 'static) -> Library {
        let mut lib = Library::new();
        lib.thread_init = Some(Arc::new(thread_init));
        lib
    }

    // ---- folders ----------------------------------------------------------

    /// Sets the folders the next [`start_scan`](Self::start_scan) lists
    /// (UTF-8 paths; relative ones resolve against the current directory).
    /// Tracks outside them disappear when that scan finishes.
    pub fn set_folders(&mut self, folders: Vec<String>) {
        self.folders = folders;
    }

    /// The library folders.
    pub fn folders(&self) -> &[String] {
        &self.folders
    }

    // ---- snapshot -----------------------------------------------------------

    /// Every track, laid out album by album (see the module docs). Track ids
    /// are 0; states are `Loaded`.
    pub fn tracks(&self) -> &[TrackInfo] {
        &self.tracks
    }

    /// The modification time of the file of track `track_index` when it was
    /// scanned (for a CUE sub-track: of the sheet, if that is newer); 0 if
    /// out of range.
    pub fn mtime(&self, track_index: usize) -> i64 {
        self.meta.get(track_index).map_or(0, |m| m.mtime)
    }

    /// Every album, ordered by artist, title, key.
    pub fn albums(&self) -> &[Album] {
        &self.albums
    }

    /// Bumped whenever the snapshot (tracks or albums) changes.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The album of track `track_index`, `None` if out of range.
    pub fn album_of_track(&self, track_index: usize) -> Option<usize> {
        self.track_album.get(track_index).copied()
    }

    /// The album with this [`key`](Album::key), or with a song that has it as
    /// its [`album_key`](Self::album_key).
    pub fn find_album(&self, key: &str) -> Option<usize> {
        let &i = self.album_index.get(&album_hash(key))?;
        let album = self.albums.get(i)?;
        // (By the key of a song that was joined to it, too.)
        let has = |&t: &usize| Library::album_key(&self.tracks[t]) == key;
        (album.key == key || album.tracks.iter().any(has)).then_some(i)
    }

    /// The track of the file `path` (a CUE sub-track: the one starting at
    /// `cue_start` seconds, to the millisecond; 0 for a whole file). Another
    /// spelling of the same path (`..`, `.`, either separator; letter case
    /// on Windows) is found too.
    pub fn find_track(&self, path: &str, cue_start: f64) -> Option<usize> {
        if path.is_empty() {
            return None;
        }
        if let Some(i) = self.find_in(&self.lookup, path, cue_start) {
            return Some(i);
        }
        let abs = paths::absolute(path);
        if abs.is_empty() || abs == path {
            return None;
        }
        self.find_in(&self.lookup, &abs, cue_start)
    }

    fn find_in(&self, lookup: &[(u64, usize)], path: &str, start: f64) -> Option<usize> {
        let h = track_hash(path, start);
        let from = lookup.partition_point(|e| e.0 < h);
        lookup[from..]
            .iter()
            .take_while(|e| e.0 == h)
            .map(|e| e.1)
            .find(|&i| {
                self.tracks
                    .get(i)
                    .is_some_and(|t| same_track_id(t, path, start))
            })
    }

    /// Album indices in the given order. Ties keep the snapshot order
    /// (artist, title).
    pub fn sorted_albums(&self, sort: AlbumSort) -> Vec<usize> {
        let mut idx: Vec<usize> = (0..self.albums.len()).collect();
        let a = &self.albums;
        // Stable sorts: the snapshot order breaks ties.
        match sort {
            AlbumSort::Artist => idx.sort_by(|&x, &y| {
                text::natural_compare(&a[x].artist, &a[y].artist).then(a[x].year.cmp(&a[y].year))
            }),
            AlbumSort::Title => {
                idx.sort_by(|&x, &y| text::natural_compare(&a[x].title, &a[y].title))
            }
            AlbumSort::Year => idx.sort_by(|&x, &y| a[y].year.cmp(&a[x].year)),
            AlbumSort::RecentlyAdded => idx.sort_by(|&x, &y| a[y].added.cmp(&a[x].added)),
        }
        idx
    }

    /// Track indices matching `query`: every term (separated by spaces, tabs
    /// or ideographic spaces) must occur, after [`text::fold_case`], in the
    /// title, artist, album artist, album or file name. A query without terms
    /// matches every track. In snapshot order.
    pub fn search_tracks(&self, query: &str) -> Vec<usize> {
        let terms = query_terms(query);
        if terms.is_empty() {
            return (0..self.tracks.len()).collect();
        }
        let hay = self.track_hay.get_or_init(|| {
            let mut hay = Hay {
                text: String::with_capacity(self.tracks.len() * 96),
                ends: Vec::with_capacity(self.tracks.len()),
            };
            let mut s = String::new();
            for t in &self.tracks {
                s.clear();
                for (i, field) in [&t.title, &t.artist, &t.album_artist, &t.album]
                    .into_iter()
                    .enumerate()
                {
                    if i > 0 {
                        s.push('\x1f');
                    }
                    s.push_str(field);
                }
                s.push('\x1f');
                s.push_str(name_of(&t.path));
                hay.text.push_str(&text::fold_case(&s));
                hay.ends.push(hay.text.len());
            }
            hay
        });
        search(hay, &terms)
    }

    /// Album indices matching `query` (as [`search_tracks`](Self::search_tracks))
    /// in the album title, any album artist (with guests) or track title.
    pub fn search_albums(&self, query: &str) -> Vec<usize> {
        let terms = query_terms(query);
        if terms.is_empty() {
            return (0..self.albums.len()).collect();
        }
        let hay = self.album_hay.get_or_init(|| {
            let mut hay = Hay {
                text: String::new(),
                ends: Vec::with_capacity(self.albums.len()),
            };
            let mut s = String::new();
            for a in &self.albums {
                s.clear();
                s.push_str(&a.title);
                s.push('\x1f');
                s.push_str(&a.artist);
                for &ti in &a.tracks {
                    let t = &self.tracks[ti];
                    // (With the guests that the album's artist lacks.)
                    if has_text(&t.album_artist) && text::trim(&t.album_artist) != a.artist {
                        s.push('\x1f');
                        s.push_str(&t.album_artist);
                    }
                    // ("A, B" on an album that is shown as A's.)
                    let first = first_as_written(&t.artist);
                    let of_a = first != text::trim(&t.artist)
                        && without_guests(&text::fold_case(first))
                            == without_guests(&text::fold_case(&a.artist));
                    if !has_text(&t.album_artist) && of_a {
                        s.push('\x1f');
                        s.push_str(&t.artist);
                    }
                    s.push('\x1f');
                    s.push_str(&t.title);
                }
                hay.text.push_str(&text::fold_case(&s));
                hay.ends.push(hay.text.len());
            }
            hay
        });
        search(hay, &terms)
    }

    /// The key that groups tracks into albums (see the module docs): folded
    /// album artist + album; without an album artist, album folder + folded
    /// album; without an album, `"folder:"` + album folder.
    pub fn album_key(t: &TrackInfo) -> String {
        let album = fold(&t.album);
        let dir = album_folder(&t.path);
        if album.is_empty() {
            let mut key = String::with_capacity(7 + dir.len());
            key.push_str("folder:");
            push_path_key(&mut key, dir);
            return key;
        }
        let artist = text::fold_case(&t.album_artist);
        let artist = without_guests(&artist).to_owned();
        let mut key;
        if artist.is_empty() {
            key = String::with_capacity(5 + dir.len() + album.len());
            key.push_str("dir:");
            push_path_key(&mut key, dir);
        } else {
            key = artist;
        }
        key.push('\x1f');
        key.push_str(&album);
        key
    }

    /// The album `t` is in: also for a song that is not in the library but
    /// belongs to an album that is.
    pub fn album_for(&self, t: &TrackInfo) -> Option<usize> {
        self.find_album(&Library::album_key(t))
    }

    /// Whether two songs are of one album: the same key, or keys of albums
    /// that the library has joined.
    pub fn same_album(&self, a: &TrackInfo, b: &TrackInfo) -> bool {
        let (p, q) = (Library::album_key(a), Library::album_key(b));
        p == q || (self.find_album(&p)).is_some_and(|i| self.find_album(&q) == Some(i))
    }

    /// The artist to show for the album of `t` when the library has no such
    /// album: its album artist without guests, as in the key; else the artist.
    pub fn album_artist(t: &TrackInfo) -> &str {
        if has_text(&t.album_artist) {
            without_guests(&t.album_artist)
        } else {
            &t.artist
        }
    }

    /// An [`album_key`](Self::album_key) that was stored by a version up to
    /// 2.1.14, which had guests in it, as it is now.
    pub fn stored_album_key(key: &str) -> String {
        match key.split_once('\x1f') {
            Some((artist, album)) if !artist.starts_with("dir:") => {
                format!("{}\x1f{album}", without_guests(artist))
            }
            _ => key.to_owned(),
        }
    }

    // ---- scanning -----------------------------------------------------------

    /// Starts (or restarts: the running scan is cancelled and joined first) a
    /// background scan of [`folders`](Self::folders). Tags come from `cache`
    /// when it has them and are stored there otherwise.
    ///
    /// `notify` runs on the scan thread whenever results become available.
    /// It is coalesced: it fires when a batch arrives while nothing was
    /// pending, so it fires again only after
    /// [`apply_scan_results`](Self::apply_scan_results). The UI then calls
    /// `apply_scan_results` on its own thread. A panic in `notify` is caught.
    /// It must not wait for the thread that owns the library (cancelling,
    /// restarting or dropping joins the scan thread): post a message to the
    /// UI thread rather than send one.
    /// Called from inside `notify` (on the scan thread), this does nothing.
    pub fn start_scan(&mut self, cache: Option<Arc<TagCache>>, notify: Option<ScanNotify>) {
        if self.on_worker_thread() {
            return;
        }
        self.stop();
        let state = Arc::new(ScanState::default());
        state.running.store(true, AtomicOrdering::SeqCst);
        self.scan = Arc::clone(&state);

        let mut known = IdMap::with_capacity_and_hasher(self.tracks.len(), IdBuild::default());
        // (Not those of an older index that lack something: all of them come
        // from the scan, read or from the cache.)
        let loaded = |t: &TrackInfo| t.state == TrackState::Loaded;
        for (t, m) in self
            .tracks
            .iter()
            .zip(&self.meta)
            .filter(|(t, _)| loaded(t))
        {
            known.insert(m.hash, known_value(m.mtime, t.cue));
        }
        let job = ScanJob {
            folders: self.folders.clone(),
            cache,
            notify,
            known,
            state: Arc::clone(&state),
            pending: Arc::clone(&self.pending),
        };
        let init = self.thread_init.clone();
        let spawned = thread::Builder::new()
            .name("wp-library-scan".to_owned())
            .spawn(move || {
                if let Some(init) = init {
                    let _ = panic::catch_unwind(AssertUnwindSafe(|| init()));
                }
                // Cancelled (or a bug): no finish marker, nothing is removed.
                let _ = panic::catch_unwind(AssertUnwindSafe(|| job.run()));
                job.state.running.store(false, AtomicOrdering::SeqCst);
            });
        match spawned {
            Ok(handle) => self.worker = Some(handle),
            Err(_) => state.running.store(false, AtomicOrdering::SeqCst),
        }
    }

    /// Cancels the running scan and waits for its thread (it stops before the
    /// next file). Results it already published stay pending and are still
    /// merged by [`apply_scan_results`](Self::apply_scan_results); nothing is
    /// removed. No-op without a scan.
    pub fn cancel_scan(&mut self) {
        self.stop();
    }

    fn on_worker_thread(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|w| w.thread().id() == thread::current().id())
    }

    fn stop(&mut self) {
        self.scan.cancel.store(true, AtomicOrdering::SeqCst);
        if let Some(worker) = self.worker.take() {
            // From inside notify the thread cannot join itself; it ends on
            // its own at the next file.
            if worker.thread().id() != thread::current().id() {
                let _ = worker.join();
            }
        }
    }

    /// True while a scan thread runs.
    pub fn scanning(&self) -> bool {
        self.scan.running.load(AtomicOrdering::SeqCst)
    }

    /// Progress of the current or last scan.
    pub fn progress(&self) -> Progress {
        Progress {
            files_found: self.scan.found.load(AtomicOrdering::SeqCst),
            files_done: self.scan.done.load(AtomicOrdering::SeqCst),
            finished: self.scan.finished.load(AtomicOrdering::SeqCst),
        }
    }

    /// Merges the pending scan results into the snapshot. Returns true if
    /// tracks or albums changed (the caller re-renders; [`version`](Self::version)
    /// was bumped). Cheap when nothing is pending or nothing changed.
    pub fn apply_scan_results(&mut self) -> bool {
        let chunks = std::mem::take(&mut *lock(&self.pending));
        if chunks.is_empty() {
            return false;
        }
        let mut changed = false;
        // Tracks appended during this merge: hash → index, from `appended`.
        let mut added: IdMap<usize> = IdMap::default();
        let mut appended = self.tracks.len();
        for chunk in chunks {
            for s in chunk.tracks {
                let found = self
                    .find_in(&self.lookup, &s.track.path, s.track.start)
                    .or_else(|| self.find_added(&added, appended, &s));
                match found {
                    Some(i) => {
                        if same_track(&self.tracks[i], &s.track) && self.meta[i].mtime == s.mtime {
                            continue;
                        }
                        self.meta[i] = Meta::new(&s.track, s.mtime, s.hash);
                        self.tracks[i] = s.track;
                    }
                    None => {
                        self.meta.push(Meta::new(&s.track, s.mtime, s.hash));
                        self.tracks.push(s.track);
                        added.entry(s.hash).or_insert(self.tracks.len() - 1);
                    }
                }
                changed = true;
            }
            if let Some(seen) = chunk.finish {
                let before = self.tracks.len();
                let mut keep = self.meta.iter().map(|m| seen.contains(&m.hash));
                self.tracks.retain(|_| keep.next().unwrap_or(false));
                self.meta.retain(|m| seen.contains(&m.hash));
                if self.tracks.len() != before {
                    self.rebuild_lookup();
                    added.clear();
                    appended = self.tracks.len();
                    changed = true;
                }
            }
        }
        if !changed {
            return false;
        }
        self.rebuild_albums();
        self.version += 1;
        true
    }

    /// A track appended earlier in this merge (from another chunk).
    fn find_added(&self, added: &IdMap<usize>, appended: usize, s: &Scanned) -> Option<usize> {
        let &i = added.get(&s.hash)?;
        let t = &s.track;
        if same_track_id(&self.tracks[i], &t.path, t.start) {
            return Some(i);
        }
        // A hash collision: look through everything appended.
        (appended..self.tracks.len()).find(|&j| same_track_id(&self.tracks[j], &t.path, t.start))
    }

    fn rebuild_lookup(&mut self) {
        self.lookup.clear();
        self.lookup
            .extend(self.meta.iter().enumerate().map(|(i, m)| (m.hash, i)));
        self.lookup.sort_unstable();
    }

    /// Groups the tracks into albums, puts albums and tracks in the stable
    /// order and rebuilds every lookup table. `tracks` and `meta` must be
    /// parallel.
    fn rebuild_albums(&mut self) {
        let n = self.tracks.len();
        let tracks = &self.tracks;
        let mut by_album: IdMap<usize> =
            IdMap::with_capacity_and_hasher(n / 4 + 16, IdBuild::default());
        let mut members: Vec<Vec<usize>> = Vec::new();
        for (i, m) in self.meta.iter().enumerate() {
            let a = *by_album.entry(m.album).or_insert_with(|| {
                members.push(Vec::new());
                members.len() - 1
            });
            members[a].push(i);
        }

        // "A, B" and "A" (or "A, C"): one album of A, if there is such an A.
        // The keys of the joined ones still find it.
        let leaders = leaders(tracks);
        let mut also: Vec<(u64, usize)> = Vec::new();
        let mut joined: HashMap<usize, String> = HashMap::new();
        if !leaders.is_empty() {
            let mut of_leader: HashMap<String, usize> = HashMap::new();
            // Those of A alone first, then the first of the others.
            for several in [false, true] {
                for a in 0..members.len() {
                    let t = &tracks[members[a][0]];
                    let artist = text::fold_case(&t.album_artist);
                    let artist = without_guests(&artist);
                    let album = fold(&t.album);
                    let lead = leader(artist, &leaders);
                    if album.is_empty() || lead.is_some() != several {
                        continue;
                    }
                    let name = lead.unwrap_or(artist);
                    if !leaders.contains(name) {
                        continue;
                    }
                    let key = format!("{name}\x1f{album}");
                    let into = *of_leader.entry(key.clone()).or_insert(a);
                    if into != a && !same_places(tracks, &members[into], &members[a]) {
                        also.push((self.meta[members[into][0]].album, into));
                        joined.insert(into, key);
                        also.push((self.meta[members[a][0]].album, into));
                        let more = std::mem::take(&mut members[a]);
                        members[into].extend(more);
                    }
                }
            }
        }
        // (Where each went, without the emptied ones.)
        let mut place = vec![0; members.len()];
        let mut full = 0;
        for (a, mem) in members.iter().enumerate() {
            place[a] = full;
            full += usize::from(!mem.is_empty());
        }
        members.retain(|m| !m.is_empty());
        for (_, a) in &mut also {
            *a = place[*a];
        }
        let joined = joined.into_iter().map(|(a, key)| (place[a], key));

        // Per album: track order and fields.
        let mut albums: Vec<Album> = Vec::with_capacity(members.len());
        for mem in &mut members {
            mem.sort_by(|&x, &y| {
                let (p, q) = (&tracks[x], &tracks[y]);
                p.disc_no
                    .cmp(&q.disc_no)
                    .then(p.track_no.cmp(&q.track_no))
                    .then_with(|| text::natural_compare(name_of(&p.path), name_of(&q.path)))
                    .then_with(|| p.path.cmp(&q.path))
                    .then_with(|| p.start.total_cmp(&q.start))
            });
            albums.push(self.album_fields(mem, &leaders));
        }
        for (a, key) in joined {
            albums[a].key = key;
        }

        // Album order: artist → title → key, on precomputed natural keys.
        let sort_keys: Vec<(Vec<u8>, Vec<u8>)> = albums
            .iter()
            .map(|a| (text::natural_key(&a.artist), text::natural_key(&a.title)))
            .collect();
        let mut order: Vec<usize> = (0..albums.len()).collect();
        order.sort_unstable_by(|&x, &y| {
            sort_keys[x]
                .cmp(&sort_keys[y])
                .then_with(|| albums[x].key.cmp(&albums[y].key))
        });

        // Lay the tracks out in album order.
        let mut old_tracks = std::mem::take(&mut self.tracks);
        let mut new_tracks = Vec::with_capacity(n);
        let mut new_meta = Vec::with_capacity(n);
        let mut track_album = Vec::with_capacity(n);
        let mut sorted = Vec::with_capacity(albums.len());
        for &a in &order {
            let mut al = std::mem::take(&mut albums[a]);
            let ai = sorted.len();
            al.tracks.reserve_exact(members[a].len());
            for &ti in &members[a] {
                al.tracks.push(new_tracks.len());
                track_album.push(ai);
                new_tracks.push(std::mem::take(&mut old_tracks[ti]));
                new_meta.push(self.meta[ti]);
            }
            sorted.push(al);
        }
        self.tracks = new_tracks;
        self.meta = new_meta;
        self.albums = sorted;
        self.track_album = track_album;

        self.rebuild_lookup();
        self.album_index.clear();
        self.album_index.reserve(self.albums.len());
        for (i, a) in self.albums.iter().enumerate() {
            self.album_index.insert(album_hash(&a.key), i);
        }
        if !also.is_empty() {
            let mut now = vec![0; order.len()];
            for (i, &a) in order.iter().enumerate() {
                now[a] = i;
            }
            for (key, a) in also {
                self.album_index.entry(key).or_insert(now[a]);
            }
        }
        self.track_hay = OnceLock::new();
        self.album_hay = OnceLock::new();
    }

    /// The fields of the album made of `mem` (track indices, album order);
    /// `tracks` stays empty.
    fn album_fields(&self, mem: &[usize], leaders: &HashSet<String>) -> Album {
        let tracks = &self.tracks;
        let first = &tracks[mem[0]];
        let mut al = Album {
            key: Library::album_key(first),
            cover_path: first.path.clone(),
            title: text::trim(&first.album).to_owned(),
            added: i64::MIN, // mem is not empty
            ..Album::default()
        };
        if al.title.is_empty() {
            al.title = name_of(album_folder(&first.path)).to_owned();
        }
        let mut album_artists: Vec<&str> = Vec::new();
        for &ti in mem {
            let t = &tracks[ti];
            let aa = t.album_artist.as_str();
            if has_text(aa) && !album_artists.contains(&aa) {
                album_artists.push(aa);
            }
            al.year = al.year.max(t.year);
            al.duration += t.duration;
            al.added = al.added.max(self.meta[ti].mtime);
        }
        if !album_artists.is_empty() {
            // Joined ones: the one that is A's own, if there is one.
            let own = |n: &&str| {
                let f = text::fold_case(n);
                leader(without_guests(&f), leaders).is_none()
            };
            let of_a: Vec<&str> = album_artists.iter().copied().filter(own).collect();
            let one = album_artists
                .iter()
                .map(|n| without_guests(&text::fold_case(n)).to_owned())
                .collect::<HashSet<_>>()
                .len()
                == 1;
            al.artist = if one {
                main_name(&album_artists).to_owned()
            } else if of_a.is_empty() {
                first_as_written(album_artists[0]).to_owned()
            } else {
                main_name(&of_a).to_owned()
            };
            return al;
        }
        // Majority track artist, else "Various Artists". Count exact
        // spellings first (usually one or two per album), then merge
        // spellings that fold to the same text without their guests; the first
        // spelling wins.
        let mut with_artist = 0usize;
        let mut spellings: Vec<(&str, usize)> = Vec::new();
        for &ti in mem {
            let ar = tracks[ti].artist.as_str();
            if !has_text(ar) {
                continue;
            }
            with_artist += 1;
            match spellings.iter_mut().find(|s| s.0 == ar) {
                Some(s) => s.1 += 1,
                None => spellings.push((ar, 1)),
            }
        }
        if with_artist == 0 {
            return al;
        }
        let mut folded: Vec<(String, usize, Vec<&str>)> = Vec::with_capacity(spellings.len());
        for (ar, count) in spellings {
            let f = text::fold_case(ar);
            let f = without_guests(&f);
            let f = leader(f, leaders).unwrap_or(f);
            match folded.iter_mut().find(|x| x.0 == f) {
                Some(x) => {
                    x.1 += count;
                    x.2.push(ar);
                }
                None => folded.push((f.to_owned(), count, vec![ar])),
            }
        }
        let mut best = 0;
        for k in 1..folded.len() {
            if folded[k].1 > folded[best].1 {
                best = k;
            }
        }
        al.artist = if folded[best].1 * 2 > with_artist {
            let all = &folded[best].2;
            // ("A, B" counts for A; it is shown so if all of them are.)
            let of_a: Vec<&str> = (all.iter().copied())
                .filter(|n| leader(without_guests(&text::fold_case(n)), leaders).is_none())
                .collect();
            if !of_a.is_empty() {
                main_name(&of_a).to_owned()
            } else if all.iter().all(|n| {
                without_guests(&text::fold_case(n)) == without_guests(&text::fold_case(all[0]))
            }) {
                main_name(all).to_owned()
            } else {
                first_as_written(all[0]).to_owned()
            }
        } else {
            VARIOUS_ARTISTS.to_owned()
        };
        al
    }

    // ---- persistence --------------------------------------------------------

    /// Writes the snapshot (paths, tags, mtimes) to `file` atomically, for an
    /// instant start-up with [`load_index`](Self::load_index). The format is
    /// a versioned header line, then one tab-separated, `\`-escaped UTF-8
    /// record per track.
    pub fn save_index(&self, file: &str) -> io::Result<()> {
        let mut out = String::with_capacity(INDEX_HEADER.len() + 1 + self.tracks.len() * 160);
        out.push_str(INDEX_HEADER);
        out.push('\n');
        for (t, m) in self.tracks.iter().zip(&self.meta) {
            push_index_record(&mut out, t, m.mtime);
        }
        paths::write_file_atomic(file, out.as_bytes())
    }

    /// Replaces the snapshot with the index in `file` (written by
    /// [`save_index`](Self::save_index)). Corrupt records, duplicates and a
    /// last record cut short by a crash are skipped. Fails, keeping the
    /// snapshot, if the file is missing, unreadable, too large or not an
    /// index of this version (`InvalidData`).
    pub fn load_index(&mut self, file: &str) -> io::Result<()> {
        let data = paths::read_file(file, INDEX_READ_LIMIT)?;
        let mut lines = data.split(|&b| b == b'\n');
        let header = lines.next().unwrap_or_default();
        let header = header.strip_suffix(b"\r").unwrap_or(header);
        let old = header == INDEX_HEADER_1.as_bytes();
        if !old && header != INDEX_HEADER.as_bytes() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not a library index of this version",
            ));
        }
        let mut records: Vec<&[u8]> = lines.collect();
        // The text after the last '\n': empty, or a record cut short.
        records.pop();

        let mut tracks = Vec::with_capacity(records.len());
        let mut meta = Vec::with_capacity(records.len());
        let mut seen = IdSet::with_capacity_and_hasher(records.len(), IdBuild::default());
        for line in records {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let record = std::str::from_utf8(line).ok();
            let Some((t, mtime)) = record.and_then(|l| parse_index_record(l, old)) else {
                continue;
            };
            let hash = track_hash(&t.path, t.start);
            if !seen.insert(hash) {
                continue; // duplicate record
            }
            meta.push(Meta::new(&t, mtime, hash));
            tracks.push(t);
        }
        self.tracks = tracks;
        self.meta = meta;
        self.rebuild_albums();
        self.version += 1;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Index records
//   path mtime cue start_ms end_ms title artist album album_artist year disc
//   track duration_ms bitrate sample_rate channels bits   (tab-separated,
//   \-escaped; bits is "-" for a track whose file has to be read again)
// ---------------------------------------------------------------------------

fn push_escaped(out: &mut String, s: &str) {
    if !s.contains(['\\', '\t', '\n', '\r']) {
        out.push_str(s);
        return;
    }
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

/// Strict decimal: optional `-`, then digits only.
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

/// A millisecond field: 0..=MAX_INDEX_MS.
fn parse_ms(s: &str) -> Option<i64> {
    parse_i64(s).filter(|v| (0..=MAX_INDEX_MS).contains(v))
}

fn push_index_record(out: &mut String, t: &TrackInfo, mtime: i64) {
    push_escaped(out, &t.path);
    let _ = write!(
        out,
        "\t{}\t{}\t{}\t{}",
        mtime,
        u8::from(t.cue),
        to_ms(t.start),
        to_ms(t.end)
    );
    for s in [&t.title, &t.artist, &t.album, &t.album_artist] {
        out.push('\t');
        push_escaped(out, s);
    }
    let _ = write!(
        out,
        "\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
        positive(t.year),
        positive(t.disc_no),
        positive(t.track_no),
        to_ms(t.duration),
        positive(t.bitrate),
        positive(t.sample_rate),
        positive(t.channels)
    );
    let _ = match t.state {
        TrackState::Unloaded => writeln!(out, "\t-"),
        _ => writeln!(out, "\t{}", positive(t.bits)),
    };
}

/// One index record → the track and its file's mtime. `old`: one without
/// the bits. Where those are missing the track is `Unloaded`: what shows it
/// reads its tags, and so does the next scan.
fn parse_index_record(line: &str, old: bool) -> Option<(TrackInfo, i64)> {
    let mut f = [""; INDEX_FIELDS];
    let fields = INDEX_FIELDS - usize::from(old);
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
    let mtime = parse_i64(f[1])?;
    let cue = match f[2] {
        "1" => true,
        "0" => false,
        _ => return None,
    };
    let bits = match f[16] {
        "" if old && tags::may_have_bits(&path) => None,
        "" if old => Some(0),
        "-" => None,
        n => Some(parse_count(n)?),
    };
    let (start_ms, end_ms) = (parse_ms(f[3])?, parse_ms(f[4])?);
    let mut t = TrackInfo {
        path,
        cue,
        title: unescape(f[5])?,
        artist: unescape(f[6])?,
        album: unescape(f[7])?,
        album_artist: unescape(f[8])?,
        year: parse_count(f[9])?,
        disc_no: parse_count(f[10])?,
        track_no: parse_count(f[11])?,
        duration: parse_ms(f[12])? as f64 / 1000.0,
        bitrate: parse_count(f[13])?,
        sample_rate: parse_count(f[14])?,
        channels: parse_count(f[15])?,
        bits: bits.unwrap_or(0),
        state: if bits.is_some() {
            TrackState::Loaded
        } else {
            TrackState::Unloaded
        },
        ..TrackInfo::default()
    };
    if cue {
        t.start = start_ms as f64 / 1000.0;
        if end_ms > start_ms {
            t.end = end_ms as f64 / 1000.0;
        }
    }
    Some((t, mtime))
}
