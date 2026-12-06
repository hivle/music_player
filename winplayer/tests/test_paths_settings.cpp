// Tests for core/paths.{h,cpp}, core/settings.{h,cpp} and TrackInfo.
// Temporary files go under $WP_TEST_TMP (or the system temp directory) in a
// per-process sub-directory that is removed at the end.
#include "paths.h"
#include "settings.h"
#include "text.h"
#include "track.h"

#include <algorithm>
#include <cfloat>
#include <clocale>
#include <cmath>
#include <cstdlib>
#include <filesystem>
#include <iterator>
#include <limits>
#include <string>
#include <vector>

#ifndef _WIN32
#include <sys/stat.h>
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
    const fs::path dir = base / ("wp_test_paths_settings_" + std::to_string(pid));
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

void put(const std::string& path, std::string_view data) { CHECK(paths::write_file_atomic(path, data)); }

std::string slurp(const std::string& path) {
    std::string s;
    CHECK(paths::read_file(path, s));
    return s;
}

struct EnvGuard {
    std::string name, old;
    bool had;
    explicit EnvGuard(const char* n) : name(n) {
        const char* v = std::getenv(n);
        had = v != nullptr;
        if (v) old = v;
    }
    ~EnvGuard() {
#ifndef _WIN32
        if (had) ::setenv(name.c_str(), old.c_str(), 1);
        else ::unsetenv(name.c_str());
#endif
    }
};

}  // namespace

// ---------------------------------------------------------------------------
// paths: lexical helpers
// ---------------------------------------------------------------------------

TEST(path_utf8_roundtrip) {
    const std::string s = "/音乐/周杰伦/晴天 (Live).mp3";
    CHECK_EQ(paths::to_utf8(paths::to_path(s)), s);
    CHECK_EQ(paths::to_utf8(paths::to_path("")), std::string());
}

TEST(path_components) {
    CHECK_EQ(paths::filename("a/b/c.mp3"), std::string("c.mp3"));
    CHECK_EQ(paths::stem("a/b/c.mp3"), std::string("c"));
    CHECK_EQ(paths::extension_lower("a/b/c.MP3"), std::string(".mp3"));
    CHECK_EQ(paths::extension_lower("a/b.tar.GZ"), std::string(".gz"));
    CHECK_EQ(paths::extension_lower("noext"), std::string());
    CHECK_EQ(paths::extension_lower(".hidden"), std::string());
    CHECK_EQ(paths::stem(".hidden"), std::string(".hidden"));
    CHECK_EQ(paths::parent("a/b/c.mp3"), std::string("a/b"));
    CHECK_EQ(paths::parent("c.mp3"), std::string());
    CHECK_EQ(paths::filename("/音乐/晴天.FLAC"), std::string("晴天.FLAC"));
    CHECK_EQ(paths::extension_lower("/音乐/晴天.FLAC"), std::string(".flac"));
    CHECK_EQ(paths::stem("/音乐/周杰伦 - 晴天.mp3"), std::string("周杰伦 - 晴天"));
}

TEST(path_join) {
    CHECK_EQ(paths::join("a", "b.mp3"), std::string("a/b.mp3"));
    CHECK_EQ(paths::join("a/", "b.mp3"), std::string("a/b.mp3"));
    CHECK_EQ(paths::join("", "b.mp3"), std::string("b.mp3"));
    CHECK_EQ(paths::join("a", ""), std::string("a"));
    CHECK_EQ(paths::join("/m/音乐", "晴天.mp3"), std::string("/m/音乐/晴天.mp3"));
    CHECK_EQ(paths::join("a", "/abs/x"), std::string("/abs/x"));
}

