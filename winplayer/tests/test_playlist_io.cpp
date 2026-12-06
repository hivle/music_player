// Tests for core/playlist_io.{h,cpp}: M3U/M3U8/PLS/CUE parsing, legacy
// encodings on disk, M3U8 save/load round trip and expand_paths().
// Temporary files go under $WP_TEST_TMP (or the system temp directory) in a
// per-process sub-directory that is removed at the end.
#include "playlist_io.h"

#include "decoder.h"
#include "paths.h"
#include "text.h"
#include "track.h"

#include <algorithm>
#include <cstdlib>
#include <filesystem>
#include <string>
#include <vector>

#ifndef _WIN32
#include <unistd.h>
#endif

#include "test.h"

namespace fs = std::filesystem;
using namespace wp;

namespace {

std::string make_tmp_root() {
    std::error_code ec;
    fs::path base;
    if (const char* env = std::getenv("WP_TEST_TMP"); env && *env) base = env;
    else base = fs::temp_directory_path(ec);
#ifdef _WIN32
    const long pid = 0;
#else
    const long pid = long(::getpid());
#endif
    const fs::path dir = base / ("wp_test_playlist_io_" + std::to_string(pid));
    fs::remove_all(dir, ec);
    fs::create_directories(dir, ec);
    return paths::absolute(dir.string());
}

const std::string& tmp_root() {
    static const std::string root = make_tmp_root();
    return root;
}

std::string fresh_dir(const char* name) {
    const std::string d = paths::join(tmp_root(), name);
    std::error_code ec;
    fs::remove_all(paths::to_path(d), ec);
    CHECK(paths::create_dirs(d));
    return d;
}

// is_supported_audio() only knows registered formats: make every extension
// these tests use count as audio (the factory is never called).
std::unique_ptr<Decoder> no_decoder(const std::string&, std::string*) { return nullptr; }
const bool g_registered = [] {
    register_decoder("test-playlist-io", &no_decoder, {".mp3", ".flac", ".wav", ".ogg", ".ape"}, -1000);
    return true;
}();

std::string J(const std::string& a, const std::string& b) { return paths::join(a, b); }

// Expected absolute path, written POSIX-style ("/m/a.mp3" → "C:\\m\\a.mp3" on Windows).
std::string A(const char* posix) { return paths::absolute(posix); }

#ifdef _WIN32
const std::string kSep = "\\";
#else
const std::string kSep = "/";
#endif

void put(const std::string& path, std::string_view data) {
    CHECK(paths::create_dirs(paths::parent(path)));
    CHECK(paths::write_file_atomic(path, data));
}

void touch_file(const std::string& path) { put(path, "x"); }

std::string read_all(const std::string& path) {
    std::string s;
    CHECK(paths::read_file(path, s));
    return s;
}

// GBK .m3u
const char kGbkM3u[] =
    "#EXTM3U\r\n"
    "#EXTINF:269,\326\334\275\334\302\327 - \306\337\300\357\317\343\r\n"
    "\306\337\300\357\317\343.mp3\r\n"
    "#EXTINF:-1,\307\347\314\354\r\n"
    "\322\364\300\326\\\307\347\314\354.flac\r\n";

// GBK .cue
const char kGbkCue[] =
    "REM GENRE Pop\r\n"
    "REM DATE 2004\r\n"
    "PERFORMER \"\326\334\275\334\302\327\"\r\n"
    "TITLE \"\306\337\300\357\317\343\"\r\n"
    "FILE \"\326\334\275\334\302\327 - \306\337\300\357\317\343.wav\" WAVE\r\n"
    "  TRACK 01 AUDIO\r\n"
    "    TITLE \"\316\322\265\304\265\330\305\314\"\r\n"
    "    INDEX 01 00:00:00\r\n"
    "  TRACK 02 AUDIO\r\n"
    "    TITLE \"\306\337\300\357\317\343\"\r\n"
    "    PERFORMER \"\326\334\275\334\302\327 & \272\317\263\252\315\305\"\r\n"
    "    INDEX 00 03:40:10\r\n"
    "    INDEX 01 03:42:00\r\n";

// UTF-16LE .m3u with BOM (76 bytes)
const char kUtf16M3u[] =
    "\377\376#\000E\000X\000T\000M\0003\000U\000\r\000\n"
    "\000#\000E\000X\000T\000I\000N\000F\000:\0001\0000\000,\000\213s\362\203 \000-\000 \000\242~F\214\r\000\n"
    "\000\242~F\214.\000m\000p\0003\000\r\000\n"
    "\000";


}  // namespace

TEST(is_playlist_file_by_extension) {
    CHECK(is_playlist_file("a.m3u"));
    CHECK(is_playlist_file("B.M3U8"));
    CHECK(is_playlist_file("/x/y/list.pls"));
    CHECK(is_playlist_file("C:\\Music\\Album.CUE"));
    CHECK(is_playlist_file("dir.with.dots/list.m3u"));
    CHECK(!is_playlist_file("a.mp3"));
    CHECK(!is_playlist_file("m3u"));
    CHECK(!is_playlist_file("dir.m3u/song.flac"));
    CHECK(!is_playlist_file(".m3u"));  // a hidden file named ".m3u" has no extension
    CHECK(!is_playlist_file(""));
}

