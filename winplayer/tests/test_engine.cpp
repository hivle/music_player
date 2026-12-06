// Tests for the audio engine. Almost everything runs in offline mode
// (Options::offline + render_offline), which executes the device-callback
// path on the test thread and makes the output deterministic. One short test
// uses miniaudio's real-time null backend.
//
// Most fixtures are float WAV files whose left channel encodes the source
// frame index ((index + 1) / 2^20) and whose right channel is 1.0, so the
// source frame of every output frame can be recovered exactly as L / R even
// while a fade is applied.
//
// Temporary files go under $WP_TEST_TMP (or the system temp directory).

#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#ifndef _WIN32
#include <unistd.h>
#endif

#include "decoder.h"
#include "engine.h"
#include "paths.h"
#include "test.h"

namespace fs = std::filesystem;
using namespace wp;
using Type = EngineEvent::Type;

namespace {

constexpr double kScale = 1048576.0;  // 2^20
constexpr uint32_t kRate = 48000;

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
    const fs::path dir = base / ("wp_test_engine_" + std::to_string(pid));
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

// IEEE float WAV.
void write_wav(const std::string& path, uint32_t rate, uint32_t ch, const std::vector<float>& data) {
    std::string s = "RIFF";
    uint32_t bytes = uint32_t(data.size() * 4);
    put_le(s, 36 + bytes, 4);
    s += "WAVEfmt ";
    put_le(s, 16, 4);
    put_le(s, 3, 2);  // WAVE_FORMAT_IEEE_FLOAT
    put_le(s, ch, 2);
    put_le(s, rate, 4);
    put_le(s, rate * ch * 4, 4);
    put_le(s, ch * 4, 2);
    put_le(s, 32, 2);
    s += "data";
    put_le(s, bytes, 4);
    s.append(reinterpret_cast<const char*>(data.data()), bytes);
    std::ofstream f(paths::to_path(path), std::ios::binary);
    f.write(s.data(), std::streamsize(s.size()));
}

// Index-encoded stereo file: L = (base + i + 1) / 2^20, R = 1.
std::string index_file(const std::string& name, uint32_t frames, uint32_t base = 0, uint32_t rate = kRate) {
    std::vector<float> d(size_t(frames) * 2);
    for (uint32_t i = 0; i < frames; ++i) {
        d[2 * i] = float(double(base + i + 1) / kScale);
        d[2 * i + 1] = 1.0f;
    }
    std::string p = tmp(name);
    write_wav(p, rate, 2, d);
    return p;
}

std::string sine_file(const std::string& name, uint32_t rate, uint32_t ch, double freq, double secs, float amp) {
    uint32_t frames = uint32_t(secs * rate);
    std::vector<float> d(size_t(frames) * ch);
    for (uint32_t i = 0; i < frames; ++i) {
        float v = amp * float(std::sin(2.0 * M_PI * freq * i / rate));
        for (uint32_t c = 0; c < ch; ++c) d[size_t(i) * ch + c] = v;
    }
    std::string p = tmp(name);
    write_wav(p, rate, ch, d);
    return p;
}

std::string const_file(const std::string& name, uint32_t frames, float v) {
    std::vector<float> d(size_t(frames) * 2, v);
    std::string p = tmp(name);
    write_wav(p, kRate, 2, d);
    return p;
}

// Source frame index of output frame k, or -1 for silence.
long idx(const std::vector<float>& out, size_t k) {
    float l = out[2 * k], r = out[2 * k + 1];
    if (r < 1e-4f) return -1;
    return std::lround(double(l) / double(r) * kScale) - 1;
}

// Mimics the app: next_track(finished) returns the playlist entry after
// `finished` (the app's "upcoming" slot only moves on TrackStarted, so asking
// twice about the same finished track gives the same answer).
struct Harness {
    AudioEngine eng;
    std::mutex m;
    std::vector<EngineEvent> events;
    std::vector<EngineTrack> queue;  // playlist order
    std::vector<uint64_t> next_calls;
    bool repeat_last = false;        // "repeat one" on the last entry

    // The callbacks use the members below: stop the engine threads first.
    ~Harness() { eng.shutdown(); }

