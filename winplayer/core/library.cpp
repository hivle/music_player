#include "library.h"

#include "decoder.h"
#include "paths.h"
#include "playlist_io.h"
#include "text.h"

#include <algorithm>
#include <charconv>
#include <chrono>
#include <climits>
#include <cstring>
#include <cmath>
#include <mutex>
#include <new>
#include <thread>
#include <unordered_map>
#include <unordered_set>
#include <utility>

#ifdef _WIN32
#include <windows.h>
#endif

// Album grouping rules (Library::album_key), simple and deterministic:
//
//   * The "album folder" of a file is its parent folder, or the grandparent
//     when the parent is a disc folder ("CD1", "Disc 2", "disk-3", "CD 01 -
//     Live": cd/disc/disk, optional separators, 1-2 digits, then the end or a
//     non-alphanumeric character), so multi-disc albums ripped into
//     sub-folders stay one album.
//   * Album tag empty → "folder:" + album folder (compared like paths:
//     ASCII case-insensitive on Windows). Title = that folder's name.
//   * Album artist set → folded album artist + '\x1f' + folded album. Track
//     artists do not matter (compilations with an album artist, "feat."
//     tracks), nor do folders.
//   * Album artist empty → "dir:" + album folder + '\x1f' + folded
//     album: tracks with the same album title in the same album folder are one
//     album whatever their track artists (compilations without an album
//     artist). The same title in different folders gives different albums.
//
// Album artist shown: the album artist tag; else the track artist of more
// than half of the tracks that have one; else "Various Artists" (or "" when
// no track has an artist).
//
// Stable snapshot order: albums by artist (natural), title (natural), key;
// tracks inside an album by disc → track → file name (natural) → CUE start.

