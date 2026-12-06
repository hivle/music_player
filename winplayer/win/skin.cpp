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
    p.body_top = rgb(0x2B3139);
    p.body_bottom = rgb(0x161A1F);
    p.gloss = white(0.16f);
    p.border = rgb(0x0A0C0F);
    p.inner_highlight = white(0.09f);
    p.panel = rgb(0x0E1216);
    p.accent = rgb(0x35C2FF);
    p.accent_deep = rgb(0x1E7FD8);
    p.lcd_bg = rgb(0x07131C);
    p.lcd_lit = rgb(0x7FE3FF);
    p.lcd_unlit = rgb(0x12303F);
    p.text = rgb(0xE8EEF4);
    p.text2 = rgb(0x9AA7B4);
    p.text_disabled = rgb(0x5A6672);
    p.sel_top = rgb(0x2E7BD6);
    p.sel_bottom = rgb(0x1A5DB0);
    p.hover = white(0.06f);
    p.lyric_base = rgb(0xFFFFFF);
    p.lyric_sung_top = rgb(0x7FE3FF);
    p.lyric_sung_bottom = rgb(0x35C2FF);
    p.lyric_inactive = rgb(0x8C99A6);
    p.error = rgb(0xE2625B);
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
        p.lcd_lit = mix(a, white(1), 0.42f);
        p.lcd_unlit = mix(p.lcd_bg, a, 0.13f);
        p.sel_top = mix(a, black(1), 0.22f);
        p.sel_bottom = mix(a, black(1), 0.45f);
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

D2D1_ROUNDED_RECT rr(const D2D1_RECT_F& r, float rad) {
    rad = std::max(0.0f, std::min(rad, std::min(width(r), height(r)) * 0.5f));
    return D2D1_ROUNDED_RECT{r, rad, rad};
}

D2D1_ELLIPSE ell(float cx, float cy, float rx, float ry) { return D2D1_ELLIPSE{D2D1_POINT_2F{cx, cy}, rx, ry}; }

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
// body / panels
// =============================================================================

void draw_window_body(Canvas& c, const D2D1_RECT_F& r, float radius, bool active) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const Palette& p = g_palette;
    rt->FillRoundedRectangle(rr(r, radius), c.vgrad(r.top, r.bottom, p.body_top, p.body_bottom));
    const float gh = height(r) * 0.45f;
    const D2D1_RECT_F g = rect(r.left, r.top, r.right, r.top + gh);
    rt->FillRoundedRectangle(rr(g, radius), c.vgrad(g.top, g.bottom, active ? p.gloss : alpha(p.gloss, p.gloss.a * 0.6f),
                                                    white(0)));
    rt->DrawRoundedRectangle(rr(inflate(r, -1.5f, -1.5f), radius - 1.5f), c.solid(p.inner_highlight), 1.0f);
    rt->DrawRoundedRectangle(rr(inflate(r, -0.5f, -0.5f), radius - 0.5f), c.solid(p.border), 1.0f);
}

void draw_panel(Canvas& c, const D2D1_RECT_F& r, float radius) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const Palette& p = g_palette;
    rt->FillRoundedRectangle(rr(rect(r.left, r.top + 1, r.right, r.bottom + 1), radius), c.solid(white(0.06f)));
    rt->FillRoundedRectangle(rr(r, radius), c.solid(p.panel));
    rt->FillRoundedRectangle(rr(rect(r.left, r.top, r.right, r.top + 5), radius),
                             c.vgrad(r.top, r.top + 5, black(0.35f), black(0)));
    rt->DrawRoundedRectangle(rr(inflate(r, -0.5f, -0.5f), radius), c.solid(black(0.55f)), 1.0f);
}