    bool init(bool offline = true, uint32_t rate = kRate, bool null_backend = false) {
        AudioEngine::Callbacks cb;
        cb.next_track = [this](uint64_t finished, EngineTrack& next) {
            std::lock_guard<std::mutex> lock(m);
            next_calls.push_back(finished);
            if (repeat_last && !queue.empty() && queue.back().id == finished) {
                next = queue.back();
                return true;
            }
            for (size_t i = 0; i + 1 < queue.size(); ++i) {
                if (queue[i].id == finished) {
                    next = queue[i + 1];
                    return true;
                }
            }
            return false;
        };
        cb.on_event = [this](const EngineEvent& e) {
            std::lock_guard<std::mutex> lock(m);
            events.push_back(e);
        };
        AudioEngine::Options o;
        o.offline = offline;
        o.null_backend = null_backend;
        o.sample_rate = rate;
        std::string err;
        bool ok = eng.init(cb, o, &err);
        if (!ok) std::printf("    init failed: %s\n", err.c_str());
        return ok;
    }
    void enqueue(const EngineTrack& t) {
        std::lock_guard<std::mutex> lock(m);
        queue.push_back(t);
    }
    int count(Type t, uint64_t id = ~0ull) {
        std::lock_guard<std::mutex> lock(m);
        int n = 0;
        for (const auto& e : events) n += e.type == t && (id == ~0ull || e.id == id);
        return n;
    }
    std::vector<EngineEvent> snapshot() {
        std::lock_guard<std::mutex> lock(m);
        return events;
    }
    std::vector<float> render(size_t frames, size_t* got = nullptr) {
        std::vector<float> v(frames * 2, 123.0f);
        size_t n = eng.render_offline(v.data(), frames);
        if (got) *got = n;
        return v;
    }
    void settle() { eng.render_offline(nullptr, 0); }
    // Renders until PlaybackFinished (bounded); returns all output.
    std::vector<float> render_to_end(size_t chunk = 1024, size_t max_frames = 20 * kRate) {
        std::vector<float> all;
        for (size_t total = 0; total < max_frames; total += chunk) {
            auto v = render(chunk);
            all.insert(all.end(), v.begin(), v.end());
            settle();
            if (count(Type::PlaybackFinished)) break;
        }
        return all;
    }
};

EngineTrack trk(uint64_t id, const std::string& path, double start = 0, double end = 0) {
    EngineTrack t;
    t.id = id;
    t.path = path;
    t.start = start;
    t.end = end;
    return t;
}

}  // namespace

TEST(play_to_end_emits_events_in_order) {
    std::string a = index_file("a.wav", kRate / 2);
    Harness h;
    CHECK(h.init());
    CHECK_EQ(h.eng.output_sample_rate(), kRate);
    CHECK(h.eng.state() == PlayState::Stopped);
    h.eng.play(trk(7, a));
    CHECK(h.eng.state() == PlayState::Playing);
    auto out = h.render_to_end();
    long last = -2, audible = 0;
    for (size_t k = 0; k < out.size() / 2; ++k) {
        long i = idx(out, k);
        if (i >= 0) {
            ++audible;
            if (last >= 0) CHECK_EQ(i, last + 1);
            last = i;
        }
    }
    CHECK_EQ(audible, long(kRate / 2));
    CHECK_EQ(last, long(kRate / 2 - 1));
    auto ev = h.snapshot();
    CHECK(ev.size() >= 4);
    if (ev.size() >= 4) {
        CHECK(ev[0].type == Type::StateChanged);
        CHECK(ev[1].type == Type::TrackStarted && ev[1].id == 7);
        CHECK(ev[ev.size() - 2].type == Type::StateChanged);
        CHECK(ev.back().type == Type::PlaybackFinished);
    }
    CHECK(h.eng.state() == PlayState::Stopped);
    CHECK_EQ(h.eng.current_id(), uint64_t(0));
    CHECK_EQ(h.eng.position(), 0.0);
    h.settle();
    size_t got = 1;
    h.render(256, &got);
    CHECK_EQ(got, size_t(0));  // virtual device stopped after the fade
}

TEST(gapless_is_sample_exact_and_track_started_fires_when_audible) {
    const uint32_t na = 24000, nb = 30000;
    std::string a = index_file("ga.wav", na, 0);
    std::string b = index_file("gb.wav", nb, na);  // continues the index ramp
    Harness h;
    CHECK(h.init());
    h.enqueue(trk(1, a));
    h.enqueue(trk(2, b));
    h.eng.play(trk(1, a));
    std::vector<float> all;
    size_t rendered = 0;
    bool started_early = false;
    while (rendered + 1000 <= na) {
        auto v = h.render(1000);
        all.insert(all.end(), v.begin(), v.end());
        rendered += 1000;
        h.settle();
        // B has long been decoded into the ring, but is not audible yet.
        started_early = started_early || h.count(Type::TrackStarted, 2) > 0;
    }
    CHECK(!started_early);
    CHECK_EQ(h.eng.current_id(), uint64_t(1));
    CHECK_NEAR(h.eng.duration(), 0.5, 1e-9);
    auto v = h.render(1000);  // crosses the boundary at frame 24000
    all.insert(all.end(), v.begin(), v.end());
    rendered += 1000;
    h.settle();
    CHECK_EQ(h.count(Type::TrackStarted, 2), 1);
    CHECK_EQ(h.eng.current_id(), uint64_t(2));
    CHECK_NEAR(h.eng.position(), double(rendered - na) / kRate, 1e-9);
    CHECK_NEAR(h.eng.duration(), double(nb) / kRate, 1e-9);
    auto rest = h.render_to_end();
    all.insert(all.end(), rest.begin(), rest.end());
    // Every source frame of A then B exactly once, no gap, no duplicate.
    long expect = 0, gaps = 0;
    for (size_t k = 0; k < all.size() / 2; ++k) {
        long i = idx(all, k);
        if (i < 0) {
            if (expect > 0 && expect < long(na + nb)) ++gaps;
            continue;
        }
        if (i != expect) {
            CHECK_EQ(i, expect);
            break;
        }
        ++expect;
    }
    CHECK_EQ(expect, long(na + nb));
    CHECK_EQ(gaps, 0);
    // Away from the initial fade-in, output equals input bit for bit.
    CHECK_EQ(all[2 * 30000], float(30001 / kScale));
    CHECK_EQ(all[2 * 30000 + 1], 1.0f);
    std::lock_guard<std::mutex> lock(h.m);
    CHECK(h.next_calls.size() >= 2 && h.next_calls[0] == 1 && h.next_calls[1] == 2);
}

