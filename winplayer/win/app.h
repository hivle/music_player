#pragma once
// App: the single UI-thread controller that owns the engine, playlists,
// settings, lyrics state and all windows. Windows call into App for every
// action and subscribe to AppEvent notifications to repaint.
//
// Implemented in app.cpp. Everything here is UI-thread only unless noted.

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>

#include <functional>
#include <memory>
#include <mutex>
#include <string>
#include <vector>

#include "../core/dsp.h"
#include "../core/engine.h"
#include "../core/lrc.h"
#include "../core/playlist.h"
#include "../core/settings.h"
#include "../core/tags.h"

struct IWICBitmapSource;

namespace wp {

class MainWindow;
class PlaylistWindow;
class LyricsWindow;
class EqWindow;
class DesktopLyrics;
class Shell;
class DockManager;

// Private window messages (posted to the main window, forwarded to App).
constexpr UINT WM_APP_ENGINE = WM_APP + 1;   // lParam = EngineEvent* (App deletes)
constexpr UINT WM_APP_TAGS = WM_APP + 2;     // tag loader has results
constexpr UINT WM_APP_TRAY = WM_APP + 3;     // Shell_NotifyIcon callback
constexpr UINT WM_APP_COVER = WM_APP + 4;    // cover art decoded (lParam = CoverResult*)
constexpr UINT WM_APP_SMTC = WM_APP + 5;     // SMTC button (wParam = AppCommand)

enum class AppEvent {
    TrackChanged,        // now playing changed (title, cover pending, lyrics reloaded)
    PlayStateChanged,    // playing / paused / stopped
    PlaylistContent,     // items of a playlist changed (tags loaded, add/remove/sort)
    PlaylistsChanged,    // lists added / removed / renamed / selection changed
    LyricsChanged,       // lyrics loaded/cleared or offset changed
    CoverChanged,        // cover art for now playing available/cleared
    EqChanged,
    VolumeChanged,       // volume / mute / balance
    PlayModeChanged,
    WindowsChanged,      // visibility of playlist/lyrics/eq/desktop lyrics, mini mode, topmost
    SettingsChanged,     // options (accent colour, fonts, behaviour)
};

enum class AppCommand {
    PlayPause, Play, Pause, Stop, Next, Prev,
    SeekForward, SeekBack,   // ±5 s
    VolumeUp, VolumeDown, Mute,
    OpenFiles, AddFolder, OpenPlaylist,
    TogglePlaylist, ToggleLyrics, ToggleEq, ToggleDesktopLyrics, ToggleMini, ToggleTopmost,
    CyclePlayMode, ShowWindow, Exit,
};

class App {
public:
    static App& get();

    // ---- lifecycle -------------------------------------------------------
    // `args`: command-line paths (UTF-8). Returns false if another instance
    // took over (the files were forwarded) or init failed.
    bool init(HINSTANCE inst, const std::vector<std::string>& args);
    int run();     // message loop
    void quit();   // save everything, destroy windows, PostQuitMessage
    HINSTANCE instance() const { return inst_; }

    // ---- components ------------------------------------------------------
    AudioEngine& engine() { return engine_; }
    Settings& settings() { return settings_; }
    tags::TagLoader& tag_loader() { return *tag_loader_; }
    DockManager& dock() { return *dock_; }
    Shell& shell() { return *shell_; }
    MainWindow* main_window() const { return main_.get(); }
    PlaylistWindow* playlist_window() const { return playlist_win_.get(); }
    LyricsWindow* lyrics_window() const { return lyrics_win_.get(); }
    EqWindow* eq_window() const { return eq_win_.get(); }
    DesktopLyrics* desktop_lyrics() const { return desktop_lyrics_.get(); }

    // ---- events ----------------------------------------------------------
    using Listener = std::function<void(AppEvent)>;
    int subscribe(Listener fn);
    void unsubscribe(int token);
    void notify(AppEvent e);
    void command(AppCommand c);     // dispatch from menus, hotkeys, tray, taskbar, SMTC

    // ---- playlists ---------------------------------------------------------
    int playlist_count() const { return static_cast<int>(lists_.size()); }
    Playlist& playlist(int i) { return *lists_[i]; }
    int shown_playlist() const { return shown_; }     // tab selected in the playlist window
    void show_playlist_tab(int i);
    int playing_playlist() const { return playing_; } // list the now-playing track belongs to (-1)
    int new_playlist(const std::string& name);         // returns index, selects it
    void delete_playlist(int i);                       // keeps at least one list
    void rename_playlist(int i, const std::string& name);
    void playlist_changed(int i);   // call after mutating playlist(i) directly: saves later, notifies, re-queues tags
    void request_tags(int list, const std::vector<int>& rows);  // prioritise visible rows