void draw_lcd(Canvas& c, const D2D1_RECT_F& r, float radius) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const Palette& p = g_palette;
    // Bevel: light line under the panel, then the panel itself.
    rt->FillRoundedRectangle(rr(rect(r.left, r.top + 1, r.right, r.bottom + 1), radius), c.solid(white(0.08f)));
    const D2D1_ROUNDED_RECT body = rr(r, radius);
    rt->FillRoundedRectangle(body, c.solid(p.lcd_bg));
    // Faint accent wash from the bottom (back-light).
    rt->FillRoundedRectangle(body, c.vgrad(r.top, r.bottom, alpha(p.accent, 0.0f), alpha(p.accent, 0.05f)));
    if (ID2D1BitmapBrush* sl = c.scanlines()) rt->FillRoundedRectangle(body, sl);
    // Inner shadow (top + left).
    rt->FillRoundedRectangle(rr(rect(r.left, r.top, r.right, r.top + 6), radius),
                             c.vgrad(r.top, r.top + 6, black(0.55f), black(0)));
    rt->FillRoundedRectangle(rr(rect(r.left, r.top, r.left + 4, r.bottom), radius),
                             c.linear(P(r.left, 0), P(r.left + 4, 0), black(0.35f), black(0)));
    // Glass reflection on the upper half.
    rt->FillRoundedRectangle(rr(rect(r.left + 1, r.top + 1, r.right - 1, r.top + height(r) * 0.42f), radius),
                             c.vgrad(r.top, r.top + height(r) * 0.42f, white(0.045f), white(0.01f)));
    rt->DrawRoundedRectangle(rr(inflate(r, -0.5f, -0.5f), radius - 0.5f), c.solid(black(0.7f)), 1.0f);
}

// =============================================================================
// buttons
// =============================================================================