TEST(cue_ranges_play_exact_frames_and_continue_gaplessly) {
    std::string f = index_file("cue.wav", kRate);  // 1 s
    Harness h;
    CHECK(h.init());
    h.enqueue(trk(10, f, 0.25, 0.5));
    h.enqueue(trk(11, f, 0.5, 0.75));
    h.eng.play(trk(10, f, 0.25, 0.5));
    h.settle();
    CHECK_NEAR(h.eng.duration(), 0.25, 1e-9);
    StreamInfo si = h.eng.stream_info();
    CHECK_EQ(si.codec, std::string("WAV"));
    CHECK_EQ(si.sample_rate, kRate);
    CHECK_EQ(si.channels, 2u);
    auto all = h.render_to_end(1000);
    long first = -1, last = -1, n = 0;
    for (size_t k = 0; k < all.size() / 2; ++k) {
        long i = idx(all, k);
        if (i < 0) continue;
        if (first < 0) first = i;
        else CHECK_EQ(i, last + 1);
        last = i;
        ++n;
    }
    CHECK_EQ(first, 12000L);
    CHECK_EQ(last, 35999L);
    CHECK_EQ(n, 24000L);
    CHECK_EQ(h.count(Type::TrackStarted, 10), 1);
    CHECK_EQ(h.count(Type::TrackStarted, 11), 1);
}

TEST(seek_is_sample_accurate_and_position_follows) {
    std::string f = index_file("seek.wav", 2 * kRate);
    Harness h;
    CHECK(h.init());
    h.eng.play(trk(1, f));
    h.render(4800);
    CHECK_NEAR(h.eng.position(), 0.1, 1e-9);
    h.eng.seek(1.234);
    CHECK_NEAR(h.eng.position(), 1.234, 1e-9);  // shown immediately
    auto v = h.render(4800);
    // Old audio fades out (still frames < 4800 + 480ish), then the new
    // audio starts at exactly round(1.234 * 48000).
    long first_new = -1;
    size_t at = 0;
    for (size_t k = 0; k < 4800; ++k) {
        long i = idx(v, k);
        if (i >= 50000) {
            first_new = i;
            at = k;
            break;
        }
        if (i >= 0) CHECK(i < 4800 + 600);
    }
    CHECK_EQ(first_new, 59232L);
    for (size_t k = at; k < 4800; ++k) CHECK_EQ(idx(v, k), long(59232 + (k - at)));
    double expect = 1.234 + double(4800 - at) / kRate;
    CHECK_NEAR(h.eng.position(), expect, 1e-3);
    CHECK_NEAR(h.eng.position(), expect, 1e-6);
    CHECK_EQ(h.count(Type::TrackStarted, 1), 1);  // a seek is not a new track
}

TEST(seek_past_end_continues_with_next_track) {
    std::string a = index_file("spa.wav", kRate / 2);
    std::string b = index_file("spb.wav", kRate / 2, 100000);
    Harness h;
    CHECK(h.init());
    h.enqueue(trk(1, a));
    h.enqueue(trk(2, b));
    h.eng.play(trk(1, a));
    h.render(2000);
    h.eng.seek(30.0);
    auto v = h.render(4000);
    h.settle();
    CHECK_EQ(h.count(Type::TrackStarted, 2), 1);
    CHECK_EQ(h.eng.current_id(), uint64_t(2));
    long first_b = -1;
    for (size_t k = 0; k < 4000; ++k) {
        long i = idx(v, k);
        if (i >= 100000) {
            first_b = i;
            break;
        }
    }
    CHECK_EQ(first_b, 100000L);
}

