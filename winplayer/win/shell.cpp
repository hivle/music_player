// Shell: single instance, tray icon, SMTC / media keys, icons, dialogs.

#include "shell.h"

#include "app.h"
#include "app_icon.h"
#include "i18n.h"
#include "smtc.h"
#include "../core/decoder.h"
#include "../core/paths.h"
#include "../core/text.h"

#include <shellapi.h>
#include <shlobj.h>
#include <shobjidl.h>
#include <windowsx.h>
#include <wrl/client.h>

#include <algorithm>

namespace wp {

using Microsoft::WRL::ComPtr;

namespace {

constexpr wchar_t kMutexName[] = L"Local\\WinPlayer.SingleInstance";
constexpr wchar_t kInstanceClass[] = L"WinPlayer.Instance";
constexpr ULONG_PTR kCopyDataMagic = 0x57504C31;   // "WPL1"
constexpr UINT_PTR kOpenTimer = 1;                  // instance window only
constexpr UINT kOpenDelayMs = 200;   // merges the one-file-per-process launches of a multi-select
constexpr UINT kTrayId = 1;
constexpr int kHotkeyBase = 0x5750;

struct MediaKey {
    UINT vk;
    AppCommand cmd;
};
constexpr MediaKey kMediaKeys[] = {
    {VK_MEDIA_PLAY_PAUSE, AppCommand::PlayPause},
    {VK_MEDIA_NEXT_TRACK, AppCommand::Next},
    {VK_MEDIA_PREV_TRACK, AppCommand::Prev},
    {VK_MEDIA_STOP, AppCommand::Stop},
};
constexpr int kMediaKeyCount = static_cast<int>(sizeof(kMediaKeys) / sizeof(kMediaKeys[0]));

HANDLE g_instance_mutex = nullptr;   // held for the process lifetime

// "Title – Artist", at most 127 UTF-16 units (NOTIFYICONDATA::szTip).
std::wstring tooltip_for(const TrackInfo* t) {
    if (!t) return L"WinPlayer";
    std::wstring tip = text::widen(t->title.empty() ? paths::stem(t->path) : t->title);
    const std::string& artist = t->artist.empty() ? t->album_artist : t->artist;
    if (!artist.empty()) tip += L" – " + text::widen(artist);
    constexpr size_t kMax = 127;
    if (tip.size() > kMax) {
        tip.resize(kMax - 1);
        if (!tip.empty() && tip.back() >= 0xD800 && tip.back() <= 0xDBFF) tip.pop_back();   // split pair
        tip += L'…';
    }
    return tip;
}

void copy_tip(NOTIFYICONDATAW& nid, const std::wstring& tip) {
    const size_t n = std::min(tip.size(), std::size(nid.szTip) - 1);
    std::copy_n(tip.c_str(), n, nid.szTip);
    nid.szTip[n] = L'\0';
}

NOTIFYICONDATAW tray_data(HWND hwnd) {
    NOTIFYICONDATAW nid{};
    nid.cbSize = sizeof(nid);
    nid.hWnd = hwnd;
    nid.uID = kTrayId;
    return nid;
}

// ---- dialogs ---------------------------------------------------------------------------
std::string last_dir_key(const char* kind) { return std::string("shell.last_dir.") + kind; }

void apply_last_dir(IFileDialog* dlg, const char* kind) {
    const std::string dir = App::get().settings().get(last_dir_key(kind));
    if (dir.empty() || !paths::is_dir(dir)) return;
    ComPtr<IShellItem> item;
    if (SUCCEEDED(SHCreateItemFromParsingName(text::widen(dir).c_str(), nullptr, IID_PPV_ARGS(&item))))
        dlg->SetFolder(item.Get());
}

void remember_dir(const char* kind, const std::string& dir) {
    if (!dir.empty()) App::get().settings().set(last_dir_key(kind), dir);
}

std::string item_path(IShellItem* item) {
    std::string out;
    PWSTR p = nullptr;
    if (item && SUCCEEDED(item->GetDisplayName(SIGDN_FILESYSPATH, &p)) && p) {
        out = text::narrow(p);
        CoTaskMemFree(p);
    }
    return out;
}

template <class Dialog>
ComPtr<Dialog> make_dialog(REFCLSID clsid, FILEOPENDIALOGOPTIONS add, const wchar_t* title, const char* kind) {
    ComPtr<Dialog> dlg;
    if (FAILED(CoCreateInstance(clsid, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&dlg)))) return nullptr;
    FILEOPENDIALOGOPTIONS opts = 0;
    dlg->GetOptions(&opts);
    dlg->SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | add);
    if (title) dlg->SetTitle(title);
    apply_last_dir(dlg.Get(), kind);
    return dlg;
}

