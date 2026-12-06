#pragma once
// DockManager: magnetic snapping between player windows and to the monitor
// work area, plus "docked group" movement: windows connected to the main
// window through edge contact (directly or via a chain) move with it.
//
// Works in physical pixels (GetWindowRect space); the snap distance is
// converted with the DPI of the window being moved. SkinWindow forwards
// WM_ENTERSIZEMOVE / WM_EXITSIZEMOVE / WM_MOVING / WM_SIZING /
// WM_WINDOWPOSCHANGING / WM_WINDOWPOSCHANGED / visibility changes here.
// UI thread only.

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>

#include <string>
#include <vector>

namespace wp {

class SkinWindow;

class DockManager {
public:
    DockManager() = default;
    ~DockManager();
    DockManager(const DockManager&) = delete;
    DockManager& operator=(const DockManager&) = delete;

    void set_main(SkinWindow* w);          // also registers it
    SkinWindow* main() const { return main_; }
    void add(SkinWindow* w);               // register a window (idempotent)
    void remove(SkinWindow* w);            // unregister (also called on WM_NCDESTROY)

    void set_snap_distance(float dips) { snap_dips_ = dips; }
    float snap_distance() const { return snap_dips_; }

    bool is_docked(const SkinWindow* w) const;   // main itself is never "docked"
    // Recompute which windows touch the main window (≤2 px gap, overlapping
    // edge span, transitively). Hidden windows keep their docked flag.
    void update_docking();

    // ---- persistence ----
    // "x,y,w,h,docked": x/y = screen px, w/h = DIPs. Store in Settings.
    std::string save(const SkinWindow* w) const;
    // Parse a saved string into a SkinWindow::create rect (+ docked flag).
    static bool parse(const std::string& s, RECT& create_rect, bool& docked);
    // Apply a saved string to an existing window (position, size, docked flag);
    // off-screen positions are pulled back onto the nearest work area.
    bool restore(SkinWindow* w, const std::string& s);

    // ---- hooks (called by SkinWindow) ----
    void on_enter_size_move(SkinWindow* w);
    void on_exit_size_move(SkinWindow* w);
    void on_moving(SkinWindow* w, RECT* r);
    void on_sizing(SkinWindow* w, WPARAM edge, RECT* r);
    void on_pos_changing(SkinWindow* w, WINDOWPOS* p);
    void on_pos_changed(SkinWindow* w);
    void on_visibility_changed(SkinWindow* w);
    // WM_DPICHANGED (before the window applies `r`, its new rect in px):
    // the main window rescales the group offsets; a docked window keeps its
    // place in the group instead of the system's suggested position.
    void on_dpi_changed(SkinWindow* w, UINT old_dpi, UINT new_dpi, RECT& r);
    void on_dpi_changed_done(SkinWindow* w);   // after the window applied `r`

private:
    struct Entry {
        SkinWindow* w = nullptr;
        bool docked = false;
        POINT offset{0, 0};    // top-left relative to the main window's top-left
    };
    Entry* find(const SkinWindow* w);
    const Entry* find(const SkinWindow* w) const;
    int snap_px(const SkinWindow* w) const;
    void follow_main(const RECT& main_rect);   // move docked windows to main + offset
    void ensure_on_screen(SkinWindow* w);

    std::vector<Entry> list_;
    SkinWindow* main_ = nullptr;
    SkinWindow* sizing_ = nullptr;   // window inside a modal move/size loop
    bool applying_ = false;          // we are moving windows ourselves
    SkinWindow* dpi_moving_ = nullptr;   // docked window applying a DPI change
    float snap_dips_ = 10.0f;
    RECT last_main_{0, 0, 0, 0};
    bool last_main_valid_ = false;
};

}  // namespace wp
