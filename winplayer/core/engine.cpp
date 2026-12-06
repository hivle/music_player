// Audio engine.
//
// Design
// ======
//
// Threads
//   * API callers (UI thread, possibly others): every call is cheap and
//     non-blocking (except set_device). Requests are recorded under
//     `cmd_mutex` and the decode thread is woken.
//   * Decode thread: owns decoders, the sample-rate/channel converter, the
//     producer side of the ring, device start/stop/re-init, and emits every
//     EngineEvent (so events arrive in a consistent order from one thread).
//   * Device callback (render()): consumer side of the ring, fades, EQ,
//     visual tap, volume/balance ramp. No locks, allocation, logging or I/O;
//     it only uses atomics and Wakeup::post() (SetEvent / sem_post).
//
// Stream model
//   The ring holds float32 stereo frames at the output rate. read_pos and
//   write_pos are monotonically increasing 64-bit frame counters ("stream
//   positions"). Everything the consumer must know about the stream travels
//   in a lock-free SPSC queue of Segment markers, each tagged with the stream
//   position of its first frame and a flush generation:
//     Track  - a new track starts here (play() or gapless transition)
//     Seek   - same track continues from a new offset
//     Eos    - no more audio (next_track returned false / 25 failures)
//   A marker is pushed before the write_pos store that publishes its first
//   frame, so a consumer that loads write_pos (acquire) and then peeks the
//   queue always sees the marker of any frame it is allowed to read. Each
//   marker references a Slot (track/stream info, offset, stream position)
//   written by the decode thread under slot_mutex; UI readers use the same
//   mutex, the callback never touches slots.
//
// Generations (consumer-side flush)
//   play()/seek()/stop() increment `flush_gen`. The callback compares it with
//   the generation it is playing; on a mismatch it fades the old audio out
//   (10 ms), then discards ring data and markers of older generations and
//   jumps read_pos to the first marker of the new generation (or to
//   write_pos if it is not there yet, outputting silence meanwhile). So a
//   seek never waits for the decode thread to drain anything and stale audio
//   is never heard. When the device is stopped (paused/stopped) the decode
//   thread itself is the consumer: ma_device_stop() has returned, so it can
//   safely run the same flush code (consumer_sync()).
//
// Exact timing
//   The callback "activates" a marker when read_pos reaches it: it publishes
//   audible_seq and pushes the activation into a second SPSC queue (callback
//   -> decode thread). The decode thread turns activations into TrackStarted
//   (and PlaybackFinished for Eos), i.e. events fire when the boundary frame
//   is rendered, not when it is decoded. position() = slot.offset +
//   (frames consumed since the slot's stream position) / rate, interpolated
//   between callbacks with a seqlock-published (read_pos, time) pair.
//
// Gapless
//   At EOF / CUE end the decode thread asks next_track() and continues
//   writing into the same ring; if the next track has the same source format
//   the converter (resampler state) is kept, so even resampled output is
//   continuous. A Track marker is pushed only when the first frame of the new
//   track is written, so a file that opens but yields no audio is reported as
//   TrackFailed and never "starts".
//
// Pause / resume / stop / device switch
//   run_req=false makes the callback fade out (10 ms), then output silence
//   and raise `faded`; the decode thread then calls ma_device_stop(). Resume
//   restarts the device and the callback fades in from silence.
//
// Efficiency
//   The decode thread blocks on a Wakeup with no timeout while the ring is
//   full or nothing is to be done; the callback posts it at most once per
//   refill cycle (when the fill level drops below half, guarded by
//   `refill_flag`) or when a marker is activated. With a ~0.7 s ring this is
//   ~3 wakeups per second while playing and none while paused/stopped (the
//   device is stopped as well).

#include "engine.h"

#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <cstring>
#include <mutex>
#include <optional>
#include <thread>

#include "decoder.h"
#include "miniaudio_config.h"
#include "text.h"

#ifdef _WIN32
#include <windows.h>
#include <objbase.h>
#else
#include <cerrno>
#include <ctime>
#include <semaphore.h>
#endif

namespace wp {

namespace {

constexpr uint32_t kOutChannels = 2;
constexpr uint32_t kFadeMs = 10;
constexpr uint32_t kVolumeRampMs = 20;
constexpr int kMaxConsecutiveFailures = 25;
constexpr uint32_t kSegQueueSize = 32;
constexpr uint32_t kSlotCount = kSegQueueSize + 4;  // > queued markers + audible
constexpr uint32_t kActQueueSize = 64;
constexpr uint32_t kVisualSize = 4096;  // power of two
constexpr uint64_t kDecodeChunk = 4096;
constexpr uint64_t kMinWrite = 512;
constexpr uint32_t kPeriodMs = 50;
constexpr int kFadeWaitMs = 300;  // safety net if the callback stops running

// Auto-reset wakeup for the decode thread. post() is real-time safe
// (SetEvent / sem_post never block); redundant posts are coalesced by a flag
// so the semaphore count stays tiny.
class Wakeup {
public:
    Wakeup() {
#ifdef _WIN32
        ev_ = CreateEventW(nullptr, FALSE, FALSE, nullptr);
#else
        ok_ = sem_init(&sem_, 0, 0) == 0;
#endif
    }
    ~Wakeup() {
#ifdef _WIN32
        if (ev_) CloseHandle(ev_);
#else
        if (ok_) sem_destroy(&sem_);
#endif
    }
    Wakeup(const Wakeup&) = delete;
    Wakeup& operator=(const Wakeup&) = delete;

    void post() noexcept {
        if (pending_.exchange(true)) return;
#ifdef _WIN32
        if (ev_) SetEvent(ev_);
#else
        if (ok_) sem_post(&sem_);
#endif
    }
    bool pending() const noexcept { return pending_.load(); }
    // Clears the pending flag; everything posted before is visible after.
    void consume() noexcept { pending_.exchange(false); }
    // Blocks until posted or timeout (ms < 0 = infinite).
    void wait(int ms) noexcept {
#ifdef _WIN32
        if (ev_) WaitForSingleObject(ev_, ms < 0 ? INFINITE : DWORD(ms));
        else Sleep(ms < 0 ? 10 : DWORD(ms));
#else
        if (!ok_) {
            std::this_thread::sleep_for(std::chrono::milliseconds(ms < 0 ? 10 : ms));
            return;
        }
        if (ms < 0) {
            while (sem_wait(&sem_) != 0 && errno == EINTR) {}
            return;
        }
        timespec ts{};
        clock_gettime(CLOCK_REALTIME, &ts);
        ts.tv_sec += ms / 1000;
        ts.tv_nsec += long(ms % 1000) * 1000000L;
        if (ts.tv_nsec >= 1000000000L) {
            ts.tv_sec += 1;
            ts.tv_nsec -= 1000000000L;
        }
        while (sem_timedwait(&sem_, &ts) != 0 && errno == EINTR) {}
#endif
    }

private:
    std::atomic<bool> pending_{false};
#ifdef _WIN32
    HANDLE ev_ = nullptr;
#else
    sem_t sem_{};
    bool ok_ = false;
#endif
};

// Single-producer single-consumer queue of trivially copyable entries.
template <class T, uint32_t N>
class SpscQueue {
    static_assert((N & (N - 1)) == 0, "N must be a power of two");

public:
    bool push(const T& v) noexcept {
        uint32_t t = tail_.load(std::memory_order_relaxed);
        if (t - head_.load(std::memory_order_acquire) >= N) return false;
        buf_[t & (N - 1)] = v;
        tail_.store(t + 1, std::memory_order_release);
        return true;
    }
    const T* peek() const noexcept {
        uint32_t h = head_.load(std::memory_order_relaxed);
        if (h == tail_.load(std::memory_order_acquire)) return nullptr;
        return &buf_[h & (N - 1)];
    }
    void pop() noexcept { head_.store(head_.load(std::memory_order_relaxed) + 1, std::memory_order_release); }
    bool full() const noexcept {
        return tail_.load(std::memory_order_relaxed) - head_.load(std::memory_order_acquire) >= N;
    }
    bool empty() const noexcept {
        return head_.load(std::memory_order_acquire) == tail_.load(std::memory_order_acquire);
    }

private:
    std::array<T, N> buf_{};
    std::atomic<uint32_t> head_{0}, tail_{0};
};

enum class SegKind : uint8_t { Track, Seek, Eos };

struct Segment {
    uint64_t stream_pos = 0;
    uint64_t gen = 0;
    uint64_t seq = 0;  // slot sequence (0 for Eos)
    SegKind kind = SegKind::Track;
};

struct Activation {
    uint64_t seq = 0;
    uint64_t gen = 0;
    SegKind kind = SegKind::Track;
};

struct Slot {
    uint64_t seq = 0;  // 0 = never used
    uint64_t gen = 0;
    uint64_t stream_pos = 0;
    uint64_t instance = 0;  // which opened decoder produced it
    double offset = 0;      // track-relative seconds of the first frame
    EngineTrack track;
    StreamInfo info;
};

// Seconds from the API / playlist: NaN, infinities, negatives and absurd
// values (llround overflow) become something safe.
double sane_seconds(double s) { return std::isfinite(s) && s > 0 ? std::min(s, 1e7) : 0.0; }

uint64_t next_pow2(uint64_t v) {
    uint64_t p = 1;
    while (p < v) p <<= 1;
    return p;
}

int64_t now_ns() {
    return std::chrono::duration_cast<std::chrono::nanoseconds>(
               std::chrono::steady_clock::now().time_since_epoch())
        .count();
}

std::string hex_bytes(const void* p, size_t n) {
    static const char* d = "0123456789abcdef";
    const auto* b = static_cast<const unsigned char*>(p);
    while (n > 0 && b[n - 1] == 0) --n;
    std::string s;
    s.reserve(n * 2);
    for (size_t i = 0; i < n; ++i) {
        s.push_back(d[b[i] >> 4]);
        s.push_back(d[b[i] & 15]);
    }
    return s;
}

std::string device_key_of(ma_backend backend, const ma_device_id& id) {
    switch (backend) {
        case ma_backend_wasapi: {
            std::wstring w;
            for (size_t i = 0; i < 64 && id.wasapi[i]; ++i) w.push_back(wchar_t(id.wasapi[i]));
            return "wasapi:" + text::narrow(w);
        }
        case ma_backend_alsa: return std::string("alsa:") + std::string(id.alsa, strnlen(id.alsa, sizeof(id.alsa)));
        case ma_backend_pulseaudio:
            return std::string("pulse:") + std::string(id.pulse, strnlen(id.pulse, sizeof(id.pulse)));
        case ma_backend_coreaudio:
            return std::string("ca:") + std::string(id.coreaudio, strnlen(id.coreaudio, sizeof(id.coreaudio)));
        case ma_backend_null: return "null:" + std::to_string(id.nullbackend);
        default: return "raw:" + hex_bytes(&id, sizeof(id));
    }
}

}  // namespace

struct AudioEngine::Impl {
    Impl() = default;
    ~Impl() { stop_all(); }