TEST(m3u_extinf_hints_bom_crlf) {
    const std::string text =
        "\xEF\xBB\xBF#EXTM3U\r\n"
        "#EXTINF:215,Jay Chou - Qi Li Xiang\r\n"
        "#EXTALB:Common Jasmine Orange\r\n"
        "a.mp3\r\n"
        "\r\n"
        "# just a comment\r\n"
        "#EXTINF:-1,Just A Title\r\n"
        "sub/b.flac\r\n"
        "  c.ogg  \r\n"
        "#EXTINF:12.5,A - B - C\n"
        "/abs/d.wav\n"
        "#EXTINF:30,\n"
        "#EXTGRP:ignored\n"
        "e.mp3";
    const auto v = parse_m3u(text, "/music/lists");
    CHECK_EQ(v.size(), size_t(5));
    if (v.size() != 5) return;
    CHECK_EQ(v[0].path, A("/music/lists/a.mp3"));
    CHECK_EQ(v[0].artist, std::string("Jay Chou"));
    CHECK_EQ(v[0].title, std::string("Qi Li Xiang"));
    CHECK_EQ(v[0].album, std::string("Common Jasmine Orange"));
    CHECK_NEAR(v[0].duration, 215, 1e-9);
    CHECK(!v[0].cue);

    CHECK_EQ(v[1].path, A("/music/lists/sub/b.flac"));
    CHECK_EQ(v[1].title, std::string("Just A Title"));  // no " - ": no artist
    CHECK_EQ(v[1].artist, std::string());
    CHECK_EQ(v[1].album, std::string());
    CHECK_NEAR(v[1].duration, -1, 1e-9);

    CHECK_EQ(v[2].path, A("/music/lists/c.ogg"));  // hints don't leak
    CHECK_EQ(v[2].title, std::string());
    CHECK_NEAR(v[2].duration, -1, 1e-9);

    CHECK_EQ(v[3].path, A("/abs/d.wav"));
    CHECK_EQ(v[3].artist, std::string("A"));
    CHECK_EQ(v[3].title, std::string("B - C"));  // split at the first " - "
    CHECK_NEAR(v[3].duration, 12.5, 1e-9);

    CHECK_EQ(v[4].path, A("/music/lists/e.mp3"));
    CHECK_EQ(v[4].title, std::string());
    CHECK_NEAR(v[4].duration, 30, 1e-9);
}

TEST(m3u_extinf_variants) {
    const std::string text =
        "#EXTINF:-1 tvg-id=\"x,y\" group-title=\"G\",Station - Name\n"
        "s.mp3\n"
        "#EXTINF:0,Zero Length\n"
        "z.mp3\n"
        "#EXTINF:abc,Bad Duration\n"
        "b.mp3\n"
        "#extinf:7,lower case tag\n"
        "l.mp3\n"
        "#EXTINF:9\n"
        "n.mp3\n"
        "#EXTINF:5,\xE3\x80\x80\xE5\x91\xA8\xE6\x9D\xB0\xE4\xBC\xA6 - \xE6\x99\xB4\xE5\xA4\xA9\xE3\x80\x80\n"
        "cjk.mp3\n";
    const auto v = parse_m3u(text, "/b");
    CHECK_EQ(v.size(), size_t(6));
    if (v.size() != 6) return;
    CHECK_EQ(v[0].artist, std::string("Station"));
    CHECK_EQ(v[0].title, std::string("Name"));
    CHECK_NEAR(v[0].duration, -1, 1e-9);
    CHECK_NEAR(v[1].duration, -1, 1e-9);  // 0 = unknown
    CHECK_EQ(v[1].title, std::string("Zero Length"));
    CHECK_NEAR(v[2].duration, -1, 1e-9);
    CHECK_EQ(v[2].title, std::string("Bad Duration"));
    CHECK_EQ(v[3].title, std::string("lower case tag"));
    CHECK_NEAR(v[3].duration, 7, 1e-9);
    CHECK_EQ(v[4].title, std::string());
    CHECK_NEAR(v[4].duration, 9, 1e-9);
    // Ideographic spaces around the display text are trimmed.
    CHECK_EQ(v[5].artist, std::string("\xE5\x91\xA8\xE6\x9D\xB0\xE4\xBC\xA6"));
    CHECK_EQ(v[5].title, std::string("\xE6\x99\xB4\xE5\xA4\xA9"));
}

