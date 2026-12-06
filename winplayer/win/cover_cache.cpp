// CoverCache implementation: see cover_cache.h for the design.

#include "cover_cache.h"

#include <objbase.h>
#include <ocidl.h>
#include <shlwapi.h>
#include <wincodec.h>
#include <wrl/client.h>

#include <algorithm>
#include <atomic>
#include <condition_variable>
#include <cstdio>
#include <deque>
#include <list>
#include <memory>
#include <mutex>
#include <thread>
#include <unordered_map>
#include <utility>
#include <vector>

#include "../core/paths.h"
#include "../core/tags.h"
#include "../core/text.h"
#include "app.h"   // WM_APP_COVER

using Microsoft::WRL::ComPtr;

namespace wp {

namespace {

constexpr int kBuckets = 4;
constexpr int kBucketPx[kBuckets] = {64, 128, 256, 512};
constexpr size_t kQueueCap = 256;
constexpr size_t kMemBudget = 48u << 20;   // CPU pixels + D2D bitmaps
constexpr int kMaxDiskBucket = 2;          // thumbnails written for buckets <= 256 px

int bucket_for(float px) {
    for (int b = 0; b < kBuckets; ++b)
        if (px <= kBucketPx[b] + 0.5f) return b;
    return kBuckets - 1;
}

struct Pixels {
    UINT w = 0, h = 0;
    std::vector<uint8_t> data;   // 32bpp PBGRA, stride w * 4
};

struct Request {
    std::string path;
    int bucket = 0;
};

struct Result {
    std::string path;
    int bucket = 0;
    bool none = false;   // file has no cover (or it could not be decoded)
    Pixels px;
    int64_t avg = -1;
};

uint64_t fnv1a(std::string_view s, uint64_t h = 1469598103934665603ull) {
    for (unsigned char c : s) {
        h ^= c;
        h *= 1099511628211ull;
    }
    return h;
}

int64_t average_of(const Pixels& p) {
    if (p.w == 0 || p.h == 0) return -1;
    uint64_t r = 0, g = 0, b = 0, a = 0;
    // Sample at most ~64x64 points.
    const UINT sx = std::max<UINT>(1, p.w / 64), sy = std::max<UINT>(1, p.h / 64);
    for (UINT y = 0; y < p.h; y += sy) {
        const uint8_t* row = p.data.data() + static_cast<size_t>(y) * p.w * 4;
        for (UINT x = 0; x < p.w; x += sx) {
            const uint8_t* q = row + x * 4;
            b += q[0];
            g += q[1];
            r += q[2];
            a += q[3];
        }
    }
    if (a == 0) return -1;
    // Premultiplied: sum(c) / sum(a) * 255.
    auto ch = [&](uint64_t v) { return static_cast<int64_t>(std::min<uint64_t>(255, v * 255 / a)); };
    return (ch(r) << 16) | (ch(g) << 8) | ch(b);
}

}  // namespace

struct CoverCache::Impl {
    // ---- UI-thread state -------------------------------------------------
    struct Bmp {
        ID2D1RenderTarget* rt;
        ComPtr<ID2D1Bitmap> bmp;
    };
    struct Entry;
    struct LruNode {
        Entry* e;
        int bucket;
    };
    struct Slot {
        State st = State::Unknown;
        Pixels px;
        std::vector<Bmp> bmps;
        bool in_lru = false;
        std::list<LruNode>::iterator lru;
    };
    struct Entry {
        Slot slot[kBuckets];
        bool none = false;
        int64_t avg = -1;
        int avg_bucket = kBuckets;   // bucket the average was computed from
    };

    std::unordered_map<std::string, Entry> entries;
    std::list<LruNode> lru;   // front = most recently used
    size_t mem = 0;

    // ---- shared with the worker (mutex) ------------------------------------
    std::mutex m;
    std::condition_variable cv;
    std::deque<Request> queue;   // back = newest = processed first
    std::vector<Result> done;
    bool posted = false;
    bool stop = false;

    // ---- worker-only --------------------------------------------------------
    std::thread worker;
    HWND notify = nullptr;
    std::string thumb_dir;
    ComPtr<IWICImagingFactory> wic;

    // ---- UI helpers ---------------------------------------------------------
    static size_t slot_cost(const Slot& s) { return s.px.data.size() * (1 + s.bmps.size()); }

