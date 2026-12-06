// Decoder registry + miniaudio built-in decoders (dr_mp3, dr_flac, dr_wav,
// stb_vorbis via ma_decoder).

#include "decoder.h"

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <mutex>
#include <new>

#include "miniaudio_config.h"
#include "paths.h"

namespace wp {

namespace {

struct Entry {
    std::string name;
    DecoderFactory factory = nullptr;
    std::vector<std::string> extensions;  // lower-case, with dot
    int priority = 0;
    uint64_t order = 0;  // registration order: stable tie-break
};

struct Registry {
    std::mutex mutex;
    std::vector<Entry> entries;
    uint64_t next_order = 0;
};

Registry& registry() {
    static Registry r;
    return r;
}

std::string normalise_ext(std::string_view e) {
    std::string out;
    out.reserve(e.size() + 1);
    if (e.empty() || e[0] != '.') out.push_back('.');
    for (char c : e) out.push_back((c >= 'A' && c <= 'Z') ? char(c - 'A' + 'a') : c);
    return out;
}

// Extension of the last path component, lower-cased ASCII; "" if none.
// Cheap (no allocation beyond the result) because is_supported_audio() runs
// for every file of a folder scan.
std::string ext_of(std::string_view path) {
    size_t slash = path.find_last_of("/\\");
    size_t start = slash == std::string_view::npos ? 0 : slash + 1;
    size_t dot = path.find_last_of('.');
    if (dot == std::string_view::npos || dot < start || dot + 1 >= path.size() || dot == start) return {};
    return normalise_ext(path.substr(dot));
}

bool has_ext(const Entry& e, const std::string& ext) {
    return std::find(e.extensions.begin(), e.extensions.end(), ext) != e.extensions.end();
}

// --------------------------------------------------------------------------
// miniaudio decoder
// --------------------------------------------------------------------------

const char* codec_name(ma_encoding_format f) {
    switch (f) {
        case ma_encoding_format_mp3: return "MP3";
        case ma_encoding_format_flac: return "FLAC";
        case ma_encoding_format_wav: return "WAV";
        case ma_encoding_format_vorbis: return "OGG";
        default: return "";
    }
}

// Gapless information of an MP3 file: the Xing/Info (or VBRI) frame that
// encoders put first is decoded by dr_mp3 as one frame of silence, and LAME's
// encoder delay / padding are not trimmed, so both are handled here.
struct Mp3Gapless {
    uint64_t skip = 0;    // leading decoder frames to drop
    uint64_t length = 0;  // exact length in frames after trimming; 0 = unknown
};

FILE* open_read(const std::string& path) {
#ifdef _WIN32
    return _wfopen(paths::to_path(path).c_str(), L"rb");
#else
    return std::fopen(path.c_str(), "rb");
#endif
}

uint32_t be32(const unsigned char* p) {
    return (uint32_t(p[0]) << 24) | (uint32_t(p[1]) << 16) | (uint32_t(p[2]) << 8) | p[3];
}

Mp3Gapless read_mp3_gapless(const std::string& path) {
    Mp3Gapless g;
    FILE* f = open_read(path);
    if (!f) return g;
    unsigned char buf[4096];
    long start = 0;
    // Skip ID3v2 tags (there may be several, e.g. after an edit).
    for (int i = 0; i < 4; ++i) {
        if (std::fseek(f, start, SEEK_SET) != 0 || std::fread(buf, 1, 10, f) != 10) break;
        if (std::memcmp(buf, "ID3", 3) != 0 || ((buf[6] | buf[7] | buf[8] | buf[9]) & 0x80)) break;
        long size = (long(buf[6]) << 21) | (long(buf[7]) << 14) | (long(buf[8]) << 7) | long(buf[9]);
        start += 10 + size + ((buf[5] & 0x10) ? 10 : 0);
    }
    size_t n = 0;
    if (std::fseek(f, start, SEEK_SET) == 0) n = std::fread(buf, 1, sizeof(buf), f);
    std::fclose(f);
    static const int kRates[4][3] = {{11025, 12000, 8000}, {0, 0, 0}, {22050, 24000, 16000}, {44100, 48000, 32000}};
    for (size_t i = 0; i + 4 <= n; ++i) {
        const unsigned char* h = buf + i;
        if (h[0] != 0xFF || (h[1] & 0xE0) != 0xE0) continue;
        int version = (h[1] >> 3) & 3;  // 3 = MPEG1, 2 = MPEG2, 0 = MPEG2.5
        int layer = (h[1] >> 1) & 3;    // 1 = Layer III
        int br = h[2] >> 4, sr = (h[2] >> 2) & 3;
        if (version == 1 || layer != 1 || br == 0 || br == 15 || sr == 3 || kRates[version][sr] == 0) continue;
        bool mono = (h[3] >> 6) == 3;
        bool mpeg1 = version == 3;
        uint64_t spf = mpeg1 ? 1152 : 576;
        size_t side = mpeg1 ? (mono ? 17 : 32) : (mono ? 9 : 17);
        for (size_t crc : {size_t(0), size_t(2)}) {
            size_t x = i + 4 + crc + side;
            if (x + 8 > n) break;
            if (std::memcmp(buf + x, "Xing", 4) != 0 && std::memcmp(buf + x, "Info", 4) != 0) continue;
            uint32_t flags = be32(buf + x + 4);
            size_t k = x + 8;
            uint64_t frames = 0;
            if (flags & 1) {
                if (k + 4 > n) return g;
                frames = be32(buf + k);
                k += 4;
            }
            if (flags & 2) k += 4;
            if (flags & 4) k += 100;
            if (flags & 8) k += 4;
            g.skip = spf;  // the Info frame itself
            uint64_t delay = 0, padding = 0;
            bool lame = false;
            if (k + 24 <= n) {
                lame = true;  // encoder string: "LAME3.100", "Lavc60.31", ...
                for (size_t c = 0; c < 4; ++c) lame = lame && buf[k + c] >= 0x20 && buf[k + c] < 0x7F;
                if (lame) {
                    delay = (uint64_t(buf[k + 21]) << 4) | (buf[k + 22] >> 4);
                    padding = (uint64_t(buf[k + 22] & 0x0F) << 8) | buf[k + 23];
                }
            }
            uint64_t total = frames * spf;
            if (lame && total > delay + padding) {
                g.skip += delay + 529;  // 529 = decoder delay of the MDCT/filterbank
                g.length = total - delay - padding;
            } else if (total > 0) {
                g.length = total;
            }
            return g;
        }
        // VBRI (Fraunhofer) header: always 32 bytes after the frame header.
        if (i + 4 + 32 + 18 <= n && std::memcmp(buf + i + 36, "VBRI", 4) == 0) {
            g.skip = spf;
            g.length = uint64_t(be32(buf + i + 36 + 14)) * spf;
        }
        return g;  // first valid frame header decides
    }
    return g;
}

class MaDecoder final : public Decoder {
public:
    MaDecoder() = default;
    ~MaDecoder() override {
        if (inited_) ma_decoder_uninit(&dec_);
        if (seek_index_) ma_ext::free_mp3_seek_index(seek_index_);
    }
    MaDecoder(const MaDecoder&) = delete;
    MaDecoder& operator=(const MaDecoder&) = delete;

