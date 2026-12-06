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
// Sample-accurate fast seeking for miniaudio's built-in MP3 decoder (its own
// seek-table path is inaccurate because its leading frames are parsed
// without being decoded, leaving the bit reservoir empty).
//
// build_mp3_seek_index() scans the frame headers once (I/O only, no
// decoding; ~4 bytes of memory per frame) and returns an index, or nullptr
// if `decoder` is not an MP3 decoder or the stream is unsuitable. The
// decoder's position is undefined afterwards: seek before reading.
// mp3_seek() positions `decoder` at `frame` by decoding ~10 frames before it;
// returns false if that was not possible (then use ma_decoder_seek).
void* build_mp3_seek_index(ma_decoder* decoder);
bool mp3_seek(ma_decoder* decoder, void* index, uint64_t frame);
void free_mp3_seek_index(void* index);
}  // namespace wp::ma_ext
#endif
