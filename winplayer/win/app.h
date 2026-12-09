#pragma once
// App: the UI-thread controller. Owns the engine, library, user playlists,
// the play queue, settings, lyrics and cover cache, and the single main
// window. Views call into App for every action and subscribe to AppEvent
// notifications to repaint. Implemented in app.cpp (+ main.cpp wWinMain).
// Everything here is UI-thread only unless noted.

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

#include "../core/engine.h"
#include "../core/library.h"
#include "../core/lrc.h"
#include "../core/playlist.h"
#include "../core/settings.h"
#include "../core/tags.h"

namespace wp {

class MainWindow;
class CoverCache;
class Shell;

// Private messages posted to the main window and forwarded to App.
constexpr UINT WM_APP_ENGINE = WM_APP + 1;   // lParam = EngineEvent* (App deletes)
constexpr UINT WM_APP_TAGS = WM_APP + 2;     // tag loader has results
constexpr UINT WM_APP_TRAY = WM_APP + 3;     // Shell_NotifyIcon callback
constexpr UINT WM_APP_COVER = WM_APP + 4;    // cover cache has decoded covers
constexpr UINT WM_APP_SMTC = WM_APP + 5;     // SMTC button (wParam = AppCommand)
constexpr UINT WM_APP_LIBRARY = WM_APP + 6;  // library scan has results

enum class AppEvent {
    TrackChanged,      // now-playing track changed (lyrics reload, cover pending)
    PlayStateChanged,  // playing / paused / stopped
    LibraryChanged,    // library tracks/albums changed (scan results applied)
    ScanProgress,      // scan progress counters changed
    PlaylistsChanged,  // user playlists added / removed / renamed
    PlaylistContent,   // items of a user playlist changed (any)
    QueueChanged,      // the play queue was replaced
    LyricsChanged,     // lyrics for now playing loaded / cleared
    CoverReady,        // some cover finished decoding (views showing covers repaint)
    VolumeChanged,
    PlayModeChanged,
    ViewChanged,       // navigation happened
    SearchChanged,     // search text changed
    MiniModeChanged,   // mini mode or pin changed
    SettingsChanged,   // language / close-to-tray / folders ...
};

enum class AppCommand {
    PlayPause, Play, Pause, Stop, Next, Prev,
    SeekForward, SeekBack,          // ±5 s
    VolumeUp, VolumeDown, Mute,
    CyclePlayMode, ToggleMini, ShowNowPlaying, OpenFiles, Search,
    ShowWindow,                     // tray click: restore / bring to front
    Exit,
};

enum class ViewKind { Albums, Album, Songs, Playlist, NowPlaying };

struct ViewRef {
    ViewKind kind = ViewKind::Albums;
    std::string album_key;   // ViewKind::Album
    int playlist = -1;       // ViewKind::Playlist (index into App playlists)
    bool operator==(const ViewRef& o) const {
        return kind == o.kind && album_key == o.album_key && playlist == o.playlist;
    }
};

// Where the queue came from (for "playing from …" and highlighting).
struct QueueSource {
    enum class Kind { None, Album, Songs, Playlist, Files } kind = Kind::None;
    std::string album_key;
    int playlist = -1;
};

// ViewRef::playlist / QueueSource::playlist value that means "play history".
constexpr int kHistoryPlaylist = -2;

class App {
public:
    static App& get();

    // ---- lifecycle ---------------------------------------------------------
    // args: command-line file paths (UTF-8). Returns false if another instance
    // took over (files forwarded) or init failed.
    bool init(HINSTANCE inst, const std::vector<std::string>& args);
    int run();
    void quit();   // save state, destroy window, PostQuitMessage
    HINSTANCE instance() const { return inst_; }

    // ---- components ----------------------------------------------------------
    AudioEngine& engine() { return engine_; }
    Settings& settings() { return settings_; }
    Library& library() { return library_; }
    CoverCache& covers() { return *covers_; }
    Shell& shell() { return *shell_; }
    MainWindow* main_window() const { return main_.get(); }
    HWND main_hwnd() const;

    // ---- events -------------------------------------------------------------
    using Listener = std::function<void(AppEvent)>;
    int subscribe(Listener fn);
    void unsubscribe(int token);
    void notify(AppEvent e);
    void command(AppCommand c);   // menus, hotkeys, tray, SMTC

    // ---- navigation & search ----------------------------------------------
    void navigate(const ViewRef& ref);     // pushes history, clears search
    const ViewRef& view() const { return view_; }
    bool can_go_back() const;
    void go_back();
    const std::string& search() const { return search_; }   // UTF-8
    void set_search(const std::string& utf8);

    // ---- library ---------------------------------------------------------------
    void add_music_folder_dialog(HWND owner);
    void remove_music_folder(int index);
    void rescan();

    // ---- user playlists -----------------------------------------------------
    int playlist_count() const { return static_cast<int>(lists_.size()); }
    Playlist& playlist(int i) { return i == kHistoryPlaylist ? history() : *lists_[i]; }
    // Play history: most recently played first, capped, saved as history.m3u8
    // in the app data folder. Shown by the Playlist view with index
    // kHistoryPlaylist (read-only apart from clear_history()).
    Playlist& history();
    void clear_history();
    int new_playlist(const std::string& name);   // returns index
    void delete_playlist(int i);                 // asks for confirmation if non-empty
    void rename_playlist(int i, const std::string& name);
    void add_to_playlist(int i, const std::vector<TrackInfo>& tracks);
    void playlist_changed(int i);   // after mutating playlist(i) directly: save later + notify
    void import_playlist_dialog(HWND owner);         // .m3u/.m3u8 → new playlist
    void export_playlist_dialog(HWND owner, int i);  // save .m3u8