D2D1_COLOR_F draw_round_button(Canvas& c, const D2D1_RECT_F& r, BtnState st, bool large, bool checked) {
    ID2D1RenderTarget* rt = c.rt();
    const Palette& p = g_palette;
    if (!rt) return p.text;
    const float cx = (r.left + r.right) * 0.5f, cy = (r.top + r.bottom) * 0.5f;
    const float R = std::min(width(r), height(r)) * 0.5f;
    if (large) {
        if (st == BtnState::Hover || st == BtnState::Pressed || checked) {
            const float a = st == BtnState::Pressed ? 0.35f : 0.55f;
            const D2D1_GRADIENT_STOP gs[3] = {{0.0f, alpha(p.accent, a)}, {0.70f, alpha(p.accent, a * 0.75f)},
                                              {1.0f, alpha(p.accent, 0)}};
            const float gr = R * 1.38f;
            rt->FillEllipse(ell(cx, cy, gr, gr), c.radial(P(cx, cy), P(0, 0), gr, gr, gs, 3));
        }
        rt->FillEllipse(ell(cx, cy + 1, R, R), c.solid(white(0.07f)));   // bevel under
        rt->FillEllipse(ell(cx, cy, R, R), c.solid(rgb(0x050709)));
        // Metal bezel.
        rt->FillEllipse(ell(cx, cy, R - 1, R - 1), c.vgrad(cy - R, cy + R, rgb(0xB9C3CC), rgb(0x2B323A)));
        const float rb = R - 2.6f;
        const bool down = st == BtnState::Pressed;
        const bool hot = st == BtnState::Hover;
        D2D1_GRADIENT_STOP body[4] = {
            {0.0f, down ? rgb(0xC5CED6) : (hot ? rgb(0xFFFFFF) : rgb(0xF4F7FA))},
            {0.45f, down ? rgb(0x8E9AA6) : (hot ? rgb(0xD6DEE5) : rgb(0xC9D2DA))},
            {0.85f, down ? rgb(0x4C5864) : rgb(0x6E7C89)},
            {1.0f, down ? rgb(0x2C3640) : rgb(0x3E4A56)},
        };
        if (st == BtnState::Disabled) {
            body[0].color = rgb(0x8A939C);
            body[1].color = rgb(0x6A737C);
            body[2].color = rgb(0x464E56);
            body[3].color = rgb(0x30363C);
        }
        rt->FillEllipse(ell(cx, cy, rb, rb), c.radial(P(cx, cy - rb * 0.35f), P(0, 0), rb * 1.25f, rb * 1.35f, body, 4));
        // Accent reflection at the bottom.
        const D2D1_GRADIENT_STOP refl[2] = {{0.0f, alpha(p.accent, down ? 0.25f : 0.45f)}, {1.0f, alpha(p.accent, 0)}};
        rt->FillEllipse(ell(cx, cy + rb * 0.55f, rb * 0.62f, rb * 0.32f),
                        c.radial(P(cx, cy + rb * 0.62f), P(0, 0), rb * 0.62f, rb * 0.36f, refl, 2));
        // Elliptical gloss on the upper half.
        rt->FillEllipse(ell(cx, cy - rb * 0.42f, rb * 0.72f, rb * 0.47f),
                        c.vgrad(cy - rb * 0.89f, cy + rb * 0.05f, white(down ? 0.45f : 0.85f), white(0.05f)));
        rt->DrawEllipse(ell(cx, cy, rb, rb), c.solid(black(0.45f)), 1.0f);
        return st == BtnState::Disabled ? rgb(0x2A3038) : rgb(0x15202B);
    }

    // Small glossy button.
    rt->FillEllipse(ell(cx, cy + 1, R, R), c.solid(white(0.07f)));
    rt->FillEllipse(ell(cx, cy, R, R), c.solid(rgb(0x07090B)));
    D2D1_COLOR_F top = rgb(0x5A6571), mid = rgb(0x2C333B), bot = rgb(0x1A1F25);
    switch (st) {
        case BtnState::Hover: top = rgb(0x6E7B88); mid = rgb(0x36404A); bot = rgb(0x20272E); break;
        case BtnState::Pressed: top = rgb(0x171B20); mid = rgb(0x222930); bot = rgb(0x353E48); break;
        case BtnState::Disabled: top = rgb(0x3A424A); mid = rgb(0x262C32); bot = rgb(0x1D2227); break;
        default: break;
    }
    const float rb = R - 1;
    const D2D1_GRADIENT_STOP gs[3] = {{0.0f, top}, {0.5f, mid}, {1.0f, bot}};
    rt->FillEllipse(ell(cx, cy, rb, rb), c.linear(P(0, cy - rb), P(0, cy + rb), gs, 3));
    if (st != BtnState::Pressed && st != BtnState::Disabled) {
        rt->FillEllipse(ell(cx, cy - rb * 0.42f, rb * 0.74f, rb * 0.48f),
                        c.vgrad(cy - rb * 0.9f, cy + rb * 0.06f, white(0.36f), white(0.03f)));
    }
    if (st == BtnState::Pressed) {
        const D2D1_GRADIENT_STOP glow[2] = {{0.0f, alpha(p.accent, 0.35f)}, {1.0f, alpha(p.accent, 0)}};
        rt->FillEllipse(ell(cx, cy + rb * 0.35f, rb * 0.7f, rb * 0.5f),
                        c.radial(P(cx, cy + rb * 0.45f), P(0, 0), rb * 0.75f, rb * 0.55f, glow, 2));
        rt->DrawEllipse(ell(cx, cy, rb - 0.5f, rb - 0.5f), c.solid(alpha(p.accent, 0.9f)), 1.0f);
        return p.accent;
    }
    if (st == BtnState::Hover || checked)
        rt->DrawEllipse(ell(cx, cy, rb - 0.5f, rb - 0.5f), c.solid(alpha(p.accent, 0.65f)), 1.0f);
    else
        rt->DrawEllipse(ell(cx, cy, rb - 0.5f, rb - 0.5f), c.solid(white(0.10f)), 1.0f);
    if (st == BtnState::Disabled) return p.text_disabled;
    if (checked) return p.accent;
    return st == BtnState::Hover ? white(1) : p.text;
}

D2D1_COLOR_F draw_flat_button(Canvas& c, const D2D1_RECT_F& r, BtnState st, bool checked) {
    ID2D1RenderTarget* rt = c.rt();
    const Palette& p = g_palette;
    if (!rt) return p.text2;
    const D2D1_ROUNDED_RECT b = rr(inflate(r, -0.5f, -0.5f), 3.0f);
    if (st == BtnState::Hover) {
        rt->FillRoundedRectangle(b, c.vgrad(r.top, r.bottom, white(0.13f), white(0.05f)));
        rt->DrawRoundedRectangle(b, c.solid(white(0.12f)), 1.0f);
    } else if (st == BtnState::Pressed) {
        rt->FillRoundedRectangle(b, c.solid(black(0.32f)));
        rt->DrawRoundedRectangle(b, c.solid(black(0.45f)), 1.0f);
    }
    if (st == BtnState::Disabled) return p.text_disabled;
    if (checked) return st == BtnState::Hover ? mix(p.accent, white(1), 0.3f) : p.accent;
    return st == BtnState::Normal ? p.text2 : p.text;
}

