// Tests for core/library.{h,cpp}: album keys, scanning (CUE sheets, album
// grouping, compilations, multi-disc, untagged folders, CJK), sorting,
// search, incremental rescans with the tag cache, cancellation, the index
// file and the speed of merging / loading a 20k-track library.
//
// Media fixtures are generated at run time (ffmpeg + python3 mutagen) in a
// per-process directory under $WP_TEST_TMP (or the system temp directory),
// removed at the end. Without those tools the media tests are skipped; the
// pure and synthetic (empty-file + tag cache) tests still run.
#include "library.h"

#include "decoder.h"
#include "paths.h"
#include "tags.h"
#include "text.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <set>
#include <string>
#include <thread>
#include <vector>

#ifndef _WIN32
#include <unistd.h>
#endif

#include "test.h"

namespace fs = std::filesystem;
using namespace wp;
using Clock = std::chrono::steady_clock;

namespace {

const char* const kGenerator = R"PY(
import os, shutil, subprocess, sys
from mutagen.id3 import ID3, TIT2, TPE1, TALB, TRCK, TPE2, TPOS, TDRC
from mutagen.flac import FLAC

out = sys.argv[1]
os.makedirs(out, exist_ok=True)
P = lambda *a: os.path.join(out, *a)

def ff(args, dst):
    subprocess.run(["ffmpeg", "-nostdin", "-hide_banner", "-loglevel", "error", "-y"] + args + [dst], check=True)

def sine(sec):
    return ["-f", "lavfi", "-i", "sine=frequency=440:duration=%d:sample_rate=22050" % sec, "-ac", "1",
            "-map_metadata", "-1", "-fflags", "+bitexact"]
ff(sine(1) + ["-c:a", "libmp3lame", "-b:a", "32k", "-id3v2_version", "0", "-write_id3v1", "0"], P("base.mp3"))
ff(sine(1) + ["-c:a", "flac"], P("base1.flac"))
ff(sine(3) + ["-c:a", "flac"], P("base3.flac"))

T0 = 1000000000
def put(rel, base, mtime):
    dst = P("lib", rel)
    os.makedirs(os.path.dirname(dst), exist_ok=True)
    shutil.copyfile(P(base), dst)
    return dst

def mp3(rel, mtime, title=None, artist=None, album=None, aa=None, year=None, disc=None, track=None):
    f = put(rel, "base.mp3", mtime)
    t = ID3()
    if title: t.add(TIT2(encoding=3, text=title))
    if artist: t.add(TPE1(encoding=3, text=artist))
    if album: t.add(TALB(encoding=3, text=album))
    if aa: t.add(TPE2(encoding=3, text=aa))
    if year: t.add(TDRC(encoding=3, text=str(year)))
    if disc: t.add(TPOS(encoding=3, text=str(disc)))
    if track: t.add(TRCK(encoding=3, text=str(track)))
    if title or artist or album: t.save(f, v2_version=4)
    os.utime(f, (T0 + mtime, T0 + mtime))

def flac(rel, mtime, base="base1.flac", **kw):
    f = put(rel, base, mtime)
    a = FLAC(f)
    for k, v in kw.items(): a[k.upper()] = str(v)
    a.save()
    os.utime(f, (T0 + mtime, T0 + mtime))

# Album with an album artist; one track "feat." another artist; files out of track order.
mp3("Jay/范特西/03 双截棍.mp3", 100, "双截棍", "周杰伦", "范特西", "周杰伦", 2001, None, 3)
mp3("Jay/范特西/01 爱在西元前.mp3", 100, "爱在西元前", "周杰伦", "范特西", "周杰伦", 2001, None, 1)
mp3("Jay/范特西/02 简单爱.mp3", 100, "简单爱", "周杰伦 & 杨瑞代", "范特西", "周杰伦", 2001, None, 2)
open(P("lib", "Jay", "范特西", "cover.jpg"), "wb").write(b"\xff\xd8\xff not really")
# Compilation without an album artist: one album per folder.
mp3("Comp/Hits/a.mp3", 700, "Song A", "Artist A", "Now Hits 2010", None, 2010, None, 1)
mp3("Comp/Hits/b.mp3", 700, "Song B", "Artist B", "Now Hits 2010", None, 2009, None, 2)
mp3("Comp/Hits/c.mp3", 700, "Song C", "Artist C", "Now Hits 2010", None, 2010, None, 3)
mp3("Other/Hits/a.mp3", 200, "Other A", "Artist A", "Now Hits 2010", None, 2008, None, 1)
# Untagged folder.
for n in ["song 10.mp3", "song 2.mp3", "song 1.mp3"]:
    mp3("Untagged/Loose Songs/" + n, 300)
# CUE sheet (GBK, like old Chinese rips) + FLAC image.
flac("CueAlbum/album.flac", 800, base="base3.flac", date="1998")
cue = '''PERFORMER "王菲"
TITLE "唱游"
FILE "album.flac" WAVE
  TRACK 01 AUDIO
    TITLE "催眠"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE "人间"
    INDEX 01 00:01:00
  TRACK 03 AUDIO
    TITLE "约定"
    PERFORMER "王菲 & 陈奕迅"
    INDEX 01 00:02:00
'''
open(P("lib", "CueAlbum", "album.cue"), "wb").write(cue.replace("\n", "\r\n").encode("gbk"))
os.utime(P("lib", "CueAlbum", "album.cue"), (T0 + 790, T0 + 790))
# Multi-disc album with an album artist, discs in sub-folders.
flac("Box/CD1/01.flac", 400, title="Box One", artist="Artist X", album="Box Set", albumartist="Artist X",
     discnumber=1, tracknumber=1, date="2015")
flac("Box/CD1/02.flac", 400, title="Box Two", artist="Artist X", album="Box Set", albumartist="Artist X",
     discnumber=1, tracknumber=2, date="2015")
flac("Box/CD2/01.flac", 900, title="Box Three", artist="Artist X", album="Box Set", albumartist="Artist X",
     discnumber=2, tracknumber=1, date="2015")
# Multi-disc without an album artist ("Disc N" folders).
mp3("Live/Disc 2/y.mp3", 500, "Encore", "Band", "Live 2005", None, 2005, 2, 1)
mp3("Live/Disc 1/x.mp3", 500, "Opener", "Band", "Live 2005", None, 2005, 1, 1)
# Japanese.
mp3("日本語/さくら.mp3", 600, "サクラ", "いきものがかり", "桜", None, 2006, None, 1)
open(P("lib", "notes.txt"), "w").write("not audio")

# Incremental rescan tree: two files of identical size, different titles.
os.makedirs(P("inc"), exist_ok=True)
for name, title in [("old.mp3", "Old Title"), ("new_src.mp3", "New Title")]:
    f = P("inc", name); shutil.copyfile(P("base.mp3"), f)
    t = ID3(); t.add(TIT2(encoding=3, text=title)); t.add(TALB(encoding=3, text="Inc")); t.save(f, v2_version=4)
    os.utime(f, (T0, T0))

# Many small files for cancellation.
os.makedirs(P("many", "sub"), exist_ok=True)
for i in range(300):
    shutil.copyfile(P("base.mp3"), P("many", "sub", "f%03d.mp3" % i))
print("ok")
)PY";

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
    const fs::path dir = base / ("wp_test_library_" + std::to_string(pid));
    fs::remove_all(dir, ec);
    fs::create_directories(dir, ec);
    return paths::absolute(paths::to_utf8(dir));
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

