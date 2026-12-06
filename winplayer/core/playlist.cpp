#include "playlist.h"

#include "paths.h"
#include "text.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <climits>
#include <cmath>
#include <cstdint>
#include <iterator>
#include <numeric>
#include <unordered_set>
#include <utility>

namespace wp {
namespace {

constexpr uint64_t kGolden = 0x9E3779B97F4A7C15ull;
constexpr size_t kNpos = size_t(-1);

std::atomic<uint64_t> g_next_id{1};

using State = TrackInfo::State;
using IndexTable = std::vector<std::pair<uint64_t, int>>;

// splitmix64: tiny, fast, good enough for shuffling a playlist.
uint64_t next_random(uint64_t& state) {
    uint64_t z = (state += kGolden);
    z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ull;
    z = (z ^ (z >> 27)) * 0x94D049BB133111EBull;
    return z ^ (z >> 31);
}

// Uniform enough in [0, n) for n > 0 (modulo bias ~ n / 2^64).
size_t random_below(uint64_t& state, size_t n) { return size_t(next_random(state) % n); }

template <class T>
void shuffle_vector(std::vector<T>& v, uint64_t& rng) {
    for (size_t i = v.size(); i > 1; --i) std::swap(v[i - 1], v[random_below(rng, i)]);
}

void table_put(IndexTable& table, unsigned shift, uint64_t id, int index) {
    const size_t mask = table.size() - 1;
    size_t h = size_t((id * kGolden) >> shift);
    while (table[h].first != 0) h = (h + 1) & mask;
    table[h] = {id, index};
}

// Table size for n ids: power of two, load factor <= 2/3.
size_t table_capacity(size_t n, unsigned& bits) {
    size_t cap = 16;
    bits = 4;
    while (cap < n + n / 2 + 1) {
        cap <<= 1;
        ++bits;
    }
    return cap;
}

std::string_view file_name_view(std::string_view path) {
    const size_t slash = path.find_last_of("/\\");
    if (slash != std::string_view::npos) path.remove_prefix(slash + 1);
    return path;
}

std::string_view stem_view(std::string_view path) {
    path = file_name_view(path);
    const size_t dot = path.rfind('.');
    if (dot != std::string_view::npos && dot > 0) path = path.substr(0, dot);
    return path;
}

// True for an absolute path with no ".", ".." or empty components, i.e. what
// paths::absolute() would return unchanged. Avoids a filesystem::path round
// trip per item when deduplicating large lists.
bool looks_normalized(std::string_view p) {
#ifdef _WIN32
    // "C:\..." or UNC "\\server\share\..." (which paths::absolute() would
    // not keep intact).
    const char sep = '\\';
    if (p.find('/') != std::string_view::npos) return false;
    size_t i;
    if (p.size() >= 4 && ((p[0] >= 'a' && p[0] <= 'z') || (p[0] >= 'A' && p[0] <= 'Z')) && p[1] == ':' && p[2] == sep)
        i = 3;
    else if (p.size() >= 3 && p[0] == sep && p[1] == sep)
        i = 2;
    else
        return false;
#else
    const char sep = '/';
    if (p.size() < 2 || p[0] != sep) return false;
    size_t i = 1;
#endif
    while (i <= p.size()) {
        size_t j = p.find(sep, i);
        if (j == std::string_view::npos) j = p.size();
        const std::string_view c = p.substr(i, j - i);
        if (c.empty() || c == "." || c == "..") return false;
        i = j + 1;
    }
    return true;
}

std::string dedupe_key(const TrackInfo& t) {
    std::string k = looks_normalized(t.path) ? t.path : paths::absolute(t.path);
    if (k.empty()) k = t.path;
#ifdef _WIN32
    for (char& c : k) c = c == '/' ? '\\' : ((c >= 'A' && c <= 'Z') ? char(c + 32) : c);
#endif
    if (t.cue) {
        // Millisecond resolution: a sheet re-read from our own #WP-CUE
        // (microseconds) matches the original 1/75 s values.
        k += '\0';
        k += std::to_string(std::llround(t.start * 1000));
        k += ',';
        k += std::to_string(std::llround(t.end * 1000));
    }
    return k;
}

// Copies `s` lower-casing ASCII; returns false if `s` has non-ASCII bytes.
bool append_lower_ascii(std::string& out, std::string_view s) {
    unsigned char high = 0;
    for (const char ch : s) {
        const unsigned char c = static_cast<unsigned char>(ch);
        high |= c;
        out.push_back(char((c >= 'A' && c <= 'Z') ? c + 32 : c));
    }
    return high < 0x80;
}

bool playable_id(const Playlist& pl, uint64_t id) {
    const TrackInfo* t = pl.find(id);
    return t && t->playable();
}

size_t find_in(const std::vector<uint64_t>& order, size_t hint, uint64_t id) {
    if (id == 0) return kNpos;
    if (hint < order.size() && order[hint] == id) return hint;
    const auto it = std::find(order.begin(), order.end(), id);
    return it == order.end() ? kNpos : size_t(it - order.begin());
}

// A fresh random permutation of all ids whose first playable entry is not
// `avoid` (unless nothing else is playable).
void make_cycle(const Playlist& pl, uint64_t& rng, uint64_t avoid, std::vector<uint64_t>& out) {
    out.clear();
    out.reserve(pl.size());
    for (const TrackInfo& t : pl.items()) out.push_back(t.id);
    shuffle_vector(out, rng);
    if (avoid == 0) return;
    size_t f = 0;
    while (f < out.size() && !playable_id(pl, out[f])) ++f;
    if (f >= out.size() || out[f] != avoid) return;
    const size_t span = out.size() - f - 1;
    if (span == 0) return;
    const size_t off = random_below(rng, span);
    for (size_t k = 0; k < span; ++k) {
        const size_t g = f + 1 + (off + k) % span;
        if (playable_id(pl, out[g])) {
            std::swap(out[f], out[g]);
            return;
        }
    }
}

struct ShuffleStep {
    uint64_t id = 0;
    size_t pos = kNpos;
    bool new_cycle = false;  // `fresh` holds the next cycle
};

// Next id in shuffle mode. Deterministic given (order, current, rng), which
// is what makes peek_next() (on a copy of rng) agree with advance().
ShuffleStep shuffle_step(const Playlist& pl, const std::vector<uint64_t>& order, size_t hint, uint64_t current,
                         uint64_t& rng, std::vector<uint64_t>& fresh) {
    ShuffleStep s;
    const size_t p = find_in(order, hint, current);
    for (size_t k = p == kNpos ? 0 : p + 1; k < order.size(); ++k) {
        if (playable_id(pl, order[k])) {
            s.id = order[k];
            s.pos = k;
            return s;
        }
    }
    const auto& items = pl.items();
    if (std::none_of(items.begin(), items.end(), [](const TrackInfo& t) { return t.playable(); })) return s;
    make_cycle(pl, rng, current, fresh);
    for (size_t k = 0; k < fresh.size(); ++k) {
        if (playable_id(pl, fresh[k])) {
            s.id = fresh[k];
            s.pos = k;
            s.new_cycle = true;
            return s;
        }
    }
    return s;
}

uint64_t linear_next(const std::vector<TrackInfo>& items, int i, uint64_t current, PlayMode mode, bool user) {
    const int n = int(items.size());
    if (mode == PlayMode::RepeatOne && !user && i >= 0 && items[size_t(i)].playable()) return current;
    for (int k = i + 1; k < n; ++k)
        if (items[size_t(k)].playable()) return items[size_t(k)].id;
    if (mode != PlayMode::Sequential && i >= 0) {
        for (int k = 0; k <= i; ++k)
            if (items[size_t(k)].playable()) return items[size_t(k)].id;
    }
    return 0;
}

// Moves `id` (at q) right behind the cursor p so that the rest of the cycle
// is still played once; returns its new position.
size_t place_in_cycle(std::vector<uint64_t>& order, size_t p, size_t q) {
    const auto b = order.begin();
    if (p == kNpos) {
        std::rotate(b, b + ptrdiff_t(q), b + ptrdiff_t(q) + 1);
        return 0;
    }
    if (q > p) {
        std::rotate(b + ptrdiff_t(p) + 1, b + ptrdiff_t(q), b + ptrdiff_t(q) + 1);
        return p + 1;
    }
    if (q < p) std::rotate(b + ptrdiff_t(q), b + ptrdiff_t(q) + 1, b + ptrdiff_t(p) + 1);
    return p;
}

// Inserts `ids` at random positions after `cursor` (anywhere if kNpos).
void shuffle_insert(std::vector<uint64_t>& order, size_t cursor, std::vector<uint64_t>& ids, uint64_t& rng) {
    shuffle_vector(ids, rng);
    const size_t begin = cursor == kNpos ? 0 : cursor + 1;
    size_t old_left = order.size() - begin, new_left = ids.size();
    if (old_left == 0) {
        order.insert(order.end(), ids.begin(), ids.end());
        return;
    }
    // Random interleave: uniform positions for the new ids, old order kept.
    std::vector<uint64_t> tail;
    tail.reserve(old_left + new_left);
    size_t a = begin, b = 0;
    while (old_left + new_left > 0) {
        if (random_below(rng, old_left + new_left) < new_left) {
            tail.push_back(ids[b++]);
            --new_left;
        } else {
            tail.push_back(order[a++]);
            --old_left;
        }
    }
    order.reserve(begin + tail.size());  // the only step that can throw: before any change
    order.resize(begin);
    order.insert(order.end(), tail.begin(), tail.end());
}

template <class T>
void release_slack(std::vector<T>& v) {
    if (v.capacity() > 256 && v.size() < v.capacity() / 4) v.shrink_to_fit();
}

int cmp_int(long long a, long long b) { return a < b ? -1 : (a > b ? 1 : 0); }
int cmp_double(double a, double b) { return a < b ? -1 : (a > b ? 1 : 0); }

// Appends a byte string whose plain (unsigned) comparison orders exactly like
// text::natural_compare on the already-folded input: every run of digits
// becomes '0', its count of significant digits (one byte), then those digits.
// '0' keeps the run's order relative to non-digits; equal-length numbers then
// compare digit by digit, and leading zeros vanish ("01" == "1").
void append_natural_key(std::string& out, std::string_view folded) {
    out.reserve(out.size() + folded.size() + 4);
    const size_t n = folded.size();
    size_t i = 0;
    while (i < n) {
        const char c = folded[i];
        if (c < '0' || c > '9') {
            out.push_back(c);
            ++i;
            continue;
        }
        size_t j = i;
        while (j < n && folded[j] == '0') ++j;
        size_t k = j;
        while (k < n && folded[k] >= '0' && folded[k] <= '9') ++k;
        out.push_back('0');
        out.push_back(char(std::min<size_t>(k - j, 255)));
        out.append(folded, j, k - j);
        i = k;
    }
}

}  // namespace

const char* play_mode_name(PlayMode m) {
    switch (m) {
    case PlayMode::Sequential: return "Sequential";
    case PlayMode::RepeatAll: return "RepeatAll";
    case PlayMode::RepeatOne: return "RepeatOne";
    case PlayMode::Shuffle: return "Shuffle";
    }
    return "Sequential";
}

Playlist::Playlist(std::string n) : name(std::move(n)) {
    static std::atomic<uint64_t> instances{0};
    uint64_t seed = uint64_t(std::chrono::steady_clock::now().time_since_epoch().count());
    seed ^= uint64_t(reinterpret_cast<uintptr_t>(this)) * kGolden;
    seed += instances.fetch_add(1, std::memory_order_relaxed) << 32;
    rng_ = next_random(seed);
}

const TrackInfo* Playlist::find(uint64_t id) const {
    const int i = index_of(id);
    return i < 0 ? nullptr : &items_[size_t(i)];
}

int Playlist::index_of(uint64_t id) const {
    if (id == 0) return -1;
    if (index_cache_.empty()) {
        // Only if building the table failed (out of memory).
        for (size_t i = 0; i < items_.size(); ++i)
            if (items_[i].id == id) return int(i);
        return -1;
    }
    const size_t mask = index_cache_.size() - 1;
    for (size_t h = size_t((id * kGolden) >> index_shift_);; h = (h + 1) & mask) {
        const auto& slot = index_cache_[h];
        if (slot.first == id) return slot.second;
        if (slot.first == 0) return -1;
    }
}

void Playlist::touch() {
    ++version_;
    modified_ = true;
}

void Playlist::rebuild_index() {
    const size_t n = items_.size();
    try {
        if (n == 0) {
            IndexTable().swap(index_cache_);
            index_shift_ = 64;
            return;
        }
        unsigned bits;
        const size_t cap = table_capacity(n, bits);
        if (index_cache_.capacity() > cap * 4) IndexTable().swap(index_cache_);
        index_cache_.assign(cap, {0, -1});
        index_shift_ = 64 - bits;
        for (size_t i = 0; i < n; ++i) table_put(index_cache_, index_shift_, items_[i].id, int(i));
    } catch (...) {
        index_cache_.clear();  // index_of() falls back to a linear search
    }
}

int Playlist::add(const std::vector<PlaylistEntry>& entries, int insert_at) {
    if (entries.empty()) return -1;
    std::vector<TrackInfo> fresh;
    try {
        if (items_.size() + entries.size() > size_t(INT_MAX)) return -1;
        fresh.reserve(entries.size());
        for (const PlaylistEntry& e : entries) {
            TrackInfo t;
            t.id = g_next_id.fetch_add(1, std::memory_order_relaxed);
            t.path = e.path;
            t.title = e.title;
            t.artist = e.artist;
            t.album = e.album;
            t.track_no = e.track_no > 0 ? e.track_no : 0;
            t.cue = e.cue;
            if (e.cue) {
                t.start = e.start > 0 && std::isfinite(e.start) ? e.start : 0;
                t.end = e.end > t.start && std::isfinite(e.end) ? e.end : 0;
            }
            double d = e.duration;
            if (!(d > 0) && t.cue && t.end > 0) d = t.end - t.start;
            t.duration = d > 0 && std::isfinite(d) ? d : 0;
            fresh.push_back(std::move(t));
        }
    } catch (...) {
        return -1;  // nothing changed
    }
    return insert_fresh(std::move(fresh), insert_at);
}

int Playlist::add_tracks(const std::vector<TrackInfo>& tracks, int insert_at) {
    if (tracks.empty()) return -1;
    std::vector<TrackInfo> fresh;
    try {
        if (items_.size() + tracks.size() > size_t(INT_MAX)) return -1;
        fresh = tracks;
    } catch (...) {
        return -1;  // nothing changed
    }
    for (TrackInfo& t : fresh) t.id = g_next_id.fetch_add(1, std::memory_order_relaxed);
    return insert_fresh(std::move(fresh), insert_at);
}

// Inserts items with fresh ids at `insert_at` (-1 / past the end = append),
// updates the id table and the shuffle cycle. Returns the first index, -1 if
// nothing changed (out of memory).
int Playlist::insert_fresh(std::vector<TrackInfo>&& fresh, int insert_at) {
    const size_t count = fresh.size();
    if (count == 0) return -1;
    size_t pos;
    try {
        pos = (insert_at < 0 || size_t(insert_at) >= items_.size()) ? items_.size() : size_t(insert_at);
        if (items_.empty())
            items_.swap(fresh);
        else
            items_.insert(items_.begin() + ptrdiff_t(pos), std::make_move_iterator(fresh.begin()),
                          std::make_move_iterator(fresh.end()));
    } catch (...) {
        return -1;  // nothing changed
    }

    // Appends go straight into the id table while it has room.
    const size_t n = items_.size();
    if (pos + count == n && !index_cache_.empty() && index_cache_.size() >= n + n / 2 + 1) {
        for (size_t i = pos; i < n; ++i) table_put(index_cache_, index_shift_, items_[i].id, int(i));
    } else {
        rebuild_index();
    }

    // Keep the shuffle cycle covering every id: new ids land at random
    // positions after the cursor, so they are played in the current cycle.
    try {
        std::vector<uint64_t> ids;
        ids.reserve(count);
        for (size_t i = pos; i < pos + count; ++i) ids.push_back(items_[i].id);
        const size_t cursor = find_in(shuffle_order_, shuffle_pos_, current_);
        shuffle_insert(shuffle_order_, cursor, ids, rng_);
    } catch (...) {
        // Out of memory: the new ids join at the next cycle (make_cycle
        // always covers every item).
    }
    touch();
    return int(pos);
}

void Playlist::remove(std::vector<int> indices) {
    const size_t n = items_.size();
    if (indices.empty() || n == 0) return;
    std::sort(indices.begin(), indices.end());
    auto first = std::lower_bound(indices.begin(), indices.end(), 0);
    auto last = std::lower_bound(first, indices.end(), int(std::min<size_t>(n, INT_MAX)));
    last = std::unique(first, last);
    if (first == last) return;

    size_t w = size_t(*first);
    auto next = first;
    for (size_t r = w; r < n; ++r) {
        if (next != last && size_t(*next) == r) {
            ++next;
            continue;
        }
        if (w != r) items_[w] = std::move(items_[r]);
        ++w;
    }
    items_.erase(items_.begin() + ptrdiff_t(w), items_.end());
    release_slack(items_);
    rebuild_index();
    shuffle_order_.erase(std::remove_if(shuffle_order_.begin(), shuffle_order_.end(),
                                        [this](uint64_t id) { return index_of(id) < 0; }),
                         shuffle_order_.end());
    release_slack(shuffle_order_);
    touch();
}

int Playlist::move(std::vector<int> indices, int to) {
    const size_t n = items_.size();
    if (indices.empty() || n == 0) return -1;
    std::sort(indices.begin(), indices.end());
    auto first = std::lower_bound(indices.begin(), indices.end(), 0);
    auto last = std::lower_bound(first, indices.end(), int(std::min<size_t>(n, INT_MAX)));
    last = std::unique(first, last);
    if (first == last) return -1;
    const size_t k = size_t(last - first);
    const int* sel = &*first;

    const size_t t = to < 0 ? 0 : std::min(size_t(to), n);
    const size_t sel_before = size_t(std::lower_bound(first, last, int(t)) - first);
    const size_t dest = t - sel_before;  // unselected rows before `to`

    bool noop = true;
    for (size_t j = 0; j < k && noop; ++j) noop = size_t(sel[j]) == dest + j;
    if (noop) return int(dest);

    try {
        std::vector<TrackInfo> out;
        out.reserve(n);  // after this nothing throws (TrackInfo moves are noexcept)
        size_t si = 0;
        for (size_t r = 0; r < t; ++r) {
            if (si < k && size_t(sel[si]) == r) {
                ++si;
                continue;
            }
            out.push_back(std::move(items_[r]));
        }
        for (size_t j = 0; j < k; ++j) out.push_back(std::move(items_[size_t(sel[j])]));
        for (size_t r = t; r < n; ++r) {
            if (si < k && size_t(sel[si]) == r) {
                ++si;
                continue;
            }
            out.push_back(std::move(items_[r]));
        }
        items_.swap(out);
    } catch (...) {
        return -1;
    }
    rebuild_index();
    touch();
    return int(dest);
}

void Playlist::sort(SortKey key, bool descending) {
    const size_t n = items_.size();
    if (n < 2) return;
    try {
        if (key == SortKey::Reverse) {
            std::reverse(items_.begin(), items_.end());
        } else if (key == SortKey::Random) {
            shuffle_vector(items_, rng_);
        } else {
            // Each key is folded and turned into a natural sort key once, so
            // the O(n log n) comparisons are plain byte compares.
            std::vector<std::string> primary, secondary, path_key;
            auto keys_of = [&](std::vector<std::string>& v, auto get) {
                v.resize(n);
                for (size_t i = 0; i < n; ++i) append_natural_key(v[i], text::fold_case(get(items_[i])));
            };
            auto title_of = [](const TrackInfo& t) {
                return t.title.empty() ? stem_view(t.path) : std::string_view(t.title);
            };
            auto artist_of = [](const TrackInfo& t) { return std::string_view(t.artist); };
            auto album_of = [](const TrackInfo& t) { return std::string_view(t.album); };
            auto path_of = [](const TrackInfo& t) { return std::string_view(t.path); };
            switch (key) {
            case SortKey::Title: keys_of(primary, title_of); keys_of(secondary, album_of); break;
            case SortKey::Artist: keys_of(primary, artist_of); keys_of(secondary, album_of); break;
            case SortKey::Album:
            case SortKey::TrackNo: keys_of(secondary, album_of); break;
            default: break;
            }
            keys_of(path_key, path_of);  // final tie-breaker for every key

            const std::vector<TrackInfo>& it = items_;
            auto cmp_key = [](const std::string& a, const std::string& b) {
                const int c = a.compare(b);
                return c < 0 ? -1 : (c > 0 ? 1 : 0);
            };
            // path → CUE start
            auto by_path = [&](uint32_t a, uint32_t b) {
                const int c = cmp_key(path_key[a], path_key[b]);
                return c != 0 ? c : cmp_double(it[a].start, it[b].start);
            };
            // album → track_no → path → start
            auto by_album = [&](uint32_t a, uint32_t b) {
                int c = cmp_key(secondary[a], secondary[b]);
                if (c == 0) c = cmp_int(it[a].track_no, it[b].track_no);
                return c != 0 ? c : by_path(a, b);
            };
            auto compare = [&](uint32_t a, uint32_t b) -> int {
                int c = 0;
                switch (key) {
                case SortKey::Title:
                case SortKey::Artist:
                    c = cmp_key(primary[a], primary[b]);
                    return c != 0 ? c : by_album(a, b);
                case SortKey::Album: return by_album(a, b);
                case SortKey::Path: return by_path(a, b);
                case SortKey::Duration:
                    c = cmp_double(it[a].duration, it[b].duration);
                    return c != 0 ? c : by_path(a, b);
                case SortKey::TrackNo:
                    c = cmp_int(it[a].track_no, it[b].track_no);
                    if (c == 0) c = cmp_key(secondary[a], secondary[b]);
                    return c != 0 ? c : by_path(a, b);
                default: return 0;
                }
            };

            std::vector<uint32_t> order(n);
            std::iota(order.begin(), order.end(), 0u);
            std::stable_sort(order.begin(), order.end(), [&](uint32_t a, uint32_t b) {
                const int c = compare(a, b);
                return descending ? c > 0 : c < 0;
            });
            bool identity = true;
            for (size_t i = 0; i < n && identity; ++i) identity = order[i] == i;
            if (identity) return;
            std::vector<TrackInfo> sorted;
            sorted.reserve(n);
            for (const uint32_t i : order) sorted.push_back(std::move(items_[i]));
            items_.swap(sorted);
        }
    } catch (...) {
        return;  // out of memory before anything moved
    }
    rebuild_index();
    touch();
}

void Playlist::clear() {
    if (items_.empty()) return;
    std::vector<TrackInfo>().swap(items_);
    std::vector<uint64_t>().swap(shuffle_order_);
    shuffle_pos_ = 0;
    rebuild_index();
    touch();
}

int Playlist::remove_missing() {
    std::vector<int> rows;
    try {
        for (size_t i = 0; i < items_.size(); ++i)
            if (!items_[i].playable()) rows.push_back(int(i));
    } catch (...) {
        return 0;
    }
    const int count = int(rows.size());
    remove(std::move(rows));
    return count;
}

int Playlist::remove_duplicates() {
    std::vector<int> rows;
    try {
        std::unordered_set<std::string> seen;
        seen.reserve(items_.size());
        for (size_t i = 0; i < items_.size(); ++i)
            if (!seen.insert(dedupe_key(items_[i])).second) rows.push_back(int(i));
    } catch (...) {
        return 0;
    }
    const int count = int(rows.size());
    remove(std::move(rows));
    return count;
}

void Playlist::apply_tags(uint64_t id, const tags::TagResult& r) {
    const int i = index_of(id);
    if (i < 0) return;
    TrackInfo& t = items_[size_t(i)];
    bool changed = false;
    auto take_str = [&](std::string& dst, const std::string& src) {
        if (!src.empty() && dst != src) {
            dst = src;
            changed = true;
        }
    };
    auto take_int = [&](int& dst, int src) {
        if (src > 0 && dst != src) {
            dst = src;
            changed = true;
        }
    };
    auto take_seconds = [&](double& dst, double src) {
        if (src > 0 && std::isfinite(src) && dst != src) {
            dst = src;
            changed = true;
        }
    };
    if (r.ok) {
        if (!t.cue) {
            // Empty tag fields keep the playlist hints.
            take_str(t.title, r.title);
            take_str(t.artist, r.artist);
            take_str(t.album, r.album);
            take_int(t.track_no, r.track_no);
            take_seconds(t.duration, r.duration);
        } else if (t.end <= 0) {
            take_seconds(t.duration, r.duration - t.start);  // last track of the sheet
        }
        // Album fields: a CUE sheet has no album artist / year / disc of its
        // own, so sub-tracks take them from the audio file too.
        take_str(t.album_artist, r.album_artist);
        take_int(t.year, r.year);
        take_int(t.disc_no, r.disc_no);
        take_int(t.bitrate, r.bitrate);
        take_int(t.sample_rate, r.sample_rate);
        take_int(t.channels, r.channels);
    }
    // Readable tags mean the file exists (Missing → Loaded); a failed read of
    // an Unloaded item still counts as loaded so it is not queued again.
    State s = t.state;
    if (r.ok ? s != State::Unplayable : s == State::Unloaded) s = State::Loaded;
    if (s != t.state) {
        t.state = s;
        changed = true;
    }
    if (changed) touch();
}

void Playlist::set_state(uint64_t id, TrackInfo::State s) {
    const int i = index_of(id);
    if (i < 0 || items_[size_t(i)].state == s) return;
    items_[size_t(i)].state = s;
    touch();
}

void Playlist::set_current(uint64_t id) {
    if (id != 0 && id != current_) {
        const size_t q = find_in(shuffle_order_, kNpos, id);
        if (q != kNpos) shuffle_pos_ = place_in_cycle(shuffle_order_, find_in(shuffle_order_, shuffle_pos_, current_), q);
    }
    current_ = id;
}

uint64_t Playlist::peek_next(PlayMode mode) const {
    try {
        if (mode == PlayMode::Shuffle) {
            uint64_t rng = rng_;
            std::vector<uint64_t> fresh;
            return shuffle_step(*this, shuffle_order_, shuffle_pos_, current_, rng, fresh).id;
        }
        return linear_next(items_, index_of(current_), current_, mode, false);
    } catch (...) {
        return 0;
    }
}

uint64_t Playlist::advance(PlayMode mode, bool user_initiated) {
    try {
        if (mode == PlayMode::Shuffle) {
            std::vector<uint64_t> fresh;
            const ShuffleStep s = shuffle_step(*this, shuffle_order_, shuffle_pos_, current_, rng_, fresh);
            if (s.id == 0) return 0;
            if (s.new_cycle) shuffle_order_.swap(fresh);
            current_ = s.id;
            shuffle_pos_ = s.pos;
            return s.id;
        }
        const uint64_t id = linear_next(items_, index_of(current_), current_, mode, user_initiated);
        if (id) set_current(id);  // also keeps the shuffle cycle in step with what was played
        return id;
    } catch (...) {
        return 0;
    }
}

uint64_t Playlist::previous(PlayMode mode) {
    if (mode == PlayMode::Shuffle) {
        const size_t n = shuffle_order_.size();
        const size_t p = find_in(shuffle_order_, shuffle_pos_, current_);
        size_t found = kNpos;
        if (p == kNpos) {
            for (size_t k = 0; k < n && found == kNpos; ++k)
                if (playable_id(*this, shuffle_order_[k])) found = k;
        } else {
            for (size_t k = p; k-- > 0 && found == kNpos;)
                if (playable_id(*this, shuffle_order_[k])) found = k;
            for (size_t k = n; found == kNpos && k-- > p;)  // wrap (ends at the current one)
                if (playable_id(*this, shuffle_order_[k])) found = k;
        }
        if (found == kNpos) return 0;
        current_ = shuffle_order_[found];
        shuffle_pos_ = found;
        return current_;
    }
    const int n = int(items_.size());
    const int i = index_of(current_);
    uint64_t id = 0;
    if (i < 0) {
        for (int k = 0; k < n && !id; ++k)
            if (items_[size_t(k)].playable()) id = items_[size_t(k)].id;
    } else {
        for (int k = i - 1; k >= 0 && !id; --k)
            if (items_[size_t(k)].playable()) id = items_[size_t(k)].id;
        if (mode != PlayMode::Sequential) {
            for (int k = n - 1; k >= i && !id; --k)
                if (items_[size_t(k)].playable()) id = items_[size_t(k)].id;
        }
    }
    if (id) set_current(id);
    return id;
}

void Playlist::reshuffle() {
    try {
        std::vector<uint64_t> fresh;
        make_cycle(*this, rng_, 0, fresh);
        // The playing track opens the new cycle, so it is not played again.
        const size_t q = find_in(fresh, kNpos, current_);
        if (q != kNpos) std::rotate(fresh.begin(), fresh.begin() + ptrdiff_t(q), fresh.begin() + ptrdiff_t(q) + 1);
        shuffle_order_.swap(fresh);
        shuffle_pos_ = 0;
    } catch (...) {
    }
}

std::vector<int> Playlist::filter(std::string_view query) const {
    std::vector<int> out;
    try {
        const std::string q = text::fold_case(query);
        std::vector<std::string_view> terms;
        for (size_t i = 0; i < q.size();) {
            while (i < q.size() && (q[i] == ' ' || q[i] == '\t' || q[i] == '\r' || q[i] == '\n')) ++i;
            size_t j = i;
            while (j < q.size() && !(q[j] == ' ' || q[j] == '\t' || q[j] == '\r' || q[j] == '\n')) ++j;
            if (j > i) terms.push_back(std::string_view(q).substr(i, j - i));
            i = j;
        }
        if (terms.empty()) {
            out.resize(items_.size());
            std::iota(out.begin(), out.end(), 0);
            return out;
        }
        // One haystack per row, fields separated by '\n' (never part of a
        // term). ASCII rows are lower-cased in place without allocating.
        std::string buf, folded;
        for (size_t i = 0; i < items_.size(); ++i) {
            const TrackInfo& t = items_[i];
            buf.clear();
            bool ascii = append_lower_ascii(buf, t.title);
            buf += '\n';
            ascii &= append_lower_ascii(buf, t.artist);
            buf += '\n';
            ascii &= append_lower_ascii(buf, t.album);
            buf += '\n';
            ascii &= append_lower_ascii(buf, file_name_view(t.path));
            const std::string* hay = &buf;
            if (!ascii) {
                folded = text::fold_case(buf);
                hay = &folded;
            }
            bool all = true;
            for (const std::string_view term : terms) {
                if (hay->find(term) == std::string::npos) {
                    all = false;
                    break;
                }
            }
            if (all) out.push_back(int(i));
        }
    } catch (...) {
        out.clear();
    }
    return out;
}

double Playlist::total_duration() const {
    double sum = 0;
    for (const TrackInfo& t : items_)
        if (t.duration > 0) sum += t.duration;
    return sum;
}

}  // namespace wp