    // ---- files -------------------------------------------------------------
    // Expand + append to list `list` (-1 = shown list); if `play` start the
    // first added item.
    void add_paths(const std::vector<std::string>& utf8_paths, int list, bool play);
    void open_files_dialog(HWND owner, bool play);   // IFileOpenDialog multi-select
    void add_folder_dialog(HWND owner);
    void import_playlist_dialog(HWND owner);         // .m3u .m3u8 .pls .cue → new list
    void export_playlist_dialog(HWND owner, int list);  // save .m3u8
    void open_containing_folder(int list, int row);  // Explorer /select

    // ---- playback ---------------------------------------------------------
    void play_row(int list, int row);
    void play_pause();
    void stop();
    void next();          // user-initiated
    void prev();
    void seek(double seconds);
    PlayState state() const;
    double position() const;
    double duration() const;
    StreamInfo stream_info() const;
    const TrackInfo* now_playing() const;   // nullptr if none
    void locate_now_playing();              // show its list + scroll to it

    PlayMode play_mode() const { return mode_; }
    void set_play_mode(PlayMode m);
    float volume() const;
    void set_volume(float v);
    bool muted() const;
    void set_muted(bool m);
    float balance() const;
    void set_balance(float b);

    const dsp::EqSettings& eq() const { return eq_; }
    void set_eq(const dsp::EqSettings& eq);   // applies, persists, notifies

    // ---- lyrics & cover ---------------------------------------------------
    const Lyrics& lyrics() const { return lyrics_; }
    // Position to use for lyric lookup: engine position + user offset.
    double lyrics_time() const;
    double lyrics_offset() const { return lyrics_offset_; }
    void adjust_lyrics_offset(double delta);  // persisted per song
    void reset_lyrics_offset();
    void load_lyrics_dialog(HWND owner);
    void open_lyrics_folder();
    // Cover art of the now-playing track as a WIC bitmap (premultiplied BGRA),
    // or null. Decoded off the UI thread; CoverChanged fires when ready.
    IWICBitmapSource* cover() const;

    // ---- windows ----------------------------------------------------------
    bool playlist_visible() const;
    bool lyrics_visible() const;
    bool eq_visible() const;
    bool desktop_lyrics_visible() const;
    void show_playlist(bool on);
    void show_lyrics(bool on);
    void show_eq(bool on);
    void show_desktop_lyrics(bool on);
    bool mini_mode() const { return mini_; }
    void set_mini_mode(bool on);
    bool topmost() const { return topmost_; }
    void set_topmost(bool on);
    void restore_from_tray();
    void minimize_to_tray();
    void on_main_close();     // close button: exit or tray per setting (asks once)
    void show_main_menu(HWND owner, POINT screen_pt);
    void show_options_dialog(HWND owner);

    // Accent colour (ARGB) chosen in options; skin reads it.
    uint32_t accent() const;

    // True while a visible window needs ~30 Hz animation (playing, or
    // spectrum still decaying). Windows use this to start/stop their timers.
    bool animating() const;

    // Posted messages arrive here (from the main window's WndProc).
    bool handle_app_message(UINT msg, WPARAM wp, LPARAM lp);

    // Engine "upcoming" slot used by the decode thread (thread-safe).
    bool engine_next_track(uint64_t finished_id, EngineTrack& out);

private:
    App() = default;
    void update_upcoming();
    void on_engine_event(const EngineEvent& e);
    void on_track_started(uint64_t id);
    void load_lyrics_for_now_playing();
    void load_cover_for_now_playing();
    void load_state();
    void save_state();
    void save_playlists();

    HINSTANCE inst_ = nullptr;
    AudioEngine engine_;
    Settings settings_;
    std::unique_ptr<tags::TagCache> tag_cache_;
    std::unique_ptr<tags::TagLoader> tag_loader_;
    std::vector<std::unique_ptr<Playlist>> lists_;
    int shown_ = 0;
    int playing_ = -1;
    PlayMode mode_ = PlayMode::RepeatAll;
    dsp::EqSettings eq_;
    Lyrics lyrics_;
    double lyrics_offset_ = 0;
    bool mini_ = false;
    bool topmost_ = false;

    std::mutex upcoming_mutex_;
    bool upcoming_valid_ = false;
    EngineTrack upcoming_;

    std::vector<std::pair<int, Listener>> listeners_;
    int next_token_ = 1;

    std::unique_ptr<DockManager> dock_;
    std::unique_ptr<Shell> shell_;
    std::unique_ptr<MainWindow> main_;
    std::unique_ptr<PlaylistWindow> playlist_win_;
    std::unique_ptr<LyricsWindow> lyrics_win_;
    std::unique_ptr<EqWindow> eq_win_;
    std::unique_ptr<DesktopLyrics> desktop_lyrics_;

    // Implementation may add members below this line as needed.
    struct Extra;
    std::unique_ptr<Extra> x_;
};

}  // namespace wp
