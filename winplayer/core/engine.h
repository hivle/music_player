#pragma once
// Audio engine.
//
//  decode thread ──► ring buffer (≈0.5 s, output format) ──► device callback
//   (decoders,          float32, device rate, stereo          (EQ, balance,
//    resampling,                                                volume ramp,
//    gapless switch,                                            visual tap)
//    seek, CUE ranges)
//
// * Gapless: when a track's decoder reaches its end (or the CUE end), the
//   decode thread calls Callbacks::next_track and keeps writing the next track
//   into the same ring buffer with no gap. Track boundaries are recorded as
//   positions in the output stream so TrackStarted fires exactly when the new
//   track becomes audible and position() is exact.
// * The device callback never blocks, allocates or does I/O.
// * Short (~10 ms) fades on pause / resume / seek / stop to avoid clicks.
// * The device is stopped while paused or stopped (power efficiency) and
//   restarted on resume.
// * Errors opening a track: TrackFailed is emitted and the engine asks
//   next_track for the following one (so a broken file is skipped, not
//   stopped on). After 25 consecutive failures playback stops.

#include <cstdint>
#include <functional>
#include <memory>
#include <string>
#include <vector>

#include "dsp.h"

namespace wp {

enum class PlayState { Stopped, Playing, Paused };

struct EngineTrack {
    uint64_t id = 0;
    std::string path;     // UTF-8
    double start = 0;     // CUE start (seconds)
    double end = 0;       // CUE end (0 = end of file)
};

struct StreamInfo {
    std::string codec;
    uint32_t sample_rate = 0;   // source rate
    uint32_t channels = 0;      // source channels
    int bitrate_kbps = 0;
    double duration = 0;        // seconds (CUE: end - start)
};

struct EngineEvent {
    enum class Type {
        TrackStarted,      // id is now audible (play() or gapless transition)
        TrackFailed,       // id could not be opened/decoded; message = reason
        PlaybackFinished,  // ran out of tracks; state is now Stopped
        StateChanged,      // Playing/Paused/Stopped changed
        DeviceError,       // output device lost / failed; message = reason
    };
    Type type;
    uint64_t id = 0;
    std::string message;
};

struct OutputDevice {
    std::string name;   // UTF-8 friendly name
    std::string key;    // opaque identifier for set_device()
    bool is_default = false;
};

class AudioEngine {
public:
    struct Callbacks {
        // Decode thread: the track to continue with after `finished_id` ended
        // (or failed). Return false to end playback. Must be thread-safe.
        std::function<bool(uint64_t finished_id, EngineTrack& next)> next_track;
        // Engine threads → app. Must not block; typically PostMessage.
        std::function<void(const EngineEvent&)> on_event;
    };

    struct Options {
        bool null_backend = false;    // tests: miniaudio null device (real-time paced)
        uint32_t sample_rate = 0;     // 0 = device native
        std::string device_key;       // empty = system default (follows default changes)
        // Tests: no audio device at all. The device callback path runs only
        // inside render_offline() on the caller's thread (output rate =
        // sample_rate, or 48000 if 0); the decode thread runs normally.
        bool offline = false;
    };

    AudioEngine();
    ~AudioEngine();
    AudioEngine(const AudioEngine&) = delete;
    AudioEngine& operator=(const AudioEngine&) = delete;

    // Fails only if no audio backend (or thread) is available. A missing or
    // failing output device is not fatal: play() retries opening it and
    // reports DeviceError (state becomes Paused) if that fails.
    // Callbacks run on the decode thread; they may call any method except
    // that shutdown() from a callback only requests the stop (the owner's
    // shutdown()/destructor joins), and the engine must outlive them.
    bool init(Callbacks cb, const Options& opt, std::string* error = nullptr);
    void shutdown();

    // Start playing `t` immediately (discarding anything queued), from
    // `offset` seconds into the track.
    void play(const EngineTrack& t, double offset = 0);
    void pause();
    void resume();
    void toggle_pause();
    void stop();
    void seek(double seconds);  // within the current track

    PlayState state() const;
    uint64_t current_id() const;     // audible track (0 = none)
    double position() const;         // seconds into the audible track
    double duration() const;         // seconds (0 = unknown)
    StreamInfo stream_info() const;  // of the audible track

    // 0..1 slider value; gain = v^3 (perceptual). Changes are ramped.
    void set_volume(float v);
    float volume() const;
    void set_muted(bool m);
    bool muted() const;
    void set_balance(float b);       // -1 (left) .. +1 (right), constant-power
    void set_eq(const dsp::EqSettings& eq);

    // Newest `n` mono samples (post-EQ, pre-volume) for the visualizer.
    // Returns the output sample rate, or 0 if nothing is playing.
    uint32_t visual_samples(float* out, size_t n) const;

    std::vector<OutputDevice> list_devices();
    bool set_device(const std::string& key);  // empty = default; keeps playing

    // Offline mode only (Options::offline): first waits (up to ~5 s) until the
    // decode thread has handled every earlier call and is idle, then renders
    // `frames` stereo frames of output into `out` exactly as the device
    // callback would. Returns `frames`, or 0 (and writes silence) while the
    // virtual device is stopped (paused / stopped). frames == 0 only waits.
    size_t render_offline(float* out, size_t frames);
    // Output sample rate in use (device rate, or the offline rate).
    uint32_t output_sample_rate() const;

    struct Impl;
private:
    std::unique_ptr<Impl> impl_;
};

}  // namespace wp
