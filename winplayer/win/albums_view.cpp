// AlbumsView: album-cover grid. See albums_view.h.

#include "albums_view.h"

#include <algorithm>
#include <cmath>
#include <cwctype>

#include "../core/text.h"
#include "cover_cache.h"
#include "i18n.h"
#include "skin_window.h"

using Microsoft::WRL::ComPtr;

namespace wp {

namespace {

using skin::BtnState;
using skin::Icon;

constexpr float kHeaderH = 48;
constexpr float kTile = 168;       // tile width = cover edge
constexpr float kGapMin = 20, kGapMax = 40;
constexpr float kSide = 24;        // minimum side margin
constexpr float kTop = 18;         // body padding above the first row
constexpr float kBottom = 28;      // below the last row
constexpr float kTextTop = 9;      // cover → title
constexpr float kTitleH = 20, kArtistH = 18;
constexpr float kRowGap = 22;
constexpr float kPitch = kTile + kTextTop + kTitleH + kArtistH + kRowGap;
constexpr float kRadius = 6;
constexpr float kLift = 3;         // hover lift
constexpr float kPlay = 44;        // hover play button
constexpr float kBtnH = 26;
constexpr float kWheelStep = 120;  // DIPs per wheel notch (×1 line setting / 3)

constexpr uint32_t kContentBg = 0x14181C;

const char* sort_setting(AlbumSort s) {
    switch (s) {
        case AlbumSort::Title: return "title";
        case AlbumSort::Year: return "year";
        case AlbumSort::RecentlyAdded: return "added";
        case AlbumSort::Artist:
        default: return "artist";
    }
}

AlbumSort sort_from_setting(const std::string& v) {
    if (v == "title") return AlbumSort::Title;
    if (v == "year") return AlbumSort::Year;
    if (v == "added") return AlbumSort::RecentlyAdded;
    return AlbumSort::Artist;
}

const wchar_t* sort_label(AlbumSort s) {
    switch (s) {
        case AlbumSort::Title: return T(L"Title", L"标题");
        case AlbumSort::Year: return T(L"Year", L"年份");
        case AlbumSort::RecentlyAdded: return T(L"Recently added", L"最近添加");
        case AlbumSort::Artist:
        default: return T(L"Artist", L"艺术家");
    }
}

D2D1_ROUNDED_RECT rr(const D2D1_RECT_F& r, float radius) { return D2D1_ROUNDED_RECT{r, radius, radius}; }

uint32_t fnv(std::string_view s) {
    uint32_t h = 2166136261u;
    for (unsigned char c : s) {
        h ^= c;
        h *= 16777619u;
    }
    return h;
}

// Placeholder gradients (top, bottom): muted tones that sit well on the dark skin.
constexpr uint32_t kPlaceholder[][2] = {
    {0x3B6290, 0x1A2A40}, {0x2F706B, 0x153431}, {0x5D4C8E, 0x281F44}, {0x7E3F55, 0x371A25},
    {0x5F6B3B, 0x2A2F18}, {0x4B5664, 0x20262E}, {0x8C5C2F, 0x3B2612}, {0x2E5E86, 0x14283C},
};
constexpr int kPlaceholderCount = sizeof(kPlaceholder) / sizeof(kPlaceholder[0]);

std::wstring first_letter(const std::wstring& s) {
    for (size_t i = 0; i < s.size(); ++i) {
        const wchar_t ch = s[i];
        if (ch < 0x80 && !std::iswalnum(ch)) continue;            // quotes, brackets, spaces…
        if (ch == 0x3010 || ch == 0x300C || ch == 0x300E || ch == 0x300A || ch == 0xFF08) continue;   // 【「『《（
        if (ch >= 0xD800 && ch <= 0xDBFF && i + 1 < s.size()) return s.substr(i, 2);
        if (ch < 0x250) return std::wstring(1, static_cast<wchar_t>(std::towupper(ch)));
        return std::wstring(1, ch);
    }
    return L"♪";
}

}  // namespace

std::unique_ptr<View> make_albums_view() { return std::make_unique<AlbumsView>(); }

AlbumsView::AlbumsView() {
    sort_ = sort_from_setting(App::get().settings().get("albums.sort", "artist"));
}

AlbumsView::~AlbumsView() = default;

// ---- model ---------------------------------------------------------------------------

void AlbumsView::ensure_strings() {
    const Library& lib = App::get().library();
    if (strings_version_ == lib.version() && strings_.size() == lib.albums().size()) return;
    const auto& albums = lib.albums();
    strings_.assign(albums.size(), Strings());
    for (size_t i = 0; i < albums.size(); ++i) {
        const Album& a = albums[i];
        Strings& s = strings_[i];
        s.title = a.title.empty() ? std::wstring(T(L"Unknown album", L"未知专辑")) : text::widen(a.title);
        s.artist = a.artist.empty() ? std::wstring(T(L"Unknown artist", L"未知艺术家")) : text::widen(a.artist);
        s.letter = first_letter(a.title.empty() ? s.artist : s.title);
        s.hue = fnv(a.key);
    }
    strings_version_ = lib.version();
}

void AlbumsView::rebuild(bool keep_position) {
    App& app = App::get();
    const Library& lib = app.library();
    ensure_layout();

    // Anchor: first visible album (and focus) by key, so rescans don't jump.
    std::string anchor, focus_key;
    float anchor_delta = 0;
    if (keep_position && !items_.empty()) {
        const int row = std::max(0, static_cast<int>(std::floor((offset_ - kTop) / kPitch)));
        const int idx = std::min(static_cast<int>(items_.size()) - 1, row * cols_);
        if (const std::string* k = album_key(idx)) {
            anchor = *k;
            anchor_delta = offset_ - (kTop + row * kPitch);
        }
    }
    if (focus_ >= 0)
        if (const std::string* k = album_key(focus_)) focus_key = *k;

    ensure_strings();
    search_ = app.search();
    searching_ = !search_.empty();
    items_ = lib.sorted_albums(sort_);
    if (searching_) {
        std::vector<char> match(lib.albums().size(), 0);
        for (int i : lib.search_albums(search_))
            if (i >= 0 && i < static_cast<int>(match.size())) match[i] = 1;
        items_.erase(std::remove_if(items_.begin(), items_.end(),
                                    [&](int i) { return i < 0 || i >= static_cast<int>(match.size()) || !match[i]; }),
                     items_.end());
    }
    items_version_ = lib.version();
    count_text_ = std::to_wstring(items_.size());

    float pos = keep_position ? offset_ : 0;   // anchor gone: stay roughly where we were
    focus_ = -1;
    if (!anchor.empty() || !focus_key.empty()) {
        const auto& albums = lib.albums();
        for (size_t i = 0; i < items_.size(); ++i) {
            const std::string& k = albums[items_[i]].key;
            if (!anchor.empty() && k == anchor) pos = kTop + (static_cast<int>(i) / cols_) * kPitch + anchor_delta;
            if (!focus_key.empty() && k == focus_key) focus_ = static_cast<int>(i);
        }
    }
    offset_ = target_ = std::clamp(pos, 0.0f, max_scroll());
    hover_ = press_ = Hit();
    dragging_ = false;
    laid_lang_ = -1;   // header count width
    invalidate();
}

const std::string* AlbumsView::album_key(int item) const {
    const auto& albums = App::get().library().albums();
    if (item < 0 || item >= static_cast<int>(items_.size())) return nullptr;
    const int a = items_[item];
    return a >= 0 && a < static_cast<int>(albums.size()) ? &albums[a].key : nullptr;
}

void AlbumsView::collect_tracks(int item, std::vector<TrackInfo>& out) const {
    const Library& lib = App::get().library();
    if (item < 0 || item >= static_cast<int>(items_.size())) return;
    const int a = items_[item];
    if (a < 0 || a >= static_cast<int>(lib.albums().size())) return;
    const auto& tracks = lib.tracks();
    for (int t : lib.albums()[a].tracks)
        if (t >= 0 && t < static_cast<int>(tracks.size())) out.push_back(tracks[t]);
}

void AlbumsView::play_all(bool shuffle) {
    std::vector<TrackInfo> tracks;
    for (int i = 0; i < static_cast<int>(items_.size()); ++i) collect_tracks(i, tracks);
    if (tracks.empty()) return;
    App& app = App::get();
    if (shuffle)
        app.set_play_mode(PlayMode::Shuffle);
    else if (app.play_mode() == PlayMode::Shuffle)
        app.set_play_mode(PlayMode::RepeatAll);   // "Play all" means in order
    const int start = shuffle ? static_cast<int>(GetTickCount64() % tracks.size()) : 0;
    QueueSource src;
    src.kind = QueueSource::Kind::Songs;
    app.play_tracks(tracks, start, src);
}

void AlbumsView::show_sort_menu() {
    SkinWindow* w = window();
    if (!w) return;
    HMENU m = CreatePopupMenu();
    if (!m) return;
    const AlbumSort sorts[4] = {AlbumSort::Artist, AlbumSort::Title, AlbumSort::Year, AlbumSort::RecentlyAdded};
    for (int i = 0; i < 4; ++i) AppendMenuW(m, MF_STRING, static_cast<UINT_PTR>(i + 1), sort_label(sorts[i]));
    CheckMenuRadioItem(m, 1, 4, static_cast<UINT>(sort_) + 1, MF_BYCOMMAND);
    POINT pt{w->to_px(btn_sort_.right), w->to_px(btn_sort_.bottom + 2)};
    ClientToScreen(w->hwnd(), &pt);
    const int cmd = static_cast<int>(TrackPopupMenuEx(
        m, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTALIGN | TPM_TOPALIGN | TPM_LEFTBUTTON, pt.x, pt.y, w->hwnd(), nullptr));
    DestroyMenu(m);
    if (cmd < 1 || cmd > 4 || sorts[cmd - 1] == sort_) return;
    sort_ = sorts[cmd - 1];
    App::get().settings().set("albums.sort", sort_setting(sort_));
    rebuild(false);
}

// ---- View ----------------------------------------------------------------------------

void AlbumsView::activate(const ViewRef&) {
    App& app = App::get();
    if (items_version_ != app.library().version() || search_ != app.search()) rebuild(search_ == app.search());
    hover_ = press_ = Hit();
    invalidate();
}

void AlbumsView::deactivate() {
    hover_ = press_ = Hit();
    dragging_ = false;
    mouse_in_ = false;
}

void AlbumsView::app_event(AppEvent e) {
    switch (e) {
        case AppEvent::LibraryChanged: rebuild(true); break;
        case AppEvent::SearchChanged: rebuild(false); break;
        case AppEvent::CoverReady:
            if (covers_pending_ && visible) {
                ensure_layout();
                if (window()) window()->invalidate(body());
            }
            break;
        case AppEvent::SettingsChanged:   // language
            strings_version_ = ~0ull;
            ensure_strings();
            laid_lang_ = -1;
            invalidate();
            break;
        default: break;
    }
}

bool AlbumsView::key(UINT vk, bool down, bool repeat) {
    if (!down || items_.empty()) return false;
    const int n = static_cast<int>(items_.size());
    ensure_layout();
    if (vk == VK_RETURN) {
        if (const std::string* k = album_key(focus_)) {
            ViewRef ref;
            ref.kind = ViewKind::Album;
            ref.album_key = *k;
            App::get().navigate(ref);
            return true;
        }
        return false;
    }
    int f = focus_;
    if (f < 0 || f >= n || !focus_visible_) {
        // First key press: show the ring on the first visible album.
        if (f < 0 || f >= n) {
            const int row = std::max(0, static_cast<int>(std::ceil((offset_ - kTop) / kPitch)));
            f = std::min(n - 1, row * cols_);
        }
        switch (vk) {
            case VK_LEFT: case VK_RIGHT: case VK_UP: case VK_DOWN:
                move_focus(f);
                return true;
            default: break;
        }
    }
    const int page = std::max(1, static_cast<int>((skin::height(body()) - kTop) / kPitch)) * cols_;
    switch (vk) {
        case VK_LEFT: f -= 1; break;
        case VK_RIGHT: f += 1; break;
        case VK_UP: if (f - cols_ >= 0) f -= cols_; break;
        case VK_DOWN:
            if (f + cols_ < n) f += cols_;
            else if (f / cols_ < (n - 1) / cols_) f = n - 1;   // last, partial row
            break;
        case VK_PRIOR: f -= page; break;
        case VK_NEXT: f += page; break;
        case VK_HOME: f = 0; break;
        case VK_END: f = n - 1; break;
        default: return false;
    }
    move_focus(std::clamp(f, 0, n - 1));
    return true;
}

bool AlbumsView::context_menu(POINT screen, float x, float y) {
    int item = -1;
    if (x < 0 || y < 0) {
        item = focus_;
        if (item >= 0 && window()) {
            const D2D1_RECT_F c = cover_rect(item);
            screen = POINT{window()->to_px((c.left + c.right) * 0.5f), window()->to_px((c.top + c.bottom) * 0.5f)};
            ClientToScreen(window()->hwnd(), &screen);
        }
    } else {
        const Hit h = hit(x, y);
        if (h.part == Part::Tile || h.part == Part::TilePlay) item = h.index;
    }
    std::vector<TrackInfo> tracks;
    collect_tracks(item, tracks);
    if (tracks.empty() || !window()) return false;
    App::get().show_track_menu(window()->hwnd(), screen, tracks);
    return true;
}

// ---- geometry ------------------------------------------------------------------------

void AlbumsView::ensure_layout() {
    const int lang = static_cast<int>(ui_lang());
    if (laid_lang_ == lang && rect.left == laid_rect_.left && rect.top == laid_rect_.top &&
        rect.right == laid_rect_.right && rect.bottom == laid_rect_.bottom)
        return;
    const bool resized = rect.right - rect.left != laid_rect_.right - laid_rect_.left ||
                         rect.bottom - rect.top != laid_rect_.bottom - laid_rect_.top;
    const int old_cols = cols_;
    laid_rect_ = rect;
    laid_lang_ = lang;

    const float cl = rect.left + kSide, cr = rect.right - kSide;
    const float avail = std::max(kTile, cr - cl);
    cols_ = std::max(1, static_cast<int>((avail + kGapMin) / (kTile + kGapMin)));
    gap_ = cols_ > 1 ? std::clamp((avail - cols_ * kTile) / (cols_ - 1), kGapMin, kGapMax) : 0;
    const float total = cols_ * kTile + (cols_ - 1) * gap_;
    x0_ = cl + std::max(0.0f, (avail - total) * 0.5f);

    // Header buttons, right to left.
    const gfx::TextStyle bs(gfx::pt(9));
    const float y = rect.top + (kHeaderH - kBtnH) * 0.5f;
    float x = rect.right - kSide;
    float w = 12 + 16 + 5 + gfx::measure_text(sort_label(sort_), bs).width + 4 + 10 + 8;
    btn_sort_ = skin::rect(x - w, y, x, y + kBtnH);
    x = btn_sort_.left - 12;
    w = 12 + 14 + 5 + gfx::measure_text(T(L"Shuffle", L"随机播放"), bs).width + 12;
    btn_shuffle_ = skin::rect(x - w, y, x, y + kBtnH);
    x = btn_shuffle_.left - 6;
    w = 12 + 14 + 5 + gfx::measure_text(T(L"Play all", L"播放全部"), bs).width + 12;
    btn_play_ = skin::rect(x - w, y, x, y + kBtnH);
    title_w_ = gfx::measure_text(T(L"Albums", L"专辑"), gfx::TextStyle(gfx::pt(14), DWRITE_FONT_WEIGHT_SEMI_BOLD)).width;

    const D2D1_RECT_F b = body();
    w = std::max(180.0f, gfx::measure_text(T(L"Add music folder", L"添加音乐文件夹"), bs).width + 56);
    const float cx = (b.left + b.right) * 0.5f, cy = (b.top + b.bottom) * 0.5f;
    btn_add_ = skin::rect(cx - w * 0.5f, cy + 28, cx + w * 0.5f, cy + 28 + 32);

    // Column count changed: keep the first visible row's album in view.
    if (resized && old_cols != cols_ && old_cols > 0) {
        const int row = std::max(0, static_cast<int>(std::floor((offset_ - kTop) / kPitch)));
        const int item = row * old_cols;
        offset_ = target_ = item > 0 ? kTop + (item / cols_) * kPitch : 0;
    }
    offset_ = std::clamp(offset_, 0.0f, max_scroll());
    target_ = std::clamp(target_, 0.0f, max_scroll());
}

D2D1_RECT_F AlbumsView::body() const { return skin::rect(rect.left, rect.top + kHeaderH, rect.right, rect.bottom); }

D2D1_RECT_F AlbumsView::tile_rect(int item) const {
    const int row = item / cols_, col = item % cols_;
    const float x = x0_ + col * (kTile + gap_);
    const float y = rect.top + kHeaderH + kTop + row * kPitch - offset_;
    return skin::rect(x, y, x + kTile, y + kTile + kTextTop + kTitleH + kArtistH);
}

D2D1_RECT_F AlbumsView::cover_rect(int item) const {
    D2D1_RECT_F t = tile_rect(item);
    const bool hot = hover_.index == item && (hover_.part == Part::Tile || hover_.part == Part::TilePlay);
    const float lift = hot ? kLift : 0;
    return skin::rect(t.left, t.top - lift, t.right, t.top + kTile - lift);
}

D2D1_RECT_F AlbumsView::play_rect(const D2D1_RECT_F& c) const {
    return skin::rect(c.right - 10 - kPlay, c.bottom - 10 - kPlay, c.right - 10, c.bottom - 10);
}

float AlbumsView::content_height() const {
    if (items_.empty()) return 0;
    const int rows = (static_cast<int>(items_.size()) + cols_ - 1) / cols_;
    return kTop + rows * kPitch - kRowGap + kBottom;
}

float AlbumsView::max_scroll() const {
    return std::max(0.0f, content_height() - (rect.bottom - rect.top - kHeaderH));
}

bool AlbumsView::scroll_thumb(D2D1_RECT_F& track, D2D1_RECT_F& thumb) const {
    const float ms = max_scroll();
    if (ms <= 0) return false;
    const D2D1_RECT_F b = body();
    track = skin::rect(rect.right - 11, b.top + 4, rect.right - 4, b.bottom - 4);
    const float th_total = skin::height(track);
    const float th = std::min(th_total, std::max(28.0f, th_total * skin::height(b) / content_height()));
    const float t = track.top + (th_total - th) * std::clamp(offset_ / ms, 0.0f, 1.0f);
    thumb = skin::rect(track.left, t, track.right, t + th);
    return true;
}

AlbumsView::Hit AlbumsView::hit(float x, float y) const {
    Hit h;
    if (!skin::contains(rect, x, y)) return h;
    const D2D1_RECT_F b = body();
    if (y < b.top) {
        if (!items_.empty() || searching_) {
            if (skin::contains(btn_sort_, x, y)) h.part = Part::Sort;
            else if (!items_.empty() && skin::contains(btn_shuffle_, x, y)) h.part = Part::Shuffle;
            else if (!items_.empty() && skin::contains(btn_play_, x, y)) h.part = Part::PlayAll;
        }
        return h;
    }
    if (items_.empty()) {
        if (!searching_ && App::get().library().albums().empty() && !App::get().library().scanning() &&
            skin::contains(btn_add_, x, y))
            h.part = Part::AddFolder;
        return h;
    }
    D2D1_RECT_F track, thumb;
    if (scroll_thumb(track, thumb) && x >= track.left - 3) {
        h.part = (y >= thumb.top && y < thumb.bottom) ? Part::ScrollThumb : Part::ScrollTrack;
        return h;
    }
    const float rx = x - x0_;
    if (rx < 0) return h;
    const int col = static_cast<int>(rx / (kTile + gap_));
    if (col >= cols_ || rx - col * (kTile + gap_) >= kTile) return h;
    const float ry = y - b.top - kTop + offset_ + kLift;   // the lifted tile still owns its top edge
    if (ry < 0) return h;
    const int row = static_cast<int>(ry / kPitch);
    if (ry - row * kPitch >= kTile + kTextTop + kTitleH + kArtistH + kLift) return h;
    const int item = row * cols_ + col;
    if (item >= static_cast<int>(items_.size())) return h;
    h.part = Part::Tile;
    h.index = item;
    // Play button (circle) on the cover; it only exists while the tile is hovered,
    // but testing it always makes the first hover over it react at once.
    const D2D1_RECT_F p = play_rect(cover_rect(item));
    const float cx = (p.left + p.right) * 0.5f, cy = (p.top + p.bottom) * 0.5f, r = kPlay * 0.5f + 1;
    if ((x - cx) * (x - cx) + (y - cy) * (y - cy) <= r * r) h.part = Part::TilePlay;
    return h;
}

void AlbumsView::invalidate_hit(const Hit& h) {
    SkinWindow* w = window();
    if (!w || !visible) return;
    switch (h.part) {
        case Part::Tile:
        case Part::TilePlay:
            if (h.index >= 0 && h.index < static_cast<int>(items_.size())) {
                D2D1_RECT_F r = skin::inflate(tile_rect(h.index), 16, 16);
                r.top = std::max(r.top, rect.top + kHeaderH);
                r.bottom = std::min(r.bottom, rect.bottom);
                if (r.bottom > r.top) w->invalidate(r);
            }
            break;
        case Part::PlayAll: w->invalidate(skin::inflate(btn_play_, 2, 2)); break;
        case Part::Shuffle: w->invalidate(skin::inflate(btn_shuffle_, 2, 2)); break;
        case Part::Sort: w->invalidate(skin::inflate(btn_sort_, 2, 2)); break;
        case Part::AddFolder: w->invalidate(skin::inflate(btn_add_, 2, 2)); break;
        case Part::ScrollThumb:
        case Part::ScrollTrack: {
            D2D1_RECT_F track, thumb;
            if (scroll_thumb(track, thumb)) w->invalidate(skin::inflate(track, 2, 2));
            break;
        }
        case Part::None: break;
    }
}

void AlbumsView::set_hover(const Hit& h) {
    if (h == hover_) return;
    // Moving within one tile (cover ↔ play button) repaints that tile once.
    invalidate_hit(hover_);
    hover_ = h;
    invalidate_hit(hover_);
}

void AlbumsView::scroll_to(float target, bool animate) {
    target_ = std::clamp(target, 0.0f, max_scroll());
    if (!animate) offset_ = target_;
    if (window() && visible) window()->invalidate(body());
    request_tick();
}

void AlbumsView::ensure_visible(int item) {
    const float h = skin::height(body());
    const float top = kTop + (item / cols_) * kPitch;
    const float bottom = top + kPitch - kRowGap;
    if (top - kTop < target_) scroll_to(top - kTop, true);
    else if (bottom + kBottom > target_ + h) scroll_to(bottom + kBottom - h, true);
}

void AlbumsView::move_focus(int item) {
    const int old = focus_;
    focus_ = item;
    focus_visible_ = true;
    invalidate_hit(Hit{Part::Tile, old});
    invalidate_hit(Hit{Part::Tile, item});
    ensure_visible(item);
}

// ---- mouse ---------------------------------------------------------------------------

void AlbumsView::on_mouse_move(float x, float y) {
    mouse_in_ = true;
    mouse_x_ = x;
    mouse_y_ = y;
    if (dragging_) {
        D2D1_RECT_F track, thumb;
        if (scroll_thumb(track, thumb)) {
            const float range = skin::height(track) - skin::height(thumb);
            if (range > 0) scroll_to((y - grab_ - track.top) / range * max_scroll(), false);
        }
        return;
    }
    set_hover(hit(x, y));
}

void AlbumsView::on_mouse_down(float x, float y) {
    ensure_layout();
    const Hit h = hit(x, y);
    press_ = h;
    if (h.part == Part::ScrollThumb) {
        D2D1_RECT_F track, thumb;
        if (scroll_thumb(track, thumb)) {
            dragging_ = true;
            grab_ = y - thumb.top;
            target_ = offset_;
        }
        invalidate_hit(h);
    } else if (h.part == Part::ScrollTrack) {
        D2D1_RECT_F track, thumb;
        if (scroll_thumb(track, thumb)) {
            const float page = skin::height(body()) * 0.9f;
            scroll_to(target_ + (y < thumb.top ? -page : page), true);
        }
    } else {
        invalidate_hit(h);
    }
}

void AlbumsView::on_mouse_up(float x, float y, bool inside) {
    const Hit pressed = press_;
    press_ = Hit();
    if (dragging_) {
        dragging_ = false;
        invalidate_hit(Hit{Part::ScrollThumb, -1});
        set_hover(hit(x, y));
        return;
    }
    invalidate_hit(pressed);
    const Hit h = hit(x, y);
    if (!inside || h != pressed) return;
    App& app = App::get();
    switch (h.part) {
        case Part::Tile:
            if (const std::string* k = album_key(h.index)) {
                const int old = focus_;
                focus_ = h.index;
                focus_visible_ = false;
                invalidate_hit(Hit{Part::Tile, old});
                ViewRef ref;
                ref.kind = ViewKind::Album;
                ref.album_key = *k;
                app.navigate(ref);
            }
            break;
        case Part::TilePlay:
            if (const std::string* k = album_key(h.index)) {
                const std::string key = *k;   // the library may change under play_album
                app.play_album(key, false);
            }
            break;
        case Part::PlayAll: play_all(false); break;
        case Part::Shuffle: play_all(true); break;
        case Part::Sort: show_sort_menu(); break;
        case Part::AddFolder:
            if (window()) app.add_music_folder_dialog(window()->hwnd());
            break;
        default: break;
    }
}

bool AlbumsView::on_wheel(float notches) {
    if (max_scroll() <= 0) return false;
    UINT lines = 3;
    SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, &lines, 0);
    const float step = lines == WHEEL_PAGESCROLL ? skin::height(body()) * 0.9f
                                                 : kWheelStep * std::max(1u, lines) / 3.0f;
    // Continue from the running animation's destination so fast flicks add up.
    scroll_to(target_ - notches * step, true);
    return true;
}