namespace wp {
namespace {

using Clock = std::chrono::steady_clock;

constexpr size_t kBatchTracks = 250;
constexpr auto kBatchInterval = std::chrono::milliseconds(300);
constexpr const char* kVarious = "Various Artists";
constexpr std::string_view kIndexHeader = "WPLIBINDEX 1";
constexpr size_t kIndexFields = 16;

// ---------------------------------------------------------------------------
// Keys and hashes
// ---------------------------------------------------------------------------

// Paths compare like paths::same_path on already-normalised absolute paths:
// ASCII case-insensitive with either separator on Windows, exact elsewhere.
inline char path_char(char c) {
#ifdef _WIN32
    if (c == '/') return '\\';
    if (c >= 'A' && c <= 'Z') return char(c + ('a' - 'A'));
#endif
    return c;
}

bool path_equal(std::string_view a, std::string_view b) {
    if (a.size() != b.size()) return false;
    for (size_t i = 0; i < a.size(); ++i)
        if (path_char(a[i]) != path_char(b[i])) return false;
    return true;
}

uint64_t mix64(uint64_t x) {  // splitmix64 finaliser
    x += 0x9E3779B97F4A7C15ull;
    x = (x ^ (x >> 30)) * 0xBF58476D1CE4E5B9ull;
    x = (x ^ (x >> 27)) * 0x94D049BB133111EBull;
    return x ^ (x >> 31);
}

// 64-bit string hash, 8 bytes per step. `as_path`: hashes path_char(c), so
// spellings that path_equal() accepts hash alike.
uint64_t fnv(std::string_view s, bool as_path) {
    uint64_t h = 0x9E3779B97F4A7C15ull ^ (uint64_t(s.size()) * 0xFF51AFD7ED558CCDull);
    size_t i = 0;
    unsigned char buf[8];
    while (i < s.size()) {
        const size_t n = std::min<size_t>(8, s.size() - i);
        uint64_t w;
#ifdef _WIN32
        const bool raw = !as_path;
#else
        const bool raw = true;  // path_char() is the identity
#endif
        if (raw && n == 8) {
            std::memcpy(&w, s.data() + i, 8);
        } else {
            for (size_t k = 0; k < 8; ++k) buf[k] = k < n ? uint8_t(as_path ? path_char(s[i + k]) : s[i + k]) : 0;
            std::memcpy(&w, buf, 8);
        }
        h = (h ^ w) * 0xC6A4A7935BD1E995ull;
        h ^= h >> 29;
        i += n;
    }
    return h;
}

int64_t to_ms(double seconds) {
    if (!(seconds > 0) || seconds > 1e9) return 0;  // also NaN
    return int64_t(std::llround(seconds * 1000.0));
}

// Identity of a track: path + CUE start (ms).
uint64_t track_hash(std::string_view path, double start) {
    return mix64(fnv(path, true) ^ mix64(uint64_t(to_ms(start))));
}

uint64_t album_hash(std::string_view key) { return mix64(fnv(key, false)); }

bool same_track_id(const TrackInfo& t, std::string_view path, double start) {
    return to_ms(t.start) == to_ms(start) && path_equal(t.path, path);
}

bool is_sep(char c) { return c == '/' || c == '\\'; }

// Lexical directory / file name split accepting both separators.
std::string_view parent_of(std::string_view p) {
    while (p.size() > 1 && is_sep(p.back())) p.remove_suffix(1);
    const size_t s = p.find_last_of("/\\");
    if (s == std::string_view::npos) return {};
    if (s == 0) return p.substr(0, 1);
    return p.substr(0, s);
}

std::string_view name_of(std::string_view p) {
    while (p.size() > 1 && is_sep(p.back())) p.remove_suffix(1);
    const size_t s = p.find_last_of("/\\");
    return s == std::string_view::npos ? p : p.substr(s + 1);
}

char lower(char c) { return (c >= 'A' && c <= 'Z') ? char(c + ('a' - 'A')) : c; }
bool is_digit(char c) { return c >= '0' && c <= '9'; }
bool is_alnum(char c) { return is_digit(c) || (lower(c) >= 'a' && lower(c) <= 'z'); }

// "CD1", "cd 2", "Disc 01", "DISK-3", "CD2 - Bonus": a disc sub-folder.
bool is_disc_folder(std::string_view name) {
    size_t i = 0;
    auto prefix = [&](std::string_view w) {
        if (name.size() < w.size()) return false;
        for (size_t k = 0; k < w.size(); ++k)
            if (lower(name[k]) != w[k]) return false;
        i = w.size();
        return true;
    };
    if (!prefix("disc") && !prefix("disk") && !prefix("cd")) return false;
    while (i < name.size() && (name[i] == ' ' || name[i] == '-' || name[i] == '_' || name[i] == '.')) ++i;
    const size_t d = i;
    while (i < name.size() && is_digit(name[i])) ++i;
    if (i == d || i - d > 2) return false;
    return i == name.size() || !is_alnum(name[i]);
}

// Folder that represents the album of a file (see the comment at the top).
std::string_view album_folder(std::string_view path) {
    std::string_view dir = parent_of(path);
    if (is_disc_folder(name_of(dir))) {
        const std::string_view up = parent_of(dir);
        if (!up.empty() && up != dir) dir = up;
    }
    return dir;
}

std::string fold(std::string_view s) { return text::fold_case(text::trim(s)); }

// Folder part of album keys: compared like paths (see path_char), which is
// also much cheaper than folding a long path.
void append_path_key(std::string& out, std::string_view dir) {
#ifdef _WIN32
    const size_t at = out.size();
    out.resize(at + dir.size());
    for (size_t i = 0; i < dir.size(); ++i) out[at + i] = path_char(dir[i]);
#else
    out.append(dir.data(), dir.size());
#endif
}

// Appends a byte string whose plain comparison orders like
// text::natural_compare on the already-folded input (same encoding as the
// playlist sort keys): each digit run becomes '0', its count of significant
// digits, then those digits.
void append_natural_key(std::string& out, std::string_view folded) {
    out.reserve(out.size() + folded.size() + 4);
    const size_t n = folded.size();
    size_t i = 0;
    while (i < n) {
        const char c = folded[i];
        if (!is_digit(c)) {
            out.push_back(c);
            ++i;
            continue;
        }
        size_t j = i;
        while (j < n && folded[j] == '0') ++j;
        size_t k = j;
        while (k < n && is_digit(folded[k])) ++k;
        out.push_back('0');
        out.push_back(char(std::min<size_t>(k - j, 255)));
        out.append(folded, j, k - j);
        i = k;
    }
}

std::string natural_key(std::string_view s) {
    std::string k;
    append_natural_key(k, text::fold_case(s));
    return k;
}

bool has_text(const std::string& s) {
    for (const char c : s)
        if (c != ' ' && c != '\t') return true;
    return false;
}

// ---------------------------------------------------------------------------
// Index serialisation (same escaping as the tag cache)
// ---------------------------------------------------------------------------

void append_escaped(std::string& out, std::string_view s) {
    for (const char c : s) {
        switch (c) {
        case '\\': out += "\\\\"; break;
        case '\t': out += "\\t"; break;
        case '\n': out += "\\n"; break;
        case '\r': out += "\\r"; break;
        default: out += c; break;
        }
    }
}

bool unescape(std::string_view in, std::string& out) {
    if (in.find('\\') == std::string_view::npos) {
        out.assign(in.data(), in.size());
        return true;
    }
    out.clear();
    out.reserve(in.size());
    for (size_t i = 0; i < in.size(); ++i) {
        const char c = in[i];
        if (c != '\\') {
            out += c;
            continue;
        }
        if (++i >= in.size()) return false;
        switch (in[i]) {
        case '\\': out += '\\'; break;
        case 't': out += '\t'; break;
        case 'n': out += '\n'; break;
        case 'r': out += '\r'; break;
        default: return false;
        }
    }
    return true;
}

template <class T>
void append_int(std::string& out, T v) {
    char buf[24];
    const auto res = std::to_chars(buf, buf + sizeof buf, v);
    out.append(buf, size_t(res.ptr - buf));
}

template <class T>
bool parse_int(std::string_view s, T& v) {
    if (s.empty()) return false;
    const auto res = std::from_chars(s.data(), s.data() + s.size(), v);
    return res.ec == std::errc() && res.ptr == s.data() + s.size();
}

// ---------------------------------------------------------------------------
// Track construction
// ---------------------------------------------------------------------------

void take_props(TrackInfo& t, const tags::TagResult& r) {
    t.album_artist = r.album_artist;
    t.year = r.year > 0 ? r.year : 0;
    t.disc_no = r.disc_no > 0 ? r.disc_no : 0;
    t.bitrate = r.bitrate > 0 ? r.bitrate : 0;
    t.sample_rate = r.sample_rate > 0 ? r.sample_rate : 0;
    t.channels = r.channels > 0 ? r.channels : 0;
    t.state = TrackInfo::State::Loaded;
}

TrackInfo track_from_tags(const std::string& path, const tags::TagResult& r) {
    TrackInfo t;
    t.path = path;
    t.title = r.title;  // empty → display_name() falls back to the file name
    t.artist = r.artist;
    t.album = r.album;
    t.track_no = r.track_no > 0 ? r.track_no : 0;
    t.duration = r.duration > 0 && std::isfinite(r.duration) ? r.duration : 0;
    take_props(t, r);
    return t;
}

// CUE sub-track: title / performer / album / number from the sheet, the rest
// (album artist, year, disc, audio properties) from the audio file's tags.
TrackInfo track_from_cue(const PlaylistEntry& e, const tags::TagResult& r) {
    TrackInfo t;
    t.path = e.path;
    t.cue = true;
    t.start = e.start > 0 && std::isfinite(e.start) ? e.start : 0;
    t.end = e.end > t.start && std::isfinite(e.end) ? e.end : 0;
    t.title = e.title;
    t.artist = e.artist.empty() ? r.artist : e.artist;
    t.album = e.album.empty() ? r.album : e.album;
    t.track_no = e.track_no > 0 ? e.track_no : 0;
    if (t.end > 0) t.duration = t.end - t.start;
    else if (r.duration > t.start && std::isfinite(r.duration)) t.duration = r.duration - t.start;
    take_props(t, r);
    return t;
}

bool same_track(const TrackInfo& a, const TrackInfo& b) {
    return a.path == b.path && a.title == b.title && a.artist == b.artist && a.album == b.album &&
           a.album_artist == b.album_artist && a.year == b.year && a.disc_no == b.disc_no && a.track_no == b.track_no &&
           to_ms(a.duration) == to_ms(b.duration) && a.cue == b.cue && to_ms(a.start) == to_ms(b.start) &&
           to_ms(a.end) == to_ms(b.end) && a.bitrate == b.bitrate && a.sample_rate == b.sample_rate &&
           a.channels == b.channels && a.state == b.state;
}

bool is_cue_file(std::string_view p) { return paths::extension_lower(p) == ".cue"; }

struct Cancelled {};

// Splits a folded query into terms (ASCII whitespace and U+3000).
std::vector<std::string> query_terms(std::string_view query) {
    std::string q = text::fold_case(query);
    for (size_t i = 0; (i = q.find("\xE3\x80\x80", i)) != std::string::npos;) q.replace(i, 3, " ");
    std::vector<std::string> terms;
    size_t i = 0;
    while (i < q.size()) {
        while (i < q.size() && (q[i] == ' ' || q[i] == '\t')) ++i;
        size_t j = i;
        while (j < q.size() && q[j] != ' ' && q[j] != '\t') ++j;
        if (j > i) terms.emplace_back(q, i, j - i);
        i = j;
    }
    return terms;
}

bool matches_all(const std::string& hay, const std::vector<std::string>& terms) {
    for (const std::string& t : terms)
        if (!text::contains_folded(hay, t)) return false;
    return true;
}

}  // namespace

// ---------------------------------------------------------------------------
// Impl
// ---------------------------------------------------------------------------

struct Library::Impl {
    struct Scanned {
        TrackInfo track;
        int64_t mtime = 0;
        uint64_t hash = 0;  // track_hash(path, start)
    };
    struct Chunk {
        std::vector<Scanned> tracks;
        bool finish = false;
        std::unordered_set<uint64_t> seen;  // track hashes of the whole scan (finish only)
    };
    struct Meta {               // parallel to Library::tracks_
        int64_t mtime = 0;      // file modification time (seconds)
        uint64_t hash = 0;      // track_hash(path, start)
        uint64_t album = 0;     // album_hash(album_key)
    };