    // ------------------------------------------------------------------
    // Configuration (immutable after init)
    // ------------------------------------------------------------------
    Callbacks cb;
    Options opt;
    bool offline = false;
    bool inited = false;

    std::thread thread;
    std::atomic<std::thread::id> thread_id{};  // set by the decode thread itself
    Wakeup wake;

    // ------------------------------------------------------------------
    // Commands (cmd_mutex)
    // ------------------------------------------------------------------
    struct PlayReq {
        EngineTrack track;
        double offset = 0;
    };
    std::mutex cmd_mutex;
    std::optional<PlayReq> req_play;
    bool req_seek = false;
    double req_seek_pos = 0;
    uint64_t req_seek_audible = 0;
    bool req_stop = false;
    bool quit = false;
    bool req_device = false;
    std::string req_device_key;
    uint64_t device_req_id = 0, device_done_id = 0;
    bool device_result = false;
    std::condition_variable device_cv;

    std::atomic<uint64_t> cmd_seq{0};
    std::atomic<uint64_t> processed_seq{0};
    std::atomic<uint64_t> flush_gen{0};
    std::atomic<int> state{int(PlayState::Stopped)};
    std::atomic<uint64_t> seek_override_gen{0};
    std::atomic<double> seek_override_pos{0};

    // ------------------------------------------------------------------
    // Audio-thread controls
    // ------------------------------------------------------------------
    std::atomic<bool> run_req{false};
    std::atomic<float> volume_v{1.0f};
    std::atomic<float> balance_v{0.0f};
    std::atomic<bool> muted_v{false};
    dsp::Equalizer eq;

    // ------------------------------------------------------------------
    // Ring buffer + queues
    // ------------------------------------------------------------------
    std::vector<float> ring;
    uint64_t ring_frames = 0;  // power of two
    std::atomic<uint64_t> write_pos{0};
    std::atomic<uint64_t> read_pos{0};
    std::atomic<bool> refill_flag{false};
    SpscQueue<Segment, kSegQueueSize> segq;
    SpscQueue<Activation, kActQueueSize> actq;

    // Consumer state: the callback's, or the decode thread's while the
    // device is stopped.
    uint64_t c_gen = 0;
    bool c_eos = false;
    float c_fade = 0.0f;
    std::atomic<bool> faded{true};
    std::atomic<uint64_t> audible_seq{0};
    std::atomic<uint64_t> underruns{0};
    // Callback-only volume/balance ramp state.
    float g_l = 1.0f, g_r = 1.0f, step_l = 0, step_r = 0, t_l = 1.0f, t_r = 1.0f;
    uint32_t ramp_left = 0;
    float last_vol = -1.0f, last_bal = 2.0f;
    bool last_muted = false;
    // Position clock (seqlock written by the callback).
    std::atomic<uint32_t> clk_seq{0};
    std::atomic<uint64_t> clk_pos{0};
    std::atomic<uint64_t> clk_frames{0};
    std::atomic<int64_t> clk_time{0};
    std::atomic<bool> dev_running_pub{false};

    // Visual tap.
    std::unique_ptr<std::atomic<float>[]> vis;
    std::atomic<uint32_t> vis_w{0};

    // Slots.
    mutable std::mutex slot_mutex;
    std::array<Slot, kSlotCount> slots;
    uint64_t next_seq = 1;

    // ------------------------------------------------------------------
    // Device
    // ------------------------------------------------------------------
    std::atomic<uint32_t> out_rate{48000};
    std::mutex ctx_mutex;  // serialises context use (enumeration vs device init)
    ma_context ctx{};
    bool ctx_ok = false;
    ma_device device{};
    bool device_ok = false;
    bool device_running = false;  // decode thread
    std::string device_key;        // decode thread (and init)
    std::atomic<bool> device_should_run{false};
    std::atomic<bool> device_lost{false};
    std::mutex offline_mutex;
    bool offline_running = false;
    std::atomic<bool> producer_idle{false};

    // ------------------------------------------------------------------
    // Producer (decode thread only)
    // ------------------------------------------------------------------
    struct Source {
        std::unique_ptr<Decoder> dec;
        EngineTrack track;
        DecoderInfo info;
        uint64_t instance = 0;
        uint64_t start_frame = 0;
        uint64_t end_frame = 0;  // 0 = until EOF
        uint64_t pos = 0;        // absolute source frame of the next read
        bool pending = false;    // marker not pushed yet
        SegKind pending_kind = SegKind::Track;
        double pending_offset = 0;
        bool allow_empty = false;  // a seek/offset at the very end is not a failure
    };
    Source cur;
    ma_data_converter conv{};
    bool conv_ok = false;
    bool passthrough = false;
    uint32_t conv_in_rate = 0, conv_in_ch = 0, conv_out_rate = 0;
    std::vector<float> srcbuf;
    uint64_t src_off = 0, src_len = 0;
    uint64_t prod_gen = 0;
    uint64_t instance_counter = 0;
    int fail_count = 0;
    bool eos_pending = false;
    std::optional<uint64_t> finish_gen;
    PlayState last_state = PlayState::Stopped;
    uint64_t snapshot_seq = 0;
    int64_t fade_deadline = 0;
    // Most recent play() handled: a seek() issued before it became audible
    // refers to it.
    EngineTrack last_play_track;
    uint64_t last_play_gen = 0;
    uint64_t last_play_instance = 0;