TEST(path_absolute_normalises) {
    CHECK_EQ(paths::absolute("/a/./b/../c/"), std::string("/a/c"));
    CHECK_EQ(paths::absolute("/a//b"), std::string("/a/b"));
    CHECK_EQ(paths::absolute("/"), std::string("/"));
    CHECK_EQ(paths::absolute(""), std::string());
    std::error_code ec;
    const std::string cwd = fs::current_path(ec).string();
    CHECK_EQ(paths::absolute("x/../y.mp3"), cwd + "/y.mp3");
    CHECK_EQ(paths::absolute("."), cwd);
}

TEST(path_relative_to) {
    CHECK_EQ(paths::relative_to("/m/a/b.mp3", "/m"), std::string("a/b.mp3"));
    CHECK_EQ(paths::relative_to("/m/a/b.mp3", "/m/"), std::string("a/b.mp3"));
    CHECK_EQ(paths::relative_to("/m/a/../b.mp3", "/m/./"), std::string("b.mp3"));
    CHECK_EQ(paths::relative_to("/m/音乐/晴天.mp3", "/m"), std::string("音乐/晴天.mp3"));
    CHECK_EQ(paths::relative_to("/mm/b.mp3", "/m"), std::string());   // prefix of a name is not "inside"
    CHECK_EQ(paths::relative_to("/x/y.mp3", "/m"), std::string());
    CHECK_EQ(paths::relative_to("/m", "/m"), std::string());
    CHECK_EQ(paths::relative_to("/m/../x.mp3", "/m"), std::string());
    CHECK_EQ(paths::relative_to("/m/A.mp3", "/M"), std::string());     // case-sensitive outside Windows
    CHECK_EQ(paths::relative_to("/x.mp3", "/"), std::string("x.mp3"));
    CHECK_EQ(paths::relative_to("", "/m"), std::string());
}

TEST(path_same_path) {
    CHECK(paths::same_path("/a/b", "/a/./b/"));
    CHECK(paths::same_path("/a/x/../b", "/a/b"));
    CHECK(!paths::same_path("/a/b", "/a/B"));
    CHECK(!paths::same_path("/a/b", "/a/c"));
    CHECK(paths::same_path("", ""));
    CHECK(!paths::same_path("", "/a"));
}

// ---------------------------------------------------------------------------
// paths: file system
// ---------------------------------------------------------------------------

TEST(fs_queries_with_cjk_names) {
    const std::string d = fresh_dir("query");
    const std::string sub = paths::join(d, "音乐/周杰伦");
    CHECK(paths::create_dirs(sub));
    CHECK(paths::create_dirs(sub));  // already exists
    const std::string files[] = {paths::join(sub, "晴天.mp3"), paths::join(sub, "サクラ.flac"),
                                 paths::join(sub, "사랑.ogg"), paths::join(sub, "Ærøskøbing 😀.wav")};
    for (const auto& f : files) {
        put(f, "x");
        CHECK(paths::exists(f));
        CHECK(paths::is_file(f));
        CHECK(!paths::is_dir(f));
        // The name really is the UTF-8 bytes on disk.
        CHECK(fs::exists(fs::path(f)));
    }
    CHECK(paths::is_dir(sub));
    CHECK(!paths::is_file(sub));
    CHECK(paths::exists(sub));
    const std::string missing = paths::join(sub, "不存在.mp3");
    CHECK(!paths::exists(missing));
    CHECK(!paths::is_file(missing));
    CHECK(!paths::is_dir(missing));
    CHECK(!paths::exists(""));
    // create_dirs: trailing separator ok; a file in the way is a failure.
    CHECK(paths::create_dirs(paths::join(d, "x/y/z") + "/"));
    CHECK(paths::is_dir(paths::join(d, "x/y/z")));
    CHECK(!paths::create_dirs(paths::join(files[0], "sub")));
    CHECK(!paths::create_dirs(""));
}