    void touch(Entry& e, int b) {
        Slot& s = e.slot[b];
        if (s.in_lru) {
            lru.splice(lru.begin(), lru, s.lru);
        } else {
            lru.push_front(LruNode{&e, b});
            s.lru = lru.begin();
            s.in_lru = true;
        }
    }

    void evict_slot(Slot& s) {
        mem -= slot_cost(s);
        s.bmps.clear();
        s.px = Pixels();
        s.st = State::Unknown;
        if (s.in_lru) {
            lru.erase(s.lru);
            s.in_lru = false;
        }
    }

    // Keep `keep` (the slot being drawn) even when over budget.
    void trim(const Slot* keep) {
        while (mem > kMemBudget && !lru.empty()) {
            LruNode n = lru.back();
            Slot& s = n.e->slot[n.bucket];
            if (&s == keep) break;
            evict_slot(s);
        }
    }

    void enqueue(const std::string& path, int b) {
        std::vector<Request> dropped;
        {
            std::lock_guard<std::mutex> lk(m);
            queue.push_back(Request{path, b});
            while (queue.size() > kQueueCap) {
                dropped.push_back(std::move(queue.front()));
                queue.pop_front();
            }
        }
        cv.notify_one();
        for (const Request& r : dropped) {
            auto it = entries.find(r.path);
            if (it != entries.end() && it->second.slot[r.bucket].st == State::Pending)
                it->second.slot[r.bucket].st = State::Unknown;   // re-requested when visible again
        }
    }

    // A pending request that is wanted again moves to the top of the LIFO.
    void reprioritize(const std::string& path, int b) {
        std::lock_guard<std::mutex> lk(m);
        const size_t n = queue.size();
        if (n < 2) return;
        // Already among the newest few: nothing to do (cheap common case).
        for (size_t i = n; i-- > (n > 48 ? n - 48 : 0);)
            if (queue[i].bucket == b && queue[i].path == path) return;
        for (size_t i = 0; i < n; ++i) {
            if (queue[i].bucket == b && queue[i].path == path) {
                Request r = std::move(queue[i]);
                queue.erase(queue.begin() + static_cast<std::ptrdiff_t>(i));
                queue.push_back(std::move(r));
                return;
            }
        }
    }

    ID2D1Bitmap* bitmap(ID2D1RenderTarget* rt, Entry& e, int b) {
        Slot& s = e.slot[b];
        for (Bmp& x : s.bmps)
            if (x.rt == rt) return x.bmp.Get();
        if (!rt || s.px.w == 0) return nullptr;
        ComPtr<ID2D1Bitmap> bmp;
        const D2D1_BITMAP_PROPERTIES props =
            D2D1::BitmapProperties(D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED));
        if (FAILED(rt->CreateBitmap(D2D1::SizeU(s.px.w, s.px.h), s.px.data.data(), s.px.w * 4, &props, &bmp)))
            return nullptr;
        s.bmps.push_back(Bmp{rt, bmp});
        mem += s.px.data.size();
        trim(&s);
        return bmp.Get();
    }

    // ---- worker -------------------------------------------------------------
    void run();
    bool process(const Request& r, Result& out, ComPtr<IWICBitmapSource>& to_save);
    bool decode_source(IWICBitmapSource* src, int bucket, Pixels& out, ComPtr<IWICBitmapSource>* scaled);
    void save_thumb(IWICBitmapSource* src, const std::string& file);
    std::string thumb_file(const std::string& path, int bucket) const;
};

// ---- worker thread ---------------------------------------------------------------

std::string CoverCache::Impl::thumb_file(const std::string& path, int bucket) const {
    if (thumb_dir.empty()) return {};
    int64_t size = 0, mtime = 0;
    if (!paths::file_stat(path, size, mtime)) return {};
    char tail[48];
    std::snprintf(tail, sizeof tail, "|%lld|%lld", static_cast<long long>(size), static_cast<long long>(mtime));
    const uint64_t h = fnv1a(tail, fnv1a(path));
    char name[64];
    std::snprintf(name, sizeof name, "%016llx_%d.jpg", static_cast<unsigned long long>(h), kBucketPx[bucket]);
    return paths::join(thumb_dir, name);
}

