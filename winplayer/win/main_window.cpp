#include "main_window.h"

#include "cover_cache.h"
#include "i18n.h"

#include "../core/playlist_io.h"
#include "../core/text.h"

#include <commctrl.h>
#include <shellapi.h>
#include <windowsx.h>
#include <wrl/client.h>

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cwchar>
#include <initializer_list>

namespace wp {

using Microsoft::WRL::ComPtr;
using skin::BtnState;
using skin::Icon;

namespace {

// ---- metrics (DIPs) -----------------------------------------------------------
constexpr float kDefW = 980, kDefH = 640, kMinW = 720, kMinH = 480;
constexpr float kMiniW = 360, kMiniH = 64;
constexpr float kTitleH = 36;
constexpr float kSideW = 200;
constexpr float kBarH = 76;
constexpr float kCapBtnW = 40;
constexpr float kRowH = 34;     // sidebar library rows
constexpr float kPlRowH = 32;   // sidebar playlist rows

constexpr UINT_PTR kTimerSearch = 0x100;
constexpr UINT kMsgRenameEnd = WM_APP + 0x40;   // wParam: 1 = commit, 0 = cancel

// Native EDIT colours: must match the sunken wells painted behind them.
constexpr COLORREF kSearchBg = RGB(0x10, 0x13, 0x17);
constexpr COLORREF kRenameBg = RGB(0x0E, 0x11, 0x15);
constexpr COLORREF kEditText = RGB(0xE3, 0xE8, 0xED);
const D2D1_COLOR_F kSearchFill = skin::rgb(0x101317);
const D2D1_COLOR_F kRenameFill = skin::rgb(0x0E1115);

// LCD time box in the play bar (DIPs).
constexpr float kLcdW = 102, kLcdH = 22;

D2D1_POINT_2F P(float x, float y) { return D2D1_POINT_2F{x, y}; }

std::wstring W(const std::string& s) { return text::widen(s); }

std::wstring group_digits(size_t n) {
    std::wstring s = std::to_wstring(n);
    for (int i = static_cast<int>(s.size()) - 3; i > 0; i -= 3) s.insert(static_cast<size_t>(i), 1, L',');
    return s;
}

App& app() { return App::get(); }

// ---- local glyphs (16-unit design box, like skin icons) --------------------------
enum class Glyph : int { Maximize, Albums, Songs, Pin, NowPlaying, Expand, Note, History, Count };

struct GlyphGeo {
    ComPtr<ID2D1PathGeometry> fill, stroke;
    float sw = 1.4f;
    bool built = false;
};
GlyphGeo g_glyphs[static_cast<int>(Glyph::Count)];
ID2D1Factory* g_glyph_factory = nullptr;

class PathB {
    static constexpr float kKappa = 0.5523f;

public:
    PathB() {
        if (gfx::d2d() && SUCCEEDED(gfx::d2d()->CreatePathGeometry(&geo_)) && SUCCEEDED(geo_->Open(&sink_)))
            sink_->SetFillMode(D2D1_FILL_MODE_WINDING);
    }
    void poly(std::initializer_list<float> v, bool closed) {
        if (!sink_ || v.size() < 4) return;
        const float* p = v.begin();
        sink_->BeginFigure(P(p[0], p[1]), closed ? D2D1_FIGURE_BEGIN_FILLED : D2D1_FIGURE_BEGIN_HOLLOW);
        for (size_t i = 2; i + 1 < v.size(); i += 2) sink_->AddLine(P(p[i], p[i + 1]));
        sink_->EndFigure(closed ? D2D1_FIGURE_END_CLOSED : D2D1_FIGURE_END_OPEN);
        any_ = true;
    }
    void rect(float l, float t, float r, float b) { poly({l, t, r, t, r, b, l, b}, true); }
    // Arcs as cubic Béziers (AddArc support varies, e.g. in Wine).
    void ellipse(float cx, float cy, float rx, float ry) {
        if (!sink_) return;
        const float kx = rx * kKappa, ky = ry * kKappa;
        sink_->BeginFigure(P(cx + rx, cy), D2D1_FIGURE_BEGIN_FILLED);
        sink_->AddBezier(D2D1::BezierSegment(P(cx + rx, cy + ky), P(cx + kx, cy + ry), P(cx, cy + ry)));
        sink_->AddBezier(D2D1::BezierSegment(P(cx - kx, cy + ry), P(cx - rx, cy + ky), P(cx - rx, cy)));
        sink_->AddBezier(D2D1::BezierSegment(P(cx - rx, cy - ky), P(cx - kx, cy - ry), P(cx, cy - ry)));
        sink_->AddBezier(D2D1::BezierSegment(P(cx + kx, cy - ry), P(cx + rx, cy - ky), P(cx + rx, cy)));
        sink_->EndFigure(D2D1_FIGURE_END_CLOSED);
        any_ = true;
    }
    void round_rect(float l, float t, float r, float b, float rad) {
        if (!sink_) return;
        const float k = rad * (1 - kKappa);
        sink_->BeginFigure(P(l + rad, t), D2D1_FIGURE_BEGIN_FILLED);
        sink_->AddLine(P(r - rad, t));
        sink_->AddBezier(D2D1::BezierSegment(P(r - k, t), P(r, t + k), P(r, t + rad)));
        sink_->AddLine(P(r, b - rad));
        sink_->AddBezier(D2D1::BezierSegment(P(r, b - k), P(r - k, b), P(r - rad, b)));
        sink_->AddLine(P(l + rad, b));
        sink_->AddBezier(D2D1::BezierSegment(P(l + k, b), P(l, b - k), P(l, b - rad)));
        sink_->AddLine(P(l, t + rad));
        sink_->AddBezier(D2D1::BezierSegment(P(l, t + k), P(l + k, t), P(l + rad, t)));
        sink_->EndFigure(D2D1_FIGURE_END_CLOSED);
        any_ = true;
    }
    ComPtr<ID2D1PathGeometry> finish() {
        if (!sink_) return nullptr;
        sink_->Close();
        sink_.Reset();
        return any_ ? geo_ : nullptr;
    }

private:
    ComPtr<ID2D1PathGeometry> geo_;
    ComPtr<ID2D1GeometrySink> sink_;
    bool any_ = false;
};

void build_glyph(Glyph g, GlyphGeo& o) {
    PathB f, s;
    float sw = 1.4f;
    switch (g) {
        case Glyph::Maximize: sw = 1.3f; s.poly({3, 3, 13, 3, 13, 13, 3, 13}, true); break;
        case Glyph::Albums:
            f.round_rect(2, 2, 7.2f, 7.2f, 1.2f);
            f.round_rect(8.8f, 2, 14, 7.2f, 1.2f);
            f.round_rect(2, 8.8f, 7.2f, 14, 1.2f);
            f.round_rect(8.8f, 8.8f, 14, 14, 1.2f);
            break;
        case Glyph::Songs:
        case Glyph::Note:
            f.ellipse(5.2f, 12, 2.6f, 2.1f);
            f.rect(6.9f, 2.6f, 8.3f, 12);
            f.poly({8.3f, 2.6f, 13.2f, 4.4f, 13.2f, 6.4f, 8.3f, 4.8f}, true);
            break;
        case Glyph::History:   // clock face
            sw = 1.4f;
            s.ellipse(8, 8, 5.6f, 5.6f);
            s.poly({8, 4.6f, 8, 8, 10.6f, 9.6f}, false);
            break;
        case Glyph::Pin:
            f.poly({5.2f, 1.8f, 10.8f, 1.8f, 10, 6.6f, 12.6f, 9.4f, 3.4f, 9.4f, 6, 6.6f}, true);
            sw = 1.5f;
            s.poly({8, 9.4f, 8, 14.6f}, false);
            break;
        case Glyph::NowPlaying:
            sw = 1.3f;
            s.poly({1.8f, 2.8f, 14.2f, 2.8f, 14.2f, 13.2f, 1.8f, 13.2f}, true);
            f.rect(3.8f, 5, 8, 11);
            f.rect(9.4f, 5.4f, 12.4f, 6.6f);
            f.rect(9.4f, 7.4f, 12.4f, 8.6f);
            f.rect(9.4f, 9.4f, 11.4f, 10.6f);
            break;
        case Glyph::Expand:
            sw = 1.5f;
            s.poly({9.5f, 6.5f, 13, 3}, false);
            s.poly({9.6f, 3, 13, 3, 13, 6.4f}, false);
            s.poly({6.5f, 9.5f, 3, 13}, false);
            s.poly({3, 9.6f, 3, 13, 6.4f, 13}, false);
            break;
        case Glyph::Count: break;
    }
    o.fill = f.finish();
    o.stroke = s.finish();
    o.sw = sw;
}

void draw_glyph(skin::Canvas& c, Glyph g, const D2D1_RECT_F& r, const D2D1_COLOR_F& col, float size = 0) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt || g >= Glyph::Count) return;
    if (g_glyph_factory != gfx::d2d()) {   // factory recreated: drop stale geometries
        for (auto& x : g_glyphs) x = GlyphGeo{};
        g_glyph_factory = gfx::d2d();
    }
    GlyphGeo& geo = g_glyphs[static_cast<int>(g)];
    if (!geo.built) {
        geo.built = true;
        build_glyph(g, geo);
    }
    if (size <= 0) size = std::min(skin::width(r), skin::height(r));
    const float s = size / 16.0f;
    float dx = 96, dy = 96;
    rt->GetDpi(&dx, &dy);
    const float px = 96.0f / dx;
    const float ox = std::round(((r.left + r.right) * 0.5f - 8 * s) / px) * px;
    const float oy = std::round(((r.top + r.bottom) * 0.5f - 8 * s) / px) * px;
    D2D1_MATRIX_3X2_F old;
    rt->GetTransform(&old);
    rt->SetTransform(D2D1::Matrix3x2F::Scale(s, s) * D2D1::Matrix3x2F::Translation(ox, oy) * old);
    ID2D1SolidColorBrush* b = c.solid(col);
    if (geo.fill) rt->FillGeometry(geo.fill.Get(), b);
    if (geo.stroke) rt->DrawGeometry(geo.stroke.Get(), b, geo.sw, gfx::round_stroke());
    rt->SetTransform(old);
}