TEST(read_write_atomic) {
    const std::string d = fresh_dir("rw");
    const std::string f = paths::join(d, "数据.bin");
    const std::string data("a\0b\r\n\xFF" "周", 9);
    put(f, data);
    CHECK_EQ(slurp(f), data);
    CHECK(!paths::exists(f + ".tmp"));
    // Overwrite with shorter content, with a stale .tmp lying around.
    put(f + ".tmp", "stale junk that is longer");
    put(f, "new");
    CHECK_EQ(slurp(f), std::string("new"));
    CHECK(!paths::exists(f + ".tmp"));
    put(f, "");
    CHECK_EQ(slurp(f), std::string());
    // A larger file read in one go.
    std::string big(300000, '\0');
    for (size_t i = 0; i < big.size(); ++i) big[i] = char(i * 7);
    put(f, big);
    CHECK(slurp(f) == big);
    // Size limit.
    std::string out = "garbage";
    CHECK(!paths::read_file(f, out, 1000));
    CHECK(out.empty());
    CHECK(paths::read_file(f, out, big.size()));
    CHECK_EQ(out.size(), big.size());
    // Failures.
    CHECK(!paths::read_file(paths::join(d, "missing"), out));
    CHECK(out.empty());
    CHECK(!paths::read_file(d, out));  // a directory
    CHECK(!paths::read_file("", out));
    const std::string nodir = paths::join(d, "no/such/dir/f.txt");
    CHECK(!paths::write_file_atomic(nodir, "x"));
    CHECK(!paths::exists(nodir + ".tmp"));
    CHECK(!paths::write_file_atomic("", "x"));
    // Writing over a directory fails and leaves no temp file behind.
    CHECK(paths::create_dirs(paths::join(d, "adir")));
    CHECK(!paths::write_file_atomic(paths::join(d, "adir"), "x"));
    CHECK(!paths::exists(paths::join(d, "adir.tmp")));
    CHECK(paths::is_dir(paths::join(d, "adir")));
}

TEST(file_stat_values) {
    const std::string d = fresh_dir("stat");
    const std::string f = paths::join(d, "歌.mp3");
    put(f, "12345");
    int64_t size = -1, mtime = -1;
    CHECK(paths::file_stat(f, size, mtime));
    CHECK_EQ(size, int64_t(5));
#ifndef _WIN32
    struct stat st;
    CHECK(::stat(f.c_str(), &st) == 0);
    CHECK_EQ(mtime, int64_t(st.st_mtime));
#endif
    CHECK(mtime > 1500000000);  // after 2017
    CHECK(!paths::file_stat(d, size, mtime));
    CHECK(!paths::file_stat(paths::join(d, "missing"), size, mtime));
    CHECK(!paths::file_stat("", size, mtime));
}