bool CoverCache::Impl::decode_source(IWICBitmapSource* src, int bucket, Pixels& out,
                                     ComPtr<IWICBitmapSource>* scaled_out) {
    UINT sw = 0, sh = 0;
    if (FAILED(src->GetSize(&sw, &sh)) || sw == 0 || sh == 0) return false;
    const double box = kBucketPx[bucket];
    const double k = std::min(1.0, std::min(box / sw, box / sh));   // fit inside, never upscale
    const UINT tw = std::max<UINT>(1, static_cast<UINT>(sw * k + 0.5));
    const UINT th = std::max<UINT>(1, static_cast<UINT>(sh * k + 0.5));
    ComPtr<IWICBitmapSource> cur = src;
    if (tw != sw || th != sh) {
        ComPtr<IWICBitmapScaler> sc;
        if (FAILED(wic->CreateBitmapScaler(&sc))) return false;
        // HighQualityCubic (= 4, Windows 10+) is missing from older SDK headers.
        HRESULT hr = sc->Initialize(src, tw, th, static_cast<WICBitmapInterpolationMode>(4));
        if (FAILED(hr)) hr = sc->Initialize(src, tw, th, WICBitmapInterpolationModeFant);
        if (FAILED(hr)) return false;
        cur = sc;
    }
    ComPtr<IWICFormatConverter> conv;
    if (FAILED(wic->CreateFormatConverter(&conv))) return false;
    if (FAILED(conv->Initialize(cur.Get(), GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, nullptr, 0,
                                WICBitmapPaletteTypeMedianCut)))
        return false;
    out.w = tw;
    out.h = th;
    out.data.resize(static_cast<size_t>(tw) * th * 4);
    if (FAILED(conv->CopyPixels(nullptr, tw * 4, static_cast<UINT>(out.data.size()), out.data.data()))) {
        out = Pixels();
        return false;
    }
    if (scaled_out) {
        // Materialise the scaled image so the thumbnail encoder doesn't re-run the scaler.
        ComPtr<IWICBitmap> bmp;
        if (SUCCEEDED(wic->CreateBitmapFromMemory(tw, th, GUID_WICPixelFormat32bppPBGRA, tw * 4,
                                                  static_cast<UINT>(out.data.size()), out.data.data(), &bmp)))
            *scaled_out = bmp;
    }
    return true;
}

void CoverCache::Impl::save_thumb(IWICBitmapSource* src, const std::string& file) {
    // JPEG has no alpha: flatten to 24bpp BGR. Covers are opaque in practice.
    ComPtr<IWICFormatConverter> conv;
    if (FAILED(wic->CreateFormatConverter(&conv)) ||
        FAILED(conv->Initialize(src, GUID_WICPixelFormat24bppBGR, WICBitmapDitherTypeNone, nullptr, 0,
                                WICBitmapPaletteTypeMedianCut)))
        return;
    UINT w = 0, h = 0;
    conv->GetSize(&w, &h);
    const std::wstring tmp = text::widen(file + ".tmp");
    bool ok = false;
    {
        ComPtr<IWICStream> stream;
        ComPtr<IWICBitmapEncoder> enc;
        ComPtr<IWICBitmapFrameEncode> frame;
        ComPtr<IPropertyBag2> props;
        if (SUCCEEDED(wic->CreateStream(&stream)) &&
            SUCCEEDED(stream->InitializeFromFilename(tmp.c_str(), GENERIC_WRITE)) &&
            SUCCEEDED(wic->CreateEncoder(GUID_ContainerFormatJpeg, nullptr, &enc)) &&
            SUCCEEDED(enc->Initialize(stream.Get(), WICBitmapEncoderNoCache)) &&
            SUCCEEDED(enc->CreateNewFrame(&frame, &props))) {
            if (props) {
                PROPBAG2 opt{};
                opt.pstrName = const_cast<LPOLESTR>(L"ImageQuality");
                VARIANT v;
                VariantInit(&v);
                v.vt = VT_R4;
                v.fltVal = 0.85f;
                props->Write(1, &opt, &v);
            }
            WICPixelFormatGUID fmt = GUID_WICPixelFormat24bppBGR;
            ok = SUCCEEDED(frame->Initialize(props.Get())) && SUCCEEDED(frame->SetSize(w, h)) &&
                 SUCCEEDED(frame->SetPixelFormat(&fmt)) && IsEqualGUID(fmt, GUID_WICPixelFormat24bppBGR) &&
                 SUCCEEDED(frame->WriteSource(conv.Get(), nullptr)) && SUCCEEDED(frame->Commit()) &&
                 SUCCEEDED(enc->Commit());
        }
    }   // stream closed here
    const std::wstring dst = text::widen(file);
    if (!ok || !MoveFileExW(tmp.c_str(), dst.c_str(), MOVEFILE_REPLACE_EXISTING)) DeleteFileW(tmp.c_str());
}

