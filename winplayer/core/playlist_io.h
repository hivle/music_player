#pragma once
// Playlist files: M3U / M3U8 / PLS / CUE reading, M3U8 writing, and expanding
// dropped/opened paths (files, folders, playlists) into entries.

#include <string>
#include <string_view>
#include <vector>

#include "track.h"

namespace wp {

struct PlaylistEntry {
    std::string path;          // UTF-8 absolute audio file path
    std::string title;         // hint (from #EXTINF / PLS Title / CUE TITLE), may be empty
    std::string artist;        // hint
    std::string album;         // hint (CUE album title, #EXTALB)
    double duration = -1;      // hint in seconds, -1 = unknown
    int track_no = 0;
    bool cue = false;          // CUE sub-track
    double start = 0, end = 0; // CUE range (end 0 = to end of file)
};

bool is_playlist_file(std::string_view path);  // .m3u .m3u8 .pls .cue

// Reads any supported playlist. Encoding: .m3u8 = UTF-8 unless invalid; others
// via text::decode_auto (old GBK .m3u/.cue files work). Relative paths are
// resolved against the playlist's folder; "\" and "/" separators both work;
// file:// URLs (percent-decoded) accepted; http(s) and other URLs skipped.
// Entries pointing to missing files are kept (the UI marks them missing).
std::vector<PlaylistEntry> load_playlist_file(const std::string& utf8_path, std::string* error = nullptr);

// Parsers on already-decoded UTF-8 text (exposed for tests).
std::vector<PlaylistEntry> parse_m3u(std::string_view utf8, const std::string& base_dir);
std::vector<PlaylistEntry> parse_pls(std::string_view utf8, const std::string& base_dir);
std::vector<PlaylistEntry> parse_cue(std::string_view utf8, const std::string& cue_path);

// Writes UTF-8 M3U8 (no BOM, CRLF line ends on Windows, LF elsewhere):
//   #EXTM3U
//   #EXTINF:<seconds>,<Artist - Title>
//   #EXTALB:<album>            (when known)
//   #WP-CUE:<start>,<end>,<track_no>   (CUE sub-tracks; ignored by other players)
//   <path>                     (relative to the playlist folder when inside it and
//                               `relative_paths`, else absolute)
// parse_m3u understands #EXTALB and #WP-CUE so our own lists round-trip.
bool save_m3u8(const std::string& utf8_path, const std::vector<TrackInfo>& tracks,
               bool relative_paths, std::string* error = nullptr);

// Expand user-supplied paths (in order) into playlist entries:
//   * audio file (decoder::is_supported_audio) → one entry
//   * playlist file → its entries (a .cue expands into its tracks)
//   * folder → recursive scan, naturally sorted; inside each folder, audio
//     files referenced by a .cue sheet in that folder are replaced by the
//     cue's tracks; other playlist files inside folders are ignored
// Duplicated paths within the result are kept (the caller may dedupe).
std::vector<PlaylistEntry> expand_paths(const std::vector<std::string>& utf8_paths);

}  // namespace wp
