#include "dsp.h"
#include "test.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <complex>
#include <cstdint>
#include <cstring>
#include <set>
#include <string>
#include <thread>
#include <vector>

using namespace wp::dsp;

namespace {

constexpr double kPi = 3.14159265358979323846;

struct Rng {  // deterministic xorshift
    uint64_t s = 0x9E3779B97F4A7C15ull;
    uint64_t next() { s ^= s << 13; s ^= s >> 7; s ^= s << 17; return s; }
    float uniform() { return static_cast<float>((next() >> 40) * (1.0 / 16777216.0)) * 2.0f - 1.0f; }  // [-1, 1)
};

std::vector<float> sine(double freq, uint32_t rate, size_t n, float amp, double phase = 0.0) {
    std::vector<float> v(n);
    for (size_t i = 0; i < n; ++i)
        v[i] = static_cast<float>(amp * std::sin(2.0 * kPi * freq * static_cast<double>(i) / rate + phase));
    return v;
}

void process_blocks(Equalizer& eq, float* data, size_t frames, uint32_t channels, uint32_t block = 512) {
    for (size_t pos = 0; pos < frames; pos += block) {
        const uint32_t n = static_cast<uint32_t>(std::min<size_t>(block, frames - pos));
        eq.process(data + pos * channels, n);
    }
}

double rms(const float* v, size_t n, size_t stride = 1) {
    double s = 0;
    for (size_t i = 0; i < n; ++i) s += double(v[i * stride]) * v[i * stride];
    return std::sqrt(s / static_cast<double>(n));
}

// Steady-state gain (dB) of a mono EQ for a sine of `freq`.
double gain_db(Equalizer& eq, double freq, uint32_t rate, float amp = 0.25f) {
    eq.set_format(rate, 1);
    eq.reset();
    const size_t n = rate;  // 1 s; measure the second half
    std::vector<float> in = sine(freq, rate, n, amp), out = in;
    process_blocks(eq, out.data(), n, 1);
    const size_t skip = n / 2;
    return 20.0 * std::log10(rms(out.data() + skip, n - skip) / rms(in.data() + skip, n - skip));
}

EqSettings eq_with(float preamp, std::initializer_list<std::pair<int, float>> bands) {
    EqSettings s;
    s.enabled = true;
    s.preamp_db = preamp;
    for (auto& b : bands) s.gains_db[b.first] = b.second;
    return s;
}

bool all_finite(const std::vector<float>& v) {
    for (float x : v)
        if (!std::isfinite(x)) return false;
    return true;
}

float peak_abs(const std::vector<float>& v, size_t from = 0) {
    float m = 0;
    for (size_t i = from; i < v.size(); ++i) m = std::max(m, std::fabs(v[i]));
    return m;
}

constexpr int k1k = 5, k62 = 1, k16k = 9;

}  // namespace

// ---------------------------------------------------------------------------
// FFT

static void check_fft_against_dft(size_t n) {
    Rng rng;
    std::vector<float> re(n), im(n);
    for (size_t i = 0; i < n; ++i) { re[i] = rng.uniform(); im[i] = rng.uniform(); }
    std::vector<std::complex<double>> ref(n);
    for (size_t k = 0; k < n; ++k) {
        std::complex<double> acc = 0;
        for (size_t t = 0; t < n; ++t)
            acc += std::complex<double>(re[t], im[t]) *
                   std::polar(1.0, -2.0 * kPi * double((k * t) % n) / double(n));
        ref[k] = acc;
    }
    fft(re.data(), im.data(), n);
    double max_err = 0, max_mag = 0;
    for (size_t k = 0; k < n; ++k) {
        max_err = std::max(max_err, std::abs(std::complex<double>(re[k], im[k]) - ref[k]));
        max_mag = std::max(max_mag, std::abs(ref[k]));
    }
    CHECK(max_err / max_mag < 2e-6);
}

TEST(fft_matches_naive_dft_64) { check_fft_against_dft(64); }
TEST(fft_matches_naive_dft_1024) { check_fft_against_dft(1024); }

