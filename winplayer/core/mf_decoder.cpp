// Media Foundation decoder (Windows): AAC / ALAC / WMA in .m4a/.mp4/.wma and
// a low-priority fallback for formats the built-in decoders reject.
#ifdef _WIN32

#include <windows.h>
#include <mfapi.h>
#include <mferror.h>
#include <mfidl.h>
#include <mfreadwrite.h>
#include <objbase.h>
#include <propidl.h>
#include <wrl/client.h>

#include <algorithm>
#include <cmath>
#include <cstring>
#include <mutex>
#include <new>
#include <vector>

#include "decoder.h"
#include "paths.h"

using Microsoft::WRL::ComPtr;

namespace wp {

namespace {

// Not declared by MinGW's headers.
const GUID kPdAudioEncodingBitrate = {0x6c990d35, 0xbb8e, 0x477a, {0x85, 0x98, 0x0d, 0x5d, 0x96, 0xfc, 0xd8, 0x8a}};
constexpr DWORD kAudio = DWORD(MF_SOURCE_READER_FIRST_AUDIO_STREAM);
constexpr double kHns = 10000000.0;  // 100-ns units per second

// MFStartup once per process (never shut down: the process exit cleans up,
// and decoders may be alive on other threads until then).
bool ensure_mf() {
    static std::once_flag once;
    static bool ok = false;
    std::call_once(once, [] { ok = SUCCEEDED(MFStartup(MF_VERSION, MFSTARTUP_LITE)); });
    return ok;
}

// COM for the calling thread, released at thread exit. A thread that already
// is in an STA (RPC_E_CHANGED_MODE) can use MF objects as well.
bool ensure_com() {
    struct ComInit {
        HRESULT hr;
        ComInit() : hr(CoInitializeEx(nullptr, COINIT_MULTITHREADED)) {}
        ~ComInit() {
            if (SUCCEEDED(hr)) CoUninitialize();
        }
    };
    thread_local ComInit init;
    return SUCCEEDED(init.hr) || init.hr == RPC_E_CHANGED_MODE;
}

const char* codec_name(const GUID& g) {
    // Audio subtypes are {XXXXXXXX-0000-0010-8000-00AA00389B71} with Data1 =
    // the WAVE_FORMAT tag or FourCC.
    static const GUID base = {0x00000000, 0x0000, 0x0010, {0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71}};
    if (g.Data2 != base.Data2 || g.Data3 != base.Data3 || std::memcmp(g.Data4, base.Data4, 8) != 0) return "";
    switch (g.Data1) {
        case 0x1610: case 0x00FF: case 0x1602: return "AAC";  // HE-AAC, raw AAC, ADTS
        case 0x6C616C61: case 0x6D4C: return "ALAC";           // 'alac'
        case 0x0160: case 0x0161: case 0x0162: case 0x0163: return "WMA";
        case 0x0055: return "MP3";
        case 0x0050: return "MP2";
        case 0xF1AC: return "FLAC";
        case 0x704F: return "OPUS";
        case 0x0001: case 0x0003: return "WAV";
        case 0x2000: return "AC3";
        case 0x2001: return "DTS";
        default: return "";
    }
}

class MfDecoder final : public Decoder {
public:
    bool open(const std::string& path, std::string* error) {
        auto fail = [&](const char* msg) {
            if (error) *error = msg;
            return false;
        };
        if (!ensure_com()) return fail("COM initialisation failed");
        if (!ensure_mf()) return fail("Media Foundation unavailable");
        std::wstring w = paths::to_path(path).wstring();
        if (FAILED(MFCreateSourceReaderFromURL(w.c_str(), nullptr, &reader_))) return fail("Media Foundation cannot open the file");
        reader_->SetStreamSelection(DWORD(MF_SOURCE_READER_ALL_STREAMS), FALSE);
        if (FAILED(reader_->SetStreamSelection(kAudio, TRUE))) return fail("no audio stream");

        ComPtr<IMFMediaType> native;
        if (SUCCEEDED(reader_->GetNativeMediaType(kAudio, 0, &native))) {
            GUID sub{};
            if (SUCCEEDED(native->GetGUID(MF_MT_SUBTYPE, &sub))) info_.codec = codec_name(sub);
        }
        ComPtr<IMFMediaType> want;
        if (FAILED(MFCreateMediaType(&want)) || FAILED(want->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Audio)) ||
            FAILED(want->SetGUID(MF_MT_SUBTYPE, MFAudioFormat_Float)) ||
            FAILED(reader_->SetCurrentMediaType(kAudio, nullptr, want.Get()))) {
            return fail("no float PCM decoder for this stream");
        }
        if (!read_format()) return fail("unsupported output format");