    // ==================================================================
    // Helpers
    // ==================================================================
    void emit(EngineEvent::Type type, uint64_t id = 0, std::string msg = {}) {
        if (!cb.on_event) return;
        try {
            EngineEvent e{type, id, std::move(msg)};
            cb.on_event(e);
        } catch (...) {
        }
    }

    bool ask_next(uint64_t finished, EngineTrack& next) {
        if (!cb.next_track) return false;
        try {
            next = EngineTrack{};
            return cb.next_track(finished, next);
        } catch (...) {
            return false;
        }
    }

    PlayState get_state() const { return PlayState(state.load()); }

    bool superseded(uint64_t gen) const { return flush_gen.load() != gen; }

    void alloc_ring(uint32_t rate) {
        uint64_t frames = next_pow2(std::max<uint64_t>(rate / 2, 8192));
        if (frames == ring_frames) return;
        ring.assign(size_t(frames * kOutChannels), 0.0f);
        ring_frames = frames;
        read_pos.store(write_pos.load());
    }

    // ==================================================================
    // Consumer (device callback)
    // ==================================================================
    void activate(const Segment& e) noexcept {
        if (e.kind == SegKind::Eos) {
            c_eos = true;
        } else {
            c_eos = false;
            audible_seq.store(e.seq, std::memory_order_release);
        }
        actq.push(Activation{e.seq, e.gen, e.kind});  // full: only an event is lost
        wake.post();
    }

    // Drops data/markers older than `fg`; jumps to the first marker of `fg`.
    void flush(uint64_t fg, uint64_t wpos, uint64_t& rp) noexcept {
        while (const Segment* e = segq.peek()) {
            if (e->gen == fg) {
                Segment s = *e;
                segq.pop();
                rp = s.stream_pos;
                c_gen = fg;
                c_fade = 0.0f;
                eq.reset();
                activate(s);
                return;
            }
            if (e->gen > fg) {  // a newer command already: wait for it
                rp = std::max(rp, std::min(e->stream_pos, wpos));
                return;
            }
            segq.pop();
        }
        rp = std::max(rp, wpos);
    }

    void render(float* out, uint32_t frames) noexcept {
        if (frames == 0) return;
        const bool run = run_req.load(std::memory_order_acquire);
        const uint64_t fg = flush_gen.load(std::memory_order_acquire);
        const uint32_t rate = out_rate.load(std::memory_order_relaxed);
        const float fade_step = 1.0f / float(std::max<uint32_t>(1, rate * kFadeMs / 1000));
        const uint64_t mask = ring_frames - 1;
        const float* rb = ring.data();
        uint64_t rp = read_pos.load(std::memory_order_relaxed);
        uint32_t done = 0;
        uint64_t content = 0;

        for (int guard = 0; done < frames && guard < 256; ++guard) {
            const uint64_t wpos = write_pos.load(std::memory_order_acquire);
            if (c_gen != fg && c_fade <= 0.0f) {
                flush(fg, wpos, rp);
                if (c_gen != fg) break;  // new audio not there yet
                continue;
            }
            uint64_t limit = wpos;
            while (const Segment* e = segq.peek()) {
                if (c_gen == fg) {
                    if (e->gen < c_gen) {
                        segq.pop();
                        continue;
                    }
                    if (e->gen == c_gen && e->stream_pos <= rp) {
                        Segment s = *e;
                        segq.pop();
                        activate(s);
                        continue;
                    }
                } else if (e->gen < fg && e->stream_pos <= rp) {
                    segq.pop();  // stale boundary passed while fading out
                    continue;
                }
                limit = std::min(limit, e->stream_pos);
                break;
            }
            const bool live = c_gen == fg && !c_eos;
            const float target = (run && live) ? 1.0f : 0.0f;
            uint64_t avail = (limit > rp && (live || c_gen != fg)) ? limit - rp : 0;
            if (avail == 0) {
                if (c_gen != fg) {
                    c_fade = 0.0f;  // old audio exhausted: flush right away
                    continue;
                }
                if (live && run) underruns.fetch_add(1, std::memory_order_relaxed);
                break;
            }
            if (c_fade <= 0.0f && target <= 0.0f) break;  // faded out: silence, keep data

            uint32_t n = uint32_t(std::min<uint64_t>(frames - done, avail));
            if (c_fade != target) {
                uint32_t steps = uint32_t(std::ceil(std::fabs(target - c_fade) / fade_step));
                n = std::min(n, std::max<uint32_t>(1, steps));
            }
            // Copy (two parts if wrapping).
            float* o = out + size_t(done) * kOutChannels;
            uint64_t idx = rp & mask;
            uint64_t first = std::min<uint64_t>(n, ring_frames - idx);
            std::memcpy(o, rb + idx * kOutChannels, size_t(first) * kOutChannels * sizeof(float));
            if (first < n) std::memcpy(o + first * kOutChannels, rb, size_t(n - first) * kOutChannels * sizeof(float));
            if (c_fade != target) {
                // Fade-in: step then apply (first frame > 0); fade-out: apply
                // then step (last frame > 0). No frame is consumed at gain 0.
                float g = c_fade;
                if (target > g) {
                    for (uint32_t i = 0; i < n; ++i) {
                        g = std::min(target, g + fade_step);
                        o[2 * i] *= g;
                        o[2 * i + 1] *= g;
                    }
                } else {
                    for (uint32_t i = 0; i < n; ++i) {
                        o[2 * i] *= g;
                        o[2 * i + 1] *= g;
                        g = std::max(target, g - fade_step);
                    }
                }
                c_fade = g;
            }
            rp += n;
            done += n;
            content += n;
        }
        if (done < frames) {
            std::memset(out + size_t(done) * kOutChannels, 0, size_t(frames - done) * kOutChannels * sizeof(float));
            if (c_gen == fg) c_fade = 0.0f;  // silence: next audio fades in
        }
        read_pos.store(rp);

        // Refill request: once per drop below half.
        uint64_t w = write_pos.load();
        uint64_t fill = w > rp ? w - rp : 0;
        if (fill < ring_frames / 2 && !refill_flag.exchange(true)) wake.post();

        // Pause/stop completion (or silent at the end of the stream).
        if (c_fade <= 0.0f && (!run || (c_eos && c_gen == fg))) {
            if (!faded.load(std::memory_order_relaxed)) {
                faded.store(true);
                wake.post();
            }
        } else if (faded.load(std::memory_order_relaxed)) {
            faded.store(false);
        }

        eq.process(out, frames);

        // Visual tap (post-EQ, pre-volume): mono mix of the newest frames.
        if (vis) {
            uint32_t vw = vis_w.load(std::memory_order_relaxed);
            uint32_t skip = frames > kVisualSize ? frames - kVisualSize : 0;
            for (uint32_t i = skip; i < frames; ++i) {
                vis[(vw + i) & (kVisualSize - 1)].store((out[2 * i] + out[2 * i + 1]) * 0.5f,
                                                       std::memory_order_relaxed);
            }
            vis_w.store(vw + frames, std::memory_order_release);
        }

        apply_gain(out, frames, rate);

        // Publish the position clock.
        uint32_t s = clk_seq.load(std::memory_order_relaxed);
        clk_seq.store(s + 1, std::memory_order_relaxed);
        std::atomic_thread_fence(std::memory_order_release);
        clk_pos.store(rp, std::memory_order_relaxed);
        clk_frames.store(content, std::memory_order_relaxed);
        clk_time.store(offline ? 0 : now_ns(), std::memory_order_relaxed);
        clk_seq.store(s + 2, std::memory_order_release);
    }