bool CoverCache::Impl::process(const Request& r, Result& out, ComPtr<IWICBitmapSource>& to_save) {
    out.path = r.path;
    out.bucket = r.bucket;
    const std::string thumb = r.bucket <= kMaxDiskBucket ? thumb_file(r.path, r.bucket) : std::string();
    // 1. disk thumbnail
    if (!thumb.empty()) {
        const std::wstring wthumb = text::widen(thumb);
        if (GetFileAttributesW(wthumb.c_str()) != INVALID_FILE_ATTRIBUTES) {
            ComPtr<IWICBitmapDecoder> dec;
            ComPtr<IWICBitmapFrameDecode> frame;
            if (SUCCEEDED(wic->CreateDecoderFromFilename(wthumb.c_str(), nullptr, GENERIC_READ,
                                                         WICDecodeMetadataCacheOnDemand, &dec)) &&
                SUCCEEDED(dec->GetFrame(0, &frame)) && decode_source(frame.Get(), r.bucket, out.px, nullptr)) {
                out.avg = average_of(out.px);
                return true;
            }
            DeleteFileW(wthumb.c_str());   // corrupt: rebuild below
        }
    }
    // 2. the file's cover art
    std::string bytes;
    if (!tags::read_cover(r.path, bytes) || bytes.empty() || bytes.size() > 0x7FFFFFFF) {
        out.none = true;
        return true;
    }
    ComPtr<IStream> mem;
    mem.Attach(SHCreateMemStream(reinterpret_cast<const BYTE*>(bytes.data()), static_cast<UINT>(bytes.size())));
    ComPtr<IWICBitmapDecoder> dec;
    ComPtr<IWICBitmapFrameDecode> frame;
    if (!mem || FAILED(wic->CreateDecoderFromStream(mem.Get(), nullptr, WICDecodeMetadataCacheOnDemand, &dec)) ||
        FAILED(dec->GetFrame(0, &frame)) ||
        !decode_source(frame.Get(), r.bucket, out.px, thumb.empty() ? nullptr : std::addressof(to_save))) {
        out.none = true;   // undecodable image counts as "no cover"
        return true;
    }
    out.avg = average_of(out.px);
    return true;
}

void CoverCache::Impl::run() {
    const HRESULT co = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
    CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&wic));
    for (;;) {
        Request r;
        {
            std::unique_lock<std::mutex> lk(m);
            cv.wait(lk, [&] { return stop || !queue.empty(); });
            if (stop) break;
            r = std::move(queue.back());
            queue.pop_back();
        }
        Result res;
        ComPtr<IWICBitmapSource> to_save;
        if (wic) {
            process(r, res, to_save);
        } else {
            res.path = r.path;
            res.bucket = r.bucket;
            res.none = true;
        }
        bool post = false;
        {
            std::lock_guard<std::mutex> lk(m);
            done.push_back(std::move(res));
            if (!posted) posted = post = true;
        }
        if (post && notify) PostMessageW(notify, WM_APP_COVER, 0, 0);
        // The UI already has the pixels: write the thumbnail afterwards.
        if (to_save) save_thumb(to_save.Get(), thumb_file(r.path, r.bucket));
    }
    wic.Reset();
    SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END);
    if (SUCCEEDED(co)) CoUninitialize();
}

// ---- public API ---------------------------------------------------------------------

CoverCache::CoverCache() : impl_(std::make_unique<Impl>()) {}

CoverCache::~CoverCache() { shutdown(); }

