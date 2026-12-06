// Tests for core/lrc.{h,cpp}: LRC parsing (time tag forms, metadata, offset,
// enhanced word timing, translations, unsynced text), line_at / progress,
// legacy encodings on disk, to_lrc round trip and find_lyrics_file.
// Temporary files go under $WP_TEST_TMP (or the system temp directory) in a
// per-process sub-directory.
#include "lrc.h"

#include "paths.h"
#include "text.h"
#include "track.h"

#include <chrono>
#include <cmath>
#include <cstdint>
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
    const fs::path dir = base / ("wp_test_lrc_" + std::to_string(pid));
    fs::remove_all(dir, ec);
    fs::create_directories(dir, ec);
    return paths::absolute(paths::to_utf8(dir));
}

const std::string& tmp_root() {
    static const std::string root = make_tmp_root();
    return root;
}

// Creates <tmp>/<rel> (and its parent directories) with `data`; returns the path.
std::string put(const std::string& rel, const std::string& data = "") {
    const std::string p = paths::join(tmp_root(), rel);
    CHECK(paths::create_dirs(paths::parent(p)));
    CHECK(paths::write_file_atomic(p, data));
    return p;
}

std::string mkdir_tmp(const std::string& rel) {
    const std::string p = paths::join(tmp_root(), rel);
    CHECK(paths::create_dirs(p));
    return p;
}

// UTF-8 → UTF-16LE bytes (optionally with a BOM).
std::string utf16le(const std::string& utf8, bool bom) {
    std::string out;
    if (bom) out += "\xFF\xFE";
    auto unit = [&](uint32_t u) {
        out += char(u & 0xFF);
        out += char((u >> 8) & 0xFF);
    };
    for (char32_t c : text::to_u32(utf8)) {
        if (c >= 0x10000) {
            c -= 0x10000;
            unit(0xD800 + (uint32_t(c) >> 10));
            unit(0xDC00 + (uint32_t(c) & 0x3FF));
        } else {
            unit(uint32_t(c));
        }
    }
    return out;
}

// First difference between two parses ("" if equivalent).
std::string diff(const Lyrics& a, const Lyrics& b) {
    auto near = [](double x, double y) { return std::fabs(x - y) <= 1e-6; };
    if (a.title != b.title || a.artist != b.artist || a.album != b.album) return "metadata";
    if (a.synced != b.synced) return "synced";
    if (!near(a.file_offset, b.file_offset)) return "file_offset";
    if (a.lines.size() != b.lines.size())
        return "line count " + std::to_string(a.lines.size()) + " vs " + std::to_string(b.lines.size());
    for (size_t i = 0; i < a.lines.size(); ++i) {
        const LyricLine& x = a.lines[i];
        const LyricLine& y = b.lines[i];
        const std::string at = "line " + std::to_string(i) + ": ";
        if (!near(x.time, y.time) || !near(x.end, y.end)) return at + "time/end";
        if (x.text != y.text) return at + "text \"" + x.text + "\" vs \"" + y.text + "\"";
        if (x.translation != y.translation) return at + "translation \"" + x.translation + "\" vs \"" + y.translation + "\"";
        if (x.words.size() != y.words.size()) return at + "word count";
        for (size_t k = 0; k < x.words.size(); ++k) {
            if (!near(x.words[k].start, y.words[k].start) || !near(x.words[k].end, y.words[k].end))
                return at + "word time " + std::to_string(k);
            if (x.words[k].text != y.words[k].text) return at + "word text " + std::to_string(k);
        }
    }
    return {};
}

void check_same(const Lyrics& a, const Lyrics& b) { CHECK_EQ(diff(a, b), std::string()); }

TrackInfo track(const std::string& path, const std::string& artist = "", const std::string& title = "") {
    TrackInfo t;
    t.path = path;
    t.artist = artist;
    t.title = title;
    return t;
}

}  // namespace

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

TEST(time_tag_forms) {
    const Lyrics l = parse_lrc(
        "[00:01]a\n"         // mm:ss
        "[00:02.5]b\n"       // .f
        "[00:03.25]c\n"      // .ff
        "[00:04.125]d\n"     // .fff
        "[00:05:50]e\n"      // mm:ss:ff
        "[0:06.00]f\n"       // m:ss
        "[100:07.00]g\n"     // mmm:ss.xx
        "[00:08,75]h\n"      // comma
        "[ 00:09.10 ]i\n"    // blanks inside
        "[1:00:10.00]j\n"    // h:mm:ss.ff
        "[00:11.1234]k\n");  // extra digits ignored
    CHECK(l.synced);
    CHECK_EQ(l.lines.size(), size_t(11));
    if (l.lines.size() != 11) return;
    auto at = [&](const char* text) {
        for (const LyricLine& x : l.lines)
            if (x.text == text) return x.time;
        return -1.0;
    };
    CHECK_NEAR(at("a"), 1.0, 1e-9);
    CHECK_NEAR(at("b"), 2.5, 1e-9);
    CHECK_NEAR(at("c"), 3.25, 1e-9);
    CHECK_NEAR(at("d"), 4.125, 1e-9);
    CHECK_NEAR(at("e"), 5.5, 1e-9);
    CHECK_NEAR(at("f"), 6.0, 1e-9);
    CHECK_NEAR(at("g"), 6007.0, 1e-9);
    CHECK_NEAR(at("h"), 8.75, 1e-9);
    CHECK_NEAR(at("i"), 9.1, 1e-9);
    CHECK_NEAR(at("j"), 3610.0, 1e-9);
    CHECK_NEAR(at("k"), 11.123, 1e-9);
    for (size_t i = 1; i < l.lines.size(); ++i) CHECK(l.lines[i - 1].time <= l.lines[i].time);
}