TEST(m3u_windows_paths_and_urls) {
    const std::string text =
        "..\\Music\\a.mp3\n"
        ".\\x\\..\\b.mp3\n"
        "file:///home/u/%E5%91%A8%E6%9D%B0%E4%BC%A6/%E6%99%B4%E5%A4%A9.mp3\n"
        "file://localhost/tmp/a%20b%2x.mp3\n"
        "#EXTINF:100,Some Radio\n"
        "http://example.com/stream.mp3\n"
        "f.mp3\n"
        "https://example.com/a.mp3\n"
        "rtsp://example.com/live\n"
        "mms://example.com/live\n"
        "\"quoted name.mp3\"\n"
        "file:///tmp/nul%00byte.mp3\n"
        "/abs/./dir//g.flac\n";
    const auto v = parse_m3u(text, "/home/u/lists");
    CHECK_EQ(v.size(), size_t(7));
    if (v.size() != 7) return;
    CHECK_EQ(v[0].path, A("/home/u/Music/a.mp3"));
    CHECK_EQ(v[1].path, A("/home/u/lists/b.mp3"));
    CHECK_EQ(v[2].path, A("/home/u/\xE5\x91\xA8\xE6\x9D\xB0\xE4\xBC\xA6/\xE6\x99\xB4\xE5\xA4\xA9.mp3"));
    CHECK_EQ(v[3].path, A("/tmp/a b%2x.mp3"));  // invalid escape kept literally
    CHECK_EQ(v[4].path, A("/home/u/lists/f.mp3"));
    CHECK_EQ(v[4].title, std::string());  // the skipped URL consumed the #EXTINF
    CHECK_EQ(v[5].path, A("/home/u/lists/quoted name.mp3"));
    CHECK_EQ(v[6].path, A("/abs/dir/g.flac"));

#ifndef _WIN32
    // Windows absolute paths cannot be resolved on Linux: kept as written
    // (with '/' separators) instead of being glued under the list's folder.
    const auto w = parse_m3u("C:\\Music\\c.mp3\nfile:///C:/Music/e.mp3\n", "/home/u/lists");
    CHECK_EQ(w.size(), size_t(2));
    if (w.size() == 2) {
        CHECK_EQ(w[0].path, std::string("C:/Music/c.mp3"));
        CHECK_EQ(w[1].path, std::string("/C:/Music/e.mp3"));
    }
#else
    const auto w = parse_m3u("C:/Music/c.mp3\nfile:///C:/Music/%E6%99%B4.mp3\nfile:///D|/x.mp3\n"
                             "file://server/share/y.mp3\n\\Music\\root.mp3\n",
                             "E:\\lists");
    CHECK_EQ(w.size(), size_t(5));
    if (w.size() == 5) {
        CHECK_EQ(w[0].path, std::string("C:\\Music\\c.mp3"));
        CHECK_EQ(w[1].path, std::string("C:\\Music\\\xE6\x99\xB4.mp3"));
        CHECK_EQ(w[2].path, std::string("D:\\x.mp3"));
        CHECK_EQ(w[3].path, std::string("\\\\server\\share\\y.mp3"));
        CHECK_EQ(w[4].path, std::string("E:\\Music\\root.mp3"));  // root-relative: the list's drive
    }
    // UNC paths survive (std::filesystem on MinGW does not parse them).
    const auto u = parse_m3u("\\\\nas\\music\\a\\..\\b.mp3\nsub\\c.mp3\n..\\..\\..\\x.mp3\n//nas/music/./d.mp3\n",
                             "\\\\nas\\music\\lists");
    CHECK_EQ(u.size(), size_t(4));
    if (u.size() == 4) {
        CHECK_EQ(u[0].path, std::string("\\\\nas\\music\\b.mp3"));
        CHECK_EQ(u[1].path, std::string("\\\\nas\\music\\lists\\sub\\c.mp3"));
        CHECK_EQ(u[2].path, std::string("\\\\nas\\music\\x.mp3"));  // never above the share
        CHECK_EQ(u[3].path, std::string("\\\\nas\\music\\d.mp3"));
    }
#endif
}

TEST(m3u_wp_cue_and_extart) {
    const std::string text =
        "#EXTM3U\n"
        "#EXTINF:120,Artist - Song\n"
        "#WP-CUE:33.44,153.44,2\n"
        "image.flac\n"
        "#EXTART:Someone\n"
        "#EXTINF:5,Plain\n"
        "g.mp3\n"
        "#WP-CUE:bad\n"
        "h.mp3\n"
        "#WP-CUE:400.5,0,7\n"
        "image.flac\n";
    const auto v = parse_m3u(text, "/m");
    CHECK_EQ(v.size(), size_t(4));
    if (v.size() != 4) return;
    CHECK(v[0].cue);
    CHECK_NEAR(v[0].start, 33.44, 1e-9);
    CHECK_NEAR(v[0].end, 153.44, 1e-9);
    CHECK_EQ(v[0].track_no, 2);
    CHECK_NEAR(v[0].duration, 120, 1e-9);
    CHECK_EQ(v[0].artist, std::string("Artist"));
    CHECK_EQ(v[1].artist, std::string("Someone"));
    CHECK_EQ(v[1].title, std::string("Plain"));
    CHECK(!v[1].cue);
    CHECK(!v[2].cue);
    CHECK(v[3].cue);
    CHECK_NEAR(v[3].start, 400.5, 1e-9);
    CHECK_NEAR(v[3].end, 0, 1e-9);
    CHECK_EQ(v[3].track_no, 7);
}