void AlbumsView::on_mouse_leave() {
    mouse_in_ = false;
    if (!dragging_) set_hover(Hit());
}

void AlbumsView::on_capture_lost() {
    if (dragging_) {
        dragging_ = false;
        invalidate_hit(Hit{Part::ScrollThumb, -1});
    }
    if (press_.part != Part::None) {
        invalidate_hit(press_);
        press_ = Hit();
    }
}

bool AlbumsView::wants_tick() const { return std::fabs(target_ - offset_) > 0.25f; }

void AlbumsView::tick(float dt) {
    // Exponential ease-out, frame-rate independent (≈ 95 % of the way in 200 ms).
    const float k = 1.0f - std::exp(-dt * 15.0f);
    offset_ += (target_ - offset_) * k;
    if (std::fabs(target_ - offset_) <= 0.25f) offset_ = target_;
    if (window()) window()->invalidate(body());
    if (mouse_in_ && !dragging_) set_hover(hit(mouse_x_, mouse_y_));
}

// ---- painting ------------------------------------------------------------------------

skin::BtnState AlbumsView::part_state(Part p, int index) const {
    const bool hot = hover_.part == p && hover_.index == index;
    const bool down = press_.part == p && press_.index == index;
    if (down && hot) return BtnState::Pressed;
    if (hot || (down && p == Part::ScrollThumb)) return BtnState::Hover;
    return BtnState::Normal;
}

