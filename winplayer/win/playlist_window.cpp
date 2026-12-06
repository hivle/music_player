#include "playlist_window.h"

#include "app.h"
#include "dock.h"
#include "i18n.h"

#include "../core/playlist.h"
#include "../core/text.h"

#include <commctrl.h>
#include <shellapi.h>
#include <windowsx.h>

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <cwchar>

#ifndef EM_SETCUEBANNER
#define EM_SETCUEBANNER 0x1501
#endif

namespace wp {

using skin::BtnState;
using skin::Icon;

namespace {

// ---- geometry (DIPs) ---------------------------------------------------------
constexpr float kDefaultW = 380, kDefaultH = 340;
constexpr float kMinW = 300, kMinH = 200;
constexpr float kRowH = 22;
constexpr float kHeaderH = 24;
constexpr float kTabTop = 26, kTabH = 22;
constexpr float kToolTop = 53, kToolH = 22;
constexpr float kListTop = kToolTop + kToolH + 5;
constexpr float kFooterH = 22;
constexpr float kMargin = 6;
constexpr float kSbW = 8;
constexpr float kDurW = 46;
constexpr float kPlusW = 22, kArrowW = 16;
constexpr float kTabMinW = 44, kTabMaxW = 150;
constexpr float kSearchMinW = 110;

// ---- timers / messages / ids -------------------------------------------------------
constexpr UINT_PTR kTimerSearch = 0x5101;   // search debounce (150 ms)
constexpr UINT_PTR kTimerTags = 0x5102;     // tag request debounce (100 ms)
constexpr UINT_PTR kTimerScroll = 0x5103;   // drag auto-scroll (50 ms, while dragging at an edge)
constexpr UINT kMsgRenameEnd = WM_APP + 0x40;   // wParam = commit
constexpr UINT_PTR kSubSearch = 1, kSubRename = 2;
constexpr int kIdSearch = 0x51, kIdRename = 0x52;

enum Cmd : UINT {
    kCmdAddFiles = 100, kCmdAddFolder, kCmdImport,
    kCmdRemoveSel, kCmdRemoveDup, kCmdRemoveMissing, kCmdClear,
    kCmdSortTitle, kCmdSortArtist, kCmdSortAlbum, kCmdSortPath, kCmdSortDuration, kCmdSortTrackNo,
    kCmdSortRandom, kCmdSortReverse,
    kCmdNewList, kCmdRenameList, kCmdDeleteList, kCmdExportList,
    kCmdPlay, kCmdOpenFolder, kCmdCopyPath, kCmdLocate, kCmdProps, kCmdSelectAll,
};

constexpr COLORREF kEditBg = RGB(0x0E, 0x12, 0x16);    // = palette().panel
constexpr COLORREF kEditText = RGB(0xE8, 0xEE, 0xF4);  // = palette().text

bool key_down(int vk) { return GetKeyState(vk) < 0; }

// Under Wine, GDI child windows (our EDITs) are hidden behind a window's
// Direct2D swap chain. Development aid: echo their text with D2D there.
bool children_hidden_by_d2d() {
    static const int wine = [] {
        HMODULE nt = GetModuleHandleW(L"ntdll.dll");
        return nt && GetProcAddress(nt, "wine_get_version") ? 1 : 0;
    }();
    return wine != 0;
}

const gfx::TextStyle& name_style() {
    static const gfx::TextStyle s(gfx::pt(10));
    return s;
}
const gfx::TextStyle& name_bold_style() {
    static const gfx::TextStyle s = gfx::TextStyle(gfx::pt(10)).bold(DWRITE_FONT_WEIGHT_SEMI_BOLD);
    return s;
}
const gfx::TextStyle& index_style() {
    static const gfx::TextStyle s = gfx::TextStyle(gfx::pt(8)).right().no_ellipsis();
    return s;
}
const gfx::TextStyle& dur_style() {
    static const gfx::TextStyle s = gfx::TextStyle(gfx::pt(9)).right().no_ellipsis();
    return s;
}
const gfx::TextStyle& tab_style() {
    static const gfx::TextStyle s = gfx::TextStyle(gfx::pt(9)).center();
    return s;
}

void append_menu(HMENU m, UINT id, const wchar_t* text, bool enabled = true) {
    AppendMenuW(m, MF_STRING | (enabled ? 0u : static_cast<UINT>(MF_GRAYED)), id, text);
}

std::wstring trim_w(const std::wstring& s) {
    size_t a = 0, b = s.size();
    while (a < b && iswspace(s[a])) ++a;
    while (b > a && iswspace(s[b - 1])) --b;
    return s.substr(a, b - a);
}

}  // namespace

// =============================================================================
// TabStrip: playlist tabs, "+" and overflow arrows in one widget
// =============================================================================

class PlaylistWindow::TabStrip : public Widget {
public:
    static constexpr int kNone = -1, kPlus = -2, kLeft = -3, kRight = -4;

    explicit TabStrip(PlaylistWindow& o) : o_(o) {}

    struct Tab {
        std::wstring name;
        float x = 0, w = 0;   // content coordinates
        bool truncated = false;
    };
    std::vector<Tab> tabs;
    int active = -1;
    float scroll = 0;
    float content_w = 0;

    void set_tabs(std::vector<std::wstring> names, int act) {
        tabs.resize(names.size());
        float x = 0;
        for (size_t i = 0; i < names.size(); ++i) {
            Tab& t = tabs[i];
            t.name = std::move(names[i]);
            const float tw = gfx::measure_text(t.name, tab_style()).width + 22;
            t.w = std::clamp(tw, kTabMinW, kTabMaxW);
            t.truncated = tw > kTabMaxW;
            t.x = x;
            x += t.w + 1;
        }
        content_w = tabs.empty() ? 0 : x - 1;
        active = act;
        clamp_scroll();
        if (active >= 0) ensure_visible(active);
        invalidate();
    }

    bool overflow() const { return content_w > skin::width(rect) - kPlusW - 3; }

    D2D1_RECT_F plus_rect() const {
        if (overflow()) return skin::rect(rect.right - kPlusW, rect.top + 1, rect.right, rect.bottom - 1);
        const float x = rect.left + content_w + 3;
        return skin::rect(x, rect.top + 1, x + kPlusW, rect.bottom - 1);
    }
    D2D1_RECT_F right_rect() const {
        const float r = rect.right - kPlusW - 2;
        return skin::rect(r - kArrowW, rect.top + 1, r, rect.bottom - 1);
    }
    D2D1_RECT_F left_rect() const {
        const D2D1_RECT_F rr = right_rect();
        return skin::rect(rr.left - kArrowW, rr.top, rr.left, rr.bottom);
    }
    D2D1_RECT_F viewport() const {
        if (!overflow()) return skin::rect(rect.left, rect.top, rect.left + content_w, rect.bottom);
        return skin::rect(rect.left, rect.top, left_rect().left - 3, rect.bottom);
    }
    D2D1_RECT_F tab_rect(int i) const {
        const float x = rect.left + tabs[static_cast<size_t>(i)].x - scroll;
        return skin::rect(x, rect.top, x + tabs[static_cast<size_t>(i)].w, rect.bottom);
    }
    float max_scroll() const {
        return overflow() ? std::max(0.0f, content_w - skin::width(viewport())) : 0.0f;
    }
    void clamp_scroll() { scroll = std::clamp(scroll, 0.0f, max_scroll()); }
    void ensure_visible(int i) {
        if (i < 0 || i >= static_cast<int>(tabs.size())) return;
        const float vw = skin::width(viewport());
        const Tab& t = tabs[static_cast<size_t>(i)];
        if (t.x < scroll) scroll = t.x;
        else if (t.x + t.w > scroll + vw) scroll = t.x + t.w - vw;
        clamp_scroll();
    }
    void scroll_by(float d) {
        const float old = scroll;
        scroll += d;
        clamp_scroll();
        if (scroll != old) {
            invalidate();
            o_.place_edits();
        }
    }

    int part_at(float x, float y) const {
        if (!skin::contains(rect, x, y)) return kNone;
        if (skin::contains(plus_rect(), x, y)) return kPlus;
        if (overflow()) {
            if (skin::contains(left_rect(), x, y)) return kLeft;
            if (skin::contains(right_rect(), x, y)) return kRight;
        }
        const D2D1_RECT_F vp = viewport();
        if (!skin::contains(vp, x, y)) return kNone;
        for (int i = 0; i < static_cast<int>(tabs.size()); ++i) {
            const D2D1_RECT_F r = tab_rect(i);
            if (x >= r.left && x < r.right) return i;
        }
        return kNone;
    }

    void paint(ID2D1RenderTarget* rt, const SkinState& s) override {
        skin::Canvas& c = s.canvas;
        const skin::Palette& p = skin::palette();
        const D2D1_RECT_F vp = viewport();
        rt->PushAxisAlignedClip(vp, D2D1_ANTIALIAS_MODE_ALIASED);
        for (int i = 0; i < static_cast<int>(tabs.size()); ++i) {
            const D2D1_RECT_F r = tab_rect(i);
            if (r.right < vp.left || r.left > vp.right) continue;
            const D2D1_COLOR_F col = skin::draw_tab(c, r, i == active, i == hover_);
            if (i == o_.rename_tab_) continue;
            gfx::draw_text(rt, tabs[static_cast<size_t>(i)].name, skin::rect(r.left + 9, r.top + 1, r.right - 9, r.bottom),
                           tab_style(), c.solid(col));
        }
        rt->PopAxisAlignedClip();
        if (overflow()) {
            for (int k = 0; k < 2; ++k) {
                const bool left = k == 0;
                const D2D1_RECT_F r = left ? left_rect() : right_rect();
                const bool en = left ? scroll > 0.5f : scroll < max_scroll() - 0.5f;
                const int part = left ? kLeft : kRight;
                BtnState st = !en ? BtnState::Disabled
                                  : (hover_ == part ? (press_ == part ? BtnState::Pressed : BtnState::Hover) : BtnState::Normal);
                const D2D1_COLOR_F col = skin::draw_flat_button(c, r, st);
                if (left) {
                    // Mirror the "play" triangle around the button centre.
                    D2D1_MATRIX_3X2_F old;
                    rt->GetTransform(&old);
                    const D2D1_POINT_2F ctr{(r.left + r.right) * 0.5f, (r.top + r.bottom) * 0.5f};
                    rt->SetTransform(D2D1::Matrix3x2F::Rotation(180.0f, ctr) * old);
                    skin::draw_icon(c, Icon::Play, r, col, 8);
                    rt->SetTransform(old);
                } else {
                    skin::draw_icon(c, Icon::Play, r, col, 8);
                }
            }
        }
        const D2D1_RECT_F pr = plus_rect();
        const BtnState st = hover_ == kPlus ? (press_ == kPlus ? BtnState::Pressed : BtnState::Hover) : BtnState::Normal;
        const D2D1_COLOR_F col = skin::draw_flat_button(c, pr, st);
        skin::draw_icon(c, Icon::Plus, pr, st == BtnState::Normal ? p.text2 : col, 10);
    }

