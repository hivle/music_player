#include "skin.h"

#include <algorithm>
#include <cmath>
#include <cstring>

using Microsoft::WRL::ComPtr;

namespace wp::skin {

// =============================================================================
// colours / palette
// =============================================================================

D2D1_COLOR_F mix(const D2D1_COLOR_F& a, const D2D1_COLOR_F& b, float t) {
    return D2D1_COLOR_F{a.r + (b.r - a.r) * t, a.g + (b.g - a.g) * t, a.b + (b.b - a.b) * t, a.a + (b.a - a.a) * t};
}

D2D1_COLOR_F alpha(const D2D1_COLOR_F& c, float a) { return D2D1_COLOR_F{c.r, c.g, c.b, a}; }

namespace {

Palette make_default() {
    Palette p{};
    // "Dark 2010, matte": flat fills, depth only from 1-px bevels.
    p.body_top = rgb(0x22272D);
    p.body_bottom = rgb(0x1C2025);
    p.gloss = white(0);              // no gloss any more (kept for old callers)
    p.border = rgb(0x0C0E10);
    p.inner_highlight = white(0.07f);
    p.panel = rgb(0x141619);
    p.accent = rgb(0x35C2FF);
    p.accent_deep = rgb(0x1E7FD8);
    p.lcd_bg = rgb(0x07131C);
    p.lcd_lit = rgb(0x5FD0FF);
    p.lcd_unlit = rgb(0x0F2533);
    p.text = rgb(0xE3E8ED);
    p.text2 = rgb(0x97A3AF);
    p.text_disabled = rgb(0x59636D);
    p.sel = rgb(0x1F5FA8);
    p.sel_top = p.sel;               // flat selection
    p.sel_bottom = p.sel;
    p.hover = white(0.05f);
    p.lyric_base = rgb(0xFFFFFF);
    p.lyric_sung_top = rgb(0x7FE3FF);
    p.lyric_sung_bottom = rgb(0x35C2FF);
    p.lyric_inactive = rgb(0x8C99A6);
    p.error = rgb(0xE2625B);
    p.title_bg = rgb(0x1C2025);
    p.sidebar_bg = rgb(0x1E2227);
    p.content_bg = rgb(0x17191C);
    p.bar_bg = rgb(0x2A3037);
    p.divider = rgb(0x0C0E10);
    p.face_top = rgb(0x343B43);
    p.face_bottom = rgb(0x2D333A);
    p.scroll_thumb = rgb(0x3A424B);
    return p;
}

Palette g_palette = make_default();
uint32_t g_accent = kDefaultAccent;

}  // namespace

const Palette& palette() { return g_palette; }
uint32_t accent_argb() { return g_accent; }

void set_accent(uint32_t v) {
    v = (v == 0) ? kDefaultAccent : (v | 0xFF000000u);
    g_accent = v;
    Palette p = make_default();
    if (v != kDefaultAccent) {
        const D2D1_COLOR_F a = argb(v);
        p.accent = a;
        p.accent_deep = mix(a, black(1), 0.38f);
        p.lcd_lit = mix(a, white(1), 0.25f);
        p.lcd_unlit = mix(p.lcd_bg, a, 0.11f);
        p.sel = mix(a, black(1), 0.42f);
        p.sel_top = p.sel;
        p.sel_bottom = p.sel;
        p.lyric_sung_top = p.lcd_lit;
        p.lyric_sung_bottom = a;
    }
    g_palette = p;
}

D2D1_COLOR_F color(Role r) {
    const Palette& p = g_palette;
    switch (r) {
        case Role::Text: return p.text;
        case Role::Text2: return p.text2;
        case Role::TextDisabled: return p.text_disabled;
        case Role::Accent: return p.accent;
        case Role::AccentDeep: return p.accent_deep;
        case Role::LcdLit: return p.lcd_lit;
        case Role::LcdUnlit: return p.lcd_unlit;
        case Role::Error: return p.error;
        case Role::White: return white(1);
        case Role::SelText: return white(1);
    }
    return p.text;
}

// =============================================================================
// Canvas
// =============================================================================

namespace {

inline uint32_t pack(const D2D1_COLOR_F& c) {
    auto q = [](float f) -> uint32_t {
        f = f < 0 ? 0 : (f > 1 ? 1 : f);
        return static_cast<uint32_t>(f * 255.0f + 0.5f);
    };
    return (q(c.a) << 24) | (q(c.r) << 16) | (q(c.g) << 8) | q(c.b);
}

uint64_t hash_stops(const D2D1_GRADIENT_STOP* s, int n, uint64_t seed) {
    uint64_t h = 1469598103934665603ull ^ seed;
    for (int i = 0; i < n; ++i) {
        uint32_t words[2] = {pack(s[i].color), static_cast<uint32_t>(s[i].position * 65535.0f)};
        for (uint32_t w : words) {
            h ^= w;
            h *= 1099511628211ull;
        }
    }
    return h;
}

}  // namespace

void Canvas::attach(ID2D1RenderTarget* rt) {
    if (rt == rt_) return;
    reset();
    rt_ = rt;
}

void Canvas::reset() {
    solid_.clear();
    linear_.clear();
    radial_.clear();
    scan_.Reset();
    rt_ = nullptr;
}

void Canvas::begin_frame() {
    if (solid_.size() > 1024) solid_.clear();
    if (linear_.size() > 512) linear_.clear();
    if (radial_.size() > 256) radial_.clear();
}

ID2D1SolidColorBrush* Canvas::solid(const D2D1_COLOR_F& c) {
    const uint32_t k = pack(c);
    auto it = solid_.find(k);
    if (it != solid_.end()) return it->second.Get();
    ComPtr<ID2D1SolidColorBrush> b;
    if (!rt_ || FAILED(rt_->CreateSolidColorBrush(c, &b))) return nullptr;
    ID2D1SolidColorBrush* raw = b.Get();
    solid_.emplace(k, std::move(b));
    return raw;
}

ID2D1GradientStopCollection* Canvas::stops(const D2D1_GRADIENT_STOP* s, int n, uint64_t) {
    ID2D1GradientStopCollection* col = nullptr;
    D2D1_GRADIENT_STOP tmp[8];
    // Wine's d2d1 (9.x) blends gradient stops as if they were premultiplied;
    // Windows expects straight alpha. Premultiply only when running on Wine.
    static const bool premul = [] {
        HMODULE nt = GetModuleHandleW(L"ntdll.dll");
        return nt && GetProcAddress(nt, "wine_get_version") != nullptr;
    }();
    if (premul && n <= 8) {
        for (int i = 0; i < n; ++i) {
            tmp[i] = s[i];
            tmp[i].color.r *= s[i].color.a;
            tmp[i].color.g *= s[i].color.a;
            tmp[i].color.b *= s[i].color.a;
        }
        s = tmp;
    }
    if (!rt_ || FAILED(rt_->CreateGradientStopCollection(s, static_cast<UINT32>(n), D2D1_GAMMA_2_2,
                                                         D2D1_EXTEND_MODE_CLAMP, &col)))
        return nullptr;
    return col;
}

ID2D1LinearGradientBrush* Canvas::linear(D2D1_POINT_2F a, D2D1_POINT_2F b, const D2D1_GRADIENT_STOP* s, int n) {
    const uint64_t k = hash_stops(s, n, 1);
    auto it = linear_.find(k);
    ID2D1LinearGradientBrush* br = nullptr;
    if (it != linear_.end()) {
        br = it->second.Get();
    } else {
        ComPtr<ID2D1GradientStopCollection> col;
        col.Attach(stops(s, n, k));
        if (!col) return nullptr;
        ComPtr<ID2D1LinearGradientBrush> nb;
        if (FAILED(rt_->CreateLinearGradientBrush(D2D1::LinearGradientBrushProperties(a, b), col.Get(), &nb)))
            return nullptr;
        br = nb.Get();
        linear_.emplace(k, std::move(nb));
    }
    br->SetStartPoint(a);
    br->SetEndPoint(b);
    return br;
}

ID2D1LinearGradientBrush* Canvas::linear(D2D1_POINT_2F a, D2D1_POINT_2F b, const D2D1_COLOR_F& c0,
                                         const D2D1_COLOR_F& c1) {
    const D2D1_GRADIENT_STOP s[2] = {{0.0f, c0}, {1.0f, c1}};
    return linear(a, b, s, 2);
}

ID2D1RadialGradientBrush* Canvas::radial(D2D1_POINT_2F center, D2D1_POINT_2F off, float rx, float ry,
                                         const D2D1_GRADIENT_STOP* s, int n) {
    const uint64_t k = hash_stops(s, n, 2);
    auto it = radial_.find(k);
    ID2D1RadialGradientBrush* br = nullptr;
    if (it != radial_.end()) {
        br = it->second.Get();
    } else {
        ComPtr<ID2D1GradientStopCollection> col;
        col.Attach(stops(s, n, k));
        if (!col) return nullptr;
        ComPtr<ID2D1RadialGradientBrush> nb;
        if (FAILED(rt_->CreateRadialGradientBrush(D2D1::RadialGradientBrushProperties(center, off, rx, ry),
                                                  col.Get(), &nb)))
            return nullptr;
        br = nb.Get();
        radial_.emplace(k, std::move(nb));
    }
    br->SetCenter(center);
    br->SetGradientOriginOffset(off);
    br->SetRadiusX(rx);
    br->SetRadiusY(ry);
    return br;
}

ID2D1BitmapBrush* Canvas::scanlines() {
    if (scan_ || !rt_) return scan_.Get();
    float dx = 96, dy = 96;
    rt_->GetDpi(&dx, &dy);
    // 1x2 physical pixels: a faint white line, then nothing (premultiplied BGRA).
    const uint8_t a = 8;   // ~3 %
    const uint32_t px[2] = {(uint32_t(a) << 24) | (uint32_t(a) << 16) | (uint32_t(a) << 8) | a, 0};
    D2D1_BITMAP_PROPERTIES bp = D2D1::BitmapProperties(
        D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED), dx, dy);
    ComPtr<ID2D1Bitmap> bmp;
    if (FAILED(rt_->CreateBitmap(D2D1::SizeU(1, 2), px, 4, bp, &bmp))) return nullptr;
    D2D1_BITMAP_BRUSH_PROPERTIES bbp = D2D1::BitmapBrushProperties(
        D2D1_EXTEND_MODE_WRAP, D2D1_EXTEND_MODE_WRAP, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR);
    rt_->CreateBitmapBrush(bmp.Get(), bbp, &scan_);
    return scan_.Get();
}