void AlbumsView::paint(ID2D1RenderTarget* rt, const SkinState& s) {
    skin::Canvas& c = s.canvas;
    App& app = App::get();
    if (items_version_ != app.library().version() || search_ != app.search()) rebuild(search_ == app.search());
    ensure_layout();
    if (brush_rt_.Get() != rt) {   // render target recreated: drop device resources
        cover_brush_.Reset();
        brush_rt_ = rt;
    }
    rt->FillRectangle(rect, c.solid(skin::rgb(kContentBg)));

    const D2D1_RECT_F b = body();
    const D2D1_RECT_F clip = window() ? window()->paint_clip() : rect;
    // Partial repaints only see some tiles: keep the flag until a full body paint.
    if (clip.top <= b.top && clip.bottom >= b.bottom && clip.left <= b.left && clip.right >= b.right)
        covers_pending_ = false;
    if (!items_.empty() && skin::intersects(b, clip)) {
        rt->PushAxisAlignedClip(b, D2D1_ANTIALIAS_MODE_ALIASED);
        const float y0 = std::max(b.top, clip.top) - b.top + offset_ - kTop - 2 * kPlay;
        const float y1 = std::min(b.bottom, clip.bottom) - b.top + offset_ - kTop + 2 * kPlay;
        const int r0 = std::max(0, static_cast<int>(std::floor(y0 / kPitch)));
        const int r1 = static_cast<int>(std::floor(y1 / kPitch));
        const int n = static_cast<int>(items_.size());
        for (int row = r0; row <= r1; ++row) {
            for (int col = 0; col < cols_; ++col) {
                const int item = row * cols_ + col;
                if (item >= n) break;
                const D2D1_RECT_F tr = skin::inflate(tile_rect(item), 16, 16);
                if (skin::intersects(tr, clip) && skin::intersects(tr, b)) paint_tile(rt, c, item);
            }
        }
        rt->PopAxisAlignedClip();
        D2D1_RECT_F track, thumb;
        if (scroll_thumb(track, thumb)) {
            BtnState st = BtnState::Normal;
            if (dragging_) st = BtnState::Pressed;
            else if (hover_.part == Part::ScrollThumb || hover_.part == Part::ScrollTrack) st = BtnState::Hover;
            skin::draw_scrollbar(c, track, thumb, st);
        }
    } else if (items_.empty()) {
        paint_empty(rt, c);
    }
    if (clip.top < b.top) paint_header(rt, c);
}