// Placeholder for a missing cover: a vinyl disc on a square dark tile.
void draw_disc(skin::Canvas& c, const D2D1_RECT_F& r) {
    ID2D1RenderTarget* rt = c.rt();
    const skin::Palette& p = skin::palette();
    rt->FillRectangle(r, c.vgrad(r.top, r.bottom, skin::rgb(0x2A3037), skin::rgb(0x1E2227)));
    const float cx = (r.left + r.right) * 0.5f, cy = (r.top + r.bottom) * 0.5f;
    const float R = std::min(skin::width(r), skin::height(r)) * 0.38f;
    rt->FillEllipse(D2D1::Ellipse(P(cx, cy), R, R), c.solid(skin::rgb(0x0C0E11)));
    rt->DrawEllipse(D2D1::Ellipse(P(cx, cy), R * 0.80f, R * 0.80f), c.solid(skin::white(0.06f)), 1.0f);
    rt->DrawEllipse(D2D1::Ellipse(P(cx, cy), R * 0.62f, R * 0.62f), c.solid(skin::white(0.05f)), 1.0f);
    rt->FillEllipse(D2D1::Ellipse(P(cx, cy), R * 0.36f, R * 0.36f), c.solid(p.accent_deep));
    rt->FillEllipse(D2D1::Ellipse(P(cx, cy), R * 0.08f, R * 0.08f), c.solid(skin::rgb(0x0C0E11)));
    skin::draw_frame(c, r, skin::black(0.45f));
}

// ---- widgets ------------------------------------------------------------------------

// Button with a local glyph and/or the caption-button look (flush, red close).
class IconButton : public Button {
public:
    IconButton(ButtonStyle st, Icon i) : Button(st, i) {}
    int glyph = -1;        // Glyph, -1 = use `icon`
    bool caption = false;  // title-bar button look
    bool danger = false;   // red hover (close)

    void paint(ID2D1RenderTarget* rt, const SkinState& s) override {
        if (!caption && glyph < 0) {
            Button::paint(rt, s);
            return;
        }
        skin::Canvas& c = s.canvas;
        const skin::Palette& p = skin::palette();
        const BtnState st = state();
        D2D1_COLOR_F fg;
        if (caption) {
            // Flat rectangles: hover white 8 %, close hover red.
            if (st == BtnState::Hover || st == BtnState::Pressed) {
                D2D1_COLOR_F bg = danger ? skin::rgb(0xC42B1C) : skin::white(0.08f);
                if (st == BtnState::Pressed) bg = danger ? skin::rgb(0x9E2216) : skin::white(0.04f);
                rt->FillRectangle(skin::snap_rect(c, rect), c.solid(bg));
            }
            fg = st == BtnState::Normal ? (s.active ? p.text2 : p.text_disabled) : skin::white(1);
            if (checked) fg = p.accent;
        } else {
            fg = skin::draw_flat_button(c, rect, st, checked);
        }
        D2D1_RECT_F r = rect;
        if (st == BtnState::Pressed && !caption) r = skin::rect(r.left + 1, r.top + 1, r.right + 1, r.bottom + 1);
        const float isz = icon_size > 0 ? icon_size : std::min(16.0f, std::min(skin::width(r), skin::height(r)) - 4);
        if (glyph >= 0)
            draw_glyph(c, static_cast<Glyph>(glyph), r, fg, isz);
        else
            skin::draw_icon(c, icon, r, fg, isz);
    }
    D2D1_RECT_F paint_bounds() const override { return caption ? rect : Button::paint_bounds(); }
};

// Search box frame (the native EDIT sits inside it).
class SearchBox : public Widget {
public:
    HWND edit = nullptr;
    bool focused = false;
    void paint(ID2D1RenderTarget* rt, const SkinState& s) override {
        skin::Canvas& c = s.canvas;
        const skin::Palette& p = skin::palette();
        // Rectangular sunken well; accent frame while focused.
        skin::draw_sunken(c, rect, kSearchFill);
        if (focused)
            skin::draw_frame(c, rect, skin::alpha(p.accent, 0.85f));
        else if (hovered)
            skin::draw_frame(c, rect, skin::white(0.14f));
        skin::draw_icon(c, Icon::Search, skin::rect(rect.left + 9, rect.top, rect.left + 25, rect.bottom),
                        focused ? p.accent : p.text2, 13);
    }
    D2D1_RECT_F paint_bounds() const override { return skin::inflate(rect, 1, 2); }
    void on_mouse_up(float, float, bool inside) override {
        if (inside && edit) SetFocus(edit);
    }
};

// Album art in the play bar / mini strip.
class CoverWidget : public Widget {
public:
    bool clickable = true;
    void paint(ID2D1RenderTarget* rt, const SkinState& s) override {
        skin::Canvas& c = s.canvas;
        const TrackInfo* t = app().now_playing();
        ID2D1Bitmap* bmp = nullptr;
        if (t) {
            float dx = 96, dy = 96;
            rt->GetDpi(&dx, &dy);
            bmp = app().covers().get(rt, t->path, skin::width(rect) * dx / 96.0f);
        }
        if (bmp) {
            if (bmp != brush_bmp_ || !brush_) {
                brush_.Reset();
                brush_bmp_ = bmp;
                rt->CreateBitmapBrush(bmp,
                                      D2D1::BitmapBrushProperties(D2D1_EXTEND_MODE_CLAMP, D2D1_EXTEND_MODE_CLAMP,
                                                                  D2D1_BITMAP_INTERPOLATION_MODE_LINEAR),
                                      &brush_);
            }
            if (brush_) {
                const D2D1_SIZE_F bs = bmp->GetSize();
                const float sx = skin::width(rect) / std::max(1.0f, bs.width);
                const float sy = skin::height(rect) / std::max(1.0f, bs.height);
                brush_->SetTransform(D2D1::Matrix3x2F::Scale(sx, sy) * D2D1::Matrix3x2F::Translation(rect.left, rect.top));
                // Square, matte: just the picture and a 1-px dark border.
                rt->FillRectangle(rect, brush_.Get());
            }
        } else {
            draw_disc(c, rect);
        }
        if (clickable && hovered && t) {
            rt->FillRectangle(rect, c.solid(skin::black(pressed ? 0.55f : 0.42f)));
            draw_glyph(c, Glyph::Expand, rect, skin::white(0.95f), 18);
        }
        skin::draw_frame(c, rect, skin::black(0.45f));
    }
    D2D1_RECT_F paint_bounds() const override { return skin::inflate(rect, 1, 1); }
    bool hit_test(float x, float y) const override { return clickable && skin::contains(rect, x, y); }
    void on_mouse_up(float, float, bool inside) override {
        if (inside && on_click) on_click();
    }
    void reset_device() {
        brush_.Reset();
        brush_bmp_ = nullptr;
    }

private:
    ComPtr<ID2D1BitmapBrush> brush_;
    ID2D1Bitmap* brush_bmp_ = nullptr;
};

}  // namespace

// =====================================================================================
// Impl
// =====================================================================================

class Sidebar;

struct MainWindow::Impl {
    MainWindow* w = nullptr;
    int token = 0;

    View* views[5] = {};
    ViewRef last_ref;          // last navigated ref (sidebar highlight)
    ViewRef last_library_ref;  // last ref that was not Now Playing

    // Title bar
    SearchBox* search_box = nullptr;
    IconButton *gear = nullptr, *mini_btn_tb = nullptr, *min_btn = nullptr, *max_btn = nullptr, *close_btn = nullptr;
    HWND search = nullptr;
    HFONT font = nullptr;
    UINT font_dpi = 0;
    int font_h = 16;   // px line height of `font`
    HBRUSH search_brush = nullptr, rename_brush = nullptr;
    bool suppress_change = false;
    std::wstring sent_search;   // last text sent to App::set_search

    // Sidebar
    Sidebar* sidebar = nullptr;
    HWND rename = nullptr;
    int rename_index = -1;

    // Play bar + mini
    CoverWidget* cover = nullptr;
    Marquee *title = nullptr, *artist = nullptr;
    IconButton *prev = nullptr, *play = nullptr, *next = nullptr;
    SeekBar* seek = nullptr;
    IconButton *mute = nullptr, *mode = nullptr, *np = nullptr, *mini_btn = nullptr;
    Slider* volume = nullptr;
    IconButton *pin = nullptr, *restore = nullptr;
    std::vector<Widget*> normal_only, mini_only;

    std::wstring elapsed = L"0:00", total = L"0:00";
    long long shown_sec = -1, shown_total = -1;
    bool previewing = false;

    // Placement
    bool have_normal = false, normal_max = false, have_mini = false;
    int nx = 0, ny = 0, mx = 0, my = 0;
    float nw = kDefW, nh = kDefH;

    ID2D1RenderTarget* last_rt = nullptr;

    // ---- geometry ----
    D2D1_RECT_F lcd{0, 0, 0, 0};   // LCD time box (elapsed, total, state glyph)

    void build();
    void refresh_texts();
    void update_track();
    void update_state();
    void update_volume();
    void update_mode();
    void update_time(bool force);
    void update_animation();
    void on_event(AppEvent e);
    void paint_lcd(skin::Canvas& c);

    void create_fonts(UINT dpi);
    void layout_search();
    void start_rename(int index);
    void end_rename(bool commit);
    void search_changed();
    void drop(HDROP h);
};

// =====================================================================================
// Sidebar: library entries, user playlists, scan status, "add folder".
// =====================================================================================

namespace {
constexpr int kIdNone = -1, kIdAlbums = -10, kIdSongs = -11, kIdNew = -12, kIdAddFolder = -13, kIdHistory = -14;
}

class Sidebar : public Widget {
public:
    explicit Sidebar(MainWindow::Impl* d) : d_(d) {}

    void reload() {   // playlists changed
        names_.clear();
        const int n = app().playlist_count();
        names_.reserve(static_cast<size_t>(n));
        for (int i = 0; i < n; ++i) names_.push_back(W(app().playlist(i).name));
        geometry();
        invalidate();
    }
    void status_changed() {
        const bool scan = app().library().scanning();
        const bool nofold = app().library().folders().empty();
        if (scan != scanning_ || nofold != no_folders_) {
            geometry();
            invalidate();
        } else if (scanning_) {
            win_invalidate(status_rect());
        }
    }
    void set_rect_and_layout(const D2D1_RECT_F& r) {
        set_rect(r);
        geometry();
    }
    void set_selected(int id) {
        if (id == selected_) return;
        invalidate_item(selected_);
        selected_ = id;
        invalidate_item(selected_);
    }
    void playing_changed() {
        const int p = playing_id();
        if (p == playing_) return;
        invalidate_item(playing_);
        playing_ = p;
        invalidate_item(playing_);
    }
    int playlist_at(float x, float y) const {
        const int id = item_at(x, y);
        return id >= 0 ? id : -1;
    }
    void ensure_visible(int i) {
        const float top = i * kPlRowH, bottom = top + kPlRowH;
        float s = scroll_;
        if (top < s) s = top;
        if (bottom > s + list_h_) s = bottom - list_h_;
        scroll_to(s);
    }
    // Text rect of playlist row i (rename overlay), in DIPs.
    D2D1_RECT_F name_rect(int i) const {
        const D2D1_RECT_F r = item_rect(i);
        return skin::rect(rect.left + 38, r.top + 4, rect.right - 12, r.bottom - 4);
    }
    bool row_visible(int i) const {
        const D2D1_RECT_F r = item_rect(i);
        return r.top >= list_top_ - 0.5f && r.bottom <= list_top_ + list_h_ + 0.5f;
    }