D2D1_COLOR_F draw_text_button(Canvas& c, const D2D1_RECT_F& r, BtnState st, bool checked) {
    ID2D1RenderTarget* rt = c.rt();
    const Palette& p = g_palette;
    if (!rt) return p.text;
    D2D1_COLOR_F top = rgb(0x3D4651), bot = rgb(0x242A31);
    if (checked) {
        top = mix(p.accent_deep, white(1), 0.1f);
        bot = mix(p.accent_deep, black(1), 0.35f);
    }
    if (st == BtnState::Hover) {
        top = mix(top, white(1), 0.18f);
        bot = mix(bot, white(1), 0.08f);
    } else if (st == BtnState::Pressed) {
        std::swap(top, bot);
        top = mix(top, black(1), 0.25f);
    } else if (st == BtnState::Disabled) {
        top = rgb(0x2C3238);
        bot = rgb(0x22272C);
    }
    const D2D1_ROUNDED_RECT o = rr(inflate(r, -0.5f, -0.5f), 3.0f);
    rt->FillRoundedRectangle(o, c.vgrad(r.top, r.bottom, top, bot));
    if (st != BtnState::Pressed)
        rt->FillRoundedRectangle(rr(rect(r.left + 1, r.top + 1, r.right - 1, r.top + height(r) * 0.5f), 2.5f),
                                 c.solid(white(0.06f)));
    rt->DrawRoundedRectangle(rr(inflate(r, -1.5f, -1.5f), 2.0f), c.solid(white(st == BtnState::Pressed ? 0.03f : 0.09f)),
                             1.0f);
    rt->DrawRoundedRectangle(o, c.solid(p.border), 1.0f);
    if (st == BtnState::Hover)   // faint accent rim, like the round buttons
        rt->DrawRoundedRectangle(rr(inflate(r, -1.0f, -1.0f), 2.5f), c.solid(alpha(p.accent, 0.35f)), 1.0f);
    if (st == BtnState::Disabled) return p.text_disabled;
    return checked || st == BtnState::Hover ? white(1) : p.text;
}

void draw_led(Canvas& c, D2D1_POINT_2F ctr, float radius, bool lit) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const Palette& p = g_palette;
    if (lit) {
        const float gr = radius * 3.2f;
        const D2D1_GRADIENT_STOP gs[2] = {{0.0f, alpha(p.accent, 0.55f)}, {1.0f, alpha(p.accent, 0)}};
        rt->FillEllipse(ell(ctr.x, ctr.y, gr, gr), c.radial(ctr, P(0, 0), gr, gr, gs, 2));
        rt->FillEllipse(ell(ctr.x, ctr.y, radius + 0.5f, radius + 0.5f), c.solid(mix(p.accent_deep, black(1), 0.3f)));
        rt->FillEllipse(ell(ctr.x, ctr.y, radius, radius), c.solid(mix(p.accent, white(1), 0.35f)));
        rt->FillEllipse(ell(ctr.x - radius * 0.3f, ctr.y - radius * 0.35f, radius * 0.45f, radius * 0.35f),
                        c.solid(white(0.8f)));
    } else {
        rt->FillEllipse(ell(ctr.x, ctr.y, radius + 0.5f, radius + 0.5f), c.solid(black(0.7f)));
        rt->FillEllipse(ell(ctr.x, ctr.y, radius, radius), c.solid(rgb(0x1A232B)));
        rt->FillEllipse(ell(ctr.x - radius * 0.3f, ctr.y - radius * 0.35f, radius * 0.45f, radius * 0.35f),
                        c.solid(white(0.12f)));
    }
}

// =============================================================================
// sliders / seek / scroll
// =============================================================================