TEST(pls_keys_in_any_order) {
    const std::string text =
        "[playlist]\r\n"
        "NumberOfEntries=4\r\n"
        "Title2=Second Artist - Second\r\n"
        "File2=..\\b.mp3\r\n"
        "File1=a.mp3\r\n"
        "Length1=61\r\n"
        "Length2=-1\r\n"
        "file10=c.mp3\r\n"
        "TITLE10=Ten\r\n"
        "File3=http://radio.example.com/stream\r\n"
        "Title4=orphan title without file\r\n"
        "Version=2\r\n";
    const auto v = parse_pls(text, "/p/lists");
    CHECK_EQ(v.size(), size_t(3));
    if (v.size() != 3) return;
    CHECK_EQ(v[0].path, A("/p/lists/a.mp3"));
    CHECK_NEAR(v[0].duration, 61, 1e-9);
    CHECK_EQ(v[0].title, std::string());
    CHECK_EQ(v[1].path, A("/p/b.mp3"));
    CHECK_EQ(v[1].artist, std::string("Second Artist"));
    CHECK_EQ(v[1].title, std::string("Second"));
    CHECK_NEAR(v[1].duration, -1, 1e-9);
    CHECK_EQ(v[2].path, A("/p/lists/c.mp3"));  // N order: 1, 2, 10
    CHECK_EQ(v[2].title, std::string("Ten"));
}

TEST(cue_single_file_tracks) {
    const std::string text =
        "REM GENRE Pop\n"
        "REM COMMENT \"ExactAudioCopy\"\n"
        "PERFORMER \"Disc Artist\"\n"
        "TITLE \"The Album\"\n"
        "FILE \"image.wav\" WAVE\n"
        "  TRACK 01 AUDIO\n"
        "    TITLE \"One\"\n"
        "    INDEX 01 00:00:00\n"
        "  TRACK 02 AUDIO\n"
        "    TITLE \"Two\"\n"
        "    PERFORMER \"Guest\"\n"
        "    FLAGS DCP\n"
        "    INDEX 00 03:58:00\n"
        "    INDEX 01 04:00:37\n"
        "  TRACK 03 AUDIO\n"
        "    TITLE Three Unquoted\n"
        "    INDEX 01 07:30:74\n";
    const auto v = parse_cue(text, "/nonexistent_wp_dir/cues/album.cue");
    CHECK_EQ(v.size(), size_t(3));
    if (v.size() != 3) return;
    const double t2 = 240 + 37 / 75.0, t3 = 450 + 74 / 75.0;
    for (const auto& e : v) {
        CHECK(e.cue);
        CHECK_EQ(e.path, A("/nonexistent_wp_dir/cues/image.wav"));  // missing: kept
        CHECK_EQ(e.album, std::string("The Album"));
    }
    CHECK_EQ(v[0].title, std::string("One"));
    CHECK_EQ(v[0].artist, std::string("Disc Artist"));
    CHECK_EQ(v[0].track_no, 1);
    CHECK_NEAR(v[0].start, 0, 1e-9);
    CHECK_NEAR(v[0].end, t2, 1e-9);
    CHECK_NEAR(v[0].duration, t2, 1e-9);
    CHECK_EQ(v[1].title, std::string("Two"));
    CHECK_EQ(v[1].artist, std::string("Guest"));  // track PERFORMER overrides disc
    CHECK_NEAR(v[1].start, t2, 1e-9);             // INDEX 01, not INDEX 00
    CHECK_NEAR(v[1].end, t3, 1e-9);
    CHECK_NEAR(v[1].duration, t3 - t2, 1e-9);
    CHECK_EQ(v[2].title, std::string("Three Unquoted"));
    CHECK_EQ(v[2].track_no, 3);
    CHECK_NEAR(v[2].start, t3, 1e-9);
    CHECK_NEAR(v[2].end, 0, 1e-9);        // last track: to the end of the file
    CHECK_NEAR(v[2].duration, -1, 1e-9);  // unknown until tags are read
}