    bool open(const std::string& path, ma_encoding_format fmt) {
        ma_decoder_config cfg = ma_decoder_config_init(ma_format_f32, 0, 0);
        cfg.encodingFormat = fmt;
#ifdef _WIN32
        std::filesystem::path p = paths::to_path(path);
        ma_result r = ma_decoder_init_file_w(p.c_str(), &cfg, &dec_);
#else
        ma_result r = ma_decoder_init_file(path.c_str(), &cfg, &dec_);
#endif
        if (r != MA_SUCCESS) return false;
        inited_ = true;
        ma_format f = ma_format_unknown;
        ma_uint32 ch = 0, rate = 0;
        if (ma_decoder_get_data_format(&dec_, &f, &ch, &rate, nullptr, 0) != MA_SUCCESS || ch == 0 ||
            rate == 0 || f != ma_format_f32) {
            return false;
        }
        info_.sample_rate = rate;
        info_.channels = ch;
        info_.codec = codec_name(fmt);
        mp3_ = fmt == ma_encoding_format_mp3;
        if (mp3_) {
            Mp3Gapless g = read_mp3_gapless(path);
            skip_ = g.skip;
            limit_ = g.length;
            if (skip_ > 0 && ma_decoder_seek_to_pcm_frame(&dec_, skip_) != MA_SUCCESS) return false;
        }
        if (limit_ == 0) {
            // Exact for WAV/FLAC/Vorbis (header); a header scan for MP3
            // without a Xing/Info frame.
            ma_uint64 len = 0;
            if (ma_decoder_get_length_in_pcm_frames(&dec_, &len) == MA_SUCCESS && len > skip_) limit_ = len - skip_;
        }
        info_.length_frames = limit_;
        int64_t size = 0, mtime = 0;
        if (limit_ > 0 && paths::file_stat(path, size, mtime) && size > 0) {
            double secs = double(limit_) / rate;
            long kbps = std::lround(double(size) * 8.0 / secs / 1000.0);
            info_.bitrate_kbps = int(std::clamp(kbps, 0L, 100000L));
        }
        return true;
    }