// One-file open/save dialog → path ("" = cancelled); remembers its folder.
std::string show_single(IFileDialog* dlg, HWND owner, const char* kind) {
    if (!dlg || dlg->Show(owner) != S_OK) return {};
    ComPtr<IShellItem> item;
    if (FAILED(dlg->GetResult(&item))) return {};
    std::string path = item_path(item.Get());
    remember_dir(kind, paths::parent(path));
    return path;
}

}  // namespace

// ==== single instance ===================================================================
bool Shell::forward_to_existing_instance(const std::vector<std::string>& utf8_paths) {
    if (g_instance_mutex) return false;   // we are the instance
    HANDLE m = CreateMutexW(nullptr, FALSE, kMutexName);
    const DWORD err = GetLastError();
    // ACCESS_DENIED: it exists but was created in another security context.
    const bool exists = m ? err == ERROR_ALREADY_EXISTS : err == ERROR_ACCESS_DENIED;
    if (!exists) {
        g_instance_mutex = m;
        return false;
    }

    // The first instance may still be starting up: wait up to ~5 s for its window.
    HWND target = nullptr;
    for (int i = 0; i < 100 && !target; ++i) {
        target = FindWindowExW(HWND_MESSAGE, nullptr, kInstanceClass, nullptr);
        if (!target) Sleep(50);
    }

    std::wstring payload;   // NUL-terminated absolute paths
    for (const std::string& p : utf8_paths) {
        if (p.empty()) continue;
        payload += text::widen(paths::absolute(p));
        payload += L'\0';
    }
    COPYDATASTRUCT cds{};
    cds.dwData = kCopyDataMagic;
    cds.cbData = static_cast<DWORD>(payload.size() * sizeof(wchar_t));
    cds.lpData = payload.empty() ? nullptr : payload.data();

    DWORD_PTR reply = 0;
    if (target) {
        AllowSetForegroundWindow(ASFW_ANY);
        if (!SendMessageTimeoutW(target, WM_COPYDATA, 0, reinterpret_cast<LPARAM>(&cds),
                                 SMTO_ABORTIFHUNG | SMTO_BLOCK, 5000, &reply))
            reply = 0;
    }
    if (reply) {
        if (m) CloseHandle(m);
        return true;
    }
    // Stale or hung instance: run normally (keep the mutex reference).
    g_instance_mutex = m;
    return false;
}

LRESULT CALLBACK Shell::instance_proc(HWND h, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_NCCREATE) {
        SetWindowLongPtrW(h, GWLP_USERDATA,
                          reinterpret_cast<LONG_PTR>(reinterpret_cast<CREATESTRUCTW*>(lp)->lpCreateParams));
    }
    auto* self = reinterpret_cast<Shell*>(GetWindowLongPtrW(h, GWLP_USERDATA));
    switch (msg) {
        case WM_COPYDATA: {
            const auto* cds = reinterpret_cast<const COPYDATASTRUCT*>(lp);
            if (!self || !cds || cds->dwData != kCopyDataMagic) return FALSE;
            const auto* p = static_cast<const wchar_t*>(cds->lpData);
            const size_t n = p ? cds->cbData / sizeof(wchar_t) : 0;
            for (size_t i = 0; i < n;) {
                size_t j = i;
                while (j < n && p[j]) ++j;
                if (j > i) self->pending_paths_.push_back(text::narrow(std::wstring_view(p + i, j - i)));
                i = j + 1;
            }
            // Reply right away so the sender can exit; open a moment later so
            // files arriving together become one queue.
            SetTimer(h, kOpenTimer, kOpenDelayMs, nullptr);
            return TRUE;
        }
        case WM_TIMER: {
            if (wp != kOpenTimer) break;
            KillTimer(h, kOpenTimer);
            if (!self) return 0;
            std::vector<std::string> paths;
            paths.swap(self->pending_paths_);
            App& app = App::get();
            if (!paths.empty()) app.open_paths(paths);
            app.restore_from_tray();
            return 0;
        }
        default: break;
    }
    return DefWindowProcW(h, msg, wp, lp);
}