TEST(cue_multi_file_and_gap_layout) {
    const std::string text =
        "TITLE \"Live\"\n"
        "PERFORMER \"Band\"\n"
        "FILE \"cd1.flac\" WAVE\n"
        "  TRACK 01 AUDIO\n"
        "    TITLE \"A\"\n"
        "    INDEX 01 00:00:00\n"
        "  TRACK 02 AUDIO\n"
        "    TITLE \"B\"\n"
        "    INDEX 01 05:00:00\n"
        "FILE \"cd2.flac\" WAVE\n"
        "  TRACK 03 AUDIO\n"
        "    TITLE \"C\"\n"
        "    INDEX 01 00:00:00\n"
        "  TRACK 04 AUDIO\n"
        "    INDEX 01 02:00:00\n"
        "FILE data.bin BINARY\n"
        "  TRACK 05 MODE1/2352\n"
        "    INDEX 01 00:00:00\n";
    const auto v = parse_cue(text, "/nonexistent_wp_dir/live.cue");
    CHECK_EQ(v.size(), size_t(4));  // the data track is skipped
    if (v.size() == 4) {
        CHECK_EQ(v[0].path, A("/nonexistent_wp_dir/cd1.flac"));
        CHECK_NEAR(v[0].end, 300, 1e-9);
        CHECK_EQ(v[1].path, A("/nonexistent_wp_dir/cd1.flac"));
        CHECK_NEAR(v[1].start, 300, 1e-9);
        CHECK_NEAR(v[1].end, 0, 1e-9);  // next track is in another FILE
        CHECK_EQ(v[2].path, A("/nonexistent_wp_dir/cd2.flac"));
        CHECK_NEAR(v[2].start, 0, 1e-9);
        CHECK_NEAR(v[2].end, 120, 1e-9);
        CHECK_EQ(v[3].path, A("/nonexistent_wp_dir/cd2.flac"));
        CHECK_NEAR(v[3].end, 0, 1e-9);
        CHECK_EQ(v[3].title, std::string("Track 04"));  // no TITLE
        CHECK_EQ(v[3].artist, std::string("Band"));
        CHECK_EQ(v[3].track_no, 4);
    }

    // EAC "gaps appended to previous track" layout: TRACK 02 starts (INDEX 00)
    // in the first file but its INDEX 01 is in the second.
    const std::string gap =
        "FILE \"01.wav\" WAVE\n"
        "  TRACK 01 AUDIO\n"
        "    TITLE \"First\"\n"
        "    INDEX 01 00:00:00\n"
        "  TRACK 02 AUDIO\n"
        "    TITLE \"Second\"\n"
        "    INDEX 00 04:10:20\n"
        "FILE \"02.wav\" WAVE\n"
        "    INDEX 01 00:00:00\n";
    const auto g = parse_cue(gap, "/nonexistent_wp_dir/x.cue");
    CHECK_EQ(g.size(), size_t(2));
    if (g.size() == 2) {
        CHECK_EQ(g[0].path, A("/nonexistent_wp_dir/01.wav"));
        CHECK_NEAR(g[0].end, 0, 1e-9);
        CHECK_EQ(g[1].path, A("/nonexistent_wp_dir/02.wav"));
        CHECK_EQ(g[1].title, std::string("Second"));
        CHECK_NEAR(g[1].start, 0, 1e-9);
    }

    // Garbage and edge cases never crash and yield nothing usable.
    CHECK(parse_cue("", "/x/y.cue").empty());
    CHECK(parse_cue("TRACK 01 AUDIO\nINDEX 01 00:00:00\n", "/x/y.cue").empty());  // no FILE
    CHECK(parse_cue("FILE \"a.wav\" WAVE\nTRACK 01 AUDIO\nINDEX 01 xx:00:00\n", "/x/y.cue").empty());
    CHECK(parse_cue("FILE \"a.wav\" WAVE\nTRACK 01 AUDIO\nINDEX 01 99999999999:00:00\n", "/x/y.cue").empty());
}

TEST(cue_file_resolution_on_disk) {
    const std::string d = fresh_dir("cue_resolve");
    // Sheet made for a .wav that was later compressed to .flac.
    touch_file(J(d, "CDImage.flac"));
    const std::string cue1 =
        "FILE \"CDImage.wav\" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n";
    auto v = parse_cue(cue1, J(d, "a.cue"));
    CHECK_EQ(v.size(), size_t(1));
    if (!v.empty()) CHECK_EQ(v[0].path, J(d, "CDImage.flac"));

    // Different letter case on a case-sensitive file system.
    const std::string cue2 =
        "FILE \"cdimage.WAV\" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n";
    v = parse_cue(cue2, J(d, "b.cue"));
    CHECK_EQ(v.size(), size_t(1));
    if (!v.empty()) CHECK(paths::same_path(v[0].path, J(d, "CDImage.flac")));  // any case on Windows

    // FILE names something else entirely; the audio is named like the sheet.
    const std::string d2 = fresh_dir("cue_resolve2");
    touch_file(J(d2, "Album.ape"));
    touch_file(J(d2, "Other.flac"));
    const std::string cue3 =
        "FILE \"Range.wav\" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    INDEX 01 01:00:00\n";
    v = parse_cue(cue3, J(d2, "Album.cue"));
    CHECK_EQ(v.size(), size_t(2));
    for (const auto& e : v) CHECK_EQ(e.path, J(d2, "Album.ape"));

    // FILE with a folder that no longer applies: found next to the sheet.
    const std::string d3 = fresh_dir("cue_resolve3");
    touch_file(J(d3, "image.flac"));
    touch_file(J(d3, "Disc.wav"));
    v = parse_cue("FILE \"C:\\CD\\image.wav\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n"
                  "FILE \"..\\rip\\Disc.wav\" WAVE\nTRACK 02 AUDIO\nINDEX 01 00:00:00\n",
                  J(d3, "x.cue"));
    CHECK_EQ(v.size(), size_t(2));
    if (v.size() == 2) {
        CHECK_EQ(v[0].path, J(d3, "image.flac"));
        CHECK_EQ(v[1].path, J(d3, "Disc.wav"));
    }

    // Existing files are used as written; nothing matches → kept as missing.
    touch_file(J(d2, "Range.wav"));
    v = parse_cue(cue3, J(d2, "Album.cue"));
    if (!v.empty()) CHECK_EQ(v[0].path, J(d2, "Range.wav"));
    v = parse_cue("FILE \"Nope.wav\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\nFILE \"Nope2.wav\" WAVE\nTRACK 02 AUDIO\nINDEX 01 00:00:00\n",
                  J(d2, "Multi.cue"));
    CHECK_EQ(v.size(), size_t(2));
    if (v.size() == 2) {
        CHECK_EQ(v[0].path, J(d2, "Nope.wav"));  // multi-FILE: no sheet-name fallback
        CHECK_EQ(v[1].path, J(d2, "Nope2.wav"));
    }
}