    const DecoderInfo& info() const override { return info_; }

    uint64_t read(float* out, uint64_t frames) override {
        if (frames == 0 || !out || failed_) return 0;
        if (limit_ > 0) {
            if (pos_ >= limit_) return 0;
            frames = std::min(frames, limit_ - pos_);
        }
        ma_uint64 got = 0;
        ma_result r = ma_decoder_read_pcm_frames(&dec_, out, frames, &got);
        if (r != MA_SUCCESS && r != MA_AT_END) failed_ = got == 0;
        pos_ += got;
        return got;
    }

    bool seek(uint64_t frame) override {
        if (limit_ > 0 && frame > limit_) frame = limit_;
        if (mp3_) {
            // dr_mp3 seeks by decoding everything from the start (or from
            // the current position): ~1 ms per second of audio. Short forward
            // hops stay brute force; anything else uses a frame index built
            // once (header scan) and decodes only ~10 frames.
            const bool short_hop = frame >= pos_ && frame - pos_ <= uint64_t(info_.sample_rate) * 2;
            if (!short_hop && !seek_index_tried_) {
                seek_index_tried_ = true;
                seek_index_ = ma_ext::build_mp3_seek_index(&dec_);
            }
            if (!short_hop && seek_index_ && ma_ext::mp3_seek(&dec_, seek_index_, frame + skip_)) {
                pos_ = frame;
                failed_ = false;
                return true;
            }
        }
        if (ma_decoder_seek_to_pcm_frame(&dec_, frame + skip_) != MA_SUCCESS) return false;
        pos_ = frame;
        failed_ = false;
        return true;
    }

private:
    ma_decoder dec_{};
    bool inited_ = false;
    bool mp3_ = false;
    bool failed_ = false;
    bool seek_index_tried_ = false;
    void* seek_index_ = nullptr;  // MP3 frame index (ma_ext), built on first long seek
    uint64_t skip_ = 0;   // leading frames hidden from the caller (MP3 gapless)
    uint64_t limit_ = 0;  // length in caller frames; 0 = unknown
    uint64_t pos_ = 0;    // caller frame position
    DecoderInfo info_;
};

ma_encoding_format format_for_ext(const std::string& ext) {
    if (ext == ".mp3") return ma_encoding_format_mp3;
    if (ext == ".flac") return ma_encoding_format_flac;
    if (ext == ".wav" || ext == ".wave" || ext == ".aif" || ext == ".aiff") return ma_encoding_format_wav;
    if (ext == ".ogg" || ext == ".oga") return ma_encoding_format_vorbis;
    return ma_encoding_format_unknown;
}

std::unique_ptr<Decoder> open_miniaudio(const std::string& path, std::string* error) {
    // Try the format the extension suggests first, then the others; MP3 last
    // because its frame-sync search is the most permissive.
    const ma_encoding_format order[] = {ma_encoding_format_wav, ma_encoding_format_flac,
                                        ma_encoding_format_vorbis, ma_encoding_format_mp3};
    ma_encoding_format first = format_for_ext(ext_of(path));
    std::unique_ptr<MaDecoder> d;
    auto attempt = [&](ma_encoding_format f) {
        d.reset(new (std::nothrow) MaDecoder());
        if (d && d->open(path, f)) return true;
        d.reset();
        return false;
    };
    if (first != ma_encoding_format_unknown && attempt(first)) return d;
    for (ma_encoding_format f : order) {
        if (f != first && attempt(f)) return d;
    }
    if (error) *error = "unsupported or corrupt audio file";
    return nullptr;
}

}  // namespace

void register_decoder(const char* name, DecoderFactory factory, const std::vector<std::string>& extensions,
                      int priority) {
    if (!name || !factory) return;
    try {
        Entry e;
        e.name = name;
        e.factory = factory;
        e.priority = priority;
        for (const auto& x : extensions) {
            std::string n = normalise_ext(x);
            if (n.size() > 1 && !has_ext(e, n)) e.extensions.push_back(std::move(n));
        }
        Registry& r = registry();
        std::lock_guard<std::mutex> lock(r.mutex);
        // Re-registering a name replaces it (registration is idempotent).
        for (auto& old : r.entries) {
            if (old.name == e.name) {
                e.order = old.order;
                old = std::move(e);
                return;
            }
        }
        e.order = r.next_order++;
        r.entries.push_back(std::move(e));
    } catch (...) {
    }
}

std::unique_ptr<Decoder> open_decoder(const std::string& utf8_path, std::string* error) {
    try {
        if (utf8_path.empty() || !paths::is_file(utf8_path)) {
            if (error) *error = "file not found";
            return nullptr;
        }
        const std::string ext = ext_of(utf8_path);
        std::vector<std::pair<DecoderFactory, bool>> order;  // (factory, matches extension)
        {
            Registry& r = registry();
            std::lock_guard<std::mutex> lock(r.mutex);
            std::vector<const Entry*> sorted;
            sorted.reserve(r.entries.size());
            for (const auto& e : r.entries) sorted.push_back(&e);
            std::stable_sort(sorted.begin(), sorted.end(), [&](const Entry* a, const Entry* b) {
                bool ma = has_ext(*a, ext), mb = has_ext(*b, ext);
                if (ma != mb) return ma;
                if (a->priority != b->priority) return a->priority > b->priority;
                return a->order < b->order;
            });
            for (const Entry* e : sorted) {
                // A factory is tried once even if it is registered under
                // several names (e.g. the fallback list repeats it).
                bool dup = false;
                for (const auto& o : order) dup = dup || o.first == e->factory;
                if (!dup) order.emplace_back(e->factory, has_ext(*e, ext));
            }
        }
        if (order.empty()) {
            if (error) *error = "no decoders registered";
            return nullptr;
        }
        std::string first_error;
        for (const auto& [factory, matches] : order) {
            std::string err;
            std::unique_ptr<Decoder> d;
            try {
                d = factory(utf8_path, &err);
            } catch (...) {
                d.reset();
                err = "decoder error";
            }
            if (d) {
                const DecoderInfo& i = d->info();
                if (i.sample_rate > 0 && i.channels > 0) return d;
                err = "invalid stream format";
            }
            if (first_error.empty() && (matches || !err.empty())) first_error = err;
        }
        if (error) *error = first_error.empty() ? "unsupported audio format" : first_error;
    } catch (...) {
        if (error) *error = "out of memory";
    }
    return nullptr;
}

std::vector<std::string> supported_extensions() {
    std::vector<std::string> out;
    try {
        Registry& r = registry();
        std::lock_guard<std::mutex> lock(r.mutex);
        for (const auto& e : r.entries) out.insert(out.end(), e.extensions.begin(), e.extensions.end());
        std::sort(out.begin(), out.end());
        out.erase(std::unique(out.begin(), out.end()), out.end());
    } catch (...) {
        out.clear();
    }
    return out;
}

bool is_supported_audio(std::string_view path) {
    try {
        std::string ext = ext_of(path);
        if (ext.empty()) return false;
        Registry& r = registry();
        std::lock_guard<std::mutex> lock(r.mutex);
        for (const auto& e : r.entries) {
            if (has_ext(e, ext)) return true;
        }
    } catch (...) {
    }
    return false;
}

void register_builtin_decoders() {
    register_decoder("miniaudio", &open_miniaudio, {".mp3", ".flac", ".wav", ".wave", ".ogg", ".oga", ".aif", ".aiff"},
                     100);
}

}  // namespace wp
