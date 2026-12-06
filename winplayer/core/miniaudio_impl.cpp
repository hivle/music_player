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

#include <cstdlib>

namespace wp::ma_ext {

void* build_mp3_seek_table(ma_decoder* decoder, uint32_t max_points) {
    if (!decoder || max_points == 0 || decoder->pBackend == nullptr ||
        decoder->pBackendVTable != &g_ma_decoding_backend_vtable_mp3) {
        return nullptr;
    }
    ma_mp3* mp3 = static_cast<ma_mp3*>(decoder->pBackend);
    if (mp3->dr.pSeekPoints != nullptr) return nullptr;  // already has one
    auto* points = static_cast<ma_dr_mp3_seek_point*>(std::calloc(max_points, sizeof(ma_dr_mp3_seek_point)));
    if (!points) return nullptr;
    ma_uint32 count = max_points;
    if (!ma_dr_mp3_calculate_seek_points(&mp3->dr, &count, points) || count == 0 ||
        !ma_dr_mp3_bind_seek_table(&mp3->dr, count, points)) {
        std::free(points);
        return nullptr;
    }
    return points;
}

void free_mp3_seek_table(void* table) { std::free(table); }

}  // namespace wp::ma_ext
