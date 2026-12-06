// Tests for core/tags.{h,cpp}.
//
// Media fixtures are generated at run time by the Python script below (ffmpeg
// for 2-second sine files, mutagen for the tags) in a per-process directory
// under $WP_TEST_TMP (or the system temp directory), removed at the end. If
// ffmpeg or python3 + mutagen is not installed, the media tests are skipped
// with a message; the cache / loader logic tests that need no media still run.
#include "tags.h"

#include "paths.h"
#include "text.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <mutex>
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
using tags::TagCache;
using tags::TagLoader;
using tags::TagResult;

namespace {

const char* const kGenerator = R"PY(
import os, shutil, struct, subprocess, sys
from mutagen.id3 import ID3, APIC, TIT2, TPE1, TALB, TRCK, USLT, SYLT, TPE2, TPOS, TDRC, TYER
from mutagen.flac import FLAC, Picture
from mutagen.oggvorbis import OggVorbis
from mutagen.mp4 import MP4, MP4Cover
from mutagen.apev2 import APEv2, APEValue, BINARY
from mutagen.asf import ASF, ASFByteArrayAttribute
import base64

out = sys.argv[1]
os.makedirs(out, exist_ok=True)
P = lambda *a: os.path.join(out, *a)

def ff(args, dst):
    subprocess.run(["ffmpeg", "-nostdin", "-hide_banner", "-loglevel", "error", "-y"] + args + [dst], check=True)

SINE = ["-f", "lavfi", "-i", "sine=frequency=440:duration=2:sample_rate=44100", "-ac", "2",
        "-map_metadata", "-1", "-fflags", "+bitexact"]
ff(SINE + ["-c:a", "libmp3lame", "-b:a", "128k", "-id3v2_version", "0", "-write_id3v1", "0"], P("base.mp3"))
ff(SINE + ["-c:a", "flac"], P("base.flac"))
ff(SINE + ["-c:a", "libvorbis", "-q:a", "2"], P("base.ogg"))
ff(SINE + ["-c:a", "aac", "-b:a", "96k"], P("base.m4a"))
ff(SINE + ["-c:a", "wmav2", "-b:a", "64k"], P("base.wma"))
ff(SINE + ["-c:a", "pcm_s16le"], P("base.wav"))
IMG = ["-f", "lavfi", "-i", "color=c=red:s=8x8", "-frames:v", "1"]
ff(IMG + ["-update", "1"], P("img.jpg"))
ff(IMG + ["-update", "1"], P("img.png"))
ff(IMG + ["-update", "1"], P("img.bmp"))
jpg = open(P("img.jpg"), "rb").read()
png = open(P("img.png"), "rb").read()

def copy(src, dst):
    shutil.copyfile(P(src), P(dst))
    return P(dst)

def raw(s, enc):  # legacy bytes smuggled through a Latin-1 str
    return s.encode(enc).decode("latin-1")

def id3v1(path, title, artist, album, track, pad=b"\0"):
    def field(b, n):
        return b[:n] + pad * max(0, n - len(b))
    block = b"TAG" + field(title, 30) + field(artist, 30) + field(album, 30) + b"2004" + field(b"", 28)
    block += b"\0" + bytes([track]) + b"\xff"
    with open(path, "ab") as f:
        f.write(block)

# 1. ID3v2.4 UTF-8
f = copy("base.mp3", "utf8_v24.mp3")
t = ID3(); t.add(TIT2(encoding=3, text="七里香")); t.add(TPE1(encoding=3, text="周杰伦"))
t.add(TALB(encoding=3, text="아이유 ぼくらの")); t.add(TRCK(encoding=3, text="3/10"))
t.add(TPE2(encoding=3, text="群星")); t.add(TPOS(encoding=3, text="2/3")); t.add(TDRC(encoding=3, text="2004-08-03"))
t.save(f, v2_version=4)

# 2-4. ID3v2.3 "Latin-1" frames holding GBK / Big5 / Shift-JIS bytes
for name, enc, ti, ar, al in [("gbk_v23.mp3", "gbk", "东风破", "周杰伦", "叶惠美"),
                              ("big5_v23.mp3", "cp950", "東風破", "周杰倫", "葉惠美"),
                              ("sjis_v23.mp3", "cp932", "さくらんぼ", "大塚愛", "愛のかたまり")]:
    f = copy("base.mp3", name)
    t = ID3(); t.add(TIT2(encoding=0, text=raw(ti, enc))); t.add(TPE1(encoding=0, text=raw(ar, enc)))
    t.add(TALB(encoding=0, text=raw(al, enc))); t.add(TPE2(encoding=0, text=raw(ar, enc)))
    t.add(TPOS(encoding=0, text="1")); t.add(TYER(encoding=0, text="2003")); t.save(f, v2_version=3)

# 5. Western Latin-1 / CP1252 frames must stay as they are
f = copy("base.mp3", "latin_v23.mp3")
t = ID3(); t.add(TIT2(encoding=0, text=raw("Don’t Stop – Café", "cp1252")))
t.add(TPE1(encoding=0, text=raw("Beyoncé & Mötley Crüe", "cp1252")))
t.add(TALB(encoding=0, text=raw("Sigur Rós: Ágætis byrjun", "cp1252"))); t.save(f, v2_version=3)

# 6. ID3v1 only, GBK; album cut in the middle of a character at byte 30
f = copy("base.mp3", "v1_gbk.mp3")
id3v1(f, "东风破".encode("gbk"), "周杰伦".encode("gbk"), ("Q" + "我很忙" * 6).encode("gbk"), 7)
f = copy("base.mp3", "v1_gbk_spaces.mp3")
id3v1(f, "青花瓷".encode("gbk"), "周杰伦".encode("gbk"), b"", 1, pad=b" ")
f = copy("base.mp3", "v1_latin.mp3")
id3v1(f, "Jóga".encode("cp1252"), "Björk".encode("cp1252"), b"Homogenic", 2)

# 7. ID3v2 title only + ID3v1 with artist: v2 wins, v1 fills the gap
f = copy("base.mp3", "v2_v1_merge.mp3")
t = ID3(); t.add(TIT2(encoding=1, text="晴天")); t.save(f, v2_version=3)
id3v1(f, "不对".encode("gbk"), "周杰伦".encode("gbk"), b"", 0)

# 8. Mojibake stored in a UTF-16 frame by old converters
f = copy("base.mp3", "utf16_mojibake.mp3")
t = ID3(); t.add(TIT2(encoding=1, text=raw("稻香", "gbk"))); t.save(f, v2_version=3)

# 8b. ID3v2 APIC: back cover first, front cover second
f = copy("base.mp3", "apic.mp3")
t = ID3(); t.add(APIC(encoding=3, mime="image/jpeg", type=4, desc="back", data=jpg))
t.add(APIC(encoding=3, mime="image/png", type=3, desc="front", data=png)); t.save(f, v2_version=3)

# 9. FLAC: Vorbis comments, back cover first, then front cover
f = copy("base.flac", "tagged.flac")
a = FLAC(f)
a["TITLE"] = "夜曲"; a["ARTIST"] = "周杰伦"; a["ALBUM"] = "十一月的萧邦"; a["TRACKNUMBER"] = "5"
a["ALBUMARTIST"] = "周杰伦"; a["DISCNUMBER"] = "2"; a["DATE"] = "2005-11-01"
a["LYRICS"] = "[00:01.00]一群嗜血的蚂蚁\n[00:03.00]被腐肉所吸引"
for typ, data, mime in [(4, jpg, "image/jpeg"), (3, png, "image/png")]:
    pic = Picture(); pic.type = typ; pic.mime = mime; pic.data = data; pic.width = pic.height = 8; pic.depth = 24
    a.add_picture(pic)
a.save()

# 10. Ogg Vorbis: METADATA_BLOCK_PICTURE + UNSYNCEDLYRICS
f = copy("base.ogg", "tagged.ogg")
a = OggVorbis(f)
pic = Picture(); pic.type = 3; pic.mime = "image/jpeg"; pic.data = jpg; pic.width = pic.height = 8; pic.depth = 24
a["METADATA_BLOCK_PICTURE"] = [base64.b64encode(pic.write()).decode("ascii")]
a["TITLE"] = "Ogg Title"; a["ARTIST"] = "Sigur Rós"; a["ALBUM"] = raw("稻香", "gbk")
a["ALBUM ARTIST"] = raw("周杰伦", "gbk"); a["DISCNUMBER"] = "3/4"
a["UNSYNCEDLYRICS"] = "plain line 1\r\nplain line 2"
a.save()

# 11. M4A: covr + ©lyr
f = copy("base.m4a", "tagged.m4a")
a = MP4(f)
a["\xa9nam"] = "M4A 标题"; a["\xa9ART"] = "歌手"; a["\xa9alb"] = "专辑"; a["trkn"] = [(2, 9)]
a["aART"] = "专辑歌手"; a["disk"] = [(1, 2)]; a["\xa9day"] = "2006"
a["covr"] = [MP4Cover(png, imageformat=MP4Cover.FORMAT_PNG)]
a["\xa9lyr"] = "m4a lyrics\r歌词"
a.save()

# 12-15. Lyrics in ID3v2
f = copy("base.mp3", "lyrics_sylt.mp3")
t = ID3(); t.add(USLT(encoding=3, lang="chi", desc="", text="plain uslt"))
t.add(SYLT(encoding=3, lang="chi", format=2, type=1, desc="", text=[("第一行", 1000), ("第二行", 65432)]))
t.save(f, v2_version=4)
f = copy("base.mp3", "lyrics_uslt.mp3")
t = ID3(); t.add(USLT(encoding=0, lang="chi", desc="", text=raw("第一行歌词\r\n第二行歌词", "gbk")))
t.save(f, v2_version=3)
f = copy("base.mp3", "lyrics_syllables.mp3")
t = ID3(); t.add(SYLT(encoding=1, lang="eng", format=2, type=1, desc="",
                      text=[("Hel", 1000), ("lo ", 1500), ("\nWor", 3000), ("ld", 3500)]))
t.save(f, v2_version=3)
f = copy("base.mp3", "lyrics_uslt_lrc.mp3")
t = ID3(); t.add(USLT(encoding=3, lang="eng", desc="", text="[00:00.50]a\n[00:01.00]b"))
t.add(SYLT(encoding=3, lang="eng", format=2, type=1, desc="", text=[("x", 1)]))
t.add(SYLT(encoding=3, lang="eng", format=1, type=1, desc="", text=[("frames", 1)]))
t.save(f, v2_version=4)

# 16. MP3 with only an APEv2 tag: mojibake title, binary front cover, lyrics
f = copy("base.mp3", "ape_tag.mp3")
a = APEv2()
a["Title"] = raw("稻香", "gbk"); a["Artist"] = "周杰伦"
a["Album Artist"] = raw("周杰伦", "gbk"); a["Disc"] = "4/5"; a["Year"] = "2007"
a["Cover Art (Front)"] = APEValue(b"cover.jpg\x00" + jpg, BINARY)
a["Lyrics"] = "ape lyrics"
a.save(f)

# 17. WMA: WM/Picture + WM/Lyrics
f = copy("base.wma", "tagged.wma")
a = ASF(f)
a["Title"] = "WMA 标题"; a["Author"] = "WMA 歌手"
a["WM/AlbumArtist"] = "WMA 专辑歌手"; a["WM/PartOfSet"] = "2/2"; a["WM/Year"] = "2008"
blob = struct.pack("<bI", 3, len(png)) + "image/png".encode("utf-16-le") + b"\0\0" + b"\0\0" + png
a["WM/Picture"] = [ASFByteArrayAttribute(blob)]
a["WM/Lyrics"] = "wma lyrics"
a.save()

# 18. WAV with a RIFF INFO chunk in GBK
f = copy("base.wav", "info_gbk.wav")
def info_item(cid, b):
    b += b"\0"
    if len(b) % 2: b += b"\0"
    return cid + struct.pack("<I", len(b)) + b
info = b"INFO" + info_item(b"INAM", "青花瓷".encode("gbk")) + info_item(b"IART", "周杰伦".encode("gbk"))
data = open(f, "rb").read() + b"LIST" + struct.pack("<I", len(info)) + info
data = data[:4] + struct.pack("<I", len(data) - 8) + data[8:]
open(f, "wb").write(data)

# 19. Folder cover art
def folder(name, files):
    d = P(name); os.makedirs(d, exist_ok=True)
    shutil.copyfile(P("base.mp3"), os.path.join(d, "song.mp3"))
    for fn, content in files.items():
        open(os.path.join(d, fn), "wb").write(content)
folder("dir_named", {"Folder.JPG": jpg, "AlbumArtSmall.jpg": png, "other.png": png, "notes.txt": b"x"})
folder("dir_albumart", {"AlbumArtSmall.jpg": png, "AlbumArt_{X}_Large.jpg": jpg, "zz.png": png})
folder("dir_single", {"scan01.png": png})
folder("dir_none", {"x.png": png, "y.jpg": jpg})
folder("dir_big", {"cover.jpg": b"\xff\xd8\xff" + bytes(17 << 20), "folder.png": png})
folder("dir_junk", {"COVER.png": b"not an image at all", "front.jpeg": jpg})
folder("dir_embedded", {"cover.jpg": jpg})
shutil.copyfile(P("tagged.flac"), P("dir_embedded", "song.flac"))

# 20. Not audio
open(P("garbage.mp3"), "wb").write(b"this is not an mp3 file at all" * 10)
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
    const fs::path dir = base / ("wp_test_tags_" + std::to_string(pid));
    fs::remove_all(dir, ec);
    fs::create_directories(dir, ec);
    return paths::absolute(dir.string());
}