    // --- scan thread ------------------------------------------------------
    std::thread worker;
    std::atomic<bool> cancel{false};
    std::atomic<bool> running{false};
    std::atomic<bool> finished{false};
    std::atomic<size_t> found{0};
    std::atomic<size_t> done{0};
    std::mutex mu;               // guards `pending`
    std::vector<Chunk> pending;  // in publication order

    // --- UI thread snapshot side tables -----------------------------------
    std::vector<Meta> meta;
    std::vector<std::pair<uint64_t, int>> lookup;   // (track hash, index), sorted
    std::unordered_map<uint64_t, int> album_index;   // album hash → index
    // Folded search text, built on first search after a change.
    mutable std::vector<std::string> track_hay, album_hay;
    mutable uint64_t track_hay_version = ~uint64_t(0), album_hay_version = ~uint64_t(0);

    // ---- scanning --------------------------------------------------------

    void publish(Chunk&& c, const std::function<void()>& notify) {
        bool was_empty;
        {
            std::lock_guard<std::mutex> lk(mu);
            was_empty = pending.empty();
            pending.push_back(std::move(c));
        }
        if (was_empty && notify) notify();
    }

    struct Item {
        std::string path;
        std::vector<PlaylistEntry> cue;  // empty = plain file
        std::string cue_file;            // the sheet, for CUE items
    };

    // Directory files [b, e) of `files` (natural order) → items. CUE sheets
    // hide the audio files they reference (playlist_io::expand_paths rules:
    // sheets whose audio is missing, or that add no new file, are skipped).
    void expand_dir(std::vector<std::string>& files, size_t b, size_t e, std::vector<Item>& items,
                    std::unordered_set<uint64_t>& covered_all) {
        bool any_cue = false;
        for (size_t i = b; i < e && !any_cue; ++i) any_cue = is_cue_file(files[i]);
        if (!any_cue) {
            for (size_t i = b; i < e; ++i) items.push_back({std::move(files[i]), {}, {}});
            return;
        }
        std::vector<std::string> covered;  // audio paths taken by sheets of this folder
        auto is_covered = [&](const std::string& p) {
            for (const std::string& c : covered)
                if (path_equal(c, p)) return true;
            return false;
        };
        for (size_t i = b; i < e; ++i) {
            if (cancel.load(std::memory_order_relaxed)) throw Cancelled{};
            if (!is_cue_file(files[i])) continue;
            std::vector<PlaylistEntry> entries = load_playlist_file(files[i]);
            // Group by audio file, keeping the sheet order.
            std::vector<Item> groups;
            for (PlaylistEntry& en : entries) {
                if (!en.cue) continue;
                Item* g = nullptr;
                for (Item& x : groups)
                    if (path_equal(x.path, en.path)) g = &x;
                if (!g) {
                    groups.push_back({en.path, {}, files[i]});
                    g = &groups.back();
                }
                g->cue.push_back(std::move(en));
            }
            bool any_exists = false, new_file = false;
            for (const Item& g : groups) {
                if (!is_covered(g.path)) new_file = true;
                if (!any_exists) any_exists = paths::is_file(g.path);
            }
            if (!any_exists || !new_file) continue;
            for (Item& g : groups) {
                if (is_covered(g.path)) continue;
                covered.push_back(g.path);
                covered_all.insert(fnv(g.path, true));
                if (is_supported_audio(g.path)) items.push_back(std::move(g));
            }
        }
        for (size_t i = b; i < e; ++i)
            if (!is_cue_file(files[i]) && !is_covered(files[i])) items.push_back({std::move(files[i]), {}, {}});
    }