// =============================================================================
// geometry helpers
// =============================================================================

namespace {

inline D2D1_POINT_2F P(float x, float y) { return D2D1_POINT_2F{x, y}; }

constexpr float kPi = 3.14159265f;
constexpr float kHalfPi = kPi / 2;
constexpr float kTwoPi = kPi * 2;

// Minimal path builder on ID2D1GeometrySink.
class Path {
public:
    explicit Path(D2D1_FILL_MODE mode = D2D1_FILL_MODE_WINDING) {
        if (ID2D1Factory* f = gfx::d2d()) {
            if (SUCCEEDED(f->CreatePathGeometry(&geo_)) && SUCCEEDED(geo_->Open(&sink_))) sink_->SetFillMode(mode);
        }
    }
    bool ok() const { return sink_ != nullptr; }
    void move(float x, float y) {
        if (!ok()) return;
        end();
        sink_->BeginFigure(P(x, y), D2D1_FIGURE_BEGIN_FILLED);
        open_ = true;
    }
    void line(float x, float y) {
        if (ok() && open_) sink_->AddLine(P(x, y));
    }
    // Circular arc around (cx, cy) from angle a0 to a1 (radians; y points
    // down, so increasing angles run clockwise on screen). The current point
    // must be the arc start. Emitted as cubic Béziers (<= 90° each): exact
    // enough and independent of AddArc's endpoint ambiguity / support.
    void arc(float cx, float cy, float r, float a0, float a1) {
        if (!ok() || !open_) return;
        const float total = a1 - a0;
        const int n = std::max(1, static_cast<int>(std::ceil(std::fabs(total) / 1.5707964f - 1e-4f)));
        const float step = total / n;
        const float k = 4.0f / 3.0f * std::tan(step / 4.0f);
        float a = a0;
        for (int i = 0; i < n; ++i) {
            const float b = a + step;
            const float ca = std::cos(a), sa = std::sin(a), cb = std::cos(b), sb = std::sin(b);
            sink_->AddBezier(D2D1::BezierSegment(P(cx + r * (ca - k * sa), cy + r * (sa + k * ca)),
                                                 P(cx + r * (cb + k * sb), cy + r * (sb - k * cb)),
                                                 P(cx + r * cb, cy + r * sb)));
            a = b;
        }
    }
    void bezier(float x1, float y1, float x2, float y2, float x3, float y3) {
        if (ok() && open_) sink_->AddBezier(D2D1::BezierSegment(P(x1, y1), P(x2, y2), P(x3, y3)));
    }
    void close() {
        if (ok() && open_) sink_->EndFigure(D2D1_FIGURE_END_CLOSED);
        open_ = false;
    }
    void end() {
        if (ok() && open_) sink_->EndFigure(D2D1_FIGURE_END_OPEN);
        open_ = false;
    }
    // Polyline / polygon from a flat x,y list.
    void poly(std::initializer_list<float> xy, bool closed) {
        auto it = xy.begin();
        if (xy.size() < 4) return;
        float x = *it++;
        float y = *it++;
        move(x, y);
        while (it != xy.end()) {
            x = *it++;
            if (it == xy.end()) break;
            y = *it++;
            line(x, y);
        }
        if (closed)
            close();
        else
            end();
    }
    void rect(float l, float t, float r, float b) { poly({l, t, r, t, r, b, l, b}, true); }
    void circle(float cx, float cy, float r) {
        // Three arcs + the closing line: a figure whose last segment ends
        // exactly on its start point confuses some stroke implementations.
        move(cx + r, cy);
        arc(cx, cy, r, 0, kTwoPi - 0.02f);
        close();
    }
    void round_rect(float l, float t, float r, float b, float rad) {
        move(l + rad, t);
        line(r - rad, t);
        arc(r - rad, t + rad, rad, -kHalfPi, 0);
        line(r, b - rad);
        arc(r - rad, b - rad, rad, 0, kHalfPi);
        line(l + rad, b);
        arc(l + rad, b - rad, rad, kHalfPi, kPi);
        line(l, t + rad);
        arc(l + rad, t + rad, rad, kPi, kPi + kHalfPi);
        close();
    }
    ComPtr<ID2D1PathGeometry> finish() {
        if (!ok()) return nullptr;
        end();
        sink_->Close();
        sink_.Reset();
        return geo_;
    }

private:
    ComPtr<ID2D1PathGeometry> geo_;
    ComPtr<ID2D1GeometrySink> sink_;
    bool open_ = false;
};

// Geometries are factory resources: drop the caches when gfx::shutdown()
// (or anything else) replaced the factory, instead of filling a geometry of
// a dead factory into a target of the new one (D2DERR_WRONG_FACTORY).
ID2D1Factory* g_geo_factory = nullptr;
void check_geo_factory() {
    ID2D1Factory* f = gfx::d2d();
    if (f == g_geo_factory) return;
    shutdown();
    g_geo_factory = f;
}

// Snap a DIP coordinate to the device pixel grid of rt.
float snap(ID2D1RenderTarget* rt, float v) {
    float dx = 96, dy = 96;
    rt->GetDpi(&dx, &dy);
    const float s = dx / 96.0f;
    return std::round(v * s) / s;
}

}  // namespace