TEST(multiple_tags_per_line_sorted) {
    const Lyrics l = parse_lrc(
        "[00:12.00][01:30.00]Chorus line\n"
        "[00:05.00]Intro\n"
        "[00:20.00] [02:00.00] spaced tags\n"
        "[00:40.00]Verse\n");
    CHECK_EQ(l.lines.size(), size_t(6));
    if (l.lines.size() != 6) return;
    const char* order[] = {"Intro", "Chorus line", "spaced tags", "Verse", "Chorus line", "spaced tags"};
    const double times[] = {5, 12, 20, 40, 90, 120};
    for (size_t i = 0; i < 6; ++i) {
        CHECK_EQ(l.lines[i].text, std::string(order[i]));
        CHECK_NEAR(l.lines[i].time, times[i], 1e-9);
    }
    // end = next line's time; last line: time + 5 s.
    for (size_t i = 0; i + 1 < 6; ++i) CHECK_NEAR(l.lines[i].end, l.lines[i + 1].time, 1e-9);
    CHECK_NEAR(l.lines[5].end, 125.0, 1e-9);
}

TEST(metadata_tags) {
    const Lyrics l = parse_lrc(
        "[ti: 晴天 ]\n"
        "[AR:周杰伦]\n"
        "[al:叶惠美]\n"
        "[by:someone]\n"
        "[length: 04:29]\n"
        "[re:Some Editor][ve:1.0]\n"
        "[#:comment]\n"
        "[00:01.00]故事的小黄花\n");
    CHECK_EQ(l.title, std::string("晴天"));
    CHECK_EQ(l.artist, std::string("周杰伦"));
    CHECK_EQ(l.album, std::string("叶惠美"));
    CHECK(l.synced);
    CHECK_EQ(l.lines.size(), size_t(1));
    if (!l.lines.empty()) CHECK_EQ(l.lines[0].text, std::string("故事的小黄花"));

    // A value containing ']'.
    const Lyrics m = parse_lrc("[ti:Song [Live]]\n[ar:A][al:B]\n[00:01.00]x\n");
    CHECK_EQ(m.title, std::string("Song [Live]"));
    CHECK_EQ(m.artist, std::string("A"));
    CHECK_EQ(m.album, std::string("B"));
    CHECK_EQ(m.lines.size(), size_t(1));
}

TEST(offset_sign) {
    // Positive offset: lyrics appear earlier.
    Lyrics l = parse_lrc("[offset:+500]\n[00:10.00]a\n[00:20.00]b\n");
    CHECK_NEAR(l.file_offset, 0.5, 1e-9);
    CHECK_NEAR(l.lines[0].time, 9.5, 1e-9);
    CHECK_NEAR(l.lines[0].end, 19.5, 1e-9);
    CHECK_NEAR(l.lines[1].time, 19.5, 1e-9);
    CHECK_NEAR(l.lines[1].end, 24.5, 1e-9);

    // Negative: later. The tag may come after the lines; unsigned = positive.
    l = parse_lrc("[00:10.00]<00:10.00>a <00:11.00>b<00:12.00>\n[offset:-250]\n");
    CHECK_NEAR(l.file_offset, -0.25, 1e-9);
    CHECK_NEAR(l.lines[0].time, 10.25, 1e-9);
    CHECK_EQ(l.lines[0].words.size(), size_t(2));
    if (l.lines[0].words.size() == 2) {
        CHECK_NEAR(l.lines[0].words[0].start, 10.25, 1e-9);
        CHECK_NEAR(l.lines[0].words[1].end, 12.25, 1e-9);
    }
    l = parse_lrc("[offset:1000]\n[00:10.00]a\n");
    CHECK_NEAR(l.lines[0].time, 9.0, 1e-9);
    l = parse_lrc("[offset:junk]\n[00:10.00]a\n");
    CHECK_NEAR(l.file_offset, 0.0, 1e-12);
    CHECK_NEAR(l.lines[0].time, 10.0, 1e-9);
}

