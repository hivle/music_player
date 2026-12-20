//! LRC lyrics: parsing, karaoke timing, serialisation and file lookup.
//!
//! [`parse_lrc`] is a tolerant parser for the LRC dialects found in the wild:
//!
//! * time tags `[mm:ss]`, `[mm:ss.f]`, `[mm:ss.ff]`, `[mm:ss.fff]`,
//!   `[mm:ss:ff]`, `[m:ss]`, `[mmm:ss.xx]` and `[h:mm:ss.xx]` (`,` accepted
//!   for `.`, blanks inside the brackets ignored, digits beyond milliseconds
//!   ignored, negative times clamped to 0); several tags on one line
//!   (`[00:12.00][01:30.00]text`, also separated by blanks);
//! * metadata `[ti:]` `[ar:]` `[al:]` and `[offset:+/-ms]` (a positive offset
//!   shifts the lyrics earlier: `time = tag - offset / 1000`); other ID tags
//!   (`[by:]`, `[length:]`, `[#:]` ...) are recognised and ignored;
//! * enhanced word timing `<mm:ss.xx>word` (the A2 extension), and inline
//!   `[mm:ss.xx]` tags inside a line used the same way;
//! * two lines with the same timestamp: the second becomes the first's
//!   `translation` (a third and later are appended with `" / "`);
//! * text without any time tag: `synced == false`, one [`LyricLine`] per text
//!   line;
//! * a BOM, CRLF / CR / LF line ends, blank lines and bracketed text that is
//!   not a tag (`[Chorus]`) are handled.
//!
//! [`Lyrics::line_at`] and [`Lyrics::progress`] drive the karaoke display,
//! [`to_lrc`] writes lyrics back, [`load_lyrics_file`] reads a file of any
//! encoding and [`find_lyrics_file`] looks for the `.lrc` of a track.

use std::cmp::Ordering;
use std::error::Error;
use std::fmt::{self, Write as _};
use std::io;

use crate::paths;
use crate::text;
use crate::track::TrackInfo;

#[cfg(test)]
#[path = "lrc_tests.rs"]
mod tests;

/// Largest lyrics file [`load_lyrics_file`] reads: 4 MiB.
pub const MAX_LYRICS_FILE: u64 = 4 << 20;

/// The last line lasts at least this long (seconds).
const LAST_LINE_HOLD: f64 = 5.0;
/// Karaoke estimate without word timing: seconds per display cell ...
const SECONDS_PER_CELL: f64 = 0.25;
/// ... plus this much per line or word.
const BASE_SECONDS: f64 = 0.5;
/// A time tag's first number has at most 7 digits: minutes in `[mm:ss.xx]`,
/// hours in `[h:mm:ss.xx]`. [`to_lrc`] writes larger minute counts in the
/// hour form.
const MAX_TAG_DIGITS: usize = 7;
const MAX_TAG_MINUTES: i64 = 10_000_000;
/// Longest key of an ID tag such as `[offset:]`.
const MAX_META_KEY: usize = 20;
/// Joins a third and later line with one timestamp to the translation.
const TRANSLATION_JOIN: &str = " / ";
/// A word time tag spans at most this many bytes from its opening to its
/// closing bracket (far longer than any real time tag).
const MAX_WORD_TAG: usize = 24;

// ---------------------------------------------------------------------------
// Data model
// ---------------------------------------------------------------------------

/// One timed word (or syllable) of an enhanced-LRC line.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LyricWord {
    /// Seconds (the file's `[offset:]` already applied).
    pub start: f64,
    /// Seconds; `start <= end <= next word's start`. Parsed lyrics always
    /// have a finite end (estimated when the file gives none); [`to_lrc`]
    /// treats a non-finite end as unknown.
    pub end: f64,
    /// UTF-8; may include a trailing space. The words of a line concatenate
    /// to the line's text.
    pub text: String,
}

/// One lyric line.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LyricLine {
    /// Seconds (the file's `[offset:]` already applied).
    pub time: f64,
    /// Start of the next line; for the last line `time + 5 s`, or the end of
    /// its last word if that is later.
    pub end: f64,
    /// UTF-8, trimmed; may be empty (an instrumental gap or end marker).
    pub text: String,
    /// The second line with the same timestamp, if any (empty otherwise).
    pub translation: String,
    /// Enhanced-LRC word timing; empty if the line has none.
    pub words: Vec<LyricWord>,
}

/// Parsed lyrics.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Lyrics {
    /// `[ti:]`
    pub title: String,
    /// `[ar:]`
    pub artist: String,
    /// `[al:]`
    pub album: String,
    /// File path, or `"embedded"` for lyrics read from tags. Set by
    /// [`load_lyrics_file`]; empty after [`parse_lrc`].
    pub source: String,
    /// False for plain text without timestamps.
    pub synced: bool,
    /// The `[offset:]` tag in seconds, as written in the file (already
    /// applied to all times).
    pub file_offset: f64,
    /// Sorted by time, with strictly increasing times when synced.
    pub lines: Vec<LyricLine>,
}

