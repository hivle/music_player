#pragma once
// Single place that configures miniaudio. Every translation unit that uses
// miniaudio includes this header (never miniaudio.h directly) so that all of
// them see identical declarations; miniaudio_impl.cpp holds the implementation.

#ifndef MA_NO_ENCODING
#define MA_NO_ENCODING
#endif
#ifndef MA_NO_GENERATION
#define MA_NO_GENERATION
#endif
#ifndef MA_NO_ENGINE
#define MA_NO_ENGINE
#endif
#ifndef MA_NO_NODE_GRAPH
#define MA_NO_NODE_GRAPH
#endif
#ifndef MA_NO_RESOURCE_MANAGER
#define MA_NO_RESOURCE_MANAGER
#endif
#ifdef _WIN32
// WASAPI only (+ the null backend for tests): smaller binary, no DirectSound /
// WinMM fallbacks that would hide device problems behind higher latency.
#ifndef MA_ENABLE_ONLY_SPECIFIC_BACKENDS
#define MA_ENABLE_ONLY_SPECIFIC_BACKENDS
#endif
#ifndef MA_ENABLE_WASAPI
#define MA_ENABLE_WASAPI
#endif
#ifndef MA_ENABLE_NULL
#define MA_ENABLE_NULL
#endif
#endif

#include "miniaudio.h"

#ifdef __cplusplus
#include <cstdint>
namespace wp::ma_ext {
// For a decoder whose backend is miniaudio's built-in MP3 decoder: scan the
// file's frame headers (I/O only, no decoding) and bind a seek table with up
// to `max_points` entries, so later seeks decode at most one table interval
// instead of everything from the start. Returns the table, which the caller
// frees with free_mp3_seek_table() AFTER ma_decoder_uninit(); nullptr when not
// applicable or on failure (seeking then stays brute force). The decoder's
// read position is undefined afterwards: seek before reading.
void* build_mp3_seek_table(ma_decoder* decoder, uint32_t max_points);
void free_mp3_seek_table(void* table);
}  // namespace wp::ma_ext
#endif