TEST(fft_small_and_invalid_sizes) {
    float re[6] = {1, 2, 3, 4, 5, 6}, im[6] = {0, 0, 0, 0, 0, 0};
    fft(re, im, 0);
    fft(re, im, 1);
    fft(re, im, 3);
    fft(re, im, 6);
    CHECK_EQ(re[0], 1.0f);
    CHECK_EQ(re[2], 3.0f);
    CHECK_EQ(im[1], 0.0f);
    fft(nullptr, im, 4);
    fft(re, im, 2);  // [1, 2] → [3, -1]
    CHECK_NEAR(re[0], 3.0, 1e-6);
    CHECK_NEAR(re[1], -1.0, 1e-6);
    // Impulse → flat spectrum.
    float r8[8] = {1, 0, 0, 0, 0, 0, 0, 0}, i8[8] = {};
    fft(r8, i8, 8);
    for (int k = 0; k < 8; ++k) { CHECK_NEAR(r8[k], 1.0, 1e-6); CHECK_NEAR(i8[k], 0.0, 1e-6); }
}

// ---------------------------------------------------------------------------
// Presets / settings

TEST(presets_complete_and_sane) {
    const auto& p = eq_presets();
    CHECK_EQ(p.size(), size_t(15));
    CHECK_EQ(p[0].name, std::string("Flat"));
    CHECK_EQ(p[0].name_zh, std::string("默认"));
    CHECK_EQ(p[7].name_zh, std::string("重低音"));
    CHECK_EQ(p[14].name_zh, std::string("响度"));
    std::set<std::string> names, names_zh;
    for (const auto& e : p) {
        names.insert(e.name);
        names_zh.insert(e.name_zh);
        CHECK(e.preamp_db >= -kEqMaxDb && e.preamp_db <= kEqMaxDb);
        for (float g : e.gains_db) CHECK(g >= -kEqMaxDb && g <= kEqMaxDb);
    }
    CHECK_EQ(names.size(), p.size());
    CHECK_EQ(names_zh.size(), p.size());
    for (float g : p[0].gains_db) CHECK_EQ(g, 0.0f);
    CHECK(p[7].gains_db[0] > 3.0f && p[7].gains_db[9] == 0.0f);  // bass boost
    CHECK(p[8].gains_db[9] > 3.0f && p[8].gains_db[0] == 0.0f);  // treble boost
}

TEST(settings_equality) {
    EqSettings a, b;
    CHECK(a == b);
    b.gains_db[3] = 1.0f;
    CHECK(a != b);
    b = a;
    b.enabled = true;
    CHECK(a != b);
    CHECK_EQ(kEqFrequencies[0], 31.0f);
    CHECK_EQ(kEqFrequencies[5], 1000.0f);
    CHECK_EQ(kEqFrequencies[9], 16000.0f);
}

// ---------------------------------------------------------------------------
// Equalizer

TEST(eq_disabled_or_flat_is_exact_passthrough) {
    Rng rng;
    std::vector<float> in(4096 * 2);
    for (float& x : in) x = rng.uniform() * 1.2f;  // includes > 0.95: must not be soft-clipped
    {
        Equalizer eq;
        eq.set_format(44100, 2);
        std::vector<float> out = in;
        process_blocks(eq, out.data(), 4096, 2);
        CHECK(std::memcmp(out.data(), in.data(), in.size() * sizeof(float)) == 0);
    }
    {
        Equalizer eq;
        eq.set_format(48000, 2);
        EqSettings s = eq_with(6.0f, {{0, 12.0f}, {5, -12.0f}});
        s.enabled = false;
        eq.set_settings(s);
        std::vector<float> out = in;
        process_blocks(eq, out.data(), 4096, 2);
        CHECK(std::memcmp(out.data(), in.data(), in.size() * sizeof(float)) == 0);
    }
    {
        Equalizer eq;
        eq.set_format(48000, 2);
        eq.set_settings(eq_with(0.0f, {}));  // enabled but flat
        std::vector<float> out = in;
        process_blocks(eq, out.data(), 4096, 2);
        CHECK(std::memcmp(out.data(), in.data(), in.size() * sizeof(float)) == 0);
    }
}