    // `known`: track hash → mtime of the snapshot's tracks when the scan
    // started. A file with that mtime and a tag cache hit is unchanged: it is
    // only marked as seen, nothing is published for it. CUE sub-tracks use the
    // newer of the audio file's and the sheet's mtime, so an edited sheet is
    // published again. The value is mtime * 2 + (CUE sub-track ? 1 : 0), so a
    // file whose sheet appeared or vanished never counts as unchanged.
    using Known = std::unordered_map<uint64_t, int64_t>;
    static int64_t known_value(int64_t mtime, bool cue) { return int64_t(uint64_t(mtime) * 2u) + (cue ? 1 : 0); }

    void run(std::vector<std::string> folders, tags::TagCache* cache, std::function<void()> notify, Known known) {
#ifdef _WIN32
        // Background mode: low CPU, I/O and memory priority.
        SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
#endif
        try {
            scan(folders, cache, notify, known);
        } catch (...) {
            // Cancelled or out of memory: no finish marker, nothing is removed.
        }
#ifdef _WIN32
        SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END);
#endif
        running.store(false);
    }

    void scan(const std::vector<std::string>& folders, tags::TagCache* cache, const std::function<void()>& notify,
              const Known& known) {
        // 1. List audio files and cue sheets.
        std::vector<std::string> files;
        std::unordered_set<uint64_t> listed;  // overlapping folders list files twice
        const auto keep = [this](std::string_view p) {
            // list_files() swallows exceptions and returns early: a cheap way
            // to stop a long directory walk.
            if (cancel.load(std::memory_order_relaxed)) throw Cancelled{};
            return is_cue_file(p) || is_supported_audio(p);
        };
        for (const std::string& dir : folders) {
            if (dir.empty()) continue;
            std::vector<std::string> v = paths::list_files(dir, true, keep);
            if (cancel.load()) return;
            files.reserve(files.size() + v.size());
            for (std::string& f : v)
                if (listed.insert(fnv(f, true)).second) files.push_back(std::move(f));
        }
        std::unordered_set<uint64_t>().swap(listed);

        // 2. Expand cue sheets per directory (list_files keeps each
        //    directory's files contiguous).
        std::vector<Item> items;
        std::unordered_set<uint64_t> covered_all;
        for (size_t i = 0; i < files.size();) {
            const std::string_view d = parent_of(files[i]);
            size_t j = i + 1;
            while (j < files.size() && parent_of(files[j]) == d) ++j;
            expand_dir(files, i, j, items, covered_all);
            i = j;
        }
        std::vector<std::string>().swap(files);
        if (!covered_all.empty()) {
            // A sheet may reference audio in another folder.
            items.erase(std::remove_if(items.begin(), items.end(),
                                       [&](const Item& it) {
                                           return it.cue.empty() && covered_all.count(fnv(it.path, true)) != 0;
                                       }),
                        items.end());
        }
        found.store(items.size());

        // 3. Tags (cache first), published in batches.
        auto seen = std::unordered_set<uint64_t>();
        seen.reserve(items.size() + items.size() / 4);
        Chunk batch;
        auto last = Clock::now();
        auto add = [&](TrackInfo&& t, int64_t mtime) {
            const uint64_t h = track_hash(t.path, t.start);
            if (!seen.insert(h).second) return;
            batch.tracks.push_back({std::move(t), mtime, h});
        };
        for (Item& it : items) {
            if (cancel.load(std::memory_order_relaxed)) return;
            int64_t size = 0, mtime = 0;
            if (paths::file_stat(it.path, size, mtime)) {
                tags::TagResult r;
                const bool hit = cache && cache->lookup(it.path, size, mtime, r);
                if (!hit) {
                    r = tags::read(it.path);
                    // Unreadable files (locked, not audio) are retried next time.
                    if (cache && r.ok) cache->store(it.path, size, mtime, r);
                }
                if (it.cue.empty()) {
                    const uint64_t h = track_hash(it.path, 0);
                    const auto k = hit ? known.find(h) : known.end();
                    if (k != known.end() && k->second == known_value(mtime, false)) seen.insert(h);  // unchanged
                    else add(track_from_tags(it.path, r), mtime);
                } else {
                    int64_t cue_size = 0, cue_mtime = 0;
                    if (paths::file_stat(it.cue_file, cue_size, cue_mtime)) mtime = std::max(mtime, cue_mtime);
                    bool unchanged = hit;
                    for (size_t k = 0; k < it.cue.size() && unchanged; ++k) {
                        const auto f = known.find(track_hash(it.cue[k].path, it.cue[k].start));
                        unchanged = f != known.end() && f->second == known_value(mtime, true);
                    }
                    if (unchanged) {
                        for (const PlaylistEntry& e : it.cue) seen.insert(track_hash(e.path, e.start));
                    } else {
                        for (const PlaylistEntry& e : it.cue) add(track_from_cue(e, r), mtime);
                    }
                }
            }
            done.fetch_add(1);
            const auto now = Clock::now();
            if (batch.tracks.size() >= kBatchTracks || (!batch.tracks.empty() && now - last >= kBatchInterval)) {
                publish(std::move(batch), notify);
                batch = Chunk();
                last = now;
            }
        }
        if (cancel.load()) return;
        if (!batch.tracks.empty()) publish(std::move(batch), notify);
        Chunk fin;
        fin.finish = true;
        fin.seen = std::move(seen);
        finished.store(true);
        publish(std::move(fin), notify);
    }

