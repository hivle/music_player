#pragma once
// Decoder interface and registry.

#include <cstdint>
#include <memory>
#include <string>
#include <string_view>
#include <vector>

namespace wp {

struct DecoderInfo {
    uint32_t sample_rate = 0;
    uint32_t channels = 0;
    uint64_t length_frames = 0;  // 0 = unknown
    int bitrate_kbps = 0;        // 0 = unknown
    std::string codec;           // "MP3", "FLAC", "WAV", "OGG", "AAC", "ALAC", "WMA", ...
};

// Produces interleaved float32 frames at the file's native rate/channels.
// Not thread-safe; used by one thread at a time.
class Decoder {
public:
    virtual ~Decoder() = default;
    virtual const DecoderInfo& info() const = 0;
    // Read up to `frames` frames into `out` (frames * channels floats).
    // Returns frames read; 0 = end of stream (or unrecoverable error).
    virtual uint64_t read(float* out, uint64_t frames) = 0;
    // Seek to an absolute frame. Returns false if unsupported/failed.
    virtual bool seek(uint64_t frame) = 0;
};

using DecoderFactory = std::unique_ptr<Decoder> (*)(const std::string& utf8_path, std::string* error);

// Register a factory for the given lower-case extensions (".mp3"). For a file,
// factories matching its extension are tried in descending priority; if all
// fail, every other factory is tried (files with wrong extensions).
void register_decoder(const char* name, DecoderFactory factory,
                      const std::vector<std::string>& extensions, int priority);

std::unique_ptr<Decoder> open_decoder(const std::string& utf8_path, std::string* error = nullptr);

std::vector<std::string> supported_extensions();     // lower-case, with dot, sorted unique
bool is_supported_audio(std::string_view path);      // by extension

// miniaudio built-ins (MP3, FLAC, WAV) + stb_vorbis (OGG). Priority 100.
void register_builtin_decoders();

#ifdef _WIN32
// Media Foundation (IMFSourceReader): .m4a .aac .mp4 .alac .wma (priority 100)
// and .ogg .opus .flac .mp3 .wav as fallback (priority 10). Requires
// MFStartup — the factory handles that lazily and per thread (COM).
void register_media_foundation_decoder();
#endif

}  // namespace wp
