#pragma once
// skin: the "2010 glossy dark" look. Palette (with runtime accent), a
// per-render-target resource cache (Canvas) and drawing primitives. Every
// coordinate is in DIPs; render targets are created with the window DPI so
// D2D scales everything.
//
// Nothing here allocates per frame once caches are warm: brushes and
// gradient stop collections are cached per render target, geometries
// (icons, 7-segment digits) are cached globally per factory.

#include "gfx.h"

#include <wrl/client.h>

#include <cstdint>
#include <string_view>
#include <unordered_map>

namespace wp::skin {

// ---- colours ----------------------------------------------------------------
constexpr D2D1_COLOR_F rgb(uint32_t rgb, float a = 1.0f) {
    return D2D1_COLOR_F{((rgb >> 16) & 0xFF) / 255.0f, ((rgb >> 8) & 0xFF) / 255.0f, (rgb & 0xFF) / 255.0f, a};
}
constexpr D2D1_COLOR_F argb(uint32_t v) {
    return D2D1_COLOR_F{((v >> 16) & 0xFF) / 255.0f, ((v >> 8) & 0xFF) / 255.0f, (v & 0xFF) / 255.0f,
                        ((v >> 24) & 0xFF) / 255.0f};
}
constexpr D2D1_COLOR_F white(float a) { return D2D1_COLOR_F{1, 1, 1, a}; }
constexpr D2D1_COLOR_F black(float a) { return D2D1_COLOR_F{0, 0, 0, a}; }
D2D1_COLOR_F mix(const D2D1_COLOR_F& a, const D2D1_COLOR_F& b, float t);   // a→b, alpha too
D2D1_COLOR_F alpha(const D2D1_COLOR_F& c, float a);                       // same rgb, new alpha

struct Palette {
    D2D1_COLOR_F body_top, body_bottom;        // window body gradient
    D2D1_COLOR_F gloss;                        // top gloss start (white 16 %)
    D2D1_COLOR_F border, inner_highlight;      // outer 1px border / inner 1px highlight
    D2D1_COLOR_F panel;                        // recessed areas (list background)
    D2D1_COLOR_F accent, accent_deep;
    D2D1_COLOR_F lcd_bg, lcd_lit, lcd_unlit;
    D2D1_COLOR_F text, text2, text_disabled;
    D2D1_COLOR_F sel_top, sel_bottom, hover;
    D2D1_COLOR_F lyric_base, lyric_sung_top, lyric_sung_bottom, lyric_inactive;
    D2D1_COLOR_F error;                        // unplayable rows
};
const Palette& palette();
// Accent as 0xAARRGGBB (alpha ignored). Derives accent_deep, LCD lit colour,
// selection gradient and sung-lyrics gradient. 0 = default cyan #35C2FF.
void set_accent(uint32_t argb_value);
uint32_t accent_argb();
constexpr uint32_t kDefaultAccent = 0xFF35C2FF;

enum class Role : uint8_t {
    Text, Text2, TextDisabled, Accent, AccentDeep, LcdLit, LcdUnlit, Error, White, SelText,
};
D2D1_COLOR_F color(Role r);

// ---- per render-target resource cache -----------------------------------------
class Canvas {
public:
    Canvas() = default;
    Canvas(const Canvas&) = delete;
    Canvas& operator=(const Canvas&) = delete;

    // Bind to a render target; clears caches when it differs from the current.
    void attach(ID2D1RenderTarget* rt);
    void reset();   // drop every device resource (target lost / DPI changed)
    // Call once per frame before drawing (SkinWindow does): trims the caches
    // when unusually many colours/gradients accumulated (animated colours).
    // Never trimmed mid-frame, so brush pointers stay valid for the frame.
    void begin_frame();
    ID2D1RenderTarget* rt() const { return rt_; }