void AlbumsView::paint_header_button(ID2D1RenderTarget* rt, skin::Canvas& c, const D2D1_RECT_F& r, Part part,
                                     Icon icon, const wchar_t* label, bool flat) {
    const BtnState st = part_state(part);
    const D2D1_COLOR_F fg = flat ? skin::draw_flat_button(c, r, st) : skin::draw_text_button(c, r, st);
    D2D1_RECT_F in = r;
    if (st == BtnState::Pressed) in.top += 1, in.bottom += 1;
    const float isz = flat ? 15 : 13;
    float x = in.left + 11;
    skin::draw_icon(c, icon, skin::rect(x, in.top, x + isz, in.bottom), fg, isz);
    x += isz + 5;
    gfx::draw_text(rt, label, skin::rect(x, in.top, in.right - (flat ? 18 : 6), in.bottom), gfx::TextStyle(gfx::pt(9)),
                   c.solid(fg));
    if (flat) skin::draw_icon(c, Icon::Menu, skin::rect(in.right - 19, in.top, in.right - 7, in.bottom), fg, 10);
}

void AlbumsView::paint_header(ID2D1RenderTarget* rt, skin::Canvas& c) {
    const D2D1_RECT_F h = skin::rect(rect.left, rect.top, rect.right, rect.top + kHeaderH);
    rt->FillRectangle(h, c.vgrad(h.top, h.bottom, skin::rgb(0x232930), skin::rgb(0x191D22)));
    rt->FillRectangle(skin::rect(h.left, h.top, h.right, h.top + kHeaderH * 0.45f),
                      c.vgrad(h.top, h.top + kHeaderH * 0.45f, skin::white(0.045f), skin::white(0.0f)));
    skin::draw_separator(c, D2D1_POINT_2F{h.left, h.bottom - 2}, D2D1_POINT_2F{h.right, h.bottom - 2});

    const skin::Palette& p = skin::palette();
    const float x = rect.left + kSide;
    const D2D1_RECT_F title_box = skin::rect(x, h.top, x + title_w_ + 2, h.bottom - 2);
    gfx::draw_text(rt, T(L"Albums", L"专辑"), title_box, gfx::TextStyle(gfx::pt(14), DWRITE_FONT_WEIGHT_SEMI_BOLD),
                   c.solid(p.text));
    // Count pill.
    if (!count_text_.empty() && (!items_.empty() || searching_)) {
        const gfx::TextStyle cs = gfx::TextStyle(gfx::pt(8.5f), DWRITE_FONT_WEIGHT_SEMI_BOLD).center();
        const float cw = std::max(22.0f, gfx::measure_text(count_text_, cs).width + 14);
        const float cy = (h.top + h.bottom - 2) * 0.5f + 1;
        const D2D1_RECT_F pill = skin::rect(title_box.right + 10, cy - 9, title_box.right + 10 + cw, cy + 9);
        if (pill.right < btn_play_.left - 8) {
            rt->FillRoundedRectangle(rr(pill, 9), c.solid(skin::black(0.35f)));
            rt->DrawRoundedRectangle(rr(skin::inflate(pill, -0.5f, -0.5f), 8.5f), c.solid(skin::white(0.07f)), 1.0f);
            gfx::draw_text(rt, count_text_, pill, cs, c.solid(searching_ ? p.accent : p.text2));
        }
    }
    if (!items_.empty()) {
        paint_header_button(rt, c, btn_play_, Part::PlayAll, Icon::Play, T(L"Play all", L"播放全部"), false);
        paint_header_button(rt, c, btn_shuffle_, Part::Shuffle, Icon::Shuffle, T(L"Shuffle", L"随机播放"), false);
    }
    if (!items_.empty() || searching_)
        paint_header_button(rt, c, btn_sort_, Part::Sort, Icon::Sort, sort_label(sort_), true);
}