TEST(seek_during_gapless_transition_stays_in_audible_track) {
    const uint32_t na = 12000;
    std::string a = index_file("sga.wav", na);
    std::string b = index_file("sgb.wav", 24000, 200000);
    Harness h;
    CHECK(h.init());
    h.enqueue(trk(1, a));
    h.enqueue(trk(2, b));
    h.eng.play(trk(1, a));
    h.render(na - 1200);  // A still audible, B already decoded behind it
    h.settle();
    CHECK_EQ(h.eng.current_id(), uint64_t(1));
    h.eng.seek(0.1);
    auto v = h.render(2400);
    long first_new = -1;
    for (size_t k = 0; k < 2400; ++k) {
        long i = idx(v, k);
        if (i >= 0 && i < 10000 && i >= 4800) {
            first_new = i;
            break;
        }
    }
    CHECK_EQ(first_new, 4800L);  // back in A at 0.1 s, not in B
    h.settle();
    CHECK_EQ(h.eng.current_id(), uint64_t(1));
    CHECK_EQ(h.count(Type::TrackStarted, 2), 0);
    auto rest = h.render_to_end(1000);
    CHECK_EQ(h.count(Type::TrackStarted, 2), 1);  // asked again after A's new end
}

TEST(pause_and_resume_fade_stop_the_device_and_lose_nothing) {
    std::string f = index_file("pause.wav", kRate);
    Harness h;
    CHECK(h.init());
    h.eng.play(trk(1, f));
    auto v1 = h.render(4800);
    long last_before = idx(v1, 4799);
    CHECK_EQ(last_before, 4799L);
    h.eng.pause();
    CHECK(h.eng.state() == PlayState::Paused);
    size_t got = 0;
    auto v2 = h.render(2400, &got);
    CHECK_EQ(got, size_t(2400));
    // ~10 ms fade (gain = R channel) then exact silence.
    CHECK(v2[1] > 0.9f);
    int fade_frames = 0;
    for (size_t k = 0; k < 2400; ++k) {
        if (v2[2 * k + 1] > 0.0f) {
            ++fade_frames;
            if (k > 0) CHECK(v2[2 * k + 1] <= v2[2 * k - 1]);
        }
    }
    CHECK(fade_frames >= 470 && fade_frames <= 490);
    for (size_t k = 600; k < 2400; ++k) CHECK(v2[2 * k] == 0.0f && v2[2 * k + 1] == 0.0f);
    long last_faded = idx(v2, size_t(fade_frames - 1));
    h.settle();
    h.render(1000, &got);
    CHECK_EQ(got, size_t(0));  // device stopped while paused
    CHECK_EQ(h.count(Type::StateChanged), 2);
    double pos_paused = h.eng.position();
    CHECK_NEAR(pos_paused, double(last_faded + 1) / kRate, 1e-9);
    h.eng.resume();
    CHECK(h.eng.state() == PlayState::Playing);
    auto v3 = h.render(2400, &got);
    CHECK_EQ(got, size_t(2400));
    CHECK(v3[1] < 0.01f);  // fades in
    CHECK_EQ(v3[2 * 1000 + 1], 1.0f);
    CHECK_EQ(idx(v3, 0), last_faded + 1);  // continues exactly where the fade ended
    for (size_t k = 1; k < 2400; ++k) CHECK_EQ(idx(v3, k), idx(v3, k - 1) + 1);
    CHECK_EQ(h.count(Type::StateChanged), 3);
}

TEST(stop_silences_and_resets) {
    std::string f = index_file("stop.wav", kRate);
    Harness h;
    CHECK(h.init());
    h.eng.play(trk(1, f));
    h.render(2000);
    h.eng.stop();
    CHECK(h.eng.state() == PlayState::Stopped);
    CHECK_EQ(h.eng.current_id(), uint64_t(0));
    auto v = h.render(2000);
    for (size_t k = 600; k < 2000; ++k) CHECK(v[2 * k] == 0.0f && v[2 * k + 1] == 0.0f);
    h.settle();
    size_t got = 1;
    h.render(100, &got);
    CHECK_EQ(got, size_t(0));
    CHECK_EQ(h.count(Type::PlaybackFinished), 0);
    // Stop -> play again works from the start.
    h.eng.play(trk(2, f), 0.5);
    auto w = h.render(2000);
    CHECK_EQ(idx(w, 1000), 24000L + 1000);
    h.settle();
    CHECK_EQ(h.count(Type::TrackStarted, 2), 1);
    CHECK_NEAR(h.eng.position(), 0.5 + 2000.0 / kRate, 1e-9);
}

TEST(rapid_play_calls_only_start_the_last_track) {
    std::string a = index_file("ra.wav", kRate, 0);
    std::string b = index_file("rb.wav", kRate, 300000);
    Harness h;
    CHECK(h.init());
    h.eng.play(trk(1, a));
    h.eng.play(trk(2, b));
    h.eng.seek(0.25);  // folded into the pending play of B
    auto v = h.render(4800);
    h.settle();
    CHECK_EQ(h.count(Type::TrackStarted, 1), 0);
    CHECK_EQ(h.count(Type::TrackStarted, 2), 1);
    CHECK_EQ(idx(v, 1000), 300000L + 12000 + 1000);
    // Switching while playing: old track fades, new one starts.
    h.eng.play(trk(3, a));
    auto w = h.render(4800);
    h.settle();
    CHECK_EQ(h.count(Type::TrackStarted, 3), 1);
    CHECK_EQ(idx(w, 4000) >= 0 && idx(w, 4000) < 4800, true);
}