    void apply_gain(float* out, uint32_t frames, uint32_t rate) noexcept {
        float v = volume_v.load(std::memory_order_relaxed);
        float b = balance_v.load(std::memory_order_relaxed);
        bool m = muted_v.load(std::memory_order_relaxed);
        if (v != last_vol || b != last_bal || m != last_muted) {
            const bool first = last_vol < 0.0f;
            last_vol = v;
            last_bal = b;
            last_muted = m;
            float g = m ? 0.0f : v * v * v;
            // Constant-power pan law normalised to unity at the centre and
            // never boosting: the opposite channel follows cos/sin.
            float l = 1.0f, r = 1.0f;
            if (b != 0.0f) {
                float th = (b + 1.0f) * 0.785398163f;
                l = std::min(1.0f, 1.41421356f * std::cos(th));
                r = std::min(1.0f, 1.41421356f * std::sin(th));
            }
            t_l = g * std::max(0.0f, l);
            t_r = g * std::max(0.0f, r);
            if (first) {
                g_l = t_l;
                g_r = t_r;
                ramp_left = 0;
            } else {
                ramp_left = std::max<uint32_t>(1, rate * kVolumeRampMs / 1000);
                step_l = (t_l - g_l) / float(ramp_left);
                step_r = (t_r - g_r) / float(ramp_left);
            }
        }
        uint32_t i = 0;
        for (; i < frames && ramp_left > 0; ++i) {
            g_l += step_l;
            g_r += step_r;
            if (--ramp_left == 0) {
                g_l = t_l;
                g_r = t_r;
            }
            out[2 * i] *= g_l;
            out[2 * i + 1] *= g_r;
        }
        if (g_l == 1.0f && g_r == 1.0f) return;
        for (; i < frames; ++i) {
            out[2 * i] *= g_l;
            out[2 * i + 1] *= g_r;
        }
    }

    static void data_cb(ma_device* d, void* out, const void*, ma_uint32 frames) {
        auto* self = static_cast<Impl*>(d->pUserData);
        self->render(static_cast<float*>(out), frames);
    }

    static void notify_cb(const ma_device_notification* n) {
        if (!n || !n->pDevice) return;
        auto* self = static_cast<Impl*>(n->pDevice->pUserData);
        if (!self) return;
        if (n->type == ma_device_notification_type_stopped && self->device_should_run.load()) {
            self->device_lost.store(true);
            self->wake.post();
        }
    }

    // Decode thread as the consumer while the device is stopped.
    void consumer_sync() {
        const uint64_t fg = flush_gen.load();
        uint64_t rp = read_pos.load();
        const uint64_t wpos = write_pos.load();
        if (c_gen != fg) flush(fg, wpos, rp);
        if (c_gen == fg) {
            while (const Segment* e = segq.peek()) {
                if (e->gen < c_gen) {
                    segq.pop();
                    continue;
                }
                if (e->gen == c_gen && e->stream_pos <= rp) {
                    Segment s = *e;
                    segq.pop();
                    activate(s);
                    continue;
                }
                break;
            }
        }
        read_pos.store(rp);
    }

    // ==================================================================
    // Device management (decode thread, or init before the thread runs)
    // ==================================================================
    bool find_device_id(const std::string& key, ma_device_id& out) {
        ma_device_info* infos = nullptr;
        ma_uint32 count = 0;
        if (ma_context_get_devices(&ctx, &infos, &count, nullptr, nullptr) != MA_SUCCESS) return false;
        for (ma_uint32 i = 0; i < count; ++i) {
            if (device_key_of(ctx.backend, infos[i].id) == key) {
                out = infos[i].id;
                return true;
            }
        }
        return false;
    }

    bool init_device(const std::string& key, std::string* error) {
        if (offline) return true;
        if (!ctx_ok) {
            if (error) *error = "no audio backend";
            return false;
        }
        std::lock_guard<std::mutex> lock(ctx_mutex);
        ma_device_id id{};
        bool have_id = false;
        if (!key.empty()) {
            have_id = find_device_id(key, id);
            if (!have_id) {
                if (error) *error = "output device not found";
                return false;
            }
        }
        ma_device_config cfg = ma_device_config_init(ma_device_type_playback);
        cfg.playback.format = ma_format_f32;
        cfg.playback.channels = kOutChannels;
        cfg.playback.pDeviceID = have_id ? &id : nullptr;
        cfg.sampleRate = opt.sample_rate;
        cfg.dataCallback = &Impl::data_cb;
        cfg.notificationCallback = &Impl::notify_cb;
        cfg.pUserData = this;
        // Conservative profile, but 50 ms periods rather than its 100 ms
        // default: halves pause/seek latency for 20 wakeups/s.
        cfg.performanceProfile = ma_performance_profile_conservative;
        cfg.periodSizeInMilliseconds = kPeriodMs;
        cfg.noPreSilencedOutputBuffer = MA_TRUE;  // render() writes every sample
        cfg.noClip = MA_TRUE;                     // EQ soft-clips; gains <= 1
        cfg.noFixedSizedCallback = MA_TRUE;       // render() handles any size: no extra copy
        ma_result r = ma_device_init(&ctx, &cfg, &device);
        if (r != MA_SUCCESS) {
            if (error) *error = std::string("cannot open output device: ") + ma_result_description(r);
            return false;
        }
        device_ok = true;
        uint32_t rate = device.sampleRate ? device.sampleRate : 48000;
        out_rate.store(rate);
        return true;
    }

    void uninit_device() {
        if (!device_ok) return;
        device_should_run.store(false);
        ma_device_uninit(&device);
        device_ok = false;
        device_running = false;
        dev_running_pub.store(false);
    }

    bool start_device() {
        if (device_running) return true;
        if (!offline && !device_ok) {
            std::string err;
            if (!init_device(device_key, &err) && (device_key.empty() || !init_device("", &err))) {
                device_failed(err);
                return false;
            }
            on_rate_maybe_changed();
        }
        faded.store(false);
        run_req.store(true);
        device_should_run.store(true);
        if (offline) {
            std::lock_guard<std::mutex> lock(offline_mutex);
            offline_running = true;
        } else {
            ma_result r = ma_device_start(&device);
            if (r != MA_SUCCESS) {
                device_should_run.store(false);
                uninit_device();
                device_failed(std::string("cannot start output device: ") + ma_result_description(r));
                return false;
            }
        }
        device_running = true;
        dev_running_pub.store(true);
        return true;
    }

    void stop_device() {
        if (!device_running) return;
        device_should_run.store(false);
        if (offline) {
            std::lock_guard<std::mutex> lock(offline_mutex);
            offline_running = false;
        } else {
            ma_device_stop(&device);
        }
        device_running = false;
        dev_running_pub.store(false);
        c_fade = 0.0f;
        fade_deadline = 0;
    }

    void device_failed(const std::string& why) {
        {
            std::lock_guard<std::mutex> lock(cmd_mutex);
            if (get_state() == PlayState::Playing) state.store(int(PlayState::Paused));
            run_req.store(false);
        }
        emit(EngineEvent::Type::DeviceError, 0, why.empty() ? "audio output device error" : why);
    }

    // After a device (re)init: if the output rate changed, the ring content
    // is at the wrong rate. Re-decode the audible track from its position.
    uint32_t ring_rate = 0;
    void on_rate_maybe_changed() {
        const uint32_t rate = out_rate.load();
        if (rate == ring_rate) return;
        double pos = 0;
        uint64_t aseq = audible_seq.load();
        bool have = get_state() != PlayState::Stopped && aseq != 0 && current_position(pos);
        ring_rate = rate;
        eq.set_format(rate, kOutChannels);
        // The device is stopped here, so we own the consumer side.
        uint64_t gen;
        {
            std::lock_guard<std::mutex> lock(cmd_mutex);
            gen = flush_gen.fetch_add(1) + 1;
        }
        uint64_t rp = read_pos.load();
        flush(gen, write_pos.load(), rp);
        read_pos.store(rp);
        alloc_ring(rate);
        if (conv_ok) {
            ma_data_converter_uninit(&conv, nullptr);
            conv_ok = false;
        }
        conv_out_rate = 0;
        prod_gen = gen;
        if (have) handle_seek(pos, aseq, gen);
        else close_source();
    }

    void handle_set_device(const std::string& key) {
        bool ok = true;
        if (!offline) {
            if (device_running) {
                // Fade out before switching (bounded wait).
                run_req.store(false);
                int64_t until = now_ns() + int64_t(kFadeWaitMs) * 1000000;
                while (!faded.load() && now_ns() < until) wake.wait(5);
                stop_device();
            }
            uninit_device();
            std::string err;
            if (init_device(key, &err)) {
                device_key = key;
            } else {
                ok = false;
                emit(EngineEvent::Type::DeviceError, 0, err);
                if (!init_device(device_key, &err) && !init_device("", &err)) device_failed(err);
            }
            if (device_ok) on_rate_maybe_changed();
        }
        std::lock_guard<std::mutex> lock(cmd_mutex);
        device_result = ok;
        device_done_id = device_req_id;
        device_cv.notify_all();
    }