impl Lyrics {
    /// True if there are no lines.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Index of the line active at `t` (seconds; the caller adds any user
    /// offset): the last line whose time is at or before `t`. `None` before
    /// the first line, for a NaN `t`, and always for unsynced lyrics.
    /// Binary search.
    pub fn line_at(&self, t: f64) -> Option<usize> {
        let first = self.lines.first()?;
        // NaN gives None.
        if !self.synced || t.partial_cmp(&first.time).is_none_or(Ordering::is_lt) {
            return None;
        }
        let after = self.lines.partition_point(|l| l.time <= t);
        Some(after.saturating_sub(1))
    }

    /// Karaoke fill, 0..=1, of line `i` at time `t` (seconds).
    ///
    /// With word timing: the display width of the words sung so far, with
    /// linear interpolation inside the current word, over the line's whole
    /// width (East Asian wide characters count as two cells). Without:
    /// linear from the line's time over `min(line length, 0.25 s × display
    /// width + 0.5 s)`. 0 before the line starts, for a NaN `t`, an index out
    /// of range, or unsynced lyrics.
    pub fn progress(&self, i: usize, t: f64) -> f32 {
        if !self.synced {
            return 0.0;
        }
        let Some(l) = self.lines.get(i) else {
            return 0.0;
        };
        if t.partial_cmp(&l.time) != Some(Ordering::Greater) {
            return 0.0;
        }
        if !l.words.is_empty() {
            let mut total = 0u64;
            let mut sung = 0.0f64;
            let mut done = false;
            for w in &l.words {
                let width = display_width(&w.text);
                total += width;
                if done {
                    continue;
                }
                if t >= w.end {
                    sung += width as f64;
                } else {
                    if t > w.start && w.end > w.start {
                        sung += width as f64 * (t - w.start) / (w.end - w.start);
                    }
                    // Later words start at or after this one's end.
                    done = true;
                }
            }
            if total > 0 {
                let p = sung / total as f64;
                return if p.is_nan() {
                    0.0
                } else {
                    p.clamp(0.0, 1.0) as f32
                };
            }
        }
        let span = l.end - l.time;
        let estimate = estimated_duration(&l.text);
        // Written so that a NaN span gives a full line, as in the C++ code.
        let dur = if estimate < span { estimate } else { span };
        if dur.partial_cmp(&0.0) != Some(Ordering::Greater) {
            return 1.0;
        }
        ((t - l.time) / dur).min(1.0) as f32
    }
}

// ---------------------------------------------------------------------------
// Text helpers
// ---------------------------------------------------------------------------

/// Terminal-style cell width: East Asian wide / fullwidth (CJK, kana, Hangul,
/// fullwidth forms, common emoji) = 2, control / combining / zero-width = 0,
/// everything else 1.
fn cell_width(c: char) -> u64 {
    let c = c as u32;
    if c < 0x20 || (0x7F..0xA0).contains(&c) {
        return 0;
    }
    if c < 0x0300 {
        return 1;
    }
    if (0x0300..=0x036F).contains(&c)
        || (0x200B..=0x200F).contains(&c)
        || (0x2028..=0x202E).contains(&c)
        || (0x2060..=0x2064).contains(&c)
        || (0xFE00..=0xFE0F).contains(&c)
        || c == 0xFEFF
        || c == 0x3099
        || c == 0x309A
    {
        return 0;
    }
    if c < 0x1100 {
        return 1;
    }
    if c <= 0x115F
        || c == 0x2329
        || c == 0x232A
        || ((0x2E80..=0xA4CF).contains(&c) && c != 0x303F)
        || (0xAC00..=0xD7A3).contains(&c)
        || (0xF900..=0xFAFF).contains(&c)
        || (0xFE10..=0xFE19).contains(&c)
        || (0xFE30..=0xFE6F).contains(&c)
        || (0xFF00..=0xFF60).contains(&c)
        || (0xFFE0..=0xFFE6).contains(&c)
        || (0x1F300..=0x1F64F).contains(&c)
        || (0x1F900..=0x1F9FF).contains(&c)
        || (0x20000..=0x3FFFD).contains(&c)
    {
        return 2;
    }
    1
}

/// Display width of `s` in terminal cells (see [`cell_width`]).
fn display_width(s: &str) -> u64 {
    if s.is_ascii() {
        return s.bytes().filter(|&b| b >= 0x20 && b != 0x7F).count() as u64;
    }
    s.chars().map(cell_width).sum()
}

/// Seconds a line (or word) without timing is assumed to take to sing.
fn estimated_duration(text: &str) -> f64 {
    SECONDS_PER_CELL * display_width(text) as f64 + BASE_SECONDS
}

/// The whitespace set of [`text::trim`]: ASCII whitespace, NUL, U+00A0,
/// U+3000 and U+FEFF.
fn is_ws(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t'..='\r' | '\0' | '\u{A0}' | '\u{3000}' | '\u{FEFF}'
    )
}