    // Brushes are owned by the cache; never change their opacity/transform.
    ID2D1SolidColorBrush* solid(const D2D1_COLOR_F& c);
    ID2D1LinearGradientBrush* linear(D2D1_POINT_2F a, D2D1_POINT_2F b, const D2D1_COLOR_F& c0,
                                     const D2D1_COLOR_F& c1);
    ID2D1LinearGradientBrush* linear(D2D1_POINT_2F a, D2D1_POINT_2F b, const D2D1_GRADIENT_STOP* stops, int n);
    // Vertical gradient over [top, bottom].
    ID2D1LinearGradientBrush* vgrad(float top, float bottom, const D2D1_COLOR_F& c0, const D2D1_COLOR_F& c1) {
        return linear(D2D1_POINT_2F{0, top}, D2D1_POINT_2F{0, bottom}, c0, c1);
    }
    ID2D1RadialGradientBrush* radial(D2D1_POINT_2F center, D2D1_POINT_2F origin_offset, float rx, float ry,
                                     const D2D1_GRADIENT_STOP* stops, int n);
    // 1 physical px line every 2 px (LCD scanlines), wrapped bitmap brush.
    ID2D1BitmapBrush* scanlines();

private:
    ID2D1GradientStopCollection* stops(const D2D1_GRADIENT_STOP* s, int n, uint64_t key);