    void handle_device_lost() {
        emit(EngineEvent::Type::DeviceError, 0, "audio output device lost");
        device_should_run.store(false);
        if (!offline && device_ok) ma_device_stop(&device);
        device_running = false;
        dev_running_pub.store(false);
        c_fade = 0.0f;
        uninit_device();
        std::string err;
        if (!init_device(device_key, &err) && !init_device("", &err)) {
            device_failed(err);
            return;
        }
        on_rate_maybe_changed();
    }

    // ==================================================================
    // Producer
    // ==================================================================
    void close_source() {
        cur.dec.reset();
        cur.pending = false;
        src_off = src_len = 0;
    }

    bool setup_converter(uint32_t in_rate, uint32_t in_ch, bool keep_state) {
        const uint32_t orate = out_rate.load();
        if (conv_in_rate == in_rate && conv_in_ch == in_ch && conv_out_rate == orate && (passthrough || conv_ok)) {
            if (!keep_state && conv_ok) ma_data_converter_reset(&conv);
            return true;
        }
        if (conv_ok) {
            ma_data_converter_uninit(&conv, nullptr);
            conv_ok = false;
        }
        conv_in_rate = in_rate;
        conv_in_ch = in_ch;
        conv_out_rate = orate;
        passthrough = in_rate == orate && in_ch == kOutChannels;
        if (passthrough) return true;
        ma_data_converter_config c =
            ma_data_converter_config_init(ma_format_f32, ma_format_f32, in_ch, kOutChannels, in_rate, orate);
        c.resampling.algorithm = ma_resample_algorithm_linear;
        c.resampling.linear.lpfOrder = MA_MAX_FILTER_ORDER;
        if (ma_data_converter_init(&c, nullptr, &conv) != MA_SUCCESS) {
            conv_out_rate = 0;
            return false;
        }
        conv_ok = true;
        try {
            if (srcbuf.size() < kDecodeChunk * in_ch) srcbuf.resize(size_t(kDecodeChunk * in_ch));
        } catch (...) {
            ma_data_converter_uninit(&conv, nullptr);
            conv_ok = false;
            conv_out_rate = 0;
            return false;
        }
        return true;
    }

    uint64_t effective_end(const Source& s) const {
        uint64_t len = s.info.length_frames;
        if (s.end_frame > 0) return len > 0 ? std::min(s.end_frame, len) : s.end_frame;
        return len;
    }

    // Positions the source at `frame` (absolute). Falls back to reading
    // forward when the decoder cannot seek.
    bool seek_source(uint64_t frame) {
        if (cur.dec->seek(frame)) {
            cur.pos = frame;
            return true;
        }
        if (frame < cur.pos) return false;
        std::vector<float> tmp;
        try {
            tmp.resize(size_t(kDecodeChunk * std::max<uint32_t>(1, cur.info.channels)));
        } catch (...) {
            return false;
        }
        while (cur.pos < frame) {
            uint64_t n = cur.dec->read(tmp.data(), std::min<uint64_t>(kDecodeChunk, frame - cur.pos));
            if (n == 0) return false;
            cur.pos += n;
        }
        return true;
    }

    enum class OpenResult { Ok, Failed, AtEnd };

    OpenResult open_source(const EngineTrack& t, double offset, bool keep_converter, std::string& err) {
        close_source();
        std::unique_ptr<Decoder> dec = open_decoder(t.path, &err);
        if (!dec) {
            if (err.empty()) err = "cannot open file";
            return OpenResult::Failed;
        }
        cur.dec = std::move(dec);
        cur.track = t;
        cur.info = cur.dec->info();
        cur.instance = ++instance_counter;
        const double rate = cur.info.sample_rate;
        const double start = sane_seconds(t.start), stop = sane_seconds(t.end);
        offset = sane_seconds(offset);
        cur.start_frame = uint64_t(std::llround(start * rate));
        cur.end_frame = stop > start ? uint64_t(std::llround(stop * rate)) : 0;
        cur.pos = 0;
        const uint64_t len = cur.info.length_frames;
        if (len > 0 && cur.start_frame >= len) {
            err = "CUE start is beyond the end of the file";
            close_source();
            return OpenResult::Failed;
        }
        if (!setup_converter(cur.info.sample_rate, cur.info.channels, keep_converter)) {
            err = "unsupported stream format";
            close_source();
            return OpenResult::Failed;
        }
        uint64_t target = cur.start_frame + (offset > 0 ? uint64_t(std::llround(offset * rate)) : 0);
        uint64_t end = effective_end(cur);
        if (offset > 0 && end > 0 && target >= end) {
            close_source();
            return OpenResult::AtEnd;
        }
        if (target > 0 && !seek_source(target)) {
            if (offset > 0 && cur.start_frame == 0) {
                close_source();
                return OpenResult::AtEnd;
            }
            err = "seek failed";
            close_source();
            return OpenResult::Failed;
        }
        src_off = src_len = 0;
        cur.pending = true;
        cur.pending_kind = SegKind::Track;
        cur.pending_offset = double(target - cur.start_frame) / rate;
        cur.allow_empty = offset > 0;
        return OpenResult::Ok;
    }

    // Opens `t` (following next_track on failures) as the new source.
    // Returns true if `t` itself (not a successor) is now the source.
    bool open_chain(EngineTrack t, double offset, uint64_t gen, bool keep_converter) {
        for (bool first = true;; first = false) {
            if (superseded(gen)) {
                close_source();
                return false;
            }
            std::string err;
            OpenResult r = open_source(t, offset, keep_converter, err);
            if (r == OpenResult::Ok) return first;
            if (r == OpenResult::Failed) {
                emit(EngineEvent::Type::TrackFailed, t.id, err);
                if (++fail_count >= kMaxConsecutiveFailures) {
                    eos_pending = true;
                    return false;
                }
            }
            if (superseded(gen)) return false;
            EngineTrack next;
            if (!ask_next(t.id, next)) {
                eos_pending = true;
                return false;
            }
            t = std::move(next);
            offset = 0;
        }
    }

    bool push_marker(SegKind kind, uint64_t wp) {
        Segment s;
        s.stream_pos = wp;
        s.gen = prod_gen;
        s.kind = kind;
        if (kind != SegKind::Eos) {
            if (segq.full()) return false;
            uint64_t seq = next_seq++;
            {
                std::lock_guard<std::mutex> lock(slot_mutex);
                Slot& sl = slots[seq % kSlotCount];
                sl.seq = seq;
                sl.gen = prod_gen;
                sl.stream_pos = wp;
                sl.instance = cur.instance;
                sl.offset = cur.pending_offset;
                sl.track = cur.track;
                sl.info.codec = cur.info.codec;
                sl.info.sample_rate = cur.info.sample_rate;
                sl.info.channels = cur.info.channels;
                sl.info.bitrate_kbps = cur.info.bitrate_kbps;
                uint64_t end = effective_end(cur);
                sl.info.duration = end > cur.start_frame
                                       ? double(end - cur.start_frame) / cur.info.sample_rate
                                       : 0.0;
            }
            s.seq = seq;
        }
        return segq.push(s);
    }

    // Current source reached its end (or produced nothing).
    void track_ended() {
        const uint64_t finished = cur.track.id;
        if (cur.pending && !cur.allow_empty) {
            emit(EngineEvent::Type::TrackFailed, finished, "no audio data");
            if (++fail_count >= kMaxConsecutiveFailures) {
                close_source();
                eos_pending = true;
                return;
            }
        }
        close_source();
        EngineTrack next;
        if (!ask_next(finished, next)) {
            eos_pending = true;
            return;
        }
        open_chain(std::move(next), 0, prod_gen, true);
    }

    bool commands_pending() const {
        return cmd_seq.load(std::memory_order_relaxed) != snapshot_seq || device_lost.load(std::memory_order_relaxed);
    }

