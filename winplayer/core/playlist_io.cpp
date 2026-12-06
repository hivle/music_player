#include "playlist_io.h"

#include "decoder.h"
#include "paths.h"
#include "text.h"

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <iterator>
#include <map>
#include <unordered_map>
#include <utility>

namespace wp {
namespace {

constexpr size_t kMaxPlaylistBytes = 16u << 20;

#ifdef _WIN32
constexpr char kSep = '\\';
constexpr std::string_view kNewline = "\r\n";
#else
constexpr char kSep = '/';
constexpr std::string_view kNewline = "\n";
#endif

// ---------------------------------------------------------------------------
// Small lexical helpers (ASCII only; no allocation).
// ---------------------------------------------------------------------------

bool is_space(char c) { return c == ' ' || c == '\t' || c == '\r' || c == '\n' || c == '\f' || c == '\v'; }
bool is_digit(char c) { return c >= '0' && c <= '9'; }
bool is_alpha(char c) { return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z'); }
char lower_ascii(char c) { return (c >= 'A' && c <= 'Z') ? char(c + 32) : c; }

std::string_view trim_sv(std::string_view s) {
    while (!s.empty() && is_space(s.front())) s.remove_prefix(1);
    while (!s.empty() && is_space(s.back())) s.remove_suffix(1);
    return s;
}

bool iequals(std::string_view a, std::string_view b) {
    if (a.size() != b.size()) return false;
    for (size_t i = 0; i < a.size(); ++i)
        if (lower_ascii(a[i]) != lower_ascii(b[i])) return false;
    return true;
}

bool istarts_with(std::string_view s, std::string_view prefix) {
    return s.size() >= prefix.size() && iequals(s.substr(0, prefix.size()), prefix);
}

bool is_sep(char c) {
#ifdef _WIN32
    return c == '\\' || c == '/';
#else
    return c == '/';
#endif
}

// Extension (with dot) of the last path component, as written; "" if none.
// Both separators count so Windows-style names work everywhere.
std::string_view ext_view(std::string_view path) {
    const size_t slash = path.find_last_of("/\\");
    const size_t start = slash == std::string_view::npos ? 0 : slash + 1;
    const size_t dot = path.rfind('.');
    if (dot == std::string_view::npos || dot <= start) return {};
    return path.substr(dot);
}

// Directory part of a native path, lexically, without the trailing separator
// (so "/a.mp3" gives ""). Only for grouping list_files() results; use
// paths::parent() for a directory that relative names are resolved against.
std::string_view parent_view(std::string_view path) {
    size_t i = path.size();
    while (i > 0 && !is_sep(path[i - 1])) --i;
    if (i == 0) return {};
    return path.substr(0, i - 1);
}

bool is_cue_path(std::string_view p) { return iequals(ext_view(p), ".cue"); }

template <class F>
void for_each_line(std::string_view text, F&& fn) {
    if (text.size() >= 3 && text.compare(0, 3, "\xEF\xBB\xBF") == 0) text.remove_prefix(3);
    size_t i = 0;
    while (i < text.size()) {
        size_t j = text.find_first_of("\r\n", i);
        if (j == std::string_view::npos) j = text.size();
        const std::string_view line = trim_sv(text.substr(i, j - i));
        if (!line.empty()) fn(line);
        i = j + 1;
    }
}

// Locale-independent decimal number: [+-]digits[.digits] or [+-].digits.
bool parse_number(std::string_view s, double& out) {
    s = trim_sv(s);
    bool neg = false;
    if (!s.empty() && (s[0] == '-' || s[0] == '+')) {
        neg = s[0] == '-';
        s.remove_prefix(1);
    }
    size_t i = 0;
    bool any = false;
    double v = 0;
    for (; i < s.size() && is_digit(s[i]); ++i) {
        v = v * 10 + (s[i] - '0');
        any = true;
    }
    if (i < s.size() && s[i] == '.') {
        ++i;
        uint64_t frac = 0, scale = 1;
        for (; i < s.size() && is_digit(s[i]); ++i) {
            any = true;
            if (scale < 1000000000000000000ull) {  // ignore digits beyond 1e-18
                frac = frac * 10 + uint64_t(s[i] - '0');
                scale *= 10;
            }
        }
        v += double(frac) / double(scale);
    }
    if (!any || i != s.size() || !std::isfinite(v)) return false;
    out = neg ? -v : v;
    return true;
}

bool parse_int(std::string_view s, int& out) {
    double d;
    if (!parse_number(s, d) || d != std::floor(d) || d < -2147483647.0 || d > 2147483647.0) return false;
    out = int(d);
    return true;
}

// Appends seconds with up to microsecond precision ("12", "33.44", "0.013333").
void append_seconds(std::string& out, double v) {
    if (!(v > 0) || !std::isfinite(v)) {
        out += '0';
        return;
    }
    if (v > 1e9) v = 1e9;
    const long long us = std::llround(v * 1e6);
    out += std::to_string(us / 1000000);
    long long frac = us % 1000000;
    if (frac == 0) return;
    char buf[8];
    int digits = 6;
    while (frac % 10 == 0) {
        frac /= 10;
        --digits;
    }
    std::snprintf(buf, sizeof buf, "%0*lld", digits, frac);
    out += '.';
    out += buf;
}

// "Artist - Title" → artist + title (split at the first " - ").
void split_artist_title(std::string_view display, std::string& artist, std::string& title) {
    const std::string t = text::trim(display);
    const size_t dash = t.find(" - ");
    if (dash == std::string::npos) {
        artist.clear();
        title = t;
        return;
    }
    artist = text::trim(std::string_view(t).substr(0, dash));
    title = text::trim(std::string_view(t).substr(dash + 3));
    if (title.empty()) {  // "Artist - " — keep what we have as the title
        title = std::move(artist);
        artist.clear();
    }
}

// ---------------------------------------------------------------------------
// Path resolution
// ---------------------------------------------------------------------------

int hex_value(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

void percent_decode(std::string_view s, std::string& out) {
    out.reserve(out.size() + s.size());
    for (size_t i = 0; i < s.size(); ++i) {
        if (s[i] == '%' && i + 2 < s.size()) {
            const int hi = hex_value(s[i + 1]), lo = hex_value(s[i + 2]);
            if (hi >= 0 && lo >= 0) {
                out.push_back(char(hi * 16 + lo));
                i += 2;
                continue;
            }
        }
        out.push_back(s[i]);
    }
}

// "scheme://..." with a scheme of 2+ characters (so "C://x" is not a URL).
bool has_url_scheme(std::string_view s) {
    if (s.empty() || !is_alpha(s[0])) return false;
    size_t i = 1;
    while (i < s.size() && (is_alpha(s[i]) || is_digit(s[i]) || s[i] == '+' || s[i] == '-' || s[i] == '.')) ++i;
    return i >= 2 && s.substr(i, 3) == "://";
}

bool is_drive_spec(std::string_view s) { return s.size() == 2 && is_alpha(s[0]) && (s[1] == ':' || s[1] == '|'); }

// file: URL → local path (UTF-8). Handles file:///C:/x, file:///home/x,
// file://localhost/x, file:/x and UNC file://server/share/x.
bool file_url_to_path(std::string_view url, std::string& out) {
    std::string_view rest = url.substr(5);  // after "file:"
    std::string p;
    if (rest.substr(0, 2) == "//") {
        rest.remove_prefix(2);
        const size_t slash = rest.find('/');
        const std::string_view host = rest.substr(0, slash);
        const std::string_view path = slash == std::string_view::npos ? std::string_view() : rest.substr(slash);
        if (host.empty() || iequals(host, "localhost")) {
            percent_decode(path, p);
        } else if (is_drive_spec(host)) {  // sloppy "file://C:/Music/a.mp3"
            p += host[0];
            p += ':';
            percent_decode(path, p);
        } else {
            p = "//";
            percent_decode(host, p);
            percent_decode(path, p);
        }
    } else {
        percent_decode(rest, p);
    }
    if (p.empty() || p.find('\0') != std::string::npos) return false;  // "%00"
    // Percent-encoded bytes are UTF-8 by RFC 3986; very old tools encoded the
    // ANSI code page instead.
    if (!text::is_valid_utf8(p)) p = text::decode_auto(p);
#ifdef _WIN32
    // "/C:/x" (or the old "/C|/x") → "C:/x"
    if (p.size() >= 3 && p[0] == '/' && is_drive_spec(std::string_view(p).substr(1, 2))) p.erase(0, 1);
    if (p.size() >= 2 && is_drive_spec(std::string_view(p).substr(0, 2))) p[1] = ':';
#endif
    out = std::move(p);
    return true;
}

#ifdef _WIN32
// "\\server\share\..." (also "\\?\..."). MinGW's std::filesystem does not
// parse UNC root names, so paths::absolute()/parent() would turn these into
// drive-relative paths; they are normalised lexically here instead.
bool is_unc(std::string_view p) { return p.size() > 2 && is_sep(p[0]) && is_sep(p[1]) && !is_sep(p[2]); }

std::string normalize_unc(std::string_view p) {
    std::vector<std::string_view> parts;
    size_t i = 2;
    while (i <= p.size()) {
        size_t j = i;
        while (j < p.size() && !is_sep(p[j])) ++j;
        const std::string_view c = p.substr(i, j - i);
        if (c == "..") {
            if (parts.size() > 2) parts.pop_back();  // never above \\server\share
        } else if (!c.empty() && c != ".") {
            parts.push_back(c);
        }
        i = j + 1;
    }
    std::string out = "\\\\";
    for (size_t k = 0; k < parts.size(); ++k) {
        if (k) out += '\\';
        out += parts[k];
    }
    return out;
}
#endif

// paths::absolute() that keeps UNC paths intact on Windows.
std::string absolute_path(std::string_view p) {
#ifdef _WIN32
    if (is_unc(p)) return normalize_unc(p);
#endif
    return paths::absolute(p);
}

// Folder of an absolute path ("/" or "C:\" at a root).
std::string parent_dir(std::string_view abs) {
#ifdef _WIN32
    if (is_unc(abs)) {
        const std::string_view d = parent_view(abs);
        return std::string(d.size() > 2 ? d : abs);
    }
#endif
    return paths::parent(abs);
}

// Turns a playlist path entry into an absolute UTF-8 path. False for URLs
// that are not local files and for empty entries.
bool resolve_entry_path(std::string_view raw, std::string_view base_dir, std::string& out) {
    raw = trim_sv(raw);
    if (raw.size() >= 2 && raw.front() == '"' && raw.back() == '"') raw = trim_sv(raw.substr(1, raw.size() - 2));
    if (raw.empty() || raw.find('\0') != std::string_view::npos) return false;
    std::string p;
    if (istarts_with(raw, "file:")) {
        if (!file_url_to_path(raw, p)) return false;
    } else if (has_url_scheme(raw)) {
        return false;
    } else {
        p.assign(raw);
    }
#ifndef _WIN32
    // Playlists written on Windows: "..\Music\a.mp3", "C:\Music\a.mp3".
    std::replace(p.begin(), p.end(), '\\', '/');
    // A drive-letter path cannot be resolved here; keep it as written (the
    // entry shows as missing rather than as a bogus path under base_dir).
    if (p.size() >= 2 && is_alpha(p[0]) && p[1] == ':') {
        out = std::move(p);
        return true;
    }
#endif
#ifdef _WIN32
    if (is_unc(p)) {
        out = normalize_unc(p);
        return true;
    }
    if (is_unc(base_dir) && !is_sep(p[0]) && !(p.size() >= 2 && p[1] == ':')) {
        std::string joined(base_dir);
        joined += '\\';
        joined += p;
        out = normalize_unc(joined);
        return true;
    }
#endif
    // join() keeps `p` when it is absolute (and, on Windows, applies the base
    // drive to a root-relative "\Music\a.mp3").
    out = paths::absolute(base_dir.empty() ? std::string_view(p) : std::string_view(paths::join(base_dir, p)));
    return !out.empty();
}

// ---------------------------------------------------------------------------
// M3U
// ---------------------------------------------------------------------------

// "#EXTINF:" payload: "<duration>[ attr=\"v\" ...],<display>".
void parse_extinf(std::string_view s, PlaylistEntry& e) {
    size_t comma = std::string_view::npos;
    bool quoted = false;
    for (size_t i = 0; i < s.size(); ++i) {
        if (s[i] == '"') quoted = !quoted;
        else if (s[i] == ',' && !quoted) {
            comma = i;
            break;
        }
    }
    std::string_view info = trim_sv(s.substr(0, comma));
    const size_t sp = info.find_first_of(" \t");
    if (sp != std::string_view::npos) info = info.substr(0, sp);  // IPTV-style attributes
    double d;
    e.duration = (parse_number(info, d) && d > 0) ? d : -1;
    if (comma != std::string_view::npos) {
        split_artist_title(s.substr(comma + 1), e.artist, e.title);
    } else {
        e.artist.clear();
        e.title.clear();
    }
}

// "#WP-CUE:<start>,<end>,<track_no>"
void parse_wp_cue(std::string_view s, PlaylistEntry& e) {
    const size_t c1 = s.find(',');
    if (c1 == std::string_view::npos) return;
    const size_t c2 = s.find(',', c1 + 1);
    if (c2 == std::string_view::npos) return;
    double start, end;
    int no;
    if (!parse_number(s.substr(0, c1), start) || !parse_number(s.substr(c1 + 1, c2 - c1 - 1), end) ||
        !parse_int(s.substr(c2 + 1), no))
        return;
    if (start < 0 || end < 0) return;
    e.cue = true;
    e.start = start;
    e.end = end > start ? end : 0;
    e.track_no = no > 0 ? no : 0;
}

// ---------------------------------------------------------------------------
// CUE
// ---------------------------------------------------------------------------

// TITLE / PERFORMER argument: "quoted" (to the last quote, so stray inner
// quotes survive) or the bare rest of the line.
std::string cue_string(std::string_view args) {
    args = trim_sv(args);
    if (!args.empty() && args.front() == '"') {
        const size_t last = args.rfind('"');
        args = last > 0 ? args.substr(1, last - 1) : args.substr(1);
    }
    return text::trim(args);
}

// FILE argument: "name with spaces.flac" WAVE, or name.flac WAVE.
std::string cue_file_name(std::string_view args) {
    args = trim_sv(args);
    if (!args.empty() && args.front() == '"') {
        const size_t close = args.find('"', 1);
        return std::string(close == std::string_view::npos ? args.substr(1) : args.substr(1, close - 1));
    }
    const size_t sp = args.find_last_of(" \t");
    if (sp != std::string_view::npos) args = trim_sv(args.substr(0, sp));  // drop the file type
    return std::string(args);
}

// "mm:ss:ff" (75 frames per second; minutes may exceed 99).
bool parse_msf(std::string_view s, double& out) {
    s = trim_sv(s);
    long long part[3] = {0, 0, 0};
    int n = 0;
    size_t i = 0;
    while (n < 3) {
        if (i >= s.size() || !is_digit(s[i])) return false;
        long long v = 0;
        for (; i < s.size() && is_digit(s[i]); ++i) {
            v = v * 10 + (s[i] - '0');
            if (v > 100000000) return false;
        }
        part[n++] = v;
        if (n < 3) {
            if (i >= s.size() || s[i] != ':') return false;
            ++i;
        }
    }
    if (i != s.size()) return false;
    out = double(part[0]) * 60.0 + double(part[1]) + double(part[2]) / 75.0;
    return true;
}

// Audio extensions tried when a cue's FILE does not exist (the sheet was made
// for a .wav that was later compressed, or the reverse).
const char* const kCueAltExts[] = {".flac", ".ape", ".wv", ".wav", ".tta", ".tak", ".m4a",  ".mp3",
                                   ".ogg",  ".opus", ".wma", ".aiff", ".aif", ".alac", ".mp4"};

std::string stem_lexical(std::string_view path) {
    const size_t slash = path.find_last_of("/\\");
    if (slash != std::string_view::npos) path.remove_prefix(slash + 1);
    const size_t dot = path.rfind('.');
    if (dot != std::string_view::npos && dot > 0) path = path.substr(0, dot);
    return std::string(path);
}

bool is_absolute_dir(const std::string& dir) {
#ifdef _WIN32
    return !dir.empty();  // paths::absolute() output
#else
    return !dir.empty() && dir[0] == '/';  // not a Windows "C:/..." kept as written
#endif
}

class CueFileResolver {
public:
    CueFileResolver(std::string cue_dir, std::string cue_stem) : cue_dir_(std::move(cue_dir)), cue_stem_(std::move(cue_stem)) {}

    std::string resolve(const std::string& name, bool single_file) {
        std::string p;
        if (!resolve_entry_path(name, cue_dir_, p)) return {};
        if (paths::is_file(p)) return p;
        const std::string stem = stem_lexical(p);
        const std::string_view ext = ext_view(p);
        if (!stem.empty()) {
            // Same folder as written, other extensions / letter case.
            const std::string dir = parent_dir(p);
            if (is_absolute_dir(dir)) {
                std::string found = find_stem(dir, stem, ext);
                if (!found.empty()) return found;
            }
            // FILE with a folder that no longer applies ("C:\CD\image.wav",
            // "..\rip\image.wav"): look next to the sheet.
            if (!cue_dir_.empty() && !paths::same_path(dir, cue_dir_)) {
                std::string here = paths::join(cue_dir_, stem + std::string(ext));
                if (paths::is_file(here)) return here;
                here = find_stem(cue_dir_, stem, ext);
                if (!here.empty()) return here;
            }
        }
        // A one-file sheet usually belongs to the audio file named like the
        // sheet itself ("Album.cue" + "Album.ape" while FILE says "CDImage.wav").
        if (single_file && !cue_stem_.empty() && !cue_dir_.empty()) {
            std::string found = find_stem(cue_dir_, cue_stem_, {});
            if (!found.empty()) return found;
        }
        return p;  // missing: kept so the UI can show it
    }

private:
    std::string find_stem(const std::string& dir, const std::string& stem, std::string_view orig_ext) {
        for (const char* ext : kCueAltExts) {
            if (iequals(ext, orig_ext)) continue;
            std::string cand = paths::join(dir, stem + ext);
            if (is_supported_audio(cand) && paths::is_file(cand)) return cand;
        }
        // Case-insensitive match ("CDImage.wav" vs "cdimage.FLAC" on
        // case-sensitive file systems).
        if (listed_dir_ != dir) {
            listed_dir_ = dir;
            listing_ = paths::list_files(dir, false, [](std::string_view f) { return is_supported_audio(f); });
        }
        const std::string want = text::fold_case(stem);
        std::string any;
        for (const std::string& f : listing_) {
            if (text::fold_case(stem_lexical(f)) != want) continue;
            if (iequals(ext_view(f), orig_ext)) return f;
            if (any.empty()) any = f;
        }
        return any;
    }

    std::string cue_dir_, cue_stem_;
    std::string listed_dir_;
    std::vector<std::string> listing_;
};

// ---------------------------------------------------------------------------
// Folder expansion
// ---------------------------------------------------------------------------

// Key under which two spellings of one file compare equal.
std::string path_key(std::string_view p) {
    std::string k(p);
#ifdef _WIN32
    for (char& c : k) c = c == '/' ? '\\' : lower_ascii(c);
#endif
    return k;
}

PlaylistEntry file_entry(std::string path) {
    PlaylistEntry e;
    e.path = std::move(path);
    return e;
}

template <class V>
void append_moved(V& out, V&& in) {
    if (out.empty()) {
        out = std::move(in);
        return;
    }
    out.reserve(out.size() + in.size());
    std::move(in.begin(), in.end(), std::back_inserter(out));
}

// One directory's files (natural order): cue sheets replace the audio files
// they reference, at the position of the first such file (or of the sheet).
// Consumes (moves from) files[begin, end).
void expand_dir_files(std::vector<std::string>& files, size_t begin, size_t end, std::vector<PlaylistEntry>& out) {
    bool any_cue = false;
    for (size_t i = begin; i < end && !any_cue; ++i) any_cue = is_cue_path(files[i]);
    if (!any_cue) {
        for (size_t i = begin; i < end; ++i) out.push_back(file_entry(std::move(files[i])));
        return;
    }

    struct Sheet {
        size_t pos;
        std::vector<PlaylistEntry> tracks;
    };
    std::vector<Sheet> sheets;
    std::unordered_map<std::string, size_t> covered;  // audio key → sheet index
    for (size_t i = begin; i < end; ++i) {
        if (!is_cue_path(files[i])) continue;
        std::vector<PlaylistEntry> tracks = load_playlist_file(files[i]);
        if (tracks.empty()) continue;
        std::vector<std::string> keys;
        bool new_file = false, any_exists = false;
        for (const PlaylistEntry& t : tracks) {
            std::string k = path_key(t.path);
            if (std::find(keys.begin(), keys.end(), k) != keys.end()) continue;
            if (!covered.count(k)) new_file = true;
            if (!any_exists) any_exists = paths::is_file(t.path);
            keys.push_back(std::move(k));
        }
        // Skip sheets for audio that is not there, and second copies of a
        // sheet (downloads often carry the same .cue in two encodings).
        if (!any_exists || !new_file) continue;
        for (std::string& k : keys) covered.emplace(std::move(k), sheets.size());
        sheets.push_back({i, std::move(tracks)});
    }

    std::vector<char> hidden(end - begin, 0);
    for (size_t i = begin; i < end; ++i) {
        if (is_cue_path(files[i])) continue;
        auto it = covered.find(path_key(files[i]));
        if (it == covered.end()) continue;
        hidden[i - begin] = 1;
        Sheet& s = sheets[it->second];
        s.pos = std::min(s.pos, i);
    }
    std::vector<size_t> order(sheets.size());
    for (size_t k = 0; k < order.size(); ++k) order[k] = k;
    std::stable_sort(order.begin(), order.end(), [&](size_t a, size_t b) { return sheets[a].pos < sheets[b].pos; });

    size_t next = 0;
    for (size_t i = begin; i < end; ++i) {
        while (next < order.size() && sheets[order[next]].pos == i) {
            std::vector<PlaylistEntry>& t = sheets[order[next]].tracks;
            out.insert(out.end(), std::make_move_iterator(t.begin()), std::make_move_iterator(t.end()));
            ++next;
        }
        if (!is_cue_path(files[i]) && !hidden[i - begin]) out.push_back(file_entry(std::move(files[i])));
    }
}

void expand_folder(const std::string& dir, std::vector<PlaylistEntry>& out) {
    std::vector<std::string> files =
        paths::list_files(dir, true, [](std::string_view p) { return is_cue_path(p) || is_supported_audio(p); });
    // list_files emits each directory's files contiguously.
    size_t i = 0;
    while (i < files.size()) {
        const std::string_view d = parent_view(files[i]);
        size_t j = i + 1;
        while (j < files.size() && parent_view(files[j]) == d) ++j;
        expand_dir_files(files, i, j, out);
        i = j;
    }
}

enum class Kind { M3u, Pls, Cue };

Kind sniff_kind(std::string_view text) {
    Kind kind = Kind::M3u;
    bool first = true, has_file = false, has_track = false;
    for_each_line(text, [&](std::string_view line) {
        if (first && iequals(line, "[playlist]")) kind = Kind::Pls;
        first = false;
        if (istarts_with(line, "FILE ")) has_file = true;
        if (istarts_with(line, "TRACK ")) has_track = true;
    });
    if (kind == Kind::M3u && has_file && has_track) kind = Kind::Cue;
    return kind;
}

void set_error(std::string* error, const char* msg) {
    if (!error) return;
    try {
        *error = msg;
    } catch (...) {
    }
}

}  // namespace

bool is_playlist_file(std::string_view path) {
    const std::string_view e = ext_view(path);
    return iequals(e, ".m3u") || iequals(e, ".m3u8") || iequals(e, ".pls") || iequals(e, ".cue");
}

std::vector<PlaylistEntry> parse_m3u(std::string_view utf8, const std::string& base_dir) {
    std::vector<PlaylistEntry> out;
    try {
        PlaylistEntry pending;
        std::string extart;
        std::string path;
        for_each_line(utf8, [&](std::string_view line) {
            if (line[0] == '#') {
                if (istarts_with(line, "#EXTINF:")) parse_extinf(line.substr(8), pending);
                else if (istarts_with(line, "#EXTALB:")) pending.album = text::trim(line.substr(8));
                else if (istarts_with(line, "#EXTART:")) extart = text::trim(line.substr(8));
                else if (istarts_with(line, "#WP-CUE:")) parse_wp_cue(line.substr(8), pending);
                return;  // #EXTM3U, #PLAYLIST, #EXTGRP, comments
            }
            if (resolve_entry_path(line, base_dir, path)) {
                pending.path = std::move(path);
                if (pending.artist.empty() && !extart.empty()) pending.artist = std::move(extart);
                out.push_back(std::move(pending));
            }
            // Hints only apply to the next path line (also when it is skipped).
            pending = PlaylistEntry();
            extart.clear();
        });
    } catch (...) {
        // Out of memory: return what was parsed.
    }
    return out;
}

std::vector<PlaylistEntry> parse_pls(std::string_view utf8, const std::string& base_dir) {
    std::vector<PlaylistEntry> out;
    try {
        struct Item {
            std::string file, title;
            double length = -1;
        };
        std::map<long long, Item> items;  // keyed by N, any order in the file
        for_each_line(utf8, [&](std::string_view line) {
            if (line[0] == '[' || line[0] == ';' || line[0] == '#') return;
            const size_t eq = line.find('=');
            if (eq == std::string_view::npos) return;
            const std::string_view key = trim_sv(line.substr(0, eq));
            const std::string_view value = trim_sv(line.substr(eq + 1));
            int field;  // 0 File, 1 Title, 2 Length
            std::string_view num;
            if (istarts_with(key, "File")) field = 0, num = key.substr(4);
            else if (istarts_with(key, "Title")) field = 1, num = key.substr(5);
            else if (istarts_with(key, "Length")) field = 2, num = key.substr(6);
            else return;
            if (num.empty() || num.size() > 9) return;
            long long n = 0;
            for (const char c : num) {
                if (!is_digit(c)) return;
                n = n * 10 + (c - '0');
            }
            Item& it = items[n];
            if (field == 0) it.file.assign(value);
            else if (field == 1) it.title.assign(value);
            else if (double d; parse_number(value, d)) it.length = d > 0 ? d : -1;
        });
        out.reserve(items.size());
        std::string path;
        for (auto& kv : items) {
            Item& it = kv.second;
            if (it.file.empty() || !resolve_entry_path(it.file, base_dir, path)) continue;
            PlaylistEntry e;
            e.path = std::move(path);
            split_artist_title(it.title, e.artist, e.title);
            e.duration = it.length;
            out.push_back(std::move(e));
        }
    } catch (...) {
    }
    return out;
}

std::vector<PlaylistEntry> parse_cue(std::string_view utf8, const std::string& cue_path) {
    std::vector<PlaylistEntry> out;
    try {
        struct Track {
            int number = 0;
            bool audio = true;
            std::string title, performer;
            double index0 = -1, index1 = -1;
            int file_at_track = -1;  // FILE current at the TRACK line
            int file = -1;           // FILE current at INDEX 01
        };
        std::vector<std::string> files;
        std::vector<Track> tracks;
        std::string album, disc_performer;

        for_each_line(utf8, [&](std::string_view line) {
            const size_t sp = line.find_first_of(" \t");
            const std::string_view cmd = line.substr(0, sp);
            const std::string_view args = sp == std::string_view::npos ? std::string_view() : trim_sv(line.substr(sp));
            Track* cur = tracks.empty() ? nullptr : &tracks.back();
            if (iequals(cmd, "FILE")) {
                files.push_back(cue_file_name(args));
            } else if (iequals(cmd, "TRACK")) {
                Track t;
                const size_t s2 = args.find_first_of(" \t");
                int no = 0;
                if (parse_int(args.substr(0, s2), no) && no > 0) t.number = no;
                const std::string_view type = s2 == std::string_view::npos ? std::string_view() : trim_sv(args.substr(s2));
                t.audio = type.empty() || iequals(type, "AUDIO");
                t.file_at_track = int(files.size()) - 1;
                tracks.push_back(std::move(t));
            } else if (iequals(cmd, "TITLE")) {
                (cur ? cur->title : album) = cue_string(args);
            } else if (iequals(cmd, "PERFORMER")) {
                (cur ? cur->performer : disc_performer) = cue_string(args);
            } else if (iequals(cmd, "INDEX") && cur) {
                const size_t s2 = args.find_first_of(" \t");
                int no;
                double t;
                if (s2 == std::string_view::npos || !parse_int(args.substr(0, s2), no) || !parse_msf(args.substr(s2), t))
                    return;
                if (no == 1) {
                    cur->index1 = t;
                    cur->file = int(files.size()) - 1;  // EAC gap layouts put INDEX 01 after the next FILE
                } else if (no == 0) {
                    cur->index0 = t;
                }
            }
            // REM, FLAGS, ISRC, CATALOG, PREGAP, POSTGAP, SONGWRITER: ignored.
        });

        // Usable tracks: a start (INDEX 01, else INDEX 00) inside a FILE.
        struct Usable {
            const Track* t;
            int file;
            double start;
        };
        std::vector<Usable> usable;
        usable.reserve(tracks.size());
        for (const Track& t : tracks) {
            if (t.index1 >= 0 && t.file >= 0) usable.push_back({&t, t.file, t.index1});
            else if (t.index0 >= 0 && t.file_at_track >= 0) usable.push_back({&t, t.file_at_track, t.index0});
        }
        if (usable.empty()) return out;

        const std::string abs_cue = cue_path.empty() ? std::string() : absolute_path(cue_path);
        CueFileResolver resolver(abs_cue.empty() ? std::string() : parent_dir(abs_cue),
                                 abs_cue.empty() ? std::string() : stem_lexical(abs_cue));
        std::vector<std::string> resolved(files.size());
        std::vector<char> done(files.size(), 0);
        const bool single = files.size() == 1;

        out.reserve(usable.size());
        for (size_t k = 0; k < usable.size(); ++k) {
            const Usable& u = usable[k];
            if (!u.t->audio) continue;
            const size_t f = size_t(u.file);
            if (!done[f]) {
                resolved[f] = resolver.resolve(files[f], single);
                done[f] = 1;
            }
            if (resolved[f].empty()) continue;
            PlaylistEntry e;
            e.path = resolved[f];
            e.cue = true;
            e.start = u.start;
            if (k + 1 < usable.size() && usable[k + 1].file == u.file && usable[k + 1].start > u.start)
                e.end = usable[k + 1].start;
            e.duration = e.end > 0 ? e.end - e.start : -1;
            e.track_no = u.t->number;
            if (!u.t->title.empty()) {
                e.title = u.t->title;
            } else {
                char buf[24];
                std::snprintf(buf, sizeof buf, "Track %02d", u.t->number);
                e.title = buf;
            }
            e.artist = u.t->performer.empty() ? disc_performer : u.t->performer;
            e.album = album;
            out.push_back(std::move(e));
        }
    } catch (...) {
    }
    return out;
}

std::vector<PlaylistEntry> load_playlist_file(const std::string& utf8_path, std::string* error) {
    if (error) error->clear();
    try {
        const std::string abs = absolute_path(utf8_path);
        int64_t size = 0, mtime = 0;
        if (abs.empty() || !paths::file_stat(abs, size, mtime)) {
            set_error(error, "playlist file not found");
            return {};
        }
        if (size > int64_t(kMaxPlaylistBytes)) {
            set_error(error, "playlist file is too large (over 16 MB)");
            return {};
        }
        std::string data;
        if (!paths::read_file(abs, data, kMaxPlaylistBytes)) {
            set_error(error, "cannot read playlist file");
            return {};
        }
        const std::string_view ext = ext_view(abs);
        std::string decoded;
        if (iequals(ext, ".m3u8") && data.find('\0') == std::string::npos && text::is_valid_utf8(data)) {
            decoded = std::move(data);  // the line reader drops a BOM
        } else {
            decoded = text::decode_auto(data);
            std::string().swap(data);
        }

        const std::string base = parent_dir(abs);
        Kind kind;
        if (iequals(ext, ".pls")) kind = Kind::Pls;
        else if (iequals(ext, ".cue")) kind = Kind::Cue;
        else if (iequals(ext, ".m3u") || iequals(ext, ".m3u8")) kind = Kind::M3u;
        else kind = sniff_kind(decoded);

        switch (kind) {
        case Kind::Pls: return parse_pls(decoded, base);
        case Kind::Cue: return parse_cue(decoded, abs);
        case Kind::M3u: break;
        }
        return parse_m3u(decoded, base);
    } catch (...) {
        set_error(error, "out of memory");
        return {};
    }
}

bool save_m3u8(const std::string& utf8_path, const std::vector<TrackInfo>& tracks, bool relative_paths,
               std::string* error) {
    if (error) error->clear();
    try {
        const std::string abs = absolute_path(utf8_path);
        if (abs.empty()) {
            set_error(error, "invalid playlist path");
            return false;
        }
        const std::string dir = parent_dir(abs);
        std::string prefix = dir;
        if (prefix.empty() || prefix.back() != kSep) prefix += kSep;

        auto append_clean = [](std::string& out, std::string_view s) {
            for (const char c : s) out.push_back(c == '\r' || c == '\n' ? ' ' : c);
        };

        std::string out;
        out.reserve(16 + tracks.size() * 160);
        out += "#EXTM3U";
        out += kNewline;
        std::string rel;
        for (const TrackInfo& t : tracks) {
            if (t.path.empty() || t.path.find_first_of("\r\n") != std::string::npos) continue;
            out += "#EXTINF:";
            out += std::to_string(t.duration > 0 && std::isfinite(t.duration) ? std::llround(t.duration) : -1LL);
            out += ',';
            append_clean(out, t.display_name());
            out += kNewline;
            if (!t.album.empty()) {
                out += "#EXTALB:";
                append_clean(out, t.album);
                out += kNewline;
            }
            if (t.cue) {
                out += "#WP-CUE:";
                append_seconds(out, t.start);
                out += ',';
                append_seconds(out, t.end);
                out += ',';
                out += std::to_string(t.track_no);
                out += kNewline;
            }
            rel.clear();
            if (relative_paths) {
                // Fast path for the usual already-normalised absolute path.
                if (t.path.size() > prefix.size() && t.path.compare(0, prefix.size(), prefix) == 0 &&
                    t.path.find("..", prefix.size()) == std::string::npos)
                    rel.assign(t.path, prefix.size(), std::string::npos);
                else
                    rel = paths::relative_to(t.path, dir);
            }
            if (!rel.empty()) {
                // "#1 Hit.mp3" would read back as a comment, " x.mp3" as "x.mp3".
                if (rel[0] == '#' || is_space(rel[0])) {
                    out += '.';
                    out += kSep;
                }
                out += rel;
            } else {
                out += t.path;
            }
            out += kNewline;
        }
        if (!paths::write_file_atomic(abs, out)) {
            set_error(error, "cannot write playlist file");
            return false;
        }
        return true;
    } catch (...) {
        set_error(error, "out of memory");
        return false;
    }
}

std::vector<PlaylistEntry> expand_paths(const std::vector<std::string>& utf8_paths) {
    std::vector<PlaylistEntry> out;
    try {
        for (const std::string& raw : utf8_paths) {
            if (raw.empty()) continue;
            std::string p = absolute_path(raw);
            if (p.empty()) continue;
            if (paths::is_dir(p)) {
                expand_folder(p, out);
            } else if (is_playlist_file(p)) {
                append_moved(out, load_playlist_file(p));
            } else if (is_supported_audio(p)) {
                out.push_back(file_entry(std::move(p)));
            }
        }
    } catch (...) {
        // Out of memory: return what was gathered.
    }
    return out;
}

}  // namespace wp