TEST(eq_boost_1k_is_local) {
    for (uint32_t rate : {44100u, 48000u}) {
        Equalizer eq;
        // Preamp -12 keeps the cascade peak at 0 dB, so automatic headroom stays out
        // of the way and every reading below is "band gain - 12".
        eq.set_settings(eq_with(-12.0f, {{k1k, 12.0f}}));
        const double g1k = gain_db(eq, 1000, rate) + 12.0;
        const double g62 = gain_db(eq, 62, rate) + 12.0;
        const double g16k = gain_db(eq, 16000, rate) + 12.0;
        CHECK_NEAR(g1k, 12.0, 0.7);
        CHECK(std::fabs(g62) < 1.0);
        CHECK(std::fabs(g16k) < 1.0);
    }
}

TEST(eq_each_band_hits_its_centre) {
    const uint32_t rate = 48000;
    for (int b = 0; b < kEqBands; ++b) {
        Equalizer eq;
        eq.set_settings(eq_with(-12.0f, {{b, 12.0f}}));
        CHECK_NEAR(gain_db(eq, kEqFrequencies[b], rate) + 12.0, 12.0, 0.7);
    }
}

TEST(eq_cut_12db) {
    Equalizer eq;
    eq.set_settings(eq_with(0.0f, {{k1k, -12.0f}}));
    CHECK_NEAR(gain_db(eq, 1000, 44100), -12.0, 0.7);
    CHECK(std::fabs(gain_db(eq, 62, 44100)) < 1.0);
    CHECK(std::fabs(gain_db(eq, 16000, 44100)) < 1.0);
}

TEST(eq_preamp_only) {
    Equalizer eq;
    eq.set_settings(eq_with(-6.0f, {}));
    CHECK_NEAR(gain_db(eq, 440, 44100), -6.0, 0.05);
    CHECK_NEAR(gain_db(eq, 5000, 44100), -6.0, 0.05);
}

TEST(eq_auto_headroom_single_band) {
    Equalizer eq;
    eq.set_settings(eq_with(0.0f, {{k1k, 12.0f}}));
    // Peak boost limited to +1 dB: 1 kHz ≈ +1, far away ≈ 1 - 12 = -11.
    CHECK_NEAR(gain_db(eq, 1000, 44100), 1.0, 0.3);
    CHECK_NEAR(gain_db(eq, 62, 44100), -11.0, 1.0);
}

TEST(eq_auto_headroom_all_bands_full_scale) {
    for (uint32_t rate : {44100u, 48000u, 96000u}) {
        Equalizer eq;
        EqSettings s;
        s.enabled = true;
        s.preamp_db = 12.0f;
        for (float& g : s.gains_db) g = 12.0f;
        eq.set_settings(s);
        eq.set_format(rate, 1);
        for (double f : {20.0, 31.0, 100.0, 700.0, 1000.0, 1400.0, 3000.0, 12000.0, 16000.0}) {
            eq.reset();
            std::vector<float> v = sine(f, rate, rate / 2, 1.0f);
            process_blocks(eq, v.data(), v.size(), 1);
            CHECK(all_finite(v));
            const float pk = peak_abs(v, v.size() / 2);
            CHECK(pk <= 1.0f);
            // Levelled, not silenced (inside the bands' range; ripple between
            // bands is a few dB, the outermost bands only have one neighbour).
            if (f >= 31.0) CHECK(pk > 0.4f);
        }
    }
}

TEST(eq_soft_clip_is_bounded_and_monotonic_near_knee) {
    Equalizer eq;
    eq.set_format(44100, 1);
    eq.set_settings(eq_with(1.0f, {}));  // preamp-only, +1 dB
    std::vector<float> v(2000);
    for (size_t i = 0; i < v.size(); ++i) v[i] = static_cast<float>(i) / 500.0f;  // 0 .. 4
    eq.process(v.data(), static_cast<uint32_t>(v.size()));
    CHECK(all_finite(v));
    for (size_t i = 1; i < v.size(); ++i) {
        CHECK(v[i] >= v[i - 1]);
        CHECK(v[i] < 1.0f);
    }
    float inf[3] = {INFINITY, -INFINITY, 0.5f};
    Equalizer eq2;
    eq2.set_format(44100, 1);
    eq2.set_settings(eq_with(1.0f, {}));
    eq2.process(inf, 3);
    CHECK_EQ(inf[0], 1.0f);
    CHECK_EQ(inf[1], -1.0f);
}