void AlbumsView::paint_placeholder(ID2D1RenderTarget* rt, skin::Canvas& c, const D2D1_RECT_F& r, const Strings& st) {
    const uint32_t* g = kPlaceholder[st.hue % kPlaceholderCount];
    const D2D1_GRADIENT_STOP stops[2] = {{0.0f, skin::rgb(g[0])}, {1.0f, skin::rgb(g[1])}};
    rt->FillRoundedRectangle(rr(r, kRadius),
                             c.linear(D2D1_POINT_2F{r.left, r.top}, D2D1_POINT_2F{r.right, r.bottom}, stops, 2));
    // Soft light from the top-left.
    const D2D1_GRADIENT_STOP glow[2] = {{0.0f, skin::white(0.10f)}, {1.0f, skin::white(0.0f)}};
    const float gr = kTile * 0.9f;
    rt->FillRoundedRectangle(rr(r, kRadius), c.radial(D2D1_POINT_2F{r.left + kTile * 0.25f, r.top + kTile * 0.2f},
                                                      D2D1_POINT_2F{0, 0}, gr, gr, glow, 2));
    // Big initial.
    gfx::draw_text(rt, st.letter, skin::rect(r.left, r.top - 6, r.right, r.bottom - 6),
                   gfx::TextStyle(gfx::pt(44), DWRITE_FONT_WEIGHT_SEMI_BOLD).center().no_ellipsis(),
                   c.solid(skin::white(0.30f)));
    // Music note, bottom-left.
    if (!note_) {
        ComPtr<ID2D1PathGeometry> pg;
        ComPtr<ID2D1GeometrySink> sink;
        if (gfx::d2d() && SUCCEEDED(gfx::d2d()->CreatePathGeometry(&pg)) && SUCCEEDED(pg->Open(&sink))) {
            sink->SetFillMode(D2D1_FILL_MODE_WINDING);
            // Head: ellipse tilted up to the right, as four cubic Béziers
            // (arc segments are unreliable on some D2D implementations).
            {
                const float cx = 5.5f, cy = 12.0f, a = 3.2f, b = 2.2f, th = -0.36f;   // ≈ -20°
                const float cs = std::cos(th), sn = std::sin(th), kk = 0.5523f;
                auto pt = [&](float ux, float uy) {
                    return D2D1_POINT_2F{cx + cs * a * ux - sn * b * uy, cy + sn * a * ux + cs * b * uy};
                };
                const float q[4][6] = {{1, kk, kk, 1, 0, 1}, {-kk, 1, -1, kk, -1, 0},
                                       {-1, -kk, -kk, -1, 0, -1}, {kk, -1, 1, -kk, 1, 0}};
                sink->BeginFigure(pt(1, 0), D2D1_FIGURE_BEGIN_FILLED);
                for (const auto& s4 : q)
                    sink->AddBezier(D2D1::BezierSegment(pt(s4[0], s4[1]), pt(s4[2], s4[3]), pt(s4[4], s4[5])));
                sink->EndFigure(D2D1_FIGURE_END_CLOSED);
            }
            // Stem.
            sink->BeginFigure(D2D1_POINT_2F{7.4f, 11.6f}, D2D1_FIGURE_BEGIN_FILLED);
            const D2D1_POINT_2F stem[3] = {{7.4f, 1.6f}, {8.7f, 1.6f}, {8.7f, 11.0f}};
            sink->AddLines(stem, 3);
            sink->EndFigure(D2D1_FIGURE_END_CLOSED);
            // Flag.
            sink->BeginFigure(D2D1_POINT_2F{8.7f, 1.6f}, D2D1_FIGURE_BEGIN_FILLED);
            sink->AddBezier(D2D1::BezierSegment(D2D1_POINT_2F{9.1f, 4.2f}, D2D1_POINT_2F{13.6f, 4.6f},
                                                D2D1_POINT_2F{12.4f, 9.6f}));
            sink->AddBezier(D2D1::BezierSegment(D2D1_POINT_2F{12.8f, 6.4f}, D2D1_POINT_2F{10.2f, 5.6f},
                                                D2D1_POINT_2F{8.7f, 5.0f}));
            sink->EndFigure(D2D1_FIGURE_END_CLOSED);
            if (SUCCEEDED(sink->Close())) note_ = pg;
        }
    }
    if (note_) {
        D2D1_MATRIX_3X2_F old;
        rt->GetTransform(&old);
        const float k = 26.0f / 16.0f;
        rt->SetTransform(D2D1::Matrix3x2F::Scale(k, k) * D2D1::Matrix3x2F::Translation(r.left + 10, r.bottom - 12 - 26) * old);
        rt->FillGeometry(note_.Get(), c.solid(skin::white(0.34f)));
        rt->SetTransform(old);
    }
}

