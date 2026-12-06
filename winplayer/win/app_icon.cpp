// App icon: Direct2D renders the disc and the note mask into two WIC bitmaps
// (4x supersampled up to 64 px, 2x up to 128 px), which are composited and
// box-filtered on the CPU (note shadow + white note) and handed to
// CreateIconIndirect with straight alpha. Doing this by hand keeps edges
// smooth and the overlapping note shapes / translucent shadow free of double
// blending without D2D layers or geometry combining, and gives the same
// result on Wine (whose D2D does not antialias and mis-blends translucent
// gradient stops — hence only opaque gradient stops below).
// Geometry is in a 256-unit design box, identical to app_icon.svg, except
// that the rim never gets thinner than ~0.7 px and the inner ring is dropped
// below 24 px.

#include "app_icon.h"

#include "gfx.h"

#include <wincodec.h>
#include <wrl/client.h>

#include <algorithm>
#include <cstdint>
#include <iterator>
#include <vector>

namespace wp {

using Microsoft::WRL::ComPtr;

namespace {

constexpr float kBox = 256.0f;

constexpr D2D1_COLOR_F hex(uint32_t rgb, float a = 1.0f) {
    return D2D1_COLOR_F{((rgb >> 16) & 0xFF) / 255.0f, ((rgb >> 8) & 0xFF) / 255.0f, (rgb & 0xFF) / 255.0f, a};
}

// ---- design (keep in sync with app_icon.svg) --------------------------------
constexpr float kCx = 128, kCy = 128, kR = 120;                       // disc
struct Stop {
    float pos;
    uint32_t rgb;
};
constexpr Stop kBody[] = {{0.0f, 0x0F6CC4}, {0.55f, 0x22A2EC}, {1.0f, 0x48D2FF}};   // top → bottom
constexpr float kGlossCx = 128, kGlossCy = 76, kGlossRx = 94, kGlossRy = 62;
constexpr float kGlossTopAlpha = 0.78f, kGlossBottomAlpha = 0.06f;                  // white
constexpr uint32_t kRimRgb = 0x0A3F7A;
constexpr float kRimW = 5, kRingW = 3, kRingAlpha = 0.30f;
constexpr float kShadowDy = 7;                                         // note shadow offset
constexpr float kShadowAlpha = 0.42f;
constexpr uint32_t kShadowRgb = 0x05305E;
// Eighth note: stem + flag outline (lines and cubic Béziers) and a tilted head.
constexpr D2D1_POINT_2F kStemTop = {128, 52};
constexpr D2D1_POINT_2F kStemTopR = {144, 52};
constexpr D2D1_BEZIER_SEGMENT kFlag[3] = {
    {{147, 82}, {198, 96}, {190, 146}},
    {{188, 158}, {181, 166}, {172, 172}},
    {{186, 134}, {168, 114}, {144, 108}},
};
constexpr D2D1_POINT_2F kStemBottom[2] = {{144, 178}, {128, 178}};
constexpr D2D1_POINT_2F kHead = {109.5f, 178};
constexpr float kHeadRx = 36, kHeadRy = 26, kHeadAngle = -24;

using Pixels = std::vector<uint8_t>;   // premultiplied BGRA, px*px*4

// Render one layer into a premultiplied BGRA buffer of px*px; `draw` gets
// the target with the design-box → pixel transform already set, and the
// final icon scale (pixels per design unit) for size-dependent details.
template <class F>
bool render_layer(int px, float icon_scale, Pixels& out, F&& draw) {
    IWICImagingFactory* wic = gfx::wic();
    ID2D1Factory* d2d = gfx::d2d();
    if (!wic || !d2d) return false;
    ComPtr<IWICBitmap> bmp;
    if (FAILED(wic->CreateBitmap(px, px, GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad, &bmp))) return false;
    const D2D1_RENDER_TARGET_PROPERTIES props = D2D1::RenderTargetProperties(
        D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED), 96.0f, 96.0f);
    ComPtr<ID2D1RenderTarget> rt;
    if (FAILED(d2d->CreateWicBitmapRenderTarget(bmp.Get(), props, &rt))) return false;
    rt->SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
    rt->BeginDraw();
    rt->Clear(D2D1_COLOR_F{0, 0, 0, 0});
    const float s = px / kBox;
    rt->SetTransform(D2D1::Matrix3x2F::Scale(s, s));
    draw(rt.Get(), icon_scale);
    if (FAILED(rt->EndDraw())) return false;
    rt.Reset();