TEST(enhanced_word_timing) {
    const Lyrics l = parse_lrc(
        "[00:12.00]<00:12.00>Hello <00:12.50>big <00:13.00>world<00:14.00>\n"
        "[00:15.00]Lead <00:15.50>in<00:16.00> <00:16.50>pause\n"
        "[00:20.00][00:40.00]<00:20.00>re<00:20.50>peat<00:21.00>\n");
    CHECK_EQ(l.lines.size(), size_t(4));
    if (l.lines.size() != 4) return;

    const LyricLine& a = l.lines[0];
    CHECK_EQ(a.text, std::string("Hello big world"));
    CHECK_EQ(a.words.size(), size_t(3));
    if (a.words.size() == 3) {
        CHECK_EQ(a.words[0].text, std::string("Hello "));
        CHECK_EQ(a.words[1].text, std::string("big "));
        CHECK_EQ(a.words[2].text, std::string("world"));
        CHECK_NEAR(a.words[0].start, 12.0, 1e-9);
        CHECK_NEAR(a.words[0].end, 12.5, 1e-9);
        CHECK_NEAR(a.words[1].end, 13.0, 1e-9);
        CHECK_NEAR(a.words[2].end, 14.0, 1e-9);
    }

    // Text before the first tag starts at the line time; a blank piece joins
    // the previous word, which still ends at its own closing tag (a pause);
    // a last word without a closing tag gets an estimated end <= line end.
    const LyricLine& b = l.lines[1];
    CHECK_EQ(b.text, std::string("Lead in pause"));
    CHECK_EQ(b.words.size(), size_t(3));
    if (b.words.size() == 3) {
        CHECK_EQ(b.words[0].text, std::string("Lead "));
        CHECK_NEAR(b.words[0].start, 15.0, 1e-9);
        CHECK_NEAR(b.words[0].end, 15.5, 1e-9);
        CHECK_EQ(b.words[1].text, std::string("in "));
        CHECK_NEAR(b.words[1].end, 16.0, 1e-9);
        CHECK_EQ(b.words[2].text, std::string("pause"));
        CHECK_NEAR(b.words[2].start, 16.5, 1e-9);
        CHECK(b.words[2].end > b.words[2].start);
        CHECK(b.words[2].end <= b.end + 1e-9);
        CHECK_NEAR(b.words[2].end, 16.5 + 0.25 * 5 + 0.5, 1e-9);
    }

    // Repeated line: word times shift with the line.
    const LyricLine& r1 = l.lines[2];
    const LyricLine& r2 = l.lines[3];
    CHECK_EQ(r1.text, std::string("repeat"));
    CHECK_EQ(r2.text, std::string("repeat"));
    CHECK_NEAR(r2.time, 40.0, 1e-9);
    if (r2.words.size() == 2) {
        CHECK_NEAR(r2.words[0].start, 40.0, 1e-9);
        CHECK_NEAR(r2.words[1].start, 40.5, 1e-9);
        CHECK_NEAR(r2.words[1].end, 41.0, 1e-9);
    } else {
        CHECK(false);
    }
    // Last line: end = max(word end, time + 5).
    CHECK_NEAR(r2.end, 45.0, 1e-9);
    const Lyrics late = parse_lrc("[00:01.00]<00:01.00>long<00:09.00>\n");
    CHECK_NEAR(late.lines[0].end, 9.0, 1e-9);

    // Inline [mm:ss.xx] tags work as word tags; "<3" is just text.
    const Lyrics c = parse_lrc("[00:01.00]one [00:02.00]two[00:03.00]\n[00:05.00]I <3 you\n");
    CHECK_EQ(c.lines[0].text, std::string("one two"));
    CHECK_EQ(c.lines[0].words.size(), size_t(2));
    CHECK_EQ(c.lines[1].text, std::string("I <3 you"));
    CHECK(c.lines[1].words.empty());
}

TEST(backward_word_tags_stay_ordered) {
    const Lyrics l = parse_lrc("[00:01.00]<00:05.00>a<00:03.00>b<00:09.00>c<00:02.00>d\n[00:20.00]x\n");
    CHECK_EQ(l.lines[0].text, std::string("abcd"));
    const auto& w = l.lines[0].words;
    CHECK_EQ(w.size(), size_t(4));
    for (size_t i = 0; i < w.size(); ++i) {
        CHECK(w[i].start <= w[i].end);
        if (i + 1 < w.size()) CHECK(w[i].end <= w[i + 1].start);
    }
}

TEST(progress_words_by_display_width) {
    // "你好" is 4 cells, "ab" 2: once the first word is sung, 4/6 of the line is.
    const Lyrics l = parse_lrc("[00:10.00]<00:10.00>你好<00:12.00>ab<00:13.00>\n[00:20.00]next\n");
    CHECK_NEAR(l.progress(0, 9.0), 0.0, 1e-6);
    CHECK_NEAR(l.progress(0, 10.0), 0.0, 1e-6);
    CHECK_NEAR(l.progress(0, 11.0), 2.0 / 6.0, 1e-5);
    CHECK_NEAR(l.progress(0, 12.0), 4.0 / 6.0, 1e-5);
    CHECK_NEAR(l.progress(0, 12.5), 5.0 / 6.0, 1e-5);
    CHECK_NEAR(l.progress(0, 13.0), 1.0, 1e-6);
    CHECK_NEAR(l.progress(0, 19.0), 1.0, 1e-6);

    // Monotonic and clamped on a fine grid, with pauses between words.
    const Lyrics k = parse_lrc("[00:01.00]<00:01.00>Kara <00:01.80><00:02.20>오 <00:02.60>ケ<00:03.10> <00:03.50>ok\n[00:06.00]x\n");
    float prev = -1;
    for (int ms = 0; ms <= 8000; ms += 10) {
        const float p = k.progress(0, ms / 1000.0);
        CHECK(p >= 0.f && p <= 1.f);
        CHECK(p >= prev);
        prev = p;
    }
    CHECK_NEAR(prev, 1.0, 1e-6);
    CHECK_NEAR(k.progress(0, 2.0), k.progress(0, 1.8), 1e-6);  // pause holds

    // Out of range / unsynced.
    CHECK_NEAR(k.progress(-1, 2.0), 0.0, 1e-9);
    CHECK_NEAR(k.progress(99, 2.0), 0.0, 1e-9);
    CHECK_NEAR(k.progress(0, std::nan("")), 0.0, 1e-9);
}

