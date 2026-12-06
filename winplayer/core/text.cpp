#include "text.h"

#include <algorithm>
#include <atomic>
#include <climits>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <iterator>

#ifdef _WIN32
#include <windows.h>
#else
#include <iconv.h>
#endif

namespace wp::text {
namespace {

using u8 = unsigned char;
constexpr char32_t kReplacement = 0xFFFD;

inline const u8* bytes_of(std::string_view s) { return reinterpret_cast<const u8*>(s.data()); }

// ---------------------------------------------------------------------------
// UTF-8 primitives
// ---------------------------------------------------------------------------

void append_utf8(std::string& out, char32_t c) {
    if (c < 0x80) {
        out.push_back(char(c));
        return;
    }
    if ((c >= 0xD800 && c <= 0xDFFF) || c > 0x10FFFF) c = kReplacement;
    char buf[4];
    size_t n;
    if (c < 0x800) {
        buf[0] = char(0xC0 | (c >> 6));
        buf[1] = char(0x80 | (c & 0x3F));
        n = 2;
    } else if (c < 0x10000) {
        buf[0] = char(0xE0 | (c >> 12));
        buf[1] = char(0x80 | ((c >> 6) & 0x3F));
        buf[2] = char(0x80 | (c & 0x3F));
        n = 3;
    } else {
        buf[0] = char(0xF0 | (c >> 18));
        buf[1] = char(0x80 | ((c >> 12) & 0x3F));
        buf[2] = char(0x80 | ((c >> 6) & 0x3F));
        buf[3] = char(0x80 | (c & 0x3F));
        n = 4;
    }
    out.append(buf, n);
}

// Decodes the code point at s[i] into cp and advances i. An ill-formed
// sequence gives cp = U+FFFD and returns false, consuming one maximal subpart
// (Unicode 15 §3.9, same as WHATWG / ICU).
bool decode_cp(const u8* s, size_t n, size_t& i, char32_t& cp) {
    const u8 b0 = s[i];
    if (b0 < 0x80) {
        ++i;
        cp = b0;
        return true;
    }
    int need;
    char32_t c;
    u8 lo = 0x80, hi = 0xBF;
    if (b0 >= 0xC2 && b0 <= 0xDF) {
        need = 1;
        c = b0 & 0x1F;
    } else if (b0 >= 0xE0 && b0 <= 0xEF) {
        need = 2;
        c = b0 & 0x0F;
        if (b0 == 0xE0) lo = 0xA0;        // overlong
        else if (b0 == 0xED) hi = 0x9F;   // surrogates
    } else if (b0 >= 0xF0 && b0 <= 0xF4) {
        need = 3;
        c = b0 & 0x07;
        if (b0 == 0xF0) lo = 0x90;        // overlong
        else if (b0 == 0xF4) hi = 0x8F;   // > U+10FFFF
    } else {
        ++i;
        cp = kReplacement;
        return false;
    }
    size_t j = i + 1;
    for (int k = 0; k < need; ++k, ++j) {
        if (j >= n || s[j] < lo || s[j] > hi) {
            i = j;
            cp = kReplacement;
            return false;
        }
        c = (c << 6) | (s[j] & 0x3F);
        lo = 0x80;
        hi = 0xBF;
    }
    i = j;
    cp = c;
    return true;
}

inline char32_t next_cp(const u8* s, size_t n, size_t& i) {
    char32_t c;
    decode_cp(s, n, i, c);
    return c;
}

// Length of the run of ASCII bytes starting at s[i] (word-at-a-time).
size_t ascii_run(const u8* s, size_t n, size_t i) {
    const size_t start = i;
    while (i + 8 <= n) {
        uint64_t w;
        std::memcpy(&w, s + i, 8);
        if (w & 0x8080808080808080ull) break;
        i += 8;
    }
    while (i < n && s[i] < 0x80) ++i;
    return i - start;
}

// Copies `in` to `out` replacing ill-formed UTF-8 with U+FFFD.
void sanitize_utf8(std::string_view in, std::string& out) {
    const u8* s = bytes_of(in);
    const size_t n = in.size();
    out.reserve(out.size() + n);
    size_t i = 0;
    while (i < n) {
        const size_t a = ascii_run(s, n, i);
        if (a) {
            out.append(in.data() + i, a);
            i += a;
            if (i >= n) break;
        }
        const size_t start = i;
        char32_t c;
        if (decode_cp(s, n, i, c)) out.append(in.data() + start, i - start);
        else append_utf8(out, kReplacement);
    }
}

// ---------------------------------------------------------------------------
// Windows-1252 (Encoding::Latin1). Done by table on every platform so results
// are identical; the five bytes undefined in CP1252 map to the C1 controls,
// exactly as MultiByteToWideChar(1252) does.
// ---------------------------------------------------------------------------

constexpr char16_t kCp1252High[32] = {
    0x20AC, 0x0081, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021,
    0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x008D, 0x017D, 0x008F,
    0x0090, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014,
    0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x009D, 0x017E, 0x0178,
};

void decode_cp1252(std::string_view in, std::string& out) {
    out.reserve(out.size() + in.size() + in.size() / 2);
    for (const u8 b : in) {
        if (b < 0x80) out.push_back(char(b));
        else if (b < 0xA0) append_utf8(out, kCp1252High[b - 0x80]);
        else append_utf8(out, b);
    }
}

// ---------------------------------------------------------------------------
// UTF-16
// ---------------------------------------------------------------------------

// Decodes UTF-16 (le = little endian) into `out` (if non-null). Unpaired
// surrogates and a trailing odd byte become U+FFFD. Returns the error count.
size_t decode_utf16(std::string_view in, bool le, std::string* out) {
    const u8* s = bytes_of(in);
    const size_t n = in.size();
    size_t errors = 0;
    auto unit = [&](size_t i) -> char32_t { return le ? char32_t(s[i] | (s[i + 1] << 8)) : char32_t((s[i] << 8) | s[i + 1]); };
    size_t i = 0;
    while (i + 1 < n) {
        char32_t c = unit(i);
        i += 2;
        if (c >= 0xD800 && c <= 0xDBFF) {
            if (i + 1 < n) {
                const char32_t lo = unit(i);
                if (lo >= 0xDC00 && lo <= 0xDFFF) {
                    c = 0x10000 + ((c - 0xD800) << 10) + (lo - 0xDC00);
                    i += 2;
                } else {
                    c = kReplacement;
                    ++errors;
                }
            } else {
                c = kReplacement;
                ++errors;
            }
        } else if (c >= 0xDC00 && c <= 0xDFFF) {
            c = kReplacement;
            ++errors;
        }
        if (out) append_utf8(*out, c);
    }
    if (i < n) {
        ++errors;
        if (out) append_utf8(*out, kReplacement);
    }
    return errors;
}

// ---------------------------------------------------------------------------
// Legacy double-byte code pages (GBK / Big5 / Shift-JIS)
//
// The byte structure (which bytes are lead, trail or single) is parsed here so
// that unit boundaries and error recovery are identical on every platform; the
// system converter (iconv / MultiByteToWideChar) only maps complete,
// structurally valid characters. A character the converter rejects, or maps to
// a C1 control or the Private Use Area (user-defined / vendor areas), counts as
// invalid and becomes U+FFFD; if its trail byte is ASCII, that byte is then
// decoded as ASCII (WHATWG behaviour), so "[00:12]" survives corruption.
// ---------------------------------------------------------------------------

enum Cand { kGbk = 0, kBig5 = 1, kSjis = 2, kNumCand = 3 };

constexpr Encoding kCandEncoding[kNumCand] = {Encoding::Gbk, Encoding::Big5, Encoding::ShiftJis};

int cand_of(Encoding e) {
    switch (e) {
    case Encoding::Gbk: return kGbk;
    case Encoding::Big5: return kBig5;
    case Encoding::ShiftJis: return kSjis;
    default: return -1;
    }
}

// Length (1 or 2) of the non-ASCII unit at s[i], or 0 if s[i] cannot start one.
size_t unit_len(int cand, const u8* s, size_t n, size_t i) {
    const u8 b = s[i];
    const u8 t = i + 1 < n ? s[i + 1] : 0;
    switch (cand) {
    case kGbk:
        if (b == 0x80) return 1;  // euro sign
        if (b == 0xFF) return 0;
        return (t >= 0x40 && t <= 0xFE && t != 0x7F) ? 2 : 0;
    case kBig5:
        if (b < 0x81 || b == 0xFF) return 0;
        return ((t >= 0x40 && t <= 0x7E) || (t >= 0xA1 && t <= 0xFE)) ? 2 : 0;
    default:  // Shift-JIS (CP932)
        if (b >= 0xA1 && b <= 0xDF) return 1;  // halfwidth katakana
        if ((b >= 0x81 && b <= 0x9F) || (b >= 0xE0 && b <= 0xFC))
            return ((t >= 0x40 && t <= 0x7E) || (t >= 0x80 && t <= 0xFC)) ? 2 : 0;
        return 0;
    }
}

bool acceptable(int cand, char32_t c, const u8* unit, size_t len) {
    if (c >= 0x80 && c <= 0x9F) return false;
    if (c >= 0xE000 && c <= 0xF8FF) return false;
    if ((c >= 0xD800 && c <= 0xDFFF) || c > 0x10FFFF || c == kReplacement) return false;
    // CP950 C6A1-C8FE: ETEN extensions that Windows treats as user-defined;
    // rejected explicitly so platform tables cannot disagree.
    if (cand == kBig5 && len == 2 && ((unit[0] == 0xC6 && unit[1] >= 0xA1) || unit[0] == 0xC7 || unit[0] == 0xC8))
        return false;
    return true;
}

constexpr size_t kRunCap = 128;  // max units converted per system call

#ifdef _WIN32

int convert_run(int cand, const u8* p, size_t len, char32_t* out, size_t cap) {
    static constexpr UINT kCodePage[kNumCand] = {936, 950, 932};
    wchar_t w[kRunCap * 2];
    const int r = MultiByteToWideChar(kCodePage[cand], MB_ERR_INVALID_CHARS, reinterpret_cast<const char*>(p),
                                      int(len), w, int(std::size(w)));
    if (r <= 0 || size_t(r) > cap) return -1;
    for (int k = 0; k < r; ++k) out[k] = char32_t(uint16_t(w[k]));  // all mappings are BMP
    return r;
}

#else

// iconv descriptors are not thread-safe, so each thread keeps its own.
struct IconvCache {
    iconv_t cd[kNumCand];
    bool tried[kNumCand] = {};
    IconvCache() {
        for (auto& c : cd) c = iconv_t(-1);
    }
    ~IconvCache() {
        for (auto c : cd)
            if (c != iconv_t(-1)) iconv_close(c);
    }
    IconvCache(const IconvCache&) = delete;
    IconvCache& operator=(const IconvCache&) = delete;