TEST(seek_right_after_play_targets_the_new_track) {
    std::string a = index_file("sra.wav", kRate, 0);
    std::string b = index_file("srb.wav", kRate, 400000);
    Harness h;
    CHECK(h.init());
    h.eng.play(trk(1, a));
    h.render(2400);
    // The seek races with the decode thread picking up play(); whatever the
    // interleaving, it must apply to the new track.
    for (int round = 0; round < 40; ++round) {
        uint64_t id = 100 + uint64_t(round);
        bool to_b = round % 2 == 0;
        uint32_t base = to_b ? 400000 : 0;
        h.eng.play(trk(id, to_b ? b : a));
        if (round % 3 == 1) std::this_thread::sleep_for(std::chrono::microseconds(50 * round));
        double target = 0.1 + 0.01 * round;
        h.eng.seek(target);
        auto v = h.render(2400);
        long want = long(base) + std::lround(target * kRate);
        long found = -1;
        for (size_t k = 0; k < 2400 && found < 0; ++k) {
            long i = idx(v, k);
            if (i >= long(base) && i < long(base) + long(kRate)) found = i;
        }
        CHECK_EQ(found, want);
        h.settle();
        CHECK_EQ(h.count(Type::TrackStarted, id), 1);
        CHECK_EQ(h.eng.current_id(), id);
    }
}

TEST(random_api_calls_from_another_thread_are_safe) {
    std::string a = index_file("fa.wav", kRate / 4, 0);
    std::string b = index_file("fb.wav", kRate / 4, 500000);
    std::string bad = tmp("fbad.ogg");
    {
        std::ofstream o(paths::to_path(bad), std::ios::binary);
        o << "garbage";
    }
    Harness h;
    CHECK(h.init());
    h.enqueue(trk(1, a));
    h.enqueue(trk(2, bad));
    h.enqueue(trk(3, b));
    std::atomic<bool> done{false};
    std::thread ctl([&] {
        uint32_t x = 12345;
        auto rnd = [&] { return x = x * 1664525u + 1013904223u, x >> 8; };
        for (int i = 0; i < 400; ++i) {
            switch (rnd() % 9) {
                case 0: h.eng.play(trk(1 + rnd() % 3, rnd() % 2 ? a : b), (rnd() % 100) / 400.0); break;
                case 1: h.eng.seek((rnd() % 400) / 1000.0); break;
                case 2: h.eng.pause(); break;
                case 3: h.eng.resume(); break;
                case 4: h.eng.toggle_pause(); break;
                case 5: if (rnd() % 4 == 0) h.eng.stop(); break;
                case 6: h.eng.set_volume((rnd() % 101) / 100.0f); break;
                case 7: h.eng.set_balance((float(rnd() % 201) - 100.0f) / 100.0f); break;
                default: {
                    (void)h.eng.position();
                    (void)h.eng.duration();
                    (void)h.eng.stream_info();
                    (void)h.eng.current_id();
                    float vis[64];
                    (void)h.eng.visual_samples(vis, 64);
                }
            }
            if (rnd() % 8 == 0) std::this_thread::sleep_for(std::chrono::microseconds(200));
        }
        done = true;
    });
    std::vector<float> buf(512 * 2);
    while (!done) {
        h.eng.render_offline(buf.data(), 512);
        for (float f : buf) {
            if (!(std::fabs(f) <= 1.0f)) {
                CHECK(std::fabs(f) <= 1.0f);
                break;
            }
        }
    }
    ctl.join();
    double p = h.eng.position();
    CHECK(p >= 0.0 && p <= 0.25 + 1e-9);
    // Still fully functional afterwards.
    h.eng.set_volume(1.0f);
    h.eng.set_balance(0.0f);
    h.eng.stop();
    h.render(2400);  // stop fade
    h.eng.play(trk(9, b));
    auto v = h.render(2400);
    // (A gain ramp may still run for 20 ms if the device was stopped while
    // volume/balance changed: compare after it.)
    CHECK_EQ(idx(v, 1000), 501000L);
    CHECK_EQ(idx(v, 2000), 502000L);
    h.settle();
    CHECK_EQ(h.eng.current_id(), uint64_t(9));
}