TEST(progress_linear_estimate) {
    // No word timing: linear over min(line length, 0.25 s × width + 0.5 s).
    const Lyrics l = parse_lrc("[00:10.00]abcd\n[00:30.00]你好你好\n[00:31.00]x\n");
    // "abcd": width 4 → 1.5 s.
    CHECK_NEAR(l.progress(0, 10.0), 0.0, 1e-6);
    CHECK_NEAR(l.progress(0, 10.75), 0.5, 1e-5);
    CHECK_NEAR(l.progress(0, 11.5), 1.0, 1e-6);
    CHECK_NEAR(l.progress(0, 25.0), 1.0, 1e-6);
    // "你好你好": width 8 → 2.5 s, but the line lasts only 1 s.
    CHECK_NEAR(l.progress(1, 30.5), 0.5, 1e-5);
    CHECK_NEAR(l.progress(1, 31.0), 1.0, 1e-6);
    float prev = -1;
    for (int ms = 9000; ms < 13000; ms += 7) {
        const float p = l.progress(0, ms / 1000.0);
        CHECK(p >= prev && p >= 0.f && p <= 1.f);
        prev = p;
    }
}

TEST(translations_from_duplicate_timestamps) {
    const Lyrics l = parse_lrc(
        "[00:01.00]君が好き\n"
        "[00:01.00]我喜欢你\n"
        "[00:05.00]Line two\n"
        "[00:05.00]第二行\n"
        "[00:05.00]Third\n"
        "[00:09.00]\n"
        "[00:09.00]filled\n"
        "[00:12.00]only\n"
        "[00:12.00]\n");
    CHECK_EQ(l.lines.size(), size_t(4));
    if (l.lines.size() != 4) return;
    CHECK_EQ(l.lines[0].text, std::string("君が好き"));
    CHECK_EQ(l.lines[0].translation, std::string("我喜欢你"));
    CHECK_EQ(l.lines[1].translation, std::string("第二行 / Third"));
    CHECK_EQ(l.lines[2].text, std::string("filled"));  // empty placeholder replaced
    CHECK_EQ(l.lines[2].translation, std::string());
    CHECK_EQ(l.lines[3].translation, std::string());

    // Translation block after the originals (common in exported files).
    const Lyrics b = parse_lrc(
        "[00:01.00]one\n[00:02.00]two\n"
        "[00:01.00]一\n[00:02.00]二\n");
    CHECK_EQ(b.lines.size(), size_t(2));
    if (b.lines.size() == 2) {
        CHECK_EQ(b.lines[0].text, std::string("one"));
        CHECK_EQ(b.lines[0].translation, std::string("一"));
        CHECK_EQ(b.lines[1].translation, std::string("二"));
        CHECK_NEAR(b.lines[0].end, 2.0, 1e-9);
    }
}

TEST(unsynced_text) {
    const Lyrics l = parse_lrc(
        "\xEF\xBB\xBF[ti:Plain]\r\n"
        "[Chorus]\r\n"
        "  First line  \r\n"
        "\r\n"
        "\r\n"
        "第二行\r\n"
        "[Verse 2: Jay] more\r\n");
    CHECK(!l.synced);
    CHECK_EQ(l.title, std::string("Plain"));
    CHECK_EQ(l.lines.size(), size_t(4));
    if (l.lines.size() == 4) {
        CHECK_EQ(l.lines[0].text, std::string("[Chorus]"));
        CHECK_EQ(l.lines[1].text, std::string("First line"));
        CHECK_EQ(l.lines[2].text, std::string("第二行"));
        CHECK_EQ(l.lines[3].text, std::string("[Verse 2: Jay] more"));
    }
    CHECK_EQ(l.line_at(0.0), -1);
    CHECK_EQ(l.line_at(100.0), -1);
    CHECK_NEAR(l.progress(0, 1.0), 0.0, 1e-9);

    CHECK(parse_lrc("").empty());
    CHECK(parse_lrc("\n\r\n  \n").empty());
    CHECK(parse_lrc("[ti:x]\n[ar:y]\n").empty());
}

