#pragma once
#include <string>
#include <vector>
#include <cstdint>
#include <filesystem>

struct Track {
    std::string path;
    std::string title;
    std::string artist;
    std::string album;
    double duration_seconds = 0.0;
};

struct AlbumArt {
    std::vector<uint8_t> data;
    std::string mime;
    bool valid() const { return !data.empty(); }
};

namespace library {

// Paths travel through the app as UTF-8 std::string. Always turn them into
// fs::path with these helpers: on Windows, fs::path(std::string) and the
// char* overloads of TagLib / miniaudio / fstream use the ANSI codepage, which
// mangles Chinese/Japanese filenames into "???" and makes them unopenable.
std::filesystem::path to_path(const std::string& utf8);
std::string stem_u8(const std::string& utf8);      // "a/b/song.mp3" -> "song"
std::string filename_u8(const std::string& utf8);  // "a/b/song.mp3" -> "song.mp3"

bool is_audio_file(const std::string& path);

// Recursively collect audio files under dir.
std::vector<std::string> scan_audio(const std::string& dir);

// List .m3u / .m3u8 files directly inside dir.
std::vector<std::string> find_playlists(const std::string& dir);

// Parse an m3u/m3u8 file. Relative paths are resolved against the file's folder.
std::vector<std::string> parse_m3u(const std::string& m3u_path);

// Fill title/artist/album/duration from file tags. Falls back to filename for title.
Track read_track(const std::string& path);

// Return embedded cover art (PNG/JPEG bytes) or an empty AlbumArt on failure.
AlbumArt read_cover_art(const std::string& path);

} // namespace library