TEST(volume_ramps_linearly_and_mute_balance_work) {
    std::string f = const_file("const.wav", kRate, 0.5f);
    Harness h;
    CHECK(h.init());
    h.eng.play(trk(1, f));
    auto v0 = h.render(2400);
    CHECK_EQ(v0[2 * 2000], 0.5f);
    h.eng.set_volume(0.5f);  // gain 0.125
    CHECK_EQ(h.eng.volume(), 0.5f);
    auto v = h.render(2400);
    const int ramp = int(kRate * 20 / 1000);
    for (int k : {0, 100, 480, 900}) {
        double g = 1.0 + (0.125 - 1.0) * double(k + 1) / ramp;
        CHECK_NEAR(v[2 * k], 0.5 * g, 1e-4);
        CHECK_NEAR(v[2 * k + 1], 0.5 * g, 1e-4);
    }
    CHECK_NEAR(v[2 * 1500], 0.0625, 1e-7);
    h.eng.set_muted(true);
    CHECK(h.eng.muted());
    auto m = h.render(2400);
    CHECK(m[0] > 0.0f);  // ramps, no click
    CHECK_EQ(m[2 * 2000], 0.0f);
    h.eng.set_muted(false);
    h.eng.set_volume(1.0f);
    h.eng.set_balance(1.0f);
    auto b = h.render(2400);
    CHECK_NEAR(b[2 * 2000], 0.0, 1e-6);
    CHECK_NEAR(b[2 * 2000 + 1], 0.5, 1e-6);
    h.eng.set_balance(-0.5f);
    auto c = h.render(2400);
    CHECK_NEAR(c[2 * 2000], 0.5, 1e-6);
    CHECK_NEAR(c[2 * 2000 + 1], 0.5 * 1.41421356 * std::sin(0.25 * M_PI / 2), 1e-5);
}

TEST(eq_is_applied_in_the_output_path) {
    std::string f = sine_file("sine1k.wav", kRate, 2, 1000.0, 1.0, 0.5f);
    Harness h;
    CHECK(h.init());
    h.eng.play(trk(1, f));
    auto rms = [](const std::vector<float>& v) {
        double s = 0;
        for (size_t i = 0; i < v.size(); i += 2) s += double(v[i]) * v[i];
        return std::sqrt(s / double(v.size() / 2));
    };
    h.render(2400);
    double flat = rms(h.render(9600));
    CHECK_NEAR(flat, 0.5 / std::sqrt(2.0), 0.01);
    dsp::EqSettings eq;
    eq.enabled = true;
    eq.gains_db[5] = -12.0f;  // 1 kHz band
    h.eng.set_eq(eq);
    h.render(9600);  // let the filters settle
    double cut = rms(h.render(9600));
    CHECK(cut / flat < 0.35);
    CHECK(cut / flat > 0.15);
    // Visual tap: newest mono samples, post-EQ.
    std::vector<float> vis(1024);
    CHECK_EQ(h.eng.visual_samples(vis.data(), vis.size()), kRate);
    double vr = 0;
    for (float x : vis) vr += double(x) * x;
    vr = std::sqrt(vr / vis.size());
    CHECK_NEAR(vr, cut, 0.03);
}

TEST(corrupt_and_missing_files_are_skipped) {
    std::string bad = tmp("corrupt.mp3");
    {
        std::ofstream o(paths::to_path(bad), std::ios::binary);
        o << "this is definitely not an audio file, just some text\n";
    }
    std::string good = index_file("good.wav", 4800);
    Harness h;
    CHECK(h.init());
    h.enqueue(trk(1, bad));
    h.enqueue(trk(2, tmp("missing.flac")));
    h.enqueue(trk(3, good));
    h.eng.play(trk(1, bad));
    auto out = h.render_to_end(1000);
    CHECK_EQ(h.count(Type::TrackFailed, 1), 1);
    CHECK_EQ(h.count(Type::TrackFailed, 2), 1);
    CHECK_EQ(h.count(Type::TrackStarted, 3), 1);
    CHECK_EQ(h.count(Type::TrackStarted, 1), 0);
    CHECK_EQ(h.count(Type::PlaybackFinished), 1);
    long n = 0;
    for (size_t k = 0; k < out.size() / 2; ++k) n += idx(out, k) >= 0;
    CHECK_EQ(n, 4800L);
    auto ev = h.snapshot();
    for (const auto& e : ev) {
        if (e.type == Type::TrackFailed) CHECK(!e.message.empty());
    }
}

TEST(stops_after_25_consecutive_failures) {
    Harness h;
    CHECK(h.init());
    h.repeat_last = true;
    h.enqueue(trk(5, tmp("nope.wav")));
    h.eng.play(trk(5, tmp("nope.wav")));
    h.render_to_end(1000, 10 * kRate);
    CHECK_EQ(h.count(Type::TrackFailed), 25);
    CHECK_EQ(h.count(Type::PlaybackFinished), 1);
    CHECK(h.eng.state() == PlayState::Stopped);
}