TEST(eq_coefficient_changes_midstream_stay_bounded) {
    Rng rng;
    Equalizer eq;
    eq.set_format(44100, 2);
    const size_t frames = 44100 * 2;
    std::vector<float> v(frames * 2);
    for (size_t i = 0; i < frames; ++i) {
        const float s = 0.5f * static_cast<float>(std::sin(2.0 * kPi * 80.0 * double(i) / 44100.0));
        v[2 * i] = s + 0.2f * rng.uniform();
        v[2 * i + 1] = 0.7f * rng.uniform();
    }
    const auto& presets = eq_presets();
    for (size_t pos = 0, blk = 0; pos < frames; pos += 256, ++blk) {
        EqSettings s;
        s.enabled = (blk % 7) != 3;  // toggles too
        const EqPreset& p = presets[blk % presets.size()];
        s.preamp_db = (blk % 5 == 0) ? 12.0f : p.preamp_db;
        for (int b = 0; b < kEqBands; ++b) s.gains_db[b] = (blk % 3 == 0) ? -p.gains_db[b] * 2 : p.gains_db[b] * 2;
        eq.set_settings(s);
        eq.process(v.data() + pos * 2, static_cast<uint32_t>(std::min<size_t>(256, frames - pos)));
    }
    CHECK(all_finite(v));
    CHECK(peak_abs(v) <= 1.0f);
}

TEST(eq_preamp_change_is_ramped) {
    Equalizer eq;
    eq.set_format(44100, 1);
    eq.set_settings(eq_with(-1.0f, {}));
    std::vector<float> v(44100, 0.5f);  // DC: any gain step would show as a jump
    eq.process(v.data(), 4410);
    eq.set_settings(eq_with(-12.0f, {}));
    eq.process(v.data() + 4410, 44100 - 4410);
    float max_step = 0;
    for (size_t i = 1; i < v.size(); ++i) max_step = std::max(max_step, std::fabs(v[i] - v[i - 1]));
    CHECK(max_step < 0.002f);
    CHECK_NEAR(v.back(), 0.5 * std::pow(10.0, -12.0 / 20.0), 1e-4);
}

TEST(eq_disable_rings_out_then_becomes_noop) {
    Equalizer eq;
    eq.set_format(44100, 2);
    eq.set_settings(eq_with(-6.0f, {{0, 12.0f}, {3, -9.0f}, {7, 6.0f}}));
    Rng rng;
    std::vector<float> v(44100 * 2);
    for (float& x : v) x = 0.4f * rng.uniform();
    eq.process(v.data(), 22050);
    EqSettings off = eq_with(-6.0f, {{0, 12.0f}, {3, -9.0f}, {7, 6.0f}});
    off.enabled = false;
    eq.set_settings(off);
    eq.process(v.data() + 44100, 22050);  // 0.5 s: the residual state has rung out
    CHECK(all_finite(v));
    std::vector<float> after(8192, 0.0f);
    for (float& x : after) x = 0.9f * rng.uniform();
    std::vector<float> ref = after;
    eq.process(after.data(), 4096);
    CHECK(std::memcmp(after.data(), ref.data(), ref.size() * sizeof(float)) == 0);
}

TEST(eq_stereo_channels_independent) {
    const uint32_t rate = 44100;
    const size_t n = 20000;
    std::vector<float> l = sine(1000, rate, n, 0.3f), r = sine(62, rate, n, 0.3f);
    const EqSettings s = eq_with(-3.0f, {{1, 6.0f}, {k1k, -6.0f}, {8, 3.0f}});
    Equalizer st;
    st.set_format(rate, 2);
    st.set_settings(s);
    std::vector<float> inter(n * 2);
    for (size_t i = 0; i < n; ++i) { inter[2 * i] = l[i]; inter[2 * i + 1] = r[i]; }
    process_blocks(st, inter.data(), n, 2, 333);
    Equalizer ml, mr;
    for (Equalizer* e : {&ml, &mr}) { e->set_format(rate, 1); e->set_settings(s); }
    process_blocks(ml, l.data(), n, 1, 333);
    process_blocks(mr, r.data(), n, 1, 333);
    // Same arithmetic per channel; a tolerance only allows for FMA contraction.
    float diff = 0;
    for (size_t i = 0; i < n; ++i)
        diff = std::max({diff, std::fabs(inter[2 * i] - l[i]), std::fabs(inter[2 * i + 1] - r[i])});
    CHECK(diff < 1e-6f);

    // Silence on one channel stays (essentially) silent.
    Equalizer eq;
    eq.set_format(rate, 2);
    eq.set_settings(s);
    std::vector<float> v(n * 2, 0.0f);
    for (size_t i = 0; i < n; ++i) v[2 * i] = 0.8f * static_cast<float>(std::sin(0.05 * double(i)));
    process_blocks(eq, v.data(), n, 2);
    float right = 0;
    for (size_t i = 0; i < n; ++i) right = std::max(right, std::fabs(v[2 * i + 1]));
    CHECK(right < 1e-12f);
}

