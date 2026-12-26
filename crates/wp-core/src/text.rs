//! Text utilities: legacy CJK encoding detection and decoding, UTF-16 helpers
//! for the Windows crates, case folding for search, natural sort and time
//! formatting.
//!
//! All strings in WinPlayer are UTF-8 (`String` / `&str`). Bytes that come
//! from outside (lyrics files, playlists, old ID3 tags) go through
//! [`decode_auto`], or [`detect`] + [`decode`], exactly once, at the boundary.
//! UTF-16 exists only at the Win32 boundary: [`to_wide`] / [`from_wide`].
//!
//! Plain checks have no wrapper here: use `<[u8]>::is_ascii` and
//! `std::str::from_utf8(bytes).is_ok()`.
//!
//! # Legacy encodings
//!
//! GBK (CP936), Big5 (CP950) and Shift-JIS (CP932) are decoded with
//! `encoding_rs`, but the byte structure (which bytes are lead, trail or
//! single) is parsed here, so unit boundaries and error recovery do not depend
//! on the library: a character the tables reject, or map to a C1 control or
//! the Private Use Area (user-defined / vendor areas), becomes U+FFFD; if its
//! trail byte is ASCII, that byte is then decoded as ASCII, so `[00:12]`
//! survives a corrupt byte in front of it.
//!
//! # Process-wide settings
//!
//! Two settings break ties between the CJK code pages when the bytes
//! themselves give no evidence: [`set_legacy_preference`] (the user's choice)
//! and [`set_system_codepage`] (the Windows ANSI code page, which the app
//! passes in at start-up because `wp-core` makes no platform calls). Both are
//! atomics and may be changed from any thread.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering as AtomicOrdering};

use encoding_rs::DecoderResult;

#[path = "text_cjk_freq.rs"]
mod cjk_freq;

#[cfg(test)]
#[path = "text_tests.rs"]
mod tests;

/// A text encoding [`detect`] can report and [`decode`] can read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Encoding {
    /// Only bytes below 0x80.
    Ascii,
    Utf8,
    Utf16Le,
    Utf16Be,
    /// CP936 (a superset of GB2312): Simplified Chinese.
    Gbk,
    /// CP950: Traditional Chinese.
    Big5,
    /// CP932: Japanese.
    ShiftJis,
    /// Windows-1252, the Western fallback.
    Latin1,
}

impl Encoding {
    const ALL: [Encoding; 8] = [
        Encoding::Ascii,
        Encoding::Utf8,
        Encoding::Utf16Le,
        Encoding::Utf16Be,
        Encoding::Gbk,
        Encoding::Big5,
        Encoding::ShiftJis,
        Encoding::Latin1,
    ];

    /// Display name, e.g. `"UTF-8"`, `"GBK"`, `"Shift-JIS"`, `"Windows-1252"`.
    pub fn name(self) -> &'static str {
        match self {
            Encoding::Ascii => "ASCII",
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf16Le => "UTF-16LE",
            Encoding::Utf16Be => "UTF-16BE",
            Encoding::Gbk => "GBK",
            Encoding::Big5 => "Big5",
            Encoding::ShiftJis => "Shift-JIS",
            Encoding::Latin1 => "Windows-1252",
        }
    }

    /// True for the three legacy CJK code pages (GBK, Big5, Shift-JIS).
    pub fn is_cjk(self) -> bool {
        matches!(self, Encoding::Gbk | Encoding::Big5 | Encoding::ShiftJis)
    }

    /// The encoding of a Windows code page number: 936, 950, 932, 1252, 65001
    /// (UTF-8), 1200 / 1201 (UTF-16 LE / BE) and 20127 (ASCII).
    pub fn from_codepage(codepage: u32) -> Option<Encoding> {
        Some(match codepage {
            936 => Encoding::Gbk,
            950 => Encoding::Big5,
            932 => Encoding::ShiftJis,
            1252 => Encoding::Latin1,
            65001 => Encoding::Utf8,
            1200 => Encoding::Utf16Le,
            1201 => Encoding::Utf16Be,
            20127 => Encoding::Ascii,
            _ => return None,
        })
    }
}

impl fmt::Display for Encoding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

const REPLACEMENT: char = char::REPLACEMENT_CHARACTER;
const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

// ---------------------------------------------------------------------------
// Process-wide tie-break settings
// ---------------------------------------------------------------------------

/// 0 = automatic, otherwise 1 + index into `Encoding::ALL`.
static LEGACY_PREFERENCE: AtomicU8 = AtomicU8::new(0);
static SYSTEM_CODEPAGE: AtomicU32 = AtomicU32::new(0);

/// Sets the preferred legacy code page for bytes that are not valid UTF-8 when
/// the heuristics cannot decide.
///
/// `None` (the default) is automatic: heuristics, then the system code page
/// (see [`set_system_codepage`]), then GBK. `Some(Gbk | Big5 | ShiftJis)` puts
/// that code page first among equally plausible readings; clear evidence in
/// the bytes still wins. `Some(Latin1)` reads everything that is plausible
/// Western text as Windows-1252. Other values behave like `None`.
pub fn set_legacy_preference(preference: Option<Encoding>) {
    let code = match preference {
        None => 0,
        Some(e) => 1 + Encoding::ALL.iter().position(|&x| x == e).unwrap_or(0) as u8,
    };
    LEGACY_PREFERENCE.store(code, AtomicOrdering::Relaxed);
}

/// The value last given to [`set_legacy_preference`].
pub fn legacy_preference() -> Option<Encoding> {
    match LEGACY_PREFERENCE.load(AtomicOrdering::Relaxed) {
        0 => None,
        code => Encoding::ALL.get(usize::from(code) - 1).copied(),
    }
}

/// Tells the detector the system ANSI code page (`GetACP()` on Windows). The
/// app calls this once at start-up; 936, 950 and 932 rank that code page
/// right after the user's [`legacy_preference`] when readings tie, any other
/// value (0 by default) has no effect.
pub fn set_system_codepage(codepage: u32) {
    SYSTEM_CODEPAGE.store(codepage, AtomicOrdering::Relaxed);
}