    void paint(ID2D1RenderTarget* rt, const SkinState& s) override {
        skin::Canvas& c = s.canvas;
        const skin::Palette& p = skin::palette();
        const D2D1_RECT_F& clip = window()->paint_clip();
        rt->FillRectangle(rect, c.solid(p.sidebar_bg));
        // Right edge: 1-px divider.
        rt->FillRectangle(skin::snap_rect(c, skin::rect(rect.right - 1, rect.top, rect.right, rect.bottom)),
                          c.solid(p.divider));

        draw_header(c, T(L"LIBRARY", L"音乐库"), hdr1_);
        draw_item(c, kIdAlbums, T(L"Albums", L"专辑"), clip);
        draw_item(c, kIdSongs, T(L"Songs", L"歌曲"), clip);
        draw_item(c, kIdHistory, T(L"History", L"播放历史"), clip);
        draw_header(c, T(L"PLAYLISTS", L"歌单"), hdr2_);

        // Playlist rows (clipped to the list region).
        if (list_h_ > 0) {
            const D2D1_RECT_F lr = skin::rect(rect.left, list_top_, rect.right, list_top_ + list_h_);
            if (skin::intersects(lr, clip)) {
                rt->PushAxisAlignedClip(lr, D2D1_ANTIALIAS_MODE_ALIASED);
                const int first = std::max(0, static_cast<int>(scroll_ / kPlRowH));
                const int last = std::min(static_cast<int>(names_.size()) - 1,
                                          static_cast<int>((scroll_ + list_h_) / kPlRowH));
                for (int i = first; i <= last; ++i) draw_item(c, i, names_[static_cast<size_t>(i)].c_str(), clip);
                rt->PopAxisAlignedClip();
                if (max_scroll() > 0) {
                    const float tr_h = list_h_ - 4;
                    const float th = std::max(18.0f, tr_h * list_h_ / content_h());
                    const float ty = list_top_ + 2 + (tr_h - th) * (scroll_ / max_scroll());
                    skin::draw_scrollbar(c, skin::rect(rect.right - 6, list_top_ + 2, rect.right - 3, list_top_ + list_h_ - 2),
                                         skin::rect(rect.right - 6, ty, rect.right - 3, ty + th),
                                         hovered ? BtnState::Hover : BtnState::Normal);
                }
            }
        }
        draw_item(c, kIdNew, T(L"New playlist", L"新建歌单"), clip);

        // Bottom: scan status, "add folder".
        if (scanning_) {
            const auto pr = app().library().progress();
            std::wstring st = T(L"Scanning… ", L"正在扫描… ");
            st += group_digits(pr.files_done);
            const D2D1_RECT_F sr = status_rect();
            const float my = std::round((sr.top + sr.bottom) * 0.5f);
            rt->FillRectangle(skin::rect(sr.left, my - 3, sr.left + 6, my + 3), c.solid(p.accent));
            skin::draw_frame(c, skin::rect(sr.left, my - 3, sr.left + 6, my + 3), skin::black(0.4f));
            gfx::draw_text(rt, st, skin::rect(sr.left + 12, sr.top, sr.right, sr.bottom), gfx::TextStyle(gfx::pt(8.5f)),
                           c.solid(p.text2));
        }
        if (no_folders_) {
            const D2D1_RECT_F br = item_rect(kIdAddFolder);
            const BtnState st = hover_ == kIdAddFolder ? (down_ == kIdAddFolder && pressed ? BtnState::Pressed : BtnState::Hover)
                                                       : BtnState::Normal;
            const D2D1_COLOR_F fg = skin::draw_text_button(c, br, st, false);
            const wchar_t* label = T(L"Add music folder", L"添加音乐文件夹");
            const gfx::TextStyle ts(gfx::pt(9));
            const float tw = gfx::measure_text(label, ts).width;
            const float x = br.left + std::max(6.0f, (skin::width(br) - (16 + 6 + tw)) * 0.5f);
            skin::draw_icon(c, Icon::Folder, skin::rect(x, br.top, x + 16, br.bottom), fg, 15);
            gfx::draw_text(rt, label, skin::rect(x + 22, br.top, br.right - 4, br.bottom), ts, c.solid(fg));
        }
    }
    D2D1_RECT_F paint_bounds() const override { return rect; }
    bool hit_test(float x, float y) const override { return skin::contains(rect, x, y); }

    void on_mouse_move(float x, float y) override {
        const int id = item_at(x, y);
        if (id == hover_) return;
        invalidate_item(hover_);
        hover_ = id;
        invalidate_item(hover_);
    }
    void on_mouse_leave() override { on_mouse_move(-1, -1); }
    void on_mouse_down(float x, float y) override {
        down_ = item_at(x, y);
        if (down_ == kIdAddFolder) invalidate_item(down_);
    }
    void on_double_click(float x, float y) override {
        down_ = item_at(x, y);
        if (down_ >= 0) {   // double-click a playlist: rename
            down_ = kIdNone;
            d_->start_rename(item_at(x, y));
        }
    }
    void on_mouse_up(float x, float y, bool inside) override {
        const int id = inside ? item_at(x, y) : kIdNone;
        const int was = down_;
        down_ = kIdNone;
        if (was == kIdAddFolder) invalidate_item(kIdAddFolder);
        if (id == kIdNone || id != was) return;
        activate(id);
    }
    void on_capture_lost() override {
        if (down_ == kIdAddFolder) invalidate_item(kIdAddFolder);
        down_ = kIdNone;
    }
    bool on_wheel(float notches) override {
        if (max_scroll() <= 0) return false;
        scroll_to(scroll_ - notches * kPlRowH * 2);
        return true;
    }

    bool context_menu(POINT screen, float x, float y) {
        const int i = playlist_at(x, y);
        if (i < 0) return false;
        HMENU m = CreatePopupMenu();
        AppendMenuW(m, MF_STRING, 1, T(L"Rename", L"重命名"));
        AppendMenuW(m, MF_STRING, 2, T(L"Export .m3u8…", L"导出 .m3u8…"));
        AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
        AppendMenuW(m, MF_STRING, 3, T(L"Delete", L"删除"));
        HWND h = window()->hwnd();
        const int cmd = static_cast<int>(
            TrackPopupMenuEx(m, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, screen.x, screen.y, h, nullptr));
        DestroyMenu(m);
        if (cmd == 1) {
            d_->start_rename(i);
        } else if (cmd == 2) {
            app().export_playlist_dialog(h, i);
        } else if (cmd == 3) {
            if (d_->rename_index == i) d_->end_rename(false);
            app().delete_playlist(i);
        }
        return true;
    }

private:
    float content_h() const { return static_cast<float>(names_.size()) * kPlRowH; }
    float max_scroll() const { return std::max(0.0f, content_h() - list_h_); }

    void win_invalidate(const D2D1_RECT_F& r) {
        if (window() && visible) window()->invalidate(r);
    }

    void geometry() {
        scanning_ = app().library().scanning();
        no_folders_ = app().library().folders().empty();
        const float y0 = rect.top + 8;
        hdr1_ = y0;
        lib_top_ = y0 + 26;
        hdr2_ = lib_top_ + 3 * kRowH + 10;
        list_top_ = hdr2_ + 26;
        bottom_h_ = 8 + (scanning_ ? 26.0f : 0.0f) + (no_folders_ ? 44.0f : 0.0f);
        const float avail = std::max(0.0f, rect.bottom - bottom_h_ - list_top_ - kPlRowH - 4);
        list_h_ = std::min(content_h(), avail);
        // Keep whole rows when the list overflows.
        scroll_ = std::clamp(scroll_, 0.0f, max_scroll());
        if (d_->rename && d_->rename_index >= 0) d_->layout_search();   // move the rename box with the row
    }

    D2D1_RECT_F status_rect() const {
        const float t = rect.bottom - bottom_h_ + 4;
        return skin::rect(rect.left + 20, t, rect.right - 12, t + 22);
    }

    D2D1_RECT_F item_rect(int id) const {
        const float l = rect.left + 8, r = rect.right - 8;
        switch (id) {
            case kIdAlbums: return skin::rect(l, lib_top_, r, lib_top_ + kRowH);
            case kIdSongs: return skin::rect(l, lib_top_ + kRowH, r, lib_top_ + 2 * kRowH);
            case kIdHistory: return skin::rect(l, lib_top_ + 2 * kRowH, r, lib_top_ + 3 * kRowH);
            case kIdNew: return skin::rect(l, list_top_ + list_h_, r, list_top_ + list_h_ + kPlRowH);
            case kIdAddFolder: {
                const float b = rect.bottom - 8;
                return skin::rect(rect.left + 12, b - 32, rect.right - 12, b);
            }
            default: break;
        }
        if (id >= 0) {
            const float y = list_top_ + id * kPlRowH - scroll_;
            return skin::rect(l, y, r, y + kPlRowH);
        }
        return skin::rect(0, 0, 0, 0);
    }

    int item_at(float x, float y) const {
        if (!skin::contains(rect, x, y)) return kIdNone;
        if (no_folders_ && skin::contains(item_rect(kIdAddFolder), x, y)) return kIdAddFolder;
        if (x < rect.left + 8 || x >= rect.right - 8) return kIdNone;
        if (skin::contains(item_rect(kIdAlbums), x, y)) return kIdAlbums;
        if (skin::contains(item_rect(kIdSongs), x, y)) return kIdSongs;
        if (skin::contains(item_rect(kIdHistory), x, y)) return kIdHistory;
        if (skin::contains(item_rect(kIdNew), x, y)) return kIdNew;
        if (y >= list_top_ && y < list_top_ + list_h_) {
            const int i = static_cast<int>((y - list_top_ + scroll_) / kPlRowH);
            if (i >= 0 && i < static_cast<int>(names_.size())) return i;
        }
        return kIdNone;
    }