    void stop() {
        cancel.store(true);
        if (worker.joinable()) {
            if (worker.get_id() == std::this_thread::get_id()) return;  // from notify: cannot join itself
            worker.join();
        }
    }

    // ---- snapshot helpers (UI thread) -----------------------------------

    // `added`: tracks appended since `lookup` was built (during a merge).
    int find(const std::vector<TrackInfo>& tracks, uint64_t h, std::string_view path, double start,
             const std::unordered_multimap<uint64_t, int>* added = nullptr) const {
        auto it = std::lower_bound(lookup.begin(), lookup.end(), std::make_pair(h, INT_MIN));
        for (; it != lookup.end() && it->first == h; ++it) {
            const int i = it->second;
            if (size_t(i) < tracks.size() && same_track_id(tracks[size_t(i)], path, start)) return i;
        }
        if (added) {
            const auto range = added->equal_range(h);
            for (auto a = range.first; a != range.second; ++a)
                if (size_t(a->second) < tracks.size() && same_track_id(tracks[size_t(a->second)], path, start))
                    return a->second;
        }
        return -1;
    }

    void rebuild_lookup() {
        lookup.clear();
        lookup.reserve(meta.size());
        for (size_t i = 0; i < meta.size(); ++i) lookup.emplace_back(meta[i].hash, int(i));
        std::sort(lookup.begin(), lookup.end());
    }

    static Meta make_meta(const TrackInfo& t, int64_t mtime, uint64_t hash) {
        return {mtime, hash, album_hash(Library::album_key(t))};
    }
    static Meta make_meta(const TrackInfo& t, int64_t mtime) {
        return make_meta(t, mtime, track_hash(t.path, t.start));
    }
};

// ---------------------------------------------------------------------------
// Library
// ---------------------------------------------------------------------------

Library::Library() : impl_(new Impl) {}

Library::~Library() { impl_->stop(); }

void Library::set_folders(std::vector<std::string> utf8_dirs) { folders_ = std::move(utf8_dirs); }

std::string Library::album_key(const TrackInfo& t) {
    try {
        const std::string album = fold(t.album);
        const std::string_view dir = album_folder(t.path);
        std::string key;
        if (album.empty()) {
            key = "folder:";
            append_path_key(key, dir);
            return key;
        }
        if (has_text(t.album_artist)) {
            key = fold(t.album_artist);
        } else {
            key = "dir:";
            append_path_key(key, dir);
        }
        key += '\x1f';
        key += album;
        return key;
    } catch (...) {
        return {};  // out of memory
    }
}

int Library::album_of_track(int track_index) const {
    if (track_index < 0 || size_t(track_index) >= track_album_.size()) return -1;
    return track_album_[size_t(track_index)];
}

int Library::find_album(std::string_view key) const {
    const auto it = impl_->album_index.find(album_hash(key));
    if (it == impl_->album_index.end() || albums_[size_t(it->second)].key != key) return -1;
    return it->second;
}

int Library::find_track(std::string_view path, double cue_start) const {
    if (path.empty()) return -1;
    int i = impl_->find(tracks_, track_hash(path, cue_start), path, cue_start);
    if (i >= 0) return i;
    // Another spelling of the same file ("..", "./", separators).
    const std::string abs = paths::absolute(path);
    if (abs.empty() || abs == path) return -1;
    return impl_->find(tracks_, track_hash(abs, cue_start), abs, cue_start);
}

std::vector<int> Library::sorted_albums(AlbumSort sort) const {
    try {
        std::vector<int> idx(albums_.size());
        for (size_t i = 0; i < idx.size(); ++i) idx[i] = int(i);
        // albums_ is already in artist → title order: stable sorts on the primary
        // key keep that as the tie-break.
        auto by = [&](auto less) {
            std::stable_sort(idx.begin(), idx.end(),
                             [&](int a, int b) { return less(albums_[size_t(a)], albums_[size_t(b)]); });
        };
        switch (sort) {
        case AlbumSort::Artist:
            by([](const Album& a, const Album& b) {
                const int c = text::natural_compare(a.artist, b.artist);
                if (c != 0) return c < 0;
                return a.year < b.year;
            });
            break;
        case AlbumSort::Title:
            by([](const Album& a, const Album& b) { return text::natural_compare(a.title, b.title) < 0; });
            break;
        case AlbumSort::Year:
            by([](const Album& a, const Album& b) { return a.year > b.year; });
            break;
        case AlbumSort::RecentlyAdded:
            by([](const Album& a, const Album& b) { return a.added > b.added; });
            break;
        }
        return idx;
    } catch (...) {
        return {};  // out of memory
    }
}