    void fill() {
        const uint64_t mask = ring_frames - 1;
        for (int guard = 0; guard < 100000; ++guard) {
            if (eos_pending) {
                if (!segq.full()) {
                    Segment s;
                    s.stream_pos = write_pos.load();
                    s.gen = prod_gen;
                    s.kind = SegKind::Eos;
                    segq.push(s);
                    eos_pending = false;
                }
                return;
            }
            if (!cur.dec) return;
            if (commands_pending()) return;
            const uint64_t wp = write_pos.load(std::memory_order_relaxed);
            uint64_t rp = read_pos.load();
            uint64_t freef = ring_frames - (wp - rp);
            // The last quarter of the ring is reserved for the start of a new
            // generation (play/seek while playing): its first frames are then
            // already in the ring when the callback finishes fading out the
            // old audio and flushes, so the switch costs no extra silence.
            const uint64_t reserve = cur.pending ? kMinWrite : ring_frames / 4;
            if (freef < reserve + (cur.pending ? 0 : kMinWrite)) {
                refill_flag.store(false);
                rp = read_pos.load();
                if (ring_frames - (wp - rp) < ring_frames / 2) return;  // callback will post
                continue;
            }
            if (cur.pending && segq.full()) return;  // consumer pops on activation
            // A new generation's first chunk takes at most half of the free
            // space, so several quick commands (seek-bar dragging) each get
            // their start into the ring.
            uint64_t writable = cur.pending ? std::max<uint64_t>(kMinWrite, freef / 2) : freef - reserve;
            uint64_t contiguous = std::min<uint64_t>(writable, ring_frames - (wp & mask));
            const uint64_t end = effective_end(cur);
            uint64_t remaining = end > 0 ? (end > cur.pos ? end - cur.pos : 0) : UINT64_MAX;
            float* dst = ring.data() + (wp & mask) * kOutChannels;
            if (passthrough) {
                uint64_t want = std::min<uint64_t>({contiguous, kDecodeChunk * 2, remaining});
                uint64_t n = want ? cur.dec->read(dst, want) : 0;
                if (n == 0) {
                    track_ended();
                    continue;
                }
                cur.pos += n;
                if (cur.pending) {
                    push_marker(cur.pending_kind, wp);
                    cur.pending = false;
                }
                write_pos.store(wp + n);
            } else {
                if (src_off == src_len) {
                    uint64_t want = std::min<uint64_t>(kDecodeChunk, remaining);
                    uint64_t n = want ? cur.dec->read(srcbuf.data(), want) : 0;
                    if (n == 0) {
                        track_ended();
                        continue;
                    }
                    cur.pos += n;
                    src_off = 0;
                    src_len = n;
                }
                ma_uint64 in = src_len - src_off, outn = contiguous;
                ma_data_converter_process_pcm_frames(&conv, srcbuf.data() + src_off * conv_in_ch, &in, dst, &outn);
                src_off += in;
                if (outn > 0) {
                    if (cur.pending) {
                        push_marker(cur.pending_kind, wp);
                        cur.pending = false;
                    }
                    write_pos.store(wp + outn);
                } else if (in == 0) {
                    return;  // converter stalled (cannot happen with free space); avoid spinning
                }
            }
        }
    }

    // ==================================================================
    // Commands (decode thread)
    // ==================================================================
    void handle_play(const PlayReq& req, uint64_t gen) {
        close_source();
        eos_pending = false;
        prod_gen = gen;
        fail_count = 0;
        last_play_track = req.track;
        last_play_gen = gen;
        last_play_instance = 0;
        if (open_chain(req.track, sane_seconds(req.offset), gen, false) && cur.dec) last_play_instance = cur.instance;
    }

    void handle_seek(double pos, uint64_t captured_seq, uint64_t gen) {
        prod_gen = gen;
        eos_pending = false;
        pos = sane_seconds(pos);
        // The track to seek in: the one audible when seek() was called...
        Slot target;
        bool have = false;
        {
            std::lock_guard<std::mutex> lock(slot_mutex);
            for (uint64_t s : {captured_seq, audible_seq.load()}) {
                const Slot& sl = slots[s % kSlotCount];
                if (s != 0 && sl.seq == s) {
                    target = sl;
                    have = true;
                    break;
                }
            }
        }
        // ...unless a play() newer than that is still on its way to the
        // speakers: then the seek is meant for the new track (which also
        // still has to report TrackStarted).
        const bool use_play = last_play_gen != 0 && (!have || last_play_gen > target.gen);
        uint64_t want_instance;
        EngineTrack want_track;
        SegKind kind = use_play ? SegKind::Track : SegKind::Seek;
        if (use_play) {
            want_instance = last_play_instance;
            want_track = last_play_track;
        } else if (have) {
            want_instance = target.instance;
            want_track = target.track;
        } else if (cur.dec) {
            want_instance = cur.instance;
            want_track = cur.track;
        } else {
            close_source();
            eos_pending = true;  // nothing to seek in
            return;
        }
        if (!cur.dec || cur.instance != want_instance) {
            reopen_at(want_track, pos, gen, kind, use_play);
            return;
        }
        const double rate = cur.info.sample_rate;
        uint64_t frame = cur.start_frame + uint64_t(std::llround(pos * rate));
        const uint64_t end = effective_end(cur);
        if (end > 0 && frame >= end) {
            // Past the end: continue with the next track.
            const uint64_t finished = cur.track.id;
            close_source();
            EngineTrack next;
            if (!ask_next(finished, next)) {
                eos_pending = true;
                return;
            }
            fail_count = 0;
            open_chain(std::move(next), 0, gen, false);
            return;
        }
        if (!seek_source(frame)) {
            // Decoder can't seek there (e.g. backwards): reopen and read up.
            EngineTrack t = cur.track;
            reopen_at(t, pos, gen, kind, use_play);
            return;
        }
        if (conv_ok) ma_data_converter_reset(&conv);
        src_off = src_len = 0;
        if (cur.pending && cur.pending_kind == SegKind::Track) kind = SegKind::Track;  // never started yet
        cur.pending = true;
        cur.pending_kind = kind;
        cur.pending_offset = double(frame - cur.start_frame) / rate;
        cur.allow_empty = true;
    }

    void reopen_at(const EngineTrack& t, double pos, uint64_t gen, SegKind kind, bool is_play) {
        close_source();
        fail_count = 0;
        if (open_chain(t, pos, gen, false) && cur.dec) {
            if (cur.pending) cur.pending_kind = kind;
            if (is_play) last_play_instance = cur.instance;
        }
    }

    void drain_activations() {
        while (const Activation* a = actq.peek()) {
            Activation act = *a;
            actq.pop();
            if (act.kind == SegKind::Eos) {
                finish_gen = act.gen;
            } else if (act.kind == SegKind::Track) {
                uint64_t id = 0;
                bool ok = false;
                {
                    std::lock_guard<std::mutex> lock(slot_mutex);
                    const Slot& sl = slots[act.seq % kSlotCount];
                    if (sl.seq == act.seq) {
                        id = sl.track.id;
                        ok = true;
                    }
                }
                if (ok) emit(EngineEvent::Type::TrackStarted, id);
            }
        }
    }

    void check_finish() {
        if (!finish_gen) return;
        bool finished = false;
        {
            std::lock_guard<std::mutex> lock(cmd_mutex);
            if (flush_gen.load() == *finish_gen && !req_play) {
                if (get_state() != PlayState::Stopped) {
                    state.store(int(PlayState::Stopped));
                    run_req.store(false);
                    finished = true;
                }
            }
        }
        finish_gen.reset();
        if (finished) {
            close_source();
            if (!device_running) audible_seq.store(0);
            emit_state();
            emit(EngineEvent::Type::PlaybackFinished, 0);
        }
    }

    void emit_state() {
        PlayState s = get_state();
        if (s == last_state) return;
        last_state = s;
        emit(EngineEvent::Type::StateChanged, s == PlayState::Stopped ? 0 : current_id());
    }

    // Returns the wait timeout (ms, -1 = infinite).
    int update_device() {
        const PlayState st = get_state();
        if (st == PlayState::Playing) {
            run_req.store(true);
            fade_deadline = 0;
            if (!device_running) start_device();
            return -1;
        }
        run_req.store(false);
        if (!device_running) {
            if (st == PlayState::Stopped) audible_seq.store(0);
            return -1;
        }
        if (faded.load()) {
            stop_device();
            if (st == PlayState::Stopped) {
                audible_seq.store(0);
                consumer_sync();
            }
            return -1;
        }
        if (offline) return -1;  // tests drive the callback; no safety timeout
        const int64_t now = now_ns();
        if (fade_deadline == 0) fade_deadline = now + int64_t(kFadeWaitMs) * 1000000;
        if (now >= fade_deadline) {
            stop_device();
            return -1;
        }
        return int((fade_deadline - now) / 1000000) + 1;
    }