    void invalidate_item(int id) {
        if (id == kIdNone) return;
        D2D1_RECT_F r = item_rect(id);
        if (id >= 0) {   // clamp to the list region
            r.top = std::max(r.top, list_top_);
            r.bottom = std::min(r.bottom, list_top_ + list_h_);
            if (r.bottom <= r.top) return;
        }
        win_invalidate(skin::inflate(r, 1, 1));
    }

    void scroll_to(float s) {
        s = std::clamp(s, 0.0f, max_scroll());
        if (s == scroll_) return;
        scroll_ = s;
        win_invalidate(skin::rect(rect.left, list_top_, rect.right, list_top_ + list_h_));
        if (d_->rename_index >= 0) d_->end_rename(true);
        // Hover follows the content under a stationary cursor.
        POINT pt;
        GetCursorPos(&pt);
        ScreenToClient(window()->hwnd(), &pt);
        const float sc = window()->scale();
        if (hovered) on_mouse_move(pt.x / sc, pt.y / sc);
    }

    int playing_id() const {
        if (app().state() == PlayState::Stopped) return kIdNone;
        const QueueSource& q = app().queue_source();
        switch (q.kind) {
            case QueueSource::Kind::Album: return kIdAlbums;
            case QueueSource::Kind::Songs: return kIdSongs;
            case QueueSource::Kind::Playlist:
                return q.playlist == kHistoryPlaylist ? kIdHistory : (q.playlist >= 0 ? q.playlist : kIdNone);
            default: return kIdNone;
        }
    }

    // Section label: small uppercase secondary text followed by an etched rule.
    void draw_header(skin::Canvas& c, const wchar_t* label, float y) {
        ID2D1RenderTarget* rt = c.rt();
        const skin::Palette& p = skin::palette();
        const D2D1_RECT_F r = skin::rect(rect.left + 18, y, rect.right - 12, y + 26);
        const gfx::TextStyle hdr = gfx::TextStyle(gfx::pt(7.5f)).bold(DWRITE_FONT_WEIGHT_BOLD);
        gfx::draw_text(rt, label, r, hdr, c.solid(p.text2));
        const float tw = gfx::measure_text(label, hdr).width;
        const float ly = std::round((r.top + r.bottom) * 0.5f);
        if (r.left + tw + 8 < r.right) skin::draw_separator(c, P(r.left + tw + 8, ly), P(r.right, ly));
    }

    void draw_item(skin::Canvas& c, int id, const wchar_t* label, const D2D1_RECT_F& clip) {
        const D2D1_RECT_F r = item_rect(id);
        if (!skin::intersects(skin::inflate(r, 1, 1), clip)) return;
        ID2D1RenderTarget* rt = c.rt();
        const skin::Palette& p = skin::palette();
        const bool sel = id == selected_;
        const bool hov = id == hover_;
        const D2D1_RECT_F b = skin::inflate(r, 0, -1);
        if (sel)   // flat selection, square corners
            rt->FillRectangle(b, c.solid(p.sel));
        else if (hov)
            rt->FillRectangle(b, c.solid(p.hover));
        const D2D1_COLOR_F fg = sel ? skin::white(1) : hov ? p.text : (id == kIdNew ? p.text2 : p.text);
        const D2D1_COLOR_F ic = sel ? skin::white(1) : (id == kIdNew ? p.text2 : (hov ? p.text : p.text2));
        const D2D1_RECT_F icon_r = skin::rect(r.left + 10, r.top, r.left + 26, r.bottom);
        switch (id) {
            case kIdAlbums: draw_glyph(c, Glyph::Albums, icon_r, sel ? ic : p.accent, 14); break;
            case kIdSongs: draw_glyph(c, Glyph::Songs, icon_r, sel ? ic : p.accent, 15); break;
            case kIdHistory: draw_glyph(c, Glyph::History, icon_r, sel ? ic : p.accent, 15); break;
            case kIdNew: skin::draw_icon(c, Icon::Plus, icon_r, ic, 13); break;
            default: skin::draw_icon(c, Icon::Playlist, icon_r, ic, 14); break;
        }
        if (id >= 0 && id == d_->rename_index) return;   // the EDIT is on top
        float tr = r.right - 8;
        if (id == playing_) {
            skin::draw_icon(c, Icon::Volume2, skin::rect(r.right - 24, r.top, r.right - 8, r.bottom),
                            sel ? skin::white(1) : p.accent, 13);
            tr -= 18;
        }
        gfx::TextStyle ts(gfx::pt(9.5f));
        if (sel) ts.weight = DWRITE_FONT_WEIGHT_SEMI_BOLD;
        gfx::draw_text(rt, label, skin::rect(r.left + 34, r.top, tr, r.bottom), ts, c.solid(fg));
    }

    void activate(int id) {
        if (id == kIdAlbums) {
            ViewRef v;
            v.kind = ViewKind::Albums;
            app().navigate(v);
        } else if (id == kIdSongs) {
            ViewRef v;
            v.kind = ViewKind::Songs;
            app().navigate(v);
        } else if (id == kIdHistory) {
            ViewRef v;
            v.kind = ViewKind::Playlist;
            v.playlist = kHistoryPlaylist;
            app().navigate(v);
        } else if (id == kIdNew) {
            const int i = app().new_playlist(text::narrow(T(L"New playlist", L"新建歌单")));
            if (i < 0) return;
            reload();
            ViewRef v;
            v.kind = ViewKind::Playlist;
            v.playlist = i;
            app().navigate(v);
            ensure_visible(i);
            d_->start_rename(i);
        } else if (id == kIdAddFolder) {
            app().add_music_folder_dialog(window()->hwnd());
        } else if (id >= 0) {
            ViewRef v;
            v.kind = ViewKind::Playlist;
            v.playlist = id;
            app().navigate(v);
        }
    }

    MainWindow::Impl* d_;
    std::vector<std::wstring> names_;
    float hdr1_ = 0, lib_top_ = 0, hdr2_ = 0, list_top_ = 0, list_h_ = 0, bottom_h_ = 0, scroll_ = 0;
    bool scanning_ = false, no_folders_ = false;
    int hover_ = kIdNone, down_ = kIdNone, selected_ = kIdNone, playing_ = kIdNone;
};

// =====================================================================================
// EDIT subclass: Enter / Esc for the search box and the rename box.
// =====================================================================================

namespace {

constexpr UINT_PTR kSubSearch = 1, kSubRename = 2;

LRESULT CALLBACK edit_proc(HWND h, UINT msg, WPARAM wp, LPARAM lp, UINT_PTR id, DWORD_PTR ref) {
    auto* d = reinterpret_cast<MainWindow::Impl*>(ref);
    HWND parent = GetParent(h);
    switch (msg) {
        case WM_GETDLGCODE: return DLGC_WANTALLKEYS | DefSubclassProc(h, msg, wp, lp);
        case WM_KEYDOWN:
            if (id == kSubSearch) {
                if (wp == VK_ESCAPE) {
                    if (GetWindowTextLengthW(h) > 0) {
                        SetWindowTextW(h, L"");   // EN_CHANGE → debounced search; flush now
                        d->search_changed();
                    } else {
                        SetFocus(parent);
                    }
                    return 0;
                }
                if (wp == VK_RETURN) {
                    d->search_changed();
                    return 0;
                }
                if (wp == VK_DOWN || wp == VK_TAB) {   // continue in the list
                    SetFocus(parent);
                    return 0;
                }
            } else if (id == kSubRename) {
                if (wp == VK_RETURN || wp == VK_ESCAPE) {
                    PostMessageW(parent, kMsgRenameEnd, wp == VK_RETURN ? 1 : 0, 0);
                    return 0;
                }
            }
            break;
        case WM_CHAR:
            if (wp == L'\r' || wp == 27 || wp == L'\t') return 0;   // no beep
            break;
        case WM_KILLFOCUS:
            if (id == kSubRename) PostMessageW(parent, kMsgRenameEnd, 1, 0);
            break;
        case WM_NCDESTROY:
            RemoveWindowSubclass(h, &edit_proc, id);
            break;
        default: break;
    }
    return DefSubclassProc(h, msg, wp, lp);
}

}  // namespace

// =====================================================================================
// Impl methods
// =====================================================================================