TEST(eq_bands_above_045_fs_are_bypassed) {
    Equalizer eq;
    eq.set_format(22050, 1);
    eq.set_settings(eq_with(0.0f, {{k16k, 12.0f}}));  // only band is out of range → no-op
    Rng rng;
    std::vector<float> v(4096);
    for (float& x : v) x = rng.uniform();
    std::vector<float> ref = v;
    eq.process(v.data(), 4096);
    CHECK(std::memcmp(v.data(), ref.data(), v.size() * sizeof(float)) == 0);
    // 8 kHz (< 0.45·22050) still works at this rate.
    eq.set_settings(eq_with(-12.0f, {{8, 12.0f}}));
    CHECK_NEAR(gain_db(eq, 8000, 22050) + 12.0, 12.0, 0.7);
}

TEST(eq_invalid_format_is_noop) {
    for (uint32_t ch : {0u, 9u}) {
        Equalizer eq;
        eq.set_format(44100, ch);
        eq.set_settings(eq_with(0.0f, {{k1k, 12.0f}}));
        std::vector<float> v(900, 0.25f), ref = v;
        eq.process(v.data(), 100);
        CHECK(std::memcmp(v.data(), ref.data(), v.size() * sizeof(float)) == 0);
    }
    Equalizer eq;
    eq.set_format(0, 2);
    eq.set_settings(eq_with(0.0f, {{k1k, 12.0f}}));
    std::vector<float> v(200, 0.25f), ref = v;
    eq.process(v.data(), 100);
    eq.process(nullptr, 100);
    eq.process(v.data(), 0);
    CHECK(std::memcmp(v.data(), ref.data(), v.size() * sizeof(float)) == 0);
}

TEST(eq_out_of_range_settings_are_clamped) {
    Equalizer a, b;
    EqSettings s = eq_with(-40.0f, {{k1k, 50.0f}, {2, NAN}});
    a.set_settings(s);
    b.set_settings(eq_with(-12.0f, {{k1k, 12.0f}}));
    std::vector<float> va = sine(1000, 44100, 8192, 0.3f), vb = va;
    a.set_format(44100, 1);
    b.set_format(44100, 1);
    process_blocks(a, va.data(), 8192, 1);
    process_blocks(b, vb.data(), 8192, 1);
    CHECK(all_finite(va));
    CHECK(std::memcmp(va.data(), vb.data(), va.size() * sizeof(float)) == 0);
}

TEST(eq_recovers_from_nan_input) {
    Equalizer eq;
    eq.set_format(44100, 1);
    eq.set_settings(eq_with(-6.0f, {{0, 6.0f}, {k1k, 3.0f}}));
    std::vector<float> v = sine(300, 44100, 4096, 0.3f);
    v[100] = NAN;
    eq.process(v.data(), 2048);
    std::vector<float> w = sine(300, 44100, 4096, 0.3f);
    eq.process(w.data(), 4096);
    CHECK(all_finite(w));
}

static double time_process(Equalizer& eq, std::vector<float>& buf, uint32_t frames, int reps) {
    const auto t0 = std::chrono::steady_clock::now();
    for (int r = 0; r < reps; ++r) eq.process(buf.data(), frames);
    return std::chrono::duration<double>(std::chrono::steady_clock::now() - t0).count();
}