    iconv_t get(int cand) {
        if (!tried[cand]) {
            tried[cand] = true;
            static const char* const kNames[kNumCand][2] = {{"CP936", "GBK"}, {"CP950", "BIG5"}, {"CP932", "SHIFT_JIS"}};
            for (const char* name : kNames[cand]) {
                cd[cand] = iconv_open("UTF-32LE", name);
                if (cd[cand] != iconv_t(-1)) break;
            }
        }
        return cd[cand];
    }
};

int convert_run(int cand, const u8* p, size_t len, char32_t* out, size_t cap) {
    thread_local IconvCache cache;
    iconv_t cd = cache.get(cand);
    if (cd == iconv_t(-1)) return -1;
    char buf[kRunCap * 4];
    char* in = const_cast<char*>(reinterpret_cast<const char*>(p));
    size_t in_left = len;
    char* o = buf;
    size_t o_left = std::min(sizeof buf, cap * 4);
    iconv(cd, nullptr, nullptr, nullptr, nullptr);
    if (iconv(cd, &in, &in_left, &o, &o_left) == size_t(-1) || in_left != 0) return -1;
    const size_t count = size_t(o - buf) / 4;
    for (size_t k = 0; k < count; ++k) {
        const u8* q = reinterpret_cast<const u8*>(buf) + k * 4;
        out[k] = char32_t(q[0]) | (char32_t(q[1]) << 8) | (char32_t(q[2]) << 16) | (char32_t(q[3]) << 24);
    }
    return int(count);
}

#endif

// Walks `in` as `cand`, calling emit(code_point, unit_ptr, unit_len) for every
// character (U+FFFD for invalid ones). Returns the number of invalid
// characters; with stop_on_error it returns at the first one.
template <class Emit>
size_t walk_legacy(std::string_view in, int cand, bool stop_on_error, Emit&& emit) {
    const u8* s = bytes_of(in);
    const size_t n = in.size();
    size_t errors = 0;
    char32_t cps[kRunCap];
    u8 lens[kRunCap];

    // A rejected unit: U+FFFD, then its trail byte as ASCII if it is one.
    auto reject = [&](const u8* u, size_t len) {
        ++errors;
        emit(kReplacement, u, len);
        if (len == 2 && u[1] < 0x80) emit(char32_t(u[1]), u + 1, 1);
    };

    size_t i = 0;
    while (i < n) {
        if (s[i] < 0x80) {
            emit(char32_t(s[i]), s + i, 1);
            ++i;
            continue;
        }
        const size_t start = i;
        size_t units = 0;
        size_t len = 0;
        while (i < n && s[i] >= 0x80 && units < kRunCap && (len = unit_len(cand, s, n, i)) != 0) {
            lens[units++] = u8(len);
            i += len;
        }
        if (units) {
            const int got = convert_run(cand, s + start, i - start, cps, kRunCap);
            size_t p = start;
            if (got == int(units)) {
                for (size_t k = 0; k < units; p += lens[k], ++k) {
                    if (acceptable(cand, cps[k], s + p, lens[k])) {
                        emit(cps[k], s + p, lens[k]);
                    } else {
                        reject(s + p, lens[k]);
                        if (stop_on_error) return errors;
                    }
                }
            } else {
                for (size_t k = 0; k < units; p += lens[k], ++k) {
                    char32_t c;
                    if (convert_run(cand, s + p, lens[k], &c, 1) == 1 && acceptable(cand, c, s + p, lens[k])) {
                        emit(c, s + p, lens[k]);
                    } else {
                        reject(s + p, lens[k]);
                        if (stop_on_error) return errors;
                    }
                }
            }
        }
        if (i < n && s[i] >= 0x80 && units < kRunCap && len == 0) {
            ++errors;
            emit(kReplacement, s + i, 1);
            if (stop_on_error) return errors;
            ++i;
        }
    }
    return errors;
}

// ---------------------------------------------------------------------------
// Detection heuristics
// ---------------------------------------------------------------------------

struct FreqEntry {
    uint16_t cp;
    uint8_t flags;  // 1 = common Simplified, 2 = common Traditional
};

constexpr FreqEntry kFreq[] = {
#include "text_cjk_freq.inc"
};

int freq_flags(char32_t c) {
    if (c < 0x4E00 || c > 0x9FFF) return 0;
    const auto it = std::lower_bound(std::begin(kFreq), std::end(kFreq), c,
                                     [](const FreqEntry& e, char32_t v) { return e.cp < v; });
    return (it != std::end(kFreq) && it->cp == c) ? it->flags : 0;
}

bool is_ideograph(char32_t c) {
    return (c >= 0x4E00 && c <= 0x9FFF) || (c >= 0x3400 && c <= 0x4DBF) || (c >= 0xF900 && c <= 0xFAFF);
}
bool is_kana(char32_t c) { return (c >= 0x3041 && c <= 0x3096) || (c >= 0x30A1 && c <= 0x30FA); }

// Small / archaic kana that real Japanese text rarely contains but random
// GBK row-4/5 or Big5 decodes often produce.
bool is_rare_kana(char32_t c) {
    switch (c) {
    case 0x3041: case 0x3043: case 0x3045: case 0x3047: case 0x3049: case 0x308E: case 0x3090: case 0x3091:
    case 0x3094: case 0x3095: case 0x3096: case 0x30EE: case 0x30F0: case 0x30F1: case 0x30F5: case 0x30F6:
        return true;
    default:
        return false;
    }
}

// Punctuation and fullwidth forms that ordinary CJK text uses.
bool is_cjk_punct(char32_t c) {
    return (c >= 0x3000 && c <= 0x3003) || c == 0x3005 || (c >= 0x3008 && c <= 0x3011) || c == 0x3014 ||
           c == 0x3015 || (c >= 0x301C && c <= 0x301F) || c == 0x30FB || c == 0x30FC || (c >= 0xFF01 && c <= 0xFF5E) ||
           c == 0x2014 || c == 0x2015 || (c >= 0x2018 && c <= 0x201D) || c == 0x2025 || c == 0x2026 || c == 0x2027 ||
           c == 0x00B7;
}

// What a successful CJK re-decode of mojibake may contain: ideographs, kana,
// CJK / fullwidth punctuation and the symbols song titles use (×, ★, ♪, →).
// Halfwidth katakana, Greek, Cyrillic, box drawing, pinyin and bopomofo are
// what wrong decodes produce, so they are not "clean".
bool is_clean_cjk(char32_t c) {
    return c < 0x80 || is_ideograph(c) || (c >= 0x3000 && c <= 0x30FF) || (c >= 0xA0 && c <= 0xBF) || c == 0xD7 ||
           c == 0xF7 || (c >= 0x2010 && c <= 0x205E) || (c >= 0x2100 && c <= 0x22FF) || (c >= 0x25A0 && c <= 0x26FF) ||
           (c >= 0xFF01 && c <= 0xFF60) || (c >= 0xFFE0 && c <= 0xFFE6);
}

// Plausibility of one decoded character in a candidate encoding. Positive =
// typical of real text in that encoding, negative = typical of mis-decoding.
// Weights were tuned on a corpus of song titles / artists / lyrics lines.
int score_unit(int cand, char32_t c, const u8* u, size_t len) {
    if (c < 0x80) return 0;
    const u8 lead = u[0];
    const u8 trail = len == 2 ? u[1] : 0;
    switch (cand) {
    case kGbk:
        if (is_ideograph(c)) {
            int s;
            if (trail >= 0xA1 && lead >= 0xB0 && lead <= 0xD7) s = 2;       // GB2312 level 1
            else if (trail >= 0xA1 && lead >= 0xD8 && lead <= 0xF7) s = 0;  // GB2312 level 2
            else s = -2;                                                    // GBK extension
            const int f = freq_flags(c);
            if (f & 1) s += 3;
            else if (f & 2) s += 1;
            return s;
        }
        if (is_kana(c)) return is_rare_kana(c) ? 0 : 4;  // Japanese written by Chinese-locale software
        if (is_cjk_punct(c)) return 1;
        return len == 1 ? 0 : -1;  // euro sign is neutral
    case kBig5:
        if (is_ideograph(c)) {
            const unsigned code = (unsigned(lead) << 8) | trail;
            int s = (code >= 0xA440 && code <= 0xC67E) ? 2 : 0;  // level 1 (frequent) vs level 2
            if (freq_flags(c) & 2) s += 3;
            return s;
        }
        if (is_cjk_punct(c)) return 1;
        return -1;
    default:  // Shift-JIS
        if (is_kana(c)) return is_rare_kana(c) ? 2 : 4;
        if (c == 0x30FC || c == 0x3005) return 2;  // prolonged sound mark, kanji repeat mark
        if (c >= 0xFF61 && c <= 0xFF9F) return -2;  // halfwidth katakana: typical misread of GBK/Big5
        if (is_ideograph(c)) {
            if (lead == 0x87 || lead == 0xED || lead == 0xEE || lead >= 0xFA) return -1;  // NEC / IBM extensions
            int s = lead <= 0x98 ? 1 : 0;  // JIS level 1 vs level 2
            if (freq_flags(c)) s += 1;
            return s;
        }
        if (is_cjk_punct(c)) return 1;
        return -1;
    }
}

struct CandResult {
    bool valid = false;
    bool clean = true;
    int score = 0;
};

// Big5 characters whose bytes are GBK hiragana / katakana (rows A4 / A5) or
// the GBK prolonged sound mark (A960).
bool gbk_kana_shaped(const u8* u, size_t len) {
    if (len != 2) return false;
    if (u[0] == 0xA9) return u[1] == 0x60;
    return u[1] >= 0xA1 && ((u[0] == 0xA4 && u[1] <= 0xF3) || (u[0] == 0xA5 && u[1] <= 0xF6));
}

CandResult evaluate(std::string_view bytes, int cand) {
    CandResult r;
    int kana_run = 0;
    const size_t errors = walk_legacy(bytes, cand, true, [&](char32_t c, const u8* u, size_t len) {
        int s = score_unit(cand, c, u, len);
        // Japanese written in GBK reads as Big5 rows A4/A5, which hold many
        // frequent characters. Real Chinese rarely has three such in a row.
        if (cand == kBig5) {
            kana_run = gbk_kana_shaped(u, len) ? kana_run + 1 : 0;
            if (kana_run >= 3) s = -1;
        }
        r.score += s;
        if (!is_clean_cjk(c)) r.clean = false;
    });
    r.valid = errors == 0;
    return r;
}

bool is_ascii_letter(u8 b) { return (b | 0x20) >= 'a' && (b | 0x20) <= 'z'; }

// Western-text plausibility of `bytes` read as Latin-1. In Western text the
// high bytes are accented letters next to ASCII letters ("Beyoncé", "Grüße")
// and a few punctuation marks; mojibake clusters high bytes ("ÖÜ½ÜÂ×") or
// wedges symbols against letters ("¤Q¦~"). With cp1252 = false (ISO-8859-1,
// what tag libraries produce) bytes 0x80-0x9F are C1 controls and rule the
// text out; with cp1252 = true they are Windows-1252 characters.
// Returns kImplausible, or 3 per piece of Western evidence (accented letter
// next to an ASCII letter, apostrophe-like mark between letters, "°C").
constexpr int kImplausible = -1000000;

enum class L1 : uint8_t { Ascii, AsciiLetter, Letter, Punct, Symbol, Invalid };

L1 latin1_class(u8 b, bool cp1252) {
    if (b < 0x80) return is_ascii_letter(b) ? L1::AsciiLetter : L1::Ascii;
    if (b < 0xA0) {
        if (!cp1252) return L1::Invalid;
        switch (b) {
        case 0x81: case 0x8D: case 0x8F: case 0x90: case 0x9D: return L1::Invalid;  // undefined in CP1252
        case 0x8A: case 0x8C: case 0x8E: case 0x9A: case 0x9C: case 0x9E: case 0x9F: return L1::Letter;  // Š Œ Ž š œ ž Ÿ
        case 0x82: case 0x84: case 0x85: case 0x8B: case 0x91: case 0x92: case 0x93: case 0x94:
        case 0x96: case 0x97: case 0x99: case 0x9B: return L1::Punct;  // quotes, dashes, …, ™
        default: return L1::Symbol;  // € ƒ † ‡ ˆ ‰ • ˜
        }
    }
    if (b >= 0xC0) return (b == 0xD7 || b == 0xF7) ? L1::Symbol : L1::Letter;
    switch (b) {
    case 0xA0: case 0xA1: case 0xA9: case 0xAA: case 0xAB: case 0xAE: case 0xB0: case 0xB2: case 0xB3:
    case 0xB4: case 0xB5: case 0xB7: case 0xBA: case 0xBB: case 0xBF: return L1::Punct;  // ¡©ª«®°²³´µ·º»¿
    default: return L1::Symbol;  // ¢£¤¥¦§¨¬¯±¶¸¹¼½¾ and soft hyphen
    }
}

int latin1_score(std::string_view bytes, bool cp1252) {
    const u8* s = bytes_of(bytes);
    const size_t n = bytes.size();
    int good = 0, bad = 0;
    L1 prev = L1::Ascii;
    L1 cur = n ? latin1_class(s[0], cp1252) : L1::Ascii;
    for (size_t i = 0; i < n; ++i) {
        const L1 next = i + 1 < n ? latin1_class(s[i + 1], cp1252) : L1::Ascii;
        switch (cur) {
        case L1::Invalid: return kImplausible;
        case L1::Letter:
            if (prev == L1::AsciiLetter || next == L1::AsciiLetter) ++good;
            else if (prev >= L1::Letter || next >= L1::Letter) ++bad;
            break;
        case L1::Punct: {
            const u8 b = s[i];
            if (prev >= L1::Punct || next >= L1::Punct) {
                ++bad;
            } else if (prev == L1::AsciiLetter && next == L1::AsciiLetter &&
                       (b == 0xB4 || b == 0xB7 || (cp1252 && b == 0x92))) {
                ++good;  // "Rock´n´Roll", "col·lecció", "Don’t"
            } else if (b == 0xB0 && i + 1 < n && (s[i + 1] == 'C' || s[i + 1] == 'F')) {
                ++good;  // "40°C"
            }
            break;
        }
        case L1::Symbol:
            if (prev >= L1::AsciiLetter || next >= L1::AsciiLetter) ++bad;
            break;
        default: break;
        }
        prev = cur;
        cur = next;
    }
    if (bad && good < 3 * bad) return kImplausible;
    return 3 * good;
}

// A CJK reading must beat a plausible Latin-1 reading by this margin: one
// frequent character alone (score 5) does not outweigh "accented letter next
// to an ASCII letter" (3) plus doubt.
constexpr int kCjkMargin = 3;

std::atomic<Encoding> g_legacy_pref{Encoding::Unknown};

// CJK candidates in the order used to break score ties.
size_t tie_order(Encoding* order) {
    size_t n = 0;
    auto add = [&](Encoding e) {
        if (e != Encoding::Gbk && e != Encoding::Big5 && e != Encoding::ShiftJis) return;
        for (size_t k = 0; k < n; ++k)
            if (order[k] == e) return;
        order[n++] = e;
    };
    add(legacy_preference());
#ifdef _WIN32
    switch (GetACP()) {
    case 936: add(Encoding::Gbk); break;
    case 950: add(Encoding::Big5); break;
    case 932: add(Encoding::ShiftJis); break;
    default: break;
    }
#endif
    add(Encoding::Gbk);
    add(Encoding::Big5);
    add(Encoding::ShiftJis);
    return n;
}

// Encoding of non-UTF-8 bytes that contain at least one high byte.
Encoding detect_legacy(std::string_view bytes) {
    const int latin = latin1_score(bytes, true);
    const Encoding pref = legacy_preference();
    if (pref == Encoding::Latin1 && latin != kImplausible) return Encoding::Latin1;

    Encoding order[4];
    const size_t n = tie_order(order);
    Encoding best = Encoding::Unknown;
    int best_score = 0;
    for (size_t k = 0; k < n; ++k) {
        const int cand = cand_of(order[k]);
        if (cand < 0) continue;
        const CandResult r = evaluate(bytes, cand);
        if (r.valid && (best == Encoding::Unknown || r.score > best_score)) {
            best = order[k];
            best_score = r.score;
        }
    }
    if (best == Encoding::Unknown) return Encoding::Latin1;
    if (latin != kImplausible && best_score <= latin + kCjkMargin) return Encoding::Latin1;
    return best;
}

std::string decode_legacy(std::string_view bytes, int cand) {
    std::string out;
    out.reserve(bytes.size() + bytes.size() / 2);
    walk_legacy(bytes, cand, false, [&](char32_t c, const u8*, size_t) { append_utf8(out, c); });
    return out;
}

bool has_utf8_bom(std::string_view b) { return b.size() >= 3 && b.compare(0, 3, "\xEF\xBB\xBF") == 0; }

// UTF-16 without a BOM: only recognised when NUL bytes sit consistently in the
// high-byte position of mostly-ASCII text.
Encoding detect_bomless_utf16(std::string_view bytes) {
    const size_t pairs = bytes.size() / 2;
    if (pairs < 2) return Encoding::Unknown;
    const u8* s = bytes_of(bytes);
    size_t z_even = 0, z_odd = 0;
    for (size_t i = 0; i < pairs * 2; i += 2) {
        z_even += s[i] == 0;
        z_odd += s[i + 1] == 0;
    }
    Encoding e = Encoding::Unknown;
    if (z_odd * 4 >= pairs && z_even == 0) e = Encoding::Utf16LE;
    else if (z_even * 4 >= pairs && z_odd == 0) e = Encoding::Utf16BE;
    if (e != Encoding::Unknown && decode_utf16(bytes, e == Encoding::Utf16LE, nullptr) != 0) e = Encoding::Unknown;
    return e;
}

// ---------------------------------------------------------------------------
// Case folding
// ---------------------------------------------------------------------------

// Halfwidth katakana U+FF66..U+FF9D → hiragana (U+FF70 → prolonged sound mark).
constexpr char16_t kHalfwidthKana[] = {
    0x3092, 0x3041, 0x3043, 0x3045, 0x3047, 0x3049, 0x3083, 0x3085, 0x3087, 0x3063,  // FF66-FF6F
    0x30FC, 0x3042, 0x3044, 0x3046, 0x3048, 0x304A, 0x304B, 0x304D, 0x304F, 0x3051,  // FF70-FF79
    0x3053, 0x3055, 0x3057, 0x3059, 0x305B, 0x305D, 0x305F, 0x3061, 0x3064, 0x3066,  // FF7A-FF83
    0x3068, 0x306A, 0x306B, 0x306C, 0x306D, 0x306E, 0x306F, 0x3072, 0x3075, 0x3078,  // FF84-FF8D
    0x307B, 0x307E, 0x307F, 0x3080, 0x3081, 0x3082, 0x3084, 0x3086, 0x3088, 0x3089,  // FF8E-FF97
    0x308A, 0x308B, 0x308C, 0x308D, 0x308F, 0x3093,                                  // FF98-FF9D
};

char32_t fold_cp(char32_t c) {
    if (c < 0x80) return (c >= 'A' && c <= 'Z') ? c + 32 : c;
    if (c < 0x100) {
        if (c >= 0xC0 && c <= 0xDE && c != 0xD7) return c + 32;
        if (c == 0xB5) return 0x3BC;  // micro sign → mu
        return c;
    }
    if (c < 0x180) {  // Latin Extended-A
        if (c == 0x130) return 'i';
        if (c == 0x178) return 0xFF;
        if (c == 0x17F) return 's';
        if (c <= 0x137 || (c >= 0x14A && c <= 0x177)) return c | 1;
        if ((c >= 0x139 && c <= 0x148) || (c >= 0x179 && c <= 0x17E)) return (c & 1) ? c + 1 : c;
        return c;
    }
    if (c >= 0x370 && c < 0x400) {  // Greek
        if (c >= 0x391 && c <= 0x3AB && c != 0x3A2) return c + 32;
        if (c == 0x386) return 0x3AC;
        if (c >= 0x388 && c <= 0x38A) return c + 37;
        if (c == 0x38C) return 0x3CC;
        if (c == 0x38E || c == 0x38F) return c + 63;
        if (c == 0x3C2) return 0x3C3;  // final sigma
        return c;
    }
    if (c >= 0x400 && c < 0x530) {  // Cyrillic + supplement
        if (c < 0x410) return c + 80;
        if (c <= 0x42F) return c + 32;
        if ((c >= 0x460 && c <= 0x481) || (c >= 0x48A && c <= 0x4BF) || (c >= 0x4D0 && c <= 0x52F)) return c | 1;
        if (c == 0x4C0) return 0x4CF;
        if (c >= 0x4C1 && c <= 0x4CE) return (c & 1) ? c + 1 : c;
        return c;
    }
    if (c >= 0x3000 && c <= 0x30FF) {
        if (c == 0x3000) return ' ';
        if ((c >= 0x30A1 && c <= 0x30F6) || c == 0x30FD || c == 0x30FE) return c - 0x60;  // katakana → hiragana
        return c;
    }
    if (c >= 0xFF01 && c <= 0xFF9D) {
        if (c <= 0xFF5E) {
            const char32_t a = c - 0xFEE0;
            return (a >= 'A' && a <= 'Z') ? a + 32 : a;
        }
        if (c >= 0xFF66) return kHalfwidthKana[c - 0xFF66];
    }
    return c;
}

// Hiragana that take a (semi-)voiced sound mark: か..ぢ (odd steps), つ..ど,
// は..ほ (steps of 3), う.
char32_t apply_voicing(char32_t base, bool semi) {
    const bool ha_row = base >= 0x306F && base <= 0x307B && (base - 0x306F) % 3 == 0;
    if (semi) return ha_row ? base + 2 : 0;
    if (base >= 0x304B && base <= 0x3061 && (base & 1)) return base + 1;
    if (base == 0x3064 || base == 0x3066 || base == 0x3068) return base + 1;
    if (ha_row) return base + 1;
    if (base == 0x3046) return 0x3094;
    return 0;
}

bool is_digit_cp(char32_t c) { return c >= '0' && c <= '9'; }

// Folded code point at a[i] (advancing i).
inline char32_t next_folded(const u8* s, size_t n, size_t& i) { return fold_cp(next_cp(s, n, i)); }

}  // namespace

// ===========================================================================
// Public API
// ===========================================================================

const char* encoding_name(Encoding e) {
    switch (e) {
    case Encoding::Ascii: return "ASCII";
    case Encoding::Utf8: return "UTF-8";
    case Encoding::Utf16LE: return "UTF-16LE";
    case Encoding::Utf16BE: return "UTF-16BE";
    case Encoding::Gbk: return "GBK";
    case Encoding::Big5: return "Big5";
    case Encoding::ShiftJis: return "Shift-JIS";
    case Encoding::Latin1: return "Windows-1252";
    case Encoding::Unknown: break;
    }
    return "Unknown";
}

bool is_ascii(std::string_view s) { return ascii_run(bytes_of(s), s.size(), 0) == s.size(); }

bool is_valid_utf8(std::string_view in) {
    const u8* s = bytes_of(in);
    const size_t n = in.size();
    size_t i = 0;
    while (i < n) {
        i += ascii_run(s, n, i);
        if (i >= n) break;
        char32_t c;
        if (!decode_cp(s, n, i, c)) return false;
    }
    return true;
}

void set_legacy_preference(Encoding e) { g_legacy_pref.store(e, std::memory_order_relaxed); }
Encoding legacy_preference() { return g_legacy_pref.load(std::memory_order_relaxed); }

Encoding detect(std::string_view bytes) {
    try {
        if (bytes.size() >= 2) {
            const u8 b0 = u8(bytes[0]), b1 = u8(bytes[1]);
            if (has_utf8_bom(bytes)) return Encoding::Utf8;
            if (b0 == 0xFF && b1 == 0xFE) return Encoding::Utf16LE;
            if (b0 == 0xFE && b1 == 0xFF) return Encoding::Utf16BE;
        }
        if (bytes.find('\0') != std::string_view::npos) {
            const Encoding e = detect_bomless_utf16(bytes);
            if (e != Encoding::Unknown) return e;
        }
        if (is_ascii(bytes)) return Encoding::Ascii;
        if (is_valid_utf8(bytes)) return Encoding::Utf8;
        return detect_legacy(bytes);
    } catch (...) {
        return Encoding::Latin1;
    }
}

std::string to_utf8(std::string_view bytes, Encoding enc) {
    std::string out;
    try {
        switch (enc) {
        case Encoding::Unknown:
            return decode_auto(bytes);
        case Encoding::Utf16LE:
        case Encoding::Utf16BE: {
            const bool le = enc == Encoding::Utf16LE;
            if (bytes.size() >= 2 && u8(bytes[0]) == (le ? 0xFF : 0xFE) && u8(bytes[1]) == (le ? 0xFE : 0xFF))
                bytes.remove_prefix(2);
            out.reserve(bytes.size() + bytes.size() / 2);
            decode_utf16(bytes, le, &out);
            return out;
        }
        default:
            break;
        }
        if (has_utf8_bom(bytes)) bytes.remove_prefix(3);
        switch (enc) {
        case Encoding::Gbk:
        case Encoding::Big5:
        case Encoding::ShiftJis:
            return decode_legacy(bytes, cand_of(enc));
        case Encoding::Latin1:
            decode_cp1252(bytes, out);
            return out;
        default:  // Ascii, Utf8
            sanitize_utf8(bytes, out);
            return out;
        }
    } catch (...) {
        return {};
    }
}

std::string decode_auto(std::string_view bytes, Encoding* detected) {
    const Encoding e = detect(bytes);
    if (detected) *detected = e;
    return to_utf8(bytes, e);
}

std::string repair_latin1_mojibake(std::string_view utf8) {
    try {
        if (is_ascii(utf8)) return std::string(utf8);
        // Recover the original bytes; give up on anything that is not Latin-1.
        std::string raw;
        raw.reserve(utf8.size());
        const u8* s = bytes_of(utf8);
        const size_t n = utf8.size();
        for (size_t i = 0; i < n;) {
            char32_t c;
            if (!decode_cp(s, n, i, c) || c > 0xFF) return std::string(utf8);
            raw.push_back(char(c));
        }

        // UTF-8 stored in a Latin-1 field ("å‘¨æ°ä¼¦") is the other common case.
        if (is_valid_utf8(raw)) return raw;

        const int latin = latin1_score(raw, false);
        // C1 controls never occur in real text, so then any clean CJK reading
        // beats the Latin-1 one; otherwise the CJK reading must look typical.
        const bool has_c1 = std::any_of(raw.begin(), raw.end(), [](char ch) { return u8(ch) >= 0x80 && u8(ch) < 0xA0; });
        const int min_score = has_c1 ? INT_MIN : 1;

        Encoding order[4];
        const size_t count = tie_order(order);
        int best = -1, best_score = 0;
        for (size_t k = 0; k < count; ++k) {
            const int cand = cand_of(order[k]);
            if (cand < 0) continue;
            const CandResult r = evaluate(raw, cand);
            if (!r.valid || !r.clean || r.score < min_score) continue;
            if (best < 0 || r.score > best_score) {
                best = cand;
                best_score = r.score;
            }
        }
        if (best < 0 || (latin != kImplausible && best_score <= latin + kCjkMargin)) return std::string(utf8);
        return decode_legacy(raw, best);
    } catch (...) {
        return std::string(utf8);
    }
}

std::wstring widen(std::string_view utf8) {
    std::wstring out;
    const u8* s = bytes_of(utf8);
    const size_t n = utf8.size();
    out.reserve(n);
    for (size_t i = 0; i < n;) {
        if (s[i] < 0x80) {
            out.push_back(wchar_t(s[i++]));
            continue;
        }
        const char32_t c = next_cp(s, n, i);
        if constexpr (sizeof(wchar_t) == 2) {
            if (c >= 0x10000) {
                out.push_back(wchar_t(0xD800 + ((c - 0x10000) >> 10)));
                out.push_back(wchar_t(0xDC00 + ((c - 0x10000) & 0x3FF)));
                continue;
            }
        }
        out.push_back(wchar_t(c));
    }
    return out;
}

std::string narrow(std::wstring_view w) {
    std::string out;
    const size_t n = w.size();
    out.reserve(n + n / 2);
    for (size_t i = 0; i < n; ++i) {
        char32_t c;
        if constexpr (sizeof(wchar_t) == 2) {
            c = char32_t(uint16_t(w[i]));
            if (c >= 0xD800 && c <= 0xDBFF && i + 1 < n) {
                const char32_t lo = char32_t(uint16_t(w[i + 1]));
                if (lo >= 0xDC00 && lo <= 0xDFFF) {
                    c = 0x10000 + ((c - 0xD800) << 10) + (lo - 0xDC00);
                    ++i;
                }
            }
        } else {
            c = char32_t(uint32_t(w[i]));
        }
        append_utf8(out, c);  // lone surrogates / out of range → U+FFFD
    }
    return out;
}

std::u32string to_u32(std::string_view utf8) {
    std::u32string out;
    const u8* s = bytes_of(utf8);
    const size_t n = utf8.size();
    out.reserve(n);
    for (size_t i = 0; i < n;) out.push_back(next_cp(s, n, i));
    return out;
}

std::string from_u32(std::u32string_view s) {
    std::string out;
    out.reserve(s.size() + s.size() / 2);
    for (const char32_t c : s) append_utf8(out, c);
    return out;
}

std::string fold_case(std::string_view utf8) {
    std::string out;
    const u8* s = bytes_of(utf8);
    const size_t n = utf8.size();
    out.reserve(n);
    char32_t last = 0;  // last code point written (for voicing marks)
    for (size_t i = 0; i < n;) {
        if (s[i] < 0x80) {
            const u8 b = s[i++];
            out.push_back(char((b >= 'A' && b <= 'Z') ? b + 32 : b));
            last = b;
            continue;
        }
        const char32_t c = next_cp(s, n, i);
        // Halfwidth (FF9E/FF9F) and combining (3099/309A) voicing marks merge
        // into the preceding kana: "ｶﾞ" and "が" both fold to "が".
        if (c == 0xFF9E || c == 0xFF9F || c == 0x3099 || c == 0x309A) {
            const char32_t v = apply_voicing(last, c == 0xFF9F || c == 0x309A);
            if (v) {
                out.resize(out.size() - 3);  // kana are 3 bytes in UTF-8
                append_utf8(out, v);
                last = v;
                continue;
            }
        }
        last = fold_cp(c);
        append_utf8(out, last);
    }
    return out;
}

bool contains_folded(std::string_view folded_haystack, std::string_view folded_needle) {
    return folded_haystack.find(folded_needle) != std::string_view::npos;
}

std::string trim(std::string_view s) {
    // ASCII whitespace / NUL, U+00A0, U+3000, U+FEFF.
    auto lead_ws = [](std::string_view v) -> size_t {
        if (v.empty()) return 0;
        const u8 b = u8(v[0]);
        if (b == ' ' || (b >= '\t' && b <= '\r') || b == 0) return 1;
        if (v.size() >= 2 && b == 0xC2 && u8(v[1]) == 0xA0) return 2;
        if (v.size() >= 3 && ((b == 0xE3 && u8(v[1]) == 0x80 && u8(v[2]) == 0x80) ||
                              (b == 0xEF && u8(v[1]) == 0xBB && u8(v[2]) == 0xBF)))
            return 3;
        return 0;
    };
    auto trail_ws = [](std::string_view v) -> size_t {
        if (v.empty()) return 0;
        const size_t n = v.size();
        const u8 b = u8(v[n - 1]);
        if (b == ' ' || (b >= '\t' && b <= '\r') || b == 0) return 1;
        if (n >= 2 && u8(v[n - 2]) == 0xC2 && b == 0xA0) return 2;
        if (n >= 3 && ((u8(v[n - 3]) == 0xE3 && u8(v[n - 2]) == 0x80 && b == 0x80) ||
                       (u8(v[n - 3]) == 0xEF && u8(v[n - 2]) == 0xBB && b == 0xBF)))
            return 3;
        return 0;
    };
    for (size_t k; (k = lead_ws(s)) != 0;) s.remove_prefix(k);
    for (size_t k; (k = trail_ws(s)) != 0;) s.remove_suffix(k);
    return std::string(s);
}

int natural_compare(std::string_view a, std::string_view b) {
    const u8* sa = bytes_of(a);
    const u8* sb = bytes_of(b);
    const size_t na = a.size(), nb = b.size();
    size_t ia = 0, ib = 0;

    // A run of (possibly fullwidth) digits: [begin, end), significant digits start at `sig`.
    struct Run {
        size_t sig, end, sig_len;
    };
    auto scan_digits = [](const u8* s, size_t n, size_t i) {
        Run r{i, i, 0};
        bool leading = true;
        while (i < n) {
            size_t j = i;
            const char32_t c = next_folded(s, n, j);
            if (!is_digit_cp(c)) break;
            if (leading && c == '0') {
                r.sig = j;
            } else {
                leading = false;
                ++r.sig_len;
            }
            i = j;
        }
        r.end = i;
        return r;
    };

    while (ia < na && ib < nb) {
        size_t ja = ia, jb = ib;
        const char32_t ca = next_folded(sa, na, ja);
        const char32_t cb = next_folded(sb, nb, jb);
        if (is_digit_cp(ca) && is_digit_cp(cb)) {
            const Run ra = scan_digits(sa, na, ia);
            const Run rb = scan_digits(sb, nb, ib);
            if (ra.sig_len != rb.sig_len) return ra.sig_len < rb.sig_len ? -1 : 1;
            size_t pa = ra.sig, pb = rb.sig;
            for (size_t k = 0; k < ra.sig_len; ++k) {
                const char32_t da = next_folded(sa, na, pa);
                const char32_t db = next_folded(sb, nb, pb);
                if (da != db) return da < db ? -1 : 1;
            }
            ia = ra.end;
            ib = rb.end;
            continue;
        }
        if (ca != cb) return ca < cb ? -1 : 1;
        ia = ja;
        ib = jb;
    }
    if (ia < na) return 1;
    if (ib < nb) return -1;
    return 0;
}

std::string format_time(double seconds) {
    if (!(seconds >= 0) || !std::isfinite(seconds)) return "0:00";
    // Clamp to something printable; nobody has a 100-year-long track.
    const long long t = seconds >= 3.0e9 ? 3000000000LL : (long long)std::floor(seconds);
    const long long h = t / 3600, m = (t / 60) % 60, s = t % 60;
    char buf[32];
    if (h > 0) std::snprintf(buf, sizeof buf, "%lld:%02lld:%02lld", h, m, s);
    else std::snprintf(buf, sizeof buf, "%lld:%02lld", m, s);
    return buf;
}

}  // namespace wp::text