std::vector<int> Library::search_tracks(std::string_view query) const {
    try {
        std::vector<int> out;
        const std::vector<std::string> terms = query_terms(query);
        if (terms.empty()) {
            out.resize(tracks_.size());
            for (size_t i = 0; i < out.size(); ++i) out[i] = int(i);
            return out;
        }
        auto& hay = impl_->track_hay;
        if (impl_->track_hay_version != version_ || hay.size() != tracks_.size()) {
            hay.clear();
            hay.reserve(tracks_.size());
            std::string s;
            for (const TrackInfo& t : tracks_) {
                s.clear();
                s += t.title;
                s += '\x1f';
                s += t.artist;
                s += '\x1f';
                s += t.album_artist;
                s += '\x1f';
                s += t.album;
                s += '\x1f';
                s += name_of(t.path);
                hay.push_back(text::fold_case(s));
            }
            impl_->track_hay_version = version_;
        }
        for (size_t i = 0; i < hay.size(); ++i)
            if (matches_all(hay[i], terms)) out.push_back(int(i));
        return out;
    } catch (...) {
        return {};  // out of memory
    }
}

std::vector<int> Library::search_albums(std::string_view query) const {
    try {
        std::vector<int> out;
        const std::vector<std::string> terms = query_terms(query);
        if (terms.empty()) {
            out.resize(albums_.size());
            for (size_t i = 0; i < out.size(); ++i) out[i] = int(i);
            return out;
        }
        auto& hay = impl_->album_hay;
        if (impl_->album_hay_version != version_ || hay.size() != albums_.size()) {
            hay.clear();
            hay.reserve(albums_.size());
            std::string s;
            for (const Album& a : albums_) {
                s.clear();
                s += a.title;
                s += '\x1f';
                s += a.artist;
                for (const int ti : a.tracks) {
                    s += '\x1f';
                    s += tracks_[size_t(ti)].title;
                }
                hay.push_back(text::fold_case(s));
            }
            impl_->album_hay_version = version_;
        }
        for (size_t i = 0; i < hay.size(); ++i)
            if (matches_all(hay[i], terms)) out.push_back(int(i));
        return out;
    } catch (...) {
        return {};  // out of memory
    }
}

// ---------------------------------------------------------------------------
// Scanning
// ---------------------------------------------------------------------------

void Library::start_scan(tags::TagCache* cache, std::function<void()> notify) {
    Impl& m = *impl_;
    if (m.worker.joinable() && m.worker.get_id() == std::this_thread::get_id()) return;  // from notify
    m.stop();
    m.cancel.store(false);
    m.finished.store(false);
    m.found.store(0);
    m.done.store(0);
    m.running.store(true);
    try {
        Impl::Known known;
        known.reserve(tracks_.size());
        for (size_t i = 0; i < tracks_.size() && i < m.meta.size(); ++i)
            known.emplace(m.meta[i].hash, Impl::known_value(m.meta[i].mtime, tracks_[i].cue));
        m.worker = std::thread(
            [&m, folders = folders_, cache, notify = std::move(notify), known = std::move(known)]() mutable {
                m.run(std::move(folders), cache, std::move(notify), std::move(known));
            });
    } catch (...) {
        m.running.store(false);
    }
}

void Library::cancel_scan() { impl_->stop(); }

bool Library::scanning() const { return impl_->running.load(); }

Library::Progress Library::progress() const {
    Progress p;
    p.files_found = impl_->found.load();
    p.files_done = impl_->done.load();
    p.finished = impl_->finished.load();
    return p;
}

bool Library::apply_scan_results() {
    Impl& m = *impl_;
    std::vector<Impl::Chunk> chunks;
    {
        std::lock_guard<std::mutex> lk(m.mu);
        if (m.pending.empty()) return false;
        chunks.swap(m.pending);
    }
    bool changed = false;
    std::unordered_multimap<uint64_t, int> added;  // appended during this merge
    try {
        for (Impl::Chunk& c : chunks) {
            for (Impl::Scanned& s : c.tracks) {
                const uint64_t h = s.hash;
                const int i = m.find(tracks_, h, s.track.path, s.track.start, &added);
                if (i >= 0) {
                    TrackInfo& cur = tracks_[size_t(i)];
                    if (same_track(cur, s.track) && m.meta[size_t(i)].mtime == s.mtime) continue;
                    cur = std::move(s.track);
                    m.meta[size_t(i)] = Impl::make_meta(cur, s.mtime, h);
                } else {
                    m.meta.push_back(Impl::make_meta(s.track, s.mtime, h));
                    try {
                        tracks_.push_back(std::move(s.track));
                    } catch (...) {
                        m.meta.pop_back();
                        throw;
                    }
                    added.emplace(h, int(tracks_.size() - 1));
                }
                changed = true;
            }
            if (c.finish) {
                size_t w = 0;
                for (size_t r = 0; r < tracks_.size(); ++r) {
                    if (!c.seen.count(m.meta[r].hash)) continue;
                    if (w != r) {
                        tracks_[w] = std::move(tracks_[r]);
                        m.meta[w] = m.meta[r];
                    }
                    ++w;
                }
                if (w != tracks_.size()) {
                    tracks_.erase(tracks_.begin() + ptrdiff_t(w), tracks_.end());
                    m.meta.resize(w);
                    m.rebuild_lookup();
                    added.clear();
                    changed = true;
                }
            }
        }
    } catch (...) {
        // Out of memory mid-merge: rebuild from what is there.
        changed = true;
        m.meta.resize(std::min(m.meta.size(), tracks_.size()));
        while (m.meta.size() < tracks_.size()) m.meta.push_back(Impl::make_meta(tracks_[m.meta.size()], 0));
    }
    if (!changed) return false;
    rebuild_albums();
    ++version_;
    return true;
}