// After the music stops, the recursive filter state rings down through the
// subnormal range (20-100x slower arithmetic on x86) unless the EQ prevents it.
TEST(eq_silence_and_subnormal_input_stay_fast) {
    const uint32_t frames = 1024;
    EqSettings s;
    s.enabled = true;
    for (int b = 0; b < kEqBands; ++b) s.gains_db[b] = (b % 2) ? 6.0f : -6.0f;
    Equalizer normal_eq, quiet_eq;
    for (Equalizer* e : {&normal_eq, &quiet_eq}) { e->set_format(44100, 2); e->set_settings(s); }

    Rng rng;
    std::vector<float> normal(frames * 2), buf(frames * 2);
    for (float& x : normal) x = 0.5f * rng.uniform();
    buf = normal;
    quiet_eq.process(buf.data(), frames);  // music...
    const int blocks = 240;                // ...then ~5.6 s of silence / subnormal noise
    bool finite = true, tiny = true, bounded = true;
    // Blocks are timed alternately so machine load affects both sums alike.
    using clock = std::chrono::steady_clock;
    double t_quiet = 0, t_normal = 0;
    std::vector<float> nbuf(frames * 2);
    for (int blk = 0; blk < blocks; ++blk) {
        for (size_t i = 0; i < buf.size(); ++i)
            buf[i] = (blk % 3 == 2) ? ((i & 1) ? -1e-40f : 3e-39f) * float(1 + i % 7) : 0.0f;
        nbuf = normal;
        auto t = clock::now();
        quiet_eq.process(buf.data(), frames);
        t_quiet += std::chrono::duration<double>(clock::now() - t).count();
        t = clock::now();
        normal_eq.process(nbuf.data(), frames);
        t_normal += std::chrono::duration<double>(clock::now() - t).count();
        for (float x : buf) {
            finite = finite && std::isfinite(x);
            if (blk >= blocks / 2) tiny = tiny && std::fabs(x) < 1e-6f;  // rung out by now
        }
        for (float x : nbuf) { finite = finite && std::isfinite(x); bounded = bounded && std::fabs(x) <= 1.0f; }
    }
    CHECK(finite);
    CHECK(tiny);
    CHECK(bounded);
    std::printf("    silence/subnormal tail: %.1f ns/frame vs music %.1f ns/frame\n",
                t_quiet * 1e9 / (blocks * double(frames)), t_normal * 1e9 / (blocks * double(frames)));
    CHECK(t_quiet < t_normal * 3.0 + 0.002);
}

TEST(eq_concurrent_settings_writers) {
    Equalizer eq;
    eq.set_format(48000, 2);
    std::atomic<bool> stop{false};
    std::vector<std::thread> writers;
    for (int t = 0; t < 2; ++t) {
        writers.emplace_back([&, t] {
            int i = 0;
            while (!stop.load()) {
                const auto& p = eq_presets()[(i + t * 5) % eq_presets().size()];
                EqSettings s;
                s.enabled = true;
                s.preamp_db = p.preamp_db;
                std::copy(std::begin(p.gains_db), std::end(p.gains_db), s.gains_db);
                eq.set_settings(s);
                if (i % 50 == 0) eq.set_format(i % 100 == 0 ? 44100 : 48000, 2);
                ++i;
                std::this_thread::yield();
            }
        });
    }
    Rng rng;
    std::vector<float> v(480 * 2);
    bool finite = true;
    float pk = 0;
    for (int blk = 0; blk < 1500; ++blk) {
        for (float& x : v) x = 0.6f * rng.uniform();
        eq.process(v.data(), 480);
        finite = finite && all_finite(v);
        pk = std::max(pk, peak_abs(v));
    }
    stop = true;
    for (auto& w : writers) w.join();
    CHECK(finite);
    CHECK(pk <= 1.0f);
}

TEST(eq_benchmark) {
    Equalizer eq;
    eq.set_format(44100, 2);
    const EqPreset& rock = eq_presets()[2];
    EqSettings s;
    s.enabled = true;
    std::copy(std::begin(rock.gains_db), std::end(rock.gains_db), s.gains_db);
    eq.set_settings(s);
    Rng rng;
    std::vector<float> buf(1024 * 2);
    for (float& x : buf) x = 0.3f * rng.uniform();
    const int reps = 200;
    const double t = time_process(eq, buf, 1024, reps);
    std::printf("    EQ (10 bands, stereo, 1024-frame blocks): %.2f ns/sample, %.2f ns/frame\n",
                t * 1e9 / (reps * 1024.0 * 2), t * 1e9 / (reps * 1024.0));
    CHECK(all_finite(buf));
}

