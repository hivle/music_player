// Tests for the decoder registry and the miniaudio-based decoders.
// MP3 / FLAC / OGG fixtures are generated with ffmpeg (tests that need them
// are skipped with a note if ffmpeg is not installed). Temporary files go
// under $WP_TEST_TMP (or the system temp directory).

#include <atomic>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <string>
#include <thread>
#include <vector>

#ifndef _WIN32
#include <unistd.h>
#endif

#include "decoder.h"
#include "paths.h"
#include "test.h"

namespace fs = std::filesystem;
using namespace wp;

namespace {

constexpr uint32_t kFrames = 44100;  // 1 s at 44.1 kHz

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
    const fs::path dir = base / ("wp_test_decoder_" + std::to_string(pid));
    fs::remove_all(dir, ec);
    fs::create_directories(dir, ec);
    return paths::absolute(dir.string());
}

const std::string& tmp_root() {
    static const std::string root = make_tmp_root();
    return root;
}

std::string tmp(const std::string& name) { return paths::join(tmp_root(), name); }

void put_le(std::string& s, uint32_t v, int bytes) {
    for (int i = 0; i < bytes; ++i) s.push_back(char((v >> (8 * i)) & 0xFF));
}

// 16-bit PCM WAV: L = 440 Hz sine, R = 660 Hz sine (or mono 440 Hz).
std::string write_wav16(const std::string& path, uint32_t rate, uint32_t ch, uint32_t frames) {
    std::string data;
    data.reserve(size_t(frames) * ch * 2);
    for (uint32_t i = 0; i < frames; ++i) {
        for (uint32_t c = 0; c < ch; ++c) {
            double f = c == 0 ? 440.0 : 660.0;
            auto v = int16_t(std::lround(12000.0 * std::sin(2.0 * M_PI * f * i / rate)));
            put_le(data, uint16_t(v), 2);
        }
    }
    std::string s = "RIFF";
    put_le(s, uint32_t(36 + data.size()), 4);
    s += "WAVEfmt ";
    put_le(s, 16, 4);
    put_le(s, 1, 2);
    put_le(s, ch, 2);
    put_le(s, rate, 4);
    put_le(s, rate * ch * 2, 4);
    put_le(s, ch * 2, 2);
    put_le(s, 16, 2);
    s += "data";
    put_le(s, uint32_t(data.size()), 4);
    s += data;
    std::ofstream f(paths::to_path(path), std::ios::binary);
    f.write(s.data(), std::streamsize(s.size()));
    return path;
}

bool have_ffmpeg() {
    static const bool ok = std::system("ffmpeg -version >/dev/null 2>&1") == 0;
    return ok;
}

// Encodes `src` into `dst` with ffmpeg; false if unavailable/failed.
bool encode(const std::string& src, const std::string& dst, const std::string& args) {
    if (!have_ffmpeg()) return false;
    std::string cmd = "ffmpeg -nostdin -loglevel error -y -i '" + src + "' " + args + " '" + dst + "' >/dev/null 2>&1";
    return std::system(cmd.c_str()) == 0 && paths::is_file(dst);
}

const std::string& source_wav() {
    static const std::string p = write_wav16(tmp("src.wav"), 44100, 2, kFrames);
    return p;
}

std::vector<float> decode_all(Decoder& d) {
    const uint32_t ch = d.info().channels;
    std::vector<float> out, buf(4096 * ch);
    for (;;) {
        uint64_t n = d.read(buf.data(), 4096);
        if (n == 0) break;
        out.insert(out.end(), buf.begin(), buf.begin() + std::ptrdiff_t(n * ch));
    }
    return out;
}

double max_diff(const float* a, const float* b, size_t n) {
    double m = 0;
    for (size_t i = 0; i < n; ++i) m = std::max(m, double(std::fabs(a[i] - b[i])));
    return m;
}

struct Init {
    Init() { register_builtin_decoders(); }
} init_once;