    void on_mouse_down(float x, float y) override {
        press_ = part_at(x, y);
        if (press_ >= 0) {
            if (press_ != active) App::get().show_playlist_tab(press_);
        } else if (press_ == kLeft) {
            scroll_by(-std::max(60.0f, skin::width(viewport()) * 0.6f));
        } else if (press_ == kRight) {
            scroll_by(std::max(60.0f, skin::width(viewport()) * 0.6f));
        }
        invalidate();
    }
    void on_double_click(float x, float y) override {
        const int part = part_at(x, y);
        if (part >= 0) {
            press_ = kNone;
            o_.begin_rename(part);
        } else {
            on_mouse_down(x, y);
        }
    }
    void on_mouse_up(float x, float y, bool inside) override {
        const int part = press_;
        press_ = kNone;
        invalidate();
        if (part == kPlus && part_at(x, y) == kPlus) o_.new_list();
    }
    void on_mouse_move(float x, float y) override {
        const int part = part_at(x, y);
        if (part != hover_) {
            hover_ = part;
            invalidate();
        }
    }
    void on_mouse_leave() override {
        if (hover_ != kNone) {
            hover_ = kNone;
            invalidate();
        }
    }
    void on_capture_lost() override { press_ = kNone; }
    bool on_wheel(float notches) override {
        if (!overflow()) return false;
        scroll_by(-notches * 48.0f);
        return true;
    }
    bool dynamic_tooltip() const override { return true; }
    bool tooltip_text(std::wstring& out) override {
        out.clear();
        if (hover_ == kPlus) out = T(L"New playlist", L"新建列表");
        else if (hover_ >= 0 && hover_ < static_cast<int>(tabs.size()) && tabs[static_cast<size_t>(hover_)].truncated)
            out = tabs[static_cast<size_t>(hover_)].name;
        return !out.empty();
    }

private:
    PlaylistWindow& o_;
    int hover_ = kNone;
    int press_ = kNone;
};

// =============================================================================
// ListView / ListScroll / SearchFrame: thin widgets forwarding to the window
// =============================================================================

class PlaylistWindow::ListView : public Widget {
public:
    explicit ListView(PlaylistWindow& o) : o_(o) {}
    void paint(ID2D1RenderTarget* rt, const SkinState&) override { o_.paint_list(rt); }
    D2D1_RECT_F paint_bounds() const override { return skin::inflate(rect, 1, 1); }
    void on_mouse_down(float x, float y) override { o_.list_down(x, y, false); }
    void on_double_click(float x, float y) override { o_.list_down(x, y, true); }
    void on_mouse_move(float x, float y) override { o_.list_move(x, y, pressed); }
    void on_mouse_up(float x, float y, bool) override { o_.list_up(x, y); }
    void on_mouse_leave() override { o_.list_leave(); }
    void on_capture_lost() override { o_.list_cancel(); }
    bool on_wheel(float notches) override { return o_.list_wheel(notches); }

private:
    PlaylistWindow& o_;
};

class PlaylistWindow::ListScroll : public ScrollBar {
public:
    explicit ListScroll(PlaylistWindow& o) : ScrollBar(true), o_(o) {}
    bool on_wheel(float notches) override { return o_.list_wheel(notches); }

private:
    PlaylistWindow& o_;
};

class PlaylistWindow::SearchFrame : public Widget {
public:
    explicit SearchFrame(PlaylistWindow& o) : o_(o) {}
    void paint(ID2D1RenderTarget* rt, const SkinState&) override { o_.paint_search(rt); }
    void on_mouse_down(float x, float y) override {
        if (o_.edit_) {
            SetFocus(o_.edit_);
            SendMessageW(o_.edit_, EM_SETSEL, 0, -1);
        }
    }

private:
    PlaylistWindow& o_;
};

// =============================================================================
// PlaylistWindow
// =============================================================================

PlaylistWindow::PlaylistWindow() = default;

PlaylistWindow::~PlaylistWindow() {
    if (token_) App::get().unsubscribe(token_);
    token_ = 0;
    destroy();   // while the derived object is alive (handle() sees WM_DESTROY)
    if (font_) DeleteObject(font_);
    if (edit_brush_) DeleteObject(edit_brush_);
}

bool PlaylistWindow::create(HWND owner) {
    if (hwnd()) return true;
    App& app = App::get();
    if (!close_) {
        close_ = add<Button>(ButtonStyle::Flat, Icon::Close);
        close_->tooltip = T(L"Close", L"关闭");
        close_->on_click = [] { App::get().show_playlist(false); };

        tabs_ = add<TabStrip>(*this);

        auto tool = [this](Icon icon, const wchar_t* text, const wchar_t* tip) {
            Button* b = add<Button>(ButtonStyle::Text, icon, text);
            b->dropdown = true;
            b->icon_size = 11;
            b->tooltip = tip;
            return b;
        };
        add_b_ = tool(Icon::Plus, T(L"Add", L"添加"), T(L"Add files, folders or playlists", L"添加文件、文件夹或播放列表"));
        add_b_->on_click = [this] { menu_add(add_b_); };
        rem_b_ = tool(Icon::Minus, T(L"Remove", L"删除"), T(L"Remove tracks", L"删除歌曲"));
        rem_b_->on_click = [this] { menu_remove(rem_b_); };
        sort_b_ = tool(Icon::Sort, T(L"Sort", L"排序"), T(L"Sort the list", L"排序列表"));
        sort_b_->on_click = [this] { menu_sort(sort_b_); };
        list_b_ = tool(Icon::Playlist, T(L"List", L"列表"), T(L"Playlist management", L"列表管理"));
        list_b_->on_click = [this] { menu_list(list_b_); };
        locate_b_ = add<Button>(ButtonStyle::Text, Icon::Locate);
        locate_b_->icon_size = 13;
        locate_b_->tooltip = T(L"Locate the playing track", L"定位当前播放歌曲");
        locate_b_->on_click = [] { App::get().locate_now_playing(); };

        search_ = add<SearchFrame>(*this);
        clear_b_ = add<Button>(ButtonStyle::Flat, Icon::Close);
        clear_b_->icon_size = 8;
        clear_b_->tooltip = T(L"Clear search", L"清除搜索");
        clear_b_->visible = false;
        clear_b_->on_click = [this] {
            set_search_text(L"", true);
            if (edit_) SetFocus(edit_);
        };

        view_w_ = add<ListView>(*this);
        sb_ = add<ListScroll>(*this);
        sb_->on_scroll = [this](double pos) { set_top(static_cast<int>(std::lround(pos))); };

        footer_ = add<Label>(L"", gfx::TextStyle(gfx::pt(8.5f)));
        footer_->role = skin::Role::Text2;
    }
    set_min_size(kMinW, kMinH);

    // Geometry: saved, else directly below the owner (main window).
    const std::string saved = app.settings().get("playlist.window");
    RECT r{0, 0, 0, 0};
    bool docked = false;
    const bool have = !saved.empty() && DockManager::parse(saved, r, docked);
    RECT orc{0, 0, 0, 0};
    const bool below_owner = !have && owner && GetWindowRect(owner, &orc);
    if (!have) {
        if (below_owner)
            r = RECT{orc.left, orc.bottom, orc.left + static_cast<LONG>(kDefaultW), orc.bottom + static_cast<LONG>(kDefaultH)};
        else
            r = RECT{static_cast<LONG>(CW_USEDEFAULT), 0, static_cast<LONG>(kDefaultW), static_cast<LONG>(kDefaultH)};
    }
    if (!SkinWindow::create(T(L"Playlist", L"播放列表"), r, owner, true, false)) return false;
    if (below_owner) move_to(orc.left, orc.bottom);   // re-place in px at the final DPI

    create_edits();
    DragAcceptFiles(hwnd(), TRUE);
    app.dock().add(this);
    if (have) app.dock().restore(this, saved);
    if (!token_) token_ = app.subscribe([this](AppEvent e) { on_app_event(e); });
    rebuild_tabs();
    sync(true);
    layout(client_size().width, client_size().height);
    return true;
}

void PlaylistWindow::save_state() {
    if (!hwnd()) return;
    App& app = App::get();
    const std::string s = app.dock().save(this);
    if (!s.empty()) app.settings().set("playlist.window", s);
}

// ---- model access -----------------------------------------------------------------

int PlaylistWindow::list_index() const {
    App& app = App::get();
    const int n = app.playlist_count();
    if (n <= 0) return -1;
    return std::clamp(app.shown_playlist(), 0, n - 1);
}

Playlist* PlaylistWindow::list() const {
    const int i = list_index();
    return i >= 0 ? &App::get().playlist(i) : nullptr;
}

int PlaylistWindow::count() const {
    if (filtered_) return static_cast<int>(view_.size());
    const Playlist* pl = list();
    return pl ? static_cast<int>(pl->size()) : 0;
}

int PlaylistWindow::real_row(int v) const { return filtered_ ? view_[static_cast<size_t>(v)] : v; }

int PlaylistWindow::view_row(int real) const {
    if (real < 0) return -1;
    if (!filtered_) return real < count() ? real : -1;
    auto it = std::lower_bound(view_.begin(), view_.end(), real);
    return (it != view_.end() && *it == real) ? static_cast<int>(it - view_.begin()) : -1;
}

int PlaylistWindow::view_row_of_id(uint64_t id) const {
    if (!id) return -1;
    const Playlist* pl = list();
    return pl ? view_row(pl->index_of(id)) : -1;
}

uint64_t PlaylistWindow::id_at(int v) const {
    const Playlist* pl = list();
    if (!pl || v < 0 || v >= count()) return 0;
    return pl->at(static_cast<size_t>(real_row(v))).id;
}

uint64_t PlaylistWindow::playing_id() const {
    App& app = App::get();
    const TrackInfo* t = app.now_playing();
    if (!t || app.playing_playlist() != list_index() || list_index() < 0) return 0;
    return t->id;
}

const PlaylistWindow::RowText& PlaylistWindow::row_text(int v) {
    const Playlist* pl = list();
    if (cache_list_ != pl || cache_version_ != pl->version() || text_cache_.size() > 4096) {
        text_cache_.clear();
        cache_list_ = pl;
        cache_version_ = pl->version();
    }
    const TrackInfo& t = pl->at(static_cast<size_t>(real_row(v)));
    auto it = text_cache_.find(t.id);
    if (it != text_cache_.end()) return it->second;
    RowText rt;
    rt.name = text::widen(t.display_name());
    rt.known = t.duration > 0 && t.playable();
    if (rt.known) {
        const std::string d = text::format_time(t.duration);
        size_t n = std::min<size_t>(d.size(), 13);
        for (size_t i = 0; i < n; ++i) rt.dur[i] = static_cast<wchar_t>(d[i]);
        rt.dur_len = static_cast<uint8_t>(n);
    } else {
        std::wcscpy(rt.dur, L"--:--");
        rt.dur_len = 5;
    }
    return text_cache_.emplace(t.id, std::move(rt)).first->second;
}

// ---- events / sync -------------------------------------------------------------------

void PlaylistWindow::on_app_event(AppEvent e) {
    if (!hwnd()) return;
    switch (e) {
        case AppEvent::PlaylistsChanged:
            rebuild_tabs();
            sync(false);
            break;
        case AppEvent::PlaylistContent:
            sync(false);
            break;
        case AppEvent::TrackChanged:
        case AppEvent::PlayStateChanged: {
            const uint64_t id = playing_id();
            const int st = static_cast<int>(App::get().state());
            if (id != painted_playing_ || st != painted_state_) {
                invalidate_id(painted_playing_);
                invalidate_id(id);
                painted_playing_ = id;
                painted_state_ = st;
            }
            break;
        }
        case AppEvent::SettingsChanged:
            text_cache_.clear();
            cache_list_ = nullptr;
            rebuild_tabs();
            invalidate();
            break;
        default:
            break;
    }
}

void PlaylistWindow::sync(bool force) {
    Playlist* pl = list();
    const bool list_changed = pl != shown_;
    if (list_changed) {
        if (shown_) saved_top_[shown_] = top_;
        if (dragging_ || press_active_) list_cancel();
        sel_.clear();
        caret_id_ = anchor_id_ = 0;
        hover_ = -1;
        wheel_acc_ = 0;
        shown_ = pl;
        auto it = saved_top_.find(pl);
        top_ = it != saved_top_.end() ? it->second : 0;
    }
    if (!pl) {
        filtered_ = false;
        view_.clear();
        update_scroll();
        update_footer();
        invalidate_list();
        return;
    }
    if (!force && !list_changed && pl->version() == seen_version_) return;
    seen_version_ = pl->version();
    refilter();
    // Selection survives sorting / filtering / tag updates (by id); drop ids
    // that left the list.
    for (auto it = sel_.begin(); it != sel_.end();) {
        if (pl->index_of(*it) < 0) it = sel_.erase(it);
        else ++it;
    }
    if (caret_id_ && pl->index_of(caret_id_) < 0) caret_id_ = 0;
    if (anchor_id_ && pl->index_of(anchor_id_) < 0) anchor_id_ = caret_id_;
    if (hover_ >= count()) hover_ = -1;
    // Index column width follows the digit count of the list size.
    int digits = 1;
    for (size_t n = pl->size(); n >= 10; n /= 10) ++digits;
    if (digits != index_digits_) {
        index_digits_ = digits;
        static const wchar_t zeros[] = L"0000000000";
        index_w_ = std::max(14.0f, gfx::measure_text(std::wstring_view(zeros, static_cast<size_t>(std::min(digits, 10))),
                                                     index_style()).width + 2);
    }
    update_scroll();
    update_footer();
    invalidate_list();
    schedule_tags();
}

void PlaylistWindow::rebuild_tabs() {
    if (!tabs_) return;
    App& app = App::get();
    std::vector<std::wstring> names;
    const int n = app.playlist_count();
    names.reserve(static_cast<size_t>(n));
    for (int i = 0; i < n; ++i) {
        std::wstring w = text::widen(app.playlist(i).name);
        if (w.empty()) w = T(L"(untitled)", L"(未命名)");
        names.push_back(std::move(w));
    }
    if (rename_ && rename_tab_ >= n) end_rename(false);
    tabs_->set_tabs(std::move(names), list_index());
    // Forget scroll positions of lists that no longer exist.
    for (auto it = saved_top_.begin(); it != saved_top_.end();) {
        bool alive = false;
        for (int i = 0; i < n && !alive; ++i) alive = &app.playlist(i) == it->first;
        if (alive) ++it;
        else it = saved_top_.erase(it);
    }
    place_edits();
}

void PlaylistWindow::refilter() {
    const Playlist* pl = list();
    filtered_ = pl && !text::trim(query_).empty();
    if (filtered_) view_ = pl->filter(query_);
    else std::vector<int>().swap(view_);
}

void PlaylistWindow::apply_search_now() {
    if (hwnd()) KillTimer(hwnd(), kTimerSearch);
    const std::string q = text::narrow(search_text());
    if (q == query_) return;
    query_ = q;
    refilter();
    hover_ = -1;
    top_ = 0;
    const int c = caret_row();
    update_scroll();
    if (c >= 0) ensure_visible(c);
    update_footer();
    invalidate_list();
    schedule_tags();
}

void PlaylistWindow::update_footer() {
    if (!footer_) return;
    const Playlist* pl = list();
    const int n = pl ? static_cast<int>(pl->size()) : 0;
    if (pl != total_list_ || (pl && pl->version() != total_version_)) {
        total_list_ = pl;
        total_version_ = pl ? pl->version() : 0;
        total_secs_ = pl ? pl->total_duration() : 0;
    }
    const std::wstring dur = text::widen(text::format_time(total_secs_));
    wchar_t buf[160];
    int len;
    if (ui_lang() == Lang::Zh) len = std::swprintf(buf, 160, L"%d 首 · %ls", n, dur.c_str());
    else len = std::swprintf(buf, 160, n == 1 ? L"%d track · %ls" : L"%d tracks · %ls", n, dur.c_str());
    if (len < 0) len = 0;
    if (filtered_) {
        const int f = static_cast<int>(view_.size());
        const int k = ui_lang() == Lang::Zh ? std::swprintf(buf + len, 160 - static_cast<size_t>(len), L" · 找到 %d 首", f)
                                            : std::swprintf(buf + len, 160 - static_cast<size_t>(len), L" · %d found", f);
        if (k > 0) len += k;
    }
    if (sel_.size() > 1) {
        const int s = static_cast<int>(sel_.size());
        const int k = ui_lang() == Lang::Zh ? std::swprintf(buf + len, 160 - static_cast<size_t>(len), L" · 已选 %d", s)
                                            : std::swprintf(buf + len, 160 - static_cast<size_t>(len), L" · %d selected", s);
        if (k > 0) len += k;
    }
    footer_->set_text(std::wstring_view(buf, static_cast<size_t>(len)));
}

void PlaylistWindow::update_scroll() {
    const int n = count();
    const int page = page_rows();
    top_ = std::clamp(top_, 0, std::max(0, n - page));
    if (sb_) {
        const bool was = sb_->scrollable();
        sb_->set(n, page, top_);
        if (was != sb_->scrollable()) invalidate_list();   // rows widen / narrow
    }
}

void PlaylistWindow::set_top(int t) {
    t = std::clamp(t, 0, std::max(0, count() - page_rows()));
    if (sb_) sb_->set(count(), page_rows(), t);
    if (t == top_) return;
    top_ = t;
    // The row under a resting mouse changed.
    if (hover_ >= 0 || dragging_) {
        POINT pt;
        GetCursorPos(&pt);
        ScreenToClient(hwnd(), &pt);
        const float y = pt.y / scale();
        if (dragging_) set_insertion(insertion_at(y));
        else hover_ = row_at(y);
    }
    invalidate_list();
    schedule_tags();
}

void PlaylistWindow::ensure_visible(int v) {
    if (v < 0) return;
    if (v < top_) set_top(v);
    else if (v >= top_ + page_rows()) set_top(v - page_rows() + 1);
}

void PlaylistWindow::schedule_tags() {
    if (hwnd()) SetTimer(hwnd(), kTimerTags, 100, nullptr);
}

void PlaylistWindow::request_visible_tags() {
    if (hwnd()) KillTimer(hwnd(), kTimerTags);
    const Playlist* pl = list();
    if (!pl || !visible()) return;
    std::vector<int> rows;
    const int end = std::min(count(), top_ + visible_rows());
    for (int v = top_; v < end; ++v) {
        const int r = real_row(v);
        if (pl->at(static_cast<size_t>(r)).state == TrackInfo::State::Unloaded) rows.push_back(r);
    }
    if (!rows.empty()) App::get().request_tags(list_index(), rows);
}

void PlaylistWindow::invalidate_list() {
    if (view_w_) invalidate(list_rect());
}

void PlaylistWindow::invalidate_view_row(int v) {
    if (v < 0 || v < top_ || v >= top_ + visible_rows()) return;
    const D2D1_RECT_F rr = rows_rect();
    D2D1_RECT_F r = row_rect(v);
    r.left = rr.left;
    r.right = rr.right;
    r.top = std::max(r.top, rr.top);
    r.bottom = std::min(r.bottom, rr.bottom);
    if (r.bottom > r.top) invalidate(r);
}

void PlaylistWindow::invalidate_id(uint64_t id) {
    if (id) invalidate_view_row(view_row_of_id(id));
}

// ---- geometry ----------------------------------------------------------------------

D2D1_RECT_F PlaylistWindow::list_rect() const {
    const D2D1_SIZE_F s = client_size();
    return skin::rect(kMargin, kListTop, s.width - kMargin, std::max(kListTop + kRowH, s.height - kFooterH - 1));
}

D2D1_RECT_F PlaylistWindow::rows_rect() const {
    const D2D1_RECT_F lr = list_rect();
    const bool scroll = count() > page_rows();
    return skin::rect(lr.left + 1, lr.top + 1, scroll ? lr.right - kSbW - 3 : lr.right - 1, lr.bottom - 1);
}

D2D1_RECT_F PlaylistWindow::row_rect(int v) const {
    const D2D1_RECT_F lr = list_rect();
    const bool scroll = count() > page_rows();
    const float y = lr.top + 1 + static_cast<float>(v - top_) * kRowH;
    return skin::rect(lr.left + 1, y, scroll ? lr.right - kSbW - 3 : lr.right - 1, y + kRowH);
}

int PlaylistWindow::page_rows() const {
    const D2D1_RECT_F lr = list_rect();
    return std::max(1, static_cast<int>(std::floor((skin::height(lr) - 2) / kRowH)));
}

int PlaylistWindow::visible_rows() const {
    const D2D1_RECT_F lr = list_rect();
    return std::max(1, static_cast<int>(std::ceil((skin::height(lr) - 2) / kRowH)));
}

int PlaylistWindow::row_at(float y) const {
    const D2D1_RECT_F lr = list_rect();
    const float top = lr.top + 1;
    if (y < top || y >= lr.bottom - 1) return -1;
    const int v = top_ + static_cast<int>(std::floor((y - top) / kRowH));
    return v < count() ? v : -1;
}

// ---- layout ---------------------------------------------------------------------------

void PlaylistWindow::layout(float w, float h) {
    if (!close_) return;
    close_->set_rect(w - 25, 3, 20, 18);
    tabs_->set_rect(skin::rect(kMargin, kTabTop, w - kMargin, kTabTop + kTabH));
    tabs_->clamp_scroll();

    // Toolbar: text buttons when they leave room for the search box, else icons.
    Button* tb[4] = {add_b_, rem_b_, sort_b_, list_b_};
    const Icon icons[4] = {Icon::Plus, Icon::Minus, Icon::Sort, Icon::Playlist};
    const wchar_t* labels[4] = {T(L"Add", L"添加"), T(L"Remove", L"删除"), T(L"Sort", L"排序"), T(L"List", L"列表")};
    float bw[4];
    float full = 0;
    for (int i = 0; i < 4; ++i) {
        bw[i] = std::ceil(gfx::measure_text(labels[i], tb[i]->text_style).width) + 24;
        full += bw[i] + 3;
    }
    const float locate_w = 24;
    compact_ = (w - 2 * kMargin) - (full + locate_w + 4) < kSearchMinW;
    float x = kMargin;
    for (int i = 0; i < 4; ++i) {
        tb[i]->set_icon(compact_ ? icons[i] : Icon::None);
        tb[i]->set_text(compact_ ? L"" : labels[i]);
        const float bwi = compact_ ? 32.0f : bw[i];
        tb[i]->set_rect(x, kToolTop, bwi, kToolH);
        x += bwi + 3;
    }
    locate_b_->set_rect(x, kToolTop, locate_w, kToolH);
    x += locate_w + 5;
    search_->set_rect(skin::rect(x, kToolTop, w - kMargin, kToolTop + kToolH));
    clear_b_->set_rect(w - kMargin - 19, kToolTop + 3, 16, 16);

    const D2D1_RECT_F lr = list_rect();
    view_w_->set_rect(lr);
    sb_->set_rect(skin::rect(lr.right - kSbW - 2, lr.top + 2, lr.right - 2, lr.bottom - 2));
    footer_->set_rect(skin::rect(kMargin + 4, h - kFooterH, w - 24, h - 1));
    update_scroll();
    update_edit_font();
    place_edits();
    schedule_tags();
}

// ---- painting --------------------------------------------------------------------------

void PlaylistWindow::paint(ID2D1RenderTarget* rt) {
    paint_body(rt);
    skin::Canvas& c = canvas();
    const D2D1_SIZE_F s = client_size();
    const D2D1_RECT_F& clip = paint_clip();
    if (clip.top < kHeaderH) paint_header(rt);
    skin::draw_separator(c, D2D1::Point2F(3, kTabTop + kTabH), D2D1::Point2F(s.width - 3, kTabTop + kTabH));
    // Size grip (bottom-right): three diagonal rows of dots.
    if (clip.bottom > s.height - 14 && clip.right > s.width - 14) {
        ID2D1SolidColorBrush* dark = c.solid(skin::black(0.45f));
        ID2D1SolidColorBrush* lite = c.solid(skin::white(0.16f));
        for (int i = 0; i < 3; ++i)
            for (int j = 0; j <= i; ++j) {
                const float px = s.width - 6 - static_cast<float>(j) * 3.5f;
                const float py = s.height - 6 - static_cast<float>(i - j) * 3.5f;
                rt->FillRectangle(skin::rect(px - 1, py - 1, px + 0.5f, py + 0.5f), dark);
                rt->FillRectangle(skin::rect(px - 1.5f, py - 1.5f, px, py), lite);
            }
    }
    paint_widgets(rt);
    if (rename_ && rename_tab_ >= 0 && rename_tab_ < static_cast<int>(tabs_->tabs.size())) {
        const D2D1_RECT_F tr = skin::inflate(tabs_->tab_rect(rename_tab_), -3, -3);
        rt->DrawRoundedRectangle(D2D1::RoundedRect(skin::inflate(tr, -0.5f, -0.5f), 2, 2),
                                 c.solid(skin::alpha(skin::palette().accent, 0.8f)), 1.0f);
        if (children_hidden_by_d2d()) {
            wchar_t buf[128];
            const int n = std::max(0, GetWindowTextW(rename_, buf, 128));
            rt->FillRectangle(skin::inflate(tr, -1, -1), c.solid(skin::palette().panel));
            gfx::draw_text(rt, std::wstring_view(buf, static_cast<size_t>(n)), skin::inflate(tr, -3, 0),
                           gfx::TextStyle(gfx::pt(9)), c.solid(skin::palette().text));
        }
    }
}

void PlaylistWindow::paint_header(ID2D1RenderTarget* rt) {
    skin::Canvas& c = canvas();
    const skin::Palette& p = skin::palette();
    skin::draw_icon(c, Icon::Playlist, skin::rect(8, 4, 24, 20), p.accent, 13);
    static const gfx::TextStyle title = gfx::TextStyle(gfx::pt(9)).bold(DWRITE_FONT_WEIGHT_SEMI_BOLD);
    gfx::draw_text(rt, T(L"Playlist", L"播放列表"), skin::rect(28, 1, client_size().width - 34, kHeaderH), title,
                   c.solid(p.text));
}

void PlaylistWindow::paint_search(ID2D1RenderTarget* rt) {
    skin::Canvas& c = canvas();
    const skin::Palette& p = skin::palette();
    const D2D1_RECT_F r = search_->rect;
    skin::draw_panel(c, r, 3.0f);
    if (search_focused_)
        rt->DrawRoundedRectangle(D2D1::RoundedRect(skin::inflate(r, -0.5f, -0.5f), 3, 3),
                                 c.solid(skin::alpha(p.accent, 0.75f)), 1.0f);
    skin::draw_icon(c, Icon::Search, skin::rect(r.left + 3, r.top, r.left + 19, r.bottom),
                    search_focused_ || filtered_ ? p.accent : p.text2, 11);
    if (edit_ && children_hidden_by_d2d()) {
        wchar_t buf[256];
        const int n = std::max(0, GetWindowTextW(edit_, buf, 256));
        const D2D1_RECT_F tr = skin::rect(r.left + 21, r.top, r.right - 21, r.bottom);
        static const gfx::TextStyle ts(gfx::pt(9));
        if (n > 0) gfx::draw_text(rt, std::wstring_view(buf, static_cast<size_t>(n)), tr, ts, c.solid(p.text));
        else if (!search_focused_) gfx::draw_text(rt, T(L"Search", L"搜索"), tr, ts, c.solid(p.text_disabled));
    }
}

void PlaylistWindow::paint_list(ID2D1RenderTarget* rt) {
    skin::Canvas& c = canvas();
    const skin::Palette& p = skin::palette();
    const D2D1_RECT_F lr = list_rect();
    skin::draw_panel(c, lr, 3.0f);
    const D2D1_RECT_F inner = skin::rect(lr.left + 1, lr.top + 1, lr.right - 1, lr.bottom - 1);
    const Playlist* pl = list();
    const int n = count();
    App& app = App::get();
    painted_playing_ = playing_id();
    painted_state_ = static_cast<int>(app.state());
    if (!pl || n == 0) {
        const wchar_t* msg = (pl && pl->size() > 0)
                                 ? T(L"No matching tracks", L"没有匹配的歌曲")
                                 : T(L"Drop music files here, or use Add", L"拖放音乐文件到这里，或点击“添加”");
        static const gfx::TextStyle hint = gfx::TextStyle(gfx::pt(9)).center().wrapping();
        gfx::draw_text(rt, msg, skin::rect(inner.left + 12, inner.top, inner.right - 12, std::min(inner.bottom, inner.top + 80)),
                       hint, c.solid(p.text_disabled));
        return;
    }
    const D2D1_RECT_F rows = rows_rect();
    const D2D1_RECT_F& clip = paint_clip();
    rt->PushAxisAlignedClip(rows, D2D1_ANTIALIAS_MODE_ALIASED);

    IDWriteTextFormat* f_name = gfx::format(name_style());
    IDWriteTextFormat* f_bold = gfx::format(name_bold_style());
    IDWriteTextFormat* f_idx = gfx::format(index_style());
    IDWriteTextFormat* f_dur = gfx::format(dur_style());

    const int first = std::max(top_, top_ + static_cast<int>(std::floor((clip.top - rows.top) / kRowH)));
    const int last = std::min({n, top_ + visible_rows(), top_ + static_cast<int>(std::ceil((clip.bottom - rows.top) / kRowH))});
    const uint64_t playing = painted_playing_;
    const PlayState state = app.state();
    const bool focus = has_focus();
    const D2D1_COLOR_F white = skin::white(1);

    for (int v = first; v < last; ++v) {
        const D2D1_RECT_F r = row_rect(v);
        const TrackInfo& t = pl->at(static_cast<size_t>(real_row(v)));
        const bool sel = sel_.count(t.id) != 0;
        const bool hov = v == hover_ && !dragging_;
        skin::draw_row(c, r, sel, hov, focus && t.id == caret_id_, (v & 1) != 0);

        const bool is_playing = playing && t.id == playing;
        const bool bad = !t.playable();
        D2D1_COLOR_F name_c, dur_c, idx_c;
        if (sel) {
            name_c = bad ? skin::mix(p.error, white, 0.55f) : white;
            dur_c = skin::white(0.82f);
            idx_c = skin::white(0.7f);
        } else if (is_playing) {
            name_c = dur_c = idx_c = p.accent;
        } else if (bad) {
            name_c = skin::alpha(p.error, 0.85f);
            dur_c = idx_c = p.text_disabled;
        } else {
            name_c = p.text;
            dur_c = p.text2;
            idx_c = p.text_disabled;
        }
        const RowText& tx = row_text(v);
        // Index column (or the play/pause glyph for the playing row).
        const D2D1_RECT_F ir = skin::rect(r.left + 3, r.top, r.left + 3 + index_w_, r.bottom);
        if (is_playing && state != PlayState::Stopped) {
            skin::draw_icon(c, state == PlayState::Playing ? Icon::Play : Icon::Pause,
                            skin::rect(ir.right - 10, r.top, ir.right, r.bottom), sel ? white : p.accent, 9);
        } else {
            wchar_t ib[16];
            const int il = std::swprintf(ib, 16, L"%d", real_row(v) + 1);
            if (il > 0)
                gfx::draw_text(rt, std::wstring_view(ib, static_cast<size_t>(il)), skin::rect(ir.left, r.top + 1, ir.right, r.bottom),
                               f_idx, c.solid(idx_c));
        }
        // Name and duration.
        const D2D1_RECT_F nr = skin::rect(ir.right + 7, r.top, r.right - kDurW - 6, r.bottom);
        gfx::draw_text(rt, tx.name, nr, is_playing ? f_bold : f_name, c.solid(name_c));
        if (bad && !sel) {
            // Strike through missing / unplayable entries (thin, subtle).
            const D2D1_SIZE_F ts = gfx::measure_text(tx.name, name_style(), skin::width(nr));
            const float y = std::floor((r.top + r.bottom) * 0.5f) + 0.5f;
            rt->DrawLine(D2D1::Point2F(nr.left, y), D2D1::Point2F(nr.left + std::min(ts.width, skin::width(nr)), y),
                         c.solid(skin::alpha(p.error, 0.45f)), 1.0f);
        }
        gfx::draw_text(rt, std::wstring_view(tx.dur, tx.dur_len), skin::rect(r.right - kDurW - 4, r.top + 1, r.right - 7, r.bottom),
                       f_dur, c.solid(dur_c));
    }

    // Drag-reorder insertion marker.
    if (dragging_ && insertion_ >= 0) {
        const float y = std::round(rows.top + static_cast<float>(insertion_ - top_) * kRowH);
        ID2D1SolidColorBrush* b = c.solid(p.accent);
        rt->FillRectangle(skin::rect(rows.left + 4, y - 1, rows.right - 4, y + 1), b);
        rt->FillEllipse(D2D1::Ellipse(D2D1::Point2F(rows.left + 4, y), 3, 3), b);
        rt->FillEllipse(D2D1::Ellipse(D2D1::Point2F(rows.right - 4, y), 3, 3), b);
    }
    rt->PopAxisAlignedClip();
}

// ---- selection ---------------------------------------------------------------------------

bool PlaylistWindow::selected(int v) const {
    const uint64_t id = id_at(v);
    return id && sel_.count(id) != 0;
}

void PlaylistWindow::select_only(int v) {
    sel_.clear();
    const uint64_t id = id_at(v);
    if (id) sel_.insert(id);
    caret_id_ = anchor_id_ = id;
    invalidate_list();
    update_footer();
}

void PlaylistWindow::select_range(int a, int b, bool add) {
    if (!add) sel_.clear();
    if (a > b) std::swap(a, b);
    a = std::max(a, 0);
    b = std::min(b, count() - 1);
    const Playlist* pl = list();
    if (!pl) return;
    for (int v = a; v <= b; ++v) sel_.insert(pl->at(static_cast<size_t>(real_row(v))).id);
    invalidate_list();
    update_footer();
}

void PlaylistWindow::select_all() {
    const int n = count();
    if (n == 0) return;
    sel_.reserve(static_cast<size_t>(n));
    select_range(0, n - 1, true);
    if (!caret_id_) caret_id_ = anchor_id_ = id_at(0);
}

void PlaylistWindow::clear_selection() {
    if (sel_.empty()) return;
    sel_.clear();
    invalidate_list();
    update_footer();
}

int PlaylistWindow::caret_row() const { return view_row_of_id(caret_id_); }

void PlaylistWindow::move_caret(int v, bool shift, bool ctrl) {
    const int n = count();
    if (n == 0) return;
    v = std::clamp(v, 0, n - 1);
    if (shift) {
        int a = view_row_of_id(anchor_id_);
        if (a < 0) {
            a = std::max(caret_row(), 0);
            anchor_id_ = id_at(a);
        }
        select_range(a, v, ctrl);
        caret_id_ = id_at(v);
    } else if (ctrl) {
        invalidate_id(caret_id_);
        caret_id_ = id_at(v);
        invalidate_view_row(v);
    } else {
        select_only(v);
    }
    ensure_visible(v);
}

std::vector<int> PlaylistWindow::selected_rows() const {
    std::vector<int> rows;
    const Playlist* pl = list();
    if (!pl) return rows;
    rows.reserve(sel_.size());
    for (const uint64_t id : sel_) {
        const int r = pl->index_of(id);
        if (r >= 0 && (!filtered_ || view_row(r) >= 0)) rows.push_back(r);
    }
    std::sort(rows.begin(), rows.end());
    return rows;
}

// ---- list mouse ----------------------------------------------------------------------------

void PlaylistWindow::list_down(float x, float y, bool dbl) {
    press_active_ = !dbl;
    dragging_ = false;
    press_pending_single_ = false;
    const int v = row_at(y);
    press_row_ = v;
    press_y_ = y;
    if (dbl) {
        if (v >= 0) {
            select_only(v);
            play_view_row(v);
        }
        return;
    }
    const bool ctrl = key_down(VK_CONTROL), shift = key_down(VK_SHIFT);
    if (v < 0) {
        if (!ctrl && !shift) clear_selection();
        return;
    }
    const uint64_t id = id_at(v);
    if (shift) {
        int a = view_row_of_id(anchor_id_);
        if (a < 0) {
            a = v;
            anchor_id_ = id;
        }
        select_range(a, v, ctrl);
        caret_id_ = id;
    } else if (ctrl) {
        if (!sel_.erase(id)) sel_.insert(id);
        caret_id_ = anchor_id_ = id;
        invalidate_list();
        update_footer();
    } else if (sel_.count(id)) {
        // Keep a multi-selection for dragging; collapse it on release.
        press_pending_single_ = sel_.size() > 1;
        caret_id_ = anchor_id_ = id;
        invalidate_list();
    } else {
        select_only(v);
    }
}

void PlaylistWindow::list_move(float x, float y, bool pressed) {
    if (!pressed || !press_active_) {
        const int v = row_at(y);
        if (v != hover_) {
            invalidate_view_row(hover_);
            hover_ = v;
            invalidate_view_row(v);
        }
        return;
    }
    if (!dragging_) {
        if (press_row_ < 0 || filtered_ || sel_.empty() || std::fabs(y - press_y_) < 5) return;
        if (!selected(press_row_)) return;
        dragging_ = true;
        press_pending_single_ = false;
        invalidate_view_row(hover_);
        hover_ = -1;
        SetCursor(LoadCursorW(nullptr, IDC_SIZENS));
    }
    set_insertion(insertion_at(y));
    const D2D1_RECT_F rr = rows_rect();
    const bool edge = y < rr.top + 10 || y > rr.bottom - 10;
    if (edge != autoscroll_on_) {
        autoscroll_on_ = edge;
        if (edge) SetTimer(hwnd(), kTimerScroll, 50, nullptr);
        else KillTimer(hwnd(), kTimerScroll);
    }
}

void PlaylistWindow::list_up(float x, float y) {
    if (autoscroll_on_) {
        KillTimer(hwnd(), kTimerScroll);
        autoscroll_on_ = false;
    }
    if (dragging_) {
        dragging_ = false;
        const int ins = insertion_;
        insertion_ = -1;
        invalidate_list();
        Playlist* pl = list();
        if (pl && ins >= 0 && !filtered_) {
            const std::vector<int> rows = selected_rows();
            const uint64_t before = pl->version();
            if (!rows.empty() && pl->move(rows, ins) >= 0 && pl->version() != before) {
                App::get().playlist_changed(list_index());
                sync(false);
            }
        }
    } else if (press_pending_single_ && press_row_ >= 0 && press_row_ < count()) {
        select_only(press_row_);
    }
    press_active_ = false;
    press_pending_single_ = false;
    hover_ = row_at(y);
}

void PlaylistWindow::list_leave() {
    if (hover_ >= 0) {
        invalidate_view_row(hover_);
        hover_ = -1;
    }
}

void PlaylistWindow::list_cancel() {
    if (autoscroll_on_ && hwnd()) KillTimer(hwnd(), kTimerScroll);
    autoscroll_on_ = false;
    if (dragging_) invalidate_list();
    dragging_ = false;
    insertion_ = -1;
    press_active_ = false;
    press_pending_single_ = false;
}

bool PlaylistWindow::list_wheel(float notches) {
    if (count() <= page_rows()) {
        wheel_acc_ = 0;
        return true;
    }
    if (wheel_acc_ != 0 && (notches > 0) != (wheel_acc_ > 0)) wheel_acc_ = 0;
    wheel_acc_ += notches * 3.0f;
    const int step = static_cast<int>(wheel_acc_);
    wheel_acc_ -= static_cast<float>(step);
    if (step) set_top(top_ - step);
    return true;
}

int PlaylistWindow::insertion_at(float y) const {
    const D2D1_RECT_F rr = rows_rect();
    const float f = (y - rr.top) / kRowH + static_cast<float>(top_);
    const int lo = top_, hi = std::min(count(), top_ + visible_rows());
    return std::clamp(static_cast<int>(std::floor(f + 0.5f)), lo, hi);
}

void PlaylistWindow::set_insertion(int ins) {
    if (ins == insertion_) return;
    const D2D1_RECT_F rr = rows_rect();
    for (int k : {insertion_, ins}) {
        if (k < 0) continue;
        const float y = rr.top + static_cast<float>(k - top_) * kRowH;
        invalidate(skin::rect(rr.left, std::max(rr.top, y - 4), rr.right, std::min(rr.bottom, y + 4)));
    }
    insertion_ = ins;
}

void PlaylistWindow::drag_autoscroll() {
    if (!dragging_) {
        KillTimer(hwnd(), kTimerScroll);
        autoscroll_on_ = false;
        return;
    }
    POINT pt;
    GetCursorPos(&pt);
    ScreenToClient(hwnd(), &pt);
    const float y = pt.y / scale();
    const D2D1_RECT_F rr = rows_rect();
    int step = 0;
    if (y < rr.top + 10) step = -std::min(8, 1 + static_cast<int>((rr.top + 10 - y) / 16));
    else if (y > rr.bottom - 10) step = std::min(8, 1 + static_cast<int>((y - rr.bottom + 10) / 16));
    if (!step) {
        KillTimer(hwnd(), kTimerScroll);
        autoscroll_on_ = false;
        return;
    }
    set_top(top_ + step);
    set_insertion(insertion_at(y));
}

// ---- keyboard ---------------------------------------------------------------------------------

bool PlaylistWindow::on_key(UINT vk, bool down, bool repeat) {
    if (!down) return false;
    const bool ctrl = key_down(VK_CONTROL), shift = key_down(VK_SHIFT);
    const int n = count();
    const int caret = caret_row();
    const int page = std::max(1, page_rows() - 1);
    switch (vk) {
        case VK_UP: move_caret(caret < 0 ? top_ : caret - 1, shift, ctrl); return true;
        case VK_DOWN: move_caret(caret < 0 ? top_ : caret + 1, shift, ctrl); return true;
        case VK_PRIOR: move_caret(caret < 0 ? top_ : caret - page, shift, ctrl); return true;
        case VK_NEXT: move_caret(caret < 0 ? top_ : caret + page, shift, ctrl); return true;
        case VK_HOME: move_caret(0, shift, ctrl); return true;
        case VK_END: move_caret(n - 1, shift, ctrl); return true;
        case VK_SPACE:
            if (ctrl && caret >= 0) {
                const uint64_t id = id_at(caret);
                if (!sel_.erase(id)) sel_.insert(id);
                anchor_id_ = id;
                invalidate_view_row(caret);
                update_footer();
                return true;
            }
            return false;
        case VK_RETURN:
            if (caret >= 0) play_view_row(caret);
            else if (!sel_.empty()) {
                const std::vector<int> rows = selected_rows();
                if (!rows.empty()) App::get().play_row(list_index(), rows.front());
            }
            return true;
        case VK_DELETE: remove_selected(); return true;
        case VK_ESCAPE:
            if (!search_text().empty() || filtered_) {
                set_search_text(L"", true);
                return true;
            }
            return false;
        case VK_F2: begin_rename(list_index()); return true;
        case VK_APPS: return false;   // WM_CONTEXTMENU follows
        default: break;
    }
    if (ctrl && !shift) {
        switch (vk) {
            case 'A': select_all(); return true;
            case 'C': copy_paths(); return true;
            case 'F': focus_search(); return true;
            default: break;
        }
    }
    return false;
}

void PlaylistWindow::on_focus_changed(bool focused) { invalidate_id(caret_id_); }

void PlaylistWindow::focus_list() {
    if (hwnd()) SetFocus(hwnd());
}

// ---- public API ----------------------------------------------------------------------------------

void PlaylistWindow::scroll_to(int row, bool select) {
    const Playlist* pl = list();
    if (!pl || !hwnd() || row < 0 || row >= static_cast<int>(pl->size())) return;
    sync(false);
    if (filtered_ && view_row(row) < 0) set_search_text(L"", true);
    const int v = view_row(row);
    if (v < 0) return;
    if (select) select_only(v);
    if (v < top_ || v >= top_ + page_rows()) set_top(v - page_rows() / 2);
    invalidate_view_row(v);
}

void PlaylistWindow::focus_search() {
    if (!hwnd() || !edit_) return;
    if (!visible()) App::get().show_playlist(true);
    SetFocus(edit_);
    SendMessageW(edit_, EM_SETSEL, 0, -1);
}

// ---- actions -----------------------------------------------------------------------------------------

void PlaylistWindow::play_view_row(int v) {
    if (v < 0 || v >= count()) return;
    App::get().play_row(list_index(), real_row(v));
}

void PlaylistWindow::remove_selected() {
    Playlist* pl = list();
    if (!pl) return;
    std::vector<int> rows = selected_rows();
    if (rows.empty()) return;
    const int keep = view_row(rows.front());
    pl->remove(std::move(rows));
    App::get().playlist_changed(list_index());
    sync(false);
    const int n = count();
    if (n > 0 && keep >= 0) {
        select_only(std::min(keep, n - 1));
        ensure_visible(std::min(keep, n - 1));
    } else {
        sel_.clear();
        caret_id_ = anchor_id_ = 0;
        update_footer();
    }
}

void PlaylistWindow::copy_paths() {
    const Playlist* pl = list();
    if (!pl) return;
    const std::vector<int> rows = selected_rows();
    if (rows.empty()) return;
    std::string all;
    for (size_t i = 0; i < rows.size(); ++i) {
        if (i) all += "\r\n";
        all += pl->at(static_cast<size_t>(rows[i])).path;
    }
    const std::wstring w = text::widen(all);
    if (!OpenClipboard(hwnd())) return;
    EmptyClipboard();
    const size_t bytes = (w.size() + 1) * sizeof(wchar_t);
    if (HGLOBAL g = GlobalAlloc(GMEM_MOVEABLE, bytes)) {
        if (void* p = GlobalLock(g)) {
            std::memcpy(p, w.c_str(), bytes);
            GlobalUnlock(g);
            if (!SetClipboardData(CF_UNICODETEXT, g)) GlobalFree(g);
        } else {
            GlobalFree(g);
        }
    }
    CloseClipboard();
}

void PlaylistWindow::open_folder() {
    int v = caret_row();
    if (v < 0 || !selected(v)) {
        const std::vector<int> rows = selected_rows();
        if (rows.empty()) return;
        App::get().open_containing_folder(list_index(), rows.front());
        return;
    }
    App::get().open_containing_folder(list_index(), real_row(v));
}

void PlaylistWindow::show_properties() {
    const Playlist* pl = list();
    if (!pl) return;
    int r = -1;
    const int v = caret_row();
    if (v >= 0 && selected(v)) r = real_row(v);
    if (r < 0) {
        const std::vector<int> rows = selected_rows();
        if (rows.empty()) return;
        r = rows.front();
    }
    const TrackInfo& t = pl->at(static_cast<size_t>(r));
    std::wstring s;
    auto line = [&s](const wchar_t* label, const std::wstring& value) {
        if (value.empty()) return;
        s += label;
        s += L":\t";
        s += value;
        s += L"\n";
    };
    wchar_t num[64];
    line(T(L"Title", L"标题"), text::widen(t.title.empty() ? t.display_name() : t.title));
    line(T(L"Artist", L"艺术家"), text::widen(t.artist));
    line(T(L"Album", L"专辑"), text::widen(t.album));
    if (t.track_no > 0) {
        std::swprintf(num, 64, L"%d", t.track_no);
        line(T(L"Track", L"音轨"), num);
    }
    line(T(L"Duration", L"时长"), t.duration > 0 ? text::widen(text::format_time(t.duration)) : std::wstring(L"--:--"));
    if (t.bitrate > 0) {
        std::swprintf(num, 64, L"%d kbps", t.bitrate);
        line(T(L"Bitrate", L"比特率"), num);
    }
    if (t.sample_rate > 0) {
        std::swprintf(num, 64, L"%d Hz", t.sample_rate);
        line(T(L"Sample rate", L"采样率"), num);
    }
    if (t.channels > 0) {
        std::swprintf(num, 64, L"%d", t.channels);
        line(T(L"Channels", L"声道"), num);
    }
    if (t.cue) {
        std::wstring range = text::widen(text::format_time(t.start)) + L" – " +
                             (t.end > 0 ? text::widen(text::format_time(t.end)) : std::wstring(T(L"end", L"结尾")));
        line(T(L"CUE range", L"CUE 区间"), range);
    }
    const wchar_t* st = nullptr;
    switch (t.state) {
        case TrackInfo::State::Missing: st = T(L"File not found", L"文件不存在"); break;
        case TrackInfo::State::Unplayable: st = T(L"Cannot be played", L"无法播放"); break;
        case TrackInfo::State::Unloaded: st = T(L"Tags not read yet", L"尚未读取标签"); break;
        default: break;
    }
    if (st) line(T(L"Status", L"状态"), st);
    s += L"\n";
    s += text::widen(t.path);
    MessageBoxW(hwnd(), s.c_str(), T(L"Track properties", L"歌曲属性"), MB_OK | MB_ICONINFORMATION);
}

void PlaylistWindow::new_list() {
    App& app = App::get();
    const std::wstring base = T(L"New list", L"新列表");
    int k = 1;
    for (;; ++k) {
        const std::string cand = text::narrow(base + L" " + std::to_wstring(k));
        bool used = false;
        for (int i = 0; i < app.playlist_count() && !used; ++i) used = app.playlist(i).name == cand;
        if (!used) break;
    }
    const int idx = app.new_playlist(text::narrow(base + L" " + std::to_wstring(k)));
    rebuild_tabs();
    sync(false);
    if (idx >= 0) begin_rename(idx);
}

void PlaylistWindow::delete_list(int i) {
    App& app = App::get();
    if (i < 0 || i >= app.playlist_count()) return;
    const Playlist& pl = app.playlist(i);
    if (pl.size() > 0) {
        wchar_t buf[512];
        const std::wstring name = text::widen(pl.name);
        if (ui_lang() == Lang::Zh)
            std::swprintf(buf, 512, L"删除列表“%ls”（%d 首歌曲）？\n文件不会被删除。", name.c_str(), static_cast<int>(pl.size()));
        else
            std::swprintf(buf, 512, L"Delete the playlist \"%ls\" (%d tracks)?\nThe files are not deleted.", name.c_str(),
                          static_cast<int>(pl.size()));
        if (MessageBoxW(hwnd(), buf, T(L"Delete playlist", L"删除列表"), MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) != IDYES)
            return;
    }
    if (rename_) end_rename(false);
    app.delete_playlist(i);
    rebuild_tabs();
    sync(false);
}

void PlaylistWindow::begin_rename(int i) {
    App& app = App::get();
    if (!hwnd() || i < 0 || i >= app.playlist_count() || i >= static_cast<int>(tabs_->tabs.size())) return;
    if (rename_) end_rename(true);
    tabs_->ensure_visible(i);
    tabs_->invalidate();
    rename_tab_ = i;
    rename_ = CreateWindowExW(0, L"EDIT", text::widen(app.playlist(i).name).c_str(),
                              WS_CHILD | ES_AUTOHSCROLL | ES_LEFT, 0, 0, 10, 10, hwnd(),
                              reinterpret_cast<HMENU>(static_cast<INT_PTR>(kIdRename)), GetModuleHandleW(nullptr), nullptr);
    if (!rename_) {
        rename_tab_ = -1;
        return;
    }
    SetWindowSubclass(rename_, &PlaylistWindow::edit_proc, kSubRename, reinterpret_cast<DWORD_PTR>(this));
    SendMessageW(rename_, WM_SETFONT, reinterpret_cast<WPARAM>(font_), FALSE);
    SendMessageW(rename_, EM_SETMARGINS, EC_LEFTMARGIN | EC_RIGHTMARGIN, MAKELPARAM(2, 2));
    SendMessageW(rename_, EM_LIMITTEXT, 120, 0);
    place_edits();
    ShowWindow(rename_, SW_SHOW);
    SetFocus(rename_);
    SendMessageW(rename_, EM_SETSEL, 0, -1);
    invalidate(skin::inflate(tabs_->rect, 2, 2));
}

void PlaylistWindow::end_rename(bool commit) {
    if (!rename_) return;
    HWND e = rename_;
    const int tab = rename_tab_;
    rename_ = nullptr;
    rename_tab_ = -1;
    wchar_t buf[256];
    const int len = GetWindowTextW(e, buf, 256);
    const std::wstring name = trim_w(std::wstring(buf, static_cast<size_t>(std::max(0, len))));
    if (GetFocus() == e) SetFocus(hwnd());
    DestroyWindow(e);
    if (tabs_) invalidate(skin::inflate(tabs_->rect, 2, 2));
    App& app = App::get();
    if (commit && !name.empty() && tab >= 0 && tab < app.playlist_count()) {
        const std::string u = text::narrow(name);
        if (u != app.playlist(tab).name) app.rename_playlist(tab, u);
        rebuild_tabs();
    }
}

POINT PlaylistWindow::below(const Widget* w, RECT* exclude) const {
    POINT tl{to_px(w->rect.left), to_px(w->rect.top)};
    POINT br{to_px(w->rect.right), to_px(w->rect.bottom)};
    ClientToScreen(hwnd(), &tl);
    ClientToScreen(hwnd(), &br);
    if (exclude) *exclude = RECT{tl.x, tl.y, br.x, br.y};
    return POINT{tl.x, br.y + 1};
}

int PlaylistWindow::track_menu(HMENU m, POINT pt, bool below_anchor, const RECT* exclude) {
    TPMPARAMS tp{};
    tp.cbSize = sizeof(tp);
    if (exclude) tp.rcExclude = *exclude;
    UINT flags = TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_LEFTALIGN;
    if (below_anchor) flags |= TPM_TOPALIGN | TPM_VERTICAL;
    const int cmd = static_cast<int>(TrackPopupMenuEx(m, flags, pt.x, pt.y, hwnd(), exclude ? &tp : nullptr));
    DestroyMenu(m);
    PostMessageW(hwnd(), WM_NULL, 0, 0);
    return cmd;
}

void PlaylistWindow::command(UINT id, int tab) {
    App& app = App::get();
    Playlist* pl = list();
    const int li = list_index();
    auto sort_by = [&](SortKey k) {
        if (!pl || pl->size() < 2) return;
        pl->sort(k);
        app.playlist_changed(li);
        sync(false);
        const int c = caret_row();
        if (c >= 0) ensure_visible(c);
    };
    switch (id) {
        case kCmdAddFiles: app.open_files_dialog(hwnd(), false); break;
        case kCmdAddFolder: app.add_folder_dialog(hwnd()); break;
        case kCmdImport: app.import_playlist_dialog(hwnd()); break;
        case kCmdRemoveSel: remove_selected(); break;
        case kCmdRemoveDup:
            if (pl && pl->remove_duplicates() > 0) {
                app.playlist_changed(li);
                sync(false);
            }
            break;
        case kCmdRemoveMissing:
            if (pl && pl->remove_missing() > 0) {
                app.playlist_changed(li);
                sync(false);
            }
            break;
        case kCmdClear:
            if (pl && pl->size() > 0) {
                wchar_t buf[256];
                if (ui_lang() == Lang::Zh)
                    std::swprintf(buf, 256, L"清空当前列表（%d 首歌曲）？", static_cast<int>(pl->size()));
                else
                    std::swprintf(buf, 256, L"Remove all %d tracks from this list?", static_cast<int>(pl->size()));
                if (MessageBoxW(hwnd(), buf, T(L"Clear list", L"清空列表"), MB_OKCANCEL | MB_ICONQUESTION | MB_DEFBUTTON2) != IDOK)
                    break;
                pl->clear();
                sel_.clear();
                caret_id_ = anchor_id_ = 0;
                app.playlist_changed(li);
                sync(false);
            }
            break;
        case kCmdSortTitle: sort_by(SortKey::Title); break;
        case kCmdSortArtist: sort_by(SortKey::Artist); break;
        case kCmdSortAlbum: sort_by(SortKey::Album); break;
        case kCmdSortPath: sort_by(SortKey::Path); break;
        case kCmdSortDuration: sort_by(SortKey::Duration); break;
        case kCmdSortTrackNo: sort_by(SortKey::TrackNo); break;
        case kCmdSortRandom: sort_by(SortKey::Random); break;
        case kCmdSortReverse: sort_by(SortKey::Reverse); break;
        case kCmdNewList: new_list(); break;
        case kCmdRenameList: begin_rename(tab >= 0 ? tab : li); break;
        case kCmdDeleteList: delete_list(tab >= 0 ? tab : li); break;
        case kCmdExportList: app.export_playlist_dialog(hwnd(), tab >= 0 ? tab : li); break;
        case kCmdPlay: {
            const int c = caret_row();
            if (c >= 0 && selected(c)) play_view_row(c);
            else {
                const std::vector<int> rows = selected_rows();
                if (!rows.empty()) app.play_row(li, rows.front());
            }
            break;
        }
        case kCmdOpenFolder: open_folder(); break;
        case kCmdCopyPath: copy_paths(); break;
        case kCmdLocate: app.locate_now_playing(); break;
        case kCmdProps: show_properties(); break;
        case kCmdSelectAll: select_all(); break;
        default: break;
    }
}

void PlaylistWindow::menu_add(Widget* anchor) {
    HMENU m = CreatePopupMenu();
    append_menu(m, kCmdAddFiles, T(L"Add files…", L"添加文件…"));
    append_menu(m, kCmdAddFolder, T(L"Add folder…", L"添加文件夹…"));
    AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
    append_menu(m, kCmdImport, T(L"Import playlist (.m3u .m3u8 .pls .cue)…", L"导入播放列表 (.m3u .m3u8 .pls .cue)…"));
    RECT ex;
    const POINT pt = below(anchor, &ex);
    command(static_cast<UINT>(track_menu(m, pt, true, &ex)));
}

void PlaylistWindow::menu_remove(Widget* anchor) {
    const Playlist* pl = list();
    const bool any = pl && pl->size() > 0;
    HMENU m = CreatePopupMenu();
    append_menu(m, kCmdRemoveSel, T(L"Remove selected\tDel", L"删除选中\tDel"), !selected_rows().empty());
    append_menu(m, kCmdRemoveDup, T(L"Remove duplicates", L"删除重复歌曲"), any);
    append_menu(m, kCmdRemoveMissing, T(L"Remove missing / unplayable files", L"删除无效文件"), any);
    AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
    append_menu(m, kCmdClear, T(L"Clear list", L"清空列表"), any);
    RECT ex;
    const POINT pt = below(anchor, &ex);
    command(static_cast<UINT>(track_menu(m, pt, true, &ex)));
}

void PlaylistWindow::menu_sort(Widget* anchor) {
    const Playlist* pl = list();
    const bool en = pl && pl->size() > 1;
    HMENU m = CreatePopupMenu();
    append_menu(m, kCmdSortTitle, T(L"By title", L"按标题"), en);
    append_menu(m, kCmdSortArtist, T(L"By artist", L"按艺术家"), en);
    append_menu(m, kCmdSortAlbum, T(L"By album", L"按专辑"), en);
    append_menu(m, kCmdSortPath, T(L"By file path", L"按文件路径"), en);
    append_menu(m, kCmdSortDuration, T(L"By duration", L"按时长"), en);
    append_menu(m, kCmdSortTrackNo, T(L"By track number", L"按音轨号"), en);
    AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
    append_menu(m, kCmdSortRandom, T(L"Shuffle order", L"随机打乱"), en);
    append_menu(m, kCmdSortReverse, T(L"Reverse order", L"反转顺序"), en);
    RECT ex;
    const POINT pt = below(anchor, &ex);
    command(static_cast<UINT>(track_menu(m, pt, true, &ex)));
}

void PlaylistWindow::menu_list(Widget* anchor) {
    HMENU m = CreatePopupMenu();
    append_menu(m, kCmdNewList, T(L"New list", L"新建列表"));
    append_menu(m, kCmdRenameList, T(L"Rename list\tF2", L"重命名列表\tF2"));
    append_menu(m, kCmdDeleteList, T(L"Delete list", L"删除列表"));
    AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
    append_menu(m, kCmdImport, T(L"Import playlist (.m3u .m3u8 .pls .cue)…", L"导入播放列表 (.m3u .m3u8 .pls .cue)…"));
    append_menu(m, kCmdExportList, T(L"Export as .m3u8…", L"导出为 .m3u8…"));
    RECT ex;
    const POINT pt = below(anchor, &ex);
    command(static_cast<UINT>(track_menu(m, pt, true, &ex)));
}

void PlaylistWindow::list_context_menu(POINT screen) {
    const bool any = !selected_rows().empty();
    HMENU m = CreatePopupMenu();
    append_menu(m, kCmdPlay, T(L"Play\tEnter", L"播放\tEnter"), any);
    if (any) SetMenuDefaultItem(m, kCmdPlay, FALSE);
    AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
    append_menu(m, kCmdRemoveSel, T(L"Remove from list\tDel", L"从列表中删除\tDel"), any);
    AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
    append_menu(m, kCmdOpenFolder, T(L"Open containing folder", L"打开所在文件夹"), any);
    append_menu(m, kCmdCopyPath, T(L"Copy path\tCtrl+C", L"复制路径\tCtrl+C"), any);
    append_menu(m, kCmdSelectAll, T(L"Select all\tCtrl+A", L"全选\tCtrl+A"), count() > 0);
    AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
    append_menu(m, kCmdLocate, T(L"Locate playing track", L"定位当前播放"), App::get().now_playing() != nullptr);
    AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
    append_menu(m, kCmdProps, T(L"Properties…", L"属性…"), any);
    command(static_cast<UINT>(track_menu(m, screen)));
}

void PlaylistWindow::tab_context_menu(POINT screen, int tab) {
    HMENU m = CreatePopupMenu();
    if (tab >= 0) {
        append_menu(m, kCmdRenameList, T(L"Rename\tF2", L"重命名\tF2"));
        append_menu(m, kCmdDeleteList, T(L"Delete", L"删除"));
        append_menu(m, kCmdExportList, T(L"Export as .m3u8…", L"导出为 .m3u8…"));
        AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
    }
    append_menu(m, kCmdNewList, T(L"New list", L"新建列表"));
    append_menu(m, kCmdImport, T(L"Import playlist…", L"导入播放列表…"));
    command(static_cast<UINT>(track_menu(m, screen)), tab);
}

bool PlaylistWindow::on_context_menu(POINT screen, float x, float y, Widget* w) {
    if (x < 0) {   // keyboard (menu key / Shift+F10): at the caret row
        const int c = caret_row();
        if (c >= 0 && c >= top_ && c < top_ + page_rows()) {
            const D2D1_RECT_F r = row_rect(c);
            POINT pt{to_px(r.left + 24), to_px(r.bottom)};
            ClientToScreen(hwnd(), &pt);
            screen = pt;
        }
        list_context_menu(screen);
        return true;
    }
    if (w == tabs_) {
        tab_context_menu(screen, tabs_->part_at(x, y));
        return true;
    }
    if (w == view_w_) {
        const int v = row_at(y);
        if (v >= 0 && !selected(v)) select_only(v);
        else if (v >= 0) {
            invalidate_id(caret_id_);
            caret_id_ = id_at(v);
            invalidate_view_row(v);
        }
        list_context_menu(screen);
        return true;
    }
    return false;
}

// ---- native edit controls -----------------------------------------------------------------------

void PlaylistWindow::create_edits() {
    if (edit_ || !hwnd()) return;
    if (!edit_brush_) edit_brush_ = CreateSolidBrush(kEditBg);
    edit_ = CreateWindowExW(0, L"EDIT", L"", WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL | ES_LEFT, 0, 0, 10, 10, hwnd(),
                            reinterpret_cast<HMENU>(static_cast<INT_PTR>(kIdSearch)), GetModuleHandleW(nullptr), nullptr);
    if (!edit_) return;
    SetWindowSubclass(edit_, &PlaylistWindow::edit_proc, kSubSearch, reinterpret_cast<DWORD_PTR>(this));
    SendMessageW(edit_, EM_LIMITTEXT, 200, 0);
    SendMessageW(edit_, EM_SETCUEBANNER, TRUE, reinterpret_cast<LPARAM>(T(L"Search", L"搜索")));
    font_dpi_ = 0;
    update_edit_font();
}

void PlaylistWindow::update_edit_font() {
    if (!edit_ || (font_ && font_dpi_ == dpi())) return;
    LOGFONTW lf{};
    lf.lfHeight = -MulDiv(9, static_cast<int>(dpi()), 72);
    lf.lfWeight = FW_NORMAL;
    lf.lfCharSet = DEFAULT_CHARSET;
    lf.lfQuality = CLEARTYPE_QUALITY;
    lf.lfOutPrecision = OUT_TT_PRECIS;
    wcsncpy(lf.lfFaceName, gfx::ui_font(), LF_FACESIZE - 1);
    HFONT f = CreateFontIndirectW(&lf);
    if (!f) return;
    HFONT old = font_;
    font_ = f;
    font_dpi_ = dpi();
    // Line height of the font for vertical centring.
    if (HDC dc = GetDC(edit_)) {
        HGDIOBJ prev = SelectObject(dc, f);
        TEXTMETRICW tm{};
        if (GetTextMetricsW(dc, &tm)) font_h_ = tm.tmHeight;
        SelectObject(dc, prev);
        ReleaseDC(edit_, dc);
    }
    SendMessageW(edit_, WM_SETFONT, reinterpret_cast<WPARAM>(f), TRUE);
    SendMessageW(edit_, EM_SETMARGINS, EC_LEFTMARGIN | EC_RIGHTMARGIN, 0);
    if (rename_) SendMessageW(rename_, WM_SETFONT, reinterpret_cast<WPARAM>(f), TRUE);
    if (old) DeleteObject(old);
}

void PlaylistWindow::place_edits() {
    if (!hwnd()) return;
    const int fh = font_h_ > 0 ? font_h_ + 2 : to_px(16);
    if (edit_ && search_) {
        const D2D1_RECT_F r = search_->rect;
        const int l = to_px(r.left + 21), rr = to_px(r.right - 21);
        const int cy = to_px((r.top + r.bottom) * 0.5f);
        SetWindowPos(edit_, nullptr, l, cy - fh / 2, std::max(1, rr - l), fh, SWP_NOZORDER | SWP_NOACTIVATE);
    }
    if (rename_ && tabs_ && rename_tab_ >= 0 && rename_tab_ < static_cast<int>(tabs_->tabs.size())) {
        D2D1_RECT_F r = skin::inflate(tabs_->tab_rect(rename_tab_), -4, -4);
        const D2D1_RECT_F vp = tabs_->viewport();
        r.left = std::max(r.left, vp.left);
        r.right = std::min(r.right, vp.right);
        if (r.right - r.left < 12) {
            end_rename(true);
            return;
        }
        const int l = to_px(r.left), rr = to_px(r.right);
        const int cy = to_px((r.top + r.bottom) * 0.5f);
        SetWindowPos(rename_, nullptr, l, cy - fh / 2, std::max(1, rr - l), fh, SWP_NOZORDER | SWP_NOACTIVATE);
        invalidate(skin::inflate(tabs_->rect, 2, 2));
    }
}

std::wstring PlaylistWindow::search_text() const {
    if (!edit_) return {};
    wchar_t buf[256];
    const int n = GetWindowTextW(edit_, buf, 256);
    return std::wstring(buf, static_cast<size_t>(std::max(0, n)));
}

void PlaylistWindow::set_search_text(const std::wstring& t, bool apply_now) {
    if (!edit_) return;
    SetWindowTextW(edit_, t.c_str());
    if (clear_b_) clear_b_->set_visible(!t.empty());
    if (apply_now) apply_search_now();
}

LRESULT CALLBACK PlaylistWindow::edit_proc(HWND h, UINT msg, WPARAM wp, LPARAM lp, UINT_PTR id, DWORD_PTR ref) {
    auto* self = reinterpret_cast<PlaylistWindow*>(ref);
    switch (msg) {
        case WM_NCDESTROY:
            RemoveWindowSubclass(h, &PlaylistWindow::edit_proc, id);
            break;
        case WM_KEYDOWN: {
            const bool ctrl = key_down(VK_CONTROL);
            if (id == kSubRename) {
                if (wp == VK_RETURN || wp == VK_ESCAPE) {
                    PostMessageW(self->hwnd(), kMsgRenameEnd, wp == VK_RETURN ? 1 : 0, 0);
                    return 0;
                }
            } else {
                switch (wp) {
                    case VK_ESCAPE:
                        if (GetWindowTextLengthW(h) > 0) self->set_search_text(L"", true);
                        else self->focus_list();
                        return 0;
                    case VK_RETURN:
                        self->apply_search_now();
                        if (self->count() > 0) {
                            self->select_only(0);
                            self->ensure_visible(0);
                            self->play_view_row(0);
                        }
                        return 0;
                    case VK_DOWN:
                    case VK_NEXT:
                        self->apply_search_now();
                        self->focus_list();
                        if (self->count() > 0 && self->caret_row() < 0) self->select_only(0);
                        if (self->caret_row() >= 0) self->ensure_visible(self->caret_row());
                        return 0;
                    default: break;
                }
            }
            if (ctrl && (wp == 'A' || wp == 'F')) {
                SendMessageW(h, EM_SETSEL, 0, -1);
                return 0;
            }
            break;
        }
        case WM_CHAR:
            // Swallow the characters handled above (no beeps).
            if (wp == '\r' || wp == 0x1B || wp == 0x01 || wp == 0x06) return 0;
            break;
        case WM_KILLFOCUS:
            if (id == kSubRename) PostMessageW(self->hwnd(), kMsgRenameEnd, 1, 0);
            break;
        default:
            break;
    }
    return DefSubclassProc(h, msg, wp, lp);
}

// ---- messages ------------------------------------------------------------------------------------

LRESULT PlaylistWindow::handle(UINT msg, WPARAM wp, LPARAM lp, bool& handled) {
    switch (msg) {
        case WM_COMMAND:
            if (edit_ && reinterpret_cast<HWND>(lp) == edit_) {
                switch (HIWORD(wp)) {
                    case EN_CHANGE:
                        SetTimer(hwnd(), kTimerSearch, 150, nullptr);
                        if (clear_b_) clear_b_->set_visible(GetWindowTextLengthW(edit_) > 0);
                        if (children_hidden_by_d2d() && search_) invalidate(search_->rect);
                        break;
                    case EN_SETFOCUS:
                    case EN_KILLFOCUS:
                        search_focused_ = HIWORD(wp) == EN_SETFOCUS;
                        if (search_) invalidate(skin::inflate(search_->rect, 2, 2));
                        break;
                    default: break;
                }
                handled = true;
                return 0;
            }
            if (rename_ && reinterpret_cast<HWND>(lp) == rename_) {
                if (HIWORD(wp) == EN_CHANGE && children_hidden_by_d2d() && tabs_) invalidate(tabs_->rect);
                handled = true;
                return 0;
            }
            break;
        case WM_CTLCOLOREDIT:
            if (reinterpret_cast<HWND>(lp) == edit_ || (rename_ && reinterpret_cast<HWND>(lp) == rename_)) {
                HDC dc = reinterpret_cast<HDC>(wp);
                SetTextColor(dc, kEditText);
                SetBkColor(dc, kEditBg);
                handled = true;
                return reinterpret_cast<LRESULT>(edit_brush_);
            }
            break;
        case WM_TIMER:
            if (wp == kTimerSearch) {
                apply_search_now();
                handled = true;
            } else if (wp == kTimerTags) {
                request_visible_tags();
                handled = true;
            } else if (wp == kTimerScroll) {
                drag_autoscroll();
                handled = true;
            }
            break;
        case WM_SETCURSOR:
            if (dragging_ && LOWORD(lp) == HTCLIENT) {
                SetCursor(LoadCursorW(nullptr, IDC_SIZENS));
                handled = true;
                return TRUE;
            }
            break;
        case WM_CHAR:
            // Type-to-search while the list has focus.
            if (wp > 0x20 && wp != 0x7F && !key_down(VK_CONTROL) && edit_) {
                focus_search();
                SendMessageW(edit_, WM_CHAR, wp, lp);
                handled = true;
                return 0;
            }
            break;
        case WM_DROPFILES: {
            HDROP drop = reinterpret_cast<HDROP>(wp);
            const UINT n = DragQueryFileW(drop, 0xFFFFFFFF, nullptr, 0);
            std::vector<std::string> paths;
            paths.reserve(n);
            std::wstring buf;
            for (UINT i = 0; i < n; ++i) {
                const UINT len = DragQueryFileW(drop, i, nullptr, 0);
                buf.resize(len + 1);
                if (DragQueryFileW(drop, i, &buf[0], len + 1)) paths.push_back(text::narrow(std::wstring_view(buf.data(), len)));
            }
            DragFinish(drop);
            if (!paths.empty()) App::get().add_paths(paths, list_index(), false);
            handled = true;
            return 0;
        }
        case kMsgRenameEnd:
            end_rename(wp != 0);
            handled = true;
            return 0;
        case WM_DESTROY:
            save_state();
            KillTimer(hwnd(), kTimerSearch);
            KillTimer(hwnd(), kTimerTags);
            KillTimer(hwnd(), kTimerScroll);
            autoscroll_on_ = false;
            rename_ = nullptr;
            rename_tab_ = -1;
            edit_ = nullptr;
            break;
        default:
            break;
    }
    return 0;
}

}  // namespace wp