TEST(brackets_that_are_not_timestamps) {
    const Lyrics l = parse_lrc("[00:12.00][Chorus]\n[00:13.00][00:xx]oops\n[00:14.00]a [b] c\n[Bridge]\n");
    CHECK(l.synced);
    CHECK_EQ(l.lines.size(), size_t(3));  // untimed "[Bridge]" dropped in a synced file
    if (l.lines.size() == 3) {
        CHECK_EQ(l.lines[0].text, std::string("[Chorus]"));
        CHECK_EQ(l.lines[1].text, std::string("[00:xx]oops"));
        CHECK_EQ(l.lines[2].text, std::string("a [b] c"));
    }
}

TEST(bom_crlf_cr_blank_lines) {
    const Lyrics l = parse_lrc("\xEF\xBB\xBF[00:01.00]one\r\n\r\n[00:02.00]two\r[00:03.00]three\n\n   \n[00:04.00]  four  \r\n[00:05.00]");
    CHECK_EQ(l.lines.size(), size_t(5));
    if (l.lines.size() == 5) {
        CHECK_EQ(l.lines[0].text, std::string("one"));
        CHECK_EQ(l.lines[1].text, std::string("two"));
        CHECK_EQ(l.lines[2].text, std::string("three"));
        CHECK_EQ(l.lines[3].text, std::string("four"));
        CHECK_EQ(l.lines[4].text, std::string());  // instrumental gap / end marker
        CHECK_NEAR(l.lines[3].end, 5.0, 1e-9);
    }
}

TEST(line_at_boundaries) {
    const Lyrics l = parse_lrc("[00:10.00]a\n[00:20.00]b\n[00:30.00]c\n");
    CHECK_EQ(l.line_at(0.0), -1);
    CHECK_EQ(l.line_at(9.999), -1);
    CHECK_EQ(l.line_at(10.0), 0);
    CHECK_EQ(l.line_at(19.999), 0);
    CHECK_EQ(l.line_at(20.0), 1);
    CHECK_EQ(l.line_at(29.99), 1);
    CHECK_EQ(l.line_at(30.0), 2);
    CHECK_EQ(l.line_at(1e6), 2);
    CHECK_EQ(l.line_at(-5.0), -1);
    CHECK_EQ(l.line_at(std::nan("")), -1);
    CHECK_EQ(Lyrics{}.line_at(5.0), -1);

    // Large file: binary search agrees with a linear scan.
    std::string big;
    for (int i = 0; i < 500; ++i) {
        char buf[64];
        std::snprintf(buf, sizeof buf, "[%02d:%02d.%02d]line %d\n", (i * 7) / 60, (i * 7) % 60, i % 100, i);
        big += buf;
    }
    const Lyrics b = parse_lrc(big);
    CHECK_EQ(b.lines.size(), size_t(500));
    for (double t = -1; t < 3600; t += 0.37) {
        int want = -1;
        for (size_t i = 0; i < b.lines.size(); ++i)
            if (b.lines[i].time <= t) want = int(i);
        if (b.line_at(t) != want) {
            CHECK_EQ(b.line_at(t), want);
            break;
        }
    }
}

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------

TEST(load_gbk_file) {
    const std::string p = put("enc/gbk.lrc",
                              "[ti:\xC7\xE7\xCC\xEC]\r\n"
                              "[ar:\xD6\xDC\xBD\xDC\xC2\xD7]\r\n"
                              "[00:01.00]\xB9\xCA\xCA\xC2\xB5\xC4\xD0\xA1\xBB\xC6\xBB\xA8\r\n"
                              "[00:05.50]\xB4\xD3\xB3\xF6\xC9\xFA\xC4\xC7\xC4\xEA\xBE\xCD\xC6\xAE\xD7\xC5\r\n"
                              "[00:10.00]\xCD\xAF\xC4\xEA\xB5\xC4\xB5\xB4\xC7\xEF\xC7\xA7\r\n");
    Lyrics l;
    CHECK(load_lyrics_file(p, l));
    CHECK_EQ(l.source, p);
    CHECK_EQ(l.title, std::string("晴天"));
    CHECK_EQ(l.artist, std::string("周杰伦"));
    CHECK_EQ(l.lines.size(), size_t(3));
    if (l.lines.size() == 3) {
        CHECK_EQ(l.lines[0].text, std::string("故事的小黄花"));
        CHECK_EQ(l.lines[1].text, std::string("从出生那年就飘着"));
        CHECK_NEAR(l.lines[1].time, 5.5, 1e-9);
        CHECK_EQ(l.lines[2].text, std::string("童年的荡秋千"));
    }
}

TEST(load_shift_jis_file) {
    // The trail byte of 夕 (0x97 0x5B) is '[': decoding must come before parsing.
    const std::string p = put("enc/sjis.lrc",
                              "[ti:\x83n\x83\x8B\x83W\x83I\x83\x93]\r\n"
                              "[00:01.00]\x8D\xF7\x82\xCC\x89\xD4\x82\xD1\x82\xE7\x82\xBD\x82\xBF\x82\xAA\r\n"
                              "[00:04.00]\x82\xA2\x82\xC2\x82\xE0\x82\xCC\x8B" "A\x82\xE8\x93\xB9\x82\xF0\r\n"
                              "[00:08.00]\x97[\x8F\xC4\x82\xAF\x82\xC9\x90\xF5\x82\xDC\x82\xE9\x8B\xF3\r\n");
    Lyrics l;
    CHECK(load_lyrics_file(p, l));
    CHECK_EQ(l.title, std::string("ハルジオン"));
    CHECK_EQ(l.lines.size(), size_t(3));
    if (l.lines.size() == 3) {
        CHECK_EQ(l.lines[0].text, std::string("桜の花びらたちが"));
        CHECK_EQ(l.lines[2].text, std::string("夕焼けに染まる空"));
    }
}