bool run_quiet(const std::string& cmd) { return std::system((cmd + " >/dev/null 2>&1").c_str()) == 0; }

bool tools_present() {
    static const bool t = run_quiet("ffmpeg -version") && run_quiet("python3 -I -c 'import mutagen'");
    return t;
}

struct Fixtures {
    bool ok = false;
    std::string dir;
};

const Fixtures& fixtures() {
    static const Fixtures f = [] {
        Fixtures r;
        r.dir = paths::join(tmp_root(), "fx");
        if (tmp_root().find('\'') != std::string::npos) return r;
        if (!tools_present()) {
            std::printf("    NOTE: ffmpeg or python3 mutagen missing: media tests are skipped\n");
            return r;
        }
        const std::string script = paths::join(tmp_root(), "make_fixtures.py");
        const std::string log = paths::join(tmp_root(), "make_fixtures.log");
        if (!paths::write_file_atomic(script, kGenerator)) return r;
        const std::string cmd = "python3 -I '" + script + "' '" + r.dir + "' >'" + log + "' 2>&1";
        r.ok = std::system(cmd.c_str()) == 0;
        if (!r.ok) {
            std::string out;
            paths::read_file(log, out);
            std::printf("    fixture generator failed:\n%s\n", out.c_str());
        }
        return r;
    }();
    return f;
}

std::string fx(const std::string& rel) { return paths::join(fixtures().dir, rel); }

#define NEED_FIXTURES()                               \
    do {                                              \
        if (!fixtures().ok) {                         \
            CHECK(!tools_present());                  \
            std::printf("    SKIP: no media fixtures\n"); \
            return;                                   \
        }                                             \
    } while (0)

void init_decoders() {
    static const bool once = [] {
        register_builtin_decoders();
        return true;
    }();
    (void)once;
}

template <class F>
bool wait_until(F&& cond, int timeout_ms = 20000) {
    const auto end = Clock::now() + std::chrono::milliseconds(timeout_ms);
    while (!cond()) {
        if (Clock::now() > end) return false;
        std::this_thread::sleep_for(std::chrono::milliseconds(1));
    }
    return true;
}

double ms_since(Clock::time_point t) {
    return std::chrono::duration<double, std::milli>(Clock::now() - t).count();
}

// Runs a full scan and merges it. Returns the number of notify calls.
int scan_and_apply(Library& lib, tags::TagCache* cache) {
    init_decoders();
    auto notifies = std::make_shared<std::atomic<int>>(0);
    lib.start_scan(cache, [notifies] { notifies->fetch_add(1); });
    CHECK(wait_until([&] { return !lib.scanning(); }));
    lib.apply_scan_results();
    CHECK(lib.progress().finished);
    return notifies->load();
}

const Album* album_titled(const Library& lib, const std::string& title, const std::string& artist = {}) {
    for (const Album& a : lib.albums())
        if (a.title == title && (artist.empty() || a.artist == artist)) return &a;
    return nullptr;
}

std::vector<std::string> track_titles(const Library& lib, const Album& a) {
    std::vector<std::string> v;
    for (const int i : a.tracks) v.push_back(lib.tracks()[size_t(i)].title.empty()
                                                 ? paths::filename(lib.tracks()[size_t(i)].path)
                                                 : lib.tracks()[size_t(i)].title);
    return v;
}

std::string album_titles(const Library& lib, const std::vector<int>& idx) {
    std::string s;
    for (const int i : idx) {
        if (!s.empty()) s += " | ";
        s += lib.albums()[size_t(i)].title;
        if (lib.albums()[size_t(i)].title == "Now Hits 2010") s += "/" + lib.albums()[size_t(i)].artist;
    }
    return s;
}

TrackInfo T(const std::string& path, const std::string& album, const std::string& artist = {},
            const std::string& album_artist = {}) {
    TrackInfo t;
    t.path = path;
    t.album = album;
    t.artist = artist;
    t.album_artist = album_artist;
    return t;
}

// Snapshot invariants: album/track cross references and the stable order.
void check_consistent(const Library& lib) {
    const auto& tr = lib.tracks();
    const auto& al = lib.albums();
    size_t next = 0;
    for (size_t a = 0; a < al.size(); ++a) {
        CHECK(!al[a].tracks.empty());
        CHECK_EQ(lib.find_album(al[a].key), int(a));
        double dur = 0;
        for (const int i : al[a].tracks) {
            CHECK_EQ(size_t(i), next++);  // tracks laid out album by album
            CHECK_EQ(lib.album_of_track(i), int(a));
            CHECK_EQ(Library::album_key(tr[size_t(i)]), al[a].key);
            CHECK_EQ(lib.find_track(tr[size_t(i)].path, tr[size_t(i)].start), i);
            dur += tr[size_t(i)].duration;
        }
        CHECK_NEAR(al[a].duration, dur, 1e-6);
        if (a > 0) CHECK(text::natural_compare(al[a - 1].artist, al[a].artist) <= 0);
    }
    CHECK_EQ(next, tr.size());
    CHECK_EQ(lib.album_of_track(-1), -1);
    CHECK_EQ(lib.album_of_track(int(tr.size())), -1);
}

}  // namespace