    ID2D1RenderTarget* rt_ = nullptr;
    std::unordered_map<uint32_t, Microsoft::WRL::ComPtr<ID2D1SolidColorBrush>> solid_;
    std::unordered_map<uint64_t, Microsoft::WRL::ComPtr<ID2D1LinearGradientBrush>> linear_;
    std::unordered_map<uint64_t, Microsoft::WRL::ComPtr<ID2D1RadialGradientBrush>> radial_;
    Microsoft::WRL::ComPtr<ID2D1BitmapBrush> scan_;
};

// ---- helpers ------------------------------------------------------------------
inline D2D1_RECT_F rect(float l, float t, float r, float b) { return D2D1_RECT_F{l, t, r, b}; }
inline D2D1_RECT_F rect_xywh(float x, float y, float w, float h) { return D2D1_RECT_F{x, y, x + w, y + h}; }
inline D2D1_RECT_F inflate(const D2D1_RECT_F& r, float dx, float dy) {
    return D2D1_RECT_F{r.left - dx, r.top - dy, r.right + dx, r.bottom + dy};
}
inline float width(const D2D1_RECT_F& r) { return r.right - r.left; }
inline float height(const D2D1_RECT_F& r) { return r.bottom - r.top; }
inline bool contains(const D2D1_RECT_F& r, float x, float y) {
    return x >= r.left && x < r.right && y >= r.top && y < r.bottom;
}
inline bool intersects(const D2D1_RECT_F& a, const D2D1_RECT_F& b) {
    return a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
}

enum class BtnState : uint8_t { Normal, Hover, Pressed, Disabled };

// ---- primitives -----------------------------------------------------------------
// Window body: vertical gradient, top gloss (45 %), 1px inner highlight, 1px
// outer border, rounded by `radius`.
void draw_window_body(Canvas& c, const D2D1_RECT_F& r, float radius, bool active = true);
// Recessed dark panel (list background etc.) with inner shadow.
void draw_panel(Canvas& c, const D2D1_RECT_F& r, float radius = 3.0f);
// LCD panel: dark background, physical-pixel scanlines, inner shadow, bevel.
void draw_lcd(Canvas& c, const D2D1_RECT_F& r, float radius = 4.0f);

// Glossy round button inscribed in r. large = chrome play button (accent glow
// on hover; glow extends ~35 % beyond r). Returns the icon colour to use.
D2D1_COLOR_F draw_round_button(Canvas& c, const D2D1_RECT_F& r, BtnState st, bool large = false,
                               bool checked = false);
// Flat button background (transparent until hovered). Returns icon colour.
D2D1_COLOR_F draw_flat_button(Canvas& c, const D2D1_RECT_F& r, BtnState st, bool checked = false);
// Bevelled push button for text ("Add ▾"). Returns text colour.
D2D1_COLOR_F draw_text_button(Canvas& c, const D2D1_RECT_F& r, BtnState st, bool checked = false);
// LED dot (radius in DIPs); lit = accent core + glow.
void draw_led(Canvas& c, D2D1_POINT_2F center, float radius, bool lit);

// Slider: track + accent fill + glossy thumb. bipolar fills from the middle
// (EQ gains, balance). Thumb radius ~= min(thickness of rect)/2 capped at 6.
void draw_slider(Canvas& c, const D2D1_RECT_F& r, bool vertical, float value, BtnState thumb,
                 bool bipolar = false);
// Thumb centre for a slider value (same geometry as draw_slider).
D2D1_POINT_2F slider_thumb_pos(const D2D1_RECT_F& r, bool vertical, float value);
float slider_value_at(const D2D1_RECT_F& r, bool vertical, float x, float y);

// Seek bar: track, played fill with glow, knob when hot, hover marker (<0 = none).
void draw_seekbar(Canvas& c, const D2D1_RECT_F& r, float value, float hover, bool hot, bool enabled = true);

// Thin scrollbar: track rect + thumb rect.
void draw_scrollbar(Canvas& c, const D2D1_RECT_F& track, const D2D1_RECT_F& thumb, BtnState st);

// List row background.
void draw_row(Canvas& c, const D2D1_RECT_F& r, bool selected, bool hover, bool focused = false,
              bool alternate = false);
// Etched separator (dark line + 1px light line), horizontal or vertical.
void draw_separator(Canvas& c, D2D1_POINT_2F a, D2D1_POINT_2F b);

// Tab: active tabs are a raised top-rounded shape with an accent top line.
// Returns the text colour.
D2D1_COLOR_F draw_tab(Canvas& c, const D2D1_RECT_F& r, bool active, bool hover);

// 7-segment display. text may contain 0-9 : . - space and a few letters
// (A b C d E F H L n o P r t U). Height = rect height (shrinks to fit width).
// align: 0 left, 1 centre, 2 right. Returns drawn width.
float draw_7seg(Canvas& c, const D2D1_RECT_F& r, std::wstring_view text, const D2D1_COLOR_F& lit,
                const D2D1_COLOR_F& unlit, int align = 0);
float measure_7seg(float height, std::wstring_view text);

// Spectrum bars (values/peaks 0..1, n bars) in LCD colours with segment gaps.
void draw_spectrum(Canvas& c, const D2D1_RECT_F& r, const float* values, const float* peaks, int n,
                   float gap = 1.0f);

// Marquee text: draws `text` clipped to r, shifted left by `offset` DIPs,
// fading out over `fade` DIPs at an edge where the text is cut.
void draw_marquee(Canvas& c, std::wstring_view text, const D2D1_RECT_F& r, const gfx::TextStyle& style,
                  const D2D1_COLOR_F& color, float offset, float fade = 10.0f);

// ---- vector icons -----------------------------------------------------------------
enum class Icon : uint8_t {
    None,
    Play, Pause, Stop, Prev, Next, Open,
    Playlist, Lyrics, Eq, DesktopLyrics,
    Volume0, Volume1, Volume2, Volume3, Mute,
    RepeatAll, RepeatOne, Shuffle, Sequential,
    Menu, Minimize, Close, MiniMode, Restore,
    Lock, Unlock, Plus, Minus, Search, Gear, Folder, Trash, Sort, Locate,
    Count
};
const wchar_t* icon_name(Icon i);
// Draw icon centred in r; size = edge of the 16-unit design box in DIPs
// (0 = min(w, h)).
void draw_icon(Canvas& c, Icon icon, const D2D1_RECT_F& r, const D2D1_COLOR_F& color, float size = 0);

// Release global geometry caches (factory shutdown).
void shutdown();

}  // namespace wp::skin