// =============================================================================
// crisp rectangle helpers
// =============================================================================

namespace {

// One device pixel in DIPs, and a "hairline" (~1 DIP in whole device pixels).
float px_of(ID2D1RenderTarget* rt) {
    float dx = 96, dy = 96;
    rt->GetDpi(&dx, &dy);
    return 96.0f / dx;
}
float hair(ID2D1RenderTarget* rt) {
    const float px = px_of(rt);
    return std::max(1.0f, std::round(1.0f / px)) * px;
}
D2D1_RECT_F snapr(ID2D1RenderTarget* rt, const D2D1_RECT_F& r) {
    return rect(snap(rt, r.left), snap(rt, r.top), snap(rt, r.right), snap(rt, r.bottom));
}

// 1-hairline edges inside r (already snapped): tl = top + left, br = bottom + right.
void edges(Canvas& c, const D2D1_RECT_F& r, const D2D1_COLOR_F& tl, const D2D1_COLOR_F& br) {
    ID2D1RenderTarget* rt = c.rt();
    const float h = hair(rt);
    if (width(r) < 2 * h || height(r) < 2 * h) return;
    if (tl.a > 0) {
        ID2D1Brush* b = c.solid(tl);
        rt->FillRectangle(rect(r.left, r.top, r.right - h, r.top + h), b);
        rt->FillRectangle(rect(r.left, r.top + h, r.left + h, r.bottom - h), b);
    }
    if (br.a > 0) {
        ID2D1Brush* b = c.solid(br);
        rt->FillRectangle(rect(r.left, r.bottom - h, r.right, r.bottom), b);
        rt->FillRectangle(rect(r.right - h, r.top, r.right, r.bottom - h), b);
    }
}

// Bevel strengths (classic 2010 skins): light top/left, dark bottom/right.
constexpr float kBevelLight = 0.08f;
constexpr float kBevelDark = 0.45f;

}  // namespace

D2D1_RECT_F snap_rect(Canvas& c, const D2D1_RECT_F& r) { return c.rt() ? snapr(c.rt(), r) : r; }

void draw_frame(Canvas& c, const D2D1_RECT_F& r, const D2D1_COLOR_F& col) {
    if (!c.rt()) return;
    edges(c, snapr(c.rt(), r), col, col);
}

void draw_bevel(Canvas& c, const D2D1_RECT_F& r, bool raised, float strength) {
    if (!c.rt()) return;
    const D2D1_COLOR_F light = white(kBevelLight * strength), dark = black(kBevelDark * strength);
    edges(c, snapr(c.rt(), r), raised ? light : dark, raised ? dark : light);
}

void draw_sunken(Canvas& c, const D2D1_RECT_F& r, const D2D1_COLOR_F& fill) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const D2D1_RECT_F R = snapr(rt, r);
    rt->FillRectangle(R, c.solid(fill));
    edges(c, R, black(0.55f), white(0.08f));
}

// =============================================================================
// body / panels
// =============================================================================

void draw_window_body(Canvas& c, const D2D1_RECT_F& r, float, bool active) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const Palette& p = g_palette;
    const D2D1_RECT_F R = snapr(rt, r);
    const float h = hair(rt);
    rt->FillRectangle(R, c.vgrad(R.top, R.bottom, p.body_top, p.body_bottom));
    edges(c, R, p.border, p.border);
    edges(c, inflate(R, -h, -h), active ? p.inner_highlight : alpha(p.inner_highlight, p.inner_highlight.a * 0.6f),
          black(0.30f));
}

void draw_panel(Canvas& c, const D2D1_RECT_F& r, float) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const Palette& p = g_palette;
    const D2D1_RECT_F R = snapr(rt, r);
    rt->FillRectangle(R, c.solid(p.panel));
    edges(c, R, black(0.55f), white(0.06f));
}

void draw_lcd(Canvas& c, const D2D1_RECT_F& r, float) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const Palette& p = g_palette;
    const D2D1_RECT_F R = snapr(rt, r);
    const float h = hair(rt);
    rt->FillRectangle(R, c.solid(p.lcd_bg));
    if (ID2D1BitmapBrush* sl = c.scanlines()) rt->FillRectangle(R, sl);
    // Sunken: dark top/left, light bottom/right, plus a 1-px inner shadow.
    edges(c, R, black(0.65f), white(0.09f));
    edges(c, inflate(R, -h, -h), black(0.30f), white(0));
}

// =============================================================================
// buttons
// =============================================================================

namespace {

// Rectangular bevelled face. Returns nothing; colours chosen by the callers.
void button_face(Canvas& c, const D2D1_RECT_F& R, D2D1_COLOR_F top, D2D1_COLOR_F bot, bool sunken,
                 const D2D1_COLOR_F& border, float bevel = 1.0f) {
    ID2D1RenderTarget* rt = c.rt();
    const float h = hair(rt);
    rt->FillRectangle(R, c.vgrad(R.top, R.bottom, top, bot));
    edges(c, R, border, border);
    const D2D1_RECT_F in = inflate(R, -h, -h);
    if (sunken)
        edges(c, in, black(0.40f * bevel), white(0.05f * bevel));
    else
        edges(c, in, white(kBevelLight * bevel), black(0.30f * bevel));
}

}  // namespace

D2D1_COLOR_F draw_button(Canvas& c, const D2D1_RECT_F& r, BtnState st, bool checked, bool accent_glyph) {
    ID2D1RenderTarget* rt = c.rt();
    const Palette& p = g_palette;
    if (!rt) return p.text;
    const D2D1_RECT_F R = snapr(rt, r);
    D2D1_COLOR_F top = p.face_top, bot = p.face_bottom;
    bool sunken = false;
    D2D1_COLOR_F border = p.border;
    switch (st) {
        case BtnState::Hover:
            top = mix(p.face_top, white(1), 0.06f);
            bot = mix(p.face_bottom, white(1), 0.05f);
            border = alpha(p.accent, 0.85f);
            break;
        case BtnState::Pressed:
            top = mix(p.face_bottom, black(1), 0.22f);
            bot = mix(p.face_bottom, black(1), 0.12f);
            border = alpha(p.accent, 0.85f);
            sunken = true;
            break;
        case BtnState::Disabled:
            top = mix(p.face_top, black(1), 0.15f);
            bot = mix(p.face_bottom, black(1), 0.12f);
            break;
        default: break;
    }
    if (checked && st != BtnState::Disabled) {   // latched: stays pushed in
        top = mix(p.face_bottom, black(1), 0.25f);
        bot = mix(p.face_bottom, black(1), 0.15f);
        sunken = true;
    }
    button_face(c, R, top, bot, sunken, border, st == BtnState::Disabled ? 0.5f : 1.0f);
    if (st == BtnState::Disabled) return p.text_disabled;
    if (accent_glyph || checked)
        return st == BtnState::Hover ? mix(p.accent, white(1), 0.30f) : p.accent;
    return st == BtnState::Normal ? p.text : white(1);
}

D2D1_COLOR_F draw_round_button(Canvas& c, const D2D1_RECT_F& r, BtnState st, bool large, bool checked) {
    return draw_button(c, r, st, checked, large);
}