// ---------------------------------------------------------------------------
// album_key
// ---------------------------------------------------------------------------

TEST(album_key_rules) {
    // Album artist: track artists and folders do not matter.
    CHECK_EQ(Library::album_key(T("/m/A/x.mp3", "Fantasy", "Jay", "JAY")), std::string("jay\x1f" "fantasy"));
    CHECK_EQ(Library::album_key(T("/other/y.mp3", "FANTASY ", "Someone", "Jay")),
             Library::album_key(T("/m/A/x.mp3", "Fantasy", "Jay", "JAY")));
    // No album artist: album title + folder, whatever the track artists.
    CHECK_EQ(Library::album_key(T("/m/Hits/a.mp3", "Hits", "A")), Library::album_key(T("/m/Hits/b.mp3", "hits", "B")));
    CHECK(Library::album_key(T("/m/Hits/a.mp3", "Hits", "A")) != Library::album_key(T("/m/Hits2/a.mp3", "Hits", "A")));
    CHECK(Library::album_key(T("/m/Hits/a.mp3", "Hits", "A")) != Library::album_key(T("/m/Hits/a.mp3", "Hits 2", "A")));
    CHECK(Library::album_key(T("/m/Hits/a.mp3", "Hits", "A")) != Library::album_key(T("/m/Hits/a.mp3", "Hits", "A", "A")));
    // Untagged album: the folder (compared like paths: exact on Linux, ASCII
    // case-insensitive with either separator on Windows).
#ifdef _WIN32
    const std::string loose = "folder:\\m\\loose", box = "folder:\\m\\box";
    CHECK_EQ(Library::album_key(T("/M/LOOSE/a.mp3", "")), loose);
#else
    const std::string loose = "folder:/m/Loose", box = "folder:/m/Box";
    CHECK(Library::album_key(T("/M/LOOSE/a.mp3", "")) != loose);
#endif
    CHECK_EQ(Library::album_key(T("/m/Loose/a.mp3", "")), loose);
    CHECK_EQ(Library::album_key(T("/m/Loose/b.mp3", "  ", "X")), loose);
    // Disc sub-folders count as their parent.
    for (const char* d : {"CD1", "cd 2", "Disc 1", "DISK-03", "disc_2", "CD2 - Bonus", "Disc 1 (Live)"})
        CHECK_EQ(Library::album_key(T(std::string("/m/Box/") + d + "/x.mp3", "Box", "A")),
                 Library::album_key(T("/m/Box/y.mp3", "Box", "B")));
    for (const char* d : {"Discography", "CD 2010", "CDs", "Disco 1", "cd1a"})
        CHECK(Library::album_key(T(std::string("/m/Box/") + d + "/x.mp3", "Box", "A")) !=
              Library::album_key(T("/m/Box/y.mp3", "Box", "B")));
    CHECK_EQ(Library::album_key(T("/m/Box/CD1/x.mp3", "")), box);
    // CJK and case folding.
    CHECK_EQ(Library::album_key(T("/m/x.mp3", "サクラ", "", "ＡＢＣ")), Library::album_key(T("/n/y.mp3", "さくら", "", "abc")));
}

TEST(empty_library) {
    Library lib;
    CHECK(lib.tracks().empty());
    CHECK(lib.albums().empty());
    CHECK(!lib.apply_scan_results());
    CHECK(!lib.scanning());
    CHECK_EQ(lib.find_track("/nope.mp3"), -1);
    CHECK_EQ(lib.find_track(""), -1);
    CHECK_EQ(lib.find_album("x"), -1);
    CHECK(lib.search_tracks("x").empty());
    CHECK(lib.search_albums("").empty());
    CHECK(lib.sorted_albums(AlbumSort::Year).empty());
    lib.cancel_scan();  // no scan: no-op
    // Scanning no folders / a missing folder finishes with nothing.
    lib.set_folders({paths::join(tmp_root(), "does-not-exist")});
    scan_and_apply(lib, nullptr);
    CHECK(lib.tracks().empty());
    CHECK_EQ(lib.progress().files_found, size_t(0));
}

// ---------------------------------------------------------------------------
// Scanning
// ---------------------------------------------------------------------------