namespace {
float thumb_radius(const D2D1_RECT_F& r, bool vertical) {
    const float cross = vertical ? width(r) : height(r);
    return std::max(3.0f, std::min(6.0f, cross * 0.5f));
}

void draw_thumb(Canvas& c, float x, float y, float R, BtnState st) {
    ID2D1RenderTarget* rt = c.rt();
    const Palette& p = g_palette;
    if (st == BtnState::Hover || st == BtnState::Pressed) {
        const D2D1_GRADIENT_STOP gs[2] = {{0.0f, alpha(p.accent, 0.45f)}, {1.0f, alpha(p.accent, 0)}};
        const float gr = R * 1.9f;
        rt->FillEllipse(ell(x, y, gr, gr), c.radial(P(x, y), P(0, 0), gr, gr, gs, 2));
    }
    rt->FillEllipse(ell(x, y + 0.6f, R, R), c.solid(black(0.5f)));
    rt->FillEllipse(ell(x, y, R, R), c.solid(rgb(0x0A0D10)));
    D2D1_GRADIENT_STOP body[3] = {{0.0f, rgb(0xFFFFFF)}, {0.55f, rgb(0xC3CCD5)}, {1.0f, rgb(0x6F7B87)}};
    if (st == BtnState::Pressed) {
        body[0].color = rgb(0xD5DDE4);
        body[1].color = rgb(0x9AA6B2);
        body[2].color = rgb(0x56616C);
    } else if (st == BtnState::Disabled) {
        body[0].color = rgb(0x7A838C);
        body[1].color = rgb(0x5A626A);
        body[2].color = rgb(0x3A4148);
    }
    const float rb = R - 1;
    rt->FillEllipse(ell(x, y, rb, rb), c.radial(P(x - rb * 0.25f, y - rb * 0.35f), P(0, 0), rb * 1.4f, rb * 1.4f, body, 3));
    if (st == BtnState::Hover || st == BtnState::Pressed)
        rt->FillEllipse(ell(x, y, std::max(1.2f, rb * 0.32f), std::max(1.2f, rb * 0.32f)), c.solid(p.accent));
}
}  // namespace

D2D1_POINT_2F slider_thumb_pos(const D2D1_RECT_F& r, bool vertical, float v) {
    v = std::clamp(v, 0.0f, 1.0f);
    const float tr = thumb_radius(r, vertical);
    if (vertical) return P((r.left + r.right) * 0.5f, r.bottom - tr - v * (height(r) - 2 * tr));
    return P(r.left + tr + v * (width(r) - 2 * tr), (r.top + r.bottom) * 0.5f);
}

float slider_value_at(const D2D1_RECT_F& r, bool vertical, float x, float y) {
    const float tr = thumb_radius(r, vertical);
    float v = vertical ? (r.bottom - tr - y) / std::max(1.0f, height(r) - 2 * tr)
                       : (x - r.left - tr) / std::max(1.0f, width(r) - 2 * tr);
    return std::clamp(v, 0.0f, 1.0f);
}

void draw_slider(Canvas& c, const D2D1_RECT_F& r, bool vertical, float value, BtnState st, bool bipolar) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const Palette& p = g_palette;
    const float tr = thumb_radius(r, vertical);
    const float th = 4.0f;
    const D2D1_POINT_2F t = slider_thumb_pos(r, vertical, value);
    const D2D1_POINT_2F z = slider_thumb_pos(r, vertical, bipolar ? 0.5f : 0.0f);
    D2D1_RECT_F track, fill;
    if (vertical) {
        const float cx = (r.left + r.right) * 0.5f;
        track = rect(cx - th / 2, r.top + tr - 1, cx + th / 2, r.bottom - tr + 1);
        fill = rect(track.left, std::min(t.y, z.y), track.right, std::max(t.y, z.y));
    } else {
        const float cy = (r.top + r.bottom) * 0.5f;
        track = rect(r.left + tr - 1, cy - th / 2, r.right - tr + 1, cy + th / 2);
        fill = rect(std::min(t.x, z.x), track.top, std::max(t.x, z.x), track.bottom);
    }
    rt->FillRoundedRectangle(rr(rect(track.left, track.top + 1, track.right, track.bottom + 1), th / 2),
                             c.solid(white(0.07f)));
    rt->FillRoundedRectangle(rr(track, th / 2), c.solid(rgb(0x05080B)));
    if (bipolar) {
        // Centre tick.
        if (vertical)
            rt->FillRectangle(rect(track.left - 3, z.y - 0.5f, track.right + 3, z.y + 0.5f), c.solid(white(0.18f)));
        else
            rt->FillRectangle(rect(z.x - 0.5f, track.top - 3, z.x + 0.5f, track.bottom + 3), c.solid(white(0.18f)));
    }
    const bool en = st != BtnState::Disabled;
    if ((vertical ? height(fill) : width(fill)) > 0.1f) {
        ID2D1Brush* fb = vertical ? static_cast<ID2D1Brush*>(c.vgrad(track.bottom, track.top, p.accent_deep, p.accent))
                                  : static_cast<ID2D1Brush*>(c.linear(P(track.left, 0), P(track.right, 0),
                                                                      p.accent_deep, p.accent));
        if (!en) fb = c.solid(rgb(0x3A4450));
        rt->FillRoundedRectangle(rr(fill, th / 2), fb);
        if (en) {
            const D2D1_RECT_F hl = vertical ? rect(fill.left + 0.5f, fill.top, fill.left + 1.5f, fill.bottom)
                                            : rect(fill.left, fill.top + 0.5f, fill.right, fill.top + 1.5f);
            rt->FillRectangle(hl, c.solid(white(0.30f)));
        }
    }
    rt->DrawRoundedRectangle(rr(track, th / 2), c.solid(black(0.6f)), 1.0f);
    draw_thumb(c, t.x, t.y, tr, st);
}