TEST(load_gbk_m3u_and_cue) {
    const std::string d = fresh_dir("gbk");
    const std::string zhou = "\xE5\x91\xA8\xE6\x9D\xB0\xE4\xBC\xA6";      // 周杰伦
    const std::string qlx = "\xE4\xB8\x83\xE9\x87\x8C\xE9\xA6\x99";       // 七里香
    const std::string qingtian = "\xE6\x99\xB4\xE5\xA4\xA9";              // 晴天
    const std::string yinyue = "\xE9\x9F\xB3\xE4\xB9\x90";                // 音乐

    put(J(d, "old.m3u"), kGbkM3u);
    std::string err = "stale";
    auto v = load_playlist_file(J(d, "old.m3u"), &err);
    CHECK_EQ(err, std::string());
    CHECK_EQ(v.size(), size_t(2));
    if (v.size() == 2) {
        CHECK_EQ(v[0].artist, zhou);
        CHECK_EQ(v[0].title, qlx);
        CHECK_NEAR(v[0].duration, 269, 1e-9);
        CHECK_EQ(v[0].path, J(d, qlx + ".mp3"));
        CHECK_EQ(v[1].title, qingtian);
        CHECK_EQ(v[1].path, J(J(d, yinyue), qingtian + ".flac"));  // "音乐\晴天.flac"
    }

    // Same GBK bytes in a .m3u8 (invalid UTF-8) fall back to detection.
    put(J(d, "mislabelled.m3u8"), kGbkM3u);
    v = load_playlist_file(J(d, "mislabelled.m3u8"));
    CHECK_EQ(v.size(), size_t(2));
    if (!v.empty()) CHECK_EQ(v[0].title, qlx);

    // GBK cue whose FILE says .wav while only the .flac exists.
    touch_file(J(d, zhou + " - " + qlx + ".flac"));
    put(J(d, "album.cue"), kGbkCue);
    v = load_playlist_file(J(d, "album.cue"), &err);
    CHECK_EQ(err, std::string());
    CHECK_EQ(v.size(), size_t(2));
    if (v.size() == 2) {
        CHECK_EQ(v[0].path, J(d, zhou + " - " + qlx + ".flac"));
        CHECK_EQ(v[0].album, qlx);
        CHECK_EQ(v[0].artist, zhou);
        CHECK_EQ(v[0].title, "\xE6\x88\x91\xE7\x9A\x84\xE5\x9C\xB0\xE7\x9B\x98");  // 我的地盘
        CHECK_NEAR(v[0].end, 222, 1e-9);
        CHECK_EQ(v[1].title, qlx);
        CHECK_EQ(v[1].artist, zhou + " & \xE5\x90\x88\xE5\x94\xB1\xE5\x9B\xA2");  // & 合唱团
        CHECK_NEAR(v[1].start, 222, 1e-9);
        CHECK_EQ(v[1].track_no, 2);
    }
}

TEST(load_utf8_bom_utf16_and_sniffing) {
    const std::string d = fresh_dir("enc");
    put(J(d, "u.m3u8"), "\xEF\xBB\xBF#EXTM3U\n#EXTINF:3,\xE7\x8E\x8B\xE8\x8F\xB2 - \xE7\xBA\xA2\xE8\xB1\x86\n"
                        "\xE7\xBA\xA2\xE8\xB1\x86.mp3\n");
    auto v = load_playlist_file(J(d, "u.m3u8"));
    CHECK_EQ(v.size(), size_t(1));
    if (!v.empty()) {
        CHECK_EQ(v[0].artist, std::string("\xE7\x8E\x8B\xE8\x8F\xB2"));  // 王菲
        CHECK_EQ(v[0].path, J(d, "\xE7\xBA\xA2\xE8\xB1\x86.mp3"));      // 红豆.mp3
    }

    // Notepad "Unicode" (UTF-16LE with BOM).
    put(J(d, "w.m3u"), std::string_view(kUtf16M3u, sizeof kUtf16M3u - 1));
    v = load_playlist_file(J(d, "w.m3u"));
    CHECK_EQ(v.size(), size_t(1));
    if (!v.empty()) {
        CHECK_EQ(v[0].title, std::string("\xE7\xBA\xA2\xE8\xB1\x86"));
        CHECK_NEAR(v[0].duration, 10, 1e-9);
        CHECK_EQ(v[0].path, J(d, "\xE7\xBA\xA2\xE8\xB1\x86.mp3"));
    }

    // Unknown extension: content decides.
    put(J(d, "list.txt"), "[playlist]\nFile1=x.mp3\n");
    v = load_playlist_file(J(d, "list.txt"));
    CHECK_EQ(v.size(), size_t(1));
    if (!v.empty()) CHECK_EQ(v[0].path, J(d, "x.mp3"));
    put(J(d, "sheet.txt"), "FILE \"y.flac\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n");
    v = load_playlist_file(J(d, "sheet.txt"));
    CHECK_EQ(v.size(), size_t(1));
    if (!v.empty()) CHECK(v[0].cue);
    put(J(d, "plain.txt"), "z.mp3\n");
    v = load_playlist_file(J(d, "plain.txt"));
    CHECK_EQ(v.size(), size_t(1));

    // Uppercase extensions.
    put(J(d, "UP.PLS"), "[playlist]\nFile1=u.mp3\n");
    CHECK_EQ(load_playlist_file(J(d, "UP.PLS")).size(), size_t(1));
}

