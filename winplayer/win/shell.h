#pragma once
// Shell: Windows integration of the main window, kept small.
//  * single instance: a second launch forwards its files ("Open with",
//    double-click in Explorer) to the running window and exits;
//  * notification-area icon (tooltip "Title – Artist", click = show window,
//    right click = Play/Pause, Previous, Next, Show WinPlayer, Exit);
//  * media flyout + hardware media keys through SMTC (smtc.h), or global
//    media-key hotkeys when SMTC is unavailable; WM_APPCOMMAND media keys;
//  * window icons rendered for the window's DPI, tray icon for the system
//    DPI (app_icon.h);
//  * common file dialogs that remember their last folder, Show in Explorer.
//
// App owns one Shell. UI thread only. Usage:
//   App::init:  if (Shell::forward_to_existing_instance(args)) return false;
//               ... create main window ...
//               shell_->apply_window_icon(main_hwnd); shell_->init(main_hwnd);
//   main window messages: if (shell_->handle_message(msg, wp, lp, res)) return res;
//   App::quit:  shell_->shutdown();   (before the main window is destroyed)

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>

#include <memory>
#include <string>
#include <vector>

namespace wp {

class Smtc;
enum class AppEvent;

class Shell {
public:
    Shell();
    ~Shell();   // shutdown()
    Shell(const Shell&) = delete;
    Shell& operator=(const Shell&) = delete;

    // Call first thing at startup, before any window exists. If WinPlayer
    // already runs in this session: brings it to the front, hands it
    // `utf8_paths` (made absolute here; empty = just activate) and returns
    // true — the caller exits. Otherwise keeps the single-instance mutex for
    // the process lifetime and returns false.
    static bool forward_to_existing_instance(const std::vector<std::string>& utf8_paths);

    // Once, after the main window exists (hidden is fine). Creates the
    // instance window ("WinPlayer.Instance", message-only; paths it receives
    // go to App::open_paths, then App::restore_from_tray), the tray icon, and
    // SMTC (fallback: RegisterHotKey for the media keys). Subscribes to App
    // events (TrackChanged, PlayStateChanged, LibraryChanged) and reads
    // App::now_playing() / state(). False if the instance window failed.
    bool init(HWND main_hwnd);
    // Removes the tray icon, releases SMTC / hotkeys, resets and destroys the
    // window icons, destroys the instance window. Idempotent.
    void shutdown();

    // Every main-window message goes through here. Handles WM_APP_TRAY,
    // "TaskbarCreated", WM_APP_SMTC, WM_HOTKEY, WM_APPCOMMAND (media keys);
    // observes WM_DPICHANGED (re-renders the window icons — and the tray icon
    // if the system metrics changed — and returns false so the window still
    // handles it). Returns true if handled (`result` set).
    bool handle_message(UINT msg, WPARAM wp, LPARAM lp, LRESULT& result);

    // WM_SETICON big + small (SM_CXICON / SM_CXSMICON at the window's DPI);
    // re-rendered on WM_DPICHANGED for the main window. Replaced icons are
    // destroyed. May be called before init().
    void apply_window_icon(HWND hwnd);

    bool smtc_active() const;

    // ---- dialogs (empty result = cancelled) ----------------------------------
    // Each remembers its folder in settings "shell.last_dir.audio" / ".folder"
    // / ".playlist" (import and export share one). Titles are bilingual.
    // Multi-select: audio (supported_extensions()) + .m3u/.m3u8/.cue.
    static std::vector<std::string> open_audio_files(HWND owner);
    static std::string pick_folder(HWND owner, const wchar_t* title);
    static std::string open_playlist_file(HWND owner);                     // .m3u / .m3u8
    static std::string save_playlist_file(HWND owner, const std::string& default_name);   // .m3u8
    // Opens Explorer with the file selected (folder if the file is gone).
    static void show_in_explorer(const std::string& utf8_path);

private:
    static LRESULT CALLBACK instance_proc(HWND h, UINT msg, WPARAM wp, LPARAM lp);
    void on_app_event(AppEvent e);
    bool tray_add();
    void tray_update_tip(const std::wstring& tip);
    void tray_set_icon();
    void tray_menu(POINT pt);
    void set_window_icons(HWND hwnd, UINT dpi);
    void refresh_now_playing();

    HWND main_ = nullptr;
    HWND instance_ = nullptr;
    UINT taskbar_created_ = 0;
    int listener_ = 0;
    bool tray_added_ = false;
    HICON tray_icon_ = nullptr;
    int tray_icon_px_ = 0;
    std::wstring tray_tip_;
    std::unique_ptr<Smtc> smtc_;
    bool hotkeys_ = false;
    std::vector<std::string> pending_paths_;   // received by the instance window

    struct WindowIcons {
        HWND hwnd;
        HICON big_icon, small_icon;
    };
    std::vector<WindowIcons> window_icons_;
};

}  // namespace wp