/// The value last given to [`set_system_codepage`] (0 by default).
pub fn system_codepage() -> u32 {
    SYSTEM_CODEPAGE.load(AtomicOrdering::Relaxed)
}

/// A snapshot of the two tie-break settings, so one detection uses one
/// consistent view and the logic can be tested without touching the globals.
#[derive(Debug, Clone, Copy, Default)]
struct Prefs {
    legacy: Option<Encoding>,
    system_codepage: u32,
}

impl Prefs {
    fn current() -> Prefs {
        Prefs {
            legacy: legacy_preference(),
            system_codepage: system_codepage(),
        }
    }

    /// The CJK candidates in the order used to break score ties: the user's
    /// preference, the system code page, then GBK, Big5, Shift-JIS.
    fn tie_order(self) -> [Cand; 3] {
        let wanted = [
            self.legacy.and_then(Cand::of),
            Encoding::from_codepage(self.system_codepage).and_then(Cand::of),
            Some(Cand::Gbk),
            Some(Cand::Big5),
            Some(Cand::Sjis),
        ];
        let mut order = [Cand::Gbk; 3];
        let mut n = 0;
        for cand in wanted.into_iter().flatten() {
            if !order[..n].contains(&cand) {
                order[n] = cand;
                n += 1;
            }
        }
        debug_assert_eq!(n, 3);
        order
    }
}

// ---------------------------------------------------------------------------
// Detection and decoding: public API
// ---------------------------------------------------------------------------

/// Detects the encoding of a byte buffer.
///
/// A BOM gives UTF-8 / UTF-16. BOM-less UTF-16 is recognised only when NUL
/// bytes sit consistently in the high-byte position of mostly-ASCII text.
/// Bytes below 0x80 only are [`Encoding::Ascii`], valid UTF-8 is
/// [`Encoding::Utf8`]. Everything else is scored as GBK, Big5 and Shift-JIS
/// (strict decodability, byte ranges, kana and character frequency) against a
/// Western reading, and falls back to [`Encoding::Latin1`].
pub fn detect(bytes: &[u8]) -> Encoding {
    detect_with(bytes, Prefs::current())
}

/// Decodes `bytes` as `encoding`. Invalid sequences become U+FFFD and a BOM,
/// if present, is removed (the UTF-8 BOM also in front of legacy text).
///
/// Borrows the input when it is already the UTF-8 that would be returned.
pub fn decode(bytes: &[u8], encoding: Encoding) -> Cow<'_, str> {
    match encoding {
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let le = encoding == Encoding::Utf16Le;
            let bom: &[u8] = if le { b"\xFF\xFE" } else { b"\xFE\xFF" };
            let body = bytes.strip_prefix(bom).unwrap_or(bytes);
            Cow::Owned(decode_utf16(body, le))
        }
        _ => {
            let body = bytes.strip_prefix(UTF8_BOM).unwrap_or(bytes);
            match Cand::of(encoding) {
                // ASCII is ASCII in all three code pages: nothing to convert.
                Some(_) if body.is_ascii() => String::from_utf8_lossy(body),
                Some(cand) => Cow::Owned(decode_legacy(body, cand)),
                // Windows-1252 by the WHATWG table: the five bytes it leaves
                // undefined map to the C1 controls, as Windows does.
                None if encoding == Encoding::Latin1 => {
                    encoding_rs::WINDOWS_1252
                        .decode_without_bom_handling(body)
                        .0
                }
                // ASCII, UTF-8: one U+FFFD per maximal ill-formed subpart.
                None => String::from_utf8_lossy(body),
            }
        }
    }
}

/// [`detect`] + [`decode`]: bytes of unknown encoding to text.
pub fn decode_auto(bytes: &[u8]) -> Cow<'_, str> {
    decode(bytes, detect(bytes))
}

/// Repairs legacy CJK text that a tag library decoded as Latin-1.
///
/// ID3v1 tags and ID3v2 "ISO-8859-1" frames written by old Chinese or
/// Japanese software hold GBK / Big5 / Shift-JIS bytes, which read as Latin-1
/// give mojibake such as `"ÖÐÎÄ"`. Given such a string: if every code point is
/// at most U+00FF and the underlying bytes form valid text in a CJK legacy
/// encoding (or are UTF-8 stored in a Latin-1 field) and are not plausible
/// Western text such as `"Señorita"`, the re-decoded text is returned;
/// otherwise the input comes back unchanged (borrowed).
pub fn repair_latin1_mojibake(text: &str) -> Cow<'_, str> {
    repair_with(text, Prefs::current())
}

// ---------------------------------------------------------------------------
// UTF-16
// ---------------------------------------------------------------------------

/// UTF-8 to NUL-terminated UTF-16, ready to pass as a `PCWSTR`.
///
/// A NUL inside `text` is kept, so Win32 would see the string end there.
pub fn to_wide(text: &str) -> Vec<u16> {
    let mut wide = Vec::with_capacity(text.len() + 1);
    wide.extend(text.encode_utf16());
    wide.push(0);
    wide
}

/// UTF-16 to UTF-8. Stops at the first NUL (so both a fixed-size buffer and a
/// counted slice work) and turns unpaired surrogates into U+FFFD.
pub fn from_wide(wide: &[u16]) -> String {
    let end = wide.iter().position(|&u| u == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}

fn utf16_units(bytes: &[u8], le: bool) -> impl Iterator<Item = u16> + '_ {
    bytes.chunks_exact(2).map(move |pair| {
        let pair = [pair[0], pair[1]];
        if le {
            u16::from_le_bytes(pair)
        } else {
            u16::from_be_bytes(pair)
        }
    })
}

