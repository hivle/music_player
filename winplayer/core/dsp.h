#pragma once
// DSP: 10-band graphic equalizer (real-time safe) and spectrum analyzer.

#include <atomic>
#include <cstddef>
#include <cstdint>
#include <mutex>
#include <string>
#include <vector>

namespace wp::dsp {

constexpr int kEqBands = 10;
// 31, 62, 125, 250, 500, 1k, 2k, 4k, 8k, 16k Hz
extern const float kEqFrequencies[kEqBands];
constexpr float kEqMaxDb = 12.0f;

struct EqSettings {
    bool enabled = false;
    float preamp_db = 0.0f;              // -12 .. +12
    float gains_db[kEqBands] = {};       // -12 .. +12 each
    bool operator==(const EqSettings& o) const;
    bool operator!=(const EqSettings& o) const { return !(*this == o); }
};

struct EqPreset {
    std::string name;      // English
    std::string name_zh;   // Simplified Chinese
    float preamp_db;
    float gains_db[kEqBands];
};
// Flat, Pop, Rock, Jazz, Classical, Dance, Electronic, Bass Boost,
// Treble Boost, Vocal, Soft, Live, Club, Headphones, Loudness.
const std::vector<EqPreset>& eq_presets();

// 10 peaking biquads (RBJ cookbook, Q ≈ 1.41) + preamp, per channel.
//
// Thread model: set_settings()/set_format() may be called from any non-audio
// thread at any time; process() is called only from the audio thread. New
// coefficient sets are published lock-free (double buffer + atomic index) and
// picked up at the next process() call; filter state is preserved across
// coefficient changes so slider moves don't click. When disabled (or all gains
// 0 and preamp 0) process() is a no-op.
// A gentle output safety: if the combined positive boost exceeds 0 dB the
// preamp is automatically reduced so a full-scale sine can't clip by more than
// ~1 dB; samples are finally soft-clipped (tanh-like above 0.95).
class Equalizer {
public:
    Equalizer();
    void set_settings(const EqSettings& s);
    void set_format(uint32_t sample_rate, uint32_t channels);  // channels <= 8
    void process(float* interleaved, uint32_t frames) noexcept;
    void reset() noexcept;  // clear filter state (audio thread, e.g. after seek)
private:
    // b1/b2 hold (b1 - a1*b0) and (b2 - a2*b0): see dsp.cpp (exact identity
    // for 0 dB bands, less cancellation for low bands).
    struct Coeffs { float b0 = 1, b1 = 0, b2 = 0, a1 = 0, a2 = 0; };
    struct Params {
        bool active = false;
        float preamp = 1.0f;
        Coeffs c[kEqBands];
        uint32_t channels = 0;     // 0 = invalid format → process() is a no-op
        uint32_t band_mask = 0;    // bands whose filter is not the identity
        uint32_t ramp_frames = 1;  // preamp ramp length (~10 ms)
    };
    void rebuild();
    void publish(const Params& p);
    void acquire() noexcept;
    EqSettings settings_;
    uint32_t rate_ = 44100, channels_ = 2;
    Params params_[2];
    std::atomic<int> current_{0};   // publication sequence; params_[current_ & 1] is live
    std::mutex write_mutex_;        // serialises writers; never taken by process()
    std::atomic<int> reading_{-1};  // slot the audio thread is copying (hazard)
    // Audio-thread state.
    Params live_;
    int seen_ = -1;
    float gain_ = 1.0f, gain_step_ = 0.0f, gain_target_ = 1.0f;
    uint32_t ramp_left_ = 0;
    uint32_t state_mask_ = 0;  // bands that may hold non-zero filter state
    float z1_[8][kEqBands] = {}, z2_[8][kEqBands] = {};
};

// Spectrum analyzer for the visualizer. UI thread only.
// Hann-windowed real FFT of the newest N mono samples (N power of two, 512–4096),
// mapped to `bars` log-spaced bands between 40 Hz and 16 kHz, converted to dB
// (-60..0 dB → 0..1), with fast attack / slower release smoothing and peak caps
// that hold briefly then fall with gravity.
class SpectrumAnalyzer {
public:
    explicit SpectrumAnalyzer(int bars = 20);
    void set_bar_count(int bars);
    int bar_count() const { return static_cast<int>(bars_.size()); }
    void update(const float* samples, size_t n, uint32_t sample_rate, float dt_seconds);
    void decay(float dt_seconds);  // no input (paused/stopped): fall towards zero
    const std::vector<float>& bars() const { return bars_; }    // 0..1
    const std::vector<float>& peaks() const { return peaks_; }  // 0..1
    bool idle() const;  // everything ~0 → UI may stop animating
private:
    std::vector<float> bars_, peaks_, peak_hold_, window_, re_, im_;
};

// Complex in-place radix-2 FFT (n power of two). Exposed for tests.
void fft(float* re, float* im, size_t n);

}  // namespace wp::dsp
