#pragma once
// LRC lyrics: parsing, karaoke timing, file lookup.

#include <string>
#include <string_view>
#include <vector>

#include "track.h"

namespace wp {

struct LyricWord {
    double start = 0;   // seconds
    double end = 0;
    std::string text;   // UTF-8, may include trailing space
};

struct LyricLine {
    double time = 0;            // seconds (file [offset:] already applied)
    double end = 0;             // start of next line (last line: time + 5 s, or word end)
    std::string text;           // UTF-8, trimmed; may be empty (instrumental gap)
    std::string translation;    // second line with the same timestamp, if any
    std::vector<LyricWord> words;  // enhanced LRC <mm:ss.xx> word timing; empty if none
};

struct Lyrics {
    std::string title, artist, album;   // [ti:] [ar:] [al:]
    std::string source;                 // file path or "embedded"
    bool synced = false;                // false = plain text (no timestamps)
    double file_offset = 0;             // [offset:] in seconds as written in the file
    std::vector<LyricLine> lines;       // sorted by time

    bool empty() const { return lines.empty(); }
    // Index of the line active at `t` (seconds; caller adds user offset).
    // -1 before the first line. For unsynced lyrics always -1.
    int line_at(double t) const;
    // Karaoke fill 0..1 of line `i` at time `t`: per-word timing when present
    // (with linear interpolation inside a word, by UTF-8 display width), else
    // linear from line.time to min(line.end, line.time + estimated duration).
    float progress(int i, double t) const;
};

// Tolerant LRC parser:
//  * time tags [mm:ss], [mm:ss.f], [mm:ss.ff], [mm:ss.fff], [mm:ss:ff],
//    [m:ss], [mmm:ss.xx]; several tags on one line ([00:12.00][01:30.00]text)
//  * metadata [ti:] [ar:] [al:] [by:] [offset:+/-ms] (positive offset shifts
//    lyrics earlier: time = tag - offset/1000)
//  * enhanced word tags <mm:ss.xx>word  (A2 extension) and [mm:ss.xx]...<..>
//  * two lines with identical timestamps → second becomes `translation`
//  * text without any time tags → synced = false, one LyricLine per text line
//  * BOM / CRLF / blank lines / unknown [xx:yy] tags ignored
Lyrics parse_lrc(std::string_view utf8);

// Reads a lyrics file of any encoding (text::decode_auto) and parses it.
bool load_lyrics_file(const std::string& utf8_path, Lyrics& out);

// Serialise back to LRC (metadata, [offset:], [mm:ss.xx] lines, translations
// as duplicate-timestamp lines, enhanced word tags when present).
std::string to_lrc(const Lyrics& l);

struct LyricsLookup {
    std::vector<std::string> extra_dirs;  // user lyric folders
};

// Find a lyrics file for `t`. Candidates (case-insensitive file names):
//   <dir>/<stem>.lrc, <dir>/Lyrics/<stem>.lrc, <dir>/lyrics/<stem>.lrc,
//   for each extra dir: <stem>.lrc, "<artist> - <title>.lrc", "<title>.lrc".
// For CUE tracks also "<artist> - <title>.lrc" / "<title>.lrc" in <dir>.
// Returns empty string if none.
std::string find_lyrics_file(const TrackInfo& t, const LyricsLookup& cfg);

}  // namespace wp