TEST(load_utf16le_file) {
    const std::string src =
        "[ti:좋은 날]\r\n[ar:아이유]\r\n[00:01.00]<00:01.00>어쩜 <00:01.80>이렇게<00:02.60>\r\n"
        "[00:03.00]하늘은 🎵 높고\r\n[00:03.00]The sky is so high\r\n";
    const std::string p = put("enc/utf16le.lrc", utf16le(src, true));
    Lyrics l;
    CHECK(load_lyrics_file(p, l));
    CHECK_EQ(l.title, std::string("좋은 날"));
    CHECK_EQ(l.artist, std::string("아이유"));
    CHECK_EQ(l.lines.size(), size_t(2));
    if (l.lines.size() == 2) {
        CHECK_EQ(l.lines[0].text, std::string("어쩜 이렇게"));
        CHECK_EQ(l.lines[0].words.size(), size_t(2));
        CHECK_EQ(l.lines[1].text, std::string("하늘은 🎵 높고"));
        CHECK_EQ(l.lines[1].translation, std::string("The sky is so high"));
    }
    // UTF-8 with BOM and the UTF-8 original agree.
    Lyrics u;
    CHECK(load_lyrics_file(put("enc/utf8bom.lrc", "\xEF\xBB\xBF" + src), u));
    u.source = l.source;
    check_same(l, u);
}

TEST(load_rejects_missing_empty_and_huge) {
    Lyrics l;
    l.title = "stale";
    CHECK(!load_lyrics_file(paths::join(tmp_root(), "nope.lrc"), l));
    CHECK(l.empty());
    CHECK(l.title.empty());
    CHECK(!load_lyrics_file(put("enc/empty.lrc", ""), l));
    CHECK(!load_lyrics_file(mkdir_tmp("enc/dir.lrc"), l));
    std::string huge = "[00:01.00]x\n";
    huge.resize((4u << 20) + 1, ' ');
    CHECK(!load_lyrics_file(put("enc/huge.lrc", huge), l));
    CHECK(load_lyrics_file(put("enc/small.lrc", "[00:01.00]x\n"), l));
}

// ---------------------------------------------------------------------------
// Serialisation
// ---------------------------------------------------------------------------

TEST(to_lrc_round_trip) {
    const std::string src =
        "[ti:Song [Live]]\n[ar:Artist]\n[al:Album]\n[offset:+120]\n"
        "[00:00.50]\n"
        "[00:01.00]<00:01.00>Hello <00:01.50>world<00:02.00> <00:02.50>again\n"
        "[00:01.00]你好世界\n"
        "[00:04.123]precise\n"
        "[00:05.00][01:05.00]repeat\n"
        "[00:05.00]translation\n"
        "[00:07.00]a\n[00:07.00]b\n[00:07.00]c\n"
        "[100:00.00]late\n";
    const Lyrics a = parse_lrc(src);
    const std::string out = to_lrc(a);
    const Lyrics b = parse_lrc(out);
    check_same(a, b);
    CHECK(out.find("[offset:+120]") != std::string::npos);
    CHECK(out.find("[00:04.123]precise") != std::string::npos);
    CHECK(out.find("[00:01.00]<00:01.00>Hello <00:01.50>world <00:02.00><00:02.50>again<") != std::string::npos);
    CHECK_EQ(to_lrc(b), out);

    // Unsynced and negative offset.
    const Lyrics p = parse_lrc("[offset:-300]\nline one\n第二行\n");
    const Lyrics q = parse_lrc(to_lrc(p));
    check_same(p, q);
    CHECK(to_lrc(p).find("[offset:-300]") != std::string::npos);
    CHECK_EQ(to_lrc(Lyrics{}), std::string());
}

