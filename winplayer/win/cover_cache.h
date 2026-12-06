#pragma once
// CoverCache: album art for the UI, decoded off the UI thread.
//
//  get(rt, path, px) ──hit──► ID2D1Bitmap (per render target, LRU)
//        │ miss
//        ▼
//  request queue (LIFO: newest requests = what the user is looking at now;
//  capped, oldest dropped) ──► worker thread (COM MTA, background priority):
//     disk thumbnail hit (%APPDATA%\WinPlayer\covers\<hash>_<bucket>.jpg)
//     else tags::read_cover(path) → WIC decode → high-quality downscale to the
//     size bucket (64/128/256/512 px) → write thumbnail → premultiplied BGRA
//  ──► PostMessage(notify_hwnd, WM_APP_COVER) ──► on_decoded() (UI thread)
//      moves results to the ready set; App notifies AppEvent::CoverReady.
//
// Memory: decoded pixels are kept in an LRU bounded to ~48 MB; D2D bitmaps are
// created lazily per render target from them and dropped with the target.

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <d2d1.h>

#include <cstdint>
#include <memory>
#include <string>

namespace wp {

class CoverCache {
public:
    CoverCache();
    ~CoverCache();   // stops and joins the worker

    bool init(HWND notify_hwnd, const std::string& utf8_thumb_dir);
    void shutdown();

    enum class State { Unknown, Pending, Ready, None };   // None = file has no cover

    // Bitmap of the cover of `track_path` for drawing at `size_px` device
    // pixels (bucketed up to 64/128/256/512), or nullptr while pending / if
    // there is no cover (check state()). A miss queues a decode.
    ID2D1Bitmap* get(ID2D1RenderTarget* rt, const std::string& track_path, float size_px);
    State state(const std::string& track_path, float size_px) const;

    // Average colour (0xRRGGBB) of a decoded cover, or -1 if not available yet.
    int64_t average_color(const std::string& track_path) const;

    // UI thread, on WM_APP_COVER. Returns true if anything became ready.
    bool on_decoded();

    // Drop every D2D bitmap created for `rt` (render target recreated / destroyed).
    void release_target(ID2D1RenderTarget* rt);

    struct Impl;
private:
    std::unique_ptr<Impl> impl_;
};

}  // namespace wp
