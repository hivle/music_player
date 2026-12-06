#pragma once
// System Media Transport Controls for the main window: the Windows media
// flyout (volume / lock screen overlay) shows the now-playing title, artist,
// album and play state, and its buttons as well as hardware media keys
// post WM_APP_SMTC (wParam = AppCommand) to the window.
//
// Obtained via ISystemMediaTransportControlsInterop::GetForWindow; the WinRT
// interfaces are hand-declared in smtc.cpp (MinGW lacks them). Any failure
// leaves the object inactive (Shell then registers media-key hotkeys).
// UI thread only, except the button handler which only posts a message.

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>

#include <memory>
#include <string>

#include "../core/engine.h"
#include "../core/track.h"

namespace wp {

class Smtc {
public:
    Smtc();
    ~Smtc();   // shutdown()
    Smtc(const Smtc&) = delete;
    Smtc& operator=(const Smtc&) = delete;

    // COM must be initialised on this thread. Returns false (and stays
    // inactive) if SMTC is unavailable; HRESULTs are logged with
    // OutputDebugString ("[smtc] ...").
    bool init(HWND hwnd);
    void shutdown();
    bool active() const;

    // Push now-playing state. `track` null = nothing loaded (flyout session
    // hidden). Only what changed since the last call is sent.
    void update(const TrackInfo* track, PlayState state);

private:
    struct Impl;
    std::unique_ptr<Impl> d_;
};

}  // namespace wp
