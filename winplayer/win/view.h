#pragma once
// View: a content page hosted by MainWindow in the area right of the sidebar
// and above the play bar. A View is one big Widget (it draws everything inside
// its rect itself: header, scrolling body, its own scrollbar via
// skin::draw_scrollbar) so it stays O(visible items) and allocation-free per
// frame. MainWindow owns the views, sets their rect, and routes input:
//   mouse (Widget::on_mouse_* / on_double_click / on_wheel), keyboard (key),
//   right click (context_menu), Explorer drops (drop_files),
//   App events (app_event), navigation (activate / deactivate).
// Modifier keys: query GetKeyState(VK_CONTROL / VK_SHIFT) in mouse handlers.
// Animation: override Widget::wants_tick/tick (e.g. smooth scrolling) and call
// request_tick() when it may have changed.

#include <memory>
#include <string>
#include <vector>

#include "app.h"
#include "widgets.h"

namespace wp {

class View : public Widget {
public:
    virtual ViewKind kind() const = 0;

    // Became the visible view (navigation); `ref` carries the album key or
    // playlist index. Reset scroll unless it's the same ref as before.
    virtual void activate(const ViewRef& ref) {}
    virtual void deactivate() {}

    virtual void app_event(AppEvent e) {}
    virtual bool key(UINT vk, bool down, bool repeat) { return false; }
    virtual bool context_menu(POINT screen, float x, float y) { return false; }
    virtual bool drop_files(const std::vector<std::string>& utf8_paths, float x, float y) { return false; }

    // Widget: views take all mouse input inside their rect.
    bool hit_test(float x, float y) const override { return skin::contains(rect, x, y); }
    D2D1_RECT_F paint_bounds() const override { return rect; }
};

// Factories (each implemented in its view's .cpp). MainWindow creates one
// instance per kind and keeps it for the app's lifetime (scroll positions
// survive navigation).
std::unique_ptr<View> make_albums_view();                  // ViewKind::Albums
std::unique_ptr<View> make_tracklist_view(ViewKind kind);  // Album, Songs or Playlist
std::unique_ptr<View> make_nowplaying_view();              // ViewKind::NowPlaying

}  // namespace wp
