#include "gfx.h"

#include <dwrite_2.h>
#include <wincodec.h>
#include <wrl/client.h>

#include <algorithm>
#include <cstdlib>
#include <cwchar>
#include <vector>

using Microsoft::WRL::ComPtr;

namespace wp::gfx {

namespace {

struct FormatEntry {
    TextStyle key;
    std::wstring family;   // resolved family (key.family may be null)
    ComPtr<IDWriteTextFormat> fmt;
};

struct LayoutEntry {
    uint64_t hash = 0;
    std::wstring text;
    IDWriteTextFormat* fmt = nullptr;
    float w = 0, h = 0;
    ComPtr<IDWriteTextLayout> layout;
    uint64_t stamp = 0;
};

constexpr size_t kLayoutCapacity = 256;

struct State {
    ComPtr<ID2D1Factory> d2d;
    ComPtr<IDWriteFactory> dw;
    ComPtr<IDWriteFactory2> dw2;
    bool dw2_tried = false;
    ComPtr<IWICImagingFactory> wic;
    ComPtr<IDWriteFontFallback> fallback;
    bool fallback_tried = false;
    ComPtr<ID2D1StrokeStyle> round_stroke;
    std::wstring family;
    bool family_resolved = false;
    std::wstring locale;
    std::vector<FormatEntry> formats;
    std::vector<LayoutEntry> layouts;
    uint64_t clock = 0;
};

// Intentionally leaked: avoids releasing COM objects from static destructors
// after COM/DLL teardown. shutdown() releases everything explicitly.
State& S() {
    static State* s = new State;
    return *s;
}

bool family_installed(const wchar_t* name) {
    IDWriteFactory* f = dwrite();
    if (!f) return false;
    ComPtr<IDWriteFontCollection> sys;
    if (FAILED(f->GetSystemFontCollection(&sys, FALSE)) || !sys) return false;
    UINT32 idx = 0;
    BOOL exists = FALSE;
    return SUCCEEDED(sys->FindFamilyName(name, &idx, &exists)) && exists;
}

uint64_t hash_text(std::wstring_view t) {
    uint64_t h = 1469598103934665603ull;
    for (wchar_t c : t) {
        h ^= static_cast<uint16_t>(c);
        h *= 1099511628211ull;
    }
    return h;
}

bool same_family(const wchar_t* a, const wchar_t* b) {
    if (a == b) return true;
    if (!a || !b) return false;
    return std::wcscmp(a, b) == 0;
}

void clear_text_caches() {
    State& s = S();
    s.layouts.clear();
    s.formats.clear();
}

// ---- font fallback ------------------------------------------------------------

const WCHAR* const kCjkFamilies[] = {L"Microsoft YaHei UI", L"Microsoft JhengHei UI", L"Yu Gothic UI",
                                     L"Malgun Gothic", L"Noto Sans CJK SC", L"WenQuanYi Zen Hei",
                                     L"IPAGothic", L"Unifont"};

// Minimal analysis source over a fixed string (fallback probing).
class StringSource final : public IDWriteTextAnalysisSource {
public:
    StringSource(const wchar_t* t, UINT32 n) : t_(t), n_(n) {}
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** out) override {
        if (iid == __uuidof(IUnknown) || iid == __uuidof(IDWriteTextAnalysisSource)) {
            *out = static_cast<IDWriteTextAnalysisSource*>(this);
            return S_OK;
        }
        *out = nullptr;
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return 2; }    // stack object
    ULONG STDMETHODCALLTYPE Release() override { return 1; }
    HRESULT STDMETHODCALLTYPE GetTextAtPosition(UINT32 pos, const WCHAR** text, UINT32* len) override {
        *text = pos < n_ ? t_ + pos : nullptr;
        *len = pos < n_ ? n_ - pos : 0;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE GetTextBeforePosition(UINT32 pos, const WCHAR** text, UINT32* len) override {
        *text = (pos > 0 && pos <= n_) ? t_ : nullptr;
        *len = (pos > 0 && pos <= n_) ? pos : 0;
        return S_OK;
    }
    DWRITE_READING_DIRECTION STDMETHODCALLTYPE GetParagraphReadingDirection() override {
        return DWRITE_READING_DIRECTION_LEFT_TO_RIGHT;
    }
    HRESULT STDMETHODCALLTYPE GetLocaleName(UINT32 pos, UINT32* len, const WCHAR** locale) override {
        *locale = L"zh-cn";
        *len = pos < n_ ? n_ - pos : 0;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE GetNumberSubstitution(UINT32 pos, UINT32* len, IDWriteNumberSubstitution** sub) override {
        *sub = nullptr;
        *len = pos < n_ ? n_ - pos : 0;
        return S_OK;
    }

private:
    const wchar_t* t_;
    UINT32 n_;
};

// Hand-written fallback used when the builder-made one maps nothing (older
// Wine): per character, the base family if it has the glyph, else the first
// family of the CJK list that has it, else the system fallback (if any).
class ListFallback final : public IDWriteFontFallback {
public:
    ListFallback(IDWriteFontCollection* sys, IDWriteFontFallback* system_fb, std::vector<std::wstring> families)
        : sys_(sys), system_fb_(system_fb), families_(std::move(families)) {}

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** out) override {
        if (iid == __uuidof(IUnknown) || iid == __uuidof(IDWriteFontFallback)) {
            *out = static_cast<IDWriteFontFallback*>(this);
            AddRef();
            return S_OK;
        }
        *out = nullptr;
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return static_cast<ULONG>(InterlockedIncrement(&ref_)); }
    ULONG STDMETHODCALLTYPE Release() override {
        const LONG r = InterlockedDecrement(&ref_);
        if (r == 0) delete this;
        return static_cast<ULONG>(r);
    }

    HRESULT STDMETHODCALLTYPE MapCharacters(IDWriteTextAnalysisSource* src, UINT32 pos, UINT32 length,
                                            IDWriteFontCollection* base_col, const WCHAR* base_family,
                                            DWRITE_FONT_WEIGHT weight, DWRITE_FONT_STYLE style,
                                            DWRITE_FONT_STRETCH stretch, UINT32* mapped_length,
                                            IDWriteFont** mapped_font, FLOAT* scale) override {
        if (!src || !mapped_length || !mapped_font || !scale) return E_INVALIDARG;
        *mapped_length = 0;
        *mapped_font = nullptr;
        *scale = 1.0f;
        if (length == 0) return S_OK;
        IDWriteFont* base = (base_family && *base_family)
                                ? font_for(base_col ? base_col : sys_.Get(), base_family, weight, style, stretch)
                                : nullptr;
        IDWriteFont* chosen = nullptr;
        UINT32 i = 0;
        while (i < length) {
            const WCHAR* p = nullptr;
            UINT32 avail = 0;
            if (FAILED(src->GetTextAtPosition(pos + i, &p, &avail)) || !p || avail == 0) break;
            UINT32 cp = p[0], units = 1;
            if (cp >= 0xD800 && cp < 0xDC00 && avail > 1 && p[1] >= 0xDC00 && p[1] < 0xE000) {
                cp = 0x10000 + ((cp - 0xD800) << 10) + (p[1] - 0xDC00);
                units = 2;
            }
            IDWriteFont* f = pick(cp, base, weight, style, stretch);
            if (i == 0) {
                if (!f && system_fb_)
                    return system_fb_->MapCharacters(src, pos, length, base_col, base_family, weight, style, stretch,
                                                     mapped_length, mapped_font, scale);
                chosen = f ? f : base;
            } else if (f != chosen) {
                break;
            }
            i += units;
        }
        *mapped_length = std::max<UINT32>(1, std::min(i, length));
        if (chosen) {
            chosen->AddRef();
            *mapped_font = chosen;
        }
        return S_OK;
    }

private:
    struct Cached {
        IDWriteFontCollection* col;
        std::wstring family;
        DWRITE_FONT_WEIGHT w;
        DWRITE_FONT_STYLE s;
        DWRITE_FONT_STRETCH st;
        ComPtr<IDWriteFont> font;   // null = not installed
    };

    IDWriteFont* font_for(IDWriteFontCollection* col, const wchar_t* family, DWRITE_FONT_WEIGHT w,
                          DWRITE_FONT_STYLE s, DWRITE_FONT_STRETCH st) {
        for (Cached& c : cache_)
            if (c.col == col && c.w == w && c.s == s && c.st == st && c.family == family) return c.font.Get();
        Cached c{col, family, w, s, st, nullptr};
        UINT32 idx = 0;
        BOOL exists = FALSE;
        ComPtr<IDWriteFontFamily> fam;
        if (col && SUCCEEDED(col->FindFamilyName(family, &idx, &exists)) && exists &&
            SUCCEEDED(col->GetFontFamily(idx, &fam)))
            fam->GetFirstMatchingFont(w, st, s, &c.font);
        cache_.push_back(std::move(c));
        return cache_.back().font.Get();
    }

    static bool has(IDWriteFont* f, UINT32 cp) {
        BOOL yes = FALSE;
        return f && SUCCEEDED(f->HasCharacter(cp, &yes)) && yes;
    }

    IDWriteFont* pick(UINT32 cp, IDWriteFont* base, DWRITE_FONT_WEIGHT w, DWRITE_FONT_STYLE s,
                      DWRITE_FONT_STRETCH st) {
        if (has(base, cp)) return base;
        for (const std::wstring& fam : families_) {
            IDWriteFont* f = font_for(sys_.Get(), fam.c_str(), w, s, st);
            if (has(f, cp)) return f;
        }
        return nullptr;
    }

    LONG ref_ = 1;
    ComPtr<IDWriteFontCollection> sys_;
    ComPtr<IDWriteFontFallback> system_fb_;
    std::vector<std::wstring> families_;
    std::vector<Cached> cache_;
};

// True if `fb` maps a Simplified-Chinese character to some font.
bool fallback_works(IDWriteFontFallback* fb) {
    if (!fb) return false;
    StringSource src(L"\u4F26", 1);   // 伦
    UINT32 len = 0;
    ComPtr<IDWriteFont> font;
    float scale = 1;
    if (FAILED(fb->MapCharacters(&src, 0, 1, nullptr, L"", DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL,
                                 DWRITE_FONT_STRETCH_NORMAL, &len, &font, &scale)))
        return false;
    return font != nullptr;
}

}  // namespace

bool operator==(const TextStyle& a, const TextStyle& b) {
    return a.size == b.size && a.weight == b.weight && a.style == b.style && a.align == b.align &&
           a.valign == b.valign && a.ellipsis == b.ellipsis && a.wrap == b.wrap &&
           same_family(a.family, b.family);
}

ID2D1Factory* d2d() {
    State& s = S();
    if (!s.d2d) {
        D2D1_FACTORY_OPTIONS opts{};
        opts.debugLevel = D2D1_DEBUG_LEVEL_NONE;
        D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, __uuidof(ID2D1Factory), &opts,
                          reinterpret_cast<void**>(s.d2d.GetAddressOf()));
    }
    return s.d2d.Get();
}