/// Unpaired surrogates and a trailing odd byte become U+FFFD.
fn decode_utf16(bytes: &[u8], le: bool) -> String {
    let mut out = String::with_capacity(bytes.len() + bytes.len() / 2);
    out.extend(char::decode_utf16(utf16_units(bytes, le)).map(|r| r.unwrap_or(REPLACEMENT)));
    if bytes.len() % 2 == 1 {
        out.push(REPLACEMENT);
    }
    out
}

fn utf16_is_well_formed(bytes: &[u8], le: bool) -> bool {
    bytes.len().is_multiple_of(2) && char::decode_utf16(utf16_units(bytes, le)).all(|r| r.is_ok())
}

/// UTF-16 without a BOM: only recognised when NUL bytes sit consistently in
/// the high-byte position of mostly-ASCII text.
fn detect_bomless_utf16(bytes: &[u8]) -> Option<Encoding> {
    let pairs = bytes.len() / 2;
    if pairs < 2 {
        return None;
    }
    let (mut zero_even, mut zero_odd) = (0usize, 0usize);
    for pair in bytes.chunks_exact(2) {
        zero_even += usize::from(pair[0] == 0);
        zero_odd += usize::from(pair[1] == 0);
    }
    let encoding = if zero_odd * 4 >= pairs && zero_even == 0 {
        Encoding::Utf16Le
    } else if zero_even * 4 >= pairs && zero_odd == 0 {
        Encoding::Utf16Be
    } else {
        return None;
    };
    utf16_is_well_formed(bytes, encoding == Encoding::Utf16Le).then_some(encoding)
}

// ---------------------------------------------------------------------------
// Legacy double-byte code pages (GBK / Big5 / Shift-JIS)
// ---------------------------------------------------------------------------

/// A legacy CJK candidate encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cand {
    Gbk,
    Big5,
    Sjis,
}

impl Cand {
    fn of(encoding: Encoding) -> Option<Cand> {
        match encoding {
            Encoding::Gbk => Some(Cand::Gbk),
            Encoding::Big5 => Some(Cand::Big5),
            Encoding::ShiftJis => Some(Cand::Sjis),
            _ => None,
        }
    }

    fn encoding(self) -> Encoding {
        match self {
            Cand::Gbk => Encoding::Gbk,
            Cand::Big5 => Encoding::Big5,
            Cand::Sjis => Encoding::ShiftJis,
        }
    }

    fn codec(self) -> &'static encoding_rs::Encoding {
        match self {
            Cand::Gbk => encoding_rs::GBK,
            Cand::Big5 => encoding_rs::BIG5,
            Cand::Sjis => encoding_rs::SHIFT_JIS,
        }
    }
}

/// Length (1 or 2) of the non-ASCII unit at `s[i]`, or 0 if `s[i]` cannot
/// start one.
fn unit_len(cand: Cand, s: &[u8], i: usize) -> usize {
    let b = s[i];
    let t = s.get(i + 1).copied().unwrap_or(0);
    match cand {
        Cand::Gbk => match b {
            0x80 => 1, // euro sign
            0xFF => 0,
            _ if (0x40..=0xFE).contains(&t) && t != 0x7F => 2,
            _ => 0,
        },
        Cand::Big5 => match b {
            0x81..=0xFE if matches!(t, 0x40..=0x7E | 0xA1..=0xFE) => 2,
            _ => 0,
        },
        Cand::Sjis => match b {
            0xA1..=0xDF => 1, // halfwidth katakana
            0x81..=0x9F | 0xE0..=0xFC if matches!(t, 0x40..=0x7E | 0x80..=0xFC) => 2,
            _ => 0,
        },
    }
}

/// Structurally valid units that are never looked up, because `encoding_rs`
/// (the WHATWG tables) maps them where the Windows code pages do not:
///
/// * Big5: the areas CP950 treats as user-defined (lead bytes 0x81-0xA0 and
///   0xFA-0xFE, and the ETEN extensions C6A1-C8FE), which WHATWG fills with
///   Hong Kong supplementary characters, and the control pictures A3C0-A3E0.
/// * GBK: the GB18030 additions that CP936 leaves in its user-defined area
///   (A2E3, A6D9-A6DF, A6EC, A6ED, A6F3, A8BC, A8BF, A989-A995, FE50-FEA0)
///   and the WHATWG-only A3A0.
///
/// Windows-era files do not contain them, and counting them as valid would
/// let GBK / Big5 claim bytes that are really another encoding.
fn excluded(cand: Cand, unit: &[u8]) -> bool {
    let (lead, trail) = (unit[0], unit.get(1).copied().unwrap_or(0));
    match cand {
        Cand::Gbk => matches!(
            (lead, trail),
            (0xA2, 0xE3)
                | (0xA3, 0xA0)
                | (0xA6, 0xD9..=0xDF | 0xEC | 0xED | 0xF3)
                | (0xA8, 0xBC | 0xBF)
                | (0xA9, 0x89..=0x95)
                | (0xFE, 0x50..=0xA0)
        ),
        Cand::Big5 => matches!(
            (lead, trail),
            (0x81..=0xA0 | 0xFA..=0xFE, _)
                | (0xA3, 0xC0..=0xE0)
                | (0xC6, 0xA1..=0xFF)
                | (0xC7 | 0xC8, _)
        ),
        Cand::Sjis => false,
    }
}

/// The character for one decoded UTF-16 unit, or `None` if it must count as
/// invalid: C1 controls, the Private Use Area, U+FFFD and surrogates.
fn acceptable(cand: Cand, unit: u16) -> Option<char> {
    match unit {
        0x80..=0x9F | 0xE000..=0xF8FF | 0xFFFD => None,
        // Big5 F9FE is U+2593 in CP950; WHATWG has U+FFED (which no other
        // Big5 code maps to).
        0xFFED if cand == Cand::Big5 => Some('\u{2593}'),
        _ => char::from_u32(u32::from(unit)),
    }
}

