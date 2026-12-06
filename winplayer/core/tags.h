#pragma once
// Tag reading (TagLib), cover art, embedded lyrics, tag cache and the
// background tag loader.

#include <cstdint>
#include <functional>
#include <memory>
#include <string>
#include <vector>

namespace wp::tags {

struct TagResult {
    bool ok = false;          // file opened by TagLib
    std::string title, artist, album;
    std::string album_artist;  // TPE2 / ALBUMARTIST / aART
    int year = 0;
    int disc_no = 0;           // TPOS / DISCNUMBER / disk
    int track_no = 0;
    double duration = 0;      // seconds
    int bitrate = 0;          // kbps
    int sample_rate = 0;
    int channels = 0;
};

// Reads tags + audio properties. Legacy CJK text in ID3v1, Latin-1 ID3v2
// frames, APE and RIFF INFO is repaired with text::repair_latin1_mojibake.
// Prefers ID3v2 over ID3v1 and strips trailing NULs/whitespace.
TagResult read(const std::string& utf8_path);

// Cover art bytes (JPEG/PNG/BMP/GIF) — embedded first (front cover preferred),
// then image files in the same folder: cover.*, folder.*, front.*, album.*,
// AlbumArt*.*, then any single image in the folder.
bool read_cover(const std::string& utf8_path, std::string& bytes, std::string* mime = nullptr);

// Embedded lyrics as UTF-8 text (LRC or plain): ID3v2 USLT, ID3v2 SYLT
// (converted to LRC lines), Xiph LYRICS / UNSYNCEDLYRICS, MP4 ©lyr, APE Lyrics.
// Empty if none.
std::string read_embedded_lyrics(const std::string& utf8_path);

// On-disk cache: (path, size, mtime) → TagResult. Compact text file in the app
// data dir; versioned header; corrupted/old files are ignored.
class TagCache {
public:
    bool load(const std::string& utf8_file);
    bool save();  // atomic; no-op if unchanged
    bool lookup(const std::string& path, int64_t size, int64_t mtime, TagResult& out) const;
    void store(const std::string& path, int64_t size, int64_t mtime, const TagResult& r);
    size_t size() const;
    struct Impl;
    TagCache();
    ~TagCache();
private:
    std::unique_ptr<Impl> impl_;
};

// One worker thread at background priority. Jobs are processed FIFO except
// that prioritize() moves the given ids to the front (visible rows first).
class TagLoader {
public:
    struct Job { uint64_t id; std::string path; };
    struct Result {
        uint64_t id;
        std::string path;
        TagResult tags;
        bool missing = false;  // file not found
    };

    explicit TagLoader(TagCache* cache);  // cache may be null
    ~TagLoader();                          // joins the worker
    // Called from the worker thread when new results are ready (coalesced:
    // at most once until take_results() is called).
    void set_notify(std::function<void()> fn);
    void enqueue(std::vector<Job> jobs);
    void prioritize(const std::vector<uint64_t>& ids);
    void cancel(const std::vector<uint64_t>& ids);
    void cancel_all();
    std::vector<Result> take_results();
    size_t pending() const;
    struct Impl;
private:
    std::unique_ptr<Impl> impl_;
};

}  // namespace wp::tags