IDWriteFactory* dwrite() {
    State& s = S();
    if (!s.dw) {
        DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, __uuidof(IDWriteFactory),
                            reinterpret_cast<IUnknown**>(s.dw.GetAddressOf()));
    }
    return s.dw.Get();
}

IDWriteFactory2* dwrite2() {
    State& s = S();
    if (!s.dw2_tried) {
        s.dw2_tried = true;
        if (IDWriteFactory* f = dwrite()) f->QueryInterface(__uuidof(IDWriteFactory2), reinterpret_cast<void**>(s.dw2.GetAddressOf()));
    }
    return s.dw2.Get();
}

IWICImagingFactory* wic() {
    State& s = S();
    if (!s.wic) {
        CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER, __uuidof(IWICImagingFactory),
                         reinterpret_cast<void**>(s.wic.GetAddressOf()));
    }
    return s.wic.Get();
}

ID2D1StrokeStyle* round_stroke() {
    State& s = S();
    if (!s.round_stroke && d2d()) {
        D2D1_STROKE_STYLE_PROPERTIES p{};
        p.startCap = D2D1_CAP_STYLE_ROUND;
        p.endCap = D2D1_CAP_STYLE_ROUND;
        p.dashCap = D2D1_CAP_STYLE_ROUND;
        p.lineJoin = D2D1_LINE_JOIN_ROUND;
        p.miterLimit = 10.0f;
        p.dashStyle = D2D1_DASH_STYLE_SOLID;
        p.dashOffset = 0;
        d2d()->CreateStrokeStyle(p, nullptr, 0, &s.round_stroke);
    }
    return s.round_stroke.Get();
}