fn ltrim(s: &str) -> &str {
    s.trim_start_matches(is_ws)
}

fn rtrim(s: &str) -> &str {
    s.trim_end_matches(is_ws)
}

fn trim(s: &str) -> &str {
    s.trim_matches(is_ws)
}

// ---------------------------------------------------------------------------
// Tags
// ---------------------------------------------------------------------------

/// Reads 1..=`max_digits` decimal digits at `s[*i]`, advancing `i`. `None`
/// if there are none or too many.
fn read_number(s: &[u8], i: &mut usize, max_digits: usize) -> Option<i64> {
    let mut value = 0i64;
    let mut digits = 0usize;
    while let Some(&b) = s.get(*i) {
        if !b.is_ascii_digit() {
            break;
        }
        if digits == max_digits {
            return None;
        }
        value = value * 10 + i64::from(b - b'0');
        digits += 1;
        *i += 1;
    }
    (digits > 0).then_some(value)
}

/// The inside of a time tag, in milliseconds: `m:ss`, `m:ss.f` / `.ff` /
/// `.fff` (`,` accepted too; further digits ignored), `m:ss:ff`, any number
/// of minute digits (up to 7), and `h:mm:ss.ff`. Blanks around are allowed;
/// negative times clamp to 0.
fn parse_time(s: &str) -> Option<i64> {
    let s = s.as_bytes();
    let mut i = 0usize;
    let mut n = s.len();
    while i < n && (s[i] == b' ' || s[i] == b'\t') {
        i += 1;
    }
    while n > i && (s[n - 1] == b' ' || s[n - 1] == b'\t') {
        n -= 1;
    }
    let s = &s[..n];
    let negative = s.get(i) == Some(&b'-');
    if negative {
        i += 1;
    }
    let a = read_number(s, &mut i, MAX_TAG_DIGITS)?;
    if s.get(i) != Some(&b':') {
        return None;
    }
    i += 1;
    let b = read_number(s, &mut i, 2)?;
    let mut hours_seconds = None;
    let mut frac = 0i64;
    if i < n {
        let sep = s[i];
        i += 1;
        if !matches!(sep, b'.' | b',' | b':') {
            return None;
        }
        if sep == b':'
            && i + 2 < n
            && s[i].is_ascii_digit()
            && s[i + 1].is_ascii_digit()
            && matches!(s[i + 2], b'.' | b',')
        {
            // h:mm:ss.ff
            hours_seconds = Some(i64::from(s[i] - b'0') * 10 + i64::from(s[i + 1] - b'0'));
            i += 3;
        }
        let mut count = 0usize;
        while i < n && s[i].is_ascii_digit() {
            if count < 3 {
                frac = frac * 10 + i64::from(s[i] - b'0');
            }
            count += 1;
            i += 1;
        }
        if count == 0 || i != n {
            return None;
        }
        for _ in count..3 {
            frac *= 10;
        }
    }
    let ms = match hours_seconds {
        Some(c) => ((a * 60 + b) * 60 + c) * 1000 + frac,
        None => (a * 60 + b) * 1000 + frac,
    };
    Some(if negative { 0 } else { ms })
}