D2D1_COLOR_F draw_flat_button(Canvas& c, const D2D1_RECT_F& r, BtnState st, bool checked) {
    ID2D1RenderTarget* rt = c.rt();
    const Palette& p = g_palette;
    if (!rt) return p.text2;
    const D2D1_RECT_F R = snapr(rt, r);
    if (st == BtnState::Hover) {   // hot-tracked: raised
        rt->FillRectangle(R, c.solid(p.hover));
        edges(c, R, white(0.10f), black(kBevelDark));
    } else if (st == BtnState::Pressed) {   // sunken
        rt->FillRectangle(R, c.solid(black(0.25f)));
        edges(c, R, black(0.50f), white(0.07f));
    }
    if (st == BtnState::Disabled) return p.text_disabled;
    if (checked) return st == BtnState::Hover ? mix(p.accent, white(1), 0.3f) : p.accent;
    return st == BtnState::Normal ? p.text2 : p.text;
}

D2D1_COLOR_F draw_text_button(Canvas& c, const D2D1_RECT_F& r, BtnState st, bool checked) {
    ID2D1RenderTarget* rt = c.rt();
    const Palette& p = g_palette;
    if (!rt) return p.text;
    if (!checked) {
        const D2D1_COLOR_F fg = draw_button(c, r, st, false, false);
        return st == BtnState::Pressed ? white(1) : fg;
    }
    // Checked text buttons: selection-blue face.
    const D2D1_RECT_F R = snapr(rt, r);
    D2D1_COLOR_F top = mix(p.sel, white(1), 0.06f), bot = p.sel;
    const bool down = st == BtnState::Pressed;
    if (st == BtnState::Hover) {
        top = mix(top, white(1), 0.08f);
        bot = mix(bot, white(1), 0.06f);
    } else if (down) {
        top = mix(p.sel, black(1), 0.20f);
        bot = mix(p.sel, black(1), 0.10f);
    } else if (st == BtnState::Disabled) {
        top = mix(p.sel, black(1), 0.45f);
        bot = mix(p.sel, black(1), 0.50f);
    }
    button_face(c, R, top, bot, down, p.border);
    return st == BtnState::Disabled ? p.text2 : white(1);
}

void draw_led(Canvas& c, D2D1_POINT_2F ctr, float radius, bool lit) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const Palette& p = g_palette;
    // Small square indicator, no glow.
    const float s = std::max(1.5f, radius);
    const D2D1_RECT_F R = snapr(rt, rect(ctr.x - s, ctr.y - s, ctr.x + s, ctr.y + s));
    rt->FillRectangle(R, c.solid(lit ? p.accent : rgb(0x1A2229)));
    edges(c, R, black(lit ? 0.35f : 0.65f), black(lit ? 0.35f : 0.65f));
}

// =============================================================================
// sliders / seek / scroll
// =============================================================================

namespace {

// Thumb half-extent along the slider axis / across it.
float thumb_along(const D2D1_RECT_F& r, bool vertical) {
    const float cross = vertical ? width(r) : height(r);
    return std::max(3.0f, std::min(4.0f, cross * 0.5f));
}
float thumb_cross(const D2D1_RECT_F& r, bool vertical) {
    const float cross = vertical ? width(r) : height(r);
    return std::max(3.0f, std::min(7.0f, cross * 0.5f));
}

// Small rectangular thumb with a thin bevel and a centre grip line.
void draw_thumb(Canvas& c, float x, float y, float hw, float hh, BtnState st) {
    ID2D1RenderTarget* rt = c.rt();
    const Palette& p = g_palette;
    const D2D1_RECT_F R = snapr(rt, rect(x - hw, y - hh, x + hw, y + hh));
    D2D1_COLOR_F top = rgb(0x6A747F), bot = rgb(0x4E5761);
    D2D1_COLOR_F border = p.border;
    bool sunken = false;
    switch (st) {
        case BtnState::Hover: top = rgb(0x7A8590); bot = rgb(0x5A646E); border = alpha(p.accent, 0.9f); break;
        case BtnState::Pressed:
            top = rgb(0x4A535C);
            bot = rgb(0x5C6670);
            border = alpha(p.accent, 0.9f);
            sunken = true;
            break;
        case BtnState::Disabled: top = rgb(0x3C434A); bot = rgb(0x343A40); break;
        default: break;
    }
    button_face(c, R, top, bot, sunken, border, 1.4f);
    // Grip: one etched line across the middle.
    const float h = hair(rt);
    const bool vert_line = width(R) <= height(R);
    if (vert_line && width(R) >= 6 * h) {
        const float cx = snap(rt, (R.left + R.right) * 0.5f - h * 0.5f);
        rt->FillRectangle(rect(cx, R.top + 3 * h, cx + h, R.bottom - 3 * h), c.solid(black(0.35f)));
        rt->FillRectangle(rect(cx + h, R.top + 3 * h, cx + 2 * h, R.bottom - 3 * h), c.solid(white(0.12f)));
    } else if (!vert_line && height(R) >= 6 * h) {
        const float cy = snap(rt, (R.top + R.bottom) * 0.5f - h * 0.5f);
        rt->FillRectangle(rect(R.left + 3 * h, cy, R.right - 3 * h, cy + h), c.solid(black(0.35f)));
        rt->FillRectangle(rect(R.left + 3 * h, cy + h, R.right - 3 * h, cy + 2 * h), c.solid(white(0.12f)));
    }
}

// Sunken rectangular track.
void draw_track(Canvas& c, const D2D1_RECT_F& R) {
    ID2D1RenderTarget* rt = c.rt();
    rt->FillRectangle(R, c.solid(rgb(0x0B0D10)));
    edges(c, R, black(0.60f), white(0.08f));
}

}  // namespace

D2D1_POINT_2F slider_thumb_pos(const D2D1_RECT_F& r, bool vertical, float v) {
    v = std::clamp(v, 0.0f, 1.0f);
    const float tr = thumb_along(r, vertical);
    if (vertical) return P((r.left + r.right) * 0.5f, r.bottom - tr - v * (height(r) - 2 * tr));
    return P(r.left + tr + v * (width(r) - 2 * tr), (r.top + r.bottom) * 0.5f);
}

float slider_value_at(const D2D1_RECT_F& r, bool vertical, float x, float y) {
    const float tr = thumb_along(r, vertical);
    float v = vertical ? (r.bottom - tr - y) / std::max(1.0f, height(r) - 2 * tr)
                       : (x - r.left - tr) / std::max(1.0f, width(r) - 2 * tr);
    return std::clamp(v, 0.0f, 1.0f);
}