bool CoverCache::init(HWND notify_hwnd, const std::string& utf8_thumb_dir) {
    Impl& d = *impl_;
    if (d.worker.joinable()) return true;
    d.notify = notify_hwnd;
    d.thumb_dir = utf8_thumb_dir;
    if (!d.thumb_dir.empty() && !paths::create_dirs(d.thumb_dir)) d.thumb_dir.clear();
    d.stop = false;
    try {
        d.worker = std::thread([&d] { d.run(); });
    } catch (...) {
        return false;
    }
    return true;
}

void CoverCache::shutdown() {
    Impl& d = *impl_;
    if (d.worker.joinable()) {
        {
            std::lock_guard<std::mutex> lk(d.m);
            d.stop = true;
            d.queue.clear();
        }
        d.cv.notify_all();
        d.worker.join();
    }
    // Pending requests will never complete now.
    for (auto& kv : d.entries)
        for (auto& s : kv.second.slot)
            if (s.st == State::Pending) s.st = State::Unknown;
}

ID2D1Bitmap* CoverCache::get(ID2D1RenderTarget* rt, const std::string& path, float size_px) {
    Impl& d = *impl_;
    if (path.empty()) return nullptr;
    const int b = bucket_for(size_px);
    auto it = d.entries.find(path);
    if (it == d.entries.end()) it = d.entries.emplace(path, Impl::Entry()).first;
    Impl::Entry& e = it->second;
    if (e.none) return nullptr;
    Impl::Slot& s = e.slot[b];
    if (s.st == State::Ready) {
        d.touch(e, b);
        return d.bitmap(rt, e, b);
    }
    if (s.st == State::Unknown) {
        if (d.worker.joinable()) {
            s.st = State::Pending;
            d.enqueue(path, b);
        }
    } else {
        d.reprioritize(path, b);
    }
    // Meanwhile: the nearest ready bucket (larger first, then the best smaller).
    for (int k = b + 1; k < kBuckets; ++k)
        if (e.slot[k].st == State::Ready) {
            d.touch(e, k);
            return d.bitmap(rt, e, k);
        }
    for (int k = b - 1; k >= 0; --k)
        if (e.slot[k].st == State::Ready) {
            d.touch(e, k);
            return d.bitmap(rt, e, k);
        }
    return nullptr;
}

CoverCache::State CoverCache::state(const std::string& path, float size_px) const {
    const Impl& d = *impl_;
    auto it = d.entries.find(path);
    if (it == d.entries.end()) return State::Unknown;
    if (it->second.none) return State::None;
    return it->second.slot[bucket_for(size_px)].st;
}

int64_t CoverCache::average_color(const std::string& path) const {
    const Impl& d = *impl_;
    auto it = d.entries.find(path);
    return it == d.entries.end() ? -1 : it->second.avg;
}

bool CoverCache::on_decoded() {
    Impl& d = *impl_;
    std::vector<Result> got;
    {
        std::lock_guard<std::mutex> lk(d.m);
        got.swap(d.done);
        d.posted = false;
    }
    bool any = false;
    for (Result& r : got) {
        auto it = d.entries.find(r.path);
        if (it == d.entries.end()) it = d.entries.emplace(r.path, Impl::Entry()).first;
        Impl::Entry& e = it->second;
        Impl::Slot& s = e.slot[r.bucket];
        any = true;
        if (r.none) {
            e.none = true;
            for (auto& x : e.slot)
                if (x.st == State::Ready) d.evict_slot(x);
            for (auto& x : e.slot) x.st = State::None;
            continue;
        }
        if (s.st == State::Ready) d.evict_slot(s);   // duplicate result: replace
        s.px = std::move(r.px);
        s.st = State::Ready;
        d.mem += s.px.data.size();
        d.touch(e, r.bucket);
        if (r.avg >= 0 && r.bucket <= e.avg_bucket) {
            e.avg = r.avg;
            e.avg_bucket = r.bucket;
        }
    }
    d.trim(nullptr);
    return any;
}

void CoverCache::release_target(ID2D1RenderTarget* rt) {
    Impl& d = *impl_;
    for (auto& kv : d.entries) {
        for (auto& s : kv.second.slot) {
            for (size_t i = 0; i < s.bmps.size();) {
                if (s.bmps[i].rt == rt) {
                    d.mem -= s.px.data.size();
                    s.bmps.erase(s.bmps.begin() + static_cast<std::ptrdiff_t>(i));
                } else {
                    ++i;
                }
            }
        }
    }
}

}  // namespace wp