TEST(load_errors) {
    const std::string d = fresh_dir("errors");
    std::string err;
    CHECK(load_playlist_file(J(d, "missing.m3u"), &err).empty());
    CHECK(!err.empty());
    err.clear();
    CHECK(load_playlist_file(d, &err).empty());  // a directory
    CHECK(!err.empty());

    std::string big((16u << 20) + 1, '#');
    put(J(d, "big.m3u"), big);
    err.clear();
    CHECK(load_playlist_file(J(d, "big.m3u"), &err).empty());
    CHECK(!err.empty());
    big.resize(16u << 20);  // exactly at the limit: accepted
    big.back() = '\n';
    big += "a.mp3";
    big.erase(0, 6);
    put(J(d, "limit.m3u"), big);
    err.clear();
    const auto v = load_playlist_file(J(d, "limit.m3u"), &err);
    CHECK_EQ(err, std::string());
    CHECK_EQ(v.size(), size_t(1));

    put(J(d, "empty.m3u8"), "");
    err = "x";
    CHECK(load_playlist_file(J(d, "empty.m3u8"), &err).empty());
    CHECK_EQ(err, std::string());  // empty but valid
    CHECK(load_playlist_file(J(d, "missing.m3u")).empty());  // null error pointer is fine
}

TEST(save_load_round_trip) {
    const std::string d = fresh_dir("roundtrip");
    const std::string zhou = "\xE5\x91\xA8\xE6\x9D\xB0\xE4\xBC\xA6";
    const std::string qlx = "\xE4\xB8\x83\xE9\x87\x8C\xE9\xA6\x99";
    std::vector<TrackInfo> tracks(6);
    tracks[0].path = J(J(d, zhou), qlx + ".mp3");
    tracks[0].title = qlx;
    tracks[0].artist = zhou;
    tracks[0].album = qlx;
    tracks[0].duration = 299.6;
    tracks[1].path = J(J(d, "live"), "image.flac");
    tracks[1].title = "Two";
    tracks[1].artist = "Band";
    tracks[1].album = "Live";
    tracks[1].cue = true;
    tracks[1].start = 240 + 37 / 75.0;
    tracks[1].end = 450 + 74 / 75.0;
    tracks[1].track_no = 2;
    tracks[1].duration = tracks[1].end - tracks[1].start;
    tracks[2].path = A("/elsewhere_wp/x.mp3");
    tracks[3].path = J(d, "#1 hit.mp3");
    tracks[3].title = "Hit";
    tracks[3].duration = 0.2;
    tracks[4].path = J(J(d, "live"), "image.flac");
    tracks[4].cue = true;
    tracks[4].start = 450 + 74 / 75.0;
    tracks[4].end = 0;
    tracks[4].track_no = 3;
    tracks[4].title = "Multi\nLine";
    tracks[5].path = J(d, "only artist.mp3");
    tracks[5].artist = "Nobody";

    const std::string list = J(d, "list.m3u8");
    std::string err = "stale";
    CHECK(save_m3u8(list, tracks, true, &err));
    CHECK_EQ(err, std::string());
    const std::string text = read_all(list);
#ifdef _WIN32
    const std::string nl = "\r\n";
#else
    const std::string nl = "\n";
    CHECK(text.find('\r') == std::string::npos);
#endif
    CHECK(text.rfind("#EXTM3U" + nl, 0) == 0);
    CHECK(text.find("\xEF\xBB\xBF") == std::string::npos);
    CHECK(text.find("#EXTINF:300," + zhou + " - " + qlx + nl + "#EXTALB:" + qlx + nl + zhou + kSep + qlx + ".mp3" + nl) !=
          std::string::npos);
    CHECK(text.find("#EXTINF:210,Band - Two" + nl + "#EXTALB:Live" + nl + "#WP-CUE:240.493333,450.986667,2" + nl +
                    "live" + kSep + "image.flac" + nl) != std::string::npos);
    CHECK(text.find("#EXTINF:-1,x" + nl + tracks[2].path + nl) != std::string::npos);
    CHECK(text.find("#EXTINF:0,Hit" + nl + "." + kSep + "#1 hit.mp3" + nl) != std::string::npos);
    CHECK(text.find("#EXTINF:-1,Multi Line" + nl + "#WP-CUE:450.986667,0,3" + nl) != std::string::npos);
    CHECK(text.find("#EXTINF:-1,only artist" + nl) != std::string::npos);

    const auto v = load_playlist_file(list, &err);
    CHECK_EQ(err, std::string());
    CHECK_EQ(v.size(), tracks.size());
    if (v.size() == tracks.size()) {
        for (size_t i = 0; i < v.size(); ++i) {
            CHECK_EQ(v[i].path, tracks[i].path);
            CHECK_EQ(v[i].cue, tracks[i].cue);
            CHECK_NEAR(v[i].start, tracks[i].start, 1e-5);
            CHECK_NEAR(v[i].end, tracks[i].end, 1e-5);
            CHECK_EQ(v[i].album, tracks[i].album);
        }
        CHECK_EQ(v[0].title, qlx);
        CHECK_EQ(v[0].artist, zhou);
        CHECK_NEAR(v[0].duration, 300, 1e-9);
        CHECK_EQ(v[1].title, std::string("Two"));
        CHECK_EQ(v[1].artist, std::string("Band"));
        CHECK_EQ(v[1].track_no, 2);
        CHECK_NEAR(v[1].duration, 210, 1e-9);
        CHECK_NEAR(v[2].duration, -1, 1e-9);
        CHECK_EQ(v[3].title, std::string("Hit"));
        CHECK_EQ(v[4].track_no, 3);
        CHECK_EQ(v[4].title, std::string("Multi Line"));
    }

    // Absolute paths when asked.
    CHECK(save_m3u8(list, tracks, false));
    const std::string abs_text = read_all(list);
    CHECK(abs_text.find(nl + tracks[0].path + nl) != std::string::npos);
    CHECK(abs_text.find(nl + tracks[3].path + nl) != std::string::npos);
    const auto w = load_playlist_file(list);
    CHECK_EQ(w.size(), tracks.size());
    if (w.size() == tracks.size()) CHECK_EQ(w[0].path, tracks[0].path);

    // Empty list and an unwritable target.
    CHECK(save_m3u8(J(d, "empty.m3u8"), {}, true));
    CHECK_EQ(read_all(J(d, "empty.m3u8")), "#EXTM3U" + nl);
    CHECK(load_playlist_file(J(d, "empty.m3u8")).empty());
    err.clear();
    CHECK(!save_m3u8(J(J(d, "no_such_dir"), "x.m3u8"), tracks, true, &err));
    CHECK(!err.empty());
}