TEST(list_files_order_and_filters) {
    const std::string root = fresh_dir("list");
    for (const char* n : {"track10.mp3", "Track2.mp3", "track1.mp3", "b.txt", "周杰伦 - 晴天.mp3", "a.MP3"})
        put(paths::join(root, n), "x");
    CHECK(paths::create_dirs(paths::join(root, "sub10")));
    CHECK(paths::create_dirs(paths::join(root, "sub2")));
    CHECK(paths::create_dirs(paths::join(root, "sub1/deep")));
    CHECK(paths::create_dirs(paths::join(root, "empty")));
    put(paths::join(root, "sub10/y.mp3"), "x");
    put(paths::join(root, "sub2/x.mp3"), "x");
    put(paths::join(root, "sub1/w.mp3"), "x");
    put(paths::join(root, "sub1/deep/z.mp3"), "x");
    std::error_code ec;
    fs::create_directory_symlink(fs::path(root), fs::path(paths::join(root, "loop")), ec);
    CHECK(!ec);
    fs::create_symlink(fs::path(paths::join(root, "track1.mp3")), fs::path(paths::join(root, "link.mp3")), ec);
    CHECK(!ec);
    fs::create_symlink(fs::path(paths::join(root, "nowhere.mp3")), fs::path(paths::join(root, "dangling.mp3")), ec);
    CHECK(!ec);

    std::vector<std::string> seen;
    const auto mp3 = [&](std::string_view p) {
        seen.emplace_back(p);
        return paths::extension_lower(p) == ".mp3";
    };
    const std::vector<std::string> got = paths::list_files(root + "/", true, mp3);
    std::vector<std::string> want;
    for (const char* n : {"a.MP3", "link.mp3", "track1.mp3", "Track2.mp3", "track10.mp3", "周杰伦 - 晴天.mp3",
                          "sub1/w.mp3", "sub1/deep/z.mp3", "sub2/x.mp3", "sub10/y.mp3"})
        want.push_back(paths::join(root, n));
    CHECK(got == want);
    if (got != want)
        for (const auto& g : got) std::printf("      got %s\n", g.c_str());
    // keep() sees every regular file (absolute), including the filtered .txt.
    CHECK(std::find(seen.begin(), seen.end(), paths::join(root, "b.txt")) != seen.end());
    CHECK_EQ(seen.size(), want.size() + 1);

    const std::vector<std::string> flat = paths::list_files(root, false, mp3);
    CHECK_EQ(flat.size(), size_t(6));
    CHECK(std::equal(flat.begin(), flat.end(), want.begin()));

    const std::vector<std::string> all = paths::list_files(root, true, nullptr);
    CHECK_EQ(all.size(), want.size() + 1);

    CHECK(paths::list_files(paths::join(root, "missing"), true, mp3).empty());
    CHECK(paths::list_files(paths::join(root, "track1.mp3"), true, mp3).empty());
    CHECK(paths::list_files("", true, mp3).empty());
}

#ifndef _WIN32
TEST(list_files_skips_unreadable_dirs) {
    if (::geteuid() == 0) return;  // root ignores permissions
    const std::string root = fresh_dir("perm");
    put(paths::join(root, "a.mp3"), "x");
    CHECK(paths::create_dirs(paths::join(root, "locked")));
    put(paths::join(root, "locked/b.mp3"), "x");
    ::chmod(paths::join(root, "locked").c_str(), 0);
    const auto got = paths::list_files(root, true, nullptr);
    ::chmod(paths::join(root, "locked").c_str(), 0755);
    CHECK_EQ(got.size(), size_t(1));
}

TEST(app_data_dir_overrides) {
    EnvGuard g1("WP_DATA_DIR"), g2("XDG_CONFIG_HOME");
    const std::string d = paths::join(fresh_dir("appdata"), "数据/dir");
    ::setenv("WP_DATA_DIR", d.c_str(), 1);
    CHECK_EQ(paths::app_data_dir(), d);
    CHECK(paths::is_dir(d));
    ::setenv("WP_DATA_DIR", (d + "/").c_str(), 1);
    CHECK_EQ(paths::app_data_dir(), d);

    ::unsetenv("WP_DATA_DIR");
    const std::string xdg = paths::join(tmp_root(), "appdata/xdg");
    ::setenv("XDG_CONFIG_HOME", xdg.c_str(), 1);
    CHECK_EQ(paths::app_data_dir(), paths::join(xdg, "winplayer"));
    CHECK(paths::is_dir(paths::join(xdg, "winplayer")));
}
#endif