/// `key:value` with a short ASCII identifier key: an ID tag (`[ti:]`,
/// `[offset:]`, `[length:]`, `[#:]` ...).
fn split_meta(inner: &str) -> Option<(&str, &str)> {
    // Only the first MAX_META_KEY + 1 bytes can hold an acceptable colon.
    let colon = inner
        .bytes()
        .take(MAX_META_KEY + 1)
        .position(|b| b == b':')?;
    if colon == 0 {
        return None;
    }
    let key_ok = inner.as_bytes()[..colon]
        .iter()
        .all(|&ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-' | b'#' | b'.'));
    key_ok.then(|| (&inner[..colon], &inner[colon + 1..]))
}

/// `"+500"`, `"-300"`, `" 250 "` → milliseconds. Text after the digits is
/// ignored (`"500ms"`).
fn parse_offset(v: &str) -> Option<i64> {
    let v = trim(v).as_bytes();
    let (negative, digits) = match v.first() {
        Some(b'-') => (true, &v[1..]),
        Some(b'+') => (false, &v[1..]),
        _ => (false, v),
    };
    let mut i = 0;
    let n = read_number(digits, &mut i, 9)?;
    Some(if negative { -n } else { n })
}

/// The next valid word time tag (`<mm:ss.xx>`, or an inline `[mm:ss.xx]`)
/// at or after byte `from`: `(begin, end, ms)` with `[begin, end)` the whole
/// tag.
fn find_word_tag(s: &str, from: usize) -> Option<(usize, usize, i64)> {
    let b = s.as_bytes();
    let mut p = from;
    while p < b.len() {
        let at = p + b[p..].iter().position(|&c| c == b'<' || c == b'[')?;
        let closer = if b[at] == b'<' { b'>' } else { b']' };
        let window_end = (at + 1 + MAX_WORD_TAG).min(b.len());
        if let Some(k) = b[at + 1..window_end].iter().position(|&c| c == closer) {
            let close = at + 1 + k;
            if let Some(ms) = parse_time(&s[at + 1..close]) {
                return Some((at, close + 1, ms));
            }
        }
        p = at + 1;
    }
    None
}

/// Seconds → whole milliseconds, rounded half away from zero; non-finite
/// values give 0 and huge ones are clamped.
fn to_ms(seconds: f64) -> i64 {
    if !seconds.is_finite() {
        return 0;
    }
    (seconds.clamp(-1e9, 1e9) * 1000.0).round() as i64
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

/// One timed line before merging.
#[derive(Clone)]
struct Entry {
    /// Tag time before `[offset:]`.
    ms: i64,
    text: String,
    /// Seconds before `[offset:]`; an end of NaN is unknown.
    words: Vec<LyricWord>,
}

struct Parser<'a> {
    out: Lyrics,
    timed: Vec<Entry>,
    /// Untimed text lines (slices of the input).
    plain: Vec<&'a str>,
    /// Scratch: the time tags of the current line.
    times: Vec<i64>,
    /// Scratch: the ID tags of the current line.
    metas: Vec<(&'a str, &'a str)>,
    offset_ms: i64,
}

impl<'a> Parser<'a> {
    fn new() -> Self {
        Parser {
            out: Lyrics::default(),
            timed: Vec::new(),
            plain: Vec::new(),
            times: Vec::new(),
            metas: Vec::new(),
            offset_ms: 0,
        }
    }

    fn feed(&mut self, s: &'a str) {
        let s = s.strip_prefix('\u{FEFF}').unwrap_or(s);
        let b = s.as_bytes();
        let mut pos = 0usize;
        loop {
            match b[pos..].iter().position(|&c| c == b'\r' || c == b'\n') {
                None => {
                    self.line(&s[pos..]);
                    break;
                }
                Some(k) => {
                    let nl = pos + k;
                    self.line(&s[pos..nl]);
                    pos = nl + 1;
                    if b[nl] == b'\r' && b.get(pos) == Some(&b'\n') {
                        pos += 1;
                    }
                }
            }
        }
    }

    fn line(&mut self, ln: &'a str) {
        let ln = ltrim(ln);
        if ln.is_empty() {
            return;
        }
        self.times.clear();
        self.metas.clear();
        let b = ln.as_bytes();
        let mut p = 0usize;
        let mut text_start = 0usize;
        while p < b.len() && b[p] == b'[' {
            let Some(k) = b[p + 1..].iter().position(|&c| c == b']') else {
                break;
            };
            let close = p + 1 + k;
            let inner = &ln[p + 1..close];
            if let Some(ms) = parse_time(inner) {
                self.times.push(ms);
            } else if let Some(kv) = split_meta(inner).filter(|_| self.times.is_empty()) {
                self.metas.push(kv);
            } else {
                break;
            }
            text_start = close + 1;
            // Tags may be separated by blanks: "[00:12.00] [01:30.00]text".
            let next = ln.len() - ltrim(&ln[text_start..]).len();
            if next >= ln.len() || b[next] != b'[' {
                break;
            }
            p = next;
        }
        let rest = &ln[text_start..];

        if !self.times.is_empty() {
            self.apply_metas();
            self.add_timed(rest);
            return;
        }
        if !self.metas.is_empty() {
            if trim(rest).is_empty() {
                self.apply_metas();
                return;
            }
            // One tag whose value contains ']': "[ti:Song [Live]]".
            let whole = rtrim(ln);
            if whole.len() >= 2 && whole.ends_with(']') {
                if let Some((k, v)) = split_meta(&whole[1..whole.len() - 1]) {
                    self.meta(k, v);
                    return;
                }
            }
            // Otherwise it is text that merely starts with a bracket:
            // "[Verse 1:] ...".
        }
        let t = rtrim(ln);
        if !t.is_empty() {
            self.plain.push(t);
        }
    }

    /// Applies the ID tags collected for the current line.
    fn apply_metas(&mut self) {
        let metas = std::mem::take(&mut self.metas);
        for &(k, v) in &metas {
            self.meta(k, v);
        }
        self.metas = metas; // keep the allocation
    }

    fn meta(&mut self, key: &str, value: &str) {
        let field = if key.eq_ignore_ascii_case("ti") {
            &mut self.out.title
        } else if key.eq_ignore_ascii_case("ar") {
            &mut self.out.artist
        } else if key.eq_ignore_ascii_case("al") {
            &mut self.out.album
        } else {
            if key.eq_ignore_ascii_case("offset") {
                if let Some(ms) = parse_offset(value) {
                    self.offset_ms = ms;
                }
            }
            return;
        };
        if field.is_empty() {
            trim(value).clone_into(field);
        }
    }

    fn add_timed(&mut self, rest: &str) {
        // "[00:12.00][00:12.00]x" is one line, not a line and its translation.
        self.times.sort_unstable();
        self.times.dedup();
        // Word tags are written for one occurrence of a repeated line: the
        // latest line tag at or before the first word tag
        // ("[00:12][01:30]<00:12.50>...").
        let mut base = self.times[0];
        if self.times.len() > 1 {
            if let Some((_, _, first_word)) = find_word_tag(rest, 0) {
                for &t in &self.times {
                    if t <= first_word {
                        base = t;
                    }
                }
            }
        }
        let e = split_words(rest, base);
        // One entry per time tag; word times move with their line.
        for &t in &self.times {
            if t == base {
                continue;
            }
            let mut copy = e.clone();
            copy.ms = t;
            let shift = (t - base) as f64 / 1000.0;
            for w in &mut copy.words {
                w.start = (w.start + shift).max(0.0);
                if !w.end.is_nan() {
                    w.end = (w.end + shift).max(0.0);
                }
            }
            self.timed.push(copy);
        }
        self.timed.push(e);
    }

    fn finish(mut self) -> Lyrics {
        let offset = self.offset_ms as f64 / 1000.0;
        let out = &mut self.out;
        out.file_offset = offset;
        if self.timed.is_empty() {
            out.synced = false;
            out.lines.reserve(self.plain.len());
            for v in &self.plain {
                let text = trim(v);
                if !text.is_empty() {
                    out.lines.push(LyricLine {
                        text: text.to_owned(),
                        ..LyricLine::default()
                    });
                }
            }
            return self.out;
        }

        out.synced = true;
        // Usually already in order; the sort is stable so that lines with one
        // timestamp keep their file order (original before translation).
        if !self.timed.windows(2).all(|w| w[0].ms <= w[1].ms) {
            self.timed.sort_by_key(|e| e.ms);
        }
        out.lines.reserve(self.timed.len());
        let mut last_ms = 0i64;
        for e in self.timed {
            if let Some(l) = out.lines.last_mut().filter(|_| e.ms == last_ms) {
                // Same timestamp: first = original, second = translation,
                // more appended.
                if l.text.is_empty() && l.words.is_empty() {
                    l.text = e.text;
                    l.words = e.words;
                } else if !e.text.is_empty() && e.text != l.text && e.text != l.translation {
                    if l.translation.is_empty() {
                        l.translation = e.text;
                    } else {
                        l.translation.push_str(TRANSLATION_JOIN);
                        l.translation.push_str(&e.text);
                    }
                }
                continue;
            }
            out.lines.push(LyricLine {
                time: e.ms as f64 / 1000.0,
                end: 0.0,
                text: e.text,
                translation: String::new(),
                words: e.words,
            });
            last_ms = e.ms;
        }

        for l in &mut out.lines {
            l.time -= offset;
            for w in &mut l.words {
                w.start -= offset;
                w.end -= offset;
            }
        }
        let n = out.lines.len();
        for i in 0..n {
            let next_time = out.lines.get(i + 1).map(|l| l.time);
            let l = &mut out.lines[i];
            match next_time {
                Some(t) => l.end = t,
                None => {
                    l.end = l.time + LAST_LINE_HOLD;
                    if let Some(w) = l.words.last() {
                        let word_end = if w.end.is_nan() { w.start } else { w.end };
                        l.end = l.end.max(word_end);
                    }
                }
            }
            let line_end = l.end;
            if let Some(w) = l.words.last_mut().filter(|w| w.end.is_nan()) {
                w.end = w
                    .start
                    .max(line_end.min(w.start + estimated_duration(&w.text)));
            }
        }
        self.out
    }
}

/// Splits `"<00:12.00>Hel<00:12.40>lo <00:12.90>world<00:13.50>"` into
/// words. Text before the first tag starts at the line time; a word ends at
/// the next tag (even one that starts no word: a pause); the last word's end
/// is unknown (NaN) without a closing tag. Whitespace-only pieces join the
/// previous word. The concatenated word texts are the line text.
fn split_words(rest: &str, line_ms: i64) -> Entry {
    let mut e = Entry {
        ms: line_ms,
        text: String::new(),
        words: Vec::new(),
    };
    let Some((mut b, mut end, mut ms)) = find_word_tag(rest, 0) else {
        e.text = trim(rest).to_owned();
        return e;
    };
    let words = &mut e.words;
    let mut add = |start: f64, stop: f64, piece: &str| {
        if piece.is_empty() {
            return;
        }
        if ltrim(piece).is_empty() {
            if let Some(last) = words.last_mut() {
                last.text.push_str(piece);
            }
            return;
        }
        words.push(LyricWord {
            start,
            end: stop,
            text: piece.to_owned(),
        });
    };
    add(line_ms as f64 / 1000.0, ms as f64 / 1000.0, &rest[..b]);
    loop {
        let start = ms as f64 / 1000.0;
        let from = end;
        match find_word_tag(rest, from) {
            None => {
                add(start, f64::NAN, &rest[from..]);
                break;
            }
            Some(tag) => {
                (b, end, ms) = tag;
                add(start, ms as f64 / 1000.0, &rest[from..b]);
            }
        }
    }
    let words = &mut e.words;
    if words.is_empty() {
        return e; // only tags: an empty (instrumental) line
    }
    if let Some(first) = words.first_mut() {
        let lead = first.text.len() - ltrim(&first.text).len();
        first.text.drain(..lead);
    }
    if let Some(last) = words.last_mut() {
        let keep = rtrim(&last.text).len();
        last.text.truncate(keep);
    }
    // Tolerate tags that go backwards: keep start <= end <= next start.
    for i in 1..words.len() {
        words[i].start = words[i].start.max(words[i - 1].start);
    }
    for i in 0..words.len() {
        if words[i].end.is_nan() {
            continue;
        }
        let mut stop = words[i].end;
        if let Some(next) = words.get(i + 1) {
            stop = stop.min(next.start);
        }
        words[i].end = stop.max(words[i].start);
    }
    let total = words.iter().map(|w| w.text.len()).sum();
    e.text.reserve(total);
    for w in &e.words {
        e.text.push_str(&w.text);
    }
    e
}

/// Parses LRC text (see the module documentation for what is understood).
/// Never fails: anything that is not a tag is text, and text without
/// timestamps gives unsynced lyrics. `source` is left empty.
pub fn parse_lrc(text: &str) -> Lyrics {
    let mut p = Parser::new();
    p.feed(text);
    p.finish()
}

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------

/// Why [`load_lyrics_file`] failed.
#[derive(Debug)]
pub enum LyricsError {
    /// The file could not be read: missing, a directory, unreadable, or
    /// larger than [`MAX_LYRICS_FILE`].
    Io(io::Error),
    /// The file holds no lyric lines.
    Empty,
}

impl fmt::Display for LyricsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LyricsError::Io(e) => write!(f, "cannot read lyrics file: {e}"),
            LyricsError::Empty => f.write_str("lyrics file has no lines"),
        }
    }
}