// Groups tracks_ into albums, puts albums and tracks in the stable order and
// rebuilds every lookup table. tracks_ and impl_->meta must be parallel.
void Library::rebuild_albums() {
    Impl& m = *impl_;
    const size_t n = tracks_.size();
    std::vector<Album> albums;
    std::vector<std::vector<int>> members;  // old track indices per album
    std::unordered_map<uint64_t, int> by_album;
    try {
        by_album.reserve(n / 4 + 16);
        for (size_t i = 0; i < n; ++i) {
            const auto [it, inserted] = by_album.try_emplace(m.meta[i].album, int(albums.size()));
            if (inserted) {
                albums.emplace_back();
                members.emplace_back();
            }
            members[size_t(it->second)].push_back(int(i));
        }

        // Per album: track order and fields.
        for (size_t a = 0; a < albums.size(); ++a) {
            std::vector<int>& mem = members[a];
            std::sort(mem.begin(), mem.end(), [&](int x, int y) {
                const TrackInfo& p = tracks_[size_t(x)];
                const TrackInfo& q = tracks_[size_t(y)];
                if (p.disc_no != q.disc_no) return p.disc_no < q.disc_no;
                if (p.track_no != q.track_no) return p.track_no < q.track_no;
                if (const int c = text::natural_compare(name_of(p.path), name_of(q.path)); c != 0) return c < 0;
                if (p.path != q.path) return p.path < q.path;
                return p.start < q.start;
            });
            Album& al = albums[a];
            const TrackInfo& first = tracks_[size_t(mem.front())];
            al.key = album_key(first);
            al.cover_path = first.path;
            al.title = text::trim(first.album);
            if (al.title.empty()) al.title = std::string(name_of(album_folder(first.path)));
            std::string album_artist;
            for (const int ti : mem) {
                const TrackInfo& t = tracks_[size_t(ti)];
                if (album_artist.empty() && has_text(t.album_artist)) album_artist = text::trim(t.album_artist);
                al.year = std::max(al.year, t.year);
                al.duration += t.duration;
                al.added = std::max(al.added, m.meta[size_t(ti)].mtime);
            }
            if (!album_artist.empty()) {
                al.artist = std::move(album_artist);
                continue;
            }
            // Majority track artist, else "Various Artists". Count exact
            // spellings first (usually one or two per album), then merge
            // spellings that fold to the same text.
            size_t with_artist = 0;
            std::vector<std::pair<int, size_t>> spellings;  // (first track, count)
            for (const int ti : mem) {
                const std::string& ar = tracks_[size_t(ti)].artist;
                if (!has_text(ar)) continue;
                ++with_artist;
                auto it = std::find_if(spellings.begin(), spellings.end(),
                                       [&](const auto& sp) { return tracks_[size_t(sp.first)].artist == ar; });
                if (it == spellings.end()) spellings.emplace_back(ti, 1);
                else ++it->second;
            }
            if (with_artist == 0) continue;
            std::vector<std::pair<std::string, size_t>> folded;  // (folded, count), first spelling wins
            std::vector<int> first_track;
            for (const auto& sp : spellings) {
                std::string f = fold(tracks_[size_t(sp.first)].artist);
                auto it = std::find_if(folded.begin(), folded.end(), [&](const auto& x) { return x.first == f; });
                if (it == folded.end()) {
                    folded.emplace_back(std::move(f), sp.second);
                    first_track.push_back(sp.first);
                } else {
                    it->second += sp.second;
                }
            }
            size_t best = 0;
            for (size_t k = 1; k < folded.size(); ++k)
                if (folded[k].second > folded[best].second) best = k;
            if (folded[best].second * 2 > with_artist)
                al.artist = text::trim(tracks_[size_t(first_track[best])].artist);
            else
                al.artist = kVarious;
        }

        // Album order: artist → title → key, on precomputed natural keys.
        std::vector<std::pair<std::string, std::string>> sort_keys(albums.size());
        for (size_t a = 0; a < albums.size(); ++a) {
            sort_keys[a].first = natural_key(albums[a].artist);
            sort_keys[a].second = natural_key(albums[a].title);
        }
        std::vector<int> order(albums.size());
        for (size_t i = 0; i < order.size(); ++i) order[i] = int(i);
        std::sort(order.begin(), order.end(), [&](int x, int y) {
            const auto& p = sort_keys[size_t(x)];
            const auto& q = sort_keys[size_t(y)];
            if (const int c = p.first.compare(q.first); c != 0) return c < 0;
            if (const int c = p.second.compare(q.second); c != 0) return c < 0;
            return albums[size_t(x)].key < albums[size_t(y)].key;
        });

        // Lay the tracks out in album order.
        std::vector<TrackInfo> tracks;
        std::vector<Impl::Meta> meta;
        std::vector<Album> sorted;
        std::vector<int> track_album;
        tracks.reserve(n);
        meta.reserve(n);
        sorted.reserve(albums.size());
        track_album.reserve(n);
        for (size_t a = 0; a < albums.size(); ++a) albums[a].tracks.reserve(members[a].size());
        // From here on nothing allocates, so tracks_ is never left half moved.
        for (const int a : order) {
            Album al = std::move(albums[size_t(a)]);
            const int ai = int(sorted.size());
            for (const int ti : members[size_t(a)]) {
                al.tracks.push_back(int(tracks.size()));
                track_album.push_back(ai);
                tracks.push_back(std::move(tracks_[size_t(ti)]));
                meta.push_back(m.meta[size_t(ti)]);
            }
            sorted.push_back(std::move(al));
        }
        tracks_.swap(tracks);
        m.meta.swap(meta);
        albums_.swap(sorted);
        track_album_.swap(track_album);
    } catch (...) {
        // Out of memory: keep tracks_ as they are, without albums.
        albums_.clear();
        track_album_.assign(tracks_.size(), -1);
    }
    try {
        m.rebuild_lookup();
        m.album_index.clear();
        m.album_index.reserve(albums_.size());
        for (size_t a = 0; a < albums_.size(); ++a) m.album_index.emplace(album_hash(albums_[a].key), int(a));
    } catch (...) {
        m.lookup.clear();
        m.album_index.clear();
    }
    std::vector<std::string>().swap(m.track_hay);
    std::vector<std::string>().swap(m.album_hay);
}