void check_format(const std::string& name, const std::string& args, const char* codec, int64_t len_tol,
                  double seek_tol) {
    std::string path = tmp(name);
    if (!encode(source_wav(), path, args)) {
        std::printf("    (skipped %s: ffmpeg unavailable)\n", name.c_str());
        return;
    }
    std::string err;
    auto d = open_decoder(path, &err);
    CHECK(d != nullptr);
    if (!d) {
        std::printf("    %s: %s\n", name.c_str(), err.c_str());
        return;
    }
    const DecoderInfo info = d->info();
    CHECK_EQ(info.codec, std::string(codec));
    CHECK_EQ(info.sample_rate, 44100u);
    CHECK_EQ(info.channels, 2u);
    CHECK(std::llabs(int64_t(info.length_frames) - int64_t(kFrames)) <= len_tol);
    CHECK(info.bitrate_kbps > 0);
    std::vector<float> all = decode_all(*d);
    CHECK(std::llabs(int64_t(all.size() / 2) - int64_t(kFrames)) <= len_tol);
    CHECK_EQ(uint64_t(all.size() / 2), info.length_frames);
    // Content: left channel is a 440 Hz sine of amplitude ~0.366 that starts
    // at frame 0 (encoder delay trimmed).
    double peak = 0;
    for (size_t i = 0; i < all.size(); i += 2) peak = std::max(peak, double(std::fabs(all[i])));
    CHECK_NEAR(peak, 12000.0 / 32768.0, 0.03);
    double expect1000 = 12000.0 / 32768.0 * std::sin(2.0 * M_PI * 440.0 * 1000 / 44100);
    CHECK_NEAR(all[2 * 1000], expect1000, 0.03);
    // Seeks (forward, backward, far) land on the same samples as a linear
    // decode.
    for (uint64_t target : {uint64_t(30000), uint64_t(1234), uint64_t(40000), uint64_t(0)}) {
        CHECK(d->seek(target));
        float buf[200 * 2];
        uint64_t n = d->read(buf, 200);
        CHECK_EQ(n, uint64_t(200));
        if (n == 200 && (target + 200) * 2 <= all.size()) {
            double diff = max_diff(buf, all.data() + target * 2, 400);
            CHECK(diff <= seek_tol);
            if (diff > seek_tol) std::printf("    %s seek %llu diff %g\n", name.c_str(), (unsigned long long)target, diff);
        }
    }
    // Seeking to the very end yields EOF, not an error.
    CHECK(d->seek(info.length_frames));
    float b2[64];
    CHECK_EQ(d->read(b2, 32), uint64_t(0));
}

}  // namespace

TEST(wav_decodes_exactly) {
    auto d = open_decoder(source_wav());
    CHECK(d != nullptr);
    if (!d) return;
    CHECK_EQ(d->info().codec, std::string("WAV"));
    CHECK_EQ(d->info().length_frames, uint64_t(kFrames));
    CHECK_NEAR(d->info().bitrate_kbps, 1411, 2);  // file size incl. header
    auto all = decode_all(*d);
    CHECK_EQ(all.size(), size_t(kFrames) * 2);
    CHECK(d->seek(12345));
    float b[20];
    CHECK_EQ(d->read(b, 10), uint64_t(10));
    CHECK_EQ(max_diff(b, all.data() + 12345 * 2, 20), 0.0);
}

TEST(flac_length_and_seek_exact) { check_format("t.flac", "-c:a flac", "FLAC", 0, 0.0); }
TEST(mp3_gapless_length_and_seek) { check_format("t.mp3", "-c:a libmp3lame -b:a 192k", "MP3", 0, 1e-4); }
TEST(ogg_vorbis_length_and_seek) { check_format("t.ogg", "-c:a libvorbis -q:a 4", "OGG", 1, 1e-3); }