impl Error for LyricsError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            LyricsError::Io(e) => Some(e),
            LyricsError::Empty => None,
        }
    }
}

impl From<io::Error> for LyricsError {
    fn from(e: io::Error) -> Self {
        LyricsError::Io(e)
    }
}

/// Reads a lyrics file of any encoding (UTF-8 / UTF-16 with or without BOM,
/// GBK, Big5, Shift-JIS, Windows-1252: [`text::decode_auto`]) of at most
/// [`MAX_LYRICS_FILE`] bytes and parses it. `source` is set to `path`.
/// Fails if the file cannot be read or has no lines.
pub fn load_lyrics_file(path: &str) -> Result<Lyrics, LyricsError> {
    let bytes = paths::read_file(path, MAX_LYRICS_FILE)?;
    let mut lyrics = parse_lrc(&text::decode_auto(&bytes));
    if lyrics.is_empty() {
        return Err(LyricsError::Empty);
    }
    path.clone_into(&mut lyrics.source);
    Ok(lyrics)
}

// ---------------------------------------------------------------------------
// Serialisation
// ---------------------------------------------------------------------------

/// Appends `[mm:ss.xx]` (or `<mm:ss.xx>`), with three fraction digits when
/// the time is not a whole number of centiseconds. Negative times write 0.
fn append_time_tag(out: &mut String, ms: i64, open: char, close: char) {
    let ms = ms.max(0);
    let (m, s, f) = (ms / 60_000, (ms / 1000) % 60, ms % 1000);
    out.push(open);
    // Writing to a String cannot fail.
    let _ = if m < MAX_TAG_MINUTES {
        write!(out, "{m:02}:{s:02}")
    } else {
        // More minutes than a tag may hold (an `[h:mm:ss.xx]` tag with a
        // huge hour count was read): write that form back.
        write!(out, "{}:{:02}:{s:02}", m / 60, m % 60)
    };
    let _ = if f % 10 == 0 {
        write!(out, ".{:02}{close}", f / 10)
    } else {
        write!(out, ".{f:03}{close}")
    };
}

