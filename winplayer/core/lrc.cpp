#include "lrc.h"

#include "paths.h"
#include "text.h"

#include <algorithm>
#include <climits>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <utility>

#ifndef _WIN32
#include <filesystem>
#include <system_error>
#endif

namespace wp {
namespace {

using u8 = unsigned char;

constexpr double kLastLineHold = 5.0;      // last line lasts at least this long
constexpr double kSecondsPerCell = 0.25;   // karaoke estimate without word timing
constexpr double kBaseSeconds = 0.5;
constexpr size_t kMaxLyricsFile = 4u << 20;
constexpr size_t kMaxMetaKey = 20;
constexpr char kTranslationJoin[] = " / ";  // third+ line with one timestamp

bool is_digit(char c) { return c >= '0' && c <= '9'; }

// ---------------------------------------------------------------------------
// UTF-8 helpers
// ---------------------------------------------------------------------------

// Decodes one code point at s[i] and advances i. Malformed bytes → U+FFFD
// (one byte consumed), which is all display-width estimation needs.
char32_t next_cp(std::string_view s, size_t& i) {
    const u8 b = u8(s[i]);
    if (b < 0x80) {
        ++i;
        return b;
    }
    size_t len;
    char32_t cp;
    if (b >= 0xC2 && b <= 0xDF) {
        len = 2;
        cp = b & 0x1F;
    } else if (b >= 0xE0 && b <= 0xEF) {
        len = 3;
        cp = b & 0x0F;
    } else if (b >= 0xF0 && b <= 0xF4) {
        len = 4;
        cp = b & 0x07;
    } else {
        ++i;
        return 0xFFFD;
    }
    if (len > s.size() - i) {
        ++i;
        return 0xFFFD;
    }
    for (size_t k = 1; k < len; ++k) {
        const u8 c = u8(s[i + k]);
        if ((c & 0xC0) != 0x80) {
            ++i;
            return 0xFFFD;
        }
        cp = (cp << 6) | (c & 0x3F);
    }
    i += len;
    return cp;
}

// Terminal-style cell width: East Asian wide / fullwidth (CJK, kana, Hangul,
// fullwidth forms, common emoji) = 2, combining / zero-width = 0, else 1.
int cell_width(char32_t c) {
    if (c < 0x20 || (c >= 0x7F && c < 0xA0)) return 0;
    if ((c >= 0x0300 && c <= 0x036F) || (c >= 0x200B && c <= 0x200F) || (c >= 0x2028 && c <= 0x202E) ||
        (c >= 0x2060 && c <= 0x2064) || (c >= 0xFE00 && c <= 0xFE0F) || c == 0xFEFF || c == 0x3099 || c == 0x309A)
        return 0;
    if (c < 0x1100) return 1;
    if (c <= 0x115F || c == 0x2329 || c == 0x232A || (c >= 0x2E80 && c <= 0xA4CF && c != 0x303F) ||
        (c >= 0xAC00 && c <= 0xD7A3) || (c >= 0xF900 && c <= 0xFAFF) || (c >= 0xFE10 && c <= 0xFE19) ||
        (c >= 0xFE30 && c <= 0xFE6F) || (c >= 0xFF00 && c <= 0xFF60) || (c >= 0xFFE0 && c <= 0xFFE6) ||
        (c >= 0x1F300 && c <= 0x1F64F) || (c >= 0x1F900 && c <= 0x1F9FF) || (c >= 0x20000 && c <= 0x3FFFD))
        return 2;
    return 1;
}

int display_width(std::string_view s) {
    int w = 0;
    for (size_t i = 0; i < s.size();) {
        const u8 b = u8(s[i]);
        if (b < 0x80) {
            w += (b >= 0x20 && b != 0x7F) ? 1 : 0;
            ++i;
        } else {
            w += cell_width(next_cp(s, i));
        }
    }
    return w;
}

// Seconds a line (or word) without timing is assumed to take to sing.
double estimated_duration(std::string_view text) { return kSecondsPerCell * display_width(text) + kBaseSeconds; }

// Same whitespace set as text::trim: ASCII whitespace / NUL, U+00A0, U+3000, U+FEFF.
size_t lead_ws(std::string_view v) {
    if (v.empty()) return 0;
    const u8 b = u8(v[0]);
    if (b == ' ' || (b >= '\t' && b <= '\r') || b == 0) return 1;
    if (v.size() >= 2 && b == 0xC2 && u8(v[1]) == 0xA0) return 2;
    if (v.size() >= 3 && ((b == 0xE3 && u8(v[1]) == 0x80 && u8(v[2]) == 0x80) ||
                          (b == 0xEF && u8(v[1]) == 0xBB && u8(v[2]) == 0xBF)))
        return 3;
    return 0;
}

size_t trail_ws(std::string_view v) {
    const size_t n = v.size();
    if (n == 0) return 0;
    const u8 b = u8(v[n - 1]);
    if (b == ' ' || (b >= '\t' && b <= '\r') || b == 0) return 1;
    if (n >= 2 && u8(v[n - 2]) == 0xC2 && b == 0xA0) return 2;
    if (n >= 3 && ((u8(v[n - 3]) == 0xE3 && u8(v[n - 2]) == 0x80 && b == 0x80) ||
                   (u8(v[n - 3]) == 0xEF && u8(v[n - 2]) == 0xBB && b == 0xBF)))
        return 3;
    return 0;
}

std::string_view ltrim(std::string_view s) {
    for (size_t k; (k = lead_ws(s)) != 0;) s.remove_prefix(k);
    return s;
}

std::string_view rtrim(std::string_view s) {
    for (size_t k; (k = trail_ws(s)) != 0;) s.remove_suffix(k);
    return s;
}

std::string_view trim(std::string_view s) { return rtrim(ltrim(s)); }

bool ascii_iequal(std::string_view a, std::string_view b) {
    if (a.size() != b.size()) return false;
    for (size_t i = 0; i < a.size(); ++i) {
        char x = a[i], y = b[i];
        if (x >= 'A' && x <= 'Z') x = char(x + 32);
        if (y >= 'A' && y <= 'Z') y = char(y + 32);
        if (x != y) return false;
    }
    return true;
}

// ---------------------------------------------------------------------------
// Tags
// ---------------------------------------------------------------------------

// Reads 1..max_digits decimal digits at s[i].
bool read_number(std::string_view s, size_t& i, size_t max_digits, int64_t& v, size_t& digits) {
    v = 0;
    digits = 0;
    while (i < s.size() && is_digit(s[i])) {
        if (digits == max_digits) return false;
        v = v * 10 + (s[i] - '0');
        ++digits;
        ++i;
    }
    return digits > 0;
}

// Inside of a time tag: m:ss, m:ss.f / .ff / .fff (',' accepted too), m:ss:ff,
// any number of minute digits, and h:mm:ss.ff. Negative times clamp to 0.
bool parse_time(std::string_view s, int64_t& ms) {
    size_t i = 0, n = s.size();
    while (i < n && (s[i] == ' ' || s[i] == '\t')) ++i;
    while (n > i && (s[n - 1] == ' ' || s[n - 1] == '\t')) --n;
    s = s.substr(0, n);
    bool negative = false;
    if (i < n && s[i] == '-') {
        negative = true;
        ++i;
    }
    int64_t a, b, c = 0, frac = 0;
    size_t digits;
    if (!read_number(s, i, 7, a, digits) || i >= n || s[i] != ':') return false;
    ++i;
    if (!read_number(s, i, 2, b, digits)) return false;
    bool hours = false;
    if (i < n) {
        const char sep = s[i++];
        if (sep != '.' && sep != ',' && sep != ':') return false;
        if (sep == ':' && i + 2 < n && is_digit(s[i]) && is_digit(s[i + 1]) && (s[i + 2] == '.' || s[i + 2] == ',')) {
            hours = true;  // h:mm:ss.ff
            c = (s[i] - '0') * 10 + (s[i + 1] - '0');
            i += 3;
        }
        // Fraction: digits beyond milliseconds are ignored.
        size_t count = 0;
        while (i < n && is_digit(s[i])) {
            if (count < 3) frac = frac * 10 + (s[i] - '0');
            ++count;
            ++i;
        }
        if (count == 0 || i != n) return false;
        for (size_t k = count; k < 3; ++k) frac *= 10;
    }
    ms = hours ? ((a * 60 + b) * 60 + c) * 1000 + frac : (a * 60 + b) * 1000 + frac;
    if (negative) ms = 0;
    return true;
}

// "key:value" with a short ASCII identifier key: an ID tag ([ti:], [offset:],
// [length:], [#:] ...). Known keys are used, others ignored.
bool split_meta(std::string_view inner, std::string_view& key, std::string_view& value) {
    const size_t colon = inner.find(':');
    if (colon == 0 || colon == std::string_view::npos || colon > kMaxMetaKey) return false;
    for (size_t k = 0; k < colon; ++k) {
        const char ch = inner[k];
        const bool ok = (ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z') || is_digit(ch) || ch == '_' ||
                        ch == '-' || ch == '#' || ch == '.';
        if (!ok) return false;
    }
    key = inner.substr(0, colon);
    value = inner.substr(colon + 1);
    return true;
}

// "+500", "-300", " 250 " → milliseconds.
bool parse_offset(std::string_view v, int64_t& ms) {
    v = trim(v);
    bool negative = false;
    if (!v.empty() && (v[0] == '+' || v[0] == '-')) {
        negative = v[0] == '-';
        v.remove_prefix(1);
    }
    size_t i = 0, digits;
    int64_t n;
    if (!read_number(v, i, 9, n, digits)) return false;
    ms = negative ? -n : n;
    return true;
}

// Next valid word time tag (<mm:ss.xx>, or an inline [mm:ss.xx]) at or after
// `from`: [begin, end) is the whole tag.
bool find_word_tag(std::string_view s, size_t from, size_t& begin, size_t& end, int64_t& ms) {
    for (size_t p = s.find_first_of("<[", from); p != std::string_view::npos; p = s.find_first_of("<[", p + 1)) {
        const size_t close = s.find(s[p] == '<' ? '>' : ']', p + 1);
        if (close == std::string_view::npos) continue;
        if (close - p > 24) continue;  // far longer than any time tag
        if (parse_time(s.substr(p + 1, close - p - 1), ms)) {
            begin = p;
            end = close + 1;
            return true;
        }
    }
    return false;
}

int64_t to_ms(double seconds) {
    if (!std::isfinite(seconds)) return 0;
    seconds = std::max(-1e9, std::min(1e9, seconds));
    return int64_t(std::llround(seconds * 1000.0));
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

struct Entry {
    int64_t ms = 0;   // tag time before [offset:]
    std::string text;
    std::vector<LyricWord> words;  // seconds before [offset:]; end NaN = unknown
};

class Parser {
public:
    explicit Parser(Lyrics& out) : out_(out) {}

    void feed(std::string_view input);
    void finish();

private:
    void line(std::string_view ln);
    void meta(std::string_view key, std::string_view value);
    void add_timed(std::string_view rest);
    static void split_words(std::string_view rest, int64_t line_ms, Entry& e);

    Lyrics& out_;
    std::vector<Entry> timed_;
    std::vector<std::string_view> plain_;  // untimed text lines (views into the input)
    std::vector<int64_t> times_;           // scratch: time tags of the current line
    std::vector<std::pair<std::string_view, std::string_view>> metas_;  // scratch
    int64_t offset_ms_ = 0;
};

void Parser::feed(std::string_view s) {
    if (s.size() >= 3 && s.compare(0, 3, "\xEF\xBB\xBF") == 0) s.remove_prefix(3);
    size_t pos = 0;
    while (pos <= s.size()) {
        const size_t nl = s.find_first_of("\r\n", pos);
        if (nl == std::string_view::npos) {
            line(s.substr(pos));
            break;
        }
        line(s.substr(pos, nl - pos));
        pos = nl + 1;
        if (s[nl] == '\r' && pos < s.size() && s[pos] == '\n') ++pos;
    }
}

void Parser::line(std::string_view ln) {
    ln = ltrim(ln);
    if (ln.empty()) return;
    times_.clear();
    metas_.clear();
    size_t p = 0, text_start = 0;
    while (p < ln.size() && ln[p] == '[') {
        const size_t close = ln.find(']', p + 1);
        if (close == std::string_view::npos) break;
        const std::string_view inner = ln.substr(p + 1, close - p - 1);
        int64_t ms;
        std::string_view key, value;
        if (parse_time(inner, ms)) times_.push_back(ms);
        else if (times_.empty() && split_meta(inner, key, value)) metas_.emplace_back(key, value);
        else break;
        text_start = close + 1;
        // Tags may be separated by blanks: "[00:12.00] [01:30.00]text".
        const size_t next = ln.size() - ltrim(ln.substr(text_start)).size();
        if (next >= ln.size() || ln[next] != '[') break;
        p = next;
    }
    const std::string_view rest = ln.substr(text_start);

    if (!times_.empty()) {
        for (const auto& [k, v] : metas_) meta(k, v);
        add_timed(rest);
        return;
    }
    if (!metas_.empty()) {
        if (trim(rest).empty()) {
            for (const auto& [k, v] : metas_) meta(k, v);
            return;
        }
        // One tag whose value contains ']': "[ti:Song [Live]]".
        const std::string_view whole = rtrim(ln);
        std::string_view key, value;
        if (whole.size() >= 2 && whole.back() == ']' && split_meta(whole.substr(1, whole.size() - 2), key, value)) {
            meta(key, value);
            return;
        }
        // Otherwise it is text that merely starts with a bracket: "[Verse 1:] ...".
    }
    const std::string_view t = rtrim(ln);
    if (!t.empty()) plain_.push_back(t);
}

void Parser::meta(std::string_view key, std::string_view value) {
    auto set = [&](std::string& field) {
        if (field.empty()) field = std::string(trim(value));
    };
    if (ascii_iequal(key, "ti")) set(out_.title);
    else if (ascii_iequal(key, "ar")) set(out_.artist);
    else if (ascii_iequal(key, "al")) set(out_.album);
    else if (ascii_iequal(key, "offset")) {
        int64_t ms;
        if (parse_offset(value, ms)) offset_ms_ = ms;
    }
}

void Parser::add_timed(std::string_view rest) {
    // "[00:12.00][00:12.00]x" is one line, not a line and its translation.
    std::sort(times_.begin(), times_.end());
    times_.erase(std::unique(times_.begin(), times_.end()), times_.end());
    // Word tags are written for one occurrence of a repeated line: the latest
    // line tag at or before the first word tag ([00:12][01:30]<00:12.50>...).
    int64_t base = times_.front();
    size_t b, e_end;
    int64_t first_word;
    if (times_.size() > 1 && find_word_tag(rest, 0, b, e_end, first_word)) {
        for (const int64_t t : times_)
            if (t <= first_word) base = t;
    }
    Entry e;
    e.ms = base;
    split_words(rest, base, e);
    // One entry per time tag; word times move with their line.
    for (const int64_t t : times_) {
        if (t == base) continue;
        Entry copy = e;
        copy.ms = t;
        const double shift = double(t - base) / 1000.0;
        for (LyricWord& w : copy.words) {
            w.start = std::max(0.0, w.start + shift);
            if (!std::isnan(w.end)) w.end = std::max(0.0, w.end + shift);
        }
        timed_.push_back(std::move(copy));
    }
    timed_.push_back(std::move(e));
}

// Splits "<00:12.00>Hel<00:12.40>lo <00:12.90>world<00:13.50>" into words.
// Text before the first tag starts at the line time; a word ends at the next
// tag (even one that starts no word: a pause); the last word's end is unknown
// (NaN) without a closing tag. Whitespace-only pieces join the previous word.
// Concatenated word texts == the line text.
void Parser::split_words(std::string_view rest, int64_t line_ms, Entry& e) {
    size_t b, end;
    int64_t ms;
    if (!find_word_tag(rest, 0, b, end, ms)) {
        e.text = std::string(trim(rest));
        return;
    }
    const double nan = std::nan("");
    auto add = [&](double start, double stop, std::string_view piece) {
        if (piece.empty()) return;
        if (ltrim(piece).empty()) {
            if (!e.words.empty()) e.words.back().text.append(piece);
            return;
        }
        LyricWord w;
        w.start = start;
        w.end = stop;
        w.text = std::string(piece);
        e.words.push_back(std::move(w));
    };
    add(double(line_ms) / 1000.0, double(ms) / 1000.0, rest.substr(0, b));
    for (;;) {
        const double start = double(ms) / 1000.0;
        const size_t from = end;
        if (!find_word_tag(rest, from, b, end, ms)) {
            add(start, nan, rest.substr(from));
            break;
        }
        add(start, double(ms) / 1000.0, rest.substr(from, b - from));
    }
    if (e.words.empty()) return;  // only tags: an empty (instrumental) line
    {
        std::string& first = e.words.front().text;
        first.erase(0, first.size() - ltrim(first).size());
        std::string& last = e.words.back().text;
        last.resize(rtrim(last).size());
    }
    // Tolerate tags that go backwards: keep start <= end <= next start.
    const size_t n = e.words.size();
    for (size_t i = 1; i < n; ++i) e.words[i].start = std::max(e.words[i].start, e.words[i - 1].start);
    for (size_t i = 0; i < n; ++i) {
        LyricWord& w = e.words[i];
        if (std::isnan(w.end)) continue;
        if (i + 1 < n) w.end = std::min(w.end, e.words[i + 1].start);
        w.end = std::max(w.end, w.start);
    }
    size_t total = 0;
    for (const LyricWord& w : e.words) total += w.text.size();
    e.text.reserve(total);
    for (const LyricWord& w : e.words) e.text += w.text;
}

void Parser::finish() {
    const double offset = double(offset_ms_) / 1000.0;
    out_.file_offset = offset;
    if (timed_.empty()) {
        out_.synced = false;
        out_.lines.reserve(plain_.size());
        for (std::string_view v : plain_) {
            LyricLine l;
            l.text = std::string(trim(v));
            if (!l.text.empty()) out_.lines.push_back(std::move(l));
        }
        return;
    }

    out_.synced = true;
    auto by_time = [](const Entry& a, const Entry& b) { return a.ms < b.ms; };
    if (!std::is_sorted(timed_.begin(), timed_.end(), by_time))  // usual case: already in order
        std::stable_sort(timed_.begin(), timed_.end(), by_time);
    out_.lines.reserve(timed_.size());
    int64_t last_ms = 0;
    for (Entry& e : timed_) {
        if (!out_.lines.empty() && e.ms == last_ms) {
            // Same timestamp: first = original, second = translation, more appended.
            LyricLine& l = out_.lines.back();
            if (l.text.empty() && l.words.empty()) {
                l.text = std::move(e.text);
                l.words = std::move(e.words);
            } else if (!e.text.empty() && e.text != l.text && e.text != l.translation) {
                if (l.translation.empty()) {
                    l.translation = std::move(e.text);
                } else {
                    l.translation += kTranslationJoin;
                    l.translation += e.text;
                }
            }
            continue;
        }
        LyricLine l;
        l.time = double(e.ms) / 1000.0;
        l.text = std::move(e.text);
        l.words = std::move(e.words);
        out_.lines.push_back(std::move(l));
        last_ms = e.ms;
    }

    const size_t n = out_.lines.size();
    for (size_t i = 0; i < n; ++i) {
        LyricLine& l = out_.lines[i];
        l.time -= offset;
        for (LyricWord& w : l.words) {
            w.start -= offset;
            w.end -= offset;
        }
    }
    for (size_t i = 0; i < n; ++i) {
        LyricLine& l = out_.lines[i];
        if (i + 1 < n) {
            l.end = out_.lines[i + 1].time;
        } else {
            l.end = l.time + kLastLineHold;
            if (!l.words.empty()) {
                const LyricWord& w = l.words.back();
                l.end = std::max(l.end, std::isnan(w.end) ? w.start : w.end);
            }
        }
        if (!l.words.empty() && std::isnan(l.words.back().end)) {
            LyricWord& w = l.words.back();
            w.end = std::max(w.start, std::min(l.end, w.start + estimated_duration(w.text)));
        }
    }
}

void append_time_tag(std::string& out, int64_t ms, char open, char close) {
    if (ms < 0) ms = 0;
    const long long m = ms / 60000, s = (ms / 1000) % 60, f = ms % 1000;
    char buf[48];
    const int len = (f % 10 == 0) ? std::snprintf(buf, sizeof buf, "%c%02lld:%02lld.%02lld%c", open, m, s, f / 10, close)
                                  : std::snprintf(buf, sizeof buf, "%c%02lld:%02lld.%03lld%c", open, m, s, f, close);
    if (len > 0) out.append(buf, size_t(len));
}

// Line breaks would split a line in two.
void append_text(std::string& out, std::string_view s) {
    for (const char c : s) out += (c == '\r' || c == '\n') ? ' ' : c;
}

// ---------------------------------------------------------------------------
// Lookup
// ---------------------------------------------------------------------------

// A legal file name piece: \ / : * ? " < > | and control characters → '_'.
std::string sanitize_name(std::string_view s) {
    std::string out = text::trim(s);
    for (char& c : out) {
        if (u8(c) < 0x20 || c == '\\' || c == '/' || c == ':' || c == '*' || c == '?' || c == '"' || c == '<' ||
            c == '>' || c == '|')
            c = '_';
    }
    return out;
}

// One directory, probed lazily. Windows file systems already compare names
// case-insensitively, so exact probes suffice there; elsewhere the directory
// is listed once and names are compared case-folded.
class DirProbe {
public:
    explicit DirProbe(std::string dir) : dir_(std::move(dir)) {}

    bool exists() {
        if (exists_ < 0) exists_ = (!dir_.empty() && paths::is_dir(dir_)) ? 1 : 0;
        return exists_ == 1;
    }

    // First of `names` (priority order) present in the directory.
    std::string find_file(const std::vector<std::string>& names) {
        if (names.empty() || !exists()) return {};
        for (const std::string& name : names) {
            std::string p = paths::join(dir_, name);
            if (paths::is_file(p)) return p;
        }
#ifndef _WIN32
        list();
        for (const std::string& name : names) {
            const std::string key = name_key(name);
            const std::string* best = nullptr;
            for (const auto& [file, file_key] : lrc_files_)
                if (file_key == key && (!best || file < *best)) best = &file;
            if (best) return paths::join(dir_, *best);
        }
#endif
        return {};
    }

    // "Lyrics" sub-directories ("Lyrics" before "lyrics" before other spellings).
    std::vector<std::string> lyrics_dirs() {
        std::vector<std::string> out;
        if (!exists()) return out;
#ifdef _WIN32
        std::string p = paths::join(dir_, "Lyrics");
        if (paths::is_dir(p)) out.push_back(std::move(p));
#else
        list();
        std::vector<std::string> names = lyric_dirs_;
        auto rank = [](const std::string& n) { return n == "Lyrics" ? 0 : n == "lyrics" ? 1 : 2; };
        std::sort(names.begin(), names.end(), [&](const std::string& a, const std::string& b) {
            const int ra = rank(a), rb = rank(b);
            return ra != rb ? ra < rb : a < b;
        });
        for (const std::string& n : names) out.push_back(paths::join(dir_, n));
#endif
        return out;
    }

private:
#ifndef _WIN32
    static std::string name_key(std::string_view name) {
        std::string k = text::fold_case(name);
        for (char& c : k) {
            if (c == '\\' || c == '/' || c == ':' || c == '*' || c == '?' || c == '"' || c == '<' || c == '>' ||
                c == '|')
                c = '_';
        }
        return k;
    }

    static bool has_lrc_extension(std::string_view n) { return n.size() > 4 && ascii_iequal(n.substr(n.size() - 4), ".lrc"); }

    void list() {
        if (listed_) return;
        listed_ = true;
        namespace fs = std::filesystem;
        try {
            std::error_code ec;
            fs::directory_iterator it(paths::to_path(dir_), fs::directory_options::skip_permission_denied, ec);
            const fs::directory_iterator end;
            for (; !ec && it != end; it.increment(ec)) {
                std::string name = paths::to_utf8(it->path().filename());
                const bool lrc = has_lrc_extension(name);
                const bool lyr = ascii_iequal(name, "lyrics");
                if (!lrc && !lyr) continue;
                std::error_code ec2;
                const fs::file_status st = it->status(ec2);  // follows symlinks
                if (ec2) continue;
                if (lyr && fs::is_directory(st)) lyric_dirs_.push_back(std::move(name));
                else if (lrc && fs::is_regular_file(st)) {
                    std::string key = name_key(name);
                    lrc_files_.emplace_back(std::move(name), std::move(key));
                }
            }
        } catch (...) {
        }
    }

    bool listed_ = false;
    std::vector<std::pair<std::string, std::string>> lrc_files_;  // name, folded key
    std::vector<std::string> lyric_dirs_;
#endif
    std::string dir_;
    int exists_ = -1;
};

}  // namespace

// ---------------------------------------------------------------------------
// Lyrics
// ---------------------------------------------------------------------------

int Lyrics::line_at(double t) const {
    if (!synced || lines.empty() || !(t >= lines.front().time)) return -1;  // NaN → -1
    const auto it = std::upper_bound(lines.begin(), lines.end(), t,
                                     [](double v, const LyricLine& l) { return v < l.time; });
    return int(it - lines.begin()) - 1;
}

float Lyrics::progress(int i, double t) const {
    if (!synced || i < 0 || size_t(i) >= lines.size()) return 0.f;
    const LyricLine& l = lines[size_t(i)];
    if (!(t > l.time)) return 0.f;
    if (!l.words.empty()) {
        int total = 0;
        for (const LyricWord& w : l.words) total += display_width(w.text);
        if (total > 0) {
            double sung = 0;
            for (const LyricWord& w : l.words) {
                const int width = display_width(w.text);
                if (t >= w.end) {
                    sung += width;
                    continue;
                }
                if (t > w.start && w.end > w.start) sung += width * (t - w.start) / (w.end - w.start);
                break;  // later words start at or after this one's end
            }
            return float(std::min(1.0, std::max(0.0, sung / total)));
        }
    }
    const double dur = std::min(l.end - l.time, estimated_duration(l.text));
    if (!(dur > 0)) return 1.f;
    return float(std::min(1.0, (t - l.time) / dur));
}

Lyrics parse_lrc(std::string_view utf8) {
    Lyrics out;
    try {
        Parser p(out);
        p.feed(utf8);
        p.finish();
    } catch (...) {
        out = Lyrics{};
    }
    return out;
}

bool load_lyrics_file(const std::string& utf8_path, Lyrics& out) {
    out = Lyrics{};
    std::string bytes;
    if (!paths::read_file(utf8_path, bytes, kMaxLyricsFile)) return false;
    out = parse_lrc(text::decode_auto(bytes));
    out.source = utf8_path;
    return !out.empty();
}

std::string to_lrc(const Lyrics& l) {
    std::string out;
    try {
        out.reserve(64 + l.lines.size() * 40);
        auto meta = [&](const char* key, const std::string& v) {
            if (v.empty()) return;
            out += '[';
            out += key;
            out += ':';
            append_text(out, v);
            out += "]\n";
        };
        meta("ti", l.title);
        meta("ar", l.artist);
        meta("al", l.album);
        const int64_t off = to_ms(l.file_offset);
        if (off != 0) {
            char buf[40];
            const int n = std::snprintf(buf, sizeof buf, "[offset:%+lld]\n", static_cast<long long>(off));
            if (n > 0) out.append(buf, size_t(n));
        }
        if (!l.synced) {
            for (const LyricLine& line : l.lines) {
                if (line.text.empty()) continue;
                append_text(out, line.text);
                out += '\n';
            }
            return out;
        }
        for (const LyricLine& line : l.lines) {
            const int64_t tag = to_ms(line.time) + off;
            append_time_tag(out, tag, '[', ']');
            if (!line.words.empty()) {
                for (size_t i = 0; i < line.words.size(); ++i) {
                    const LyricWord& w = line.words[i];
                    const int64_t start = to_ms(w.start) + off;
                    if (i > 0 && std::isfinite(line.words[i - 1].end)) {
                        const int64_t prev_end = to_ms(line.words[i - 1].end) + off;
                        if (prev_end != start) append_time_tag(out, prev_end, '<', '>');  // a pause
                    }
                    append_time_tag(out, start, '<', '>');
                    append_text(out, w.text);
                }
                if (std::isfinite(line.words.back().end)) append_time_tag(out, to_ms(line.words.back().end) + off, '<', '>');
            } else {
                append_text(out, line.text);
            }
            out += '\n';
            if (!line.translation.empty()) {
                append_time_tag(out, tag, '[', ']');
                append_text(out, line.translation);
                out += '\n';
            }
        }
    } catch (...) {
        out.clear();
    }
    return out;
}

std::string find_lyrics_file(const TrackInfo& t, const LyricsLookup& cfg) {
    try {
        const std::string stem = t.path.empty() ? std::string() : paths::stem(t.path);
        const std::string title = sanitize_name(t.title);
        const std::string artist = sanitize_name(t.artist);
        const std::string by_stem = stem.empty() ? std::string() : stem + ".lrc";
        const std::string by_artist_title = (artist.empty() || title.empty()) ? std::string() : artist + " - " + title + ".lrc";
        const std::string by_title = title.empty() ? std::string() : title + ".lrc";
        auto names = [](std::initializer_list<const std::string*> list) {
            std::vector<std::string> v;
            for (const std::string* s : list)
                if (!s->empty() && std::find(v.begin(), v.end(), *s) == v.end()) v.push_back(*s);
            return v;
        };

        if (!t.path.empty()) {
            DirProbe dir(paths::parent(t.path));
            // A CUE image's own stem names the whole disc: the track's name is
            // the better match.
            if (t.cue) {
                std::string p = dir.find_file(names({&by_artist_title, &by_title}));
                if (!p.empty()) return p;
            }
            const std::vector<std::string> stem_only = names({&by_stem});
            std::string p = dir.find_file(stem_only);
            if (!p.empty()) return p;
            if (!stem_only.empty()) {
                for (const std::string& sub : dir.lyrics_dirs()) {
                    p = DirProbe(sub).find_file(stem_only);
                    if (!p.empty()) return p;
                }
            }
        }
        const std::vector<std::string> extra_names = names({&by_stem, &by_artist_title, &by_title});
        if (extra_names.empty()) return {};
        for (const std::string& d : cfg.extra_dirs) {
            if (d.empty()) continue;
            std::string p = DirProbe(d).find_file(extra_names);
            if (!p.empty()) return p;
        }
    } catch (...) {
    }
    return {};
}

}  // namespace wp