    WICRect all{0, 0, px, px};
    out.assign(static_cast<size_t>(px) * px * 4, 0);
    return SUCCEEDED(bmp->CopyPixels(&all, px * 4, static_cast<UINT>(out.size()), out.data()));
}

ComPtr<ID2D1LinearGradientBrush> linear(ID2D1RenderTarget* rt, D2D1_POINT_2F a, D2D1_POINT_2F b,
                                        const D2D1_GRADIENT_STOP* stops, UINT n) {
    ComPtr<ID2D1GradientStopCollection> coll;
    ComPtr<ID2D1LinearGradientBrush> br;
    if (SUCCEEDED(rt->CreateGradientStopCollection(stops, n, &coll)))
        rt->CreateLinearGradientBrush(D2D1::LinearGradientBrushProperties(a, b), coll.Get(), &br);
    return br;
}

// Body colour at design-box height y (the vertical body gradient).
D2D1_COLOR_F body_at(float y) {
    const float t = std::clamp((y - (kCy - kR)) / (2 * kR), 0.0f, 1.0f);
    size_t i = 0;
    while (i + 2 < std::size(kBody) && t > kBody[i + 1].pos) ++i;
    const float u = (t - kBody[i].pos) / (kBody[i + 1].pos - kBody[i].pos);
    const D2D1_COLOR_F a = hex(kBody[i].rgb), b = hex(kBody[i + 1].rgb);
    return D2D1_COLOR_F{a.r + (b.r - a.r) * u, a.g + (b.g - a.g) * u, a.b + (b.b - a.b) * u, 1.0f};
}

// Gradient stops are all opaque: translucent gradient stops are mis-blended
// by Wine's Direct2D, so the glass highlight (white, fading alpha, over the
// vertical body gradient) is pre-composited into opaque stops.
void draw_disc(ID2D1RenderTarget* rt, float scale) {
    const D2D1_ELLIPSE disc = D2D1::Ellipse(D2D1::Point2F(kCx, kCy), kR, kR);

    D2D1_GRADIENT_STOP body[std::size(kBody)];
    for (size_t i = 0; i < std::size(kBody); ++i) body[i] = {kBody[i].pos, hex(kBody[i].rgb)};
    if (auto br = linear(rt, {0, kCy - kR}, {0, kCy + kR}, body, static_cast<UINT>(std::size(body))))
        rt->FillEllipse(disc, br.Get());

    // Glass highlight over the top half.
    constexpr int kGlossStops = 9;
    D2D1_GRADIENT_STOP gloss[kGlossStops];
    for (int i = 0; i < kGlossStops; ++i) {
        const float t = static_cast<float>(i) / (kGlossStops - 1);
        const float a = kGlossTopAlpha + (kGlossBottomAlpha - kGlossTopAlpha) * t;
        const D2D1_COLOR_F b = body_at(kGlossCy - kGlossRy + 2 * kGlossRy * t);
        gloss[i] = {t, D2D1_COLOR_F{a + (1 - a) * b.r, a + (1 - a) * b.g, a + (1 - a) * b.b, 1.0f}};
    }
    if (auto br = linear(rt, {0, kGlossCy - kGlossRy}, {0, kGlossCy + kGlossRy}, gloss, kGlossStops))
        rt->FillEllipse(D2D1::Ellipse(D2D1::Point2F(kGlossCx, kGlossCy), kGlossRx, kGlossRy), br.Get());

    // Rim: dark outer edge (at least ~0.7 px wide) + light inner ring (from
    // 24 px up). Solid translucent brushes blend correctly everywhere.
    ComPtr<ID2D1SolidColorBrush> rim, ring;
    rt->CreateSolidColorBrush(hex(kRimRgb), &rim);
    rt->CreateSolidColorBrush(hex(0xFFFFFF, kRingAlpha), &ring);
    const float rim_w = std::max(kRimW, 0.7f / scale);
    if (rim) rt->DrawEllipse(D2D1::Ellipse(disc.point, kR - rim_w / 2, kR - rim_w / 2), rim.Get(), rim_w);
    if (ring && scale > 0.09f) {
        const float r = kR - rim_w - kRingW / 2;
        rt->DrawEllipse(D2D1::Ellipse(disc.point, r, r), ring.Get(), kRingW);
    }
}

// Note shapes in opaque white (overlaps are harmless: alpha is the mask).
void draw_note_mask(ID2D1RenderTarget* rt, float scale) {
    ID2D1Factory* f = gfx::d2d();
    ComPtr<ID2D1SolidColorBrush> white;
    rt->CreateSolidColorBrush(hex(0xFFFFFF), &white);
    if (!white) return;
    ComPtr<ID2D1PathGeometry> stem;
    if (SUCCEEDED(f->CreatePathGeometry(&stem))) {
        ComPtr<ID2D1GeometrySink> sink;
        if (SUCCEEDED(stem->Open(&sink))) {
            sink->BeginFigure(kStemTop, D2D1_FIGURE_BEGIN_FILLED);
            sink->AddLine(kStemTopR);
            sink->AddBeziers(kFlag, 3);
            sink->AddLines(kStemBottom, 2);
            sink->EndFigure(D2D1_FIGURE_END_CLOSED);
            if (SUCCEEDED(sink->Close())) rt->FillGeometry(stem.Get(), white.Get());
        }
    }
    D2D1_MATRIX_3X2_F base;
    rt->GetTransform(&base);
    rt->SetTransform(D2D1::Matrix3x2F::Rotation(kHeadAngle, kHead) * base);
    rt->FillEllipse(D2D1::Ellipse(kHead, kHeadRx, kHeadRy), white.Get());
    rt->SetTransform(base);
}

// disc ← shadow(mask shifted down) ← white(mask). All premultiplied.
void composite(int px, Pixels& disc, const Pixels& mask) {
    const int dy = static_cast<int>(kShadowDy * px / kBox + 0.5f);
    const float sr = ((kShadowRgb >> 16) & 0xFF), sg = ((kShadowRgb >> 8) & 0xFF), sb = (kShadowRgb & 0xFF);
    for (int y = 0; y < px; ++y) {
        for (int x = 0; x < px; ++x) {
            uint8_t* d = &disc[(static_cast<size_t>(y) * px + x) * 4];
            float b = d[0], g = d[1], r = d[2], a = d[3];
            if (y - dy >= 0) {
                // Shadow stays inside the disc: scale by the disc's coverage.
                const float m = mask[(static_cast<size_t>(y - dy) * px + x) * 4 + 3] / 255.0f;
                const float sa = m * kShadowAlpha * (a / 255.0f);
                b = sb * sa + b * (1 - sa);
                g = sg * sa + g * (1 - sa);
                r = sr * sa + r * (1 - sa);
            }
            const float na = mask[(static_cast<size_t>(y) * px + x) * 4 + 3] / 255.0f;
            b = 255 * na + b * (1 - na);
            g = 255 * na + g * (1 - na);
            r = 255 * na + r * (1 - na);
            a = 255 * na + a * (1 - na);
            d[0] = static_cast<uint8_t>(b + 0.5f);
            d[1] = static_cast<uint8_t>(g + 0.5f);
            d[2] = static_cast<uint8_t>(r + 0.5f);
            d[3] = static_cast<uint8_t>(a + 0.5f);
        }
    }
}

// Box-filter a premultiplied hi×hi buffer down by `k` (in place → px*px).
void downsample(Pixels& p, int hi, int k) {
    const int px = hi / k;
    const unsigned n = static_cast<unsigned>(k * k);
    for (int y = 0; y < px; ++y) {
        for (int x = 0; x < px; ++x) {
            unsigned sum[4] = {0, 0, 0, 0};
            for (int j = 0; j < k; ++j) {
                const uint8_t* row = &p[(static_cast<size_t>(y * k + j) * hi + x * k) * 4];
                for (int i = 0; i < k * 4; ++i) sum[i & 3] += row[i];
            }
            uint8_t* d = &p[(static_cast<size_t>(y) * px + x) * 4];   // never ahead of the reads
            for (int c = 0; c < 4; ++c) d[c] = static_cast<uint8_t>((sum[c] + n / 2) / n);
        }
    }
    p.resize(static_cast<size_t>(px) * px * 4);
}

}  // namespace