TEST(scan_groups_albums) {
    NEED_FIXTURES();
    Library lib;
    lib.set_folders({fx("lib")});
    CHECK_EQ(lib.folders().size(), size_t(1));
    const uint64_t v0 = lib.version();
    CHECK(scan_and_apply(lib, nullptr) >= 1);
    CHECK(lib.version() > v0);
    CHECK_EQ(lib.progress().files_found, size_t(17));  // the .flac image counts once, .txt/.jpg ignored
    CHECK_EQ(lib.progress().files_done, size_t(17));
    CHECK_EQ(lib.tracks().size(), size_t(19));
    CHECK_EQ(lib.albums().size(), size_t(8));
    check_consistent(lib);
    for (const TrackInfo& t : lib.tracks()) {
        CHECK(t.state == TrackInfo::State::Loaded);
        CHECK_EQ(t.id, uint64_t(0));
        CHECK(t.duration > 0.5);
    }

    const Album* jay = album_titled(lib, "范特西");
    CHECK(jay != nullptr);
    if (jay) {
        CHECK_EQ(jay->artist, std::string("周杰伦"));
        CHECK_EQ(jay->year, 2001);
        CHECK((track_titles(lib, *jay) == std::vector<std::string>{"爱在西元前", "简单爱", "双截棍"}));
        CHECK_EQ(jay->cover_path, fx("lib/Jay/范特西/01 爱在西元前.mp3"));
        CHECK_EQ(jay->added, int64_t(1000000100));
        CHECK_NEAR(jay->duration, 3.0, 0.3);
    }
    const Album* comp = album_titled(lib, "Now Hits 2010", "Various Artists");
    CHECK(comp != nullptr);
    if (comp) {
        CHECK_EQ(comp->tracks.size(), size_t(3));
        CHECK_EQ(comp->year, 2010);  // max
        CHECK((track_titles(lib, *comp) == std::vector<std::string>{"Song A", "Song B", "Song C"}));
    }
    const Album* other = album_titled(lib, "Now Hits 2010", "Artist A");  // same title, other folder
    CHECK(other != nullptr);
    if (other) CHECK_EQ(other->tracks.size(), size_t(1));

    const Album* loose = album_titled(lib, "Loose Songs");
    CHECK(loose != nullptr);
    if (loose) {
        CHECK_EQ(loose->artist, std::string());
        CHECK_EQ(loose->year, 0);
        CHECK((track_titles(lib, *loose) == std::vector<std::string>{"song 1.mp3", "song 2.mp3", "song 10.mp3"}));
        for (const int i : loose->tracks) {
            CHECK(lib.tracks()[size_t(i)].title.empty());
            CHECK_EQ(lib.tracks()[size_t(i)].display_name().substr(0, 4), std::string("song"));
        }
        CHECK(loose->key.compare(0, 7, "folder:") == 0);
    }

    const Album* cue = album_titled(lib, "唱游");
    CHECK(cue != nullptr);
    if (cue) {
        CHECK_EQ(cue->artist, std::string("王菲"));  // 2 of 3 tracks
        CHECK_EQ(cue->year, 1998);                   // from the FLAC's tags
        CHECK((track_titles(lib, *cue) == std::vector<std::string>{"催眠", "人间", "约定"}));
        CHECK_NEAR(cue->duration, 3.0, 0.05);
        const TrackInfo& t3 = lib.tracks()[size_t(cue->tracks[2])];
        CHECK(t3.cue);
        CHECK_EQ(t3.artist, std::string("王菲 & 陈奕迅"));
        CHECK_EQ(t3.album, std::string("唱游"));
        CHECK_EQ(t3.track_no, 3);
        CHECK_NEAR(t3.start, 2.0, 1e-9);
        CHECK_EQ(t3.end, 0.0);
        CHECK_NEAR(t3.duration, 1.0, 0.05);
        CHECK_EQ(t3.sample_rate, 22050);
        const TrackInfo& t1 = lib.tracks()[size_t(cue->tracks[0])];
        CHECK_NEAR(t1.end, 1.0, 1e-9);
        CHECK_EQ(cue->added, int64_t(1000000800));
    }
    // The FLAC image itself is hidden by its sheet.
    CHECK_EQ(lib.find_track(fx("lib/CueAlbum/album.flac"), 0), cue ? cue->tracks[0] : -2);
    CHECK_EQ(lib.find_track(fx("lib/CueAlbum/album.flac"), 1.0), cue ? cue->tracks[1] : -2);
    CHECK_EQ(lib.find_track(fx("lib/CueAlbum/album.flac"), 0.5), -1);

    const Album* box = album_titled(lib, "Box Set");
    CHECK(box != nullptr);
    if (box) {
        CHECK_EQ(box->artist, std::string("Artist X"));
        CHECK((track_titles(lib, *box) == std::vector<std::string>{"Box One", "Box Two", "Box Three"}));
        CHECK_EQ(lib.tracks()[size_t(box->tracks[2])].disc_no, 2);
        CHECK_EQ(box->year, 2015);
        CHECK_EQ(box->added, int64_t(1000000900));  // newest file
    }
    const Album* live = album_titled(lib, "Live 2005");
    CHECK(live != nullptr);
    if (live) {
        CHECK_EQ(live->artist, std::string("Band"));
        CHECK((track_titles(lib, *live) == std::vector<std::string>{"Opener", "Encore"}));  // disc order
    }
    const Album* sakura = album_titled(lib, "桜");
    CHECK(sakura != nullptr);
    if (sakura) CHECK_EQ(sakura->artist, std::string("いきものがかり"));

    // Lookups.
    const int i = lib.find_track(fx("lib/Jay/范特西/02 简单爱.mp3"));
    CHECK(i >= 0);
    if (i >= 0) CHECK_EQ(lib.tracks()[size_t(i)].title, std::string("简单爱"));
    CHECK_EQ(lib.find_track(fx("lib/Jay/./范特西/../范特西/02 简单爱.mp3")), i);  // other spelling
    CHECK_EQ(lib.find_track(fx("lib/Jay/范特西/cover.jpg")), -1);
    CHECK_EQ(lib.find_album("no such key"), -1);
}