TEST(exe_dir_is_a_directory) {
    const std::string d = paths::exe_dir();
    CHECK(!d.empty());
    CHECK(paths::is_dir(d));
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

TEST(settings_missing_file) {
    const std::string d = fresh_dir("set_missing");
    const std::string f = paths::join(d, "settings.ini");
    Settings s;
    CHECK(s.load(f));
    CHECK_EQ(s.file(), f);
    CHECK(!s.dirty());
    CHECK(!s.has("a"));
    CHECK_EQ(s.get("a", "def"), std::string("def"));
    CHECK(s.save());               // not dirty: nothing written
    CHECK(!paths::exists(f));
    s.set("a", "1");
    CHECK(s.dirty());
    CHECK(s.save());
    CHECK(!s.dirty());
    CHECK(paths::exists(f));
    CHECK(!paths::exists(f + ".tmp"));
}

TEST(settings_typed_values) {
    Settings s;
    s.set_int("i.pos", 42);
    s.set_int("i.neg", -7);
    s.set_int("i.min", std::numeric_limits<int>::min());
    s.set_bool("b.t", true);
    s.set_bool("b.f", false);
    CHECK_EQ(s.get("i.pos"), std::string("42"));
    CHECK_EQ(s.get_int("i.pos"), 42);
    CHECK_EQ(s.get_int("i.neg"), -7);
    CHECK_EQ(s.get_int("i.min"), std::numeric_limits<int>::min());
    CHECK_EQ(s.get_int("missing", 5), 5);
    CHECK_EQ(s.get("b.t"), std::string("1"));
    CHECK_EQ(s.get("b.f"), std::string("0"));
    CHECK(s.get_bool("b.t"));
    CHECK(!s.get_bool("b.f", true));

    const char* trues[] = {"1", "true", "TRUE", "yes", "Yes", "on", " 1 "};
    const char* falses[] = {"0", "false", "False", "no", "NO", "off"};
    for (const char* v : trues) {
        s.set("x", v);
        CHECK(s.get_bool("x", false));
    }
    for (const char* v : falses) {
        s.set("x", v);
        CHECK(!s.get_bool("x", true));
    }
    s.set("x", "maybe");
    CHECK(s.get_bool("x", true));
    CHECK(!s.get_bool("x", false));

    const std::pair<const char*, int> ints[] = {{" 12 ", 12}, {"+5", 5}, {"-0", 0}, {"abc", 99}, {"12.5", 99},
                                                {"99999999999", 99}, {"", 99}, {"7x", 99}, {"--1", 99}};
    for (const auto& [text, want] : ints) {
        s.set("x", text);
        CHECK_EQ(s.get_int("x", 99), want);
    }
    const std::pair<const char*, double> dbls[] = {{"1.5", 1.5}, {" -2e3 ", -2000}, {"+0.25", 0.25},
                                                   {"1,5", 99}, {"x", 99}, {"", 99}};
    for (const auto& [text, want] : dbls) {
        s.set("x", text);
        CHECK_EQ(s.get_double("x", 99), want);
    }
}

TEST(settings_double_roundtrip) {
    const std::string d = fresh_dir("set_double");
    const std::string f = paths::join(d, "s.ini");
    // Decimal-comma locale, if installed, must not change the format.
    const char* old_locale = std::setlocale(LC_ALL, nullptr);
    const std::string saved_locale = old_locale ? old_locale : "C";
    for (const char* loc : {"de_DE.UTF-8", "de_DE.utf8", "fr_FR.UTF-8"})
        if (std::setlocale(LC_ALL, loc)) break;

    const double values[] = {0.1, 1.0 / 3.0, -2.5e-300, 1e308, 5e-324, 123456789.123456789, -0.0, 0.0,
                             DBL_MAX, DBL_MIN, 3.0, 1e21, 6.02214076e23};
    Settings s;
    CHECK(s.load(f));
    for (size_t i = 0; i < std::size(values); ++i) s.set_double("d." + std::to_string(i), values[i]);
    CHECK_EQ(s.get("d.0"), std::string("0.1"));
    CHECK(s.save());
    Settings r;
    CHECK(r.load(f));
    for (size_t i = 0; i < std::size(values); ++i) {
        const double v = r.get_double("d." + std::to_string(i), 42);
        CHECK_EQ(v, values[i]);
        CHECK_EQ(std::signbit(v), std::signbit(values[i]));
    }
    std::setlocale(LC_ALL, saved_locale.c_str());
}

TEST(settings_escapes_and_format) {
    const std::string d = fresh_dir("set_format");
    const std::string f = paths::join(d, "设置.ini");
    Settings s;
    CHECK(s.load(f));
    s.set("z.last", "end");
    s.set("a.first", "line1\nline2\r\nback\\slash");
    s.set("m.mid", "  spaces kept  ");
    s.set("m.eq", "a=b=c # not a comment");
    s.set("m.empty", "");
    s.set("m.cjk", "周杰伦 - 晴天 サクラ");
    s.set("m.literal", "\\n is not a newline");
    CHECK(s.save());
    const std::string text = slurp(f);
    CHECK_EQ(text, std::string("a.first=line1\\nline2\\r\\nback\\\\slash\n"
                               "m.cjk=周杰伦 - 晴天 サクラ\n"
                               "m.empty=\n"
                               "m.eq=a=b=c # not a comment\n"
                               "m.literal=\\\\n is not a newline\n"
                               "m.mid=  spaces kept  \n"
                               "z.last=end\n"));
    Settings r;
    CHECK(r.load(f));
    for (const char* k : {"z.last", "a.first", "m.mid", "m.eq", "m.empty", "m.cjk", "m.literal"})
        CHECK_EQ(r.get(k, "<missing>"), s.get(k));
    CHECK(r.has("m.empty"));
    CHECK(!r.dirty());
}

TEST(settings_tolerant_parsing) {
    const std::string d = fresh_dir("set_parse");
    const std::string f = paths::join(d, "hand_edited.ini");
    put(f, "\xEF\xBB\xBF# comment line\r\n"
           "\r\n"
           "   # indented comment\r\n"
           "  key.one  =  value with spaces \r\n"
           "key.two=2\r\n"
           "no equals sign here\r\n"
           "=orphan value\r\n"
           "dup=first\n"
           "dup=second\n"
           "esc=tab\\tstays\\\n"
           "\tkey.three\t=x\n"
           "last=no newline at end");
    Settings s;
    CHECK(s.load(f));
    CHECK_EQ(s.get("key.one"), std::string("  value with spaces "));
    CHECK_EQ(s.get_int("key.two"), 2);
    CHECK_EQ(s.get("dup"), std::string("second"));
    CHECK_EQ(s.get("esc"), std::string("tab\\tstays\\"));
    CHECK_EQ(s.get("key.three"), std::string("x"));
    CHECK_EQ(s.get("last"), std::string("no newline at end"));
    CHECK(!s.has("# comment line"));
    CHECK(!s.has(""));
    CHECK_EQ(s.keys_with_prefix("").size(), size_t(6));
    CHECK(!s.dirty());
}

TEST(settings_remove_and_prefixes) {
    Settings s;
    for (int i = 0; i < 10; ++i) s.set_double("eq.gain." + std::to_string(i), i * 0.5);
    s.set("eq.gains", "not a band");
    s.set("eq.preamp", "1");
    s.set("eq", "on");
    s.set("window.main.x", "10");
    const auto bands = s.keys_with_prefix("eq.gain.");
    CHECK_EQ(bands.size(), size_t(10));
    CHECK(std::is_sorted(bands.begin(), bands.end()));
    CHECK_EQ(bands.front(), std::string("eq.gain.0"));
    CHECK_EQ(s.keys_with_prefix("eq.").size(), size_t(12));
    CHECK(s.keys_with_prefix("zzz").empty());

    s.remove_prefix("eq.gain.");
    CHECK(s.keys_with_prefix("eq.gain.").empty());
    CHECK(s.has("eq.gains"));
    CHECK(s.has("eq.preamp"));
    CHECK(s.has("eq"));
    s.remove("eq");
    CHECK(!s.has("eq"));
    CHECK_EQ(s.keys_with_prefix("").size(), size_t(3));
}

TEST(settings_dirty_tracking_and_invalid_keys) {
    const std::string d = fresh_dir("set_dirty");
    const std::string f = paths::join(d, "s.ini");
    Settings s;
    CHECK(s.load(f));
    s.set("a", "1");
    CHECK(s.save());
    s.set("a", "1");  // unchanged value
    CHECK(!s.dirty());
    s.set_int("a", 1);
    CHECK(!s.dirty());
    s.remove("missing");
    CHECK(!s.dirty());
    s.remove_prefix("nothing.");
    CHECK(!s.dirty());
    s.remove("a");
    CHECK(s.dirty());
    CHECK(s.save());

    // Keys that could not survive a save/load round trip are ignored.
    for (const char* k : {"", "a=b", "a\nb", "a\rb", " lead", "trail ", "#comment"}) {
        s.set(k, "v");
        CHECK(!s.has(k));
    }
    CHECK(!s.dirty());
    s.set("with space.inside", "ok");
    CHECK(s.has("with space.inside"));
}

TEST(settings_save_as_and_errors) {
    const std::string d = fresh_dir("set_saveas");
    Settings s;
    CHECK(!s.save_as(""));
    s.set("k", "v");
    CHECK(!s.save());  // no file yet
    const std::string f1 = paths::join(d, "one.ini");
    CHECK(s.save_as(f1));
    CHECK_EQ(s.file(), f1);
    CHECK(!s.dirty());
    s.set("k", "w");
    const std::string f2 = paths::join(d, "two.ini");
    CHECK(s.save_as(f2));
    CHECK_EQ(s.file(), f2);
    CHECK_EQ(slurp(f1), std::string("k=v\n"));
    CHECK_EQ(slurp(f2), std::string("k=w\n"));
    // Saving into a missing directory fails and keeps the old file name.
    CHECK(!s.save_as(paths::join(d, "missing/three.ini")));
    CHECK_EQ(s.file(), f2);
    // Loading something unreadable (a directory) fails.
    Settings bad;
    CHECK(!bad.load(d));
    CHECK(!bad.has("k"));
}

TEST(settings_many_keys_roundtrip) {
    const std::string d = fresh_dir("set_many");
    const std::string f = paths::join(d, "s.ini");
    Settings s;
    CHECK(s.load(f));
    for (int i = 0; i < 2000; ++i) s.set("lyrics.offset." + std::to_string(i * 7919), std::to_string(i) + "\n" + "值");
    CHECK(s.save());
    Settings r;
    CHECK(r.load(f));
    CHECK_EQ(r.keys_with_prefix("lyrics.offset.").size(), size_t(2000));
    CHECK_EQ(r.get("lyrics.offset.7919"), std::string("1\n值"));
}

// ---------------------------------------------------------------------------
// TrackInfo
// ---------------------------------------------------------------------------

TEST(track_display_name) {
    TrackInfo t;
    t.path = "/music/周杰伦/03 - 晴天.mp3";
    CHECK_EQ(t.display_name(), std::string("03 - 晴天"));
    t.title = "晴天";
    CHECK_EQ(t.display_name(), std::string("晴天"));
    t.artist = "周杰伦";
    CHECK_EQ(t.display_name(), std::string("周杰伦 - 晴天"));
    t.artist = "   ";
    CHECK_EQ(t.display_name(), std::string("晴天"));
    t.title = " ";
    t.artist = "周杰伦";
    CHECK_EQ(t.display_name(), std::string("03 - 晴天"));
    t.title.clear();
    t.path = "C:\\Music\\a.b.flac";
    CHECK_EQ(t.display_name(), std::string("a.b"));
    t.path = "/m/.hidden";
    CHECK_EQ(t.display_name(), std::string(".hidden"));
    t.path = "/m/noext";
    CHECK_EQ(t.display_name(), std::string("noext"));
    t.path.clear();
    CHECK_EQ(t.display_name(), std::string());
    CHECK(t.playable());
    t.state = TrackInfo::State::Missing;
    CHECK(!t.playable());
}

// Last test: remove the temporary tree.
TEST(zz_cleanup) {
    std::error_code ec;
    fs::remove_all(paths::to_path(tmp_root()), ec);
    CHECK(!ec);
}

TEST_MAIN()