HICON render_app_icon(int px) {
    if (px <= 0 || px > 1024) return nullptr;
    // Supersampled: identical, smooth edges whatever the D2D rasteriser
    // (Wine's does not antialias).
    const int k = px <= 64 ? 4 : px <= 128 ? 2 : 1;
    const int hi = px * k;
    const float icon_scale = px / kBox;
    Pixels disc, mask;
    if (!render_layer(hi, icon_scale, disc, draw_disc) || !render_layer(hi, icon_scale, mask, draw_note_mask))
        return nullptr;
    composite(hi, disc, mask);
    if (k > 1) downsample(disc, hi, k);

    // Colour bitmap: 32 bpp top-down DIB with straight alpha.
    BITMAPV5HEADER bi{};
    bi.bV5Size = sizeof(bi);
    bi.bV5Width = px;
    bi.bV5Height = -px;
    bi.bV5Planes = 1;
    bi.bV5BitCount = 32;
    bi.bV5Compression = BI_BITFIELDS;
    bi.bV5RedMask = 0x00FF0000;
    bi.bV5GreenMask = 0x0000FF00;
    bi.bV5BlueMask = 0x000000FF;
    bi.bV5AlphaMask = 0xFF000000;
    void* bits = nullptr;
    HDC screen = GetDC(nullptr);
    HBITMAP color = CreateDIBSection(screen, reinterpret_cast<BITMAPINFO*>(&bi), DIB_RGB_COLORS, &bits, nullptr, 0);
    ReleaseDC(nullptr, screen);
    if (!color || !bits) {
        if (color) DeleteObject(color);
        return nullptr;
    }
    // AND mask (1 = transparent), for consumers that ignore alpha. Rows are
    // WORD aligned.
    const int stride = ((px + 15) / 16) * 2;
    std::vector<uint8_t> and_bits(static_cast<size_t>(stride) * px, 0);

    uint8_t* dst = static_cast<uint8_t*>(bits);
    for (int y = 0; y < px; ++y) {
        for (int x = 0; x < px; ++x) {
            const size_t i = (static_cast<size_t>(y) * px + x) * 4;
            const unsigned a = disc[i + 3];
            for (int c = 0; c < 3; ++c) {
                // Premultiplied → straight (rounded, clamped).
                const unsigned v = a ? std::min(255u, (disc[i + c] * 255u + a / 2) / a) : 0u;
                dst[i + c] = static_cast<uint8_t>(v);
            }
            dst[i + 3] = static_cast<uint8_t>(a);
            if (a < 128) and_bits[static_cast<size_t>(y) * stride + x / 8] |= static_cast<uint8_t>(0x80 >> (x % 8));
        }
    }
    GdiFlush();
    HBITMAP and_mask = CreateBitmap(px, px, 1, 1, and_bits.data());

    ICONINFO ii{};
    ii.fIcon = TRUE;
    ii.hbmMask = and_mask;
    ii.hbmColor = color;
    HICON icon = and_mask ? CreateIconIndirect(&ii) : nullptr;
    DeleteObject(color);
    if (and_mask) DeleteObject(and_mask);
    return icon;
}

}  // namespace wp