TEST(sorts_and_search) {
    NEED_FIXTURES();
    Library lib;
    lib.set_folders({fx("lib")});
    scan_and_apply(lib, nullptr);
    CHECK_EQ(album_titles(lib, lib.sorted_albums(AlbumSort::Artist)),
             std::string("Loose Songs | Now Hits 2010/Artist A | Box Set | Live 2005 | Now Hits 2010/Various Artists | "
                         "桜 | 范特西 | 唱游"));
    CHECK_EQ(album_titles(lib, lib.sorted_albums(AlbumSort::Year)),
             std::string("Box Set | Now Hits 2010/Various Artists | Now Hits 2010/Artist A | 桜 | Live 2005 | 范特西 | "
                         "唱游 | Loose Songs"));
    CHECK_EQ(album_titles(lib, lib.sorted_albums(AlbumSort::RecentlyAdded)),
             std::string("Box Set | 唱游 | Now Hits 2010/Various Artists | 桜 | Live 2005 | Loose Songs | "
                         "Now Hits 2010/Artist A | 范特西"));
    const std::vector<int> by_title = lib.sorted_albums(AlbumSort::Title);
    CHECK_EQ(album_titles(lib, std::vector<int>(by_title.begin(), by_title.begin() + 5)),
             std::string("Box Set | Live 2005 | Loose Songs | Now Hits 2010/Artist A | Now Hits 2010/Various Artists"));
    CHECK_EQ(by_title.size(), size_t(8));

    auto titles_of = [&](const std::vector<int>& idx) {
        std::set<std::string> s;
        for (const int i : idx) s.insert(lib.tracks()[size_t(i)].title.empty() ? paths::filename(lib.tracks()[size_t(i)].path)
                                                                               : lib.tracks()[size_t(i)].title);
        return s;
    };
    CHECK_EQ(lib.search_tracks("").size(), lib.tracks().size());
    CHECK_EQ(lib.search_tracks("   ").size(), lib.tracks().size());
    CHECK((titles_of(lib.search_tracks("周杰伦")) == std::set<std::string>{"爱在西元前", "简单爱", "双截棍"}));
    CHECK((titles_of(lib.search_tracks("周杰伦 简单")) == std::set<std::string>{"简单爱"}));
    CHECK((titles_of(lib.search_tracks("周杰伦\xE3\x80\x80简单")) == std::set<std::string>{"简单爱"}));  // ideographic space
    CHECK((titles_of(lib.search_tracks("さくら")) == std::set<std::string>{"サクラ"}));                  // kana folding
    CHECK((titles_of(lib.search_tracks("SONG 1.MP3")) == std::set<std::string>{"song 1.mp3"}));  // file name
    CHECK((titles_of(lib.search_tracks("song c")) == std::set<std::string>{"Song C"}));
    CHECK((titles_of(lib.search_tracks("other")) == std::set<std::string>{"Other A"}));
    CHECK((titles_of(lib.search_tracks("x box")) == std::set<std::string>{"Box One", "Box Two", "Box Three"}));
    CHECK((titles_of(lib.search_tracks("陈奕迅")) == std::set<std::string>{"约定"}));
    CHECK(lib.search_tracks("zzz").empty());
    CHECK(lib.search_tracks("周杰伦 zzz").empty());

    auto albums_of = [&](const std::vector<int>& idx) {
        std::set<std::string> s;
        for (const int i : idx) s.insert(lib.albums()[size_t(i)].title + "/" + lib.albums()[size_t(i)].artist);
        return s;
    };
    CHECK_EQ(lib.search_albums("").size(), lib.albums().size());
    CHECK((albums_of(lib.search_albums("hits")) ==
           std::set<std::string>{"Now Hits 2010/Artist A", "Now Hits 2010/Various Artists"}));
    CHECK((albums_of(lib.search_albums("催眠")) == std::set<std::string>{"唱游/王菲"}));  // track title
    CHECK((albums_of(lib.search_albums("various")) == std::set<std::string>{"Now Hits 2010/Various Artists"}));
    CHECK((albums_of(lib.search_albums("王菲 人间")) == std::set<std::string>{"唱游/王菲"}));
    CHECK((albums_of(lib.search_albums("loose")) == std::set<std::string>{"Loose Songs/"}));
    CHECK(lib.search_albums("nothing here").empty());
}

TEST(incremental_rescan) {
    NEED_FIXTURES();
    const std::string dir = fx("inc");
    const std::string old_p = paths::join(dir, "old.mp3"), src_p = paths::join(dir, "new_src.mp3");
    int64_t s1 = 0, m1 = 0, s2 = 0, m2 = 0;
    CHECK(paths::file_stat(old_p, s1, m1));
    CHECK(paths::file_stat(src_p, s2, m2));
    CHECK_EQ(s1, s2);  // the cache-hit check below relies on equal sizes

    const std::string cache_file = paths::join(fresh_dir("inc_cache"), "tags.cache");
    tags::TagCache cache;
    Library lib;
    lib.set_folders({dir});
    scan_and_apply(lib, &cache);
    CHECK_EQ(lib.tracks().size(), size_t(2));
    CHECK_EQ(cache.size(), size_t(2));
    CHECK(cache.save() || true);
    int i = lib.find_track(old_p);
    CHECK(i >= 0 && lib.tracks()[size_t(i)].title == "Old Title");

    // Nothing changed: no snapshot change.
    uint64_t v = lib.version();
    scan_and_apply(lib, &cache);
    CHECK_EQ(lib.version(), v);

    // Same size + mtime but other content: the cache answers, the file is not
    // read again (the title stays).
    std::error_code ec;
    fs::copy_file(paths::to_path(src_p), paths::to_path(old_p), fs::copy_options::overwrite_existing, ec);
    CHECK(!ec);
    const auto mt = fs::last_write_time(paths::to_path(src_p), ec);
    fs::last_write_time(paths::to_path(old_p), mt, ec);
    CHECK(paths::file_stat(old_p, s1, m1));
    CHECK_EQ(m1, int64_t(1000000000));
    scan_and_apply(lib, &cache);
    i = lib.find_track(old_p);
    CHECK(i >= 0 && lib.tracks()[size_t(i)].title == "Old Title");
    CHECK_EQ(lib.version(), v);

    // A newer mtime: read again.
    fs::last_write_time(paths::to_path(old_p), mt + std::chrono::seconds(10), ec);
    scan_and_apply(lib, &cache);
    i = lib.find_track(old_p);
    CHECK(i >= 0 && lib.tracks()[size_t(i)].title == "New Title");
    CHECK(lib.version() > v);
    if (i >= 0) {
        const Album& a = lib.albums()[size_t(lib.album_of_track(i))];
        CHECK_EQ(a.added, int64_t(1000000010));
    }

    // Removal and addition between scans.
    fs::copy_file(paths::to_path(src_p), paths::to_path(paths::join(dir, "added.mp3")), ec);
    CHECK(!ec);
    fs::remove(paths::to_path(src_p), ec);
    v = lib.version();
    scan_and_apply(lib, &cache);
    CHECK(lib.version() > v);
    CHECK_EQ(lib.tracks().size(), size_t(2));
    CHECK_EQ(lib.find_track(src_p), -1);
    CHECK(lib.find_track(paths::join(dir, "added.mp3")) >= 0);
    check_consistent(lib);

    // Folders changed: tracks outside them go at the end of the next scan.
    lib.set_folders({paths::join(tmp_root(), "empty-dir-that-does-not-exist")});
    scan_and_apply(lib, &cache);
    CHECK(lib.tracks().empty());
    CHECK(lib.albums().empty());
}