void draw_seekbar(Canvas& c, const D2D1_RECT_F& r, float value, float hover, bool hot, bool enabled) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const Palette& p = g_palette;
    value = std::clamp(value, 0.0f, 1.0f);
    const float th = hot ? 5.0f : 4.0f;
    const float cy = (r.top + r.bottom) * 0.5f;
    const float kr = std::min(6.0f, height(r) * 0.5f);
    const D2D1_RECT_F track = rect(r.left + 1, cy - th / 2, r.right - 1, cy + th / 2);
    rt->FillRoundedRectangle(rr(rect(track.left, track.top + 1, track.right, track.bottom + 1), th / 2),
                             c.solid(white(0.07f)));
    rt->FillRoundedRectangle(rr(track, th / 2), c.solid(rgb(0x05080B)));
    const float x = track.left + value * width(track);
    if (enabled && x > track.left + 0.2f) {
        const D2D1_RECT_F fill = rect(track.left, track.top, x, track.bottom);
        rt->FillRoundedRectangle(rr(inflate(fill, 1.5f, 2.0f), th), c.solid(alpha(p.accent, 0.16f)));
        rt->FillRoundedRectangle(rr(fill, th / 2), c.linear(P(track.left, 0), P(std::max(x, track.left + 1), 0),
                                                            p.accent_deep, p.accent));
        rt->FillRectangle(rect(fill.left + 1, fill.top + 0.5f, fill.right - 1, fill.top + 1.5f), c.solid(white(0.35f)));
    }
    rt->DrawRoundedRectangle(rr(track, th / 2), c.solid(black(0.6f)), 1.0f);
    if (enabled && hover >= 0) {
        const float hx = track.left + std::clamp(hover, 0.0f, 1.0f) * width(track);
        rt->FillRectangle(rect(hx - 0.5f, track.top - 3, hx + 0.5f, track.bottom + 3), c.solid(white(0.6f)));
    }
    if (enabled && hot) draw_thumb(c, std::clamp(x, track.left + kr - 1, track.right - kr + 1), cy, kr, BtnState::Hover);
}

void draw_scrollbar(Canvas& c, const D2D1_RECT_F& track, const D2D1_RECT_F& thumb, BtnState st) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const Palette& p = g_palette;
    const float rad = std::min(width(track), height(track)) * 0.5f;
    rt->FillRoundedRectangle(rr(track, rad), c.solid(black(0.28f)));
    D2D1_COLOR_F tc = white(0.20f);
    if (st == BtnState::Hover) tc = white(0.32f);
    if (st == BtnState::Pressed) tc = alpha(p.accent, 0.75f);
    if (st == BtnState::Disabled) tc = white(0.08f);
    rt->FillRoundedRectangle(rr(thumb, std::min(width(thumb), height(thumb)) * 0.5f), c.solid(tc));
}

void draw_row(Canvas& c, const D2D1_RECT_F& r, bool selected, bool hover, bool focused, bool alternate) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const Palette& p = g_palette;
    if (selected) {
        rt->FillRectangle(r, c.vgrad(r.top, r.bottom, p.sel_top, p.sel_bottom));
        rt->FillRectangle(rect(r.left, r.top, r.right, r.top + 1), c.solid(white(0.18f)));
        rt->FillRectangle(rect(r.left, r.bottom - 1, r.right, r.bottom), c.solid(black(0.25f)));
        if (hover) rt->FillRectangle(r, c.solid(white(0.05f)));
    } else {
        if (alternate) rt->FillRectangle(r, c.solid(white(0.022f)));
        if (hover) rt->FillRectangle(r, c.solid(p.hover));
    }
    if (focused) rt->DrawRectangle(inflate(r, -0.5f, -0.5f), c.solid(white(0.28f)), 1.0f);
}