const std::string& tmp_root() {
    static const std::string root = make_tmp_root();
    return root;
}

// A fresh, empty directory for one test.
std::string fresh_dir(const char* name) {
    const std::string d = paths::join(tmp_root(), name);
    std::error_code ec;
    fs::remove_all(paths::to_path(d), ec);
    CHECK(paths::create_dirs(d));
    return d;
}

bool run_quiet(const std::string& cmd) { return std::system((cmd + " >/dev/null 2>&1").c_str()) == 0; }

struct Fixtures {
    bool ok = false;
    std::string dir;
};

// Generates the media files once per process.
const Fixtures& fixtures() {
    static const Fixtures f = [] {
        Fixtures r;
        r.dir = paths::join(tmp_root(), "fx");
        if (tmp_root().find('\'') != std::string::npos) return r;
        if (!run_quiet("ffmpeg -version") || !run_quiet("python3 -I -c 'import mutagen'")) {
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

std::string fx(const std::string& name) { return paths::join(fixtures().dir, name); }

std::string file_bytes(const std::string& path) {
    std::string s;
    CHECK(paths::read_file(path, s));
    return s;
}

// Skips a media test when the tools are missing; fails it when they are
// present but the generator broke.
#define NEED_FIXTURES()                                                   \
    do {                                                                  \
        if (!fixtures().ok) {                                             \
            const bool tools = run_quiet("ffmpeg -version") &&            \
                               run_quiet("python3 -I -c 'import mutagen'"); \
            CHECK(!tools);                                                \
            std::printf("    SKIP: no media fixtures\n");                 \
            return;                                                       \
        }                                                                 \
    } while (0)

template <class F>
bool wait_until(F&& cond, int timeout_ms = 10000) {
    const auto end = std::chrono::steady_clock::now() + std::chrono::milliseconds(timeout_ms);
    while (!cond()) {
        if (std::chrono::steady_clock::now() > end) return false;
        std::this_thread::sleep_for(std::chrono::milliseconds(1));
    }
    return true;
}

void check_props(const TagResult& r, double dur, int sample_rate, int channels) {
    CHECK(r.ok);
    CHECK_NEAR(r.duration, dur, 0.1);
    CHECK_EQ(r.sample_rate, sample_rate);
    CHECK_EQ(r.channels, channels);
    CHECK(r.bitrate > 0);
}

}  // namespace

// ---------------------------------------------------------------------------
// read(): tags, CJK repair, audio properties
// ---------------------------------------------------------------------------

TEST(read_utf8_id3v24) {
    NEED_FIXTURES();
    const TagResult r = tags::read(fx("utf8_v24.mp3"));
    CHECK(r.ok);
    CHECK_EQ(r.title, std::string("七里香"));
    CHECK_EQ(r.artist, std::string("周杰伦"));
    CHECK_EQ(r.album, std::string("아이유 ぼくらの"));
    CHECK_EQ(r.track_no, 3);
    check_props(r, 2.0, 44100, 2);
    CHECK(r.bitrate >= 120 && r.bitrate <= 140);
}

TEST(read_legacy_cjk_in_latin1_id3v2_frames) {
    NEED_FIXTURES();
    TagResult r = tags::read(fx("gbk_v23.mp3"));
    CHECK_EQ(r.title, std::string("东风破"));
    CHECK_EQ(r.artist, std::string("周杰伦"));
    CHECK_EQ(r.album, std::string("叶惠美"));
    r = tags::read(fx("big5_v23.mp3"));
    CHECK_EQ(r.title, std::string("東風破"));
    CHECK_EQ(r.artist, std::string("周杰倫"));
    CHECK_EQ(r.album, std::string("葉惠美"));
    r = tags::read(fx("sjis_v23.mp3"));
    CHECK_EQ(r.title, std::string("さくらんぼ"));
    CHECK_EQ(r.artist, std::string("大塚愛"));
    CHECK_EQ(r.album, std::string("愛のかたまり"));
}

TEST(read_western_latin1_untouched) {
    NEED_FIXTURES();
    TagResult r = tags::read(fx("latin_v23.mp3"));
    CHECK_EQ(r.title, std::string("Don’t Stop – Café"));  // CP1252 0x92 / 0x96
    CHECK_EQ(r.artist, std::string("Beyoncé & Mötley Crüe"));
    CHECK_EQ(r.album, std::string("Sigur Rós: Ágætis byrjun"));
    r = tags::read(fx("v1_latin.mp3"));
    CHECK_EQ(r.title, std::string("Jóga"));
    CHECK_EQ(r.artist, std::string("Björk"));
    CHECK_EQ(r.album, std::string("Homogenic"));
    CHECK_EQ(r.track_no, 2);
    r = tags::read(fx("tagged.ogg"));
    CHECK_EQ(r.artist, std::string("Sigur Rós"));
}

TEST(read_id3v1_gbk) {
    NEED_FIXTURES();
    TagResult r = tags::read(fx("v1_gbk.mp3"));
    CHECK(r.ok);
    CHECK_EQ(r.title, std::string("东风破"));
    CHECK_EQ(r.artist, std::string("周杰伦"));
    // 30-byte field cut the 15th character in half: the fragment is dropped.
    CHECK_EQ(r.album, std::string("Q我很忙我很忙我很忙我很忙我很"));
    CHECK_EQ(r.track_no, 7);
    r = tags::read(fx("v1_gbk_spaces.mp3"));  // space-padded fields
    CHECK_EQ(r.title, std::string("青花瓷"));
    CHECK_EQ(r.artist, std::string("周杰伦"));
    CHECK_EQ(r.album, std::string());
}

TEST(read_prefers_id3v2_and_fills_gaps_from_id3v1) {
    NEED_FIXTURES();
    const TagResult r = tags::read(fx("v2_v1_merge.mp3"));
    CHECK_EQ(r.title, std::string("晴天"));
    CHECK_EQ(r.artist, std::string("周杰伦"));
}

TEST(read_repairs_mojibake_in_unicode_fields) {
    NEED_FIXTURES();
    CHECK_EQ(tags::read(fx("utf16_mojibake.mp3")).title, std::string("稻香"));  // ID3v2 UTF-16 frame
    CHECK_EQ(tags::read(fx("tagged.ogg")).album, std::string("稻香"));          // Vorbis comment
    const TagResult ape = tags::read(fx("ape_tag.mp3"));                       // APEv2 in an MP3
    CHECK_EQ(ape.title, std::string("稻香"));
    CHECK_EQ(ape.artist, std::string("周杰伦"));
    const TagResult wav = tags::read(fx("info_gbk.wav"));  // RIFF INFO in GBK
    CHECK_EQ(wav.title, std::string("青花瓷"));
    CHECK_EQ(wav.artist, std::string("周杰伦"));
}

TEST(read_other_formats) {
    NEED_FIXTURES();
    TagResult r = tags::read(fx("tagged.flac"));
    CHECK_EQ(r.title, std::string("夜曲"));
    CHECK_EQ(r.artist, std::string("周杰伦"));
    CHECK_EQ(r.album, std::string("十一月的萧邦"));
    CHECK_EQ(r.track_no, 5);
    check_props(r, 2.0, 44100, 2);
    r = tags::read(fx("tagged.ogg"));
    CHECK_EQ(r.title, std::string("Ogg Title"));
    check_props(r, 2.0, 44100, 2);
    r = tags::read(fx("tagged.m4a"));
    CHECK_EQ(r.title, std::string("M4A 标题"));
    CHECK_EQ(r.artist, std::string("歌手"));
    CHECK_EQ(r.album, std::string("专辑"));
    CHECK_EQ(r.track_no, 2);
    check_props(r, 2.0, 44100, 2);
    r = tags::read(fx("tagged.wma"));
    CHECK_EQ(r.title, std::string("WMA 标题"));
    CHECK_EQ(r.artist, std::string("WMA 歌手"));
    check_props(r, 2.0, 44100, 2);
    r = tags::read(fx("base.wav"));
    check_props(r, 2.0, 44100, 2);
    CHECK_EQ(r.bitrate, 1411);
    CHECK(r.title.empty() && r.artist.empty() && r.album.empty());
}

TEST(read_album_fields) {
    NEED_FIXTURES();
    TagResult r = tags::read(fx("utf8_v24.mp3"));  // ID3v2.4 TPE2 / TPOS "2/3" / TDRC date
    CHECK_EQ(r.album_artist, std::string("群星"));
    CHECK_EQ(r.disc_no, 2);
    CHECK_EQ(r.year, 2004);
    r = tags::read(fx("gbk_v23.mp3"));  // ID3v2.3 Latin-1 TPE2 holding GBK, TYER
    CHECK_EQ(r.album_artist, std::string("周杰伦"));
    CHECK_EQ(r.disc_no, 1);
    CHECK_EQ(r.year, 2003);
    r = tags::read(fx("big5_v23.mp3"));
    CHECK_EQ(r.album_artist, std::string("周杰倫"));
    r = tags::read(fx("tagged.flac"));  // Xiph ALBUMARTIST / DISCNUMBER / DATE
    CHECK_EQ(r.album_artist, std::string("周杰伦"));
    CHECK_EQ(r.disc_no, 2);
    CHECK_EQ(r.year, 2005);
    r = tags::read(fx("tagged.ogg"));  // "ALBUM ARTIST" with mojibake, "3/4"
    CHECK_EQ(r.album_artist, std::string("周杰伦"));
    CHECK_EQ(r.disc_no, 3);
    CHECK_EQ(r.year, 0);
    r = tags::read(fx("tagged.m4a"));  // aART / disk / ©day
    CHECK_EQ(r.album_artist, std::string("专辑歌手"));
    CHECK_EQ(r.disc_no, 1);
    CHECK_EQ(r.year, 2006);
    r = tags::read(fx("ape_tag.mp3"));  // APE Album Artist / Disc / Year
    CHECK_EQ(r.album_artist, std::string("周杰伦"));
    CHECK_EQ(r.disc_no, 4);
    CHECK_EQ(r.year, 2007);
    r = tags::read(fx("tagged.wma"));  // WM/AlbumArtist / WM/PartOfSet / WM/Year
    CHECK_EQ(r.album_artist, std::string("WMA 专辑歌手"));
    CHECK_EQ(r.disc_no, 2);
    CHECK_EQ(r.year, 2008);
    r = tags::read(fx("base.wav"));
    CHECK(r.album_artist.empty());
    CHECK_EQ(r.disc_no, 0);
    CHECK_EQ(r.year, 0);
    r = tags::read(fx("v1_latin.mp3"));  // ID3v1 year
    CHECK_EQ(r.year, 2004);
    CHECK(r.album_artist.empty());
}

TEST(read_unicode_file_name) {
    NEED_FIXTURES();
    const std::string d = fresh_dir("名字");
    const std::string p = paths::join(d, "周杰伦 - 七里香 ★.mp3");
    std::error_code ec;
    fs::copy_file(paths::to_path(fx("utf8_v24.mp3")), paths::to_path(p), ec);
    CHECK(!ec);
    const TagResult r = tags::read(p);
    CHECK(r.ok);
    CHECK_EQ(r.title, std::string("七里香"));
}

TEST(read_missing_and_invalid_files) {
    TagResult r = tags::read(paths::join(tmp_root(), "does-not-exist.mp3"));
    CHECK(!r.ok);
    CHECK(r.title.empty());
    CHECK_EQ(r.duration, 0.0);
    CHECK(!tags::read("").ok);
    CHECK(!tags::read(tmp_root()).ok);  // a directory
    const std::string txt = paths::join(fresh_dir("invalid"), "notes.txt");
    CHECK(paths::write_file_atomic(txt, "hello"));
    CHECK(!tags::read(txt).ok);  // unknown type
    std::string bytes = "x", mime = "y";
    CHECK(!tags::read_cover(txt, bytes, &mime));
    CHECK(bytes.empty() && mime.empty());
    CHECK(tags::read_embedded_lyrics(txt).empty());
    CHECK(tags::read_embedded_lyrics(paths::join(tmp_root(), "nope.flac")).empty());
}

TEST(read_garbage_with_audio_extension) {
    NEED_FIXTURES();
    const TagResult r = tags::read(fx("garbage.mp3"));
    CHECK(r.title.empty());
    CHECK_EQ(r.duration, 0.0);
    CHECK_EQ(r.sample_rate, 0);
}

// ---------------------------------------------------------------------------
// read_cover()
// ---------------------------------------------------------------------------

TEST(cover_embedded_formats) {
    NEED_FIXTURES();
    const std::string jpg = file_bytes(fx("img.jpg"));
    const std::string png = file_bytes(fx("img.png"));
    CHECK(jpg.size() > 3 && png.size() > 8);
    std::string bytes, mime;
    // FLAC: back cover (JPEG) comes first, the front cover (PNG) wins.
    CHECK(tags::read_cover(fx("tagged.flac"), bytes, &mime));
    CHECK(bytes == png);
    CHECK_EQ(mime, std::string("image/png"));
    CHECK(tags::read_cover(fx("tagged.ogg"), bytes, &mime));  // METADATA_BLOCK_PICTURE
    CHECK(bytes == jpg);
    CHECK_EQ(mime, std::string("image/jpeg"));
    CHECK(tags::read_cover(fx("tagged.m4a"), bytes, &mime));  // covr
    CHECK(bytes == png);
    CHECK_EQ(mime, std::string("image/png"));
    CHECK(tags::read_cover(fx("ape_tag.mp3"), bytes, &mime));  // APE "Cover Art (Front)"
    CHECK(bytes == jpg);
    CHECK_EQ(mime, std::string("image/jpeg"));
    CHECK(tags::read_cover(fx("tagged.wma"), bytes, nullptr));  // WM/Picture, mime optional
    CHECK(bytes == png);
    CHECK(tags::read_cover(fx("apic.mp3"), bytes, &mime));  // ID3v2 APIC, front preferred
    CHECK(bytes == png);
    CHECK_EQ(mime, std::string("image/png"));
}

TEST(cover_folder_fallback) {
    NEED_FIXTURES();
    const std::string jpg = file_bytes(fx("img.jpg"));
    const std::string png = file_bytes(fx("img.png"));
    std::string bytes, mime;
    // Folder.JPG beats AlbumArtSmall.jpg and other.png (case-insensitive).
    CHECK(tags::read_cover(fx("dir_named/song.mp3"), bytes, &mime));
    CHECK(bytes == jpg);
    CHECK_EQ(mime, std::string("image/jpeg"));
    // AlbumArt_{GUID}_Large beats AlbumArtSmall.
    CHECK(tags::read_cover(fx("dir_albumart/song.mp3"), bytes, &mime));
    CHECK(bytes == jpg);
    // The only image of a folder is used whatever its name.
    CHECK(tags::read_cover(fx("dir_single/song.mp3"), bytes, &mime));
    CHECK(bytes == png);
    CHECK_EQ(mime, std::string("image/png"));
    // Several unrelated images: none is guessed.
    bytes = "stale";
    mime = "stale";
    CHECK(!tags::read_cover(fx("dir_none/song.mp3"), bytes, &mime));
    CHECK(bytes.empty() && mime.empty());
    // cover.jpg over 16 MB is skipped, folder.png used instead.
    CHECK(tags::read_cover(fx("dir_big/song.mp3"), bytes, &mime));
    CHECK(bytes == png);
    // COVER.png is not an image: next candidate front.jpeg.
    CHECK(tags::read_cover(fx("dir_junk/song.mp3"), bytes, &mime));
    CHECK(bytes == jpg);
    CHECK_EQ(mime, std::string("image/jpeg"));
    // Embedded art wins over a folder image.
    CHECK(tags::read_cover(fx("dir_embedded/song.flac"), bytes, &mime));
    CHECK(bytes == png);
    // ...and a file without embedded art in that folder gets the folder image.
    CHECK(tags::read_cover(fx("dir_embedded/song.mp3"), bytes, &mime));
    CHECK(bytes == jpg);
    // No art anywhere.
    CHECK(!tags::read_cover(fx("utf8_v24.mp3"), bytes, &mime));
}

// ---------------------------------------------------------------------------
// read_embedded_lyrics()
// ---------------------------------------------------------------------------

TEST(lyrics_id3v2) {
    NEED_FIXTURES();
    // Timed SYLT beats a plain USLT.
    CHECK_EQ(tags::read_embedded_lyrics(fx("lyrics_sylt.mp3")), std::string("[00:01.00]第一行\n[01:05.43]第二行"));
    // Latin-1 USLT holding GBK, CRLF normalised.
    CHECK_EQ(tags::read_embedded_lyrics(fx("lyrics_uslt.mp3")), std::string("第一行歌词\n第二行歌词"));
    // SYLT with syllables ("\n" marks a new line) → enhanced LRC word tags.
    CHECK_EQ(tags::read_embedded_lyrics(fx("lyrics_syllables.mp3")),
             std::string("[00:01.00]<00:01.00>Hel<00:01.50>lo \n[00:03.00]<00:03.00>Wor<00:03.50>ld"));
    // A USLT that already is LRC wins over SYLT; MPEG-frame SYLT is ignored.
    CHECK_EQ(tags::read_embedded_lyrics(fx("lyrics_uslt_lrc.mp3")), std::string("[00:00.50]a\n[00:01.00]b"));
    CHECK_EQ(tags::read_embedded_lyrics(fx("utf8_v24.mp3")), std::string());
}

TEST(lyrics_other_formats) {
    NEED_FIXTURES();
    CHECK_EQ(tags::read_embedded_lyrics(fx("tagged.flac")),
             std::string("[00:01.00]一群嗜血的蚂蚁\n[00:03.00]被腐肉所吸引"));
    CHECK_EQ(tags::read_embedded_lyrics(fx("tagged.ogg")), std::string("plain line 1\nplain line 2"));
    CHECK_EQ(tags::read_embedded_lyrics(fx("tagged.m4a")), std::string("m4a lyrics\n歌词"));
    CHECK_EQ(tags::read_embedded_lyrics(fx("ape_tag.mp3")), std::string("ape lyrics"));
    CHECK_EQ(tags::read_embedded_lyrics(fx("tagged.wma")), std::string("wma lyrics"));
    CHECK_EQ(tags::read_embedded_lyrics(fx("base.wav")), std::string());
}

// ---------------------------------------------------------------------------
// TagCache
// ---------------------------------------------------------------------------

namespace {

TagResult sample_result(const std::string& title, int n) {
    TagResult r;
    r.ok = true;
    r.title = title;
    r.artist = "周杰伦";
    r.album = "Album " + std::to_string(n);
    r.track_no = n;
    r.duration = 123.456;
    r.bitrate = 320;
    r.sample_rate = 44100;
    r.channels = 2;
    r.album_artist = "群星 " + std::to_string(n % 7);
    r.year = 1990 + n % 30;
    r.disc_no = n % 3;
    return r;
}

bool same(const TagResult& a, const TagResult& b) {
    return a.ok == b.ok && a.title == b.title && a.artist == b.artist && a.album == b.album &&
           a.track_no == b.track_no && std::fabs(a.duration - b.duration) < 0.0015 && a.bitrate == b.bitrate &&
           a.sample_rate == b.sample_rate && a.channels == b.channels && a.album_artist == b.album_artist &&
           a.year == b.year && a.disc_no == b.disc_no;
}

}  // namespace

TEST(cache_store_lookup) {
    TagCache c;
    TagResult out;
    CHECK_EQ(c.size(), size_t(0));
    CHECK(!c.lookup("/a.mp3", 1, 2, out));
    const TagResult r = sample_result("七里香", 1);
    c.store("/a.mp3", 1000, 1700000000, r);
    CHECK_EQ(c.size(), size_t(1));
    CHECK(c.lookup("/a.mp3", 1000, 1700000000, out));
    CHECK(same(out, r));
    CHECK(!c.lookup("/a.mp3", 1001, 1700000000, out));  // size changed
    CHECK(!c.lookup("/a.mp3", 1000, 1700000001, out));  // mtime changed
    CHECK(!c.lookup("/b.mp3", 1000, 1700000000, out));
    c.store("/a.mp3", 1001, 1700000001, sample_result("new", 2));  // replaces
    CHECK_EQ(c.size(), size_t(1));
    CHECK(c.lookup("/a.mp3", 1001, 1700000001, out));
    CHECK_EQ(out.title, std::string("new"));
    c.store("", 1, 1, r);  // ignored
    CHECK_EQ(c.size(), size_t(1));
}

TEST(cache_save_load_round_trip) {
    const std::string d = fresh_dir("cache_rt");
    const std::string file = paths::join(d, "tags.cache");
    const std::string odd_path = "/music/tab\there/new\nline/back\\slash/cr\r.mp3";
    {
        TagCache c;
        CHECK(!c.save());  // no file set yet
        CHECK(!c.load(file));  // missing file
        TagResult weird = sample_result("t\\a\tb\nc\r\\n", 9);
        weird.artist.clear();
        weird.album_artist = "aa\tbb\\";
        weird.duration = 0;
        c.store(odd_path, 5, -3, weird);
        TagResult bad;  // TagLib could not open it
        c.store("/music/broken.mp3", 7, 8, bad);
        for (int i = 0; i < 500; ++i) c.store("/music/" + std::to_string(i) + " 歌.flac", i, i * 10, sample_result("曲" + std::to_string(i), i));
        CHECK(c.save());
    }
    std::string raw;
    CHECK(paths::read_file(file, raw));
    CHECK(raw.compare(0, 13, "WPTAGCACHE 2\n") == 0);
    CHECK(!paths::exists(file + ".tmp"));

    TagCache c;
    CHECK(c.load(file));
    CHECK_EQ(c.size(), size_t(502));
    TagResult out;
    CHECK(c.lookup(odd_path, 5, -3, out));
    CHECK_EQ(out.title, std::string("t\\a\tb\nc\r\\n"));
    CHECK_EQ(out.artist, std::string());
    CHECK_EQ(out.album_artist, std::string("aa\tbb\\"));
    CHECK_EQ(out.duration, 0.0);
    CHECK(c.lookup("/music/broken.mp3", 7, 8, out));
    CHECK(!out.ok);
    CHECK(c.lookup("/music/499 歌.flac", 499, 4990, out));
    CHECK(same(out, sample_result("曲499", 499)));
    CHECK(c.lookup("/music/0 歌.flac", 0, 0, out));
    CHECK(same(out, sample_result("曲0", 0)));
}

TEST(cache_save_only_when_dirty) {
    const std::string d = fresh_dir("cache_dirty");
    const std::string file = paths::join(d, "tags.cache");
    TagCache c;
    CHECK(!c.load(file));
    CHECK(c.save());  // nothing stored: no-op (nothing to write)
    CHECK(!paths::exists(file));
    c.store("/x.mp3", 1, 2, sample_result("x", 1));
    CHECK(c.save());
    CHECK(paths::exists(file));
    std::error_code ec;
    fs::remove(paths::to_path(file), ec);
    CHECK(c.save());  // unchanged since the last save
    CHECK(!paths::exists(file));
    c.store("/x.mp3", 1, 2, sample_result("x", 1));  // identical: still clean
    CHECK(c.save());
    CHECK(!paths::exists(file));
    c.store("/x.mp3", 1, 3, sample_result("x", 1));  // mtime changed
    CHECK(c.save());
    CHECK(paths::exists(file));
    // A freshly loaded cache is clean.
    TagCache c2;
    CHECK(c2.load(file));
    fs::remove(paths::to_path(file), ec);
    CHECK(c2.save());
    CHECK(!paths::exists(file));
}

TEST(cache_tolerates_corruption) {
    const std::string d = fresh_dir("cache_bad");
    const std::string file = paths::join(d, "tags.cache");
    std::string s = "WPTAGCACHE 2\n";
    s += "/good1.mp3\t100\t5\t1\tTitle\tArtist\tAlbum\t3\t2500\t128\t44100\t2\t群星\t2004\t2\n";
    s += "/few.mp3\t100\t5\t1\tTitle\n";
    s += "/many.mp3\t1\t1\t1\tt\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\textra\n";
    s += "/badnum.mp3\t1x0\t5\t1\tt\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\n";
    s += "/emptynum.mp3\t\t5\t1\tt\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\n";
    s += "/badesc.mp3\t1\t5\t1\tt\\q\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\n";
    s += "/trailing_backslash.mp3\t1\t5\t1\tt\\\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\n";
    s += "/badutf8.mp3\t1\t5\t1\tt\xFF\xFE\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\n";
    s += "/negsize.mp3\t-1\t5\t1\tt\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\n";
    s += "/okflag.mp3\t1\t5\t2\tt\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\n";
    s += "/negtrack.mp3\t1\t5\t1\tt\ta\tal\t-1\t1\t1\t1\t1\tAA\t1\t1\n";
    s += "/overflow.mp3\t1\t5\t1\tt\ta\tal\t99999999999\t1\t1\t1\t1\tAA\t1\t1\n";
    s += "/negyear.mp3\t1\t5\t1\tt\ta\tal\t1\t1\t1\t1\t1\tAA\t-1\t1\n";
    s += "/baddisc.mp3\t1\t5\t1\tt\ta\tal\t1\t1\t1\t1\t1\tAA\t1\tx\n";
    s += "/v1record.mp3\t1\t5\t1\tt\ta\tal\t1\t1\t1\t1\t1\n";  // 12 fields: old format
    s += "\t1\t5\t1\tt\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\n";  // empty path
    s += "\n";
    s += std::string("\0\0\0garbage\0", 11) + "\n";
    s += "/good2.mp3\t200\t6\t1\t\\\\x\\ty\\nz\t\xE5\x91\xA8\t\t0\t0\t0\t0\t0\t\t0\t0\r\n";  // CRLF line
    s += "/truncated.mp3\t1\t5\t1\tt\ta\tal\t1\t1\t1";                                 // no newline
    CHECK(paths::write_file_atomic(file, s));

    TagCache c;
    CHECK(c.load(file));
    CHECK_EQ(c.size(), size_t(2));
    TagResult out;
    CHECK(c.lookup("/good1.mp3", 100, 5, out));
    CHECK(out.ok);
    CHECK_EQ(out.title, std::string("Title"));
    CHECK_EQ(out.track_no, 3);
    CHECK_NEAR(out.duration, 2.5, 1e-9);
    CHECK_EQ(out.bitrate, 128);
    CHECK_EQ(out.album_artist, std::string("群星"));
    CHECK_EQ(out.year, 2004);
    CHECK_EQ(out.disc_no, 2);
    CHECK(c.lookup("/good2.mp3", 200, 6, out));
    CHECK_EQ(out.title, std::string("\\x\ty\nz"));
    CHECK_EQ(out.artist, std::string("周"));
    CHECK(!c.lookup("/truncated.mp3", 1, 5, out));
    CHECK(!c.lookup("/badesc.mp3", 1, 5, out));
}

TEST(cache_ignores_foreign_files) {
    const std::string d = fresh_dir("cache_foreign");
    const std::string file = paths::join(d, "tags.cache");
    TagCache c;
    CHECK(paths::write_file_atomic(file, "WPTAGCACHE 0\n/a.mp3\t1\t1\t1\tt\ta\tal\t1\t1\t1\t1\t1\n"));
    CHECK(!c.load(file));
    CHECK_EQ(c.size(), size_t(0));
    // Version 1 caches (no album fields) are ignored so files get re-read.
    CHECK(paths::write_file_atomic(file, "WPTAGCACHE 1\n/a.mp3\t1\t1\t1\tt\ta\tal\t1\t1\t1\t1\t1\n"));
    CHECK(!c.load(file));
    CHECK_EQ(c.size(), size_t(0));
    CHECK(paths::write_file_atomic(file, ""));
    CHECK(!c.load(file));
    CHECK(paths::write_file_atomic(file, std::string("\x89PNG\r\n\x1A\n\0\0binary", 16)));
    CHECK(!c.load(file));
    CHECK_EQ(c.size(), size_t(0));
    // The next save replaces the foreign file with a valid cache.
    c.store("/a.mp3", 1, 1, sample_result("a", 1));
    CHECK(c.save());
    TagCache c2;
    CHECK(c2.load(file));
    CHECK_EQ(c2.size(), size_t(1));
}

TEST(cache_prunes_stale_entries_of_large_caches) {
    const std::string d = fresh_dir("cache_prune");
    const std::string file = paths::join(d, "tags.cache");
    std::string s = "WPTAGCACHE 2\n";
    for (int i = 0; i < 25000; ++i)
        s += "/m/" + std::to_string(i) + ".mp3\t1\t2\t1\tt\ta\tal\t1\t1000\t128\t44100\t2\taa\t2000\t1\n";
    CHECK(paths::write_file_atomic(file, s));
    TagResult out;
    {
        // Most entries seen this session: nothing is dropped.
        TagCache c;
        CHECK(c.load(file));
        CHECK_EQ(c.size(), size_t(25000));
        for (int i = 0; i < 13000; ++i) CHECK(c.lookup("/m/" + std::to_string(i) + ".mp3", 1, 2, out));
        c.store("/new.mp3", 1, 2, sample_result("n", 1));
        CHECK(c.save());
    }
    {
        // Few entries seen: the rest goes.
        TagCache c;
        CHECK(c.load(file));
        CHECK_EQ(c.size(), size_t(25001));
        for (int i = 0; i < 100; ++i) CHECK(c.lookup("/m/" + std::to_string(i) + ".mp3", 1, 2, out));
        CHECK(!c.lookup("/m/200.mp3", 1, 3, out));  // a miss does not count as seen
        c.store("/new2.mp3", 1, 2, sample_result("n", 2));
        CHECK(c.save());
    }
    TagCache c;
    CHECK(c.load(file));
    CHECK_EQ(c.size(), size_t(101));
    CHECK(c.lookup("/m/99.mp3", 1, 2, out));
    CHECK(c.lookup("/new2.mp3", 1, 2, out));
    CHECK(!c.lookup("/m/100.mp3", 1, 2, out));
}

TEST(cache_concurrent_access) {
    TagCache c;
    std::vector<std::thread> ts;
    for (int t = 0; t < 4; ++t) {
        ts.emplace_back([&c, t] {
            TagResult out;
            for (int i = 0; i < 2000; ++i) {
                const std::string p = "/p" + std::to_string(i % 100);
                c.store(p, i % 100, t, sample_result("x", i));
                c.lookup(p, i % 100, t, out);
            }
        });
    }
    for (auto& th : ts) th.join();
    CHECK_EQ(c.size(), size_t(100));
}

// ---------------------------------------------------------------------------
// TagLoader
// ---------------------------------------------------------------------------

namespace {

const char* const kLoaderFiles[] = {"utf8_v24.mp3", "gbk_v23.mp3", "tagged.flac", "tagged.ogg", "tagged.m4a"};
const char* const kLoaderTitles[] = {"七里香", "东风破", "夜曲", "Ogg Title", "M4A 标题"};

// 200 jobs; every 7th file is missing.
std::vector<TagLoader::Job> make_jobs(size_t n) {
    std::vector<TagLoader::Job> jobs;
    for (size_t i = 0; i < n; ++i) {
        if (i % 7 == 3) jobs.push_back({i, fx("missing_" + std::to_string(i) + ".mp3")});
        else jobs.push_back({i, fx(kLoaderFiles[i % 5])});
    }
    return jobs;
}

void check_result(const TagLoader::Result& r) {
    if (r.id % 7 == 3) {
        CHECK(r.missing);
        CHECK(!r.tags.ok);
    } else {
        CHECK(!r.missing);
        CHECK(r.tags.ok);
        CHECK_EQ(r.tags.title, std::string(kLoaderTitles[r.id % 5]));
        CHECK_NEAR(r.tags.duration, 2.0, 0.1);
        CHECK_EQ(r.path, fx(kLoaderFiles[r.id % 5]));
    }
}

}  // namespace

TEST(loader_processes_all_jobs) {
    NEED_FIXTURES();
    TagCache cache;
    std::atomic<int> notes{0};
    TagLoader loader(&cache);
    loader.set_notify([&] { ++notes; });
    CHECK_EQ(loader.pending(), size_t(0));
    loader.enqueue(make_jobs(200));
    CHECK(wait_until([&] { return loader.pending() == 0; }));
    CHECK(wait_until([&] { return notes.load() >= 1; }));
    std::vector<TagLoader::Result> res = loader.take_results();
    CHECK_EQ(res.size(), size_t(200));
    std::set<uint64_t> ids;
    for (const auto& r : res) {
        ids.insert(r.id);
        check_result(r);
    }
    CHECK_EQ(ids.size(), size_t(200));
    CHECK_EQ(*ids.rbegin(), uint64_t(199));
    // FIFO without prioritize().
    for (size_t i = 0; i < res.size(); ++i) CHECK_EQ(res[i].id, uint64_t(i));
    CHECK_EQ(cache.size(), size_t(5));  // missing files are not cached
    CHECK(loader.take_results().empty());
}

TEST(loader_uses_cache) {
    NEED_FIXTURES();
    const std::string path = fx("gbk_v23.mp3");
    int64_t size = 0, mtime = 0;
    CHECK(paths::file_stat(path, size, mtime));
    TagCache cache;
    TagResult fake = sample_result("from cache", 4);
    cache.store(path, size, mtime, fake);
    cache.store(fx("utf8_v24.mp3"), 1, 1, fake);  // stale entry: size/mtime differ
    TagLoader loader(&cache);
    loader.enqueue({{1, path}, {2, fx("utf8_v24.mp3")}});
    CHECK(wait_until([&] { return loader.pending() == 0; }));
    const auto res = loader.take_results();
    CHECK_EQ(res.size(), size_t(2));
    if (res.size() == 2) {
        CHECK_EQ(res[0].tags.title, std::string("from cache"));
        CHECK_EQ(res[1].tags.title, std::string("七里香"));
    }
    TagResult out;
    int64_t s2 = 0, m2 = 0;
    CHECK(paths::file_stat(fx("utf8_v24.mp3"), s2, m2));
    CHECK(cache.lookup(fx("utf8_v24.mp3"), s2, m2, out));  // refreshed
    CHECK_EQ(out.title, std::string("七里香"));
}

TEST(loader_prioritize_and_cancel) {
    NEED_FIXTURES();
    std::mutex m;
    std::condition_variable cv;
    bool release = false;
    std::atomic<int> notes{0};
    TagLoader loader(nullptr);
    // The first notification blocks the worker until the test has rearranged
    // the queue, which makes the processing order deterministic.
    loader.set_notify([&] {
        ++notes;
        std::unique_lock<std::mutex> lk(m);
        cv.wait(lk, [&] { return release; });
    });
    loader.enqueue(make_jobs(200));
    CHECK(wait_until([&] { return notes.load() == 1; }));
    CHECK_EQ(loader.pending(), size_t(199));
    loader.prioritize({150, 20, 151, 999 /* unknown */, 0 /* done */});
    loader.cancel({5, 6, 151, 0 /* result already produced */, 12345});
    CHECK_EQ(loader.pending(), size_t(196));
    {
        std::lock_guard<std::mutex> lk(m);
        release = true;
    }
    cv.notify_all();
    CHECK(wait_until([&] { return loader.pending() == 0; }));
    const auto res = loader.take_results();
    std::vector<uint64_t> want = {150, 20};
    for (uint64_t i = 1; i < 200; ++i)
        if (i != 5 && i != 6 && i != 20 && i != 150 && i != 151) want.push_back(i);
    std::vector<uint64_t> got;
    for (const auto& r : res) {
        got.push_back(r.id);
        check_result(r);
    }
    CHECK(got == want);
    CHECK_EQ(got.size(), want.size());
    CHECK_EQ(notes.load(), 1);  // coalesced: nothing taken in between
}

TEST(loader_notify_coalescing) {
    NEED_FIXTURES();
    std::atomic<int> notes{0};
    TagLoader loader(nullptr);
    loader.set_notify([&] { ++notes; });
    std::vector<TagLoader::Job> jobs;
    for (uint64_t i = 0; i < 20; ++i) jobs.push_back({i, fx("utf8_v24.mp3")});
    loader.enqueue(jobs);
    CHECK(wait_until([&] { return loader.pending() == 0 && notes.load() == 1; }));
    std::this_thread::sleep_for(std::chrono::milliseconds(20));
    CHECK_EQ(notes.load(), 1);
    CHECK_EQ(loader.take_results().size(), size_t(20));
    CHECK(loader.take_results().empty());
    loader.enqueue({{100, fx("tagged.flac")}, {101, fx("nope.mp3")}});
    CHECK(wait_until([&] { return loader.pending() == 0 && notes.load() == 2; }));
    const auto res = loader.take_results();
    CHECK_EQ(res.size(), size_t(2));
    // Duplicate ids while pending: one job, the latest path.
    loader.set_notify(nullptr);
    loader.enqueue({{200, fx("nope.mp3")}, {200, fx("tagged.ogg")}});
    CHECK(wait_until([&] { return loader.pending() == 0; }));
    const auto dup = loader.take_results();
    CHECK_EQ(dup.size(), size_t(1));
    if (!dup.empty()) CHECK_EQ(dup[0].tags.title, std::string("Ogg Title"));
    CHECK_EQ(notes.load(), 2);
}

TEST(loader_cancel_all) {
    NEED_FIXTURES();
    TagLoader loader(nullptr);
    loader.enqueue(make_jobs(200));
    std::this_thread::sleep_for(std::chrono::milliseconds(5));
    loader.cancel_all();
    CHECK_EQ(loader.pending(), size_t(0));
    // The single worker is FIFO: once the sentinel is done, whatever was in
    // flight during cancel_all() has finished too and must have been dropped.
    loader.enqueue({{1000, fx("tagged.flac")}});
    CHECK(wait_until([&] { return loader.pending() == 0; }));
    std::vector<TagLoader::Result> res;
    CHECK(wait_until([&] {
        auto more = loader.take_results();
        res.insert(res.end(), more.begin(), more.end());
        return !res.empty();
    }));
    CHECK_EQ(res.size(), size_t(1));
    if (!res.empty()) CHECK_EQ(res[0].id, uint64_t(1000));
}

TEST(loader_destroys_promptly) {
    NEED_FIXTURES();
    std::vector<TagLoader::Job> jobs;
    for (uint64_t i = 0; i < 20000; ++i) jobs.push_back({i, fx(kLoaderFiles[i % 5])});
    std::chrono::steady_clock::duration took{};
    {
        auto loader = std::make_unique<TagLoader>(nullptr);
        loader->enqueue(std::move(jobs));
        std::this_thread::sleep_for(std::chrono::milliseconds(20));
        CHECK(loader->pending() > 10000);
        const auto t0 = std::chrono::steady_clock::now();
        loader.reset();
        took = std::chrono::steady_clock::now() - t0;
    }
    CHECK(std::chrono::duration_cast<std::chrono::milliseconds>(took).count() < 500);
    // Never started / empty loaders.
    { TagLoader idle(nullptr); }
    {
        TagLoader l(nullptr);
        l.enqueue({});
        l.prioritize({1});
        l.cancel({1});
        l.cancel_all();
        CHECK(l.take_results().empty());
        CHECK_EQ(l.pending(), size_t(0));
    }
}

TEST(loader_concurrent_api_use) {
    NEED_FIXTURES();
    TagCache cache;
    TagLoader loader(&cache);
    std::atomic<int> notes{0};
    loader.set_notify([&] { ++notes; });
    std::atomic<bool> done{false};
    std::vector<TagLoader::Result> got;
    std::thread consumer([&] {
        while (!done) {
            auto r = loader.take_results();
            got.insert(got.end(), r.begin(), r.end());
            std::this_thread::sleep_for(std::chrono::microseconds(200));
        }
    });
    std::vector<std::thread> producers;
    for (uint64_t t = 0; t < 3; ++t) {
        producers.emplace_back([&loader, t] {
            for (uint64_t i = 0; i < 100; ++i) {
                const uint64_t id = t * 1000 + i;
                loader.enqueue({{id, fx(kLoaderFiles[i % 5])}});
                if (i % 10 == 0) loader.prioritize({id, id - 1});
                if (i % 25 == 24) loader.cancel({id});
            }
        });
    }
    for (auto& p : producers) p.join();
    CHECK(wait_until([&] { return loader.pending() == 0; }));
    std::this_thread::sleep_for(std::chrono::milliseconds(5));
    done = true;
    consumer.join();
    auto rest = loader.take_results();
    got.insert(got.end(), rest.begin(), rest.end());
    std::set<uint64_t> ids;
    for (const auto& r : got) {
        CHECK(ids.insert(r.id).second);
        CHECK_EQ(r.tags.title, std::string(kLoaderTitles[r.id % 1000 % 5]));
    }
    // A cancelled job may already have been delivered; the rest all were.
    CHECK(ids.size() >= size_t(3 * 96) && ids.size() <= size_t(300));
    CHECK(notes.load() >= 1);
}

// Last test: remove the temporary tree.
TEST(zz_cleanup) {
    std::error_code ec;
    fs::remove_all(paths::to_path(tmp_root()), ec);
    CHECK(!ec);
}

TEST_MAIN()