void draw_slider(Canvas& c, const D2D1_RECT_F& r, bool vertical, float value, BtnState st, bool bipolar) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const Palette& p = g_palette;
    const float th = 5.0f;
    const float h = hair(rt);
    const D2D1_POINT_2F t = slider_thumb_pos(r, vertical, value);
    const D2D1_POINT_2F z = slider_thumb_pos(r, vertical, bipolar ? 0.5f : 0.0f);
    D2D1_RECT_F track, fill;
    if (vertical) {
        const float cx = (r.left + r.right) * 0.5f;
        track = snapr(rt, rect(cx - th / 2, r.top, cx + th / 2, r.bottom));
        fill = rect(track.left + h, std::min(t.y, z.y), track.right - h, std::max(t.y, z.y));
    } else {
        const float cy = (r.top + r.bottom) * 0.5f;
        track = snapr(rt, rect(r.left, cy - th / 2, r.right, cy + th / 2));
        fill = rect(std::min(t.x, z.x), track.top + h, std::max(t.x, z.x), track.bottom - h);
        if (!bipolar) fill.left = track.left + h;
    }
    if (vertical && !bipolar) fill.bottom = track.bottom - h;
    draw_track(c, track);
    if (bipolar) {   // centre tick
        if (vertical)
            rt->FillRectangle(snapr(rt, rect(track.left - 3, z.y - 0.5f, track.right + 3, z.y + 0.5f)), c.solid(white(0.18f)));
        else
            rt->FillRectangle(snapr(rt, rect(z.x - 0.5f, track.top - 3, z.x + 0.5f, track.bottom + 3)), c.solid(white(0.18f)));
    }
    const bool en = st != BtnState::Disabled;
    if ((vertical ? height(fill) : width(fill)) > 0.1f)
        rt->FillRectangle(snapr(rt, fill), c.solid(en ? p.accent : rgb(0x3A4450)));
    draw_thumb(c, t.x, t.y, vertical ? thumb_cross(r, true) : thumb_along(r, false),
               vertical ? thumb_along(r, true) : thumb_cross(r, false), st);
}

void draw_seekbar(Canvas& c, const D2D1_RECT_F& r, float value, float hover, bool hot, bool enabled) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const Palette& p = g_palette;
    value = std::clamp(value, 0.0f, 1.0f);
    const float th = 6.0f;
    const float h = hair(rt);
    const float cy = (r.top + r.bottom) * 0.5f;
    const D2D1_RECT_F track = snapr(rt, rect(r.left + 1, cy - th / 2, r.right - 1, cy + th / 2));
    draw_track(c, track);
    const float x = track.left + value * width(track);
    if (enabled && x > track.left + h) {
        rt->FillRectangle(snapr(rt, rect(track.left + h, track.top + h, std::min(x, track.right - h), track.bottom - h)),
                          c.solid(p.accent));
    }
    if (enabled && hover >= 0) {
        const float hx = snap(rt, track.left + std::clamp(hover, 0.0f, 1.0f) * width(track));
        rt->FillRectangle(rect(hx, track.top - 3, hx + h, track.bottom + 3), c.solid(white(0.6f)));
    }
    if (enabled && hot) {
        const float hw = 4.0f, hh = std::min(6.0f, height(r) * 0.5f);
        draw_thumb(c, std::clamp(x, track.left + hw, track.right - hw), cy, hw, hh, BtnState::Hover);
    }
}

void draw_scrollbar(Canvas& c, const D2D1_RECT_F& track, const D2D1_RECT_F& thumb, BtnState st) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const Palette& p = g_palette;
    rt->FillRectangle(snapr(rt, track), c.solid(black(0.22f)));
    D2D1_COLOR_F tc = p.scroll_thumb;
    if (st == BtnState::Hover) tc = mix(p.scroll_thumb, white(1), 0.12f);
    if (st == BtnState::Pressed) tc = mix(p.scroll_thumb, white(1), 0.22f);
    if (st == BtnState::Disabled) tc = white(0.06f);
    rt->FillRectangle(snapr(rt, thumb), c.solid(tc));
}

void draw_row(Canvas& c, const D2D1_RECT_F& r, bool selected, bool hover, bool focused, bool alternate) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const Palette& p = g_palette;
    if (selected) {
        rt->FillRectangle(r, c.solid(p.sel));
        if (hover) rt->FillRectangle(r, c.solid(white(0.05f)));
    } else {
        if (alternate) rt->FillRectangle(r, c.solid(white(0.02f)));
        if (hover) rt->FillRectangle(r, c.solid(p.hover));
    }
    if (focused) edges(c, snapr(rt, r), white(0.28f), white(0.28f));
}

void draw_separator(Canvas& c, D2D1_POINT_2F a, D2D1_POINT_2F b) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const Palette& p = g_palette;
    const float h = hair(rt);
    const bool vertical = std::fabs(a.x - b.x) < std::fabs(a.y - b.y);
    if (vertical) {
        const float x = snap(rt, a.x);
        rt->FillRectangle(rect(x, a.y, x + h, b.y), c.solid(p.divider));
        rt->FillRectangle(rect(x + h, a.y, x + 2 * h, b.y), c.solid(white(0.04f)));
    } else {
        const float y = snap(rt, a.y);
        rt->FillRectangle(rect(a.x, y, b.x, y + h), c.solid(p.divider));
        rt->FillRectangle(rect(a.x, y + h, b.x, y + 2 * h), c.solid(white(0.04f)));
    }
}

D2D1_COLOR_F draw_tab(Canvas& c, const D2D1_RECT_F& r, bool active, bool hover) {
    ID2D1RenderTarget* rt = c.rt();
    const Palette& p = g_palette;
    if (!rt) return p.text2;
    const D2D1_RECT_F R = snapr(rt, r);
    const float h = hair(rt);
    if (active) {
        rt->FillRectangle(R, c.vgrad(R.top, R.bottom, p.face_top, p.face_bottom));
        ID2D1Brush* b = c.solid(p.border);
        rt->FillRectangle(rect(R.left, R.top, R.right, R.top + h), b);
        rt->FillRectangle(rect(R.left, R.top, R.left + h, R.bottom), b);
        rt->FillRectangle(rect(R.right - h, R.top, R.right, R.bottom), b);
        rt->FillRectangle(rect(R.left + h, R.top + 3 * h, R.left + 2 * h, R.bottom), c.solid(white(kBevelLight)));
        rt->FillRectangle(rect(R.left + h, R.top + h, R.right - h, R.top + 3 * h), c.solid(p.accent));
        return p.text;
    }
    if (hover) {
        rt->FillRectangle(R, c.solid(p.hover));
        return p.text;
    }
    return p.text2;
}

// =============================================================================
// 7-segment display
// =============================================================================