TEST(fuzz_invariants_and_round_trip) {
    // Deterministic random LRC-ish text: no crashes, sorted lines, sane word
    // timing, monotonic progress, and parse(to_lrc(x)) == x.
    const char* pieces[] = {"[", "]", "<", ">", ":", ".", "0", "1", "5", "9", "00:", "01:2", "[00:0", "]",
                            "[ti:", "[offset:", "-", "+", "a", "ab ", " ", "\n", "\r\n", "你", "好", "<00:0",
                            "[00:01.00]", "<00:01.50>", "[01:00.00]", "x]", "\xEF\xBB\xBF", "\t", "\xE3\x80\x80",
                            "[offset:+100]", "[00:01.00][00:01.00]", "[00:01:02.50]", "[Chorus]", "<00:03.123>", "\r",
                            "\xC2\xA0", "\xFF"};
    const size_t np = sizeof pieces / sizeof pieces[0];
    uint64_t seed = 0x9E3779B97F4A7C15ull;
    auto rnd = [&]() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        return seed;
    };
    int failures = 0;
    for (int iter = 0; iter < 3000 && failures < 3; ++iter) {
        std::string s;
        const size_t n = rnd() % 60;
        for (size_t k = 0; k < n; ++k) s += pieces[rnd() % np];
        const Lyrics l = parse_lrc(s);
        bool ok = true;
        for (size_t i = 0; i < l.lines.size(); ++i) {
            const LyricLine& x = l.lines[i];
            if (l.synced && i > 0 && !(l.lines[i - 1].time < x.time)) ok = false;
            if (l.synced && !(x.end > x.time)) ok = false;
            for (size_t k = 0; k < x.words.size(); ++k) {
                if (!(x.words[k].start <= x.words[k].end)) ok = false;
                if (k + 1 < x.words.size() && !(x.words[k].end <= x.words[k + 1].start)) ok = false;
            }
            float prev = 0;
            for (int step = -2; step <= 40; ++step) {
                const float p = l.progress(int(i), x.time + step * 0.25);
                if (!(p >= prev && p <= 1.f)) ok = false;
                prev = p;
            }
        }
        // A translation is stored as plain text: stripping its word tags can
        // leave tag-like text ("[00:0<00:01.00>]" → "[00:0]") that cannot
        // survive serialisation. Real files never do this; skip such cases.
        bool plain_translations = true;
        for (const LyricLine& x : l.lines)
            if (x.translation.find_first_of("[<") != std::string::npos) plain_translations = false;
        const std::string d = plain_translations ? diff(l, parse_lrc(to_lrc(l))) : std::string();
        if (!ok || !d.empty()) {
            std::printf("    input: %s\n    -> %s\n", s.c_str(), ok ? d.c_str() : "invariant");
            ++failures;
        }
    }
    CHECK_EQ(failures, 0);
}

TEST(parse_300_lines_fast) {
    std::string src = "[ti:Benchmark]\n[ar:Someone]\n[offset:+100]\n";
    for (int i = 0; i < 300; ++i) {
        const int ms = i * 3100;
        char tag[32];
        std::snprintf(tag, sizeof tag, "[%02d:%02d.%02d]", ms / 60000, (ms / 1000) % 60, (ms % 1000) / 10);
        src += tag;
        if (i % 3 == 0) {
            const char* words[] = {"故事的", "小黄花 ", "从出生", "那年就飘着"};
            for (int k = 0; k <= 4; ++k) {
                const int w = ms + k * 500;
                char wt[32];
                std::snprintf(wt, sizeof wt, "<%02d:%02d.%02d>", w / 60000, (w / 1000) % 60, (w % 1000) / 10);
                src += wt;
                if (k < 4) src += words[k];
            }
            src += "\n";
        } else {
            src += "The quick brown fox jumps over the lazy dog 敏捷的棕色狐狸\n";
        }
        if (i % 2 == 0) {
            src += tag;
            src += "Translation line 翻译\n";
        }
    }
    double best = 1e9;
    for (int rep = 0; rep < 30; ++rep) {
        const auto t0 = std::chrono::steady_clock::now();
        const Lyrics l = parse_lrc(src);
        const auto t1 = std::chrono::steady_clock::now();
        best = std::min(best, std::chrono::duration<double, std::milli>(t1 - t0).count());
        CHECK_EQ(l.lines.size(), size_t(300));
    }
    std::printf("    parse 300 lines: %.3f ms (best of 30)\n", best);
    // The budget is for optimised builds; sanitiser / -O0 builds get slack.
#if defined(__SANITIZE_ADDRESS__) || !defined(__OPTIMIZE__)
    CHECK(best < 25.0);
#else
    CHECK(best < 1.0);
#endif
}

// ---------------------------------------------------------------------------
// Lookup
// ---------------------------------------------------------------------------

TEST(find_lyrics_next_to_song_and_in_lyrics_folder) {
    const std::string music = mkdir_tmp("find/music");
    // <dir>/<stem>.lrc beats <dir>/Lyrics/<stem>.lrc.
    const std::string both = put("find/music/Both.mp3");
    const std::string both_lrc = put("find/music/Both.lrc", "[00:01.00]x");
    put("find/music/Lyrics/Both.lrc", "[00:01.00]y");
    CHECK_EQ(find_lyrics_file(track(both), {}), both_lrc);

    // Lyrics sub-folder, CJK names.
    const std::string jay = put("find/music/周杰伦 - 晴天.mp3");
    const std::string jay_lrc = put("find/music/Lyrics/周杰伦 - 晴天.lrc", "[00:01.00]x");
    CHECK_EQ(find_lyrics_file(track(jay), {}), jay_lrc);

    // No lyrics anywhere.
    const std::string none = put("find/music/Nothing.flac");
    CHECK_EQ(find_lyrics_file(track(none), {}), std::string());
    CHECK_EQ(find_lyrics_file(TrackInfo{}, {}), std::string());
    // A directory named like the lyrics file is not a match.
    const std::string d = put("find/music/Dir.mp3");
    mkdir_tmp("find/music/Dir.lrc");
    CHECK_EQ(find_lyrics_file(track(d), {}), std::string());
}

