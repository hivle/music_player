#pragma once
// Music library: the tracks found in the user's music folders, grouped into
// albums. The Library object is owned by the UI thread; scanning happens on a
// background thread and is merged with apply_scan_results().
//
// Scan algorithm (incremental and cheap on restart):
//   1. list audio + .cue files under every folder (paths::list_files);
//      .cue sheets expand to virtual tracks and hide the audio file they cover
//      (playlist_io::expand_paths semantics)
//   2. for each file: stat; TagCache hit on (path, size, mtime) → no file open,
//      else tags::read + cache store
//   3. publish results in batches (every ~250 tracks or 300 ms) so a first-time
//      scan of a big library fills the UI progressively
//   4. at the end, tracks no longer present are removed
// The previous library is shown immediately at startup from an index file
// (load_index) before the scan confirms it.

#include <atomic>
#include <cstdint>
#include <functional>
#include <memory>
#include <string>
#include <string_view>
#include <vector>

#include "tags.h"
#include "track.h"

namespace wp {

struct Album {
    std::string key;          // album_key() of its tracks
    std::string title;        // album tag; folder name if untagged
    std::string artist;       // album artist, else the most common track artist, else "Various Artists"/""
    int year = 0;             // max year among tracks
    double duration = 0;      // sum of track durations
    int64_t added = 0;        // newest file mtime among tracks (for "recently added")
    std::vector<int> tracks;  // indices into Library::tracks(), sorted disc → track → file name
    std::string cover_path;   // path of the track whose cover represents the album (first track)
};

enum class AlbumSort { Artist, Title, Year, RecentlyAdded };

class Library {
public:
    Library();
    ~Library();  // cancels and joins a running scan

    // ---- folders ---------------------------------------------------------
    void set_folders(std::vector<std::string> utf8_dirs);
    const std::vector<std::string>& folders() const { return folders_; }

    // ---- snapshot (UI thread) --------------------------------------------
    // Tracks in a stable order: album artist → album → disc → track → path.
    const std::vector<TrackInfo>& tracks() const { return tracks_; }
    const std::vector<Album>& albums() const { return albums_; }
    // Indices into albums(), sorted.
    std::vector<int> sorted_albums(AlbumSort sort) const;
    int album_of_track(int track_index) const;      // -1 if none
    int find_album(std::string_view key) const;     // -1 if none
    int find_track(std::string_view path, double cue_start = 0) const;  // -1 if none
    uint64_t version() const { return version_; }   // bumps whenever the snapshot changes

    // Search (text::fold_case; every space-separated term must match title,
    // artist, album artist, album or file name). Returns indices.
    std::vector<int> search_tracks(std::string_view query) const;
    std::vector<int> search_albums(std::string_view query) const;  // album title / artist / any track title

    // Key that groups tracks into albums: folded (album artist or artist,
    // album). Untagged files group by containing folder. Compilations with
    // differing track artists but one album artist stay together; differing
    // artists and no album artist but the same album name and folder also
    // stay together.
    static std::string album_key(const TrackInfo& t);

    // ---- scanning ---------------------------------------------------------
    // Starts (or restarts) a background scan of folders(). `notify` is called
    // from the scan thread whenever results are ready (coalesced); the UI then
    // calls apply_scan_results() on its thread. `cache` may be null and must
    // outlive the scan.
    void start_scan(tags::TagCache* cache, std::function<void()> notify);
    void cancel_scan();
    bool scanning() const;
    // Merge pending results into the snapshot. Returns true if tracks/albums
    // changed (then the caller re-renders). Cheap when nothing is pending.
    bool apply_scan_results();
    struct Progress { size_t files_found = 0; size_t files_done = 0; bool finished = false; };
    Progress progress() const;

    // ---- persistence ------------------------------------------------------
    // Compact index of the last snapshot (paths + tags) for instant startup.
    bool load_index(const std::string& utf8_file);
    bool save_index(const std::string& utf8_file) const;

    struct Impl;
private:
    void rebuild_albums();
    std::vector<std::string> folders_;
    std::vector<TrackInfo> tracks_;
    std::vector<Album> albums_;
    std::vector<int> track_album_;   // track index → album index
    uint64_t version_ = 0;
    std::unique_ptr<Impl> impl_;     // scan thread state, lookup tables
};

}  // namespace wp