// ---------------------------------------------------------------------------
// Spectrum analyzer

namespace {
// Index of the bar whose [lo, hi) range contains f (mirrors the analyzer's spacing).
int bar_for(double f, int bars) {
    return static_cast<int>(std::floor(std::log(f / 40.0) / std::log(16000.0 / 40.0) * bars));
}
}  // namespace

TEST(spectrum_sine_peaks_in_its_bar) {
    for (uint32_t rate : {44100u, 48000u}) {
        for (double f : {1000.0, 150.0, 6000.0}) {
            SpectrumAnalyzer sa(20);
            std::vector<float> v = sine(f, rate, 2048, 0.5f, 0.3);
            sa.update(v.data(), v.size(), rate, 1.0f / 30);
            const auto& bars = sa.bars();
            const int expect = bar_for(f, 20);
            const int best = int(std::max_element(bars.begin(), bars.end()) - bars.begin());
            CHECK_EQ(best, expect);
            CHECK(bars[expect] > 0.8f);  // -6 dBFS (+ Hann scalloping) on a -60..0 scale
            CHECK(bars[expect] <= 1.0f);
            for (int i = 0; i < 20; ++i)
                if (std::abs(i - expect) > 2) CHECK(bars[i] < bars[expect] - 0.3f);
            CHECK_EQ(sa.peaks()[expect], bars[expect]);
            CHECK(!sa.idle());
        }
    }
}

TEST(spectrum_full_scale_sine_reads_near_top) {
    SpectrumAnalyzer sa(32);
    // 1 kHz, on a bin centre at N = 4096, 48 kHz? use 46.875 Hz × 21 = 984.375 Hz.
    std::vector<float> v = sine(984.375, 48000, 4096, 1.0f);
    sa.update(v.data(), v.size(), 48000, 0.0f);
    const auto& bars = sa.bars();
    CHECK_NEAR(*std::max_element(bars.begin(), bars.end()), 1.0, 0.01);
}

TEST(spectrum_white_noise_is_flatish) {
    Rng rng;
    SpectrumAnalyzer sa(20);
    std::vector<float> v(2048);
    float lo = 1, hi = 0;
    for (int frame = 0; frame < 40; ++frame) {
        for (float& x : v) x = 0.3f * rng.uniform();
        sa.update(v.data(), v.size(), 44100, 1.0f / 30);
    }
    for (float b : sa.bars()) { lo = std::min(lo, b); hi = std::max(hi, b); }
    std::printf("    white noise bars: min %.3f max %.3f\n", lo, hi);
    CHECK(lo > 0.2f);
    CHECK(hi < 0.75f);
    CHECK(hi - lo < 0.3f);
}

TEST(spectrum_decay_reaches_idle) {
    SpectrumAnalyzer sa(20);
    CHECK(sa.idle());
    std::vector<float> v = sine(440, 44100, 2048, 0.8f);
    sa.update(v.data(), v.size(), 44100, 1.0f / 30);
    CHECK(!sa.idle());
    int frames = 0;
    while (!sa.idle() && frames < 300) { sa.decay(1.0f / 30); ++frames; }
    CHECK(sa.idle());
    CHECK(frames > 10);   // falls visibly, not in one step
    CHECK(frames < 60);   // ≤ 2 s
    for (float b : sa.bars()) CHECK_EQ(b, 0.0f);
    // Silence through update() also decays.
    sa.update(v.data(), v.size(), 44100, 1.0f / 30);
    std::vector<float> zero(2048, 0.0f);
    frames = 0;
    while (!sa.idle() && frames < 300) { sa.update(zero.data(), zero.size(), 44100, 1.0f / 30); ++frames; }
    CHECK(frames < 60);
}

TEST(spectrum_peaks_hold_then_fall) {
    SpectrumAnalyzer sa(20);
    std::vector<float> v = sine(1000, 44100, 2048, 0.5f);
    sa.update(v.data(), v.size(), 44100, 0.0f);
    const int b = bar_for(1000, 20);
    const float top = sa.peaks()[b];
    sa.decay(0.3f);
    CHECK_EQ(sa.peaks()[b], top);   // holding
    CHECK(sa.bars()[b] < top - 0.4f);
    sa.decay(0.2f);                 // 0.5 s: falling
    CHECK(sa.peaks()[b] < top);
    CHECK(sa.peaks()[b] > sa.bars()[b]);
}

