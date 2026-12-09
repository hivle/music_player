// App: the UI-thread controller (see app.h).

#include "app.h"

#include <shellapi.h>
#include <shlobj.h>

#include <algorithm>
#include <atomic>
#include <cmath>
#include <random>

#include "../core/decoder.h"
#include "../core/paths.h"
#include "../core/playlist_io.h"
#include "../core/text.h"
#include "cover_cache.h"
#include "i18n.h"
#include "main_window.h"
#include "shell.h"

namespace wp {

namespace {

constexpr UINT_PTR kTimerSavePlaylists = 0x5701;   // one-shot, 2 s after a playlist edit
constexpr const char* kVersion = "1.0";

std::wstring W(const std::string& s) { return text::widen(s); }

std::vector<std::string> split(const std::string& s, char sep) {
    std::vector<std::string> out;
    size_t a = 0;
    while (a <= s.size()) {
        size_t b = s.find(sep, a);
        if (b == std::string::npos) b = s.size();
        if (b > a) out.push_back(s.substr(a, b - a));
        a = b + 1;
    }
    return out;
}

std::string join(const std::vector<std::string>& v, char sep) {
    std::string out;
    for (size_t i = 0; i < v.size(); ++i) {
        if (i) out += sep;
        out += v[i];
    }
    return out;
}

TrackInfo from_entry(const PlaylistEntry& e) {
    TrackInfo t;
    t.path = e.path;
    t.title = e.title;
    t.artist = e.artist;
    t.album = e.album;
    t.track_no = e.track_no;
    t.cue = e.cue;
    t.start = e.start;
    t.end = e.end;
    if (e.duration > 0) t.duration = e.duration;
    else if (e.cue && e.end > e.start) t.duration = e.end - e.start;
    return t;
}

EngineTrack to_engine(const TrackInfo& t) {
    EngineTrack e;
    e.id = t.id;
    e.path = t.path;
    if (t.cue) {
        e.start = t.start;
        e.end = t.end;
    }
    return e;
}

// System locale's legacy code page (the manifest makes GetACP() return UTF-8).
text::Encoding system_legacy_encoding() {
    UINT cp = 0;
    if (GetLocaleInfoW(LOCALE_SYSTEM_DEFAULT, LOCALE_IDEFAULTANSICODEPAGE | LOCALE_RETURN_NUMBER,
                       reinterpret_cast<LPWSTR>(&cp), sizeof(cp) / sizeof(wchar_t)) == 0)
        return text::Encoding::Unknown;
    switch (cp) {
        case 936: return text::Encoding::Gbk;
        case 950: return text::Encoding::Big5;
        case 932: return text::Encoding::ShiftJis;
        default: return text::Encoding::Unknown;
    }
}

std::string known_music_folder() {
    PWSTR p = nullptr;
    std::string out;
    if (SUCCEEDED(SHGetKnownFolderPath(FOLDERID_Music, 0, nullptr, &p)) && p) out = text::narrow(p);
    CoTaskMemFree(p);
    if (!out.empty() && !paths::is_dir(out)) out.clear();
    return out;
}

}  // namespace

struct App::Extra {
    std::string data_dir;
    std::atomic<HWND> hwnd{nullptr};   // main window, for worker-thread PostMessage
    bool shell_ready = false;
    bool engine_ok = false;
    bool quitting = false;

    // Session resume: the current queue item is shown paused at resume_pos but
    // the engine is not loaded until the user presses Play (no device opened).
    bool resume_pending = false;
    double resume_pos = 0;

    uint64_t announced_id = 0;           // track whose TrackChanged/lyrics were sent
    uint64_t upcoming_after = 0;         // guarded by App::upcoming_mutex_
    std::atomic<uint64_t> stalled_after{0};   // engine asked for a track the UI hadn't prepared

    int next_list_id = 1;
    bool save_timer = false;
    bool scan_saved = false;
    uint64_t index_saved_version = 0;
    bool lang_notice_shown = false;