/// Max units converted per `encoding_rs` call (the stack buffer size).
const RUN_CAP: usize = 128;

/// A rejected unit: U+FFFD, then its trail byte as ASCII if it is one.
fn reject(unit: &[u8], emit: &mut impl FnMut(char, &[u8])) {
    emit(REPLACEMENT, unit);
    if unit.len() == 2 && unit[1] < 0x80 {
        emit(char::from(unit[1]), &unit[1..]);
    }
}

/// Walks `bytes` as `cand`, calling `emit(character, unit_bytes)` for every
/// character (U+FFFD for invalid ones). Returns the number of invalid
/// characters; with `stop_on_error` it returns at the first one.
fn walk_legacy(
    bytes: &[u8],
    cand: Cand,
    stop_on_error: bool,
    emit: &mut impl FnMut(char, &[u8]),
) -> usize {
    let n = bytes.len();
    let mut errors = 0usize;
    // Every unit that reaches the decoder maps to exactly one BMP character
    // (the excluded Big5 areas hold the only exceptions), so UTF-16 output
    // lines up with the units one to one.
    let mut wide = [0u16; RUN_CAP * 2 + 8];
    let mut lens = [0u8; RUN_CAP];

    let mut i = 0;
    while i < n {
        let b = bytes[i];
        if b < 0x80 {
            emit(char::from(b), &bytes[i..i + 1]);
            i += 1;
            continue;
        }
        let mut len = unit_len(cand, bytes, i);
        if len == 0 {
            errors += 1;
            emit(REPLACEMENT, &bytes[i..i + 1]);
            if stop_on_error {
                return errors;
            }
            i += 1;
            continue;
        }
        if excluded(cand, &bytes[i..i + len]) {
            errors += 1;
            reject(&bytes[i..i + len], emit);
            if stop_on_error {
                return errors;
            }
            i += len;
            continue;
        }

        // A run of units to look up in one go.
        let start = i;
        let mut units = 0;
        loop {
            lens[units] = len as u8;
            units += 1;
            i += len;
            if units == RUN_CAP || i >= n || bytes[i] < 0x80 {
                break;
            }
            len = unit_len(cand, bytes, i);
            if len == 0 || excluded(cand, &bytes[i..i + len]) {
                break;
            }
        }
        let run = &bytes[start..i];
        let (mut pos, mut k) = (0usize, 0usize);
        while k < units {
            let mut decoder = cand.codec().new_decoder_without_bom_handling();
            let (result, _, written) =
                decoder.decode_to_utf16_without_replacement(&run[pos..], &mut wide, true);
            let decoded = written.min(units - k);
            for &w in &wide[..decoded] {
                let unit = &run[pos..pos + usize::from(lens[k])];
                pos += unit.len();
                k += 1;
                match acceptable(cand, w) {
                    Some(c) => emit(c, unit),
                    None => {
                        errors += 1;
                        reject(unit, emit);
                        if stop_on_error {
                            return errors;
                        }
                    }
                }
            }
            // The decoder stopped at a unit it has no mapping for. (`decoded
            // == 0` without an error cannot happen; rejecting then as well
            // guarantees progress.)
            let stuck = decoded == 0 || matches!(result, DecoderResult::Malformed(..));
            if k < units && stuck {
                let unit = &run[pos..pos + usize::from(lens[k])];
                pos += unit.len();
                k += 1;
                errors += 1;
                reject(unit, emit);
                if stop_on_error {
                    return errors;
                }
            }
        }
    }
    errors
}

fn decode_legacy(bytes: &[u8], cand: Cand) -> String {
    let mut out = String::with_capacity(bytes.len() + bytes.len() / 2);
    walk_legacy(bytes, cand, false, &mut |c, _| out.push(c));
    out
}

// ---------------------------------------------------------------------------
// Detection heuristics
// ---------------------------------------------------------------------------

/// Frequency flags (`cjk_freq::SIMPLIFIED` / `TRADITIONAL`) of a character.
fn freq_flags(c: char) -> u8 {
    let Ok(cp) = u16::try_from(u32::from(c)) else {
        return 0;
    };
    if !(0x4E00..=0x9FFF).contains(&cp) {
        return 0;
    }
    match cjk_freq::CJK_FREQ.binary_search_by_key(&cp, |&(cp, _)| cp) {
        Ok(at) => cjk_freq::CJK_FREQ[at].1,
        Err(_) => 0,
    }
}