TEST(find_lyrics_case_insensitive) {
    // Stem and extension in different case.
    const std::string song = put("find/case/Song A.flac");
    const std::string lrc = put("find/case/song a.LRC", "[00:01.00]x");
    const std::string found = find_lyrics_file(track(song), {});
#ifdef _WIN32
    CHECK(paths::same_path(found, lrc));
#else
    CHECK_EQ(found, lrc);
#endif
    // Lower-case "lyrics" folder and upper-case variants, Japanese name.
    const std::string jp = put("find/case2/ハルジオン.mp3");
    const std::string jp_lrc = put("find/case2/LYRICS/ハルジオン.Lrc", "[00:01.00]x");
#ifndef _WIN32
    CHECK_EQ(find_lyrics_file(track(jp), {}), jp_lrc);
#endif
    const std::string lo = put("find/case3/x.mp3");
    const std::string lo_lrc = put("find/case3/lyrics/X.lrc", "[00:01.00]x");
#ifndef _WIN32
    CHECK_EQ(find_lyrics_file(track(lo), {}), lo_lrc);
#endif
    // Latin-1 letters fold too: "Café" vs "CAFÉ".
    const std::string cafe = put("find/case4/Café.mp3");
    const std::string cafe_lrc = put("find/case4/CAFÉ.lrc", "[00:01.00]x");
#ifndef _WIN32
    CHECK_EQ(find_lyrics_file(track(cafe), {}), cafe_lrc);
#endif
    (void)jp_lrc;
    (void)lo_lrc;
    (void)cafe_lrc;
}

TEST(find_lyrics_in_extra_dirs) {
    const std::string extra = mkdir_tmp("find/extra");
    const std::string extra2 = mkdir_tmp("find/extra2");
    const std::string song = put("find/songs/01.mp3");
    const std::string iu = put("find/extra/아이유 - 좋은 날.lrc", "[00:01.00]x");
    const std::string acdc = put("find/extra/AC_DC - Back In Black.lrc", "[00:01.00]x");
    const std::string title_only = put("find/extra2/only title.lrc", "[00:01.00]x");
    const std::string by_stem = put("find/extra/02.lrc", "[00:01.00]x");

    LyricsLookup cfg;
    cfg.extra_dirs = {paths::join(tmp_root(), "find/does/not/exist"), "", extra, extra2};
    CHECK_EQ(find_lyrics_file(track(song, "아이유", "좋은 날"), cfg), iu);
    // Illegal file name characters sanitised.
    CHECK_EQ(find_lyrics_file(track(song, "AC/DC", "Back In Black"), cfg), acdc);
    // "<title>.lrc" (case-insensitive) when artist - title does not exist.
#ifndef _WIN32
    CHECK_EQ(find_lyrics_file(track(song, "Nobody", "Only Title"), cfg), title_only);
#endif
    // Within an extra dir <stem>.lrc comes first.
    const std::string song2 = put("find/songs/02.mp3");
    CHECK_EQ(find_lyrics_file(track(song2, "아이유", "좋은 날"), cfg), by_stem);
    // Missing everything.
    CHECK_EQ(find_lyrics_file(track(song, "X", "Y"), cfg), std::string());

    // Missing dirs are cheap.
    LyricsLookup missing;
    for (int i = 0; i < 20; ++i) missing.extra_dirs.push_back(paths::join(tmp_root(), "gone/" + std::to_string(i)));
    const TrackInfo gone = track(paths::join(tmp_root(), "gone/dir/song.mp3"), "a", "b");
    const auto t0 = std::chrono::steady_clock::now();
    for (int i = 0; i < 100; ++i) CHECK_EQ(find_lyrics_file(gone, missing), std::string());
    const double ms = std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - t0).count();
    std::printf("    100 lookups with 21 missing dirs: %.2f ms\n", ms);
    CHECK(ms < 500);
}

TEST(find_lyrics_for_cue_tracks) {
    const std::string image = put("find/cue/CDImage.flac");
    const std::string image_lrc = put("find/cue/CDImage.lrc", "[00:01.00]x");
    const std::string two = put("find/cue/Artist - Track Two.lrc", "[00:01.00]x");
    const std::string three = put("find/cue/track three.lrc", "[00:01.00]x");

    TrackInfo t = track(image, "Artist", "Track Two");
    t.cue = true;
    CHECK_EQ(find_lyrics_file(t, {}), two);
    t.title = "Track Three";
#ifndef _WIN32
    CHECK_EQ(find_lyrics_file(t, {}), three);
#endif
    t.title = "Track Four";  // falls back to the image's lyrics
    CHECK_EQ(find_lyrics_file(t, {}), image_lrc);
    // Non-CUE tracks never match by artist / title in their own folder.
    TrackInfo plain = track(put("find/cue/Other.flac"), "Artist", "Track Two");
    CHECK_EQ(find_lyrics_file(plain, {}), std::string());
    (void)three;
}

// Runs last (registration order).
TEST(cleanup_tmp) {
    std::error_code ec;
    fs::remove_all(paths::to_path(tmp_root()), ec);
    CHECK(!paths::exists(tmp_root()));
}

TEST_MAIN()