    Playlist history{"History"};   // most recent first
};

namespace {
constexpr size_t kHistoryMax = 200;
}

App& App::get() {
    static App app;
    return app;
}

App::App() : x_(std::make_unique<Extra>()) {}
App::~App() {
    // Worker threads call back into App (x_ / upcoming_): stop them before
    // any member is destroyed, also when quit() never ran.
    engine_.shutdown();
    library_.cancel_scan();
    tag_loader_.reset();
    if (covers_) covers_->shutdown();
}

HWND App::main_hwnd() const { return main_ ? main_->hwnd() : nullptr; }

// ==== lifecycle ===============================================================================
bool App::init(HINSTANCE inst, const std::vector<std::string>& args) {
    inst_ = inst;
    x_->data_dir = paths::app_data_dir();
    paths::create_dirs(x_->data_dir);
    settings_.load(paths::join(x_->data_dir, "settings.ini"));
    init_ui_lang(settings_.get("ui.language").c_str());
    text::set_legacy_preference(system_legacy_encoding());
    register_builtin_decoders();
    register_media_foundation_decoder();

    if (Shell::forward_to_existing_instance(args)) return false;

    // Tag cache + loader (playlist items that are not in the library).
    tag_cache_ = std::make_unique<tags::TagCache>();
    tag_cache_->load(paths::join(x_->data_dir, "tagcache.txt"));
    tag_loader_ = std::make_unique<tags::TagLoader>(tag_cache_.get());
    tag_loader_->set_notify([this] {
        HWND h = x_->hwnd.load();
        if (h) PostMessageW(h, WM_APP_TAGS, 0, 0);
    });

    // Library: folders + the last snapshot for an instant start.
    {
        std::vector<std::string> folders;
        if (settings_.has("library.folders")) {
            folders = split(settings_.get("library.folders"), '|');
        } else {
            std::string m = known_music_folder();
            if (!m.empty()) folders.push_back(m);
        }
        library_.set_folders(folders);
        library_.load_index(paths::join(x_->data_dir, "library.idx"));
        x_->index_saved_version = library_.version();
    }

    // Playback settings.
    {
        const int m = settings_.get_int("playback.mode", static_cast<int>(PlayMode::RepeatAll));
        mode_ = (m >= 0 && m <= 3) ? static_cast<PlayMode>(m) : PlayMode::RepeatAll;
    }

    load_playlists_();

    covers_ = std::make_unique<CoverCache>();
    shell_ = std::make_unique<Shell>();
    main_ = std::make_unique<MainWindow>();
    if (!main_->create()) {
        MessageBoxW(nullptr, L"Could not create the main window.", L"WinPlayer", MB_ICONERROR);
        main_.reset();
        return false;
    }
    HWND hwnd = main_->hwnd();
    x_->hwnd = hwnd;
    covers_->init(hwnd, paths::join(x_->data_dir, "covers"));

    AudioEngine::Callbacks cb;
    cb.next_track = [this](uint64_t finished, EngineTrack& out) { return engine_next_track(finished, out); };
    cb.on_event = [this](const EngineEvent& e) {
        HWND h = x_->hwnd.load();
        auto* copy = new EngineEvent(e);
        if (!h || !PostMessageW(h, WM_APP_ENGINE, 0, reinterpret_cast<LPARAM>(copy))) delete copy;
    };
    std::string err;
    x_->engine_ok = engine_.init(std::move(cb), AudioEngine::Options{}, &err);
    if (!x_->engine_ok) OutputDebugStringW((L"[app] audio engine init failed: " + W(err) + L"\n").c_str());
    engine_.set_volume(static_cast<float>(std::clamp(settings_.get_double("playback.volume", 0.8), 0.0, 1.0)));
    engine_.set_muted(settings_.get_bool("playback.muted", false));

    shell_->apply_window_icon(hwnd);
    shell_->init(hwnd);
    x_->shell_ready = true;

    if (settings_.get_bool("general.resume", true)) restore_session_();

    rescan();
    enqueue_unloaded_(queue_);
    for (auto& l : lists_) enqueue_unloaded_(*l);

    if (!args.empty()) open_paths(args);

    int show = SW_SHOWNORMAL;
    STARTUPINFOW si{};
    si.cb = sizeof(si);
    GetStartupInfoW(&si);
    if (si.dwFlags & STARTF_USESHOWWINDOW) show = si.wShowWindow;
    if (show == SW_HIDE || show == SW_SHOWDEFAULT) show = SW_SHOWNORMAL;
    main_->show_initial(show);
    return true;
}

int App::run() {
    MSG msg;
    int code = 0;
    while (true) {
        const BOOL r = GetMessageW(&msg, nullptr, 0, 0);
        if (r == 0) {
            code = static_cast<int>(msg.wParam);
            break;
        }
        if (r == -1) break;
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    main_.reset();
    shell_.reset();
    if (covers_) covers_->shutdown();
    covers_.reset();
    tag_loader_.reset();
    library_.cancel_scan();
    return code;
}

void App::save_state_() {
    save_session_();
    save_rest_();
}

void App::save_rest_() {
    save_dirty_playlists_();
    if (library_.version() != x_->index_saved_version &&
        library_.save_index(paths::join(x_->data_dir, "library.idx")))
        x_->index_saved_version = library_.version();
    if (tag_cache_) tag_cache_->save();
    if (main_ && main_->hwnd()) main_->save_placement();
    settings_.save();
}

void App::quit() {
    if (x_->quitting) return;
    x_->quitting = true;
    // Capture the session before the engine forgets its position.
    save_session_();
    engine_.stop();
    engine_.shutdown();
    library_.cancel_scan();
    save_rest_();
    if (shell_) shell_->shutdown();
    x_->shell_ready = false;
    HWND h = main_hwnd();
    x_->hwnd = nullptr;
    if (h) {
        // Engine events still queued for the window own heap memory.
        MSG m;
        while (PeekMessageW(&m, h, WM_APP_ENGINE, WM_APP_ENGINE, PM_REMOVE))
            delete reinterpret_cast<EngineEvent*>(m.lParam);
        KillTimer(h, kTimerSavePlaylists);
    }
    if (main_) main_->destroy();   // the object itself lives until run() returns
    PostQuitMessage(0);
}

// ==== events ===================================================================================
int App::subscribe(Listener fn) {
    const int t = next_token_++;
    listeners_.emplace_back(t, std::move(fn));
    return t;
}

void App::unsubscribe(int token) {
    for (auto& l : listeners_)
        if (l.first == token) l.second = nullptr;   // removed lazily (may be inside notify)
}

void App::notify(AppEvent e) {
    // Listeners may subscribe/unsubscribe while we iterate: index loop over a
    // size snapshot, dead entries compacted afterwards.
    static int depth = 0;
    ++depth;
    const size_t n = listeners_.size();
    for (size_t i = 0; i < n && i < listeners_.size(); ++i) {
        if (listeners_[i].second) {
            Listener fn = listeners_[i].second;   // copy: the entry may be cleared meanwhile
            fn(e);
        }
    }
    if (--depth == 0)
        listeners_.erase(std::remove_if(listeners_.begin(), listeners_.end(),
                                        [](const std::pair<int, Listener>& l) { return !l.second; }),
                         listeners_.end());
}

void App::command(AppCommand c) {
    switch (c) {
        case AppCommand::PlayPause: play_pause(); break;
        case AppCommand::Play:
            if (state() != PlayState::Playing) play_pause();
            break;
        case AppCommand::Pause:
            if (state() == PlayState::Playing) play_pause();
            break;
        case AppCommand::Stop: stop(); break;
        case AppCommand::Next: next(); break;
        case AppCommand::Prev: prev(); break;
        case AppCommand::SeekForward:
            if (now_playing()) seek(std::min(position() + 5.0, std::max(0.0, duration() - 0.5)));
            break;
        case AppCommand::SeekBack:
            if (now_playing()) seek(std::max(0.0, position() - 5.0));
            break;
        case AppCommand::VolumeUp: set_volume(std::min(1.0f, volume() + 0.05f)); break;
        case AppCommand::VolumeDown: set_volume(std::max(0.0f, volume() - 0.05f)); break;
        case AppCommand::Mute: set_muted(!muted()); break;
        case AppCommand::CyclePlayMode:
            set_play_mode(static_cast<PlayMode>((static_cast<int>(mode_) + 1) % 4));
            break;
        case AppCommand::ToggleMini: set_mini_mode(!mini_); break;
        case AppCommand::ShowNowPlaying:
            restore_from_tray();
            if (mini_) set_mini_mode(false);
            navigate(ViewRef{ViewKind::NowPlaying, {}, -1});
            break;
        case AppCommand::OpenFiles: open_files_dialog(main_hwnd()); break;
        case AppCommand::Search:
            restore_from_tray();
            if (main_) main_->focus_search();
            break;
        case AppCommand::ShowWindow: restore_from_tray(); break;
        case AppCommand::Exit: quit(); break;
    }
}

// ==== navigation & search ======================================================================
void App::show_view_(const ViewRef& ref) {
    view_ = ref;
    if (main_) main_->navigate_to(ref);
    notify(AppEvent::ViewChanged);
}

void App::navigate(const ViewRef& ref) {
    if (ref.kind == ViewKind::Playlist && ref.playlist != kHistoryPlaylist &&
        (ref.playlist < 0 || ref.playlist >= playlist_count()))
        return;
    if (!search_.empty()) {
        search_.clear();
        if (main_) main_->set_search_text(L"");
        notify(AppEvent::SearchChanged);
    }
    if (ref == view_) return;
    history_.push_back(view_);
    if (history_.size() > 64) history_.erase(history_.begin());
    show_view_(ref);
}

bool App::can_go_back() const { return !history_.empty(); }

void App::go_back() {
    if (history_.empty()) return;
    ViewRef r = history_.back();
    history_.pop_back();
    if (!search_.empty()) {
        search_.clear();
        if (main_) main_->set_search_text(L"");
        notify(AppEvent::SearchChanged);
    }
    show_view_(r);
}

void App::set_search(const std::string& utf8) {
    if (utf8 == search_) return;
    search_ = utf8;
    // Now Playing / album pages have nothing to filter: search the songs.
    if (!search_.empty() && (view_.kind == ViewKind::NowPlaying || view_.kind == ViewKind::Album)) {
        history_.push_back(view_);
        show_view_(ViewRef{ViewKind::Songs, {}, -1});
    }
    notify(AppEvent::SearchChanged);
}

// ==== library ==================================================================================
void App::save_folders_() { settings_.set("library.folders", join(library_.folders(), '|')); }

void App::add_music_folder_dialog(HWND owner) {
    std::string dir = Shell::pick_folder(owner ? owner : main_hwnd(), T(L"Add a music folder", L"添加音乐文件夹"));
    if (dir.empty()) return;
    std::vector<std::string> f = library_.folders();
    for (const auto& d : f)
        if (paths::same_path(d, dir)) return;
    f.push_back(dir);
    library_.set_folders(f);
    save_folders_();
    settings_.save();
    rescan();
    notify(AppEvent::SettingsChanged);
}

void App::remove_music_folder(int index) {
    std::vector<std::string> f = library_.folders();
    if (index < 0 || index >= static_cast<int>(f.size())) return;
    f.erase(f.begin() + index);
    library_.set_folders(f);
    save_folders_();
    settings_.save();
    rescan();
    notify(AppEvent::SettingsChanged);
}

void App::rescan() {
    x_->scan_saved = false;
    library_.start_scan(tag_cache_.get(), [this] {
        HWND h = x_->hwnd.load();
        if (h) PostMessageW(h, WM_APP_LIBRARY, 0, 0);
    });
    notify(AppEvent::ScanProgress);
}

void App::on_library_results_() {
    if (library_.apply_scan_results()) notify(AppEvent::LibraryChanged);
    notify(AppEvent::ScanProgress);
    if (library_.progress().finished && !x_->scan_saved) {
        x_->scan_saved = true;
        if (library_.version() != x_->index_saved_version &&
            library_.save_index(paths::join(x_->data_dir, "library.idx")))
            x_->index_saved_version = library_.version();
        tag_cache_->save();
    }
}

// ==== user playlists ===========================================================================
std::string App::playlists_dir_() const { return paths::join(x_->data_dir, "playlists"); }

static std::string list_id_of(const Playlist& p) { return paths::stem(p.file); }

void App::save_playlist_order_() {
    std::vector<std::string> ids;
    for (auto& l : lists_) ids.push_back(list_id_of(*l));
    settings_.set("playlists.order", join(ids, '|'));
}

std::vector<TrackInfo> App::enrich_(const std::vector<PlaylistEntry>& entries) const {
    std::vector<TrackInfo> out;
    out.reserve(entries.size());
    for (const auto& e : entries) {
        const int li = library_.find_track(e.path, e.cue ? e.start : 0);
        if (li >= 0) out.push_back(library_.tracks()[static_cast<size_t>(li)]);
        else out.push_back(from_entry(e));
    }
    return out;
}

void App::enqueue_unloaded_(const Playlist& p) {
    if (!tag_loader_) return;
    std::vector<tags::TagLoader::Job> jobs;
    for (const auto& t : p.items())
        if (t.state == TrackInfo::State::Unloaded) jobs.push_back({t.id, t.path});
    if (!jobs.empty()) tag_loader_->enqueue(std::move(jobs));
}

void App::load_playlists_() {
    const std::string dir = playlists_dir_();
    std::vector<std::string> ids = split(settings_.get("playlists.order"), '|');
    // Files that exist but are missing from the order (e.g. settings lost).
    if (paths::is_dir(dir)) {
        auto files = paths::list_files(dir, false, [](std::string_view p) { return paths::extension_lower(p) == ".m3u8"; });
        for (const auto& f : files) {
            const std::string id = paths::stem(f);
            if (std::find(ids.begin(), ids.end(), id) == ids.end()) ids.push_back(id);
        }
    }
    x_->history.file = paths::join(x_->data_dir, "history.m3u8");
    if (paths::is_file(x_->history.file)) {
        x_->history.add_tracks(enrich_(load_playlist_file(x_->history.file)));
        x_->history.clear_modified();
    }
    for (const auto& id : ids) {
        auto p = std::make_unique<Playlist>(settings_.get("playlists.name." + id, id));
        p->file = paths::join(dir, id + ".m3u8");
        if (paths::is_file(p->file)) p->add_tracks(enrich_(load_playlist_file(p->file)));
        p->clear_modified();
        lists_.push_back(std::move(p));
        char* end = nullptr;
        const long n = std::strtol(id.c_str(), &end, 10);
        if (end && *end == 0 && n >= x_->next_list_id) x_->next_list_id = static_cast<int>(n) + 1;
    }
}

Playlist& App::history() { return x_->history; }

void App::clear_history() {
    if (x_->history.size() == 0) return;
    x_->history.clear();
    arm_playlist_save_();
    notify(AppEvent::PlaylistContent);
}

void App::arm_playlist_save_() {
    if (HWND h = main_hwnd()) {
        SetTimer(h, kTimerSavePlaylists, 2000, nullptr);   // restarts the 2 s delay
        x_->save_timer = true;
    }
}

// The track that just became audible goes to the top of the history; a track
// already in it moves up (keeping its row id) instead of being listed twice.
void App::record_history_(const TrackInfo& t) {
    Playlist& h = x_->history;
    int found = -1;
    for (size_t i = 0; i < h.size(); ++i) {
        const TrackInfo& o = h.at(i);
        if (o.start == t.start && paths::same_path(o.path, t.path)) {
            found = static_cast<int>(i);
            break;
        }
    }
    if (found == 0) return;
    if (found > 0) {
        h.move({found}, 0);
    } else {
        h.add_tracks({t}, 0);
        if (h.size() > kHistoryMax) {
            std::vector<int> extra;
            for (size_t i = kHistoryMax; i < h.size(); ++i) extra.push_back(static_cast<int>(i));
            h.remove(extra);
        }
    }
    arm_playlist_save_();
    notify(AppEvent::PlaylistContent);
}

void App::save_dirty_playlists_() {
    if (x_->save_timer && main_hwnd()) KillTimer(main_hwnd(), kTimerSavePlaylists);
    x_->save_timer = false;
    if (x_->history.modified()) {
        std::string err;
        if (save_m3u8(x_->history.file, x_->history.items(), false, &err)) x_->history.clear_modified();
        else OutputDebugStringW((L"[app] saving history failed: " + W(err) + L"\n").c_str());
    }
    bool made_dir = false;
    for (auto& l : lists_) {
        if (!l->modified()) continue;
        if (!made_dir) {
            paths::create_dirs(playlists_dir_());
            made_dir = true;
        }
        std::string err;
        if (save_m3u8(l->file, l->items(), true, &err)) l->clear_modified();
        else OutputDebugStringW((L"[app] saving playlist failed: " + W(err) + L"\n").c_str());
    }
}

int App::new_playlist(const std::string& name) {
    std::string n = text::trim(name);
    if (n.empty()) n = text::narrow(T(L"New playlist", L"新建歌单"));
    const std::string id = std::to_string(x_->next_list_id++);
    auto p = std::make_unique<Playlist>(n);
    p->file = paths::join(playlists_dir_(), id + ".m3u8");
    lists_.push_back(std::move(p));
    lists_.back()->clear_modified();
    paths::create_dirs(playlists_dir_());
    save_m3u8(lists_.back()->file, {}, true);
    settings_.set("playlists.name." + id, n);
    save_playlist_order_();
    settings_.save();
    notify(AppEvent::PlaylistsChanged);
    return playlist_count() - 1;
}

void App::delete_playlist(int i) {
    if (i < 0 || i >= playlist_count()) return;
    Playlist& p = *lists_[static_cast<size_t>(i)];
    if (p.size() > 0) {
        std::wstring msg = T(L"Delete the playlist “", L"删除歌单“") + W(p.name) +
                           T(L"”?", L"”吗？");
        if (MessageBoxW(main_hwnd(), msg.c_str(), L"WinPlayer", MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) != IDYES)
            return;
    }
    const std::string id = list_id_of(p);
    DeleteFileW(paths::to_path(p.file).c_str());
    settings_.remove("playlists.name." + id);
    lists_.erase(lists_.begin() + i);
    save_playlist_order_();
    settings_.save();

    // Fix indices that refer to playlists.
    auto fix = [i](ViewRef& r) {
        if (r.kind != ViewKind::Playlist) return true;
        if (r.playlist == i) return false;
        if (r.playlist > i) --r.playlist;
        return true;
    };
    std::vector<ViewRef> h;
    for (ViewRef r : history_)
        if (fix(r) && !(h.size() && h.back() == r)) h.push_back(r);
    history_.swap(h);
    if (queue_src_.kind == QueueSource::Kind::Playlist) {
        if (queue_src_.playlist == i) queue_src_ = QueueSource{QueueSource::Kind::Files, {}, -1};
        else if (queue_src_.playlist > i) --queue_src_.playlist;
    }
    ViewRef cur = view_;
    const bool keep = fix(cur);
    view_ = cur;   // index shifted (still the same list)
    if (!keep) {
        while (!history_.empty() && history_.back() == view_) history_.pop_back();
        view_ = history_.empty() ? ViewRef{} : history_.back();
        if (!history_.empty()) history_.pop_back();
    }
    notify(AppEvent::PlaylistsChanged);
    notify(AppEvent::QueueChanged);
    show_view_(view_);
}

void App::rename_playlist(int i, const std::string& name) {
    if (i < 0 || i >= playlist_count()) return;
    const std::string n = text::trim(name);
    Playlist& p = *lists_[static_cast<size_t>(i)];
    if (n.empty() || n == p.name) return;
    p.name = n;
    settings_.set("playlists.name." + list_id_of(p), n);
    settings_.save();
    notify(AppEvent::PlaylistsChanged);
}

void App::add_to_playlist(int i, const std::vector<TrackInfo>& tracks) {
    if (i < 0 || i >= playlist_count() || tracks.empty()) return;
    Playlist& p = *lists_[static_cast<size_t>(i)];
    const int first = p.add_tracks(tracks);
    std::vector<tags::TagLoader::Job> jobs;
    for (size_t k = static_cast<size_t>(first); k < p.size() && k < static_cast<size_t>(first) + tracks.size(); ++k)
        if (p.at(k).state == TrackInfo::State::Unloaded) jobs.push_back({p.at(k).id, p.at(k).path});
    if (!jobs.empty() && tag_loader_) tag_loader_->enqueue(std::move(jobs));
    playlist_changed(i);
}

void App::playlist_changed(int i) {
    if (i < 0 || i >= playlist_count()) return;
    arm_playlist_save_();
    notify(AppEvent::PlaylistContent);
}

void App::import_playlist_dialog(HWND owner) {
    const std::string file = Shell::open_playlist_file(owner ? owner : main_hwnd());
    if (file.empty()) return;
    std::string err;
    auto entries = load_playlist_file(file, &err);
    if (entries.empty() && !err.empty()) {
        MessageBoxW(owner, (T(L"Could not read the playlist:\n", L"无法读取歌单：\n") + W(err)).c_str(), L"WinPlayer",
                    MB_ICONWARNING);
        return;
    }
    const int i = new_playlist(paths::stem(file));
    Playlist& p = *lists_[static_cast<size_t>(i)];
    p.add_tracks(enrich_(entries));
    enqueue_unloaded_(p);
    playlist_changed(i);
    navigate(ViewRef{ViewKind::Playlist, {}, i});
}

void App::export_playlist_dialog(HWND owner, int i) {
    if (i < 0 || i >= playlist_count()) return;
    const Playlist& p = *lists_[static_cast<size_t>(i)];
    const std::string file = Shell::save_playlist_file(owner ? owner : main_hwnd(), p.name);
    if (file.empty()) return;
    std::string err;
    if (!save_m3u8(file, p.items(), true, &err))
        MessageBoxW(owner, (T(L"Could not save the playlist:\n", L"无法保存歌单：\n") + W(err)).c_str(), L"WinPlayer",
                    MB_ICONWARNING);
}

// ==== queue & playback =========================================================================
void App::update_upcoming_() {
    const uint64_t cur = queue_.current_id();
    const uint64_t nx = cur ? queue_.peek_next(mode_) : 0;
    std::lock_guard<std::mutex> lock(upcoming_mutex_);
    x_->upcoming_after = cur;
    upcoming_valid_ = false;
    if (nx) {
        if (const TrackInfo* t = queue_.find(nx)) {
            upcoming_ = to_engine(*t);
            upcoming_valid_ = true;
        }
    }
}

bool App::engine_next_track(uint64_t finished_id, EngineTrack& out) {
    std::lock_guard<std::mutex> lock(upcoming_mutex_);
    if (finished_id != x_->upcoming_after) {
        // The engine got ahead of the UI (very short / failing tracks): end
        // here; the UI continues from `finished_id` on PlaybackFinished.
        x_->stalled_after = finished_id;
        return false;
    }
    if (!upcoming_valid_) return false;
    out = upcoming_;
    return true;
}

void App::load_lyrics_() {
    lyrics_ = Lyrics{};
    const TrackInfo* t = now_playing();
    if (!t) return;
    const std::string f = find_lyrics_file(*t, LyricsLookup{});
    if (!f.empty() && load_lyrics_file(f, lyrics_)) {
        lyrics_.source = f;
        return;
    }
    lyrics_ = Lyrics{};
    if (t->cue) return;   // embedded lyrics belong to the whole file
    const std::string emb = tags::read_embedded_lyrics(t->path);
    if (!emb.empty()) {
        lyrics_ = parse_lrc(emb);
        lyrics_.source = "embedded";
    }
}

void App::announce_track_() {
    const uint64_t id = queue_.current_id();
    if (id == x_->announced_id) return;
    x_->announced_id = id;
    load_lyrics_();
    notify(AppEvent::TrackChanged);
    notify(AppEvent::LyricsChanged);
}

void App::play_id_(uint64_t id, double offset) {
    const TrackInfo* t = queue_.find(id);
    if (!t) return;
    queue_.set_current(id);
    x_->resume_pending = false;
    update_upcoming_();   // before play(): the decode thread may ask right away
    engine_.play(to_engine(*t), offset);
    announce_track_();
    notify(AppEvent::PlayStateChanged);
}

void App::play_tracks(const std::vector<TrackInfo>& tracks, int index, const QueueSource& src) {
    if (tracks.empty()) return;
    index = std::clamp(index, 0, static_cast<int>(tracks.size()) - 1);
    queue_.clear();
    queue_.add_tracks(tracks);
    queue_src_ = src;
    const uint64_t id = queue_.at(static_cast<size_t>(index)).id;
    enqueue_unloaded_(queue_);
    notify(AppEvent::QueueChanged);
    play_id_(id, 0);
}

void App::play_album(const std::string& album_key, bool shuffle) {
    const int a = library_.find_album(album_key);
    if (a < 0) return;
    const Album& al = library_.albums()[static_cast<size_t>(a)];
    std::vector<TrackInfo> tracks;
    tracks.reserve(al.tracks.size());
    for (int ti : al.tracks) tracks.push_back(library_.tracks()[static_cast<size_t>(ti)]);
    if (shuffle) {
        std::mt19937 rng(static_cast<unsigned>(GetTickCount64()));
        std::shuffle(tracks.begin(), tracks.end(), rng);
    }
    play_tracks(tracks, 0, QueueSource{QueueSource::Kind::Album, album_key});
}

bool App::is_now_playing(const TrackInfo& t) const {
    const TrackInfo* n = now_playing();
    if (!n || n->path != t.path || n->cue != t.cue) return false;
    return !n->cue || std::fabs(n->start - t.start) < 0.01;
}

const TrackInfo* App::now_playing() const {
    const uint64_t id = queue_.current_id();
    return id ? queue_.find(id) : nullptr;
}

PlayState App::state() const {
    PlayState s = engine_.state();
    if (s == PlayState::Stopped && x_->resume_pending) return PlayState::Paused;
    return s;
}

double App::position() const {
    if (x_->resume_pending) return x_->resume_pos;
    return engine_.current_id() ? engine_.position() : 0.0;
}

double App::duration() const {
    if (!x_->resume_pending && engine_.current_id()) {
        const double d = engine_.duration();
        if (d > 0) return d;
    }
    const TrackInfo* t = now_playing();
    if (!t) return 0;
    if (t->cue && t->end > t->start) return t->end - t->start;
    return t->duration;
}

double App::lyrics_time() const { return position(); }

void App::play_pause() {
    if (x_->resume_pending) {
        play_id_(queue_.current_id(), x_->resume_pos);
        return;
    }
    switch (engine_.state()) {
        case PlayState::Playing: engine_.pause(); break;
        case PlayState::Paused: engine_.resume(); break;
        case PlayState::Stopped:
            if (now_playing()) {
                play_id_(queue_.current_id(), 0);
            } else if (queue_.size()) {
                play_id_(queue_.at(0).id, 0);
            } else if (!library_.tracks().empty()) {
                play_tracks(library_.tracks(), 0, QueueSource{QueueSource::Kind::Songs, {}, -1});
            }
            return;
    }
    notify(AppEvent::PlayStateChanged);
}

void App::stop() {
    x_->resume_pending = false;
    engine_.stop();
    notify(AppEvent::PlayStateChanged);
}

void App::next() {
    if (!queue_.size()) return;
    const uint64_t id = queue_.advance(mode_, true);
    if (id) play_id_(id, 0);
    else stop();
}

void App::prev() {
    if (!queue_.size()) return;
    if (position() > 3.0) {
        seek(0);
        return;
    }
    const uint64_t id = queue_.previous(mode_);
    if (id) play_id_(id, 0);
    else seek(0);
}

void App::seek(double seconds) {
    if (!now_playing()) return;
    seconds = std::max(0.0, seconds);
    const double d = duration();
    if (d > 0) seconds = std::min(seconds, d);
    if (x_->resume_pending || engine_.state() == PlayState::Stopped) {
        // Not loaded: remember the position and start there on Play.
        x_->resume_pending = true;
        x_->resume_pos = seconds;
    } else {
        engine_.seek(seconds);
    }
    notify(AppEvent::PlayStateChanged);   // views catch up with seeks made while paused
}

void App::set_play_mode(PlayMode m) {
    if (m == mode_) return;
    mode_ = m;
    settings_.set_int("playback.mode", static_cast<int>(m));
    update_upcoming_();
    notify(AppEvent::PlayModeChanged);
}

float App::volume() const { return engine_.volume(); }

void App::set_volume(float v) {
    v = std::clamp(v, 0.0f, 1.0f);
    engine_.set_volume(v);
    settings_.set_double("playback.volume", std::round(v * 1000.0) / 1000.0);
    if (v > 0 && engine_.muted()) {
        engine_.set_muted(false);
        settings_.set_bool("playback.muted", false);
    }
    notify(AppEvent::VolumeChanged);
}

bool App::muted() const { return engine_.muted(); }

void App::set_muted(bool m) {
    engine_.set_muted(m);
    settings_.set_bool("playback.muted", m);
    notify(AppEvent::VolumeChanged);
}

void App::open_paths(const std::vector<std::string>& utf8_paths) {
    if (utf8_paths.empty()) return;
    auto entries = expand_paths(utf8_paths);
    if (entries.empty()) return;
    play_tracks(enrich_(entries), 0, QueueSource{QueueSource::Kind::Files, {}, -1});
}

void App::open_files_dialog(HWND owner) {
    auto files = Shell::open_audio_files(owner ? owner : main_hwnd());
    if (!files.empty()) open_paths(files);
}

void App::show_in_explorer(const TrackInfo& t) { Shell::show_in_explorer(t.path); }

// ---- engine events ------------------------------------------------------------------------
void App::on_engine_event_(const EngineEvent& e) {
    using T = EngineEvent::Type;
    switch (e.type) {
        case T::TrackStarted:
            if (queue_.find(e.id)) {
                x_->resume_pending = false;
                if (e.id != queue_.current_id()) queue_.set_current(e.id);
                update_upcoming_();
                announce_track_();
                if (const TrackInfo* t = queue_.find(e.id)) record_history_(*t);
            }
            notify(AppEvent::PlayStateChanged);
            break;
        case T::TrackFailed:
            OutputDebugStringW((L"[app] track failed: " + W(e.message) + L"\n").c_str());
            if (queue_.find(e.id)) {
                queue_.set_state(e.id, TrackInfo::State::Unplayable);
                // A failing current track: following tracks are computed after it.
                notify(AppEvent::PlaylistContent);
            }
            break;
        case T::PlaybackFinished: {
            const uint64_t stalled = x_->stalled_after.exchange(0);
            if (stalled && engine_.state() == PlayState::Stopped && queue_.find(stalled)) {
                queue_.set_current(stalled);
                const uint64_t nx = queue_.advance(mode_, false);
                if (nx && nx != stalled) {
                    play_id_(nx, 0);
                    break;
                }
            }
            update_upcoming_();
            notify(AppEvent::PlayStateChanged);
            break;
        }
        case T::StateChanged: notify(AppEvent::PlayStateChanged); break;
        case T::DeviceError:
            OutputDebugStringW((L"[app] device error: " + W(e.message) + L"\n").c_str());
            notify(AppEvent::PlayStateChanged);
            break;
    }
}

void App::on_tags_() {
    if (!tag_loader_) return;
    auto results = tag_loader_->take_results();
    if (results.empty()) return;
    const uint64_t cur = queue_.current_id();
    bool current_changed = false;
    auto apply = [](Playlist& p, const tags::TagLoader::Result& r) {
        if (p.index_of(r.id) < 0) return false;
        if (r.missing) p.set_state(r.id, TrackInfo::State::Missing);
        else p.apply_tags(r.id, r.tags);
        return true;
    };
    for (const auto& r : results) {
        if (apply(queue_, r) && r.id == cur) current_changed = true;
        for (auto& l : lists_) apply(*l, r);
    }
    notify(AppEvent::PlaylistContent);
    if (current_changed) {
        update_upcoming_();
        notify(AppEvent::TrackChanged);
    }
}

// ---- session -----------------------------------------------------------------------------
void App::save_session_() {
    const std::string qfile = paths::join(x_->data_dir, "queue.m3u8");
    const int idx = queue_.current_id() ? queue_.index_of(queue_.current_id()) : -1;
    if (queue_.size() == 0) {
        DeleteFileW(paths::to_path(qfile).c_str());
        settings_.remove_prefix("session.");
        return;
    }
    save_m3u8(qfile, queue_.items(), false);
    settings_.set_int("session.index", idx);
    const PlayState s = state();
    settings_.set_double("session.position", s == PlayState::Stopped && !x_->resume_pending
                                                 ? 0.0
                                                 : std::round(position() * 10.0) / 10.0);
    settings_.set_int("session.source.kind", static_cast<int>(queue_src_.kind));
    settings_.set("session.source.album", queue_src_.album_key);
    settings_.set_int("session.source.playlist", queue_src_.playlist);
}

void App::restore_session_() {
    const std::string qfile = paths::join(x_->data_dir, "queue.m3u8");
    if (!paths::is_file(qfile)) return;
    auto entries = load_playlist_file(qfile);
    if (entries.empty()) return;
    queue_.add_tracks(enrich_(entries));
    const int idx = settings_.get_int("session.index", -1);
    const int kind = settings_.get_int("session.source.kind", 0);
    queue_src_.kind = (kind >= 0 && kind <= 4) ? static_cast<QueueSource::Kind>(kind) : QueueSource::Kind::None;
    queue_src_.album_key = settings_.get("session.source.album");
    queue_src_.playlist = settings_.get_int("session.source.playlist", -1);
    if (queue_src_.kind == QueueSource::Kind::Playlist &&
        queue_src_.playlist != kHistoryPlaylist &&
        (queue_src_.playlist < 0 || queue_src_.playlist >= playlist_count()))
        queue_src_ = QueueSource{QueueSource::Kind::Files, {}, -1};
    if (idx >= 0 && idx < static_cast<int>(queue_.size())) {
        queue_.set_current(queue_.at(static_cast<size_t>(idx)).id);
        x_->resume_pending = true;
        x_->resume_pos = std::max(0.0, settings_.get_double("session.position", 0));
        update_upcoming_();
        announce_track_();
    }
    notify(AppEvent::QueueChanged);
    notify(AppEvent::PlayStateChanged);
}

// ==== window state =============================================================================
void App::set_mini_mode(bool on) {
    if (on == mini_) return;
    mini_ = on;
    if (main_) main_->set_mini(on);
    notify(AppEvent::MiniModeChanged);
}

void App::set_pinned(bool on) {
    if (on == pinned_) return;
    pinned_ = on;
    notify(AppEvent::MiniModeChanged);
}

void App::restore_from_tray() {
    HWND h = main_hwnd();
    if (!h) return;
    if (!IsWindowVisible(h)) ShowWindow(h, SW_SHOW);
    if (IsIconic(h)) ShowWindow(h, SW_RESTORE);
    SetForegroundWindow(h);
    notify(AppEvent::PlayStateChanged);   // re-evaluates the animation timer
}

void App::minimize_to_tray() {
    HWND h = main_hwnd();
    if (h) ShowWindow(h, SW_HIDE);
}

void App::on_main_close() {
    if (settings_.get_bool("general.close_to_tray", false) && x_->shell_ready) minimize_to_tray();
    else quit();
}

bool App::animating() const {
    // SkinWindow additionally runs its timer only while the window is really
    // visible (not minimised / hidden in the tray / cloaked), so asking for
    // ticks while hidden costs nothing and they resume on restore.
    return main_ && main_->hwnd() && IsWindowVisible(main_->hwnd()) && state() == PlayState::Playing;
}

// ==== menus ====================================================================================
void App::show_settings_menu(HWND owner, POINT pt) {
    enum : UINT {
        kAddFolder = 1, kRescan, kImport, kLangAuto, kLangEn, kLangZh, kTray, kResume, kAbout,
        kRemoveFolder = 100,
    };
    HMENU menu = CreatePopupMenu();
    HMENU folders = CreatePopupMenu();
    HMENU lang = CreatePopupMenu();
    const auto& f = library_.folders();
    for (size_t i = 0; i < f.size() && i < 50; ++i) {
        HMENU sub = CreatePopupMenu();
        AppendMenuW(sub, MF_STRING, kRemoveFolder + i, T(L"Remove", L"移除"));
        std::wstring label = W(f[i]);
        // '&' would become an accelerator.
        for (size_t p = 0; (p = label.find(L'&', p)) != std::wstring::npos; p += 2) label.insert(p, 1, L'&');
        AppendMenuW(folders, MF_POPUP, reinterpret_cast<UINT_PTR>(sub), label.c_str());
    }
    if (!f.empty()) AppendMenuW(folders, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(folders, MF_STRING, kAddFolder, T(L"Add folder…", L"添加文件夹…"));

    const std::string l = settings_.get("ui.language");
    AppendMenuW(lang, MF_STRING | (l != "en" && l != "zh" ? MF_CHECKED : 0), kLangAuto, T(L"Automatic", L"自动"));
    AppendMenuW(lang, MF_STRING | (l == "en" ? MF_CHECKED : 0), kLangEn, L"English");
    AppendMenuW(lang, MF_STRING | (l == "zh" ? MF_CHECKED : 0), kLangZh, L"中文");

    AppendMenuW(menu, MF_POPUP, reinterpret_cast<UINT_PTR>(folders), T(L"Music folders", L"音乐文件夹"));
    AppendMenuW(menu, MF_STRING | (library_.scanning() ? MF_GRAYED : 0), kRescan, T(L"Rescan library", L"重新扫描音乐库"));
    AppendMenuW(menu, MF_STRING, kImport, T(L"Import playlist…", L"导入歌单…"));
    AppendMenuW(menu, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(menu, MF_POPUP, reinterpret_cast<UINT_PTR>(lang), T(L"Language", L"语言"));
    AppendMenuW(menu, MF_STRING | (settings_.get_bool("general.close_to_tray", false) ? MF_CHECKED : 0), kTray,
                T(L"Close button minimizes to tray", L"关闭按钮最小化到托盘"));
    AppendMenuW(menu, MF_STRING | (settings_.get_bool("general.resume", true) ? MF_CHECKED : 0), kResume,
                T(L"Resume where I left off", L"启动时继续上次播放"));
    AppendMenuW(menu, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(menu, MF_STRING, kAbout, T(L"About WinPlayer", L"关于 WinPlayer"));

    const UINT cmd = static_cast<UINT>(TrackPopupMenuEx(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                                                        pt.x, pt.y, owner, nullptr));
    DestroyMenu(menu);   // destroys the sub-menus too

    auto set_lang = [&](const char* v) {
        if (settings_.get("ui.language") == v) return;
        settings_.set("ui.language", v);
        settings_.save();
        if (!x_->lang_notice_shown) {
            x_->lang_notice_shown = true;
            MessageBoxW(owner, T(L"The new language takes effect after WinPlayer restarts.\n新语言将在重新启动 WinPlayer 后生效。",
                                 L"新语言将在重新启动 WinPlayer 后生效。\nThe new language takes effect after WinPlayer restarts."),
                        L"WinPlayer", MB_ICONINFORMATION);
        }
    };
    switch (cmd) {
        case 0: break;
        case kAddFolder: add_music_folder_dialog(owner); break;
        case kRescan: rescan(); break;
        case kImport: import_playlist_dialog(owner); break;
        case kLangAuto: set_lang(""); break;
        case kLangEn: set_lang("en"); break;
        case kLangZh: set_lang("zh"); break;
        case kTray:
            settings_.set_bool("general.close_to_tray", !settings_.get_bool("general.close_to_tray", false));
            settings_.save();
            notify(AppEvent::SettingsChanged);
            break;
        case kResume:
            settings_.set_bool("general.resume", !settings_.get_bool("general.resume", true));
            settings_.save();
            notify(AppEvent::SettingsChanged);
            break;
        case kAbout: {
            std::wstring msg = L"WinPlayer " + W(kVersion) + L"\n\n" +
                               T(L"A small music player for Windows.", L"一个小巧的 Windows 音乐播放器。");
            MessageBoxW(owner, msg.c_str(), T(L"About WinPlayer", L"关于 WinPlayer"), MB_ICONINFORMATION);
            break;
        }
        default:
            if (cmd >= kRemoveFolder && cmd < kRemoveFolder + 50) remove_music_folder(static_cast<int>(cmd - kRemoveFolder));
            break;
    }
}

void App::show_track_menu(HWND owner, POINT pt, const std::vector<TrackInfo>& tracks, int playlist,
                          const std::vector<int>& rows) {
    if (tracks.empty()) return;
    enum : UINT { kPlay = 1, kNewList, kRemove, kExplorer, kAddTo = 1000 };
    HMENU menu = CreatePopupMenu();
    HMENU add = CreatePopupMenu();
    for (int i = 0; i < playlist_count(); ++i) {
        std::wstring name = W(lists_[static_cast<size_t>(i)]->name);
        for (size_t p = 0; (p = name.find(L'&', p)) != std::wstring::npos; p += 2) name.insert(p, 1, L'&');
        AppendMenuW(add, MF_STRING | (i == playlist ? MF_GRAYED : 0), kAddTo + static_cast<UINT>(i), name.c_str());
    }
    if (playlist_count()) AppendMenuW(add, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(add, MF_STRING, kNewList, T(L"New playlist…", L"新建歌单…"));

    AppendMenuW(menu, MF_STRING, kPlay, T(L"Play", L"播放"));
    AppendMenuW(menu, MF_POPUP, reinterpret_cast<UINT_PTR>(add), T(L"Add to playlist", L"添加到歌单"));
    const bool can_remove = playlist >= 0 && playlist < playlist_count() && !rows.empty();
    if (can_remove) AppendMenuW(menu, MF_STRING, kRemove, T(L"Remove from playlist", L"从歌单中移除"));
    AppendMenuW(menu, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(menu, MF_STRING, kExplorer, T(L"Show in Explorer", L"在资源管理器中显示"));

    const UINT cmd = static_cast<UINT>(TrackPopupMenuEx(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                                                        pt.x, pt.y, owner, nullptr));
    DestroyMenu(menu);

    switch (cmd) {
        case 0: break;
        case kPlay: {
            QueueSource src{QueueSource::Kind::Songs, {}, -1};
            if (playlist >= 0) {
                src = QueueSource{QueueSource::Kind::Playlist, {}, playlist};
            } else {
                const std::string key = Library::album_key(tracks[0]);
                bool one_album = true;
                for (const auto& t : tracks)
                    if (Library::album_key(t) != key) {
                        one_album = false;
                        break;
                    }
                if (one_album && library_.find_album(key) >= 0) src = QueueSource{QueueSource::Kind::Album, key};
            }
            play_tracks(tracks, 0, src);
            break;
        }
        case kNewList: {
            // Named after the album when all tracks come from one.
            std::string name = tracks[0].album;
            for (const auto& t : tracks)
                if (t.album != name) {
                    name.clear();
                    break;
                }
            const int i = new_playlist(name);
            add_to_playlist(i, tracks);
            break;
        }
        case kRemove:
            if (can_remove) {
                lists_[static_cast<size_t>(playlist)]->remove(rows);
                playlist_changed(playlist);
            }
            break;
        case kExplorer: show_in_explorer(tracks[0]); break;
        default:
            if (cmd >= kAddTo && cmd < kAddTo + static_cast<UINT>(playlist_count()))
                add_to_playlist(static_cast<int>(cmd - kAddTo), tracks);
            break;
    }
}

// ==== messages =================================================================================
bool App::handle_app_message(UINT msg, WPARAM wp, LPARAM lp, LRESULT& result) {
    switch (msg) {
        case WM_APP_ENGINE: {
            std::unique_ptr<EngineEvent> e(reinterpret_cast<EngineEvent*>(lp));
            if (e && !x_->quitting) on_engine_event_(*e);
            result = 0;
            return true;
        }
        case WM_APP_TAGS:
            if (!x_->quitting) on_tags_();
            result = 0;
            return true;
        case WM_APP_COVER:
            if (covers_ && covers_->on_decoded()) notify(AppEvent::CoverReady);
            result = 0;
            return true;
        case WM_APP_LIBRARY:
            if (!x_->quitting) on_library_results_();
            result = 0;
            return true;
        case WM_TIMER:
            if (wp == kTimerSavePlaylists) {
                KillTimer(main_hwnd(), kTimerSavePlaylists);
                x_->save_timer = false;
                save_dirty_playlists_();
                result = 0;
                return true;
            }
            break;
        case WM_QUERYENDSESSION:
            if (!x_->quitting) save_state_();
            break;   // default: TRUE
        case WM_ENDSESSION:
            if (wp && !x_->quitting) {
                save_state_();
                engine_.stop();
            }
            break;
        default: break;
    }
    if (x_->shell_ready && shell_ && shell_->handle_message(msg, wp, lp, result)) return true;
    return false;
}

}  // namespace wp