void MainWindow::Impl::build() {
    MainWindow& m = *w;

    // Views first (bottom of the z-order).
    views[static_cast<int>(ViewKind::Albums)] = static_cast<View*>(m.add_widget(make_albums_view()));
    views[static_cast<int>(ViewKind::Album)] = static_cast<View*>(m.add_widget(make_tracklist_view(ViewKind::Album)));
    views[static_cast<int>(ViewKind::Songs)] = static_cast<View*>(m.add_widget(make_tracklist_view(ViewKind::Songs)));
    views[static_cast<int>(ViewKind::Playlist)] =
        static_cast<View*>(m.add_widget(make_tracklist_view(ViewKind::Playlist)));
    views[static_cast<int>(ViewKind::NowPlaying)] = static_cast<View*>(m.add_widget(make_nowplaying_view()));
    for (View* v : views)
        if (v) v->set_visible(false);

    sidebar = m.add<Sidebar>(this);
    normal_only.push_back(sidebar);

    // ---- title bar ----
    search_box = m.add<SearchBox>();
    normal_only.push_back(search_box);
    auto cap = [&](Icon icon, int glyph, bool danger) {
        auto* b = m.add<IconButton>(ButtonStyle::Flat, icon);
        b->caption = true;
        b->glyph = glyph;
        b->danger = danger;
        b->icon_size = 14;
        normal_only.push_back(b);
        return b;
    };
    gear = cap(Icon::Gear, -1, false);
    gear->icon_size = 15;
    gear->on_click = [this] {
        POINT pt{w->to_px(gear->rect.left), w->to_px(gear->rect.bottom)};
        ClientToScreen(w->hwnd(), &pt);
        app().show_settings_menu(w->hwnd(), pt);
    };
    mini_btn_tb = cap(Icon::MiniMode, -1, false);
    mini_btn_tb->on_click = [] { app().set_mini_mode(true); };
    min_btn = cap(Icon::Minimize, -1, false);
    min_btn->on_click = [this] { ShowWindow(w->hwnd(), SW_MINIMIZE); };
    max_btn = cap(Icon::None, static_cast<int>(Glyph::Maximize), false);
    max_btn->icon_size = 13;
    max_btn->on_click = [this] { w->toggle_maximize(); };
    m.set_maximize_widget(max_btn);
    close_btn = cap(Icon::Close, -1, true);
    close_btn->on_click = [] { app().on_main_close(); };

    // ---- play bar (shared with mini mode: cover, title, artist, transport) ----
    cover = m.add<CoverWidget>();
    cover->on_click = [] {
        ViewRef v;
        v.kind = ViewKind::NowPlaying;
        if (app().view().kind != ViewKind::NowPlaying) app().navigate(v);
    };
    title = m.add<Marquee>(gfx::TextStyle(gfx::pt(10)).bold(DWRITE_FONT_WEIGHT_SEMI_BOLD));
    artist = m.add<Marquee>(gfx::TextStyle(gfx::pt(9)));
    artist->role = skin::Role::Text2;

    prev = m.add<IconButton>(ButtonStyle::Round, Icon::Prev);
    prev->on_click = [] { app().prev(); };
    play = m.add<IconButton>(ButtonStyle::RoundLarge, Icon::Play);
    play->on_click = [] { app().play_pause(); };
    next = m.add<IconButton>(ButtonStyle::Round, Icon::Next);
    next->on_click = [] { app().next(); };

    seek = m.add<SeekBar>();
    seek->format_tooltip = [](float p) { return W(text::format_time(p * app().duration())); };
    seek->on_preview = [this](float p) {
        previewing = true;
        const std::wstring e = W(text::format_time(p * app().duration()));
        if (e != elapsed) {
            elapsed = e;
            w->invalidate(lcd);
        }
    };
    seek->on_seek = [this](float p) {
        previewing = false;
        app().seek(p * app().duration());
        update_time(true);
    };
    normal_only.push_back(seek);

    mute = m.add<IconButton>(ButtonStyle::Flat, Icon::Volume2);
    mute->icon_size = 16;
    mute->on_click = [] { app().set_muted(!app().muted()); };
    volume = m.add<Slider>(false);
    volume->default_value = 0.8f;
    volume->step = 0.05f;
    volume->on_change = [](float v, bool) {
        if (app().muted() && v > 0) app().set_muted(false);
        app().set_volume(v);
    };
    mode = m.add<IconButton>(ButtonStyle::Flat, Icon::RepeatAll);
    mode->icon_size = 16;
    mode->on_click = [] {
        PlayMode n = PlayMode::Sequential;
        switch (app().play_mode()) {
            case PlayMode::Sequential: n = PlayMode::RepeatAll; break;
            case PlayMode::RepeatAll: n = PlayMode::RepeatOne; break;
            case PlayMode::RepeatOne: n = PlayMode::Shuffle; break;
            case PlayMode::Shuffle: n = PlayMode::Sequential; break;
        }
        app().set_play_mode(n);
    };
    np = m.add<IconButton>(ButtonStyle::Flat, Icon::None);
    np->glyph = static_cast<int>(Glyph::NowPlaying);
    np->icon_size = 16;
    np->on_click = [] {
        if (app().view().kind == ViewKind::NowPlaying) {
            if (app().can_go_back()) {
                app().go_back();
            } else {
                ViewRef v;
                v.kind = ViewKind::Albums;
                app().navigate(v);
            }
        } else {
            ViewRef v;
            v.kind = ViewKind::NowPlaying;
            app().navigate(v);
        }
    };
    mini_btn = m.add<IconButton>(ButtonStyle::Flat, Icon::MiniMode);
    mini_btn->icon_size = 16;
    mini_btn->on_click = [] { app().set_mini_mode(true); };
    for (Widget* x : {static_cast<Widget*>(mute), static_cast<Widget*>(volume), static_cast<Widget*>(mode),
                      static_cast<Widget*>(np), static_cast<Widget*>(mini_btn)})
        normal_only.push_back(x);

    // ---- mini only ----
    pin = m.add<IconButton>(ButtonStyle::Flat, Icon::None);
    pin->glyph = static_cast<int>(Glyph::Pin);
    pin->icon_size = 14;
    pin->on_click = [] { app().set_pinned(!app().pinned()); };
    restore = m.add<IconButton>(ButtonStyle::Flat, Icon::None);
    restore->glyph = static_cast<int>(Glyph::Expand);
    restore->icon_size = 14;
    restore->on_click = [] { app().set_mini_mode(false); };
    mini_only = {pin, restore};
    for (Widget* x : mini_only) x->visible = false;
}

void MainWindow::Impl::refresh_texts() {
    gear->set_tooltip(T(L"Settings", L"设置"));
    mini_btn_tb->set_tooltip(T(L"Mini mode", L"迷你模式"));
    mini_btn->set_tooltip(T(L"Mini mode", L"迷你模式"));
    min_btn->set_tooltip(T(L"Minimize", L"最小化"));
    max_btn->set_tooltip(w->maximized() ? T(L"Restore Down", L"向下还原") : T(L"Maximize", L"最大化"));
    close_btn->set_tooltip(T(L"Close", L"关闭"));
    prev->set_tooltip(T(L"Previous", L"上一首"));
    next->set_tooltip(T(L"Next", L"下一首"));
    np->set_tooltip(T(L"Now Playing", L"正在播放"));
    restore->set_tooltip(T(L"Exit mini mode", L"退出迷你模式"));
    pin->set_tooltip(T(L"Always on top", L"总在最前"));
    if (search) SendMessageW(search, EM_SETCUEBANNER, FALSE, reinterpret_cast<LPARAM>(T(L"Search", L"搜索")));
    update_track();
    update_state();
    update_volume();
    update_mode();
}

void MainWindow::Impl::update_track() {
    const TrackInfo* t = app().now_playing();
    std::wstring ttl, art;
    if (t) {
        ttl = W(t->title.empty() ? t->display_name() : t->title);
        art = W(t->artist.empty() ? t->album_artist : t->artist);
        std::wstring caption = ttl;
        if (!art.empty()) caption += L" - " + art;
        caption += L" - WinPlayer";
        w->set_title(caption.c_str());
    } else {
        ttl = L"WinPlayer";
        art = T(L"Not playing", L"未在播放");
        w->set_title(L"WinPlayer");
    }
    title->set_text(ttl);
    artist->set_text(art);
    cover->set_tooltip(t ? std::wstring(T(L"Now Playing", L"正在播放")) : std::wstring());
    cover->invalidate();
    seek->set_enabled(t && app().duration() > 0);
}

void MainWindow::Impl::update_state() {
    const bool playing = app().state() == PlayState::Playing;
    play->set_icon(playing ? Icon::Pause : Icon::Play);
    play->set_tooltip(playing ? T(L"Pause", L"暂停") : T(L"Play", L"播放"));
    title->set_active(playing);
    artist->set_active(playing);
    w->invalidate(lcd);   // state glyph
    sidebar->playing_changed();
    update_animation();
}

void MainWindow::Impl::update_volume() {
    const float v = app().volume();
    const bool muted = app().muted();
    volume->set_value(v);
    Icon i = Icon::Volume3;
    if (muted)
        i = Icon::Mute;
    else if (v < 0.01f)
        i = Icon::Volume0;
    else if (v < 0.34f)
        i = Icon::Volume1;
    else if (v < 0.67f)
        i = Icon::Volume2;
    mute->set_icon(i);
    mute->set_tooltip(muted ? T(L"Unmute", L"取消静音") : T(L"Mute", L"静音"));
    wchar_t buf[48];
    std::swprintf(buf, 48, L"%ls %d%%", T(L"Volume", L"音量"), static_cast<int>(std::lround(v * 100)));
    volume->set_tooltip(buf);
}

void MainWindow::Impl::update_mode() {
    switch (app().play_mode()) {
        case PlayMode::Sequential:
            mode->set_icon(Icon::Sequential);
            mode->set_tooltip(T(L"Sequential", L"顺序播放"));
            break;
        case PlayMode::RepeatAll:
            mode->set_icon(Icon::RepeatAll);
            mode->set_tooltip(T(L"Repeat all", L"列表循环"));
            break;
        case PlayMode::RepeatOne:
            mode->set_icon(Icon::RepeatOne);
            mode->set_tooltip(T(L"Repeat one", L"单曲循环"));
            break;
        case PlayMode::Shuffle:
            mode->set_icon(Icon::Shuffle);
            mode->set_tooltip(T(L"Shuffle", L"随机播放"));
            break;
    }
}

void MainWindow::Impl::update_time(bool force) {
    if (seek->dragging()) return;
    const double dur = app().now_playing() ? app().duration() : 0;
    const double pos = app().now_playing() ? app().position() : 0;
    const long long s = pos > 0 ? static_cast<long long>(pos) : 0;
    const long long d = dur > 0 ? static_cast<long long>(dur) : 0;
    if (force || previewing || s != shown_sec) {
        previewing = false;
        shown_sec = s;
        elapsed = W(text::format_time(pos));
        w->invalidate(lcd);
        seek->set_value(dur > 0 ? static_cast<float>(std::clamp(pos / dur, 0.0, 1.0)) : 0.0f);
    }
    if (force || d != shown_total) {
        shown_total = d;
        total = W(text::format_time(dur));
        w->invalidate(lcd);
        seek->set_enabled(app().now_playing() && dur > 0);
    }
}

// Retro LCD: state glyph, elapsed time in 7-segment digits, total small.
void MainWindow::Impl::paint_lcd(skin::Canvas& c) {
    const skin::Palette& p = skin::palette();
    skin::draw_lcd(c, lcd);
    const bool on = seek->enabled;
    const D2D1_COLOR_F lit = on ? p.lcd_lit : skin::alpha(p.lcd_lit, 0.40f);
    const float cy = (lcd.top + lcd.bottom) * 0.5f;
    // Status indicator like a CD player: playing ▶, paused ‖, stopped ■.
    Icon st = Icon::Stop;
    if (app().now_playing() && app().state() != PlayState::Stopped)
        st = app().state() == PlayState::Playing ? Icon::Play : Icon::Pause;
    skin::draw_icon(c, st, skin::rect(lcd.left + 6, cy - 4, lcd.left + 14, cy + 4), lit, 8);
    const float dh = std::round(skin::height(lcd) - 8);   // big digits
    const float sh = 9;                                     // small digits
    const float bottom = lcd.top + 4 + dh;
    // Pad m:ss to the "88:88" cell so unlit ghost digits fill the display.
    const auto pad = [](const std::wstring& t) { return t.size() < 5 ? std::wstring(5 - t.size(), L' ') + t : t; };
    const D2D1_RECT_F big = skin::rect(lcd.left + 18, lcd.top + 4, lcd.left + 18 + 42, bottom);
    skin::draw_7seg(c, big, pad(elapsed), lit, p.lcd_unlit, 2);
    const D2D1_RECT_F small = skin::rect(lcd.right - 6 - 28, bottom - sh, lcd.right - 6, bottom);
    skin::draw_7seg(c, small, pad(total), skin::alpha(lit, lit.a * 0.75f), skin::alpha(p.lcd_unlit, 0.7f), 2);
}