// ==== lifecycle =========================================================================
Shell::Shell() = default;
Shell::~Shell() { shutdown(); }

bool Shell::smtc_active() const { return smtc_ && smtc_->active(); }

bool Shell::init(HWND main_hwnd) {
    if (main_) return main_ == main_hwnd;   // already initialised
    main_ = main_hwnd;
    HINSTANCE inst = GetModuleHandleW(nullptr);

    WNDCLASSEXW wc{};
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = instance_proc;
    wc.hInstance = inst;
    wc.lpszClassName = kInstanceClass;
    RegisterClassExW(&wc);   // may already exist after a re-init
    instance_ = CreateWindowExW(0, kInstanceClass, L"WinPlayer", 0, 0, 0, 0, 0, HWND_MESSAGE, nullptr, inst, this);
    if (instance_) ChangeWindowMessageFilterEx(instance_, WM_COPYDATA, MSGFLT_ALLOW, nullptr);

    taskbar_created_ = RegisterWindowMessageW(L"TaskbarCreated");
    if (taskbar_created_) ChangeWindowMessageFilterEx(main_, taskbar_created_, MSGFLT_ALLOW, nullptr);

    listener_ = App::get().subscribe([this](AppEvent e) { on_app_event(e); });

    tray_set_icon();
    tray_tip_ = tooltip_for(App::get().now_playing());
    tray_add();

    smtc_ = std::make_unique<Smtc>();
    if (!smtc_->init(main_)) {
        smtc_.reset();
        for (int i = 0; i < kMediaKeyCount; ++i)
            RegisterHotKey(main_, kHotkeyBase + i, MOD_NOREPEAT, kMediaKeys[i].vk);   // may be taken
        hotkeys_ = true;
        OutputDebugStringA("[shell] SMTC unavailable: media-key hotkeys registered\n");
    }
    refresh_now_playing();
    return instance_ != nullptr;
}

void Shell::shutdown() {
    if (listener_) {
        App::get().unsubscribe(listener_);
        listener_ = 0;
    }
    if (tray_added_) {
        NOTIFYICONDATAW nid = tray_data(main_);
        Shell_NotifyIconW(NIM_DELETE, &nid);
        tray_added_ = false;
    }
    if (tray_icon_) {
        DestroyIcon(tray_icon_);
        tray_icon_ = nullptr;
        tray_icon_px_ = 0;
    }
    smtc_.reset();
    if (hotkeys_) {
        for (int i = 0; i < kMediaKeyCount; ++i) UnregisterHotKey(main_, kHotkeyBase + i);
        hotkeys_ = false;
    }
    for (WindowIcons& w : window_icons_) {
        if (IsWindow(w.hwnd)) {
            SendMessageW(w.hwnd, WM_SETICON, ICON_BIG, 0);
            SendMessageW(w.hwnd, WM_SETICON, ICON_SMALL, 0);
        }
        DestroyIcon(w.big_icon);
        DestroyIcon(w.small_icon);
    }
    window_icons_.clear();
    if (instance_) {
        DestroyWindow(instance_);
        instance_ = nullptr;
    }
    pending_paths_.clear();
    tray_tip_.clear();
    main_ = nullptr;
}

void Shell::on_app_event(AppEvent e) {
    // LibraryChanged: the now-playing tags may have been read meanwhile
    // (cheap: unchanged state is not re-sent).
    if (e == AppEvent::TrackChanged || e == AppEvent::PlayStateChanged || e == AppEvent::LibraryChanged)
        refresh_now_playing();
}

void Shell::refresh_now_playing() {
    App& app = App::get();
    const TrackInfo* t = app.now_playing();
    if (smtc_) smtc_->update(t, app.state());
    tray_update_tip(tooltip_for(t));
}

