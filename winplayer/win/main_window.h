#pragma once
// MainWindow: the single app window. Title bar (glyph, name, search box,
// settings / mini / minimise / maximise / close), sidebar (library entries,
// user playlists, scan status), the content area hosting the active View,
// and the matte play bar (rectangular transport, LCD time box). Mini mode re-lays the same HWND as a 360×64 strip.
//
// Owned by App (App::main_window()). UI thread only.
//
//   App::init:   main_ = std::make_unique<MainWindow>(); main_->create();
//                ... main_->show_initial(nCmdShow);
//   App::navigate(ref)         → main_->navigate_to(ref), then notify(ViewChanged)
//   App::set_mini_mode(on)     → main_->set_mini(on), then notify(MiniModeChanged)
//   App::set_pinned(on)        → main_->set_topmost(on) (SkinWindow), notify(MiniModeChanged)
//   App::command(Search)       → main_->focus_search()
//   App::navigate (clears search) → main_->set_search_text(L"")
//   App::quit (before Settings::save) → main_->save_placement()
//
// Settings keys (read in create()/show_initial(), written by save_placement()
// and on every normal↔mini switch):
//   window.main.x, window.main.y   normal-mode top-left, screen px
//   window.main.w, window.main.h   normal-mode size, DIPs
//   window.main.max                bool, maximised
//   window.mini.x, window.mini.y   mini-mode top-left, screen px
//
// Messages: every message goes to App::handle_app_message first. MainWindow
// itself handles WM_CLOSE (→ App::on_main_close), WM_DROPFILES (sidebar
// playlist → add_to_playlist; content → View::drop_files, else
// App::open_paths), so App must NOT consume WM_DROPFILES.

#include <memory>
#include <string>
#include <vector>

#include "app.h"
#include "skin_window.h"
#include "view.h"

namespace wp {

class MainWindow : public SkinWindow {
public:
    MainWindow();
    ~MainWindow() override;

    // Creates the (hidden) window, the views (via the view.h factories), the
    // search box and every widget; subscribes to App events; activates
    // App::get().view(). Returns false if the HWND could not be created.
    bool create();
    // First show: maximised if it was maximised last time (normal mode).
    void show_initial(int show_cmd = SW_SHOWNORMAL);
    // Persist the window placement (keys above) into App::settings().
    void save_placement();

    // Activate the view instance for ref.kind (called by App::navigate).
    void navigate_to(const ViewRef& ref);
    View* view(ViewKind kind) const;
    View* active_view() const { return active_; }

    // Switch between the full window and the 360×64 mini strip (idempotent).
    void set_mini(bool on);
    bool mini() const { return mini_; }

    void focus_search();
    // Replace the search text without triggering App::set_search.
    void set_search_text(const std::wstring& text);

    struct Impl;   // implementation detail (public for helper classes in the .cpp)

protected:
    void paint(ID2D1RenderTarget* rt) override;
    void layout(float w, float h) override;
    void on_tick(float dt) override;
    LRESULT handle(UINT msg, WPARAM wp, LPARAM lp, bool& handled) override;
    LRESULT hit_test(float x, float y) const override;
    void on_device_lost() override;
    bool on_key(UINT vk, bool down, bool repeat) override;
    bool on_context_menu(POINT screen, float x, float y, Widget* w) override;

private:
    std::unique_ptr<Impl> d_;
    View* active_ = nullptr;
    bool mini_ = false;
};

}  // namespace wp