fn is_ideograph(c: char) -> bool {
    matches!(c, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' | '\u{F900}'..='\u{FAFF}')
}

fn is_kana(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{3096}' | '\u{30A1}'..='\u{30FA}')
}

/// Small / archaic kana that real Japanese text rarely contains but random
/// GBK row-4/5 or Big5 decodes often produce.
fn is_rare_kana(c: char) -> bool {
    matches!(
        c,
        '\u{3041}'
            | '\u{3043}'
            | '\u{3045}'
            | '\u{3047}'
            | '\u{3049}'
            | '\u{308E}'
            | '\u{3090}'
            | '\u{3091}'
            | '\u{3094}'
            | '\u{3095}'
            | '\u{3096}'
            | '\u{30EE}'
            | '\u{30F0}'
            | '\u{30F1}'
            | '\u{30F5}'
            | '\u{30F6}'
    )
}

/// Punctuation and fullwidth forms that ordinary CJK text uses.
fn is_cjk_punct(c: char) -> bool {
    matches!(
        c,
        '\u{3000}'..='\u{3003}'
            | '\u{3005}'
            | '\u{3008}'..='\u{3011}'
            | '\u{3014}'
            | '\u{3015}'
            | '\u{301C}'..='\u{301F}'
            | '\u{30FB}'
            | '\u{30FC}'
            | '\u{FF01}'..='\u{FF5E}'
            | '\u{2014}'
            | '\u{2015}'
            | '\u{2018}'..='\u{201D}'
            | '\u{2025}'
            | '\u{2026}'
            | '\u{2027}'
            | '\u{00B7}'
    )
}

/// What a successful CJK re-decode of mojibake may contain: ideographs, kana,
/// CJK / fullwidth punctuation and the symbols song titles use (×, ★, ♪, →).
/// Halfwidth katakana, Greek, Cyrillic, box drawing, pinyin and bopomofo are
/// what wrong decodes produce, so they are not "clean".
fn is_clean_cjk(c: char) -> bool {
    c.is_ascii()
        || is_ideograph(c)
        || matches!(
            c,
            '\u{3000}'..='\u{30FF}'
                | '\u{A0}'..='\u{BF}'
                | '\u{D7}'
                | '\u{F7}'
                | '\u{2010}'..='\u{205E}'
                | '\u{2100}'..='\u{22FF}'
                | '\u{25A0}'..='\u{26FF}'
                | '\u{FF01}'..='\u{FF60}'
                | '\u{FFE0}'..='\u{FFE6}'
        )
}

/// Plausibility of one decoded character in a candidate encoding. Positive =
/// typical of real text in that encoding, negative = typical of mis-decoding.
/// Weights were tuned on a corpus of song titles / artists / lyrics lines.
fn score_unit(cand: Cand, c: char, unit: &[u8]) -> i32 {
    if c.is_ascii() {
        return 0;
    }
    let lead = unit[0];
    let trail = if unit.len() == 2 { unit[1] } else { 0 };
    match cand {
        Cand::Gbk => {
            if is_ideograph(c) {
                let base = if trail >= 0xA1 && (0xB0..=0xD7).contains(&lead) {
                    2 // GB2312 level 1
                } else if trail >= 0xA1 && (0xD8..=0xF7).contains(&lead) {
                    0 // GB2312 level 2
                } else {
                    -2 // GBK extension
                };
                let flags = freq_flags(c);
                if flags & cjk_freq::SIMPLIFIED != 0 {
                    base + 3
                } else if flags & cjk_freq::TRADITIONAL != 0 {
                    base + 1
                } else {
                    base
                }
            } else if is_kana(c) {
                // Japanese written by Chinese-locale software.
                if is_rare_kana(c) {
                    0
                } else {
                    4
                }
            } else if is_cjk_punct(c) {
                1
            } else if unit.len() == 1 {
                0 // the euro sign is neutral
            } else {
                -1
            }
        }
        Cand::Big5 => {
            if is_ideograph(c) {
                let code = u32::from(lead) << 8 | u32::from(trail);
                // Level 1 (frequent) vs level 2.
                let base = if (0xA440..=0xC67E).contains(&code) {
                    2
                } else {
                    0
                };
                if freq_flags(c) & cjk_freq::TRADITIONAL != 0 {
                    base + 3
                } else {
                    base
                }
            } else if is_cjk_punct(c) {
                1
            } else {
                -1
            }
        }
        Cand::Sjis => {
            if is_kana(c) {
                if is_rare_kana(c) {
                    2
                } else {
                    4
                }
            } else if c == '\u{30FC}' || c == '\u{3005}' {
                2 // prolonged sound mark, kanji repeat mark
            } else if ('\u{FF61}'..='\u{FF9F}').contains(&c) {
                -2 // halfwidth katakana: the typical misread of GBK / Big5
            } else if is_ideograph(c) {
                if matches!(lead, 0x87 | 0xED | 0xEE | 0xFA..=0xFF) {
                    -1 // NEC / IBM extensions
                } else {
                    // JIS level 1 vs level 2.
                    i32::from(lead <= 0x98) + i32::from(freq_flags(c) != 0)
                }
            } else if is_cjk_punct(c) {
                1
            } else {
                -1
            }
        }
    }
}

/// Big5 characters whose bytes are GBK hiragana / katakana (rows A4 / A5) or
/// the GBK prolonged sound mark (A960).
fn gbk_kana_shaped(unit: &[u8]) -> bool {
    match *unit {
        [0xA9, trail] => trail == 0x60,
        [0xA4, trail] => (0xA1..=0xF3).contains(&trail),
        [0xA5, trail] => (0xA1..=0xF6).contains(&trail),
        _ => false,
    }
}

struct CandResult {
    valid: bool,
    clean: bool,
    score: i32,
}

fn evaluate(bytes: &[u8], cand: Cand) -> CandResult {
    let mut score = 0i32;
    let mut clean = true;
    let mut kana_run = 0u32;
    let errors = walk_legacy(bytes, cand, true, &mut |c, unit| {
        let mut s = score_unit(cand, c, unit);
        // Japanese written in GBK reads as Big5 rows A4/A5, which hold many
        // frequent characters. Real Chinese rarely has three such in a row.
        if cand == Cand::Big5 {
            kana_run = if gbk_kana_shaped(unit) {
                kana_run + 1
            } else {
                0
            };
            if kana_run >= 3 {
                s = -1;
            }
        }
        score = score.saturating_add(s);
        if !is_clean_cjk(c) {
            clean = false;
        }
    });
    CandResult {
        valid: errors == 0,
        clean,
        score,
    }
}

/// How a byte reads as Latin-1 / Windows-1252. The order matters: the scorer
/// compares with `>=`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum L1 {
    Ascii,
    AsciiLetter,
    Letter,
    Punct,
    Symbol,
    Invalid,
}