// ==== messages ==========================================================================
bool Shell::handle_message(UINT msg, WPARAM wp, LPARAM lp, LRESULT& result) {
    if (!main_) return false;
    App& app = App::get();
    switch (msg) {
        case WM_APP_TRAY:
            // NOTIFYICON_VERSION_4: LOWORD(lp) = event, wp = anchor point.
            switch (LOWORD(lp)) {
                case NIN_SELECT:
                case NIN_KEYSELECT: app.command(AppCommand::ShowWindow); break;
                case WM_CONTEXTMENU: {
                    POINT pt{GET_X_LPARAM(wp), GET_Y_LPARAM(wp)};
                    if (pt.x == 0 && pt.y == 0) GetCursorPos(&pt);
                    tray_menu(pt);
                    break;
                }
                default: break;
            }
            result = 0;
            return true;

        case WM_APP_SMTC:
            app.command(static_cast<AppCommand>(wp));
            result = 0;
            return true;

        case WM_HOTKEY: {
            const int i = static_cast<int>(wp) - kHotkeyBase;
            if (!hotkeys_ || i < 0 || i >= kMediaKeyCount) return false;
            app.command(kMediaKeys[i].cmd);
            result = 0;
            return true;
        }

        case WM_APPCOMMAND: {
            AppCommand cmd;
            switch (GET_APPCOMMAND_LPARAM(lp)) {
                case APPCOMMAND_MEDIA_PLAY_PAUSE: cmd = AppCommand::PlayPause; break;
                case APPCOMMAND_MEDIA_PLAY: cmd = AppCommand::Play; break;
                case APPCOMMAND_MEDIA_PAUSE: cmd = AppCommand::Pause; break;
                case APPCOMMAND_MEDIA_STOP: cmd = AppCommand::Stop; break;
                case APPCOMMAND_MEDIA_NEXTTRACK: cmd = AppCommand::Next; break;
                case APPCOMMAND_MEDIA_PREVIOUSTRACK: cmd = AppCommand::Prev; break;
                default: return false;   // volume keys etc.: system default
            }
            app.command(cmd);
            result = TRUE;
            return true;
        }

        case WM_DPICHANGED: {
            const UINT dpi = LOWORD(wp);
            tray_set_icon();
            for (const WindowIcons& w : window_icons_) {
                if (w.hwnd == main_) {
                    set_window_icons(main_, dpi);
                    break;
                }
            }
            return false;   // the window still handles it
        }

        default:
            if (taskbar_created_ && msg == taskbar_created_) {   // Explorer restarted / DPI change
                tray_added_ = false;
                tray_set_icon();
                tray_add();
                result = 0;
                return true;
            }
            return false;
    }
}

// ==== tray ==============================================================================
bool Shell::tray_add() {
    NOTIFYICONDATAW nid = tray_data(main_);
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    nid.uCallbackMessage = WM_APP_TRAY;
    nid.hIcon = tray_icon_ ? tray_icon_ : LoadIconW(nullptr, IDI_APPLICATION);   // shared: never destroyed
    copy_tip(nid, tray_tip_);
    if (!Shell_NotifyIconW(NIM_ADD, &nid) && !Shell_NotifyIconW(NIM_MODIFY, &nid)) return false;
    nid.uVersion = NOTIFYICON_VERSION_4;
    Shell_NotifyIconW(NIM_SETVERSION, &nid);
    tray_added_ = true;
    return true;
}

void Shell::tray_update_tip(const std::wstring& tip) {
    if (tip == tray_tip_) return;
    tray_tip_ = tip;
    if (!tray_added_) return;
    NOTIFYICONDATAW nid = tray_data(main_);
    nid.uFlags = NIF_TIP | NIF_SHOWTIP;
    copy_tip(nid, tray_tip_);
    Shell_NotifyIconW(NIM_MODIFY, &nid);
}

// The notification area lives on the primary monitor's taskbar, so the icon
// follows the system DPI (as LoadIconMetric does), not the DPI of whatever
// monitor the main window is on. Re-rendered only when the size changes.
void Shell::tray_set_icon() {
    const int px = GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem());
    if (tray_icon_ && px == tray_icon_px_) return;
    HICON icon = render_app_icon(px);
    if (!icon) return;
    HICON old = tray_icon_;
    tray_icon_ = icon;
    tray_icon_px_ = px;
    if (tray_added_) {
        NOTIFYICONDATAW nid = tray_data(main_);
        nid.uFlags = NIF_ICON;
        nid.hIcon = tray_icon_;
        Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
    if (old) DestroyIcon(old);
}