TEST(mp3_cbr_without_info_tag_and_bitrate) {
    std::string path = tmp("noinfo.mp3");
    if (!encode(source_wav(), path, "-c:a libmp3lame -b:a 128k -write_xing 0")) return;
    auto d = open_decoder(path);
    CHECK(d != nullptr);
    if (!d) return;
    // No gapless info: length is a header scan (encoder delay included).
    CHECK(d->info().length_frames >= kFrames);
    CHECK(d->info().length_frames < kFrames + 3000);
    CHECK_NEAR(d->info().bitrate_kbps, 128, 8);
    auto all = decode_all(*d);
    CHECK_EQ(uint64_t(all.size() / 2), d->info().length_frames);
}

TEST(mono_and_other_rates) {
    std::string p = write_wav16(tmp("mono22k.wav"), 22050, 1, 22050);
    auto d = open_decoder(p);
    CHECK(d != nullptr);
    if (!d) return;
    CHECK_EQ(d->info().channels, 1u);
    CHECK_EQ(d->info().sample_rate, 22050u);
    CHECK_EQ(d->info().length_frames, uint64_t(22050));
}

TEST(cjk_file_names) {
    std::string dir = tmp("音乐 ミュージック 음악");
    CHECK(paths::create_dirs(dir));
    std::string p = paths::join(dir, "周杰伦 - 晴天 (テスト) 한국어.flac");
    if (!encode(source_wav(), p, "-c:a flac")) {
        // Without ffmpeg, still check a WAV with a CJK name.
        p = write_wav16(paths::join(dir, "周杰伦 - 晴天.wav"), 44100, 2, 1000);
    }
    std::string err;
    auto d = open_decoder(p, &err);
    CHECK(d != nullptr);
    if (d) CHECK(d->info().length_frames > 0);
    CHECK(is_supported_audio(p));
}

TEST(wrong_extension_falls_back_to_content) {
    std::string flac = tmp("real_flac.flac");
    std::string disguised = tmp("actually_flac.mp3");
    std::string wav_as_ogg = tmp("actually_wav.ogg");
    std::error_code ec;
    fs::copy_file(paths::to_path(source_wav()), paths::to_path(wav_as_ogg), fs::copy_options::overwrite_existing, ec);
    auto w = open_decoder(wav_as_ogg);
    CHECK(w != nullptr);
    if (w) CHECK_EQ(w->info().codec, std::string("WAV"));
    if (!encode(source_wav(), flac, "-c:a flac")) return;
    fs::copy_file(paths::to_path(flac), paths::to_path(disguised), fs::copy_options::overwrite_existing, ec);
    auto d = open_decoder(disguised);
    CHECK(d != nullptr);
    if (d) {
        CHECK_EQ(d->info().codec, std::string("FLAC"));
        CHECK_EQ(d->info().length_frames, uint64_t(kFrames));
    }
    // No extension at all.
    std::string noext = tmp("noextension");
    fs::copy_file(paths::to_path(flac), paths::to_path(noext), fs::copy_options::overwrite_existing, ec);
    auto n = open_decoder(noext);
    CHECK(n != nullptr);
}

TEST(missing_and_corrupt_files_fail_cleanly) {
    std::string err;
    CHECK(open_decoder(tmp("does_not_exist.mp3"), &err) == nullptr);
    CHECK(!err.empty());
    err.clear();
    CHECK(open_decoder("", &err) == nullptr);
    CHECK(!err.empty());
    std::string junk = tmp("junk.mp3");
    {
        std::ofstream o(paths::to_path(junk), std::ios::binary);
        for (int i = 0; i < 2000; ++i) o << "not audio at all, just text line " << i << "\n";
    }
    err.clear();
    CHECK(open_decoder(junk, &err) == nullptr);
    CHECK(!err.empty());
    std::string empty = tmp("empty.flac");
    { std::ofstream o(paths::to_path(empty), std::ios::binary); }
    CHECK(open_decoder(empty) == nullptr);
    // A directory is not a file.
    CHECK(open_decoder(tmp_root()) == nullptr);
    // Truncated WAV header.
    std::string trunc = tmp("trunc.wav");
    {
        std::ofstream o(paths::to_path(trunc), std::ios::binary);
        o << "RIFF\x10\0\0\0WAVEfmt ";
    }
    CHECK(open_decoder(trunc) == nullptr);
}

