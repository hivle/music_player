#pragma once
// Text utilities: UTF-8 / UTF-16 conversion, legacy CJK encoding detection and
// decoding, case folding for search, natural sort, time formatting.
//
// All strings in WinPlayer are UTF-8 std::string. Convert to UTF-16 only at the
// Win32 boundary with widen()/narrow().

#include <string>
#include <string_view>

namespace wp::text {

enum class Encoding {
    Unknown,
    Ascii,
    Utf8,
    Utf16LE,
    Utf16BE,
    Gbk,       // CP936 (superset of GB2312) — Simplified Chinese
    Big5,      // CP950 — Traditional Chinese
    ShiftJis,  // CP932 — Japanese
    Latin1,    // CP1252/ISO-8859-1 fallback
};

const char* encoding_name(Encoding e);

bool is_ascii(std::string_view s);
bool is_valid_utf8(std::string_view s);

// Preferred legacy code page when bytes are not valid UTF-8 and the heuristics
// can't decide. Encoding::Unknown (default) = automatic (heuristic, then the
// system ANSI code page on Windows, then GBK).
void set_legacy_preference(Encoding e);
Encoding legacy_preference();

// Detect the encoding of a byte buffer: BOM → UTF-16/UTF-8; valid UTF-8 → Utf8
// (or Ascii); otherwise score GBK / Big5 / Shift-JIS (strict decodability +
// byte-range / kana heuristics) and fall back to Latin1.
Encoding detect(std::string_view bytes);

// Decode `bytes` in `enc` to UTF-8. Invalid sequences become U+FFFD. A BOM, if
// present, is removed.
std::string to_utf8(std::string_view bytes, Encoding enc);

// detect() + to_utf8().
std::string decode_auto(std::string_view bytes, Encoding* detected = nullptr);

// Tag libraries decode legacy CJK tags (ID3v1, ID3v2 ISO-8859-1 frames written
// by old Chinese software) as Latin-1, producing mojibake like "ÖÜ½ÜÂ×". Given
// such a UTF-8 string: if every code point is <= U+00FF and the underlying
// bytes form valid text in a CJK legacy encoding (and are not plausible
// Latin-1 text, e.g. "Beyoncé"), return the re-decoded UTF-8; otherwise
// return the input unchanged.
std::string repair_latin1_mojibake(std::string_view utf8);

// UTF-8 <-> wide (UTF-16 where wchar_t is 16-bit, UTF-32 on Linux).
std::wstring widen(std::string_view utf8);
std::string narrow(std::wstring_view w);
std::u32string to_u32(std::string_view utf8);
std::string from_u32(std::u32string_view s);

// Simple Unicode case folding for search: ASCII, Latin-1, Latin Extended-A,
// Greek, Cyrillic, and fullwidth ASCII (U+FF01–U+FF5E → ASCII). Also folds
// katakana → hiragana so "サクラ" matches "さくら".
std::string fold_case(std::string_view utf8);
// Substring search on already-folded strings.
bool contains_folded(std::string_view folded_haystack, std::string_view folded_needle);

std::string trim(std::string_view s);

// Case-insensitive, digit-aware comparison ("Track 2" < "Track 10"). <0, 0, >0.
int natural_compare(std::string_view a, std::string_view b);

// 75.4 → "1:15", 3725 → "1:02:05". Negative / NaN → "0:00".
std::string format_time(double seconds);

}  // namespace wp::text