TEST(spectrum_frame_rate_independent) {
    std::vector<float> loud = sine(2500, 48000, 2048, 0.7f);
    std::vector<float> quiet = sine(2500, 48000, 2048, 0.01f);
    SpectrumAnalyzer a(24), b(24);
    a.update(loud.data(), loud.size(), 48000, 1.0f / 60);
    b.update(loud.data(), loud.size(), 48000, 1.0f / 60);
    for (int i = 0; i < 30; ++i) {  // 1 s: through hold and into the fall
        a.update(quiet.data(), quiet.size(), 48000, 1.0f / 60);
        a.update(quiet.data(), quiet.size(), 48000, 1.0f / 60);
        b.update(quiet.data(), quiet.size(), 48000, 1.0f / 30);
    }
    for (int i = 0; i < 24; ++i) {
        CHECK_NEAR(a.bars()[i], b.bars()[i], 1e-4);
        CHECK_NEAR(a.peaks()[i], b.peaks()[i], 1e-4);
    }
    for (int i = 0; i < 10; ++i) {
        a.decay(1.0f / 60);
        a.decay(1.0f / 60);
        b.decay(1.0f / 30);
    }
    for (int i = 0; i < 24; ++i) {
        CHECK_NEAR(a.bars()[i], b.bars()[i], 1e-4);
        CHECK_NEAR(a.peaks()[i], b.peaks()[i], 1e-4);
    }
}

TEST(spectrum_odd_inputs) {
    SpectrumAnalyzer sa(20);
    std::vector<float> v = sine(1000, 44100, 300, 0.5f);  // shorter than 512: zero-padded
    sa.update(v.data(), v.size(), 44100, 1.0f / 30);
    CHECK(sa.bars()[bar_for(1000, 20)] > 0.5f);
    std::vector<float> big = sine(1000, 44100, 10000, 0.5f);  // more than 4096: newest 4096
    sa.update(big.data(), big.size(), 44100, 1.0f / 30);
    std::vector<float> bad(2048, NAN);
    sa.update(bad.data(), bad.size(), 44100, NAN);
    sa.update(nullptr, 2048, 44100, 1.0f / 30);
    sa.update(v.data(), v.size(), 0, -1.0f);
    sa.update(big.data(), 1, 44100, 1e9f);
    for (int i = 0; i < 20; ++i) {
        CHECK(sa.bars()[i] >= 0.0f && sa.bars()[i] <= 1.0f);
        CHECK(sa.peaks()[i] >= 0.0f && sa.peaks()[i] <= 1.0f);
    }
    // Low sample rate: bars above Nyquist stay empty.
    SpectrumAnalyzer lo(20);
    std::vector<float> s = sine(2000, 8000, 1024, 0.5f);
    lo.update(s.data(), s.size(), 8000, 0.0f);
    CHECK(lo.bars()[19] == 0.0f);
    CHECK(lo.bars()[bar_for(2000, 20)] > 0.7f);
}

TEST(spectrum_bar_count) {
    SpectrumAnalyzer sa(20);
    CHECK_EQ(sa.bar_count(), 20);
    sa.set_bar_count(64);
    CHECK_EQ(sa.bar_count(), 64);
    CHECK_EQ(sa.peaks().size(), size_t(64));
    std::vector<float> v = sine(1000, 44100, 2048, 0.5f);
    sa.update(v.data(), v.size(), 44100, 0.0f);
    const auto& bars = sa.bars();
    CHECK_EQ(int(std::max_element(bars.begin(), bars.end()) - bars.begin()), bar_for(1000, 64));
    // Low bars (< 1 bin wide at N = 2048) still respond to a 50 Hz tone.
    std::vector<float> bass = sine(50, 44100, 2048, 0.5f);
    sa.update(bass.data(), bass.size(), 44100, 1.0f);
    CHECK(sa.bars()[bar_for(50, 64)] > 0.6f);
    sa.set_bar_count(0);
    CHECK_EQ(sa.bar_count(), 1);
    sa.set_bar_count(100000);
    CHECK_EQ(sa.bar_count(), 256);
}

TEST_MAIN()