TEST(resamples_44k1_mono_to_48k_stereo) {
    std::string f = sine_file("mono441.wav", 44100, 1, 1000.0, 1.0, 0.5f);
    Harness h;
    CHECK(h.init());
    h.eng.play(trk(1, f));
    h.settle();
    StreamInfo si = h.eng.stream_info();
    CHECK_EQ(si.sample_rate, 44100u);
    CHECK_EQ(si.channels, 1u);
    auto out = h.render_to_end(4800);
    size_t first = 0, last = 0, n = out.size() / 2;
    bool any = false;
    for (size_t k = 0; k < n; ++k) {
        if (std::fabs(out[2 * k]) > 1e-6f) {
            if (!any) first = k;
            any = true;
            last = k;
        }
        CHECK_EQ(out[2 * k], out[2 * k + 1]);  // mono -> both channels
    }
    CHECK(any);
    CHECK_NEAR(double(last - first + 1), 48000.0, 60.0);
    // Frequency preserved: count rising zero crossings over 0.5 s.
    int crossings = 0;
    for (size_t k = first + 4800; k < first + 4800 + 24000; ++k) {
        crossings += out[2 * (k - 1)] < 0.0f && out[2 * k] >= 0.0f;
    }
    CHECK(crossings >= 499 && crossings <= 501);
    double peak = 0;
    for (size_t k = first + 4800; k < first + 28800; ++k) peak = std::max(peak, double(std::fabs(out[2 * k])));
    CHECK_NEAR(peak, 0.5, 0.01);
}

TEST(mono_at_device_rate_is_duplicated_exactly) {
    std::vector<float> d(4800);
    for (size_t i = 0; i < d.size(); ++i) d[i] = float(double(i + 1) / kScale);
    std::string f = tmp("mono48.wav");
    write_wav(f, kRate, 1, d);
    Harness h;
    CHECK(h.init());
    h.eng.play(trk(1, f));
    auto v = h.render(4800);
    CHECK_EQ(v[2 * 3000], d[3000]);
    CHECK_EQ(v[2 * 3000 + 1], d[3000]);
}

TEST(seek_while_paused_applies_on_resume) {
    std::string f = index_file("sp.wav", 2 * kRate);
    Harness h;
    CHECK(h.init());
    h.eng.play(trk(1, f));
    h.render(4800);
    h.eng.pause();
    h.render(2400);
    h.settle();
    h.eng.seek(1.5);
    CHECK_NEAR(h.eng.position(), 1.5, 1e-9);
    h.settle();
    CHECK_NEAR(h.eng.position(), 1.5, 1e-9);
    CHECK(h.eng.state() == PlayState::Paused);
    h.eng.resume();
    auto v = h.render(2400);
    CHECK_EQ(idx(v, 0), 72000L);
    CHECK_EQ(idx(v, 2399), 72000L + 2399);
    CHECK_NEAR(h.eng.position(), 1.5 + 0.05, 1e-9);
}

TEST(engine_shutdown_while_playing_and_reinit) {
    std::string f = index_file("sd.wav", kRate);
    {
        Harness h;
        CHECK(h.init());
        h.eng.play(trk(1, f));
        h.render(1000);
        h.eng.play(trk(2, f));  // destroyed with a command in flight
    }
    Harness h;
    CHECK(h.init());
    h.eng.shutdown();
    h.eng.shutdown();  // idempotent
    h.eng.play(trk(1, f));  // ignored after shutdown
    CHECK(h.eng.state() == PlayState::Stopped);
}

TEST(realtime_null_backend_plays_and_finishes) {
    std::string a = index_file("rt_a.wav", kRate / 2);
    std::string b = index_file("rt_b.wav", kRate / 2, 30000);
    Harness h;
    if (!h.init(false, 0, true)) {
        CHECK(false);
        return;
    }
    h.enqueue(trk(1, a));
    h.enqueue(trk(2, b));
    h.eng.play(trk(1, a));
    auto t0 = std::chrono::steady_clock::now();
    double mid = -1;
    uint32_t vis_rate = 0;
    while (std::chrono::steady_clock::now() - t0 < std::chrono::seconds(4)) {
        std::this_thread::sleep_for(std::chrono::milliseconds(20));
        if (mid < 0 && h.count(Type::TrackStarted, 2) == 1) {
            mid = h.eng.position();
            float vis[256];
            vis_rate = h.eng.visual_samples(vis, 256);
        }
        if (h.count(Type::PlaybackFinished)) break;
    }
    double secs = std::chrono::duration<double>(std::chrono::steady_clock::now() - t0).count();
    CHECK_EQ(h.count(Type::TrackStarted, 1), 1);
    CHECK_EQ(h.count(Type::TrackStarted, 2), 1);
    CHECK_EQ(h.count(Type::PlaybackFinished), 1);
    CHECK(secs > 0.9 && secs < 2.5);
    CHECK(mid >= 0.0 && mid < 0.3);
    CHECK(vis_rate > 0);
    CHECK(h.eng.state() == PlayState::Stopped);
    // Devices: the null backend exposes one.
    auto devs = h.eng.list_devices();
    CHECK(!devs.empty());
    if (!devs.empty()) {
        CHECK(!devs[0].key.empty());
        CHECK(h.eng.set_device(devs[0].key));
        CHECK(h.eng.set_device(""));
    }
    CHECK(!h.eng.set_device("no-such-device"));
}

