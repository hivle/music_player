// The only translation unit that compiles the miniaudio and stb_vorbis
// implementations. stb_vorbis' declarations must be visible before miniaudio
// so that ma_decoder gets its built-in Vorbis backend; the stb_vorbis
// implementation follows afterwards.

#if defined(__GNUC__)
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wunused-parameter"
#pragma GCC diagnostic ignored "-Wunused-function"
#pragma GCC diagnostic ignored "-Wunused-variable"
#pragma GCC diagnostic ignored "-Wunused-value"
#pragma GCC diagnostic ignored "-Wsign-compare"
#pragma GCC diagnostic ignored "-Wimplicit-fallthrough"
#pragma GCC diagnostic ignored "-Wmissing-field-initializers"
#pragma GCC diagnostic ignored "-Wtype-limits"
#pragma GCC diagnostic ignored "-Wcast-function-type"
#pragma GCC diagnostic ignored "-Wmaybe-uninitialized"
#pragma GCC diagnostic ignored "-Wclass-memaccess"
#pragma GCC diagnostic ignored "-Wshadow"
#pragma GCC diagnostic ignored "-Wstrict-aliasing"
#pragma GCC diagnostic ignored "-Wdouble-promotion"
#elif defined(_MSC_VER)
#pragma warning(push, 1)
#endif

#define STB_VORBIS_HEADER_ONLY
#include "stb_vorbis.c"

#define MINIAUDIO_IMPLEMENTATION
#include "miniaudio_config.h"

#undef STB_VORBIS_HEADER_ONLY
#include "stb_vorbis.c"

#if defined(__GNUC__)
#pragma GCC diagnostic pop
#elif defined(_MSC_VER)
#pragma warning(pop)
#endif

#include <cstdint>
#include <new>
#include <vector>

namespace wp::ma_ext {

namespace {

struct Mp3Index {
    std::vector<uint32_t> ends;  // byte offset just past each MP3 frame
    uint32_t spf = 0;            // PCM frames per MP3 frame (constant)
};

ma_dr_mp3* mp3_of(ma_decoder* decoder) {
    if (!decoder || decoder->pBackend == nullptr || decoder->pBackendVTable != &g_ma_decoding_backend_vtable_mp3) {
        return nullptr;
    }
    ma_dr_mp3* dr = &static_cast<ma_mp3*>(decoder->pBackend)->dr;
    return dr->onSeek ? dr : nullptr;
}

constexpr uint32_t kWarmupFrames = 10;  // > bit reservoir span (511 bytes)

}  // namespace

void* build_mp3_seek_index(ma_decoder* decoder) {
    ma_dr_mp3* dr = mp3_of(decoder);
    if (!dr) return nullptr;
    Mp3Index* idx = new (std::nothrow) Mp3Index();
    if (!idx) return nullptr;
    try {
        if (!ma_dr_mp3_seek_to_start_of_stream(dr)) throw 0;
        idx->ends.reserve(4096);
        for (;;) {
            // NULL output: header parsing only, but the same frame sync as a
            // normal decode from the start.
            ma_uint32 n = ma_dr_mp3_decode_next_frame_ex(dr, nullptr);
            if (n == 0) break;
            if (idx->spf == 0) idx->spf = n;
            else if (n != idx->spf) throw 0;  // mixed frame sizes: unsupported
            uint64_t end = dr->streamCursor - dr->dataSize;
            if (end > UINT32_MAX || (!idx->ends.empty() && end <= idx->ends.back())) throw 0;
            idx->ends.push_back(uint32_t(end));
        }
        if (idx->ends.empty()) throw 0;
        idx->ends.shrink_to_fit();
        return idx;
    } catch (...) {
        delete idx;
        return nullptr;
    }
}

bool mp3_seek(ma_decoder* decoder, void* index, uint64_t frame) {
    ma_dr_mp3* dr = mp3_of(decoder);
    auto* idx = static_cast<Mp3Index*>(index);
    if (!dr || !idx || idx->spf == 0) return false;
    const uint64_t spf = idx->spf;
    const uint64_t total = uint64_t(idx->ends.size()) * spf;
    const uint64_t f = frame / spf;
    if (frame >= total) {
        // At (or past) the end: park after the last frame.
        if (!ma_dr_mp3__on_seek_64(dr, idx->ends.back(), ma_dr_mp3_seek_origin_start)) return false;
        ma_dr_mp3_reset(dr);
        dr->currentPCMFrame = total;
    } else {
        if (f < kWarmupFrames) return false;  // near the start: brute force is cheap
        size_t k = size_t(f - kWarmupFrames);  // first frame to decode
        if (!ma_dr_mp3__on_seek_64(dr, idx->ends[k - 1], ma_dr_mp3_seek_origin_start)) return false;
        ma_dr_mp3_reset(dr);
        // Decode (not just parse) the warm-up frames so the bit reservoir and
        // overlap state are right. Frames that lack reservoir data produce
        // no samples and are skipped inside dr_mp3, so frames are identified
        // by their end offset, not by counting.
        size_t last = k - 1;
        for (;;) {
            if (ma_dr_mp3_decode_next_frame_ex(dr, reinterpret_cast<ma_dr_mp3d_sample_t*>(dr->pcmFrames)) == 0) {
                return false;
            }
            const uint64_t end = dr->streamCursor - dr->dataSize;
            while (last + 1 < idx->ends.size() && idx->ends[last + 1] < end) ++last;
            if (last + 1 >= idx->ends.size() || idx->ends[last + 1] != end) return false;
            ++last;  // `last` is the frame just decoded
            if (last == f) break;
            if (last > f) return false;
        }
        const uint32_t off = uint32_t(frame - f * spf);
        dr->currentPCMFrame = frame;
        dr->pcmFramesConsumedInMP3Frame = off;
        dr->pcmFramesRemainingInMP3Frame = uint32_t(spf) - off;
    }
    decoder->readPointerInPCMFrames = frame;
    decoder->inputCacheConsumed = 0;
    decoder->inputCacheRemaining = 0;
    ma_data_converter_reset(&decoder->converter);
    return true;
}

void free_mp3_seek_index(void* index) { delete static_cast<Mp3Index*>(index); }

}  // namespace wp::ma_ext
