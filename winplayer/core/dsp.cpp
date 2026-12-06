#include "dsp.h"

#include <algorithm>
#include <array>
#include <cmath>
#include <thread>
#include <utility>

namespace wp::dsp {

const float kEqFrequencies[kEqBands] = {31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000};

bool EqSettings::operator==(const EqSettings& o) const {
    if (enabled != o.enabled || preamp_db != o.preamp_db) return false;
    for (int i = 0; i < kEqBands; ++i)
        if (gains_db[i] != o.gains_db[i]) return false;
    return true;
}

const std::vector<EqPreset>& eq_presets() {
    // Gains (dB) at 31 62 125 250 500 1k 2k 4k 8k 16k. Preamps are left at 0:
    // the equalizer's automatic headroom keeps boosted presets from clipping.
    static const std::vector<EqPreset> presets = {
        {"Flat",         "默认",     0, {   0,    0,    0,    0,    0,    0,    0,    0,    0,    0}},
        {"Pop",          "流行",     0, {-1.0,  0.5,  2.0,  3.5,  4.0,  3.0,  1.5,  0.0, -0.5, -1.0}},
        {"Rock",         "摇滚",     0, { 4.5,  3.5,  2.5,  1.0, -1.0, -1.5,  0.5,  2.5,  3.5,  4.0}},
        {"Jazz",         "爵士",     0, { 3.5,  2.5,  1.0,  2.0, -1.0, -1.0,  0.0,  1.5,  2.5,  3.0}},
        {"Classical",    "古典",     0, { 3.0,  2.5,  1.5,  0.5,  0.0, -0.5, -0.5,  1.0,  2.0,  2.5}},
        {"Dance",        "舞曲",     0, { 4.5,  5.5,  4.0,  0.5, -0.5,  1.5,  3.0,  3.5,  2.5,  0.5}},
        {"Electronic",   "电子",     0, { 4.5,  4.0,  1.5,  0.0, -1.5,  1.5,  0.5,  1.5,  4.0,  5.0}},
        {"Bass Boost",   "重低音",   0, { 7.0,  6.0,  4.5,  2.5,  0.5,  0.0,  0.0,  0.0,  0.0,  0.0}},
        {"Treble Boost", "高音增强", 0, { 0.0,  0.0,  0.0,  0.0,  0.0,  1.0,  2.5,  4.0,  5.5,  6.5}},
        {"Vocal",        "人声",     0, {-2.0, -2.5, -1.5,  1.0,  3.0,  4.0,  3.5,  2.0,  0.5, -1.0}},
        {"Soft",         "柔和",     0, { 1.5,  1.5,  1.0,  0.5,  0.0, -0.5, -1.5, -2.5, -3.5, -4.5}},
        {"Live",         "现场",     0, {-2.0,  0.0,  2.0,  3.0,  3.5,  3.5,  3.0,  2.0,  1.5,  1.0}},
        {"Club",         "俱乐部",   0, { 0.0,  1.0,  4.0,  3.5,  3.0,  3.0,  2.0,  0.5,  0.0,  0.0}},
        {"Headphones",   "耳机",     0, { 3.0,  4.5,  2.5, -1.0, -1.0,  0.5,  2.0,  3.5,  4.0,  4.5}},
        {"Loudness",     "响度",     0, { 6.0,  5.0,  3.0,  0.5, -1.0, -1.5, -0.5,  1.0,  3.0,  4.5}},
    };
    return presets;
}

// ---------------------------------------------------------------------------
// Equalizer
// ---------------------------------------------------------------------------

namespace {

constexpr double kPi = 3.14159265358979323846;
constexpr double kBandwidthOct = 1.0;         // Q ≈ 1.41 away from Nyquist
constexpr double kBypassFraction = 0.45;      // bands above 0.45·fs are bypassed
constexpr double kMaxBoostDb = 1.0;           // automatic headroom target
// Keeps the recursive state of active sections away from subnormals (and
// absorbs subnormal input): a DC offset of -360 dBFS passes every peaking
// section at exactly unity gain, so the state settles at a normal value.
constexpr float kAntiDenormal = 1e-18f;
// Residual state of a band that became the identity is dropped once it has
// decayed below this; long before it could reach the subnormal range.
constexpr float kStateFlush = 1e-15f;
constexpr float kStateLimit = 1e15f;          // larger (or NaN/Inf) = corrupt → reset

struct Biquad { double b0, b1, b2, a1, a2; };

Biquad design_peaking(double f, double fs, double gain_db) {
    const double w0 = 2.0 * kPi * f / fs;
    const double cs = std::cos(w0), sn = std::sin(w0);
    // RBJ bandwidth form: Q = 1.41 at low frequencies, pre-warped near Nyquist
    // so the 16 kHz band stays an octave wide at 44.1/48 kHz.
    const double alpha = sn * std::sinh(0.5 * std::log(2.0) * kBandwidthOct * w0 / sn);
    const double A = std::pow(10.0, gain_db / 40.0);
    const double a0 = 1.0 + alpha / A;
    return {(1.0 + alpha * A) / a0, -2.0 * cs / a0, (1.0 - alpha * A) / a0,
            -2.0 * cs / a0, (1.0 - alpha / A) / a0};
}

// |H(e^jw)|² of one section; c1 = cos w, c2 = cos 2w.
double mag2(const Biquad& q, double c1, double c2) {
    const double num = q.b0 * q.b0 + q.b1 * q.b1 + q.b2 * q.b2 +
                       2.0 * q.b1 * (q.b0 + q.b2) * c1 + 2.0 * q.b0 * q.b2 * c2;
    const double den = 1.0 + q.a1 * q.a1 + q.a2 * q.a2 +
                       2.0 * q.a1 * (1.0 + q.a2) * c1 + 2.0 * q.a2 * c2;
    return den > 0.0 ? num / den : 1.0;
}

// Peak gain (dB) of the cascade over the audible range. Overlapping boosts add
// up (all bands +12 dB peaks well above +12), so the response is evaluated
// rather than estimated from the largest slider.
double cascade_peak_db(const Biquad* q, int n, double fs) {
    if (n == 0) return 0.0;
    const double fmin = 20.0, fmax = std::min(20000.0, 0.49 * fs);
    constexpr int kGrid = 192;
    double best = 0.0;
    auto eval = [&](double f) {
        const double w = 2.0 * kPi * f / fs;
        const double c1 = std::cos(w), c2 = std::cos(2.0 * w);
        double m = 1.0;
        for (int i = 0; i < n; ++i) m *= mag2(q[i], c1, c2);
        best = std::max(best, m);
    };
    const double step = std::log(fmax / fmin) / (kGrid - 1);
    for (int i = 0; i < kGrid; ++i) eval(fmin * std::exp(step * i));
    for (float f : kEqFrequencies)
        if (static_cast<double>(f) <= fmax) eval(f);
    return 10.0 * std::log10(best);
}

float sanitize_db(float v) {
    if (std::isnan(v)) return 0.0f;
    return std::clamp(v, -kEqMaxDb, kEqMaxDb);
}

// Smooth limiter: identity up to 0.95, then 1 - 0.0025/(|x| - 0.9), which
// meets the line with slope 1 at 0.95 and approaches ±1 (±1 exactly at ±Inf).
inline float soft_clip(float x) noexcept {
    const float ax = std::fabs(x);
    if (ax <= 0.95f) return x;
    return std::copysign(1.0f - 0.0025f / (ax - 0.9f), x);
}

// One section in the refactored TDF-II form used by the kernel:
//   y   = b0·x + z1
//   z1' = c1·x - a1·z1 + z2        (c1 = b1 - a1·b0)
//   z2' = c2·x - a2·z1             (c2 = b2 - a2·b0)
// Algebraically identical to TDF-II (same state), but a 0 dB band has
// c1 = c2 = 0 exactly, so its leftover state decays cleanly instead of being
// fed rounding noise, and low bands avoid the b1·x - a1·y cancellation.
struct Section { float b0, c1, c2, a1, a2; };

using State = float[kEqBands];
using Kernel = void (*)(float*, uint32_t, size_t, const Section*, State*, State*, float, float,
                        uint32_t, float) noexcept;

// Runs `frames` frames of C adjacent channels (C = 1: one channel of an
// interleaved buffer with the given stride; C = 2: a whole stereo buffer, the
// two independent recursions interleaved for instruction-level parallelism)
// through N sections. The first `nramp` frames use gain g + step·(i+1), the
// rest g_end. N and C are template parameters so the loops unroll and the
// state stays in registers.
template <int N, bool Clip, int C>
void run(float* s, uint32_t frames, size_t stride, const Section* sec, State* z1io, State* z2io,
         float g, float step, uint32_t nramp, float g_end) noexcept {
    constexpr int M = N > 0 ? N : 1;
    float b0[M], c1[M], c2[M], a1[M], a2[M], z1[M][C], z2[M][C];
    for (int k = 0; k < N; ++k) {
        b0[k] = sec[k].b0; c1[k] = sec[k].c1; c2[k] = sec[k].c2;
        a1[k] = sec[k].a1; a2[k] = sec[k].a2;
        for (int c = 0; c < C; ++c) { z1[k][c] = z1io[c][k]; z2[k][c] = z2io[c][k]; }
    }
    auto frame = [&](float* f, float gain) noexcept {
        float x[C];
        // Offset before the gain so subnormal input never reaches a multiply.
        for (int c = 0; c < C; ++c) x[c] = (f[c] + kAntiDenormal) * gain;
        if constexpr (N > 0) {
            for (int k = 0; k < N; ++k) {
                for (int c = 0; c < C; ++c) {
                    const float s1 = z1[k][c];
                    const float y = b0[k] * x[c] + s1;
                    z1[k][c] = c1[k] * x[c] - a1[k] * s1 + z2[k][c];
                    z2[k][c] = c2[k] * x[c] - a2[k] * s1;
                    x[c] = y;
                }
            }
        }
        for (int c = 0; c < C; ++c) {
            if constexpr (Clip) f[c] = soft_clip(x[c]);
            else f[c] = x[c];
        }
    };
    uint32_t i = 0;
    for (; i < nramp; ++i, s += stride) frame(s, g + step * static_cast<float>(i + 1));
    for (; i < frames; ++i, s += stride) frame(s, g_end);
    for (int k = 0; k < N; ++k)
        for (int c = 0; c < C; ++c) { z1io[c][k] = z1[k][c]; z2io[c][k] = z2[k][c]; }
}

template <bool Clip, int C, int... I>
constexpr std::array<Kernel, sizeof...(I)> kernel_table(std::integer_sequence<int, I...>) {
    return {{&run<I, Clip, C>...}};
}
using Bands = std::make_integer_sequence<int, kEqBands + 1>;
// [clip][stereo][number of sections]
constexpr std::array<Kernel, kEqBands + 1> kKernels[2][2] = {
    {kernel_table<false, 1>(Bands{}), kernel_table<false, 2>(Bands{})},
    {kernel_table<true, 1>(Bands{}), kernel_table<true, 2>(Bands{})},
};

}  // namespace

Equalizer::Equalizer() {
    std::lock_guard<std::mutex> lock(write_mutex_);
    rebuild();
}

void Equalizer::set_settings(const EqSettings& s) {
    EqSettings clean = s;
    clean.preamp_db = sanitize_db(s.preamp_db);
    for (float& g : clean.gains_db) g = sanitize_db(g);
    std::lock_guard<std::mutex> lock(write_mutex_);
    if (clean == settings_) return;
    settings_ = clean;
    rebuild();
}

void Equalizer::set_format(uint32_t sample_rate, uint32_t channels) {
    std::lock_guard<std::mutex> lock(write_mutex_);
    if (sample_rate == rate_ && channels == channels_) return;
    rate_ = sample_rate;
    channels_ = channels;
    rebuild();
}

// Called with write_mutex_ held.
void Equalizer::rebuild() {
    Params p;
    const bool valid = rate_ >= 1000 && rate_ <= 2000000 && channels_ >= 1 && channels_ <= 8;
    if (!valid) {  // channels = 0: process() leaves the buffer alone
        publish(p);
        return;
    }
    p.channels = channels_;
    p.ramp_frames = std::max<uint32_t>(1, rate_ / 100);
    const double fs = rate_;
    Biquad boosted[kEqBands];
    int nboosted = 0;
    for (int b = 0; b < kEqBands; ++b) {
        const double f = kEqFrequencies[b];
        if (f > kBypassFraction * fs) continue;  // default Coeffs = identity, no poles
        // Disabled / 0 dB bands still get their (0 dB) poles so state left over
        // from a previous setting rings out smoothly instead of being cut off.
        const double g = settings_.enabled ? static_cast<double>(settings_.gains_db[b]) : 0.0;
        const Biquad q = design_peaking(f, fs, g);
        Coeffs& c = p.c[b];
        c.b0 = static_cast<float>(q.b0);
        c.b1 = static_cast<float>(q.b1 - q.a1 * q.b0);
        c.b2 = static_cast<float>(q.b2 - q.a2 * q.b0);
        c.a1 = static_cast<float>(q.a1);
        c.a2 = static_cast<float>(q.a2);
        if (g != 0.0) {
            p.band_mask |= 1u << b;
            boosted[nboosted++] = q;
        }
    }
    double pre_db = settings_.enabled ? static_cast<double>(settings_.preamp_db) : 0.0;
    if (nboosted > 0 || pre_db != 0.0) {
        const double peak_db = pre_db + cascade_peak_db(boosted, nboosted, fs);
        if (peak_db > kMaxBoostDb) pre_db -= peak_db - kMaxBoostDb;
    }
    p.preamp = static_cast<float>(std::pow(10.0, pre_db / 20.0));
    p.active = settings_.enabled && (p.band_mask != 0 || p.preamp != 1.0f);
    if (!p.active) p.preamp = 1.0f;
    publish(p);
}

// Lock-free hand-over to the audio thread (writer side, write_mutex_ held).
// current_ is a sequence number whose parity names the live slot. The audio
// thread announces the slot it is about to copy in reading_ and re-checks
// current_ (hazard-pointer style), so a writer only has to wait out a copy of
// ~250 bytes that is already in progress — it never waits for process() to be
// called, which matters because the device is stopped while paused.
void Equalizer::publish(const Params& p) {
    const int cur = current_.load(std::memory_order_relaxed);  // only writers store it
    const int next = static_cast<int>((static_cast<unsigned>(cur) + 1u) & 0x7fffffffu);
    const int slot = next & 1;
    while (reading_.load() == slot) std::this_thread::yield();
    params_[slot] = p;
    current_.store(next);
}

void Equalizer::acquire() noexcept {
    int seq = current_.load(std::memory_order_acquire);
    if (seq == seen_) return;
    for (;;) {
        reading_.store(seq & 1);
        const int again = current_.load();
        if (again == seq) break;
        seq = again;
    }
    const uint32_t old_channels = live_.channels;
    live_ = params_[seq & 1];
    reading_.store(-1);

    const bool first = seen_ < 0;
    seen_ = seq;
    if (live_.channels != old_channels) reset();
    const float target = live_.active ? live_.preamp : 1.0f;
    if (first) {
        gain_ = gain_target_ = target;
        ramp_left_ = 0;
    } else if (target != gain_target_) {
        // Preamp changes (incl. automatic headroom following the sliders) are
        // ramped over ~10 ms so they don't click.
        gain_target_ = target;
        ramp_left_ = live_.ramp_frames;
        gain_step_ = (target - gain_) / static_cast<float>(ramp_left_);
    }
}

void Equalizer::reset() noexcept {
    for (int ch = 0; ch < 8; ++ch)
        for (int b = 0; b < kEqBands; ++b) z1_[ch][b] = z2_[ch][b] = 0.0f;
    state_mask_ = 0;
}

void Equalizer::process(float* buf, uint32_t frames) noexcept {
    if (!buf || frames == 0) return;
    acquire();
    const uint32_t channels = live_.channels;
    if (channels == 0) return;
    if (!live_.active && state_mask_ == 0 && ramp_left_ == 0) return;  // gain_ is 1 here

    // Run the non-identity bands plus identity bands still ringing out.
    const uint32_t run_mask = live_.band_mask | state_mask_;
    Section sec[kEqBands];
    int band[kEqBands];
    int n = 0;
    for (int b = 0; b < kEqBands; ++b) {
        if (!(run_mask & (1u << b))) continue;
        const Coeffs& c = live_.c[b];
        sec[n] = {c.b0, c.b1, c.b2, c.a1, c.a2};
        band[n++] = b;
    }
    const uint32_t nramp = std::min(ramp_left_, frames);
    // Compact the running bands' state so the kernel indexes it directly.
    State s1[8], s2[8];
    for (uint32_t ch = 0; ch < channels; ++ch)
        for (int j = 0; j < n; ++j) { s1[ch][j] = z1_[ch][band[j]]; s2[ch][j] = z2_[ch][band[j]]; }
    const bool stereo = channels == 2;
    const Kernel kernel = kKernels[live_.active ? 1 : 0][stereo ? 1 : 0][n];
    for (uint32_t ch = 0; ch < channels; ch += stereo ? 2 : 1)
        kernel(buf + ch, frames, channels, sec, s1 + ch, s2 + ch, gain_, gain_step_, nramp, gain_target_);
    for (uint32_t ch = 0; ch < channels; ++ch)
        for (int j = 0; j < n; ++j) { z1_[ch][band[j]] = s1[ch][j]; z2_[ch][band[j]] = s2[ch][j]; }
    if (nramp > 0) {
        ramp_left_ -= nramp;
        gain_ = ramp_left_ ? gain_ + gain_step_ * static_cast<float>(nramp) : gain_target_;
    }

    uint32_t live_state = live_.band_mask;
    for (int j = 0; j < n; ++j) {
        const int b = band[j];
        float mx = 0.0f;
        bool corrupt = false;
        for (uint32_t ch = 0; ch < channels; ++ch) {
            const float a = std::fabs(z1_[ch][b]) + std::fabs(z2_[ch][b]);
            if (!(a < kStateLimit)) corrupt = true;  // NaN/Inf from bad input
            mx = std::max(mx, a);
        }
        const bool identity = !(live_.band_mask & (1u << b));
        if (corrupt || (identity && mx < kStateFlush)) {
            for (uint32_t ch = 0; ch < channels; ++ch) z1_[ch][b] = z2_[ch][b] = 0.0f;
        } else if (identity) {
            live_state |= 1u << b;
        }
    }
    state_mask_ = live_state;
}

// ---------------------------------------------------------------------------
// FFT
// ---------------------------------------------------------------------------

void fft(float* re, float* im, size_t n) {
    if (!re || !im || n < 2 || (n & (n - 1)) != 0) return;
    for (size_t i = 1, j = 0; i < n; ++i) {  // bit-reversal permutation
        size_t bit = n >> 1;
        for (; j & bit; bit >>= 1) j ^= bit;
        j ^= bit;
        if (i < j) {
            std::swap(re[i], re[j]);
            std::swap(im[i], im[j]);
        }
    }
    for (size_t len = 2; len <= n; len <<= 1) {
        const size_t half = len >> 1;
        const double ang = -2.0 * kPi / static_cast<double>(len);
        const double sr = std::cos(ang), si = std::sin(ang);
        double wr = 1.0, wi = 0.0;  // twiddle recurrence in double: no trig per butterfly
        for (size_t j = 0; j < half; ++j) {
            const float fr = static_cast<float>(wr), fi = static_cast<float>(wi);
            for (size_t a = j; a < n; a += len) {
                const size_t b = a + half;
                const float tr = re[b] * fr - im[b] * fi;
                const float ti = re[b] * fi + im[b] * fr;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
            const double t = wr * sr - wi * si;
            wi = wr * si + wi * sr;
            wr = t;
        }
    }
}

// ---------------------------------------------------------------------------
// Spectrum analyzer
// ---------------------------------------------------------------------------

namespace {

constexpr size_t kMinFft = 512, kMaxFft = 4096;
constexpr int kMaxBars = 256;
constexpr double kMinHz = 40.0, kMaxHz = 16000.0;
constexpr float kFloorDb = -60.0f;
constexpr float kRelease = 1.5f;    // bar fall speed, full scale per second
constexpr float kPeakHold = 0.4f;   // seconds
constexpr float kGravity = 3.0f;    // peak cap acceleration, full scale per s²
constexpr float kIdleLevel = 0.005f;

float sanitize_dt(float dt) {
    if (!(dt > 0.0f)) return 0.0f;  // also NaN
    return std::min(dt, 1.0f);
}

// Normalised power (1 = full-scale sine) → 0..1 display level.
float to_level(float power) {
    if (!(power > 1e-6f)) return 0.0f;  // below -60 dB, or NaN
    const float db = 10.0f * std::log10(power);
    return std::min(1.0f, (db - kFloorDb) / -kFloorDb);
}

// Instant attack, linear release; the peak cap holds, then falls with constant
// acceleration. `hold` > 0 is the remaining hold time, otherwise -hold is the
// time the cap has been falling. Every step is exact in dt, so the result
// doesn't depend on the frame rate.
void animate(float& bar, float& peak, float& hold, float level, float dt) {
    bar = level >= bar ? level : std::max(level, bar - kRelease * dt);
    if (bar > peak) {
        peak = bar;
        hold = kPeakHold;
        return;
    }
    float t0, t1;
    if (hold > 0.0f) {
        if (dt <= hold) {
            hold -= dt;
            return;
        }
        t0 = 0.0f;
        t1 = dt - hold;
    } else {
        t0 = -hold;
        t1 = t0 + dt;
    }
    peak = std::max(bar, peak - 0.5f * kGravity * (t1 * t1 - t0 * t0));
    hold = -std::min(t1, 10.0f);  // bounded; by 10 s the cap rests on the bar anyway
}

}  // namespace

SpectrumAnalyzer::SpectrumAnalyzer(int bars) {
    window_.reserve(kMaxFft);
    re_.reserve(kMaxFft / 2 + 1);
    im_.reserve(kMaxFft / 2 + 1);
    set_bar_count(bars);
}

void SpectrumAnalyzer::set_bar_count(int bars) {
    const size_t n = static_cast<size_t>(std::clamp(bars, 1, kMaxBars));
    if (n == bars_.size()) return;
    try {
        std::vector<float> b(n, 0.0f), p(n, 0.0f), h(n, 0.0f);
        bars_.swap(b);
        peaks_.swap(p);
        peak_hold_.swap(h);
    } catch (...) {
        // Out of memory: keep the previous (consistent) bar count.
    }
}

void SpectrumAnalyzer::update(const float* samples, size_t n, uint32_t sample_rate,
                              float dt_seconds) {
    if (!samples || n == 0 || sample_rate == 0) {
        decay(dt_seconds);
        return;
    }
    const float dt = sanitize_dt(dt_seconds);
    // Largest power of two ≤ n within [512, 4096]; shorter input is zero-padded.
    size_t N = kMinFft;
    while (N < kMaxFft && N * 2 <= n) N *= 2;
    const size_t M = N / 2;
    if (window_.size() != N) {  // within the reserved capacity: no allocation
        window_.resize(N);
        re_.resize(M + 1);
        im_.resize(M + 1);
        for (size_t i = 0; i < N; ++i)  // periodic Hann
            window_[i] = static_cast<float>(
                0.5 - 0.5 * std::cos(2.0 * kPi * static_cast<double>(i) / static_cast<double>(N)));
    }
    float* re = re_.data();
    float* im = im_.data();
    const float* w = window_.data();

    // Real FFT via a half-size complex FFT: even samples → re, odd → im.
    const size_t used = std::min(n, N), pad = N - used;
    const float* src = samples + (n - used);  // newest `used` samples land at [pad, N)
    for (size_t m = 0; m < M; ++m) {
        const size_t i0 = 2 * m, i1 = i0 + 1;
        re[m] = i0 < pad ? 0.0f : src[i0 - pad] * w[i0];
        im[m] = i1 < pad ? 0.0f : src[i1 - pad] * w[i1];
    }
    fft(re, im, M);

    // Untangle: with Z = FFT(z), E[k] = (Z[k] + conj Z[M-k]) / 2 and
    // O[k] = (Z[k] - conj Z[M-k]) / 2i are the spectra of the even and odd
    // samples; X[k] = E + W^k·O and X[M-k] = conj(E - W^k·O), W = e^(-2πi/N).
    // The power |X[k]|² is written over re[k], k = 0..M.
    {
        const float z0r = re[0], z0i = im[0];
        re[0] = (z0r + z0i) * (z0r + z0i);
        re[M] = (z0r - z0i) * (z0r - z0i);
        const double ang = -2.0 * kPi / static_cast<double>(N);
        const double sr = std::cos(ang), si = std::sin(ang);
        double wr = 1.0, wi = 0.0;
        for (size_t k = 1; k <= M / 2; ++k) {
            const double t = wr * sr - wi * si;
            wi = wr * si + wi * sr;
            wr = t;
            const float ar = re[k], ai = im[k], br = re[M - k], bi = im[M - k];
            const float er = 0.5f * (ar + br), ei = 0.5f * (ai - bi);
            const float orr = 0.5f * (ai + bi), oi = -0.5f * (ar - br);
            const float fr = static_cast<float>(wr), fi = static_cast<float>(wi);
            const float tr = fr * orr - fi * oi, ti = fr * oi + fi * orr;
            re[k] = (er + tr) * (er + tr) + (ei + ti) * (ei + ti);
            re[M - k] = (er - tr) * (er - tr) + (ei - ti) * (ei - ti);
        }
    }

    // A full-scale sine on a bin centre has |X| = N/4 through a Hann window.
    const float scale = 16.0f / (static_cast<float>(N) * static_cast<float>(N));
    const double bin_hz = static_cast<double>(sample_rate) / static_cast<double>(N);
    const double nyquist = 0.5 * static_cast<double>(sample_rate);
    const size_t bars = bars_.size();
    const double ratio = std::pow(kMaxHz / kMinHz, 1.0 / static_cast<double>(bars));
    double lo = kMinHz;
    for (size_t i = 0; i < bars; ++i) {
        const double hi = i + 1 == bars ? kMaxHz : lo * ratio;
        float level = 0.0f;
        if (lo < nyquist) {
            const double top = std::min(hi, nyquist);
            // Bins whose centre lies in [lo, top).
            const size_t k0 = static_cast<size_t>(std::ceil(lo / bin_hz));
            const size_t k1 = std::min(static_cast<size_t>(std::ceil(top / bin_hz)), M + 1);
            float power = 0.0f;
            if (k0 < k1) {
                for (size_t k = k0; k < k1; ++k) power = std::max(power, re[k]);
            } else {
                // Narrower than a bin (low bars): interpolate the magnitude at
                // the band's centre so neighbouring bars don't show the same bin.
                const double pos = std::sqrt(lo * top) / bin_hz;
                const size_t k = std::min(static_cast<size_t>(pos), M - 1);
                const float frac = static_cast<float>(pos - static_cast<double>(k));
                const float m0 = std::sqrt(re[k]), m1 = std::sqrt(re[k + 1]);
                const float mag = m0 + (m1 - m0) * frac;
                power = mag * mag;
            }
            level = to_level(power * scale);
        }
        animate(bars_[i], peaks_[i], peak_hold_[i], level, dt);
        lo = hi;
    }
}

void SpectrumAnalyzer::decay(float dt_seconds) {
    const float dt = sanitize_dt(dt_seconds);
    for (size_t i = 0; i < bars_.size(); ++i) animate(bars_[i], peaks_[i], peak_hold_[i], 0.0f, dt);
}

bool SpectrumAnalyzer::idle() const {
    for (size_t i = 0; i < bars_.size(); ++i)
        if (bars_[i] >= kIdleLevel || peaks_[i] >= kIdleLevel) return false;
    return true;
}

}  // namespace wp::dsp