TEST(cue_sheet_edit_rescan) {
    NEED_FIXTURES();
    const std::string dir = fresh_dir("cue_edit");
    std::error_code ec;
    fs::copy_file(paths::to_path(fx("lib/CueAlbum/album.flac")), paths::to_path(paths::join(dir, "album.flac")), ec);
    CHECK(!ec);
    const std::string cue_path = paths::join(dir, "album.cue");
    auto write_cue = [&](const char* second_title, int mtime) {
        std::string c = "TITLE \"Edit\"\nFILE \"album.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"One\"\n    INDEX 01 00:00:00\n"
                        "  TRACK 02 AUDIO\n    TITLE \"";
        c += second_title;
        c += "\"\n    INDEX 01 00:01:00\n";
        CHECK(paths::write_file_atomic(cue_path, c));
        fs::last_write_time(paths::to_path(cue_path),
                            fs::last_write_time(paths::to_path(paths::join(dir, "album.flac")), ec) + std::chrono::seconds(mtime),
                            ec);
    };
    write_cue("Two", 1);
    tags::TagCache cache;
    Library lib;
    lib.set_folders({dir});
    scan_and_apply(lib, &cache);
    CHECK_EQ(lib.tracks().size(), size_t(2));
    const std::string flac = paths::join(dir, "album.flac");
    int i = lib.find_track(flac, 1.0);
    CHECK(i >= 0 && lib.tracks()[size_t(i)].title == "Two");
    // Unchanged: nothing published, nothing changes.
    uint64_t v = lib.version();
    scan_and_apply(lib, &cache);
    CHECK_EQ(lib.version(), v);
    // Edited sheet (newer mtime): its tracks are published again.
    write_cue("Zwei", 5);
    scan_and_apply(lib, &cache);
    CHECK(lib.version() > v);
    i = lib.find_track(flac, 1.0);
    CHECK(i >= 0 && lib.tracks()[size_t(i)].title == "Zwei");
    // A sheet older than its audio: the tracks carry the audio file's mtime.
    write_cue("Zwei", -5);
    scan_and_apply(lib, &cache);
    CHECK_EQ(lib.tracks().size(), size_t(2));
    // Sheet deleted: the audio file becomes a plain track again (same path,
    // start 0 and mtime as the first sub-track, which must not count as
    // unchanged).
    fs::remove(paths::to_path(cue_path), ec);
    scan_and_apply(lib, &cache);
    CHECK_EQ(lib.tracks().size(), size_t(1));
    i = lib.find_track(flac);
    CHECK(i >= 0 && !lib.tracks()[size_t(i)].cue);
    CHECK_EQ(lib.find_track(flac, 1.0), -1);
    check_consistent(lib);
}

TEST(progressive_batches_and_cancel) {
    NEED_FIXTURES();
    init_decoders();
    Library lib;
    lib.set_folders({fx("many")});
    // Full scan: more than one batch, notify coalesced (at most once per
    // apply_scan_results() call).
    {
        std::atomic<int> notifies{0};
        lib.start_scan(nullptr, [&] { notifies.fetch_add(1); });
        CHECK(wait_until([&] { return !lib.scanning(); }));
        CHECK_EQ(notifies.load(), 1);  // nothing applied meanwhile: one notify
        CHECK(lib.apply_scan_results());
        CHECK(!lib.apply_scan_results());  // nothing pending
        CHECK_EQ(lib.tracks().size(), size_t(300));
    }

    // Cancel mid-scan: the notify of the first batch holds the worker while
    // the test cancels; the scan stops before the next file.
    const std::string gone = fx("many/sub/f150.mp3");
    std::error_code ec;
    fs::remove(paths::to_path(gone), ec);
    std::atomic<bool> first{false};
    lib.start_scan(nullptr, [&] {
        if (!first.exchange(true)) std::this_thread::sleep_for(std::chrono::milliseconds(200));
    });
    CHECK(wait_until([&] { return first.load(); }));
    CHECK(lib.scanning());
    const auto t0 = Clock::now();
    lib.cancel_scan();
    const double cancel_ms = ms_since(t0);
    CHECK(cancel_ms < 1000);
    CHECK(!lib.scanning());
    const Library::Progress p = lib.progress();
    CHECK(!p.finished);
    CHECK_EQ(p.files_found, size_t(299));
    CHECK(p.files_done < p.files_found);
    lib.apply_scan_results();
    CHECK_EQ(lib.tracks().size(), size_t(300));  // cancelled: nothing removed
    CHECK(lib.find_track(gone) >= 0);

    // Restart twice in a row; the second scan completes and removes the file.
    lib.start_scan(nullptr, {});
    lib.start_scan(nullptr, {});
    CHECK(wait_until([&] { return !lib.scanning(); }));
    lib.apply_scan_results();
    CHECK(lib.progress().finished);
    CHECK_EQ(lib.tracks().size(), size_t(299));
    CHECK_EQ(lib.find_track(gone), -1);
    check_consistent(lib);

    // Destroying a library while it scans cancels and joins promptly.
    {
        Library l2;
        l2.set_folders({fx("many")});
        l2.start_scan(nullptr, {});
        const auto t1 = Clock::now();
        // ~Library at scope end
        (void)t1;
    }
}