void draw_separator(Canvas& c, D2D1_POINT_2F a, D2D1_POINT_2F b) {
    ID2D1RenderTarget* rt = c.rt();
    if (!rt) return;
    const bool vertical = std::fabs(a.x - b.x) < std::fabs(a.y - b.y);
    if (vertical) {
        const float x = snap(rt, a.x);
        rt->FillRectangle(rect(x, a.y, x + 1, b.y), c.solid(black(0.5f)));
        rt->FillRectangle(rect(x + 1, a.y, x + 2, b.y), c.solid(white(0.06f)));
    } else {
        const float y = snap(rt, a.y);
        rt->FillRectangle(rect(a.x, y, b.x, y + 1), c.solid(black(0.5f)));
        rt->FillRectangle(rect(a.x, y + 1, b.x, y + 2), c.solid(white(0.06f)));
    }
}

D2D1_COLOR_F draw_tab(Canvas& c, const D2D1_RECT_F& r, bool active, bool hover) {
    ID2D1RenderTarget* rt = c.rt();
    const Palette& p = g_palette;
    if (!rt) return p.text2;
    if (active) {
        rt->PushAxisAlignedClip(r, D2D1_ANTIALIAS_MODE_ALIASED);
        const D2D1_RECT_F s = rect(r.left, r.top, r.right, r.bottom + 6);
        rt->FillRoundedRectangle(rr(s, 4.0f), c.vgrad(r.top, r.bottom, rgb(0x3C4651), rgb(0x262C33)));
        rt->DrawRoundedRectangle(rr(inflate(s, -1.5f, -1.5f), 3.0f), c.solid(white(0.08f)), 1.0f);
        rt->DrawRoundedRectangle(rr(inflate(s, -0.5f, -0.5f), 4.0f), c.solid(p.border), 1.0f);
        rt->FillRectangle(rect(r.left + 3, r.top + 1, r.right - 3, r.top + 2.5f), c.solid(p.accent));
        rt->PopAxisAlignedClip();
        return p.text;
    }
    if (hover) {
        rt->PushAxisAlignedClip(r, D2D1_ANTIALIAS_MODE_ALIASED);
        rt->FillRoundedRectangle(rr(rect(r.left, r.top, r.right, r.bottom + 6), 4.0f), c.solid(white(0.07f)));
        rt->PopAxisAlignedClip();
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
    const D2D1_GRADIENT_STOP ls[3] = {{0.0f, mix(lit, white(1), 0.35f)}, {0.5f, lit}, {1.0f, mix(lit, black(1), 0.12f)}};
    ID2D1Brush* glow = c.solid(alpha(lit, 0.16f));
    ID2D1Brush* off = c.solid(unlit);
    for (wchar_t ch : text) {
        const D2D1_MATRIX_3X2_F m = skew * D2D1::Matrix3x2F::Scale(h, h) * D2D1::Matrix3x2F::Translation(x, y) * old;
        rt->SetTransform(m);
        ID2D1Brush* on = c.linear(P(0, 0), P(0, 1), ls, 3);   // unit space
        if (ch == L':' || ch == L';') {
            if (s.colon) {
                if (ch == L':') {
                    rt->DrawGeometry(s.colon.Get(), glow, 0.07f);
                    rt->FillGeometry(s.colon.Get(), on);
                } else {
                    rt->FillGeometry(s.colon.Get(), off);
                }
            }
        } else if (ch == L'.') {
            if (s.dot) rt->FillGeometry(s.dot.Get(), on);
        } else {
            const int mask = seg_mask(ch);
            if (ID2D1PathGeometry* u = seg_group(~mask & 0x7F)) rt->FillGeometry(u, off);
            if (ID2D1PathGeometry* l = seg_group(mask)) {
                rt->DrawGeometry(l, glow, 0.08f);
                rt->FillGeometry(l, on);
            }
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