        PROPVARIANT var;
        PropVariantInit(&var);
        double secs = 0;
        if (SUCCEEDED(reader_->GetPresentationAttribute(DWORD(MF_SOURCE_READER_MEDIASOURCE), MF_PD_DURATION, &var)) &&
            var.vt == VT_UI8) {
            secs = double(var.uhVal.QuadPart) / kHns;
            info_.length_frames = uint64_t(std::llround(secs * info_.sample_rate));
        }
        PropVariantClear(&var);
        if (SUCCEEDED(reader_->GetPresentationAttribute(DWORD(MF_SOURCE_READER_MEDIASOURCE), kPdAudioEncodingBitrate, &var)) &&
            var.vt == VT_UI4 && var.ulVal > 0) {
            info_.bitrate_kbps = int((var.ulVal + 500) / 1000);
        }
        PropVariantClear(&var);
        int64_t size = 0, mtime = 0;
        if (info_.bitrate_kbps == 0 && secs > 0 && paths::file_stat(path, size, mtime) && size > 0) {
            info_.bitrate_kbps = int(std::lround(double(size) * 8.0 / secs / 1000.0));
        }
        if (info_.codec.empty()) info_.codec = "MF";
        return true;
    }

    const DecoderInfo& info() const override { return info_; }

    uint64_t read(float* out, uint64_t frames) override {
        if (!out || frames == 0) return 0;
        const uint32_t ch = info_.channels;
        uint64_t done = 0;
        while (done < frames) {
            if (left_off_ < left_frames_) {
                uint64_t n = std::min<uint64_t>(frames - done, left_frames_ - left_off_);
                std::memcpy(out + done * ch, buf_.data() + left_off_ * ch, size_t(n * ch) * sizeof(float));
                left_off_ += n;
                done += n;
                continue;
            }
            if (eof_ || !fetch()) break;
        }
        return done;
    }

    bool seek(uint64_t frame) override {
        if (info_.length_frames > 0 && frame > info_.length_frames) frame = info_.length_frames;
        PROPVARIANT var;
        PropVariantInit(&var);
        var.vt = VT_I8;
        var.hVal.QuadPart = LONGLONG(double(frame) * kHns / info_.sample_rate);
        HRESULT hr = reader_->SetCurrentPosition(GUID_NULL, var);
        PropVariantClear(&var);
        if (FAILED(hr)) return false;
        left_off_ = left_frames_ = 0;
        eof_ = false;
        // The reader lands on a sync point at or before the target: drop
        // decoded frames before the exact target using sample timestamps.
        discard_until_ = frame;
        discarding_ = true;
        return true;
    }

private:
    bool read_format() {
        ComPtr<IMFMediaType> cur;
        if (FAILED(reader_->GetCurrentMediaType(kAudio, &cur))) return false;
        GUID sub{};
        UINT32 ch = 0, rate = 0, bits = 0;
        if (FAILED(cur->GetGUID(MF_MT_SUBTYPE, &sub)) || sub != MFAudioFormat_Float ||
            FAILED(cur->GetUINT32(MF_MT_AUDIO_NUM_CHANNELS, &ch)) ||
            FAILED(cur->GetUINT32(MF_MT_AUDIO_SAMPLES_PER_SECOND, &rate)) ||
            FAILED(cur->GetUINT32(MF_MT_AUDIO_BITS_PER_SAMPLE, &bits)) || bits != 32 || ch == 0 || ch > 32 ||
            rate == 0) {
            return false;
        }
        if (info_.channels != 0 && (info_.channels != ch || info_.sample_rate != rate)) return false;
        info_.channels = ch;
        info_.sample_rate = rate;
        return true;
    }