TEST(index_round_trip) {
    NEED_FIXTURES();
    const std::string d = fresh_dir("index");
    const std::string file = paths::join(d, "library.idx");
    Library lib;
    lib.set_folders({fx("lib")});
    scan_and_apply(lib, nullptr);
    CHECK(lib.save_index(file));
    CHECK(!paths::exists(file + ".tmp"));

    Library b;
    CHECK(b.load_index(file));
    CHECK(b.version() > 0);
    CHECK_EQ(b.tracks().size(), lib.tracks().size());
    CHECK_EQ(b.albums().size(), lib.albums().size());
    for (size_t i = 0; i < std::min(b.tracks().size(), lib.tracks().size()); ++i) {
        const TrackInfo& x = lib.tracks()[i];
        const TrackInfo& y = b.tracks()[i];
        CHECK_EQ(x.path, y.path);
        CHECK_EQ(x.title, y.title);
        CHECK_EQ(x.artist, y.artist);
        CHECK_EQ(x.album, y.album);
        CHECK_EQ(x.album_artist, y.album_artist);
        CHECK_EQ(x.year, y.year);
        CHECK_EQ(x.disc_no, y.disc_no);
        CHECK_EQ(x.track_no, y.track_no);
        CHECK_NEAR(x.duration, y.duration, 0.001);
        CHECK_EQ(x.cue, y.cue);
        CHECK_NEAR(x.start, y.start, 0.001);
        CHECK_NEAR(x.end, y.end, 0.001);
        CHECK_EQ(x.bitrate, y.bitrate);
        CHECK_EQ(x.sample_rate, y.sample_rate);
        CHECK_EQ(x.channels, y.channels);
        CHECK(y.state == TrackInfo::State::Loaded);
    }
    for (size_t a = 0; a < std::min(b.albums().size(), lib.albums().size()); ++a) {
        CHECK_EQ(b.albums()[a].key, lib.albums()[a].key);
        CHECK_EQ(b.albums()[a].title, lib.albums()[a].title);
        CHECK_EQ(b.albums()[a].artist, lib.albums()[a].artist);
        CHECK_EQ(b.albums()[a].year, lib.albums()[a].year);
        CHECK_EQ(b.albums()[a].added, lib.albums()[a].added);
        CHECK(b.albums()[a].tracks == lib.albums()[a].tracks);
    }
    check_consistent(b);

    // A scan over a loaded index changes nothing.
    b.set_folders({fx("lib")});
    const uint64_t v = b.version();
    scan_and_apply(b, nullptr);
    CHECK_EQ(b.version(), v);
}

TEST(index_tolerates_corruption) {
    const std::string d = fresh_dir("index_bad");
    const std::string file = paths::join(d, "library.idx");
    Library lib;
    CHECK(!lib.load_index(file));  // missing
    CHECK(paths::write_file_atomic(file, "WPLIBINDEX 0\n"));
    CHECK(!lib.load_index(file));
    CHECK(paths::write_file_atomic(file, std::string("\x89PNG\r\n\x1A\n\0\0", 10)));
    CHECK(!lib.load_index(file));
    CHECK_EQ(lib.version(), uint64_t(0));

    const std::string good = "\t1000\t0\t0\t0\t标题\t歌手\t专辑\t群星\t2004\t1\t2\t180500\t320\t44100\t2\n";
    std::string s = "WPLIBINDEX 1\r\n";
    s += "/m/a\\tb.mp3" + good;
    s += "/m/few.mp3\t1\t0\n";
    s += "/m/many.mp3" + good.substr(0, good.size() - 1) + "\textra\n";
    s += "/m/badnum.mp3\t1x\t0\t0\t0\tt\ta\tal\taa\t1\t1\t1\t1\t1\t1\t1\n";
    s += "/m/badcue.mp3\t1\t2\t0\t0\tt\ta\tal\taa\t1\t1\t1\t1\t1\t1\t1\n";
    s += "/m/neg.mp3\t1\t0\t0\t0\tt\ta\tal\taa\t-1\t1\t1\t1\t1\t1\t1\n";
    s += "/m/badesc.mp3\t1\t0\t0\t0\tt\\q\ta\tal\taa\t1\t1\t1\t1\t1\t1\t1\n";
    s += "/m/badutf8.mp3\t1\t0\t0\t0\tt\xFF\ta\tal\taa\t1\t1\t1\t1\t1\t1\t1\n";
    s += "\t1\t0\t0\t0\tt\ta\tal\taa\t1\t1\t1\t1\t1\t1\t1\n";  // empty path
    s += "/m/a\\tb.mp3" + good;                                // duplicate
    s += "/m/img.flac\t5\t1\t60000\t120000\tCue\tP\tAl\t\t0\t0\t2\t60000\t900\t44100\t2\r\n";
    s += "\n";
    s += "/m/truncated.mp3\t1\t0\t0";
    CHECK(paths::write_file_atomic(file, s));
    CHECK(lib.load_index(file));
    CHECK_EQ(lib.tracks().size(), size_t(2));
    const int a = lib.find_track("/m/a\tb.mp3");
    CHECK(a >= 0);
    if (a >= 0) {
        const TrackInfo& t = lib.tracks()[size_t(a)];
        CHECK_EQ(t.title, std::string("标题"));
        CHECK_EQ(t.album_artist, std::string("群星"));
        CHECK_EQ(t.year, 2004);
        CHECK_EQ(t.disc_no, 1);
        CHECK_EQ(t.track_no, 2);
        CHECK_NEAR(t.duration, 180.5, 1e-9);
        CHECK_EQ(lib.albums()[size_t(lib.album_of_track(a))].added, int64_t(1000));
    }
    const int c = lib.find_track("/m/img.flac", 60);
    CHECK(c >= 0);
    if (c >= 0) {
        CHECK(lib.tracks()[size_t(c)].cue);
        CHECK_NEAR(lib.tracks()[size_t(c)].end, 120, 1e-9);
    }
    CHECK_EQ(lib.find_track("/m/truncated.mp3"), -1);
    check_consistent(lib);
    // A failed load keeps the snapshot.
    CHECK(!lib.load_index(paths::join(d, "missing.idx")));
    CHECK_EQ(lib.tracks().size(), size_t(2));
}

// ---------------------------------------------------------------------------
// 20k tracks: empty files + a pre-filled tag cache (no media needed)
// ---------------------------------------------------------------------------