/// Appends `s` with line breaks replaced by spaces (they would split the
/// line in two).
fn append_text(out: &mut String, s: &str) {
    let mut rest = s;
    while let Some(k) = rest.find(['\r', '\n']) {
        out.push_str(&rest[..k]);
        out.push(' ');
        rest = &rest[k + 1..];
    }
    out.push_str(rest);
}

/// Serialises lyrics back to LRC: `[ti:]` `[ar:]` `[al:]`, `[offset:]` (if
/// not zero; times are written back with it re-added), one `[mm:ss.xx]` line
/// per lyric line, enhanced `<mm:ss.xx>` word tags when present (with a
/// closing tag after a word that ends before the next starts), and each
/// translation as a second line with the same timestamp. Unsynced lyrics
/// are written as plain lines. `parse_lrc(&to_lrc(&l))` gives `l` back for
/// parsed lyrics (to the millisecond).
pub fn to_lrc(l: &Lyrics) -> String {
    let mut out = String::with_capacity(64 + l.lines.len() * 40);
    for (key, value) in [("ti", &l.title), ("ar", &l.artist), ("al", &l.album)] {
        if value.is_empty() {
            continue;
        }
        out.push('[');
        out.push_str(key);
        out.push(':');
        append_text(&mut out, value);
        out.push_str("]\n");
    }
    let off = to_ms(l.file_offset);
    if off != 0 {
        let _ = writeln!(out, "[offset:{off:+}]");
    }
    if !l.synced {
        for line in &l.lines {
            if line.text.is_empty() {
                continue;
            }
            append_text(&mut out, &line.text);
            out.push('\n');
        }
        return out;
    }
    for line in &l.lines {
        let tag = to_ms(line.time) + off;
        append_time_tag(&mut out, tag, '[', ']');
        if line.words.is_empty() {
            append_text(&mut out, &line.text);
        } else {
            let mut prev_end = None;
            for w in &line.words {
                let start = to_ms(w.start) + off;
                if let Some(prev_end) = prev_end {
                    if prev_end != start {
                        append_time_tag(&mut out, prev_end, '<', '>'); // a pause
                    }
                }
                append_time_tag(&mut out, start, '<', '>');
                append_text(&mut out, &w.text);
                prev_end = w.end.is_finite().then(|| to_ms(w.end) + off);
            }
            if let Some(end) = prev_end {
                append_time_tag(&mut out, end, '<', '>');
            }
        }
        out.push('\n');
        if !line.translation.is_empty() {
            append_time_tag(&mut out, tag, '[', ']');
            append_text(&mut out, &line.translation);
            out.push('\n');
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Lookup
// ---------------------------------------------------------------------------

/// Where [`find_lyrics_file`] looks besides the song's own folder.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LyricsLookup {
    /// The user's lyric folders, in priority order. Empty entries and
    /// missing folders are skipped.
    pub extra_dirs: Vec<String>,
}

/// A character that cannot appear in a Windows file name.
fn is_illegal_name_char(c: char) -> bool {
    matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
}

/// A legal file name piece: trimmed, with `\ / : * ? " < > |` and control
/// characters replaced by `_`.
fn sanitize_name(s: &str) -> String {
    text::trim(s)
        .chars()
        .map(|c| {
            if c < ' ' || is_illegal_name_char(c) {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// The names in a folder that matter for lyrics lookup.
#[cfg(not(windows))]
#[derive(Default)]
struct Listing {
    /// `.lrc` files: (name, folded key).
    lrc_files: Vec<(String, String)>,
    /// Directories named "lyrics" in any case.
    lyric_dirs: Vec<String>,
}

#[cfg(not(windows))]
impl Listing {
    fn read(dir: &str) -> Listing {
        let mut listing = Listing::default();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return listing;
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue; // not Unicode: never a match
            };
            let lrc = has_lrc_extension(&name);
            let lyr = name.eq_ignore_ascii_case("lyrics");
            if !lrc && !lyr {
                continue;
            }
            // Follows symbolic links.
            let Ok(meta) = std::fs::metadata(entry.path()) else {
                continue;
            };
            if lyr && meta.is_dir() {
                listing.lyric_dirs.push(name);
            } else if lrc && meta.is_file() {
                let key = name_key(&name);
                listing.lrc_files.push((name, key));
            }
        }
        listing
    }
}

/// Case-folded file name with the characters Windows forbids mapped to `_`,
/// so that "AC:DC.lrc" on a Linux disk matches the sanitised "AC_DC.lrc".
#[cfg(not(windows))]
fn name_key(name: &str) -> String {
    let mut key = text::fold_case(name);
    if key.contains(is_illegal_name_char) {
        key = key
            .chars()
            .map(|c| if is_illegal_name_char(c) { '_' } else { c })
            .collect();
    }
    key
}

#[cfg(not(windows))]
fn has_lrc_extension(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() > 4 && b[b.len() - 4..].eq_ignore_ascii_case(b".lrc")
}

/// One directory, probed lazily. Windows file systems compare names
/// case-insensitively, so exact probes suffice there; elsewhere the
/// directory is listed once and names are compared case-folded.
struct DirProbe {
    dir: String,
    exists: Option<bool>,
    #[cfg(not(windows))]
    listing: Option<Listing>,
}

impl DirProbe {
    fn new(dir: String) -> DirProbe {
        DirProbe {
            dir,
            exists: None,
            #[cfg(not(windows))]
            listing: None,
        }
    }

    fn exists(&mut self) -> bool {
        *self
            .exists
            .get_or_insert_with(|| !self.dir.is_empty() && paths::is_dir(&self.dir))
    }

    /// The first of `names` (priority order) present in the directory.
    fn find_file(&mut self, names: &[&str]) -> Option<String> {
        if names.is_empty() || !self.exists() {
            return None;
        }
        for name in names {
            let p = paths::join(&self.dir, name);
            if paths::is_file(&p) {
                return Some(p);
            }
        }
        #[cfg(not(windows))]
        {
            let dir = &self.dir;
            let listing = self.listing.get_or_insert_with(|| Listing::read(dir));
            for name in names {
                let key = name_key(name);
                let best = listing
                    .lrc_files
                    .iter()
                    .filter(|(_, file_key)| *file_key == key)
                    .map(|(file, _)| file)
                    .min();
                if let Some(file) = best {
                    return Some(paths::join(dir, file));
                }
            }
        }
        None
    }

    /// The "Lyrics" sub-directory, if any (the file system compares names
    /// case-insensitively).
    #[cfg(windows)]
    fn lyrics_dirs(&mut self) -> Vec<String> {
        if !self.exists() {
            return Vec::new();
        }
        let p = paths::join(&self.dir, "Lyrics");
        if paths::is_dir(&p) {
            vec![p]
        } else {
            Vec::new()
        }
    }

    /// The "lyrics" sub-directories in any case: "Lyrics" before "lyrics"
    /// before other spellings.
    #[cfg(not(windows))]
    fn lyrics_dirs(&mut self) -> Vec<String> {
        if !self.exists() {
            return Vec::new();
        }
        let dir = &self.dir;
        let mut names: Vec<&str> = self
            .listing
            .get_or_insert_with(|| Listing::read(dir))
            .lyric_dirs
            .iter()
            .map(String::as_str)
            .collect();
        let rank = |n: &str| match n {
            "Lyrics" => 0,
            "lyrics" => 1,
            _ => 2,
        };
        names.sort_unstable_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
        names.iter().map(|n| paths::join(dir, n)).collect()
    }
}

/// The non-empty names of `list`, without duplicates, in order.
fn distinct<'a>(list: &[&'a str]) -> Vec<&'a str> {
    let mut v: Vec<&str> = Vec::with_capacity(list.len());
    for &s in list {
        if !s.is_empty() && !v.contains(&s) {
            v.push(s);
        }
    }
    v
}

/// Finds a lyrics file for `track`. Candidates, in order (file names
/// compared case-insensitively):
///
/// 1. for a CUE track only, `"<artist> - <title>.lrc"`, then `"<title>.lrc"`
///    in the audio file's folder (the image's own name stands for the whole
///    disc);
/// 2. `<dir>/<stem>.lrc`;
/// 3. `<dir>/Lyrics/<stem>.lrc` (then `lyrics`, then other spellings);
/// 4. in each of `lookup.extra_dirs`: `<stem>.lrc`,
///    `"<artist> - <title>.lrc"`, `"<title>.lrc"`.
///
/// Artist and title are trimmed and the characters Windows forbids in file
/// names (`\ / : * ? " < > |`, control characters) become `_`
/// ("AC/DC" → "AC_DC"). Returns the path of the first match, or `None`.
pub fn find_lyrics_file(track: &TrackInfo, lookup: &LyricsLookup) -> Option<String> {
    let stem = if track.path.is_empty() {
        ""
    } else {
        paths::stem(&track.path)
    };
    let title = sanitize_name(&track.title);
    let artist = sanitize_name(&track.artist);
    let by_stem = if stem.is_empty() {
        String::new()
    } else {
        format!("{stem}.lrc")
    };
    let by_artist_title = if artist.is_empty() || title.is_empty() {
        String::new()
    } else {
        format!("{artist} - {title}.lrc")
    };
    let by_title = if title.is_empty() {
        String::new()
    } else {
        format!("{title}.lrc")
    };

    if !track.path.is_empty() {
        let mut dir = DirProbe::new(paths::parent(&track.path).to_owned());
        if track.cue {
            if let Some(p) =
                dir.find_file(&distinct(&[by_artist_title.as_str(), by_title.as_str()]))
            {
                return Some(p);
            }
        }
        let stem_only = distinct(&[by_stem.as_str()]);
        if let Some(p) = dir.find_file(&stem_only) {
            return Some(p);
        }
        if !stem_only.is_empty() {
            for sub in dir.lyrics_dirs() {
                if let Some(p) = DirProbe::new(sub).find_file(&stem_only) {
                    return Some(p);
                }
            }
        }
    }
    let extra_names = distinct(&[
        by_stem.as_str(),
        by_artist_title.as_str(),
        by_title.as_str(),
    ]);
    if extra_names.is_empty() {
        return None;
    }
    lookup
        .extra_dirs
        .iter()
        .filter(|d| !d.is_empty())
        .find_map(|d| DirProbe::new(d.clone()).find_file(&extra_names))
}