void MainWindow::Impl::update_animation() {
    // The seek bar / time only exist in the full window; marquees and views
    // ask for ticks on their own.
    if (app().animating() && !w->mini_)
        w->start_animation();
    else
        w->stop_animation();
}

void MainWindow::Impl::on_event(AppEvent e) {
    switch (e) {
        case AppEvent::TrackChanged:
            update_track();
            update_time(true);
            sidebar->playing_changed();
            break;
        case AppEvent::PlayStateChanged:
            update_state();
            update_time(true);
            break;
        case AppEvent::VolumeChanged: update_volume(); break;
        case AppEvent::PlayModeChanged: update_mode(); break;
        case AppEvent::CoverReady: cover->invalidate(); break;
        case AppEvent::MiniModeChanged:
            w->set_mini(app().mini_mode());
            pin->set_checked(app().pinned());
            if (w->mini_) w->set_topmost(app().pinned());
            break;
        case AppEvent::ScanProgress:
        case AppEvent::LibraryChanged: sidebar->status_changed(); break;
        case AppEvent::PlaylistsChanged:
            if (rename_index >= app().playlist_count()) end_rename(false);
            sidebar->reload();
            sidebar->playing_changed();
            break;
        case AppEvent::QueueChanged: sidebar->playing_changed(); break;
        case AppEvent::ViewChanged:
            if (!(app().view() == last_ref)) w->navigate_to(app().view());
            break;
        case AppEvent::SearchChanged:
            if (search && W(app().search()) != sent_search) w->set_search_text(W(app().search()));
            break;
        case AppEvent::SettingsChanged:
            refresh_texts();
            sidebar->reload();
            sidebar->status_changed();
            w->invalidate();
            break;
        default: break;
    }
    for (View* v : views)
        if (v) v->app_event(e);
}