TEST(callbacks_may_call_back_into_the_engine) {
    std::string a = index_file("cb_a.wav", 4800);
    std::string b = index_file("cb_b.wav", 4800, 10000);
    AudioEngine eng;
    std::atomic<int> started{0}, finished{0};
    std::atomic<double> dur{0};
    AudioEngine::Callbacks cb;
    cb.next_track = [&](uint64_t finished_id, EngineTrack& next) {
        (void)eng.position();  // re-entrant queries must not deadlock
        (void)eng.state();
        if (finished_id != 1) return false;
        next = trk(2, b);
        return true;
    };
    cb.on_event = [&](const EngineEvent& e) {
        if (e.type == Type::TrackStarted) {
            ++started;
            dur = eng.duration();
            (void)eng.stream_info();
            (void)eng.current_id();
        }
        if (e.type == Type::PlaybackFinished) {
            ++finished;
            eng.shutdown();  // from the decode thread: must not self-join
        }
    };
    AudioEngine::Options o;
    o.offline = true;
    o.sample_rate = kRate;
    CHECK(eng.init(cb, o));
    eng.play(trk(1, a));
    std::vector<float> buf(2 * 2400);
    for (int i = 0; i < 20 && finished == 0; ++i) {
        eng.render_offline(buf.data(), 2400);
        eng.render_offline(nullptr, 0);
    }
    CHECK_EQ(started.load(), 2);
    CHECK_EQ(finished.load(), 1);
    CHECK_NEAR(dur.load(), 0.1, 1e-9);
    eng.shutdown();  // joins the thread that asked itself to quit
}

TEST(non_finite_and_absurd_inputs_are_harmless) {
    std::string f = index_file("nf.wav", kRate);
    Harness h;
    CHECK(h.init());
    h.eng.play(trk(1, f), std::nan(""));
    auto v = h.render(2400);
    CHECK_EQ(idx(v, 1000), 1000L);
    h.eng.seek(std::nan(""));
    h.eng.seek(-5.0);
    auto w = h.render(2400);
    CHECK(idx(w, 2000) >= 0 && idx(w, 2000) < 2400);  // seek(-5) -> 0
    h.eng.set_volume(std::nanf(""));
    h.eng.set_balance(std::nanf(""));
    h.eng.set_volume(7.0f);
    CHECK_EQ(h.eng.volume(), 1.0f);
    h.eng.seek(HUGE_VAL);  // past the end -> finished (no next track)
    h.render_to_end(2400);
    CHECK_EQ(h.count(Type::PlaybackFinished), 1);
    EngineTrack bad = trk(2, f, -1.0, std::nan(""));
    h.eng.play(bad, 1e300);  // offset beyond the end: nothing to play
    h.render_to_end(2400);
    CHECK_EQ(h.count(Type::PlaybackFinished), 2);
}

TEST(mp3_through_the_engine_is_gapless_and_resampled) {
    if (std::system("ffmpeg -version >/dev/null 2>&1") != 0) {
        std::printf("    (skipped: ffmpeg unavailable)\n");
        return;
    }
    std::string src = sine_file("mp3src.wav", 44100, 2, 1000.0, 0.5, 0.5f);
    std::string mp3 = tmp("e.mp3");
    std::string cmd = "ffmpeg -nostdin -loglevel error -y -i '" + src + "' -c:a libmp3lame -b:a 192k '" + mp3 + "'";
    CHECK(std::system(cmd.c_str()) == 0);
    Harness h;
    CHECK(h.init());
    h.enqueue(trk(1, mp3));
    h.enqueue(trk(2, mp3));
    h.eng.play(trk(1, mp3));
    h.settle();
    StreamInfo si = h.eng.stream_info();
    CHECK_EQ(si.codec, std::string("MP3"));
    CHECK_NEAR(si.duration, 0.5, 1e-9);
    auto out = h.render_to_end(4800);
    size_t first = 0, last = 0;
    bool any = false;
    for (size_t k = 0; k < out.size() / 2; ++k) {
        if (std::fabs(out[2 * k]) > 1e-3f) {
            if (!any) first = k;
            any = true;
            last = k;
        }
    }
    // Two 0.5 s tracks back to back = 1 s at 48 kHz, no gap in between.
    CHECK_NEAR(double(last - first + 1), 48000.0, 60.0);
    size_t quiet_run = 0, max_quiet = 0;
    for (size_t k = first; k <= last; ++k) {
        quiet_run = std::fabs(out[2 * k]) < 1e-3f ? quiet_run + 1 : 0;
        max_quiet = std::max(max_quiet, quiet_run);
    }
    CHECK(max_quiet < 4);  // a 1 kHz sine at 48 kHz never stays near 0 longer
    CHECK_EQ(h.count(Type::TrackStarted, 2), 1);
}

// Last test: remove the temporary tree.
TEST(zz_cleanup) {
    std::error_code ec;
    fs::remove_all(paths::to_path(tmp_root()), ec);
}

TEST_MAIN()