// ---------------------------------------------------------------------------
// Index file
//   WPLIBINDEX 1
//   path mtime cue start_ms end_ms title artist album album_artist year disc
//   track duration_ms bitrate sample_rate channels      (tab-separated, \-escaped)
// ---------------------------------------------------------------------------

bool Library::save_index(const std::string& utf8_file) const {
    try {
        std::string out;
        out.reserve(kIndexHeader.size() + 1 + tracks_.size() * 160);
        out.append(kIndexHeader.data(), kIndexHeader.size());
        out += '\n';
        for (size_t i = 0; i < tracks_.size(); ++i) {
            const TrackInfo& t = tracks_[i];
            append_escaped(out, t.path);
            out += '\t';
            append_int(out, i < impl_->meta.size() ? impl_->meta[i].mtime : int64_t(0));
            out += '\t';
            out += t.cue ? '1' : '0';
            out += '\t';
            append_int(out, to_ms(t.start));
            out += '\t';
            append_int(out, to_ms(t.end));
            for (const std::string* s : {&t.title, &t.artist, &t.album, &t.album_artist}) {
                out += '\t';
                append_escaped(out, *s);
            }
            for (const int v : {t.year, t.disc_no, t.track_no}) {
                out += '\t';
                append_int(out, std::max(0, v));
            }
            out += '\t';
            append_int(out, to_ms(t.duration));
            for (const int v : {t.bitrate, t.sample_rate, t.channels}) {
                out += '\t';
                append_int(out, std::max(0, v));
            }
            out += '\n';
        }
        return paths::write_file_atomic(utf8_file, out);
    } catch (...) {
        return false;
    }
}

bool Library::load_index(const std::string& utf8_file) {
    try {
        std::string data;
        if (!paths::read_file(utf8_file, data)) return false;
        const std::string_view all(data);
        size_t eol = all.find('\n');
        std::string_view header = all.substr(0, eol);
        if (!header.empty() && header.back() == '\r') header.remove_suffix(1);
        if (header != kIndexHeader) return false;

        std::vector<TrackInfo> tracks;
        std::vector<Impl::Meta> meta;
        tracks.reserve(size_t(std::count(data.begin(), data.end(), '\n')));
        meta.reserve(tracks.capacity());
        std::unordered_set<uint64_t> seen;
        seen.reserve(tracks.capacity());
        std::string_view f[kIndexFields];
        while (eol != std::string_view::npos) {
            const size_t start = eol + 1;
            eol = all.find('\n', start);
            if (eol == std::string_view::npos) break;  // cut short by a crash
            std::string_view line = all.substr(start, eol - start);
            if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
            size_t n = 0, pos = 0;
            for (;;) {
                const size_t tab = line.find('\t', pos);
                if (n == kIndexFields) {
                    n = kIndexFields + 1;
                    break;
                }
                f[n++] = line.substr(pos, tab == std::string_view::npos ? std::string_view::npos : tab - pos);
                if (tab == std::string_view::npos) break;
                pos = tab + 1;
            }
            if (n != kIndexFields) continue;
            TrackInfo t;
            int64_t mtime = 0, start_ms = 0, end_ms = 0, dur_ms = 0;
            if (!unescape(f[0], t.path) || t.path.empty() || !text::is_valid_utf8(t.path)) continue;
            if (!parse_int(f[1], mtime) || (f[2] != "0" && f[2] != "1")) continue;
            t.cue = f[2] == "1";
            if (!parse_int(f[3], start_ms) || !parse_int(f[4], end_ms) || start_ms < 0 || end_ms < 0) continue;
            if (!unescape(f[5], t.title) || !unescape(f[6], t.artist) || !unescape(f[7], t.album) ||
                !unescape(f[8], t.album_artist))
                continue;
            if (!text::is_valid_utf8(t.title) || !text::is_valid_utf8(t.artist) || !text::is_valid_utf8(t.album) ||
                !text::is_valid_utf8(t.album_artist))
                continue;
            if (!parse_int(f[9], t.year) || !parse_int(f[10], t.disc_no) || !parse_int(f[11], t.track_no) ||
                !parse_int(f[12], dur_ms) || !parse_int(f[13], t.bitrate) || !parse_int(f[14], t.sample_rate) ||
                !parse_int(f[15], t.channels))
                continue;
            if (t.year < 0 || t.disc_no < 0 || t.track_no < 0 || dur_ms < 0 || t.bitrate < 0 || t.sample_rate < 0 ||
                t.channels < 0)
                continue;
            if (start_ms > int64_t(1e12) || end_ms > int64_t(1e12) || dur_ms > int64_t(1e12)) continue;
            if (t.cue) {
                t.start = double(start_ms) / 1000.0;
                t.end = end_ms > start_ms ? double(end_ms) / 1000.0 : 0;
            }
            t.duration = double(dur_ms) / 1000.0;
            t.state = TrackInfo::State::Loaded;
            Impl::Meta mt = Impl::make_meta(t, mtime);
            if (!seen.insert(mt.hash).second) continue;  // duplicate line
            tracks.push_back(std::move(t));
            meta.push_back(mt);
        }
        tracks_.swap(tracks);
        impl_->meta.swap(meta);
        rebuild_albums();
        ++version_;
        return true;
    } catch (...) {
        return false;
    }
}

}  // namespace wp