void MainWindow::Impl::create_fonts(UINT dpi) {
    if (font && dpi == font_dpi) return;
    HFONT old = font;
    font = CreateFontW(-MulDiv(9, static_cast<int>(dpi), 72), 0, 0, 0, FW_NORMAL, FALSE, FALSE, FALSE, DEFAULT_CHARSET,
                       OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, DEFAULT_PITCH | FF_DONTCARE,
                       gfx::ui_font());
    font_dpi = dpi;
    font_h = MulDiv(16, static_cast<int>(dpi), 96);
    if (HDC dc = GetDC(w->hwnd())) {
        HGDIOBJ o = SelectObject(dc, font);
        TEXTMETRICW tm{};
        if (GetTextMetricsW(dc, &tm)) font_h = tm.tmHeight;
        SelectObject(dc, o);
        ReleaseDC(w->hwnd(), dc);
    }
    if (search) SendMessageW(search, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
    if (rename) SendMessageW(rename, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
    if (old) DeleteObject(old);
}

// Positions both native EDITs (search, rename) from DIP rects.
void MainWindow::Impl::layout_search() {
    const auto place = [&](HWND h, const D2D1_RECT_F& r) {
        const int l = w->to_px(r.left), rr = w->to_px(r.right);
        const int cy = w->to_px((r.top + r.bottom) * 0.5f);
        const int hh = font_h + 2;
        SetWindowPos(h, nullptr, l, cy - hh / 2, std::max(1, rr - l), hh, SWP_NOZORDER | SWP_NOACTIVATE);
    };
    if (search) {
        const D2D1_RECT_F& b = search_box->rect;
        place(search, skin::rect(b.left + 30, b.top + 2, b.right - 12, b.bottom - 2));
    }
    if (rename && rename_index >= 0) {
        if (sidebar->row_visible(rename_index))
            place(rename, sidebar->name_rect(rename_index));
        else
            end_rename(true);
    }
}

void MainWindow::Impl::start_rename(int index) {
    if (index < 0 || index >= app().playlist_count() || w->mini_) return;
    if (rename) end_rename(true);
    sidebar->ensure_visible(index);
    rename_index = index;
    rename = CreateWindowExW(0, L"EDIT", W(app().playlist(index).name).c_str(),
                             WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL, 0, 0, 10, 10, w->hwnd(), nullptr,
                             GetModuleHandleW(nullptr), nullptr);
    if (!rename) {
        rename_index = -1;
        return;
    }
    SendMessageW(rename, WM_SETFONT, reinterpret_cast<WPARAM>(font), FALSE);
    SendMessageW(rename, EM_SETMARGINS, EC_LEFTMARGIN | EC_RIGHTMARGIN, MAKELPARAM(3, 3));
    SetWindowSubclass(rename, &edit_proc, kSubRename, reinterpret_cast<DWORD_PTR>(this));
    layout_search();
    SetFocus(rename);
    SendMessageW(rename, EM_SETSEL, 0, -1);
    sidebar->invalidate();
}

void MainWindow::Impl::end_rename(bool commit) {
    if (!rename) return;
    HWND h = rename;
    const int i = rename_index;
    rename = nullptr;
    rename_index = -1;
    std::wstring txt;
    if (commit) {
        txt.resize(static_cast<size_t>(GetWindowTextLengthW(h)) + 1);
        txt.resize(static_cast<size_t>(GetWindowTextW(h, txt.data(), static_cast<int>(txt.size()))));
    }
    const bool had_focus = GetFocus() == h;
    DestroyWindow(h);
    if (had_focus) SetFocus(w->hwnd());
    sidebar->invalidate();
    if (commit && i >= 0 && i < app().playlist_count()) {
        const std::string name = text::trim(text::narrow(txt));
        if (!name.empty() && name != app().playlist(i).name) app().rename_playlist(i, name);
    }
}

void MainWindow::Impl::search_changed() {
    KillTimer(w->hwnd(), kTimerSearch);
    if (!search) return;
    std::wstring txt(static_cast<size_t>(GetWindowTextLengthW(search)) + 1, L'\0');
    txt.resize(static_cast<size_t>(GetWindowTextW(search, txt.data(), static_cast<int>(txt.size()))));
    if (txt == sent_search) return;
    sent_search = txt;
    app().set_search(text::narrow(txt));
}

void MainWindow::Impl::drop(HDROP h) {
    std::vector<std::string> paths;
    const UINT n = DragQueryFileW(h, 0xFFFFFFFF, nullptr, 0);
    for (UINT i = 0; i < n; ++i) {
        const UINT len = DragQueryFileW(h, i, nullptr, 0);
        std::wstring p(len + 1, L'\0');
        DragQueryFileW(h, i, p.data(), len + 1);
        p.resize(len);
        paths.push_back(text::narrow(p));
    }
    POINT pt{0, 0};
    DragQueryPoint(h, &pt);
    DragFinish(h);
    if (paths.empty()) return;
    const float x = w->to_dips(pt.x), y = w->to_dips(pt.y);
    if (!w->mini_) {
        const int pl = sidebar->playlist_at(x, y);
        if (pl >= 0) {
            // Keep library tags where we have them.
            const Library& lib = app().library();
            std::vector<TrackInfo> tracks;
            for (const PlaylistEntry& e : expand_paths(paths)) {
                const int k = lib.find_track(e.path, e.cue ? e.start : 0);
                if (k >= 0) {
                    tracks.push_back(lib.tracks()[static_cast<size_t>(k)]);
                    continue;
                }
                TrackInfo t;
                t.path = e.path;
                t.title = e.title;
                t.artist = e.artist;
                t.album = e.album;
                t.duration = e.duration > 0 ? e.duration : 0;
                t.track_no = e.track_no;
                t.cue = e.cue;
                t.start = e.start;
                t.end = e.end;
                tracks.push_back(std::move(t));
            }
            if (!tracks.empty()) app().add_to_playlist(pl, tracks);
            return;
        }
        if (w->active_ && w->active_->visible && skin::contains(w->active_->rect, x, y) &&
            w->active_->drop_files(paths, x, y))
            return;
    }
    app().open_paths(paths);
}

// =====================================================================================
// MainWindow
// =====================================================================================

MainWindow::MainWindow() : d_(std::make_unique<Impl>()) { d_->w = this; }

MainWindow::~MainWindow() {
    if (d_->token) app().unsubscribe(d_->token);
    if (hwnd()) KillTimer(hwnd(), kTimerSearch);
    destroy();
    if (d_->font) DeleteObject(d_->font);
    if (d_->search_brush) DeleteObject(d_->search_brush);
    if (d_->rename_brush) DeleteObject(d_->rename_brush);
    for (auto& g : g_glyphs) g = GlyphGeo{};
}

bool MainWindow::create() {
    Settings& st = app().settings();
    Impl& d = *d_;
    d.nw = std::max(kMinW, static_cast<float>(st.get_double("window.main.w", kDefW)));
    d.nh = std::max(kMinH, static_cast<float>(st.get_double("window.main.h", kDefH)));
    d.normal_max = st.get_bool("window.main.max", false);
    RECT r{static_cast<LONG>(CW_USEDEFAULT), 0, static_cast<LONG>(d.nw), static_cast<LONG>(d.nh)};
    if (st.has("window.main.x") && st.has("window.main.y")) {
        const int x = st.get_int("window.main.x"), y = st.get_int("window.main.y");
        // Only if the title bar lands on a monitor.
        if (MonitorFromPoint(POINT{x + 60, y + 10}, MONITOR_DEFAULTTONULL)) {
            r = RECT{x, y, x + static_cast<LONG>(d.nw), y + static_cast<LONG>(d.nh)};
            d.nx = x;
            d.ny = y;
            d.have_normal = true;
        }
    }
    if (st.has("window.mini.x") && st.has("window.mini.y")) {
        d.mx = st.get_int("window.mini.x");
        d.my = st.get_int("window.mini.y");
        d.have_mini = true;
    }

    set_min_size(kMinW, kMinH);
    set_maximizable(true);
    if (!SkinWindow::create(L"WinPlayer", r, nullptr, true, false)) return false;
    DragAcceptFiles(hwnd(), TRUE);

    d.search_brush = CreateSolidBrush(kSearchBg);
    d.rename_brush = CreateSolidBrush(kRenameBg);
    d.create_fonts(dpi());
    d.build();
    d.search = CreateWindowExW(0, L"EDIT", L"", WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL, 0, 0, 10, 10, hwnd(), nullptr,
                               GetModuleHandleW(nullptr), nullptr);
    if (d.search) {
        SendMessageW(d.search, WM_SETFONT, reinterpret_cast<WPARAM>(d.font), FALSE);
        SendMessageW(d.search, EM_SETMARGINS, EC_LEFTMARGIN | EC_RIGHTMARGIN, MAKELPARAM(0, 0));
        SendMessageW(d.search, EM_SETLIMITTEXT, 200, 0);
        SetWindowSubclass(d.search, &edit_proc, kSubSearch, reinterpret_cast<DWORD_PTR>(&d));
        d.search_box->edit = d.search;
    }
    d.sidebar->reload();
    d.refresh_texts();
    d.update_time(true);
    d.token = app().subscribe([this](AppEvent e) { d_->on_event(e); });
    layout(client_size().width, client_size().height);
    navigate_to(app().view());
    return true;
}

void MainWindow::show_initial(int show_cmd) {
    if (!hwnd()) return;
    if (show_cmd == SW_SHOWMINIMIZED || show_cmd == SW_MINIMIZE || show_cmd == SW_SHOWMINNOACTIVE)
        ShowWindow(hwnd(), show_cmd);
    else
        ShowWindow(hwnd(), (d_->normal_max && !mini_) ? SW_SHOWMAXIMIZED : SW_SHOWNORMAL);
    update_animation();
}

namespace {
// Normal (restored) window rect in screen coordinates, also while maximised.
RECT normal_rect(HWND h) {
    WINDOWPLACEMENT wpl{};
    wpl.length = sizeof(wpl);
    RECT r{0, 0, 0, 0};
    if (!IsZoomed(h) && !IsIconic(h)) {
        GetWindowRect(h, &r);
        return r;
    }
    GetWindowPlacement(h, &wpl);
    r = wpl.rcNormalPosition;   // workspace coordinates
    MONITORINFO mi{};
    mi.cbSize = sizeof(mi);
    if (GetMonitorInfoW(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST), &mi))
        OffsetRect(&r, mi.rcWork.left - mi.rcMonitor.left, mi.rcWork.top - mi.rcMonitor.top);
    return r;
}
}  // namespace

void MainWindow::save_placement() {
    if (!hwnd()) return;
    Impl& d = *d_;
    if (mini_) {
        const RECT r = window_rect();
        d.mx = r.left;
        d.my = r.top;
        d.have_mini = true;
    } else {
        const RECT r = normal_rect(hwnd());
        d.nx = r.left;
        d.ny = r.top;
        d.nw = to_dips(r.right - r.left);
        d.nh = to_dips(r.bottom - r.top);
        WINDOWPLACEMENT wpl{};
        wpl.length = sizeof(wpl);
        GetWindowPlacement(hwnd(), &wpl);
        d.normal_max = maximized() || (IsIconic(hwnd()) && (wpl.flags & WPF_RESTORETOMAXIMIZED));
        d.have_normal = true;
    }
    Settings& st = app().settings();
    if (d.have_normal) {
        st.set_int("window.main.x", d.nx);
        st.set_int("window.main.y", d.ny);
        st.set_double("window.main.w", std::round(d.nw));
        st.set_double("window.main.h", std::round(d.nh));
        st.set_bool("window.main.max", d.normal_max);
    }
    if (d.have_mini) {
        st.set_int("window.mini.x", d.mx);
        st.set_int("window.mini.y", d.my);
    }
}

View* MainWindow::view(ViewKind kind) const {
    const int k = static_cast<int>(kind);
    return (k >= 0 && k < 5) ? d_->views[k] : nullptr;
}

void MainWindow::navigate_to(const ViewRef& ref) {
    Impl& d = *d_;
    View* v = view(ref.kind);
    d.last_ref = ref;
    if (ref.kind != ViewKind::NowPlaying) d.last_library_ref = ref;
    if (v != active_) {
        if (active_) {
            active_->deactivate();
            active_->set_visible(false);
        }
        active_ = v;
    }
    if (active_) {
        if (!mini_) active_->set_visible(true);
        active_->activate(ref);
        active_->invalidate();
    }
    // Sidebar highlight follows the library location (Now Playing keeps it).
    const ViewRef& s = d.last_library_ref;
    int id = kIdNone;
    if (s.kind == ViewKind::Albums || s.kind == ViewKind::Album) id = kIdAlbums;
    if (s.kind == ViewKind::Songs) id = kIdSongs;
    if (s.kind == ViewKind::Playlist) id = s.playlist == kHistoryPlaylist ? kIdHistory : s.playlist;
    d.sidebar->set_selected(id);
    d.np->set_checked(ref.kind == ViewKind::NowPlaying);
}

void MainWindow::focus_search() {
    if (mini_) app().set_mini_mode(false);
    if (d_->search) {
        SetFocus(d_->search);
        SendMessageW(d_->search, EM_SETSEL, 0, -1);
    }
}

void MainWindow::set_search_text(const std::wstring& text) {
    Impl& d = *d_;
    if (!d.search) return;
    KillTimer(hwnd(), kTimerSearch);
    d.suppress_change = true;
    SetWindowTextW(d.search, text.c_str());
    d.suppress_change = false;
    d.sent_search = text;
}

void MainWindow::set_mini(bool on) {
    if (on == mini_ || !hwnd()) return;
    Impl& d = *d_;
    if (on) {
        d.end_rename(true);
        const RECT r = normal_rect(hwnd());
        d.nx = r.left;
        d.ny = r.top;
        d.nw = to_dips(r.right - r.left);
        d.nh = to_dips(r.bottom - r.top);
        d.normal_max = maximized();
        d.have_normal = true;
        int x = r.left, y = r.top;
        if (d.have_mini && MonitorFromPoint(POINT{d.mx + 40, d.my + 20}, MONITOR_DEFAULTTONULL)) {
            x = d.mx;
            y = d.my;
        }
        if (IsZoomed(hwnd())) ShowWindow(hwnd(), SW_RESTORE);
        mini_ = true;
        if (GetFocus() == d.search) SetFocus(hwnd());
        if (d.search) ShowWindow(d.search, SW_HIDE);
        for (Widget* x2 : d.normal_only) x2->set_visible(false);
        for (Widget* x2 : d.mini_only) x2->set_visible(true);
        if (active_) active_->set_visible(false);
        set_maximizable(false);
        set_resizable(false);
        set_min_size(kMiniW, kMiniH);
        d.title->set_style(gfx::TextStyle(gfx::pt(9.5f)).bold(DWRITE_FONT_WEIGHT_SEMI_BOLD));
        d.artist->set_style(gfx::TextStyle(gfx::pt(8.5f)));
        d.cover->clickable = false;
        set_size(kMiniW, kMiniH);
        move_to(x, y);
        set_topmost(app().pinned());
        d.pin->set_checked(app().pinned());
    } else {
        const RECT r = window_rect();
        d.mx = r.left;
        d.my = r.top;
        d.have_mini = true;
        mini_ = false;
        set_topmost(false);
        set_min_size(kMinW, kMinH);
        set_resizable(true);
        set_maximizable(true);
        for (Widget* x2 : d.mini_only) x2->set_visible(false);
        for (Widget* x2 : d.normal_only) x2->set_visible(true);
        if (active_) active_->set_visible(true);
        d.title->set_style(gfx::TextStyle(gfx::pt(10)).bold(DWRITE_FONT_WEIGHT_SEMI_BOLD));
        d.artist->set_style(gfx::TextStyle(gfx::pt(9)));
        d.cover->clickable = true;
        set_size(d.nw, d.nh);
        if (d.have_normal) move_to(d.nx, d.ny);
        if (d.search) ShowWindow(d.search, SW_SHOW);
        if (d.normal_max) ShowWindow(hwnd(), SW_MAXIMIZE);
        d.update_time(true);
    }
    layout(client_size().width, client_size().height);
    d.update_animation();
    invalidate();
}

// ---- layout ----------------------------------------------------------------------------

void MainWindow::layout(float w, float h) {
    Impl& d = *d_;
    if (!d.cover) return;   // not built yet
    if (mini_) {
        d.cover->set_rect(8, 8, 48, 48);
        d.title->set_rect(skin::rect(66, 12, 192, 32));
        d.artist->set_rect(skin::rect(66, 33, 192, 51));
        d.prev->set_rect(198, 20, 28, 24);
        d.play->set_rect(229, 18, 38, 28);
        d.next->set_rect(270, 20, 28, 24);
        d.pin->set_rect(w - 56, 20, 24, 24);
        d.restore->set_rect(w - 30, 20, 24, 24);
        return;
    }

    // Title bar: buttons flush right, search centred.
    float x = w;
    for (IconButton* b : {d.close_btn, d.max_btn, d.min_btn}) {
        x -= kCapBtnW;
        b->set_rect(x, 0, kCapBtnW, kTitleH);
    }
    x -= 9;   // separator
    for (IconButton* b : {d.mini_btn_tb, d.gear}) {
        x -= kCapBtnW;
        b->set_rect(x, 0, kCapBtnW, kTitleH);
    }
    d.max_btn->glyph = maximized() ? -1 : static_cast<int>(Glyph::Maximize);
    d.max_btn->icon = maximized() ? Icon::Restore : Icon::None;
    d.max_btn->set_tooltip(maximized() ? T(L"Restore Down", L"向下还原") : T(L"Maximize", L"最大化"));
    d.max_btn->invalidate();
    {
        const float right_limit = x - 16, left_limit = 150;
        float sw = std::clamp(w * 0.34f, 220.0f, 380.0f);
        float sx = (w - sw) * 0.5f;
        if (sx + sw > right_limit) sx = right_limit - sw;
        if (sx < left_limit) sx = left_limit;
        sw = std::max(120.0f, std::min(sw, right_limit - sx));
        d.search_box->set_rect(sx, 5, sw, kTitleH - 10);
    }

    // Sidebar + content.
    const float body_b = h - kBarH;
    d.sidebar->set_rect_and_layout(skin::rect(0, kTitleH, kSideW, body_b));
    for (View* v : d.views)
        if (v) v->set_rect(skin::rect(kSideW, kTitleH, w, body_b));

    // Play bar.
    const float t = body_b;
    d.cover->set_rect(12, t + 10, 56, 56);
    const float right_w = 12 + 28 + 4 + 28 + 12 + 28 + 8 + 90 + 2 + 28;
    const float cx = w * 0.5f;
    const float left_min = 80 + 110;
    float cw = std::clamp(w * 0.42f, 240.0f, 560.0f);
    cw = std::min(cw, 2 * std::min(cx - left_min, (w - right_w - 12) - cx));
    const float cl = cx - cw * 0.5f, cr = cx + cw * 0.5f;
    // Rectangular transport (play 46×30, prev/next 34×26), LCD + seek below.
    const float pcx = std::round(cx);
    d.play->set_rect(pcx - 23, t + 8, 46, 30);
    d.prev->set_rect(pcx - 23 - 4 - 34, t + 10, 34, 26);
    d.next->set_rect(pcx + 23 + 4, t + 10, 34, 26);
    d.lcd = skin::rect(std::round(cl), t + 46, std::round(cl) + kLcdW, t + 46 + kLcdH);
    d.seek->set_rect(skin::rect(d.lcd.right + 8, t + 51, std::round(cr), t + 63));
    const float text_r = std::max(80.0f + 40, d.prev->rect.left - 24);
    d.title->set_rect(skin::rect(80, t + 17, text_r, t + 38));
    d.artist->set_rect(skin::rect(80, t + 39, text_r, t + 58));

    const float my = t + 38;   // right cluster centre line
    float rx = w - 12;
    rx -= 28;
    d.mini_btn->set_rect(rx, my - 14, 28, 28);
    rx -= 4 + 28;
    d.np->set_rect(rx, my - 14, 28, 28);
    rx -= 12 + 28;
    d.mode->set_rect(rx, my - 14, 28, 28);
    rx -= 8 + 90;
    d.volume->set_rect(skin::rect(rx, my - 7, rx + 90, my + 7));
    rx -= 2 + 28;
    d.mute->set_rect(rx, my - 14, 28, 28);

    d.layout_search();
}

// ---- painting ------------------------------------------------------------------------------

void MainWindow::paint(ID2D1RenderTarget* rt) {
    Impl& d = *d_;
    d.last_rt = rt;
    skin::Canvas& c = canvas();
    const skin::Palette& p = skin::palette();
    const D2D1_RECT_F& clip = paint_clip();
    const float W_ = client_size().width, H = client_size().height;

    if (mini_) {   // the strip is a play bar on its own
        const D2D1_RECT_F all = skin::snap_rect(c, skin::rect(0, 0, W_, H));
        rt->FillRectangle(all, c.solid(p.bar_bg));
        skin::draw_bevel(c, skin::inflate(all, -1, -1), true, active() ? 0.75f : 0.5f);
        skin::draw_frame(c, all, p.border);
        paint_widgets(rt);
        return;
    }

    // Title bar: flat, 1-px dark bottom border.
    const D2D1_RECT_F tb = skin::rect(0, 0, W_, kTitleH);
    if (skin::intersects(tb, clip)) {
        rt->FillRectangle(tb, c.solid(p.title_bg));
        rt->FillRectangle(skin::snap_rect(c, skin::rect(0, kTitleH - 1, W_, kTitleH)), c.solid(p.divider));
        // App glyph: square accent tile with a note.
        const D2D1_RECT_F g = skin::rect(12, 8, 32, 28);
        rt->FillRectangle(g, c.solid(active() ? p.accent_deep : skin::mix(p.accent_deep, p.title_bg, 0.45f)));
        skin::draw_bevel(c, skin::inflate(g, -1, -1), true, 2.0f);
        skin::draw_frame(c, g, skin::black(0.55f));
        draw_glyph(c, Glyph::Note, skin::rect(14, 10, 30, 26), skin::white(1), 13);
        gfx::draw_text(rt, L"WinPlayer", skin::rect(40, 0, 150, kTitleH),
                       gfx::TextStyle(gfx::pt(10)).bold(DWRITE_FONT_WEIGHT_SEMI_BOLD),
                       c.solid(active() ? p.text : p.text2));
        // Divider between the app buttons and the window buttons.
        const float sx = d.min_btn->rect.left - 5;
        skin::draw_separator(c, P(sx, 10), P(sx, kTitleH - 10));
    }

    // Content background (views paint over it).
    const D2D1_RECT_F content = skin::rect(kSideW, kTitleH, W_, H - kBarH);
    if (skin::intersects(content, clip) && !(active_ && active_->visible))
        rt->FillRectangle(content, c.solid(p.content_bg));

    // Play bar: flat, dark top border + 1-px highlight.
    const float t = H - kBarH;
    const D2D1_RECT_F bar = skin::rect(0, t, W_, H);
    if (skin::intersects(bar, clip)) {
        rt->FillRectangle(bar, c.solid(p.bar_bg));
        rt->FillRectangle(skin::snap_rect(c, skin::rect(0, t, W_, t + 1)), c.solid(p.divider));
        rt->FillRectangle(skin::snap_rect(c, skin::rect(0, t + 1, W_, t + 2)), c.solid(skin::white(0.06f)));
        if (skin::intersects(d.lcd, clip)) d.paint_lcd(c);
        // Divider before Now Playing / mini.
        const float sx = d.np->rect.left - 7;
        skin::draw_separator(c, P(sx, t + 27), P(sx, t + 49));
    }

    paint_widgets(rt);

    // Rename box frame (the EDIT sits inside).
    if (d.rename && d.rename_index >= 0) {
        const D2D1_RECT_F r = skin::inflate(d.sidebar->name_rect(d.rename_index), 2, 1);
        rt->FillRectangle(skin::snap_rect(c, r), c.solid(kRenameFill));
        skin::draw_frame(c, r, p.accent);
    }

    // Outer border (square window).
    skin::draw_frame(c, skin::rect(0, 0, W_, H), p.border);
}

void MainWindow::on_tick(float) { d_->update_time(false); }

void MainWindow::on_device_lost() {
    if (d_->last_rt) app().covers().release_target(d_->last_rt);
    d_->last_rt = nullptr;
    if (d_->cover) d_->cover->reset_device();
}

LRESULT MainWindow::hit_test(float x, float y) const {
    if (mini_ || y < kTitleH) return SkinWindow::hit_test(x, y);
    return HTCLIENT;
}

// ---- input --------------------------------------------------------------------------------

bool MainWindow::on_key(UINT vk, bool down, bool repeat) {
    const bool ctrl = GetKeyState(VK_CONTROL) < 0;
    if (down) {
        if (ctrl && vk == 'F') {
            focus_search();
            return true;
        }
        if (ctrl && vk == 'M') {
            if (!repeat) app().set_mini_mode(!mini_);
            return true;
        }
        if (ctrl && (vk == VK_LEFT || vk == VK_RIGHT)) {
            if (vk == VK_LEFT)
                app().prev();
            else
                app().next();
            return true;
        }
        if (vk == VK_SPACE) {
            if (!repeat) app().play_pause();
            return true;
        }
        if (vk == VK_ESCAPE && !mini_ && active_ && active_->kind() == ViewKind::NowPlaying) {
            if (active_->key(vk, down, repeat)) return true;
            if (app().can_go_back()) {
                app().go_back();
            } else {
                ViewRef v;
                v.kind = ViewKind::Albums;
                app().navigate(v);
            }
            return true;
        }
    }
    if (!mini_ && active_ && active_->visible && active_->key(vk, down, repeat)) return true;
    if (!down) return false;
    switch (vk) {
        case VK_LEFT: app().command(AppCommand::SeekBack); return true;
        case VK_RIGHT: app().command(AppCommand::SeekForward); return true;
        case VK_UP: app().command(AppCommand::VolumeUp); return true;
        case VK_DOWN: app().command(AppCommand::VolumeDown); return true;
        default: return false;
    }
}

bool MainWindow::on_context_menu(POINT screen, float x, float y, Widget* w) {
    if (mini_ || x < 0) return false;
    Impl& d = *d_;
    if (w == d.sidebar) {
        d.sidebar->context_menu(screen, x, y);
        return true;
    }
    if (w && w == active_) {
        active_->context_menu(screen, x, y);
        return true;
    }
    return y >= kTitleH;   // no system menu outside the title bar
}

LRESULT MainWindow::handle(UINT msg, WPARAM wp, LPARAM lp, bool& handled) {
    {
        LRESULT r = 0;
        if (App::get().handle_app_message(msg, wp, lp, r)) {
            handled = true;
            return r;
        }
    }
    Impl& d = *d_;
    switch (msg) {
        case WM_CLOSE:
            handled = true;
            app().on_main_close();
            return 0;
        case WM_DROPFILES:
            handled = true;
            d.drop(reinterpret_cast<HDROP>(wp));
            return 0;
        case WM_CTLCOLOREDIT: {
            HDC dc = reinterpret_cast<HDC>(wp);
            const bool is_search = reinterpret_cast<HWND>(lp) == d.search;
            SetTextColor(dc, kEditText);
            SetBkColor(dc, is_search ? kSearchBg : kRenameBg);
            handled = true;
            return reinterpret_cast<LRESULT>(is_search ? d.search_brush : d.rename_brush);
        }
        case WM_COMMAND:
            if (d.search && reinterpret_cast<HWND>(lp) == d.search) {
                switch (HIWORD(wp)) {
                    case EN_CHANGE:
                        if (!d.suppress_change) SetTimer(hwnd(), kTimerSearch, 150, nullptr);
                        break;
                    case EN_SETFOCUS:
                    case EN_KILLFOCUS:
                        d.search_box->focused = HIWORD(wp) == EN_SETFOCUS;
                        d.search_box->invalidate();
                        break;
                    default: break;
                }
                handled = true;
                return 0;
            }
            break;
        case WM_TIMER:
            if (wp == kTimerSearch) {
                handled = true;
                d.search_changed();
                return 0;
            }
            break;
        case kMsgRenameEnd:
            handled = true;
            d.end_rename(wp != 0);
            return 0;
        case WM_DPICHANGED:
            d.create_fonts(HIWORD(wp) ? HIWORD(wp) : 96);   // base then re-lays out (EDIT positions)
            break;
        case WM_ACTIVATE:
            if (!mini_) invalidate(skin::rect(0, 0, client_size().width, kTitleH));   // active / inactive text
            break;
        case WM_SIZE:
            if (wp == SIZE_MINIMIZED && d.rename) d.end_rename(true);
            break;
        case WM_MOUSEWHEEL: {
            // Wheel over the play bar (or the mini strip) = volume.
            POINT pt{GET_X_LPARAM(lp), GET_Y_LPARAM(lp)};
            ScreenToClient(hwnd(), &pt);
            const float y = to_dips(pt.y);
            if (mini_ || y >= client_size().height - kBarH) {
                d.volume->on_wheel(GET_WHEEL_DELTA_WPARAM(wp) / static_cast<float>(WHEEL_DELTA));
                handled = true;
                return 0;
            }
            break;
        }
        default: break;
    }
    return 0;
}

}  // namespace wp