IDWriteFontFallback* font_fallback() {
    State& s = S();
    if (s.fallback_tried) return s.fallback.Get();
    s.fallback_tried = true;
    if (const wchar_t* off = _wgetenv(L"WP_NO_FONT_FALLBACK"); off && *off == L'1') return nullptr;
    IDWriteFactory2* f2 = dwrite2();
    if (!f2) return nullptr;
    ComPtr<IDWriteFontFallbackBuilder> b;
    if (FAILED(f2->CreateFontFallbackBuilder(&b)) || !b) return nullptr;

    static const DWRITE_UNICODE_RANGE ranges[] = {
        {0x2E80, 0x2FDF},   // CJK radicals, Kangxi radicals
        {0x3000, 0x303F},   // CJK symbols & punctuation
        {0x3040, 0x30FF},   // Hiragana, Katakana
        {0x3100, 0x31FF},   // Bopomofo, Hangul compat jamo, Katakana ext
        {0x3200, 0x33FF},   // enclosed CJK, CJK compatibility
        {0x3400, 0x4DBF},   // CJK Ext-A
        {0x4E00, 0x9FFF},   // CJK Unified
        {0xA960, 0xA97F},   // Hangul jamo ext-A
        {0xAC00, 0xD7FF},   // Hangul syllables + jamo ext-B
        {0x1100, 0x11FF},   // Hangul jamo
        {0xF900, 0xFAFF},   // CJK compatibility ideographs
        {0xFE30, 0xFE4F},   // CJK compatibility forms
        {0xFF00, 0xFFEF},   // halfwidth & fullwidth forms
        {0x20000, 0x2FA1F}, // CJK Ext-B.. and compat supplement
    };
    // The UI font first (WP_FONT / YaHei), then the CJK list.
    std::vector<const WCHAR*> fams;
    const wchar_t* ui = ui_font();
    fams.push_back(ui);
    for (const WCHAR* c : kCjkFamilies)
        if (std::wcscmp(c, ui) != 0) fams.push_back(c);
    ComPtr<IDWriteFontFallback> sys;
    f2->GetSystemFontFallback(&sys);
    if (SUCCEEDED(b->AddMapping(ranges, static_cast<UINT32>(sizeof(ranges) / sizeof(ranges[0])), fams.data(),
                                static_cast<UINT32>(fams.size()), nullptr, nullptr, nullptr, 1.0f))) {
        if (sys) b->AddMappings(sys.Get());
        b->CreateFontFallback(&s.fallback);
    }
    if (!fallback_works(s.fallback.Get())) {
        // Builder fallbacks are inert on some DirectWrite implementations
        // (Wine 9): use the hand-written list fallback instead.
        ComPtr<IDWriteFontCollection> col;
        f2->GetSystemFontCollection(&col, FALSE);
        std::vector<std::wstring> list(fams.begin(), fams.end());
        s.fallback.Reset();
        if (col) s.fallback.Attach(new ListFallback(col.Get(), fallback_works(sys.Get()) ? sys.Get() : nullptr, std::move(list)));
    }
    return s.fallback.Get();
}