    void thread_main() {
        thread_id.store(std::this_thread::get_id());
#ifdef _WIN32
        HRESULT hr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
#endif
        for (;;) {
            wake.consume();
            std::optional<PlayReq> play;
            bool seek = false, stop = false, dev = false;
            double seek_pos = 0;
            uint64_t seek_audible = 0, gen = 0;
            std::string dev_key;
            {
                std::lock_guard<std::mutex> lock(cmd_mutex);
                if (quit) break;
                play = std::move(req_play);
                req_play.reset();
                seek = req_seek;
                seek_pos = req_seek_pos;
                seek_audible = req_seek_audible;
                req_seek = false;
                stop = req_stop;
                req_stop = false;
                dev = req_device;
                dev_key = std::move(req_device_key);
                req_device = false;
                gen = flush_gen.load();
                snapshot_seq = cmd_seq.load();
            }
            try {
                if (device_lost.exchange(false)) handle_device_lost();
                if (dev) handle_set_device(dev_key);
                if (stop) {
                    close_source();
                    eos_pending = false;
                    prod_gen = gen;
                    last_play_gen = 0;
                }
                if (play) handle_play(*play, gen);
                else if (seek) handle_seek(seek_pos, seek_audible, gen);
                processed_seq.store(snapshot_seq);
                emit_state();
                if (!device_running) consumer_sync();
                fill();
                if (!device_running) consumer_sync();
                drain_activations();
                check_finish();
            } catch (...) {
                // Out of memory somewhere in the producer: drop the source.
                close_source();
            }
            int timeout = -1;
            try {
                timeout = update_device();
                if (!device_running) {
                    consumer_sync();
                    drain_activations();
                    check_finish();
                }
                emit_state();
            } catch (...) {
                close_source();
            }
            if (cmd_seq.load() != snapshot_seq || !actq.empty() || device_lost.load()) continue;
            producer_idle.store(true);
            if (!wake.pending()) wake.wait(timeout);
            producer_idle.store(false);
        }
        // Shutdown: short fade, then stop.
        if (device_running) {
            run_req.store(false);
            if (!offline) {
                int64_t until = now_ns() + 60 * 1000000LL;
                while (!faded.load() && now_ns() < until) wake.wait(5);
            }
            stop_device();
        }
        close_source();
        if (conv_ok) {
            ma_data_converter_uninit(&conv, nullptr);
            conv_ok = false;
        }
#ifdef _WIN32
        if (SUCCEEDED(hr)) CoUninitialize();
#endif
    }

    // ==================================================================
    // Queries (any thread)
    // ==================================================================
    bool audible_slot(Slot& out) const {
        uint64_t seq = audible_seq.load(std::memory_order_acquire);
        if (seq == 0) return false;
        std::lock_guard<std::mutex> lock(slot_mutex);
        const Slot& s = slots[seq % kSlotCount];
        if (s.seq != seq) return false;
        out = s;
        return true;
    }

    uint64_t current_id() const {
        Slot s;
        return audible_slot(s) ? s.track.id : 0;
    }

    bool current_position(double& pos) const {
        uint64_t seq = audible_seq.load(std::memory_order_acquire);
        if (seq == 0) return false;
        uint64_t stream_pos, gen;
        double offset, duration;
        {
            std::lock_guard<std::mutex> lock(slot_mutex);
            const Slot& s = slots[seq % kSlotCount];
            if (s.seq != seq) return false;
            stream_pos = s.stream_pos;
            gen = s.gen;
            offset = s.offset;
            duration = s.info.duration;
        }
        if (seek_override_gen.load() > gen) {
            pos = seek_override_pos.load();
            return true;
        }
        const uint32_t rate = out_rate.load();
        uint64_t frames;
        if (offline || !dev_running_pub.load()) {
            frames = read_pos.load();
        } else {
            uint64_t p, n;
            int64_t t;
            for (;;) {
                uint32_t s1 = clk_seq.load(std::memory_order_acquire);
                if (s1 & 1) {
                    std::this_thread::yield();
                    continue;
                }
                p = clk_pos.load(std::memory_order_relaxed);
                n = clk_frames.load(std::memory_order_relaxed);
                t = clk_time.load(std::memory_order_relaxed);
                std::atomic_thread_fence(std::memory_order_acquire);
                if (clk_seq.load(std::memory_order_relaxed) == s1) break;
            }
            // Interpolate within the last callback's chunk: the chunk that
            // was just rendered is (roughly) what is playing now.
            double elapsed = t > 0 ? double(now_ns() - t) * 1e-9 : 0.0;
            uint64_t adv = uint64_t(std::max(0.0, std::min(double(n), elapsed * rate)));
            frames = p - n + adv;
        }
        double sec = frames > stream_pos ? double(frames - stream_pos) / rate : 0.0;
        pos = offset + sec;
        if (duration > 0 && pos > duration) pos = duration;
        return true;
    }