namespace {

constexpr float kDW = 0.52f;    // digit width (height = 1)
constexpr float kT = 0.115f;    // segment thickness
constexpr float kG = 0.014f;    // gap between segments
constexpr float kAdv = kDW + 0.16f;
constexpr float kColonAdv = 0.30f;
constexpr float kDotAdv = 0.22f;
constexpr float kSlant = 0.10f; // x shift at the top (fraction of height)

struct SevenSeg {
    ComPtr<ID2D1PathGeometry> group[128];   // union of the segments of each mask
    ComPtr<ID2D1PathGeometry> colon, dot;
    bool built = false;
};
SevenSeg* g_seg = nullptr;

void hseg(Path& p, float x0, float x1, float y) {
    const float h = kT / 2;
    p.poly({x0, y, x0 + h, y - h, x1 - h, y - h, x1, y, x1 - h, y + h, x0 + h, y + h}, true);
}
void vseg(Path& p, float x, float y0, float y1) {
    const float h = kT / 2;
    p.poly({x, y0, x + h, y0 + h, x + h, y1 - h, x, y1, x - h, y1 - h, x - h, y0 + h}, true);
}

SevenSeg& seven() {
    check_geo_factory();
    if (!g_seg) g_seg = new SevenSeg;
    SevenSeg& s = *g_seg;
    if (s.built) return s;
    s.built = true;
    const float yb = 1 - kT / 2;
    {
        Path p;
        const float d = kT * 0.62f, cx = 0.12f;
        p.rect(cx - d, 0.32f - d, cx + d, 0.32f + d);
        p.rect(cx - d, 0.72f - d, cx + d, 0.72f + d);
        s.colon = p.finish();
    }
    {
        Path p;
        const float d = kT * 0.6f;
        p.rect(0.08f - d, yb - d, 0.08f + d, yb + d);
        s.dot = p.finish();
    }
    return s;
}

// One path geometry per segment mask (built lazily, at most 128). Path
// geometries rather than ID2D1GeometryGroup: cheaper to fill and supported
// everywhere (Wine cannot fill geometry groups).
ID2D1PathGeometry* seg_group(int mask) {
    SevenSeg& s = seven();
    mask &= 0x7F;
    if (mask == 0) return nullptr;
    if (!s.group[mask]) {
        const float xl = kT / 2, xr = kDW - kT / 2, yt = kT / 2, ym = 0.5f, yb = 1 - kT / 2;
        Path p;
        for (int i = 0; i < 7; ++i) {
            if (!(mask & (1 << i))) continue;
            switch (i) {
                case 0: hseg(p, xl + kG, xr - kG, yt); break;
                case 1: vseg(p, xr, yt + kG, ym - kG); break;
                case 2: vseg(p, xr, ym + kG, yb - kG); break;
                case 3: hseg(p, xl + kG, xr - kG, yb); break;
                case 4: vseg(p, xl, ym + kG, yb - kG); break;
                case 5: vseg(p, xl, yt + kG, ym - kG); break;
                case 6: hseg(p, xl + kG, xr - kG, ym); break;
            }
        }
        s.group[mask] = p.finish();
    }
    return s.group[mask].Get();
}

int seg_mask(wchar_t ch) {
    switch (ch) {
        case L'0': case L'O': return 0x3F;
        case L'1': return 0x06;
        case L'2': return 0x5B;
        case L'3': return 0x4F;
        case L'4': return 0x66;
        case L'5': case L'S': return 0x6D;
        case L'6': return 0x7D;
        case L'7': return 0x07;
        case L'8': return 0x7F;
        case L'9': return 0x6F;
        case L'-': return 0x40;
        case L'A': return 0x77;
        case L'b': return 0x7C;
        case L'C': return 0x39;
        case L'd': return 0x5E;
        case L'E': return 0x79;
        case L'F': return 0x71;
        case L'H': return 0x76;
        case L'L': return 0x38;
        case L'n': return 0x54;
        case L'o': return 0x5C;
        case L'P': return 0x73;
        case L'r': return 0x50;
        case L't': return 0x78;
        case L'U': return 0x3E;
        default: return 0;
    }
}

float advance(wchar_t ch) {
    if (ch == L':' || ch == L';') return kColonAdv;
    if (ch == L'.') return kDotAdv;
    return kAdv;
}

}  // namespace

float measure_7seg(float h, std::wstring_view text) {
    float w = 0;
    for (wchar_t ch : text) w += advance(ch);
    if (!text.empty()) w -= (advance(text.back()) == kAdv) ? (kAdv - kDW) : 0.0f;
    return (w + kSlant) * h;
}

float draw_7seg(Canvas& c, const D2D1_RECT_F& r, std::wstring_view text, const D2D1_COLOR_F& lit,
                const D2D1_COLOR_F& unlit, int align) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt || text.empty()) return 0;
    SevenSeg& s = seven();
    float h = height(r);
    float w = measure_7seg(h, text);
    if (w > width(r) && w > 0) {
        h *= width(r) / w;
        w = width(r);
    }
    float x = r.left;
    if (align == 1) x = r.left + (width(r) - w) * 0.5f;
    if (align == 2) x = r.right - w;
    const float y = r.top + (height(r) - h) * 0.5f;

    D2D1_MATRIX_3X2_F old;
    rt->GetTransform(&old);
    // Unit cell → slanted (lean right) → scaled → placed.
    const D2D1_MATRIX_3X2_F skew = D2D1::Matrix3x2F(1, 0, -kSlant, 1, kSlant, 0);
    // Flat segments (matte look: no glow, no gradient).
    ID2D1Brush* on = c.solid(lit);
    ID2D1Brush* off = c.solid(unlit);
    for (wchar_t ch : text) {
        const D2D1_MATRIX_3X2_F m = skew * D2D1::Matrix3x2F::Scale(h, h) * D2D1::Matrix3x2F::Translation(x, y) * old;
        rt->SetTransform(m);
        if (ch == L':' || ch == L';') {
            if (s.colon) {
                rt->FillGeometry(s.colon.Get(), ch == L':' ? on : off);
            }
        } else if (ch == L'.') {
            if (s.dot) rt->FillGeometry(s.dot.Get(), on);
        } else {
            const int mask = seg_mask(ch);
            if (ID2D1PathGeometry* u = seg_group(~mask & 0x7F)) rt->FillGeometry(u, off);
            if (ID2D1PathGeometry* l = seg_group(mask)) rt->FillGeometry(l, on);
        }
        x += advance(ch) * h;
    }
    rt->SetTransform(old);
    return w;
}

// =============================================================================
// spectrum / marquee
// =============================================================================

void draw_spectrum(Canvas& c, const D2D1_RECT_F& r, const float* values, const float* peaks, int n, float gap) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt || n <= 0) return;
    const Palette& p = g_palette;
    const float H = height(r);
    const float bw = (width(r) - gap * (n - 1)) / n;
    if (bw <= 0) return;
    ID2D1Brush* dim = c.solid(alpha(p.lcd_unlit, 0.7f));
    const D2D1_GRADIENT_STOP gs[3] = {{0.0f, p.accent_deep}, {0.55f, p.accent}, {1.0f, p.lcd_lit}};
    ID2D1Brush* grad = c.linear(P(0, r.bottom), P(0, r.top), gs, 3);
    // Bar edges and segment gaps on whole device pixels: crisp, evenly
    // spaced bars at fractional scale factors too.
    float dpi_x = 96, dpi_y = 96;
    rt->GetDpi(&dpi_x, &dpi_y);
    const float px = 96.0f / dpi_y;   // one device pixel in DIPs
    float x = r.left;
    for (int i = 0; i < n; ++i, x += bw + gap) {
        const float v = values ? std::clamp(values[i], 0.0f, 1.0f) : 0.0f;
        const float x0 = snap(rt, x), x1 = std::max(x0 + px, snap(rt, x + bw));
        rt->FillRectangle(rect(x0, r.top, x1, r.bottom), dim);
        if (v > 0.001f) rt->FillRectangle(rect(x0, r.bottom - v * H, x1, r.bottom), grad);
    }
    // Segment gaps: every ~3 DIPs a ~1-DIP line in the LCD background colour.
    ID2D1Brush* bg = c.solid(p.lcd_bg);
    const float period = std::max(2.0f, std::round(3.0f / px)) * px;
    const float thick = std::max(1.0f, std::round(1.0f / px)) * px;
    for (float y = snap(rt, r.bottom) - period; y > r.top; y -= period)
        rt->FillRectangle(rect(r.left, y, r.right, y + thick), bg);
    if (peaks) {
        ID2D1Brush* pk = c.solid(mix(p.lcd_lit, white(1), 0.4f));
        x = r.left;
        for (int i = 0; i < n; ++i, x += bw + gap) {
            const float v = std::clamp(peaks[i], 0.0f, 1.0f);
            if (v <= 0.01f) continue;
            const float y = snap(rt, r.bottom - v * H);
            const float x0 = snap(rt, x), x1 = std::max(x0 + px, snap(rt, x + bw));
            const float cap = std::max(1.0f, std::round(1.5f / px)) * px;
            rt->FillRectangle(rect(x0, std::max(r.top, y - cap), x1, std::max(r.top + cap, y)), pk);
        }
    }
}