const wchar_t* ui_font() {
    State& s = S();
    if (!s.family_resolved) {
        s.family_resolved = true;
        // WP_FONT (if installed), then YaHei and a few common alternatives.
        const wchar_t* env = _wgetenv(L"WP_FONT");
        static const wchar_t* candidates[] = {L"Microsoft YaHei UI", L"Microsoft YaHei", L"Segoe UI",
                                              L"Noto Sans CJK SC", L"DejaVu Sans", L"Liberation Sans",
                                              L"Tahoma", L"Arial"};
        s.family = (env && *env) ? env : candidates[0];
        if (!(env && *env && family_installed(env))) {
            for (const wchar_t* c : candidates) {
                if (family_installed(c)) {
                    s.family = c;
                    break;
                }
            }
        }
    }
    return s.family.c_str();
}

void set_ui_font(const std::wstring& family) {
    State& s = S();
    clear_text_caches();
    s.fallback.Reset();
    s.fallback_tried = false;
    if (family.empty()) {
        s.family_resolved = false;
    } else {
        s.family = family;
        s.family_resolved = true;
    }
}

IDWriteTextFormat* format(const TextStyle& st) {
    State& s = S();
    for (FormatEntry& e : s.formats)
        if (e.key == st) return e.fmt.Get();
    IDWriteFactory* f = dwrite();
    if (!f) return nullptr;
    if (s.locale.empty()) {
        wchar_t loc[LOCALE_NAME_MAX_LENGTH] = {};
        if (GetUserDefaultLocaleName(loc, LOCALE_NAME_MAX_LENGTH) > 0)
            s.locale = loc;
        else
            s.locale = L"en-us";
    }
    FormatEntry e;
    e.key = st;
    e.family = st.family ? st.family : ui_font();
    if (FAILED(f->CreateTextFormat(e.family.c_str(), nullptr, st.weight, st.style, DWRITE_FONT_STRETCH_NORMAL,
                                   st.size > 0.5f ? st.size : 0.5f, s.locale.c_str(), &e.fmt)) ||
        !e.fmt)
        return nullptr;
    e.fmt->SetTextAlignment(st.align);
    e.fmt->SetParagraphAlignment(st.valign);
    e.fmt->SetWordWrapping(st.wrap ? DWRITE_WORD_WRAPPING_WRAP : DWRITE_WORD_WRAPPING_NO_WRAP);
    if (st.ellipsis) {
        ComPtr<IDWriteInlineObject> sign;
        f->CreateEllipsisTrimmingSign(e.fmt.Get(), &sign);
        DWRITE_TRIMMING trim{};
        trim.granularity = DWRITE_TRIMMING_GRANULARITY_CHARACTER;
        e.fmt->SetTrimming(&trim, sign.Get());   // the format keeps its own reference
    }
    if (IDWriteFontFallback* fb = font_fallback()) {
        ComPtr<IDWriteTextFormat1> f1;
        if (SUCCEEDED(e.fmt.As(&f1)) && f1) f1->SetFontFallback(fb);
    }
    s.formats.push_back(std::move(e));
    return s.formats.back().fmt.Get();
}

