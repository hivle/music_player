#pragma once
#include <cstdint>
#include <string>

namespace wp {

struct TrackInfo {
    enum class State : uint8_t {
        Unloaded,    // tags not read yet (title may come from a playlist hint / filename)
        Loaded,      // tags read
        Missing,     // file does not exist
        Unplayable,  // exists but could not be decoded
    };

    uint64_t id = 0;        // unique for the app session; assigned by Playlist
    std::string path;       // UTF-8 absolute path of the audio file
    std::string title;      // empty → display falls back to the file name
    std::string artist;
    std::string album;
    std::string album_artist;  // empty → artist
    int year = 0;
    int disc_no = 0;
    int track_no = 0;
    double duration = 0;    // seconds, 0 = unknown

    // CUE sheet sub-track: plays [start, end) of `path` (end 0 = to end of file).
    bool cue = false;
    double start = 0;
    double end = 0;

    int bitrate = 0;        // kbps
    int sample_rate = 0;    // Hz
    int channels = 0;
    State state = State::Unloaded;

    bool playable() const { return state != State::Missing && state != State::Unplayable; }

    // "Artist - Title", or "Title", or the file name without extension.
    std::string display_name() const;
};

}  // namespace wp