void draw_marquee(Canvas& c, std::wstring_view text, const D2D1_RECT_F& r, const gfx::TextStyle& style,
                  const D2D1_COLOR_F& col, float offset, float fade) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt || text.empty()) return;
    IDWriteTextLayout* lay = gfx::layout(text, gfx::format(style), 100000.0f, height(r));
    if (!lay) return;
    const float w = width(r);
    ID2D1Brush* brush = c.solid(col);
    if (fade > 0 && w > fade * 3) {
        // Soft edges where the text is cut: a horizontal gradient text brush
        // (no layer / opacity mask needed).
        DWRITE_TEXT_METRICS m{};
        lay->GetMetrics(&m);
        const bool cut_l = offset > 0.25f;
        const bool cut_r = m.widthIncludingTrailingWhitespace - offset > w + 0.25f;
        if (cut_l || cut_r) {
            const float f = fade / w;
            const D2D1_GRADIENT_STOP gs[4] = {{0.0f, cut_l ? alpha(col, 0) : col},
                                              {f, col},
                                              {1.0f - f, col},
                                              {1.0f, cut_r ? alpha(col, 0) : col}};
            if (ID2D1Brush* g = c.linear(P(r.left, 0), P(r.right, 0), gs, 4)) brush = g;
        }
    }
    rt->PushAxisAlignedClip(r, D2D1_ANTIALIAS_MODE_ALIASED);
    rt->DrawTextLayout(P(r.left - offset, r.top), lay, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
    rt->PopAxisAlignedClip();
}

// =============================================================================
// icons
// =============================================================================

namespace {

struct IconGeo {
    ComPtr<ID2D1PathGeometry> fill;
    ComPtr<ID2D1PathGeometry> stroke;
    float stroke_w = 1.5f;
    bool built = false;
};
IconGeo* g_icons = nullptr;

void speaker(Path& f) { f.poly({1.5f, 6, 4.2f, 6, 7.8f, 2.8f, 7.8f, 13.2f, 4.2f, 10, 1.5f, 10}, true); }

void wave(Path& s, float r) {
    const float a = 0.78f;   // ~45°
    s.move(7.8f + r * std::cos(a), 8 - r * std::sin(a));
    s.arc(7.8f, 8, r, -a, a);
    s.end();
}

void repeat_loop(Path& s, Path& f) {
    s.move(2.5f, 8.5f);
    s.line(2.5f, 7);
    s.arc(4.5f, 7, 2, kPi, kPi + kHalfPi);
    s.line(11.5f, 5);
    s.end();
    s.move(13.5f, 7.5f);
    s.line(13.5f, 9);
    s.arc(11.5f, 9, 2, 0, kHalfPi);
    s.line(4.5f, 11);
    s.end();
    f.poly({11, 2.4f, 14.2f, 5, 11, 7.6f}, true);
    f.poly({5, 8.4f, 1.8f, 11, 5, 13.6f}, true);
}

void build_icon(Icon i, IconGeo& g) {
    Path f, s;
    float sw = 1.5f;
    switch (i) {
        case Icon::None:
        case Icon::Count: break;
        case Icon::Play: f.poly({4.5f, 2.5f, 13.5f, 8, 4.5f, 13.5f}, true); break;
        case Icon::Pause: f.rect(3.8f, 2.8f, 6.8f, 13.2f); f.rect(9.2f, 2.8f, 12.2f, 13.2f); break;
        case Icon::Stop: f.rect(3.5f, 3.5f, 12.5f, 12.5f); break;
        case Icon::Prev: f.rect(2.8f, 3.2f, 4.8f, 12.8f); f.poly({13.2f, 3.2f, 13.2f, 12.8f, 5.4f, 8}, true); break;
        case Icon::Next: f.rect(11.2f, 3.2f, 13.2f, 12.8f); f.poly({2.8f, 3.2f, 10.6f, 8, 2.8f, 12.8f}, true); break;
        case Icon::Open:
            f.poly({8, 2.5f, 13.8f, 8.8f, 2.2f, 8.8f}, true);
            f.rect(2.2f, 10.6f, 13.8f, 13);
            break;
        case Icon::Playlist:
            sw = 1.6f;
            s.poly({2, 3.8f, 13, 3.8f}, false);
            s.poly({2, 7.6f, 13, 7.6f}, false);
            s.poly({2, 11.4f, 7.5f, 11.4f}, false);
            f.poly({9.8f, 9.2f, 14.6f, 11.9f, 9.8f, 14.6f}, true);
            break;
        case Icon::Lyrics:
            sw = 1.4f;
            s.move(4, 2.5f);
            s.line(12, 2.5f);
            s.arc(12, 4.5f, 2, -kHalfPi, 0);
            s.line(14, 9.5f);
            s.arc(12, 9.5f, 2, 0, kHalfPi);
            s.line(8, 11.5f);
            s.line(4.5f, 14.2f);
            s.line(5, 11.5f);
            s.line(4, 11.5f);
            s.arc(4, 9.5f, 2, kHalfPi, kPi);
            s.line(2, 4.5f);
            s.arc(4, 4.5f, 2, kPi, kPi + kHalfPi);
            s.close();
            s.poly({5, 5.6f, 11, 5.6f}, false);
            s.poly({5, 8.4f, 9, 8.4f}, false);
            break;
        case Icon::Eq:
            sw = 1.3f;
            s.poly({4, 2, 4, 14}, false);
            s.poly({8, 2, 8, 14}, false);
            s.poly({12, 2, 12, 14}, false);
            f.round_rect(2.2f, 8.6f, 5.8f, 11.4f, 0.8f);
            f.round_rect(6.2f, 3.6f, 9.8f, 6.4f, 0.8f);
            f.round_rect(10.2f, 6.8f, 13.8f, 9.6f, 0.8f);
            break;
        case Icon::DesktopLyrics:
            sw = 1.3f;
            s.round_rect(1.5f, 2.2f, 14.5f, 11.3f, 1.2f);
            s.poly({8, 11.3f, 8, 13.8f}, false);
            s.poly({4.8f, 13.8f, 11.2f, 13.8f}, false);
            s.poly({4.2f, 5.4f, 11.8f, 5.4f}, false);
            s.poly({5.5f, 8.2f, 10.5f, 8.2f}, false);
            break;
        case Icon::Volume0: speaker(f); break;
        case Icon::Volume1: speaker(f); wave(s, 2.8f); break;
        case Icon::Volume2: speaker(f); wave(s, 2.8f); wave(s, 5.0f); break;
        case Icon::Volume3: speaker(f); wave(s, 2.8f); wave(s, 5.0f); wave(s, 7.2f); break;
        case Icon::Mute:
            speaker(f);
            sw = 1.5f;
            s.poly({10.2f, 5.8f, 14.6f, 10.2f}, false);
            s.poly({14.6f, 5.8f, 10.2f, 10.2f}, false);
            break;
        case Icon::RepeatAll: repeat_loop(s, f); break;
        case Icon::RepeatOne:
            repeat_loop(s, f);
            f.poly({7.1f, 7.2f, 8.4f, 6.0f, 9.3f, 6.0f, 9.3f, 10.0f, 8.1f, 10.0f, 8.1f, 7.6f, 7.1f, 8.3f}, true);
            break;
        case Icon::Shuffle:
            s.move(1.8f, 4.5f);
            s.line(4, 4.5f);
            s.bezier(7.5f, 4.5f, 7.5f, 11.5f, 11, 11.5f);
            s.line(12, 11.5f);
            s.end();
            s.move(1.8f, 11.5f);
            s.line(4, 11.5f);
            s.bezier(7.5f, 11.5f, 7.5f, 4.5f, 11, 4.5f);
            s.line(12, 4.5f);
            s.end();
            f.poly({11.6f, 2.2f, 14.8f, 4.5f, 11.6f, 6.8f}, true);
            f.poly({11.6f, 9.2f, 14.8f, 11.5f, 11.6f, 13.8f}, true);
            break;
        case Icon::Sequential:
            s.poly({2, 4.5f, 14, 4.5f}, false);
            s.poly({2, 10.5f, 11.5f, 10.5f}, false);
            f.poly({11, 7.6f, 14.8f, 10.5f, 11, 13.4f}, true);
            break;
        case Icon::Menu: sw = 1.7f; s.poly({4, 6, 8, 10, 12, 6}, false); break;
        case Icon::Minimize: sw = 1.6f; s.poly({3.5f, 9, 12.5f, 9}, false); break;
        case Icon::Close:
            sw = 1.6f;
            s.poly({4, 4, 12, 12}, false);
            s.poly({12, 4, 4, 12}, false);
            break;
        case Icon::MiniMode:
            sw = 1.3f;
            s.round_rect(1.8f, 3, 14.2f, 13, 1.2f);
            f.rect(7.6f, 8.2f, 12.4f, 11.2f);
            break;
        case Icon::Restore:
            sw = 1.3f;
            s.rect(2, 5.2f, 10.8f, 14);
            s.poly({5.2f, 5.2f, 5.2f, 2, 14, 2, 14, 10.8f, 10.8f, 10.8f}, false);
            break;
        case Icon::Lock:
        case Icon::Unlock: {
            Path ff(D2D1_FILL_MODE_ALTERNATE);
            ff.round_rect(3.2f, 7.2f, 12.8f, 14.2f, 1.2f);
            ff.circle(8, 10.4f, 1.3f);
            g.fill = ff.finish();
            sw = 1.6f;
            if (i == Icon::Lock) {
                s.move(5.2f, 7.2f);
                s.line(5.2f, 5.2f);
                s.arc(8, 5.2f, 2.8f, kPi, kTwoPi);
                s.line(10.8f, 7.2f);
                s.end();
            } else {
                s.move(5.2f, 7.2f);
                s.line(5.2f, 4.6f);
                s.arc(8, 4.6f, 2.8f, kPi, kTwoPi);
                s.line(10.8f, 5.2f);
                s.end();
            }
            break;
        }
        case Icon::Plus:
            sw = 1.7f;
            s.poly({8, 3, 8, 13}, false);
            s.poly({3, 8, 13, 8}, false);
            break;
        case Icon::Minus: sw = 1.7f; s.poly({3, 8, 13, 8}, false); break;
        case Icon::Search:
            sw = 1.6f;
            s.circle(6.8f, 6.8f, 4.3f);
            s.poly({10, 10, 14, 14}, false);
            break;
        case Icon::Gear: {
            Path ff(D2D1_FILL_MODE_ALTERNATE);
            const int teeth = 8;
            const float ro = 7.2f, ri = 5.4f;
            for (int k = 0; k < teeth * 4; ++k) {
                const float ang = (k / float(teeth * 4)) * 6.2831853f - 0.18f;
                const float rad = ((k % 4) == 1 || (k % 4) == 2) ? ro : ri;
                const float x = 8 + rad * std::cos(ang), y = 8 + rad * std::sin(ang);
                if (k == 0)
                    ff.move(x, y);
                else
                    ff.line(x, y);
            }
            ff.close();
            ff.circle(8, 8, 2.3f);
            g.fill = ff.finish();
            break;
        }
        case Icon::Folder:
            sw = 1.3f;
            s.poly({1.8f, 3.2f, 6.2f, 3.2f, 7.8f, 4.8f, 14.2f, 4.8f, 14.2f, 13.2f, 1.8f, 13.2f}, true);
            s.poly({1.8f, 7, 14.2f, 7}, false);
            break;
        case Icon::Trash:
            sw = 1.3f;
            s.poly({2.2f, 4, 13.8f, 4}, false);
            s.poly({6, 4, 6, 2.2f, 10, 2.2f, 10, 4}, false);
            s.poly({3.8f, 4, 4.8f, 14, 11.2f, 14, 12.2f, 4}, false);
            s.poly({6.6f, 6.6f, 6.6f, 11.6f}, false);
            s.poly({9.4f, 6.6f, 9.4f, 11.6f}, false);
            break;
        case Icon::Sort:
            s.poly({5, 13.5f, 5, 2.8f}, false);
            s.poly({2.2f, 5.6f, 5, 2.8f, 7.8f, 5.6f}, false);
            s.poly({11, 2.5f, 11, 13.2f}, false);
            s.poly({8.2f, 10.4f, 11, 13.2f, 13.8f, 10.4f}, false);
            break;
        case Icon::Locate:
            sw = 1.4f;
            s.circle(8, 8, 4.6f);
            s.poly({8, 1.2f, 8, 4.2f}, false);
            s.poly({8, 11.8f, 8, 14.8f}, false);
            s.poly({1.2f, 8, 4.2f, 8}, false);
            s.poly({11.8f, 8, 14.8f, 8}, false);
            f.circle(8, 8, 1.6f);
            break;
    }
    ComPtr<ID2D1PathGeometry> fg = f.finish();
    if (!g.fill) g.fill = fg;
    g.stroke = s.finish();
    g.stroke_w = sw;
    // Drop empty geometries.
    UINT32 n = 0;
    if (g.fill && SUCCEEDED(g.fill->GetFigureCount(&n)) && n == 0) g.fill.Reset();
    if (g.stroke && SUCCEEDED(g.stroke->GetFigureCount(&n)) && n == 0) g.stroke.Reset();
}

}  // namespace