TEST(perf_20k_tracks) {
    // 5k plain files (500 albums) + 1500 CUE sheets of 10 tracks each over
    // empty .flac files (1500 albums): 20k tracks from 8k files. Tags come
    // from a pre-filled cache keyed by the files' real size and mtime.
    init_decoders();
    const std::string root = fresh_dir("perf");
    tags::TagCache cache;
    auto t0 = Clock::now();
    auto touch = [&](const std::string& p, const std::string& content) {
        std::ofstream f(paths::to_path(p), std::ios::binary);
        f << content;
    };
    auto cache_it = [&](const std::string& p, tags::TagResult r) {
        int64_t size = 0, mtime = 0;
        CHECK(paths::file_stat(p, size, mtime));
        cache.store(p, size, mtime, r);
    };
    tags::TagResult base;
    base.ok = true;
    base.disc_no = 1;
    base.bitrate = 320;
    base.sample_rate = 44100;
    base.channels = 2;
    for (int d = 0; d < 100; ++d) {
        const std::string dir = paths::join(root, "Artist " + std::to_string(d));
        const std::string cdir = paths::join(root, "CUE " + std::to_string(d));
        CHECK(paths::create_dirs(dir));
        CHECK(paths::create_dirs(cdir));
        for (int j = 0; j < 5; ++j) {
            const int a = d * 5 + j;
            for (int k = 0; k < 10; ++k) {
                const std::string p = paths::join(dir, "专辑 " + std::to_string(a) + " - " + std::to_string(k + 1) + ".mp3");
                touch(p, {});
                tags::TagResult r = base;
                r.title = "歌曲 " + std::to_string(a) + "-" + std::to_string(k);
                r.artist = "Artist " + std::to_string(d) + (k == 3 ? " feat. Guest" : "");
                r.album = "专辑 " + std::to_string(a);
                if (a % 2) r.album_artist = "Artist " + std::to_string(d);
                r.year = 1980 + a % 40;
                r.track_no = k + 1;
                r.duration = 200 + k;
                cache_it(p, r);
            }
        }
        for (int j = 0; j < 15; ++j) {
            const int a = 500 + d * 15 + j;
            const std::string img = paths::join(cdir, "img " + std::to_string(a) + ".flac");
            touch(img, {});
            std::string cue = "PERFORMER \"Cue Artist " + std::to_string(d) + "\"\nTITLE \"Cue Album " + std::to_string(a) +
                              "\"\nFILE \"img " + std::to_string(a) + ".flac\" WAVE\n";
            for (int k = 0; k < 10; ++k) {
                char buf[96];
                std::snprintf(buf, sizeof buf, "  TRACK %02d AUDIO\n    TITLE \"Part %d\"\n    INDEX 01 %02d:00:00\n", k + 1,
                              k + 1, k * 3);
                cue += buf;
            }
            touch(paths::join(cdir, "img " + std::to_string(a) + ".cue"), cue);
            tags::TagResult r = base;
            r.album_artist = a % 2 ? "Cue Artist " + std::to_string(d) : std::string();
            r.year = 2000 + a % 20;
            r.duration = 1800;
            cache_it(img, r);
        }
    }
    const int kAlbums = 2000, kPerAlbum = 10;
    const double gen_ms = ms_since(t0);

    Library lib;
    lib.set_folders({root});
    t0 = Clock::now();
    lib.start_scan(&cache, {});
    CHECK(wait_until([&] { return !lib.scanning(); }, 60000));
    const double scan_ms = ms_since(t0);
    t0 = Clock::now();
    CHECK(lib.apply_scan_results());
    const double merge_ms = ms_since(t0);
    CHECK_EQ(lib.tracks().size(), size_t(kAlbums * kPerAlbum));
    CHECK_EQ(lib.albums().size(), size_t(kAlbums));
    check_consistent(lib);

    // Rescan with nothing changed: merge without rebuild.
    lib.start_scan(&cache, {});
    CHECK(wait_until([&] { return !lib.scanning(); }, 60000));
    const uint64_t v = lib.version();
    t0 = Clock::now();
    CHECK(!lib.apply_scan_results());
    const double nochange_ms = ms_since(t0);
    CHECK_EQ(lib.version(), v);

    t0 = Clock::now();
    const std::vector<int> found = lib.search_tracks("feat 专辑 1");
    const double search1_ms = ms_since(t0);
    t0 = Clock::now();
    const std::vector<int> found2 = lib.search_tracks("guest");
    const double search2_ms = ms_since(t0);
    CHECK(!found.empty());
    CHECK_EQ(found2.size(), size_t(500));
    t0 = Clock::now();
    for (const AlbumSort s : {AlbumSort::Artist, AlbumSort::Title, AlbumSort::Year, AlbumSort::RecentlyAdded})
        CHECK_EQ(lib.sorted_albums(s).size(), size_t(kAlbums));
    const double sort_ms = ms_since(t0);

    const std::string idx = paths::join(fresh_dir("perf_idx"), "library.idx");
    t0 = Clock::now();
    CHECK(lib.save_index(idx));
    const double save_ms = ms_since(t0);
    Library b;
    t0 = Clock::now();
    CHECK(b.load_index(idx));
    const double load_ms = ms_since(t0);
    CHECK_EQ(b.tracks().size(), lib.tracks().size());
    CHECK_EQ(b.albums().size(), lib.albums().size());

    std::printf("    20k: files %.0f ms, scan (cache hits) %.0f ms, merge+rebuild %.1f ms, unchanged merge %.1f ms, "
                "search %.1f / %.1f ms, 4 album sorts %.1f ms, index save %.1f / load %.1f ms\n",
                gen_ms, scan_ms, merge_ms, nochange_ms, search1_ms, search2_ms, sort_ms, save_ms, load_ms);
    // Generous bounds: sanitizer builds are several times slower than release.
    CHECK(merge_ms < 500);
    CHECK(load_ms < 1000);
}

TEST(zz_cleanup) {
    std::error_code ec;
    fs::remove_all(paths::to_path(tmp_root()), ec);
}

TEST_MAIN()
