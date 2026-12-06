#pragma once
// gfx: process-wide Direct2D / DirectWrite / WIC factories, the UI font,
// CJK font fallback, a text-format cache and a small LRU of text layouts.
//
// UI-thread only. All sizes are DIPs (1/96 inch). Factories are created
// lazily on first use; COM must already be initialised (CoInitializeEx) on
// the calling thread before wic() is used.

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <d2d1.h>
#include <dwrite.h>

#include <cstdint>
#include <string>
#include <string_view>

struct IWICImagingFactory;
struct IDWriteFactory2;
struct IDWriteFontFallback;

namespace wp::gfx {

// ---- factories ------------------------------------------------------------
ID2D1Factory* d2d();                 // single-threaded factory
IDWriteFactory* dwrite();            // shared factory
IDWriteFactory2* dwrite2();          // null on systems without DWrite 2 (old Wine)
IWICImagingFactory* wic();           // null if COM is not initialised
IDWriteFontFallback* font_fallback();// custom CJK fallback, or null if unsupported
ID2D1StrokeStyle* round_stroke();    // round caps + round joins (icons)

// Releases every cached object (call skin::shutdown() first, then this,
// before CoUninitialize at exit).
void shutdown();

// ---- fonts ----------------------------------------------------------------
// UI font family: env WP_FONT if set, else "Microsoft YaHei UI" (or the first
// installed of a short list of alternatives when YaHei is missing).
const wchar_t* ui_font();
// Override at runtime (empty = default). Clears the format/layout caches.
void set_ui_font(const std::wstring& family);

inline constexpr float pt(float points) { return points * 96.0f / 72.0f; }

// Everything that selects an IDWriteTextFormat. Compare by value.
struct TextStyle {
    float size = pt(9);                                     // DIPs
    DWRITE_FONT_WEIGHT weight = DWRITE_FONT_WEIGHT_NORMAL;
    DWRITE_FONT_STYLE style = DWRITE_FONT_STYLE_NORMAL;
    DWRITE_TEXT_ALIGNMENT align = DWRITE_TEXT_ALIGNMENT_LEADING;
    DWRITE_PARAGRAPH_ALIGNMENT valign = DWRITE_PARAGRAPH_ALIGNMENT_CENTER;
    bool ellipsis = true;    // trim with "…" when wider than the box
    bool wrap = false;       // word wrapping
    const wchar_t* family = nullptr;   // null = ui_font(); must outlive the cache

    TextStyle() = default;
    explicit TextStyle(float size_dips, DWRITE_FONT_WEIGHT w = DWRITE_FONT_WEIGHT_NORMAL,
                       DWRITE_TEXT_ALIGNMENT a = DWRITE_TEXT_ALIGNMENT_LEADING)
        : size(size_dips), weight(w), align(a) {}
    TextStyle& bold(DWRITE_FONT_WEIGHT w = DWRITE_FONT_WEIGHT_BOLD) { weight = w; return *this; }
    TextStyle& center() { align = DWRITE_TEXT_ALIGNMENT_CENTER; return *this; }
    TextStyle& right() { align = DWRITE_TEXT_ALIGNMENT_TRAILING; return *this; }
    TextStyle& top() { valign = DWRITE_PARAGRAPH_ALIGNMENT_NEAR; return *this; }
    TextStyle& wrapping(bool on = true) { wrap = on; return *this; }
    TextStyle& no_ellipsis() { ellipsis = false; return *this; }
};
bool operator==(const TextStyle& a, const TextStyle& b);

// Cached format (never released until shutdown()/set_ui_font()). The custom
// font fallback is applied when IDWriteTextFormat1 is available.
IDWriteTextFormat* format(const TextStyle& s);

// Cached layout for (text, format, box). Small LRU (256 entries): repeated
// draws of the same string cost no allocation. The pointer stays valid until
// at least 255 other distinct layouts were requested.
IDWriteTextLayout* layout(std::wstring_view text, IDWriteTextFormat* fmt, float max_w, float max_h);

// Draw text inside `rect` (uses the layout cache; ellipsis/wrap per style).
void draw_text(ID2D1RenderTarget* rt, std::wstring_view text, const D2D1_RECT_F& rect,
               const TextStyle& style, ID2D1Brush* brush);
void draw_text(ID2D1RenderTarget* rt, std::wstring_view text, const D2D1_RECT_F& rect,
               IDWriteTextFormat* fmt, ID2D1Brush* brush);

// Size of the laid-out text (width includes trailing whitespace).
D2D1_SIZE_F measure_text(std::wstring_view text, const TextStyle& style, float max_w = 100000.0f);

}  // namespace wp::gfx