fn latin1_class(b: u8, cp1252: bool) -> L1 {
    match b {
        _ if b.is_ascii_alphabetic() => L1::AsciiLetter,
        0x00..=0x7F => L1::Ascii,
        0x80..=0x9F if !cp1252 => L1::Invalid,
        // Undefined in CP1252.
        0x81 | 0x8D | 0x8F | 0x90 | 0x9D => L1::Invalid,
        // Š Œ Ž š œ ž Ÿ
        0x8A | 0x8C | 0x8E | 0x9A | 0x9C | 0x9E | 0x9F => L1::Letter,
        // Quotes, dashes, …, ™
        0x82 | 0x84 | 0x85 | 0x8B | 0x91..=0x94 | 0x96 | 0x97 | 0x99 | 0x9B => L1::Punct,
        // € ƒ † ‡ ˆ ‰ • ˜
        0x80..=0x9F => L1::Symbol,
        0xD7 | 0xF7 => L1::Symbol,
        0xC0..=0xFF => L1::Letter,
        // ¡ © ª « ® ° ² ³ ´ µ · º » ¿ and the no-break space
        0xA0
        | 0xA1
        | 0xA9
        | 0xAA
        | 0xAB
        | 0xAE
        | 0xB0
        | 0xB2..=0xB5
        | 0xB7
        | 0xBA
        | 0xBB
        | 0xBF => L1::Punct,
        // ¢ £ ¤ ¥ ¦ § ¨ ¬ ¯ ± ¶ ¸ ¹ ¼ ½ ¾ and the soft hyphen
        0xA0..=0xBF => L1::Symbol,
    }
}

/// Western-text plausibility of `bytes` read as Latin-1.
///
/// In Western text the high bytes are accented letters next to ASCII letters
/// ("Señorita", "Grüße") and a few punctuation marks; mojibake clusters high
/// bytes ("ÖÐÎÄ") or wedges symbols against letters ("¤Q¦~"). With `cp1252 =
/// false` (ISO-8859-1, what tag libraries produce) bytes 0x80-0x9F are C1
/// controls and rule the text out; with `cp1252 = true` they are Windows-1252
/// characters.
///
/// Returns `None` if implausible, otherwise 3 per piece of Western evidence
/// (accented letter next to an ASCII letter, apostrophe-like mark between
/// letters, "°C").
fn latin1_score(bytes: &[u8], cp1252: bool) -> Option<i32> {
    let (mut good, mut bad) = (0i32, 0i32);
    let mut prev = L1::Ascii;
    let mut cur = bytes
        .first()
        .map_or(L1::Ascii, |&b| latin1_class(b, cp1252));
    for (i, &b) in bytes.iter().enumerate() {
        let next_byte = bytes.get(i + 1).copied();
        let next = next_byte.map_or(L1::Ascii, |b| latin1_class(b, cp1252));
        match cur {
            L1::Invalid => return None,
            L1::Letter => {
                if prev == L1::AsciiLetter || next == L1::AsciiLetter {
                    good += 1;
                } else if prev >= L1::Letter || next >= L1::Letter {
                    bad += 1;
                }
            }
            L1::Punct => {
                if prev >= L1::Punct || next >= L1::Punct {
                    bad += 1;
                } else if prev == L1::AsciiLetter
                    && next == L1::AsciiLetter
                    && (b == 0xB4 || b == 0xB7 || (cp1252 && b == 0x92))
                {
                    good += 1; // "Rock´n´Roll", "col·lecció", "Don’t"
                } else if b == 0xB0 && matches!(next_byte, Some(b'C' | b'F')) {
                    good += 1; // "40°C"
                }
            }
            L1::Symbol => {
                if prev >= L1::AsciiLetter || next >= L1::AsciiLetter {
                    bad += 1;
                }
            }
            L1::Ascii | L1::AsciiLetter => {}
        }
        prev = cur;
        cur = next;
    }
    if bad != 0 && good < bad.saturating_mul(3) {
        return None;
    }
    Some(good.saturating_mul(3))
}

/// A CJK reading must beat a plausible Latin-1 reading by this margin: one
/// frequent character alone (score 5) does not outweigh "accented letter next
/// to an ASCII letter" (3) plus doubt.
const CJK_MARGIN: i32 = 3;

fn detect_with(bytes: &[u8], prefs: Prefs) -> Encoding {
    if bytes.starts_with(UTF8_BOM) {
        return Encoding::Utf8;
    }
    if bytes.starts_with(b"\xFF\xFE") {
        return Encoding::Utf16Le;
    }
    if bytes.starts_with(b"\xFE\xFF") {
        return Encoding::Utf16Be;
    }
    if bytes.contains(&0) {
        if let Some(encoding) = detect_bomless_utf16(bytes) {
            return encoding;
        }
    }
    if bytes.is_ascii() {
        return Encoding::Ascii;
    }
    if std::str::from_utf8(bytes).is_ok() {
        return Encoding::Utf8;
    }
    detect_legacy(bytes, prefs)
}

/// Encoding of non-UTF-8 bytes that contain at least one high byte.
fn detect_legacy(bytes: &[u8], prefs: Prefs) -> Encoding {
    let latin = latin1_score(bytes, true);
    if prefs.legacy == Some(Encoding::Latin1) && latin.is_some() {
        return Encoding::Latin1;
    }
    let mut best: Option<(Cand, i32)> = None;
    for cand in prefs.tie_order() {
        let r = evaluate(bytes, cand);
        if r.valid && best.is_none_or(|(_, score)| r.score > score) {
            best = Some((cand, r.score));
        }
    }
    match (best, latin) {
        (None, _) => Encoding::Latin1,
        (Some((_, score)), Some(latin)) if score <= latin + CJK_MARGIN => Encoding::Latin1,
        (Some((cand, _)), _) => cand.encoding(),
    }
}