const wchar_t* icon_name(Icon i) {
    static const wchar_t* names[] = {
        L"none", L"play", L"pause", L"stop", L"prev", L"next", L"open", L"playlist", L"lyrics", L"eq",
        L"desktop-lyrics", L"volume0", L"volume1", L"volume2", L"volume3", L"mute", L"repeat-all",
        L"repeat-one", L"shuffle", L"sequential", L"menu", L"minimize", L"close", L"mini-mode", L"restore",
        L"lock", L"unlock", L"plus", L"minus", L"search", L"gear", L"folder", L"trash", L"sort", L"locate"};
    const size_t k = static_cast<size_t>(i);
    return k < sizeof(names) / sizeof(names[0]) ? names[k] : L"?";
}

void draw_icon(Canvas& c, Icon icon, const D2D1_RECT_F& r, const D2D1_COLOR_F& col, float size) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt || icon == Icon::None || icon >= Icon::Count) return;
    check_geo_factory();
    if (!g_icons) g_icons = new IconGeo[static_cast<size_t>(Icon::Count)];
    IconGeo& g = g_icons[static_cast<size_t>(icon)];
    if (!g.built) {
        g.built = true;
        build_icon(icon, g);
    }
    if (size <= 0) size = std::min(width(r), height(r));
    const float s = size / 16.0f;
    const float ox = snap(rt, (r.left + r.right) * 0.5f - 8 * s);
    const float oy = snap(rt, (r.top + r.bottom) * 0.5f - 8 * s);
    D2D1_MATRIX_3X2_F old;
    rt->GetTransform(&old);
    rt->SetTransform(D2D1::Matrix3x2F::Scale(s, s) * D2D1::Matrix3x2F::Translation(ox, oy) * old);
    ID2D1SolidColorBrush* b = c.solid(col);
    if (g.fill) rt->FillGeometry(g.fill.Get(), b);
    if (g.stroke) rt->DrawGeometry(g.stroke.Get(), b, g.stroke_w, gfx::round_stroke());
    rt->SetTransform(old);
}

void shutdown() {
    delete[] g_icons;
    g_icons = nullptr;
    delete g_seg;
    g_seg = nullptr;
    g_geo_factory = nullptr;
}

}  // namespace wp::skin
