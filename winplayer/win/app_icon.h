#pragma once
// The WinPlayer application icon, rendered at any pixel size with Direct2D:
// a glossy round disc in the accent cyan with white beamed music notes.
// app_icon.svg is the same design (source of app.ico, see
// scripts/make-icon.sh); keep both in sync.

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>

namespace wp {

// px × px icon with straight (non-premultiplied) alpha. The caller owns the
// HICON (DestroyIcon). nullptr on failure. UI thread; COM must be
// initialised (WIC).
HICON render_app_icon(int px);

}  // namespace wp