IDWriteTextLayout* layout(std::wstring_view text, IDWriteTextFormat* fmt, float max_w, float max_h) {
    if (!fmt) return nullptr;
    State& s = S();
    if (max_w < 0) max_w = 0;
    if (max_h < 0) max_h = 0;
    const uint64_t h = hash_text(text);
    ++s.clock;
    LayoutEntry* victim = nullptr;
    for (LayoutEntry& e : s.layouts) {
        if (e.hash == h && e.fmt == fmt && e.w == max_w && e.h == max_h && e.text == text) {
            e.stamp = s.clock;
            return e.layout.Get();
        }
        if (!victim || e.stamp < victim->stamp) victim = &e;
    }
    IDWriteFactory* f = dwrite();
    if (!f) return nullptr;
    ComPtr<IDWriteTextLayout> lay;
    if (FAILED(f->CreateTextLayout(text.data(), static_cast<UINT32>(text.size()), fmt, max_w, max_h, &lay)) || !lay)
        return nullptr;
    if (s.layouts.size() < kLayoutCapacity) {
        s.layouts.emplace_back();
        victim = &s.layouts.back();
    }
    victim->hash = h;
    victim->text.assign(text.data(), text.size());
    victim->fmt = fmt;
    victim->w = max_w;
    victim->h = max_h;
    victim->layout = std::move(lay);
    victim->stamp = s.clock;
    return victim->layout.Get();
}

void draw_text(ID2D1RenderTarget* rt, std::wstring_view text, const D2D1_RECT_F& r, IDWriteTextFormat* fmt,
               ID2D1Brush* brush) {
    if (!rt || !brush || text.empty()) return;
    IDWriteTextLayout* lay = layout(text, fmt, r.right - r.left, r.bottom - r.top);
    if (lay) rt->DrawTextLayout(D2D1::Point2F(r.left, r.top), lay, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
}

void draw_text(ID2D1RenderTarget* rt, std::wstring_view text, const D2D1_RECT_F& r, const TextStyle& style,
               ID2D1Brush* brush) {
    draw_text(rt, text, r, format(style), brush);
}

D2D1_SIZE_F measure_text(std::wstring_view text, const TextStyle& style, float max_w) {
    D2D1_SIZE_F out{0, 0};
    if (text.empty()) return out;
    IDWriteTextLayout* lay = layout(text, format(style), max_w, 100000.0f);
    DWRITE_TEXT_METRICS m{};
    if (lay && SUCCEEDED(lay->GetMetrics(&m))) {
        out.width = m.widthIncludingTrailingWhitespace;
        out.height = m.height;
    }
    return out;
}

void shutdown() {
    State& s = S();
    clear_text_caches();
    s.fallback.Reset();
    s.round_stroke.Reset();
    s.wic.Reset();
    s.dw2.Reset();
    s.dw.Reset();
    s.d2d.Reset();
    s.fallback_tried = false;
    s.dw2_tried = false;
}

}  // namespace wp::gfx