void Shell::tray_menu(POINT pt) {
    enum : UINT { kPlayPause = 1, kPrev, kNext, kShow, kExit };
    App& app = App::get();
    HMENU menu = CreatePopupMenu();
    if (!menu) return;
    const bool playing = app.state() == PlayState::Playing;
    AppendMenuW(menu, MF_STRING, kPlayPause, playing ? T(L"Pause", L"暂停") : T(L"Play", L"播放"));
    AppendMenuW(menu, MF_STRING, kPrev, T(L"Previous", L"上一首"));
    AppendMenuW(menu, MF_STRING, kNext, T(L"Next", L"下一首"));
    AppendMenuW(menu, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(menu, MF_STRING, kShow, T(L"Show WinPlayer", L"显示 WinPlayer"));
    AppendMenuW(menu, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(menu, MF_STRING, kExit, T(L"Exit", L"退出"));
    SetMenuDefaultItem(menu, kShow, FALSE);

    // Required for the menu to close when the user clicks elsewhere.
    SetForegroundWindow(main_);
    const UINT align = GetSystemMetrics(SM_MENUDROPALIGNMENT) ? TPM_RIGHTALIGN : TPM_LEFTALIGN;
    const UINT cmd = static_cast<UINT>(TrackPopupMenuEx(
        menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | align, pt.x, pt.y, main_, nullptr));
    PostMessageW(main_, WM_NULL, 0, 0);
    DestroyMenu(menu);

    switch (cmd) {
        case kPlayPause: app.command(AppCommand::PlayPause); break;
        case kPrev: app.command(AppCommand::Prev); break;
        case kNext: app.command(AppCommand::Next); break;
        case kShow: app.command(AppCommand::ShowWindow); break;
        case kExit: app.command(AppCommand::Exit); break;
        default: break;
    }
}

// ==== window icons ======================================================================
void Shell::apply_window_icon(HWND hwnd) {
    if (!hwnd) return;
    // Forget windows that no longer exist.
    window_icons_.erase(std::remove_if(window_icons_.begin(), window_icons_.end(),
                                       [](const WindowIcons& w) {
                                           if (IsWindow(w.hwnd)) return false;
                                           DestroyIcon(w.big_icon);
                                           DestroyIcon(w.small_icon);
                                           return true;
                                       }),
                        window_icons_.end());
    set_window_icons(hwnd, GetDpiForWindow(hwnd));
}

void Shell::set_window_icons(HWND hwnd, UINT dpi) {
    if (!dpi) dpi = 96;
    HICON big = render_app_icon(GetSystemMetricsForDpi(SM_CXICON, dpi));
    HICON small_ = render_app_icon(GetSystemMetricsForDpi(SM_CXSMICON, dpi));
    if (!big || !small_) {
        if (big) DestroyIcon(big);
        if (small_) DestroyIcon(small_);
        return;
    }
    SendMessageW(hwnd, WM_SETICON, ICON_BIG, reinterpret_cast<LPARAM>(big));
    SendMessageW(hwnd, WM_SETICON, ICON_SMALL, reinterpret_cast<LPARAM>(small_));
    for (WindowIcons& w : window_icons_) {
        if (w.hwnd == hwnd) {
            DestroyIcon(w.big_icon);
            DestroyIcon(w.small_icon);
            w.big_icon = big;
            w.small_icon = small_;
            return;
        }
    }
    window_icons_.push_back(WindowIcons{hwnd, big, small_});
}

// ==== dialogs ===========================================================================
std::vector<std::string> Shell::open_audio_files(HWND owner) {
    auto dlg = make_dialog<IFileOpenDialog>(CLSID_FileOpenDialog, FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST,
                                            T(L"Open music files", L"打开音乐文件"), "audio");
    if (!dlg) return {};
    std::vector<std::string> exts = supported_extensions();
    if (exts.empty()) exts = {".mp3", ".flac", ".wav", ".ogg", ".m4a", ".aac", ".wma"};
    std::wstring spec;
    for (const std::string& e : exts) {
        if (!spec.empty()) spec += L';';
        spec += L'*' + text::widen(e);
    }
    spec += L";*.m3u;*.m3u8;*.cue";
    const COMDLG_FILTERSPEC types[] = {
        {T(L"Music and playlists", L"音乐和歌单"), spec.c_str()},
        {T(L"All files", L"所有文件"), L"*.*"},
    };
    dlg->SetFileTypes(2, types);
    dlg->SetFileTypeIndex(1);
    if (dlg->Show(owner) != S_OK) return {};

    std::vector<std::string> out;
    ComPtr<IShellItemArray> items;
    DWORD n = 0;
    if (FAILED(dlg->GetResults(&items)) || FAILED(items->GetCount(&n))) return {};
    out.reserve(n);
    for (DWORD i = 0; i < n; ++i) {
        ComPtr<IShellItem> item;
        if (SUCCEEDED(items->GetItemAt(i, &item))) {
            std::string p = item_path(item.Get());
            if (!p.empty()) out.push_back(std::move(p));
        }
    }
    if (!out.empty()) remember_dir("audio", paths::parent(out.front()));
    return out;
}

std::string Shell::pick_folder(HWND owner, const wchar_t* title) {
    auto dlg = make_dialog<IFileOpenDialog>(CLSID_FileOpenDialog, FOS_PICKFOLDERS, title, "folder");
    if (!dlg || dlg->Show(owner) != S_OK) return {};
    ComPtr<IShellItem> item;
    if (FAILED(dlg->GetResult(&item))) return {};
    std::string dir = item_path(item.Get());
    remember_dir("folder", paths::parent(dir));   // next time: show its siblings
    return dir;
}

std::string Shell::open_playlist_file(HWND owner) {
    auto dlg = make_dialog<IFileOpenDialog>(CLSID_FileOpenDialog, FOS_FILEMUSTEXIST,
                                            T(L"Import playlist", L"导入歌单"), "playlist");
    if (!dlg) return {};
    const COMDLG_FILTERSPEC types[] = {
        {T(L"Playlists (*.m3u, *.m3u8)", L"歌单 (*.m3u, *.m3u8)"), L"*.m3u;*.m3u8"},
        {T(L"All files", L"所有文件"), L"*.*"},
    };
    dlg->SetFileTypes(2, types);
    dlg->SetFileTypeIndex(1);
    return show_single(dlg.Get(), owner, "playlist");
}

std::string Shell::save_playlist_file(HWND owner, const std::string& default_name) {
    auto dlg = make_dialog<IFileSaveDialog>(CLSID_FileSaveDialog, FOS_OVERWRITEPROMPT | FOS_NOREADONLYRETURN,
                                            T(L"Export playlist", L"导出歌单"), "playlist");
    if (!dlg) return {};
    const COMDLG_FILTERSPEC types[] = {{T(L"M3U8 playlist (*.m3u8)", L"M3U8 歌单 (*.m3u8)"), L"*.m3u8"}};
    dlg->SetFileTypes(1, types);
    dlg->SetDefaultExtension(L"m3u8");
    // File-name-safe default.
    std::wstring name = text::widen(default_name);
    for (wchar_t& c : name)
        if (c < 32 || wcschr(L"\\/:*?\"<>|", c)) c = L'_';
    while (!name.empty() && (name.back() == L'.' || name.back() == L' ')) name.pop_back();
    if (name.empty()) name = T(L"Playlist", L"歌单");
    dlg->SetFileName(name.c_str());
    return show_single(dlg.Get(), owner, "playlist");
}

void Shell::show_in_explorer(const std::string& utf8_path) {
    if (utf8_path.empty()) return;
    if (!paths::exists(utf8_path)) {   // gone: open the folder if it is still there
        const std::string dir = paths::parent(utf8_path);
        if (paths::is_dir(dir)) ShellExecuteW(nullptr, L"open", text::widen(dir).c_str(), nullptr, nullptr, SW_SHOWNORMAL);
        return;
    }
    std::wstring w = text::widen(utf8_path);
    std::replace(w.begin(), w.end(), L'/', L'\\');
    HRESULT hr = E_FAIL;
    if (PIDLIST_ABSOLUTE pidl = ILCreateFromPathW(w.c_str())) {
        hr = SHOpenFolderAndSelectItems(pidl, 0, nullptr, 0);
        ILFree(pidl);
    }
    if (FAILED(hr)) {
        const std::wstring args = L"/select,\"" + w + L"\"";
        ShellExecuteW(nullptr, L"open", L"explorer.exe", args.c_str(), nullptr, SW_SHOWNORMAL);
    }
}

}  // namespace wp