    // ---- queue & playback ---------------------------------------------------
    // Replace the queue with `tracks` and play tracks[index].
    void play_tracks(const std::vector<TrackInfo>& tracks, int index, const QueueSource& src);
    void play_album(const std::string& album_key, bool shuffle);
    const Playlist& queue() const { return queue_; }
    const QueueSource& queue_source() const { return queue_src_; }
    // True if `t` is the track currently loaded (same path and CUE start).
    bool is_now_playing(const TrackInfo& t) const;

    void play_pause();
    void stop();
    void next();   // user-initiated
    void prev();   // restarts the track if > 3 s in, else previous
    void seek(double seconds);
    PlayState state() const;
    double position() const;
    double duration() const;
    const TrackInfo* now_playing() const;   // nullptr if none

    PlayMode play_mode() const { return mode_; }
    void set_play_mode(PlayMode m);
    float volume() const;
    void set_volume(float v);
    bool muted() const;
    void set_muted(bool m);

    // Files from Explorer drop / "Open with" / second instance / Open dialog:
    // expanded (folders, .m3u8, .cue) and played as a "Files" queue.
    void open_paths(const std::vector<std::string>& utf8_paths);
    void open_files_dialog(HWND owner);
    void show_in_explorer(const TrackInfo& t);

    // ---- lyrics ------------------------------------------------------------
    const Lyrics& lyrics() const { return lyrics_; }
    double lyrics_time() const;   // engine position (lyrics are matched to this)

    // ---- window state --------------------------------------------------------
    bool mini_mode() const { return mini_; }
    void set_mini_mode(bool on);
    bool pinned() const { return pinned_; }   // always on top (mini mode pin)
    void set_pinned(bool on);
    void restore_from_tray();
    void minimize_to_tray();
    void on_main_close();   // close button: tray (setting) or exit

    // ---- shared menus -------------------------------------------------------
    void show_settings_menu(HWND owner, POINT screen_pt);
    // Context menu for one or more tracks: Play, Add to playlist ▸ (lists +
    // New playlist…), [Remove from playlist], Show in Explorer. `playlist` is
    // the user playlist the tracks are shown in (-1 = library/queue);
    // `rows` are their indices in that playlist (for Remove).
    void show_track_menu(HWND owner, POINT screen_pt, const std::vector<TrackInfo>& tracks,
                         int playlist = -1, const std::vector<int>& rows = {});

    // True while something visible needs ~30 Hz animation (playing).
    bool animating() const;

    // Every main-window message goes through here first (WM_APP_*, WM_HOTKEY,
    // WM_APPCOMMAND, WM_COPYDATA, WM_DROPFILES, TaskbarCreated, session end).
    bool handle_app_message(UINT msg, WPARAM wp, LPARAM lp, LRESULT& result);

    // Decode thread: the track after `finished_id` for gapless playback.
    bool engine_next_track(uint64_t finished_id, EngineTrack& out);

private:
    App();
    ~App();

    HINSTANCE inst_ = nullptr;
    AudioEngine engine_;
    Settings settings_;
    Library library_;
    std::unique_ptr<tags::TagCache> tag_cache_;
    std::unique_ptr<tags::TagLoader> tag_loader_;   // tags for playlist items outside the library
    std::vector<std::unique_ptr<Playlist>> lists_;
    Playlist queue_;
    QueueSource queue_src_;
    PlayMode mode_ = PlayMode::RepeatAll;
    ViewRef view_;
    std::vector<ViewRef> history_;
    std::string search_;
    Lyrics lyrics_;
    bool mini_ = false;
    bool pinned_ = false;

    std::mutex upcoming_mutex_;
    bool upcoming_valid_ = false;
    EngineTrack upcoming_;

    std::vector<std::pair<int, Listener>> listeners_;
    int next_token_ = 1;

    std::unique_ptr<CoverCache> covers_;
    std::unique_ptr<Shell> shell_;
    std::unique_ptr<MainWindow> main_;

    // Implementation helpers (app.cpp).
    void show_view_(const ViewRef& ref);
    void save_folders_();
    void on_library_results_();
    std::string playlists_dir_() const;
    void save_playlist_order_();
    std::vector<TrackInfo> enrich_(const std::vector<PlaylistEntry>& entries) const;
    void enqueue_unloaded_(const Playlist& p);
    void load_playlists_();
    void save_dirty_playlists_();
    void arm_playlist_save_();
    void record_history_(const TrackInfo& t);
    void update_upcoming_();
    void load_lyrics_();
    void announce_track_();
    void play_id_(uint64_t id, double offset);
    void on_engine_event_(const EngineEvent& e);
    void on_tags_();
    void save_session_();
    void restore_session_();
    void save_state_();
    void save_rest_();

    // Implementation may add members via this struct.
    struct Extra;
    std::unique_ptr<Extra> x_;
};

}  // namespace wp