void AlbumsView::paint_tile(ID2D1RenderTarget* rt, skin::Canvas& c, int item) {
    App& app = App::get();
    const Library& lib = app.library();
    const int ai = items_[item];
    if (ai < 0 || ai >= static_cast<int>(lib.albums().size()) || ai >= static_cast<int>(strings_.size())) return;
    const Album& al = lib.albums()[ai];
    const Strings& st = strings_[ai];
    const skin::Palette& p = skin::palette();
    const bool hot = hover_.index == item && (hover_.part == Part::Tile || hover_.part == Part::TilePlay);
    const D2D1_RECT_F cv = cover_rect(item);
    const D2D1_RECT_F tr = tile_rect(item);

    // Soft shadow: stacked translucent rounded rects (no blur effect in D2D 1.0).
    const int layers = 4;
    for (int i = layers; i >= 1; --i) {
        const float d = i * (hot ? 2.2f : 1.6f);
        const float dy = (hot ? 3.5f : 2.0f) + i * 0.6f;
        rt->FillRoundedRectangle(rr(skin::rect(cv.left - d, cv.top - d + dy, cv.right + d, cv.bottom + d + dy), kRadius + d),
                                 c.solid(skin::black(hot ? 0.085f : 0.075f)));
    }

    // Cover art.
    const float px = kTile * (window() ? window()->scale() : 1.0f);
    ID2D1Bitmap* bmp = al.cover_path.empty() ? nullptr : app.covers().get(rt, al.cover_path, px);
    if (bmp) {
        if (!cover_brush_) {
            rt->CreateBitmapBrush(bmp,
                                  D2D1::BitmapBrushProperties(D2D1_EXTEND_MODE_CLAMP, D2D1_EXTEND_MODE_CLAMP,
                                                              D2D1_BITMAP_INTERPOLATION_MODE_LINEAR),
                                  &cover_brush_);
        } else {
            cover_brush_->SetBitmap(bmp);
        }
    }
    if (bmp && cover_brush_) {
        const D2D1_SIZE_F bs = bmp->GetSize();
        const float k = std::max(kTile / std::max(1.0f, bs.width), kTile / std::max(1.0f, bs.height));   // fill, crop centre
        cover_brush_->SetTransform(D2D1::Matrix3x2F::Scale(k, k) *
                                   D2D1::Matrix3x2F::Translation(cv.left + (kTile - bs.width * k) * 0.5f,
                                                                 cv.top + (kTile - bs.height * k) * 0.5f));
        rt->FillRoundedRectangle(rr(cv, kRadius), cover_brush_.Get());
    } else {
        if (!al.cover_path.empty()) {
            const CoverCache::State cs = app.covers().state(al.cover_path, px);
            if (cs == CoverCache::State::Pending || cs == CoverCache::State::Unknown) covers_pending_ = true;
        }
        paint_placeholder(rt, c, cv, st);
    }

    // Glossy top highlight + rims.
    const float gh = kTile * 0.42f;
    rt->FillRoundedRectangle(rr(skin::rect(cv.left, cv.top, cv.right, cv.top + gh), kRadius),
                             c.vgrad(cv.top, cv.top + gh, skin::white(hot ? 0.20f : 0.13f), skin::white(0.0f)));
    if (hot) rt->FillRoundedRectangle(rr(cv, kRadius), c.solid(skin::white(0.05f)));
    rt->DrawRoundedRectangle(rr(skin::inflate(cv, -0.5f, -0.5f), kRadius - 0.5f), c.solid(skin::white(0.10f)), 1.0f);
    rt->DrawRoundedRectangle(rr(skin::inflate(cv, 0.5f, 0.5f), kRadius + 0.5f), c.solid(skin::black(0.55f)), 1.0f);

    if (focus_visible_ && item == focus_)
        rt->DrawRoundedRectangle(rr(skin::inflate(cv, 3.5f, 3.5f), kRadius + 3.5f), c.solid(p.accent), 2.0f);

    if (hot) {
        const D2D1_RECT_F pr = play_rect(cv);
        const D2D1_COLOR_F fg = skin::draw_round_button(c, pr, part_state(Part::TilePlay, item), true);
        const float isz = kPlay * 0.46f;
        skin::draw_icon(c, Icon::Play, skin::rect(pr.left + isz * 0.08f, pr.top, pr.right + isz * 0.08f, pr.bottom), fg, isz);
    }

    // Title + artist.
    const float ty = tr.top + kTile + kTextTop;
    gfx::draw_text(rt, st.title, skin::rect(tr.left + 1, ty, tr.right, ty + kTitleH),
                   gfx::TextStyle(gfx::pt(10.5f), DWRITE_FONT_WEIGHT_SEMI_BOLD), c.solid(hot ? skin::white(1) : p.text));
    gfx::draw_text(rt, st.artist, skin::rect(tr.left + 1, ty + kTitleH, tr.right, ty + kTitleH + kArtistH),
                   gfx::TextStyle(gfx::pt(9)), c.solid(p.text2));
}