TEST(supported_extensions_and_is_supported_audio) {
    auto exts = supported_extensions();
    CHECK(std::is_sorted(exts.begin(), exts.end()));
    CHECK(std::adjacent_find(exts.begin(), exts.end()) == exts.end());
    for (const char* e : {".mp3", ".flac", ".wav", ".ogg"}) {
        CHECK(std::find(exts.begin(), exts.end(), e) != exts.end());
    }
    CHECK(is_supported_audio("C:\\Music\\Song.MP3"));
    CHECK(is_supported_audio("/music/a.b/song.Flac"));
    CHECK(is_supported_audio("歌曲.ogg"));
    CHECK(!is_supported_audio("/music/cover.jpg"));
    CHECK(!is_supported_audio("/music/song"));
    CHECK(!is_supported_audio("/music.mp3/song"));
    CHECK(!is_supported_audio(".mp3"));
    CHECK(!is_supported_audio("song.mp3."));
    CHECK(!is_supported_audio(""));
}

namespace {
std::atomic<int> fake_calls{0};
std::unique_ptr<Decoder> failing_factory(const std::string&, std::string* err) {
    ++fake_calls;
    if (err) *err = "fake decoder refuses";
    return nullptr;
}
}  // namespace

TEST(registry_priority_and_fallback) {
    register_decoder("fake-xyz", &failing_factory, {"XYZ", ".wav"}, 500);
    CHECK(is_supported_audio("track.xyz"));
    auto exts = supported_extensions();
    CHECK(std::find(exts.begin(), exts.end(), ".xyz") != exts.end());
    // The higher-priority factory is tried first for .wav, fails, and the
    // built-in decoder takes over.
    fake_calls = 0;
    auto d = open_decoder(source_wav());
    CHECK(d != nullptr);
    CHECK_EQ(fake_calls.load(), 1);
    // A .xyz file falls back to every other factory.
    std::string xyz = tmp("data.xyz");
    std::error_code ec;
    fs::copy_file(paths::to_path(source_wav()), paths::to_path(xyz), fs::copy_options::overwrite_existing, ec);
    fake_calls = 0;
    std::string err;
    auto x = open_decoder(xyz, &err);
    CHECK(x != nullptr);
    CHECK_EQ(fake_calls.load(), 1);
    // Re-registering a name replaces it (no longer claims .wav, so the
    // built-in decoder opens the file without trying it).
    register_decoder("fake-xyz", &failing_factory, {".xyz"}, 500);
    fake_calls = 0;
    d = open_decoder(source_wav());
    CHECK(d != nullptr);
    CHECK_EQ(fake_calls.load(), 0);
    register_builtin_decoders();  // idempotent
}

TEST(concurrent_open_decoder) {
    std::vector<std::thread> threads;
    std::atomic<int> ok{0};
    for (int t = 0; t < 4; ++t) {
        threads.emplace_back([&, t] {
            for (int i = 0; i < 10; ++i) {
                if (t == 0 && i == 5) register_decoder("late", &failing_factory, {".late"}, 1);
                auto d = open_decoder(source_wav());
                if (d && d->info().length_frames == kFrames) ++ok;
                (void)is_supported_audio("x.mp3");
                (void)supported_extensions();
            }
        });
    }
    for (auto& th : threads) th.join();
    CHECK_EQ(ok.load(), 40);
}

TEST(zz_cleanup) {
    std::error_code ec;
    fs::remove_all(paths::to_path(tmp_root()), ec);
}

TEST_MAIN()
