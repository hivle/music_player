#pragma once
// Playlist model. UI-thread only (not thread-safe).

#include <cstdint>
#include <string>
#include <string_view>
#include <vector>

#include "playlist_io.h"
#include "tags.h"
#include "track.h"

namespace wp {

enum class PlayMode { Sequential, RepeatAll, RepeatOne, Shuffle };
const char* play_mode_name(PlayMode m);  // "Sequential", ...

enum class SortKey { Title, Artist, Album, Path, Duration, TrackNo, Random, Reverse };

class Playlist {
public:
    explicit Playlist(std::string name = {});

    std::string name;
    std::string file;  // where the app persists this list (.m3u8), may be empty

    const std::vector<TrackInfo>& items() const { return items_; }
    size_t size() const { return items_.size(); }
    const TrackInfo& at(size_t i) const { return items_[i]; }
    const TrackInfo* find(uint64_t id) const;
    int index_of(uint64_t id) const;  // -1 if absent (O(1) average)

    // Insert entries at `insert_at` (-1 = append). Title/artist/album/duration
    // hints become the initial TrackInfo values (state Unloaded). Returns the
    // index of the first inserted item.
    int add(const std::vector<PlaylistEntry>& entries, int insert_at = -1);
    // Insert copies of already-tagged tracks (from the library) keeping all
    // their fields and state; new ids are assigned. Returns the first index.
    int add_tracks(const std::vector<TrackInfo>& tracks, int insert_at = -1);
    void remove(std::vector<int> indices);
    // Move the given rows (any order, may be non-contiguous) so that they end
    // up contiguous, keeping their relative order, before the row that was at
    // `to` (to == size() → end). Returns the new index of the first moved row.
    int move(std::vector<int> indices, int to);
    void sort(SortKey key, bool descending = false);
    void clear();
    int remove_missing();     // removes Missing/Unplayable; returns count
    int remove_duplicates();  // same path (+ same CUE range); keeps first; returns count

    // Updates from the tag loader / engine. CUE sub-tracks keep their CUE
    // title/artist/duration (only audio properties are taken).
    void apply_tags(uint64_t id, const tags::TagResult& r);
    void set_state(uint64_t id, TrackInfo::State s);

    // Playing cursor.
    uint64_t current_id() const { return current_; }
    void set_current(uint64_t id);  // 0 = none

    // Navigation. Unplayable/Missing items are skipped. Returns 0 if none.
    // peek_next() is pure and returns exactly what advance(mode, false) would.
    //  Sequential: next row, 0 at the end.   RepeatAll: wraps around.
    //  RepeatOne: auto-advance = same id; user next/prev = neighbours (wrapping).
    //  Shuffle: a stored permutation; every track once per cycle, a new
    //           permutation per cycle that doesn't start with the last played.
    uint64_t peek_next(PlayMode mode) const;
    uint64_t advance(PlayMode mode, bool user_initiated);  // moves the cursor
    uint64_t previous(PlayMode mode);                      // moves the cursor
    void reshuffle();

    // Indices of rows matching `query` (text::fold_case'd; every
    // space-separated term must match title, artist, album or file name).
    std::vector<int> filter(std::string_view query) const;

    double total_duration() const;
    uint64_t version() const { return version_; }  // bumps on every change
    bool modified() const { return modified_; }    // needs saving
    void clear_modified() { modified_ = false; }

private:
    void touch();
    void rebuild_index();
    int insert_fresh(std::vector<TrackInfo>&& fresh, int insert_at);  // shared tail of add() / add_tracks()
    std::vector<TrackInfo> items_;
    // id → index cache, shuffle order, etc. Implementation-defined members:
    std::vector<std::pair<uint64_t, int>> index_cache_;  // open-addressing table (id 0 = empty slot)
    std::vector<uint64_t> shuffle_order_;                // permutation of all ids (current cycle)
    unsigned index_shift_ = 64;                          // 64 - log2(index_cache_.size())
    size_t shuffle_pos_ = 0;                             // hint: position of current_ in shuffle_order_
    uint64_t rng_ = 0;                                   // splitmix64 state
    uint64_t current_ = 0;
    uint64_t version_ = 0;
    bool modified_ = false;
};

}  // namespace wp