void AlbumsView::paint_empty(ID2D1RenderTarget* rt, skin::Canvas& c) {
    const skin::Palette& p = skin::palette();
    const Library& lib = App::get().library();
    const D2D1_RECT_F b = body();
    const float cx = (b.left + b.right) * 0.5f, cy = (b.top + b.bottom) * 0.5f;
    const bool library_empty = lib.albums().empty();
    const bool scanning = library_empty && lib.scanning();
    const wchar_t* line1;
    const wchar_t* line2;
    if (!library_empty) {
        line1 = T(L"No albums found", L"没有找到专辑");
        line2 = T(L"Try a different search.", L"换个关键词试试。");
    } else if (scanning) {
        line1 = T(L"Scanning your music…", L"正在扫描音乐…");
        line2 = T(L"Albums appear here as they are found.", L"找到的专辑会显示在这里。");
    } else {
        line1 = T(L"Your library is empty", L"音乐库是空的");
        line2 = T(L"Add a folder with music to see your albums here.", L"添加一个音乐文件夹，专辑会显示在这里。");
    }
    // Disc emblem.
    const float er = 30;
    const D2D1_POINT_2F e{cx, cy - 62};
    rt->FillEllipse(D2D1::Ellipse(e, er, er), c.vgrad(e.y - er, e.y + er, skin::rgb(0x2A3139), skin::rgb(0x171B20)));
    rt->DrawEllipse(D2D1::Ellipse(e, er - 0.5f, er - 0.5f), c.solid(skin::white(0.08f)), 1.0f);
    rt->DrawEllipse(D2D1::Ellipse(e, er * 0.62f, er * 0.62f), c.solid(skin::white(0.05f)), 1.0f);
    rt->FillEllipse(D2D1::Ellipse(e, 6, 6), c.solid(skin::alpha(p.accent, 0.8f)));
    rt->FillEllipse(D2D1::Ellipse(e, 2.2f, 2.2f), c.solid(skin::rgb(kContentBg)));

    gfx::draw_text(rt, line1, skin::rect(b.left + 16, cy - 22, b.right - 16, cy + 2),
                   gfx::TextStyle(gfx::pt(12), DWRITE_FONT_WEIGHT_SEMI_BOLD).center(), c.solid(p.text));
    gfx::draw_text(rt, line2, skin::rect(b.left + 16, cy + 2, b.right - 16, cy + 22), gfx::TextStyle(gfx::pt(9)).center(),
                   c.solid(p.text2));
    if (library_empty && !scanning) {
        const BtnState st = part_state(Part::AddFolder);
        const D2D1_COLOR_F fg = skin::draw_text_button(c, btn_add_, st, true);
        D2D1_RECT_F in = btn_add_;
        if (st == BtnState::Pressed) in.top += 1, in.bottom += 1;
        const gfx::TextStyle ts(gfx::pt(9), DWRITE_FONT_WEIGHT_SEMI_BOLD);
        const wchar_t* label = T(L"Add music folder", L"添加音乐文件夹");
        const float tw = gfx::measure_text(label, ts).width;
        const float x = (in.left + in.right - tw - 20) * 0.5f;
        skin::draw_icon(c, Icon::Folder, skin::rect(x, in.top, x + 15, in.bottom), fg, 15);
        gfx::draw_text(rt, label, skin::rect(x + 20, in.top, in.right - 4, in.bottom), ts, c.solid(fg));
    }
}

}  // namespace wp