    void stop_all() {
        if (thread.joinable() && std::this_thread::get_id() == thread_id.load()) {
            // shutdown() from inside on_event/next_track: cannot join
            // ourselves. Ask the thread to quit; the owner's later
            // shutdown()/destructor (on another thread) joins it.
            std::lock_guard<std::mutex> lock(cmd_mutex);
            quit = true;
            cmd_seq.fetch_add(1);
            return;
        }
        if (thread.joinable()) {
            {
                std::lock_guard<std::mutex> lock(cmd_mutex);
                quit = true;
                cmd_seq.fetch_add(1);
                device_done_id = device_req_id;
                device_cv.notify_all();
            }
            wake.post();
            thread.join();
        }
        if (device_ok) uninit_device();
        if (ctx_ok) {
            ma_context_uninit(&ctx);
            ctx_ok = false;
        }
        inited = false;
    }
};

// ======================================================================
// Public API
// ======================================================================

AudioEngine::AudioEngine() : impl_(new Impl()) {}
AudioEngine::~AudioEngine() { shutdown(); }

bool AudioEngine::init(Callbacks cb, const Options& opt, std::string* error) {
    Impl& I = *impl_;
    if (I.inited) {
        if (error) *error = "already initialised";
        return false;
    }
    try {
        register_builtin_decoders();  // idempotent
        I.cb = std::move(cb);
        I.opt = opt;
        {
            std::lock_guard<std::mutex> lock(I.cmd_mutex);
            I.quit = false;
        }
        I.offline = opt.offline;
        I.vis.reset(new std::atomic<float>[kVisualSize]);
        for (uint32_t i = 0; i < kVisualSize; ++i) I.vis[i].store(0.0f, std::memory_order_relaxed);
        uint32_t rate = opt.sample_rate ? opt.sample_rate : 48000;
        I.out_rate.store(rate);
        if (!I.offline) {
            ma_backend list[MA_BACKEND_COUNT];
            ma_uint32 count = 0;
            if (opt.null_backend) {
                list[count++] = ma_backend_null;
            } else {
                ma_backend enabled[MA_BACKEND_COUNT];
                size_t n = 0;
                ma_get_enabled_backends(enabled, MA_BACKEND_COUNT, &n);
                // Never fall back to the null backend silently.
                for (size_t i = 0; i < n; ++i) {
                    if (enabled[i] != ma_backend_null) list[count++] = enabled[i];
                }
            }
            ma_context_config cc = ma_context_config_init();
            if (count == 0 || ma_context_init(list, count, &cc, &I.ctx) != MA_SUCCESS) {
                if (error) *error = "no audio backend available";
                return false;
            }
            I.ctx_ok = true;
            std::string err;
            I.device_key = opt.device_key;
            if (!I.init_device(opt.device_key, &err) && !opt.device_key.empty()) {
                I.device_key.clear();
                I.init_device("", &err);
            }
            // No device at all is not fatal: play() retries and reports
            // DeviceError, so the app can still start without audio hardware.
        }
        rate = I.out_rate.load();
        I.ring_rate = rate;
        I.alloc_ring(rate);
        I.eq.set_format(rate, kOutChannels);
        I.inited = true;
        I.thread = std::thread([&I] { I.thread_main(); });
        return true;
    } catch (const std::exception& e) {
        if (error) *error = e.what();
    } catch (...) {
        if (error) *error = "engine initialisation failed";
    }
    I.stop_all();
    return false;
}

void AudioEngine::shutdown() {
    if (impl_) impl_->stop_all();
}

void AudioEngine::play(const EngineTrack& t, double offset) {
    Impl& I = *impl_;
    if (!I.inited) return;
    {
        std::lock_guard<std::mutex> lock(I.cmd_mutex);
        try {
            I.req_play = Impl::PlayReq{t, sane_seconds(offset)};
        } catch (...) {
            return;
        }
        I.req_stop = false;
        I.req_seek = false;
        I.flush_gen.fetch_add(1);
        I.state.store(int(PlayState::Playing));
        I.run_req.store(true);
        I.cmd_seq.fetch_add(1);
    }
    I.wake.post();
}

void AudioEngine::pause() {
    Impl& I = *impl_;
    if (!I.inited) return;
    {
        std::lock_guard<std::mutex> lock(I.cmd_mutex);
        if (I.get_state() != PlayState::Playing) return;
        I.state.store(int(PlayState::Paused));
        I.run_req.store(false);
        I.cmd_seq.fetch_add(1);
    }
    I.wake.post();
}

void AudioEngine::resume() {
    Impl& I = *impl_;
    if (!I.inited) return;
    {
        std::lock_guard<std::mutex> lock(I.cmd_mutex);
        if (I.get_state() != PlayState::Paused) return;
        I.state.store(int(PlayState::Playing));
        I.run_req.store(true);
        I.cmd_seq.fetch_add(1);
    }
    I.wake.post();
}

void AudioEngine::toggle_pause() {
    PlayState s = state();
    if (s == PlayState::Playing) pause();
    else if (s == PlayState::Paused) resume();
}

void AudioEngine::stop() {
    Impl& I = *impl_;
    if (!I.inited) return;
    {
        std::lock_guard<std::mutex> lock(I.cmd_mutex);
        I.req_play.reset();
        I.req_seek = false;
        I.req_stop = true;
        I.flush_gen.fetch_add(1);
        I.state.store(int(PlayState::Stopped));
        I.run_req.store(false);
        I.cmd_seq.fetch_add(1);
    }
    I.wake.post();
}

void AudioEngine::seek(double seconds) {
    Impl& I = *impl_;
    if (!I.inited || std::isnan(seconds)) return;
    seconds = sane_seconds(seconds);
    {
        std::lock_guard<std::mutex> lock(I.cmd_mutex);
        if (I.get_state() == PlayState::Stopped) return;
        if (I.req_play) {
            I.req_play->offset = seconds;
        } else {
            I.req_seek = true;
            I.req_seek_pos = seconds;
            I.req_seek_audible = I.audible_seq.load();
        }
        uint64_t gen = I.flush_gen.fetch_add(1) + 1;
        I.seek_override_pos.store(seconds);
        I.seek_override_gen.store(gen);
        I.cmd_seq.fetch_add(1);
    }
    I.wake.post();
}

PlayState AudioEngine::state() const { return impl_->get_state(); }

uint64_t AudioEngine::current_id() const {
    if (impl_->get_state() == PlayState::Stopped) return 0;
    return impl_->current_id();
}

double AudioEngine::position() const {
    if (impl_->get_state() == PlayState::Stopped) return 0.0;
    double p = 0;
    return impl_->current_position(p) ? p : 0.0;
}

double AudioEngine::duration() const {
    if (impl_->get_state() == PlayState::Stopped) return 0.0;
    Slot s;
    return impl_->audible_slot(s) ? s.info.duration : 0.0;
}

StreamInfo AudioEngine::stream_info() const {
    if (impl_->get_state() == PlayState::Stopped) return {};
    Slot s;
    return impl_->audible_slot(s) ? s.info : StreamInfo{};
}

void AudioEngine::set_volume(float v) {
    if (!(v == v)) return;
    impl_->volume_v.store(std::clamp(v, 0.0f, 1.0f), std::memory_order_relaxed);
}
float AudioEngine::volume() const { return impl_->volume_v.load(std::memory_order_relaxed); }
void AudioEngine::set_muted(bool m) { impl_->muted_v.store(m, std::memory_order_relaxed); }
bool AudioEngine::muted() const { return impl_->muted_v.load(std::memory_order_relaxed); }
void AudioEngine::set_balance(float b) {
    if (!(b == b)) return;
    impl_->balance_v.store(std::clamp(b, -1.0f, 1.0f), std::memory_order_relaxed);
}
void AudioEngine::set_eq(const dsp::EqSettings& eq) { impl_->eq.set_settings(eq); }

uint32_t AudioEngine::visual_samples(float* out, size_t n) const {
    const Impl& I = *impl_;
    if (!out || n == 0 || !I.vis || I.get_state() != PlayState::Playing) return 0;
    size_t m = std::min<size_t>(n, kVisualSize);
    if (m < n) std::fill(out, out + (n - m), 0.0f);
    uint32_t w = I.vis_w.load(std::memory_order_acquire);
    float* o = out + (n - m);
    // The callback may overwrite the oldest samples while we copy; a torn
    // read only affects one visual frame, so no synchronisation beyond the
    // index is used.
    for (size_t i = 0; i < m; ++i) {
        o[i] = I.vis[(w - uint32_t(m) + uint32_t(i)) & (kVisualSize - 1)].load(std::memory_order_relaxed);
    }
    return I.out_rate.load();
}

std::vector<OutputDevice> AudioEngine::list_devices() {
    std::vector<OutputDevice> out;
    Impl& I = *impl_;
    if (!I.ctx_ok) return out;
    try {
        std::lock_guard<std::mutex> lock(I.ctx_mutex);
        ma_device_info* infos = nullptr;
        ma_uint32 count = 0;
        if (ma_context_get_devices(&I.ctx, &infos, &count, nullptr, nullptr) != MA_SUCCESS) return out;
        out.reserve(count);
        for (ma_uint32 i = 0; i < count; ++i) {
            OutputDevice d;
            d.name = infos[i].name;
            d.key = device_key_of(I.ctx.backend, infos[i].id);
            d.is_default = infos[i].isDefault != 0;
            out.push_back(std::move(d));
        }
    } catch (...) {
        out.clear();
    }
    return out;
}

bool AudioEngine::set_device(const std::string& key) {
    Impl& I = *impl_;
    if (!I.inited || I.offline) return false;
    std::unique_lock<std::mutex> lock(I.cmd_mutex);
    try {
        I.req_device_key = key;
    } catch (...) {
        return false;
    }
    I.req_device = true;
    uint64_t id = ++I.device_req_id;
    I.cmd_seq.fetch_add(1);
    I.wake.post();
    if (std::this_thread::get_id() == I.thread_id.load()) return true;  // from on_event: can't wait
    I.device_cv.wait_for(lock, std::chrono::seconds(5), [&] { return I.device_done_id >= id || I.quit; });
    return I.device_done_id >= id && I.device_result;
}

size_t AudioEngine::render_offline(float* out, size_t frames) {
    Impl& I = *impl_;
    if (!I.offline || !I.inited) {
        if (out && frames) std::memset(out, 0, frames * kOutChannels * sizeof(float));
        return 0;
    }
    // Wait until the decode thread has handled everything and is idle so
    // that the rendered output is deterministic.
    auto until = std::chrono::steady_clock::now() + std::chrono::seconds(5);
    while (std::chrono::steady_clock::now() < until) {
        if (I.processed_seq.load() == I.cmd_seq.load() && !I.wake.pending() && I.producer_idle.load() &&
            I.processed_seq.load() == I.cmd_seq.load()) {
            break;
        }
        std::this_thread::sleep_for(std::chrono::microseconds(200));
    }
    if (!out || frames == 0) return 0;
    std::lock_guard<std::mutex> lock(I.offline_mutex);
    if (!I.offline_running) {
        std::memset(out, 0, frames * kOutChannels * sizeof(float));
        return 0;
    }
    size_t done = 0;
    while (done < frames) {
        uint32_t n = uint32_t(std::min<size_t>(frames - done, 1u << 20));
        I.render(out + done * kOutChannels, n);
        done += n;
    }
    return frames;
}

uint32_t AudioEngine::output_sample_rate() const { return impl_->out_rate.load(); }

}  // namespace wp