TEST(expand_paths_tree) {
    const std::string root = fresh_dir("tree");
    touch_file(J(root, "a.mp3"));
    touch_file(J(root, "B.flac"));
    touch_file(J(root, "notes.txt"));
    put(J(root, "list.m3u"), "a.mp3\nB.flac\n");
    touch_file(J(root, "Album.flac"));
    const std::string sheet =
        "TITLE \"Alb\"\nFILE \"Album.wav\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"T1\"\n    INDEX 01 00:00:00\n"
        "  TRACK 02 AUDIO\n    TITLE \"T2\"\n    INDEX 01 03:00:00\n";
    put(J(root, "Album.cue"), sheet);
    put(J(root, "Album (copy).cue"), sheet);  // same sheet twice: tracks appear once
    put(J(root, "broken.cue"), "FILE \"gone.wav\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n");  // audio missing
    touch_file(J(J(root, "sub"), "10.mp3"));
    touch_file(J(J(root, "sub"), "2.mp3"));
    touch_file(J(J(root, "sub"), "cover.jpg"));
    put(J(J(root, "sub"), "inner.m3u8"), "10.mp3\n");
    touch_file(J(J(root, "sub2"), "x.ogg"));

    auto names = [](const std::vector<PlaylistEntry>& v) {
        std::string s;
        for (const auto& e : v) {
            if (!s.empty()) s += '|';
            s += paths::filename(e.path);
            if (e.cue) s += "#" + std::to_string(e.track_no);
        }
        return s;
    };

    const auto scan = expand_paths({root});
    CHECK_EQ(names(scan), std::string("a.mp3|Album.flac#1|Album.flac#2|B.flac|2.mp3|10.mp3|x.ogg"));
    for (const auto& e : scan) {
        if (!e.cue) continue;
        CHECK_EQ(e.path, J(root, "Album.flac"));
        CHECK_EQ(e.album, std::string("Alb"));
    }

    // Top-level order is the user's; playlists and sheets expand; other files
    // are skipped; an audio path that does not exist is kept (shown missing).
    const auto mixed = expand_paths({J(J(root, "sub2"), "x.ogg"), J(root, "sub"), J(root, "list.m3u"),
                                     J(root, "Album.cue"), J(root, "notes.txt"), J(root, "missing.mp3"), "",
                                     J(root, "Album.flac")});
    CHECK_EQ(names(mixed), std::string("x.ogg|2.mp3|10.mp3|a.mp3|B.flac|Album.flac#1|Album.flac#2|missing.mp3|Album.flac"));
    CHECK(expand_paths({}).empty());
    CHECK(expand_paths({J(root, "does_not_exist_dir")}).empty());
}

TEST(zz_cleanup) {
    std::error_code ec;
    fs::remove_all(paths::to_path(tmp_root()), ec);
    CHECK(!paths::exists(tmp_root()));
}

TEST_MAIN()