    // Reads the next decoded sample into buf_. False at end / on error.
    bool fetch() {
        const uint32_t ch = info_.channels;
        for (int guard = 0; guard < 1000; ++guard) {
            DWORD flags = 0;
            LONGLONG ts = 0;
            ComPtr<IMFSample> sample;
            HRESULT hr = reader_->ReadSample(kAudio, 0, nullptr, &flags, &ts, &sample);
            if (FAILED(hr) || (flags & MF_SOURCE_READERF_ERROR)) {
                eof_ = true;
                return false;
            }
            if ((flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED) && !read_format()) {
                eof_ = true;  // format changed mid-stream: not supported
                return false;
            }
            if (!sample) {
                if (flags & MF_SOURCE_READERF_ENDOFSTREAM) {
                    eof_ = true;
                    return false;
                }
                continue;  // stream tick / gap
            }
            ComPtr<IMFMediaBuffer> mb;
            if (FAILED(sample->ConvertToContiguousBuffer(&mb))) continue;
            BYTE* p = nullptr;
            DWORD len = 0;
            if (FAILED(mb->Lock(&p, nullptr, &len))) continue;
            const uint64_t n = len / (sizeof(float) * ch);
            try {
                if (buf_.size() < n * ch) buf_.resize(size_t(n * ch));
            } catch (...) {
                mb->Unlock();
                eof_ = true;
                return false;
            }
            if (n) std::memcpy(buf_.data(), p, size_t(n * ch) * sizeof(float));
            mb->Unlock();
            left_off_ = 0;
            left_frames_ = n;
            if (discarding_) {
                int64_t first = std::llround(double(ts) * info_.sample_rate / kHns);
                if (first < 0) first = 0;
                if (uint64_t(first) + n <= discard_until_) {
                    left_frames_ = 0;  // entirely before the target
                    continue;
                }
                if (uint64_t(first) < discard_until_) left_off_ = discard_until_ - uint64_t(first);
                discarding_ = false;
            }
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM) eof_ = true;
            if (left_off_ < left_frames_) return true;
            if (eof_) return false;
        }
        eof_ = true;
        return false;
    }

    ComPtr<IMFSourceReader> reader_;
    DecoderInfo info_;
    std::vector<float> buf_;
    uint64_t left_off_ = 0, left_frames_ = 0;
    uint64_t discard_until_ = 0;
    bool discarding_ = false;
    bool eof_ = false;
};

std::unique_ptr<Decoder> open_mf(const std::string& path, std::string* error) {
    try {
        std::unique_ptr<MfDecoder> d(new (std::nothrow) MfDecoder());
        if (!d) {
            if (error) *error = "out of memory";
            return nullptr;
        }
        if (!d->open(path, error)) return nullptr;
        return d;
    } catch (...) {
        if (error) *error = "Media Foundation error";
        return nullptr;
    }
}

}  // namespace

void register_media_foundation_decoder() {
    register_decoder("mediafoundation", &open_mf, {".m4a", ".m4b", ".aac", ".mp4", ".alac", ".wma", ".ac3"}, 100);
    register_decoder("mediafoundation-fallback", &open_mf, {".ogg", ".opus", ".flac", ".mp3", ".wav"}, 10);
}

}  // namespace wp

#endif  // _WIN32