fn repair_with(text: &str, prefs: Prefs) -> Cow<'_, str> {
    if text.is_ascii() {
        return Cow::Borrowed(text);
    }
    // Recover the original bytes; give up on anything that is not Latin-1.
    let mut raw = Vec::with_capacity(text.len());
    for c in text.chars() {
        match u8::try_from(u32::from(c)) {
            Ok(b) => raw.push(b),
            Err(_) => return Cow::Borrowed(text),
        }
    }

    // UTF-8 stored in a Latin-1 field is the other common case.
    let raw = match String::from_utf8(raw) {
        Ok(utf8) => return Cow::Owned(utf8),
        Err(e) => e.into_bytes(),
    };

    let latin = latin1_score(&raw, false);
    // C1 controls never occur in real text, so then any clean CJK reading
    // beats the Latin-1 one; otherwise the CJK reading must look typical.
    let has_c1 = raw.iter().any(|b| (0x80..0xA0).contains(b));
    let min_score = if has_c1 { i32::MIN } else { 1 };

    let mut best: Option<(Cand, i32)> = None;
    for cand in prefs.tie_order() {
        let r = evaluate(&raw, cand);
        if !r.valid || !r.clean || r.score < min_score {
            continue;
        }
        if best.is_none_or(|(_, score)| r.score > score) {
            best = Some((cand, r.score));
        }
    }
    match (best, latin) {
        (None, _) => Cow::Borrowed(text),
        (Some((_, score)), Some(latin)) if score <= latin + CJK_MARGIN => Cow::Borrowed(text),
        (Some((cand, _)), _) => Cow::Owned(decode_legacy(&raw, cand)),
    }
}

// ---------------------------------------------------------------------------
// Case folding, search, trim
// ---------------------------------------------------------------------------

/// Halfwidth katakana U+FF66..=U+FF9D → hiragana (U+FF70 → prolonged sound mark).
#[rustfmt::skip]
const HALFWIDTH_KANA: [u16; 56] = [
    0x3092, 0x3041, 0x3043, 0x3045, 0x3047, 0x3049, 0x3083, 0x3085, 0x3087, 0x3063, // FF66-FF6F
    0x30FC, 0x3042, 0x3044, 0x3046, 0x3048, 0x304A, 0x304B, 0x304D, 0x304F, 0x3051, // FF70-FF79
    0x3053, 0x3055, 0x3057, 0x3059, 0x305B, 0x305D, 0x305F, 0x3061, 0x3064, 0x3066, // FF7A-FF83
    0x3068, 0x306A, 0x306B, 0x306C, 0x306D, 0x306E, 0x306F, 0x3072, 0x3075, 0x3078, // FF84-FF8D
    0x307B, 0x307E, 0x307F, 0x3080, 0x3081, 0x3082, 0x3084, 0x3086, 0x3088, 0x3089, // FF8E-FF97
    0x308A, 0x308B, 0x308C, 0x308D, 0x308F, 0x3093,                                 // FF98-FF9D
];

/// Folds one character (see [`fold_case`]; voicing marks are handled there).
fn fold_char(ch: char) -> char {
    let c = u32::from(ch);
    let folded = match c {
        0x41..=0x5A => c + 32,
        0x00..=0x7F => return ch,
        // Latin-1
        0xC0..=0xDE if c != 0xD7 => c + 32,
        0xB5 => 0x3BC, // micro sign → mu
        0x80..=0xFF => return ch,
        // Latin Extended-A
        0x130 => 0x69,
        0x178 => 0xFF,
        0x17F => 0x73,
        0x100..=0x137 | 0x14A..=0x177 => c | 1,
        0x139..=0x148 | 0x179..=0x17E => c + (c & 1),
        // Greek
        0x391..=0x3AB if c != 0x3A2 => c + 32,
        0x386 => 0x3AC,
        0x388..=0x38A => c + 37,
        0x38C => 0x3CC,
        0x38E | 0x38F => c + 63,
        0x3C2 => 0x3C3, // final sigma
        // Cyrillic + supplement
        0x400..=0x40F => c + 80,
        0x410..=0x42F => c + 32,
        0x460..=0x481 | 0x48A..=0x4BF | 0x4D0..=0x52F => c | 1,
        0x4C0 => 0x4CF,
        0x4C1..=0x4CE => c + (c & 1),
        // Ideographic space, katakana → hiragana
        0x3000 => 0x20,
        0x30A1..=0x30F6 | 0x30FD | 0x30FE => c - 0x60,
        // Fullwidth ASCII, halfwidth katakana
        0xFF21..=0xFF3A => c - 0xFEE0 + 32,
        0xFF01..=0xFF5E => c - 0xFEE0,
        0xFF66..=0xFF9D => u32::from(HALFWIDTH_KANA[(c - 0xFF66) as usize]),
        _ => return ch,
    };
    char::from_u32(folded).unwrap_or(ch)
}

/// The hiragana `base` with a voiced (or semi-voiced) sound mark, if it takes
/// one: か..ぢ (odd steps), つ..ど, は..ほ (steps of 3), う.
fn apply_voicing(base: char, semi: bool) -> Option<char> {
    let b = u32::from(base);
    let ha_row = (0x306F..=0x307B).contains(&b) && (b - 0x306F) % 3 == 0;
    let voiced = if semi {
        if !ha_row {
            return None;
        }
        b + 2
    } else if (0x304B..=0x3061).contains(&b) && b & 1 == 1
        || matches!(b, 0x3064 | 0x3066 | 0x3068)
        || ha_row
    {
        b + 1
    } else if b == 0x3046 {
        0x3094
    } else {
        return None;
    };
    char::from_u32(voiced)
}

/// Simple Unicode case folding for search.
///
/// Lower-cases ASCII, Latin-1, Latin Extended-A, Greek and Cyrillic; maps
/// fullwidth ASCII (U+FF01..=U+FF5E) to ASCII and the ideographic space to a
/// space; folds katakana, including halfwidth forms, to hiragana so that
/// "サクラ" matches "さくら". Halfwidth and combining voicing marks merge
/// into the preceding kana ("ｶﾞ" and "か\u{3099}" both fold to "が").
pub fn fold_case(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = '\0'; // last character written, for voicing marks
    for c in text.chars() {
        if c.is_ascii() {
            last = c.to_ascii_lowercase();
            out.push(last);
            continue;
        }
        if matches!(c, '\u{FF9E}' | '\u{FF9F}' | '\u{3099}' | '\u{309A}') {
            let semi = matches!(c, '\u{FF9F}' | '\u{309A}');
            if let Some(voiced) = apply_voicing(last, semi) {
                out.pop();
                out.push(voiced);
                last = voiced;
                continue;
            }
        }
        last = fold_char(c);
        out.push(last);
    }
    out
}

/// Substring search on strings already folded with [`fold_case`]. An empty
/// needle matches everything.
pub fn contains_folded(folded_haystack: &str, folded_needle: &str) -> bool {
    folded_haystack.contains(folded_needle)
}

/// Strips leading and trailing ASCII whitespace, NUL, no-break space
/// (U+00A0), ideographic space (U+3000) and the BOM (U+FEFF).
pub fn trim(text: &str) -> &str {
    text.trim_matches(|c: char| {
        matches!(
            c,
            ' ' | '\t'..='\r' | '\0' | '\u{A0}' | '\u{3000}' | '\u{FEFF}'
        )
    })
}

// ---------------------------------------------------------------------------
// Natural sort, time format
// ---------------------------------------------------------------------------

/// Consumes a run of (possibly fullwidth) digits from `it`. Returns an
/// iterator at the first significant digit and the number of significant
/// digits (leading zeros do not count).
fn scan_digits<'a>(it: &mut std::str::Chars<'a>) -> (std::str::Chars<'a>, usize) {
    let mut significant = it.clone();
    let mut count = 0usize;
    loop {
        let mut next = it.clone();
        match next.next().map(fold_char) {
            Some(c) if c.is_ascii_digit() => {
                if count == 0 && c == '0' {
                    significant = next.clone();
                } else {
                    count += 1;
                }
                *it = next;
            }
            _ => return (significant, count),
        }
    }
}

/// Appends bytes whose plain comparison orders like [`natural_compare`].
///
/// A run of digits becomes `'0'`, its count of significant digits (one byte),
/// then those digits: `'0'` keeps the run's order relative to non-digits,
/// equally long numbers compare digit by digit, and leading zeros vanish
/// (`"01"` == `"1"`). A Chinese character becomes its syllable, `1` (so that
/// 西安 "xi an" is before 先 "xian"), then its rank, which knows the tone.
pub fn push_natural_key(out: &mut Vec<u8>, s: &str) {
    if s.is_ascii() {
        push_folded_key(out, s); // (lower-cased there)
    } else {
        push_folded_key(out, &fold_case(s));
    }
}

fn push_folded_key(out: &mut Vec<u8>, folded: &str) {
    let b = folded.as_bytes();
    out.reserve(b.len() + 4);
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'0'..=b'9' => {
                let mut j = i;
                while j < b.len() && b[j] == b'0' {
                    j += 1;
                }
                let mut k = j;
                while k < b.len() && b[k].is_ascii_digit() {
                    k += 1;
                }
                out.push(b'0');
                out.push(u8::try_from(k - j).unwrap_or(u8::MAX));
                out.extend_from_slice(&b[j..k]);
                i = k;
            }
            // Three bytes: U+4000 to U+9FFF.
            0xE4..=0xE9 => {
                let c = folded[i..].chars().next();
                match c.and_then(crate::pinyin::reading) {
                    Some((syllable, rank)) => {
                        out.extend_from_slice(syllable.as_bytes());
                        out.push(1);
                        out.extend_from_slice(&rank.to_be_bytes());
                    }
                    None => out.extend_from_slice(&b[i..i + 3]),
                }
                i += 3;
            }
            c => {
                out.push(c.to_ascii_lowercase());
                i += 1;
            }
        }
    }
}

/// The key of [`push_natural_key`].
pub fn natural_key(s: &str) -> Vec<u8> {
    let mut k = Vec::new();
    push_natural_key(&mut k, s);
    k
}

/// Case-insensitive, digit-aware comparison: `"Track 2" < "Track 10"`.
///
/// Characters are compared after the per-character folding of [`fold_case`]
/// (so fullwidth digits count as digits), runs of digits compare as numbers of
/// any length with leading zeros ignored (`"01" == "1"`), Chinese characters
/// compare as their pinyin (林 is between "Lily" and "Lion"), and everything
/// else compares by code point. `Equal` therefore means "same when folded", not
/// "identical": add a byte-order tie-break where a total order is needed.
pub fn natural_compare(a: &str, b: &str) -> Ordering {
    let (mut ia, mut ib) = (a.chars(), b.chars());
    loop {
        let (mut ja, mut jb) = (ia.clone(), ib.clone());
        let (ca, cb) = match (ja.next(), jb.next()) {
            (Some(ca), Some(cb)) => (fold_char(ca), fold_char(cb)),
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (None, None) => return Ordering::Equal,
        };
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let (sig_a, len_a) = scan_digits(&mut ia);
            let (sig_b, len_b) = scan_digits(&mut ib);
            if len_a != len_b {
                return len_a.cmp(&len_b);
            }
            let digits_a = sig_a.take(len_a).map(fold_char);
            let digits_b = sig_b.take(len_b).map(fold_char);
            match digits_a.cmp(digits_b) {
                Ordering::Equal => continue,
                unequal => return unequal,
            }
        }
        if ca != cb {
            let han = |c| ('\u{4E00}'..='\u{9FFF}').contains(&c);
            if han(ca) || han(cb) {
                // (Both are at the same place of the text: the rest decides.)
                return natural_key(ia.as_str()).cmp(&natural_key(ib.as_str()));
            }
            return ca.cmp(&cb);
        }
        ia = ja;
        ib = jb;
    }
}

/// Formats a duration: 75.4 → `"1:15"`, 3725 → `"1:02:05"`. Negative, NaN and
/// infinite values give `"0:00"`.
pub fn format_time(seconds: f64) -> String {
    if seconds.is_nan() || seconds < 0.0 || seconds.is_infinite() {
        return "0:00".to_owned();
    }
    // Clamp to something printable; nobody has a 100-year-long track.
    let total = if seconds >= 3.0e9 {
        3_000_000_000u64
    } else {
        seconds.floor() as u64
    };
    let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}
