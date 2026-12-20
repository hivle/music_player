//! Process-wide (UI-thread) Direct2D, DirectWrite and WIC factories, the UI
//! font with a CJK fallback chain, a text-format cache and a small LRU of
//! text layouts.
//!
//! Everything is created lazily on first use and lives in a thread-local:
//! call these only from the UI thread. COM must be initialised on the
//! thread before [`wic`] is used. All sizes are DIPs.

use std::cell::RefCell;

use windows::core::{implement, Interface, Ref, Result, BOOL, PCWSTR};
use windows::Win32::Foundation::E_INVALIDARG;
use windows::Win32::Globalization::GetUserDefaultLocaleName;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, IWICImagingFactory};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

/// NUL-terminated UTF-16 for Win32.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// CJK families tried, in order, for characters the UI font lacks: the
/// Windows UI fonts first, then fonts Wine setups commonly have.
pub const CJK_FALLBACK: &[&str] = &[
    "Microsoft YaHei UI",
    "Microsoft JhengHei UI",
    "Yu Gothic UI",
    "Meiryo UI",
    "Malgun Gothic",
    "Noto Sans CJK SC",
    "Source Han Sans SC",
    "WenQuanYi Zen Hei",
    "WenQuanYi Micro Hei",
    "IPAGothic",
    "Unifont",
];

/// UI font candidates when `WP_FONT` is not set (first installed wins).
const UI_FONTS: &[&str] = &[
    "Segoe UI",
    "Microsoft YaHei UI",
    "Tahoma",
    "Noto Sans",
    "DejaVu Sans",
    "Liberation Sans",
    "Arial",
];

const LAYOUT_CAPACITY: usize = 256;

/// Horizontal text alignment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Align {
    /// Left (leading).
    #[default]
    Start,
    /// Centred.
    Center,
    /// Right (trailing).
    End,
}

/// Vertical alignment of the line inside its box.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum VAlign {
    /// Top of the box.
    Top,
    /// Centred (the default: boxes are CSS line boxes).
    #[default]
    Center,
    /// Bottom of the box.
    Bottom,
}

/// Everything that selects a text format and layout. Compared by value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    /// Size in DIPs.
    pub size: f32,
    /// CSS weight (400 regular, 700 bold).
    pub weight: u16,
    /// Horizontal alignment.
    pub align: Align,
    /// Vertical alignment.
    pub valign: VAlign,
    /// Trim with "…" when wider than the box.
    pub ellipsis: bool,
    /// Wrap at word boundaries.
    pub wrap: bool,
    /// Tabular figures (digits all the same width).
    pub tabular: bool,
    /// Extra advance per character in DIPs.
    pub letter_spacing: f32,
    /// CSS line height in DIPs: every line is this tall and its baseline
    /// comes from the primary font, so CJK fallback glyphs sit on the same
    /// baseline as Latin text. 0 = 16 (the design's base), or
    /// `size × 1.36` for sizes above 14.
    pub line_height: f32,
    /// Font family; `None` = the UI font.
    pub family: Option<&'static str>,
}

impl Default for TextStyle {
    fn default() -> Self {
        TextStyle {
            size: 12.0,
            weight: 400,
            align: Align::Start,
            valign: VAlign::Center,
            ellipsis: true,
            wrap: false,
            tabular: false,
            letter_spacing: 0.0,
            line_height: 0.0,
            family: None,
        }
    }
}

impl TextStyle {
    /// A style of `size` DIPs, regular, left, centred, with ellipsis.
    pub fn new(size: f32) -> TextStyle {
        TextStyle {
            size,
            ..TextStyle::default()
        }
    }

    /// From a design font role.
    pub fn role(f: crate::theme::Font) -> TextStyle {
        let s = f.spec();
        TextStyle {
            size: s.size,
            weight: s.weight,
            tabular: s.tabular,
            letter_spacing: s.letter_spacing,
            line_height: s.line_height,
            ..TextStyle::default()
        }
    }

    /// Bold (700).
    pub fn bold(mut self) -> Self {
        self.weight = 700;
        self
    }

    /// With this weight.
    pub fn weight(mut self, w: u16) -> Self {
        self.weight = w;
        self
    }

    /// Centred horizontally.
    pub fn center(mut self) -> Self {
        self.align = Align::Center;
        self
    }

    /// Right-aligned.
    pub fn right(mut self) -> Self {
        self.align = Align::End;
        self
    }

    /// Aligned to the top of the box.
    pub fn top(mut self) -> Self {
        self.valign = VAlign::Top;
        self
    }

    /// Word-wrapped.
    pub fn wrapping(mut self) -> Self {
        self.wrap = true;
        self
    }

    /// No "…" trimming.
    pub fn no_ellipsis(mut self) -> Self {
        self.ellipsis = false;
        self
    }

    /// The effective CSS line height.
    pub fn line_box(&self) -> f32 {
        if self.line_height > 0.0 {
            self.line_height
        } else if self.size <= 14.0 {
            16.0
        } else {
            (self.size * 1.36).ceil()
        }
    }

    /// Tabular figures.
    pub fn tabular(mut self) -> Self {
        self.tabular = true;
        self
    }
}

/// (family, weight, ascent / descent as em fractions).
type MetricsEntry = (String, u16, Option<(f32, f32)>);

struct LayoutEntry {
    hash: u64,
    text: String,
    style: TextStyle,
    w: f32,
    h: f32,
    layout: IDWriteTextLayout,
    extent: Option<TextExtent>,
    stamp: u64,
}

/// Where the text of a layout lies relative to the layout's origin (from
/// `DWRITE_TEXT_METRICS`; the width includes trailing whitespace).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextExtent {
    /// Left edge of the text.
    pub left: f32,
    /// Top of the first line.
    pub top: f32,
    /// Width of the widest line.
    pub width: f32,
    /// Height of all lines.
    pub height: f32,
}

#[derive(Default)]
struct State {
    d2d: Option<ID2D1Factory>,
    dw: Option<IDWriteFactory>,
    dw2: Option<Option<IDWriteFactory2>>,
    wic: Option<IWICImagingFactory>,
    fallback: Option<Option<IDWriteFontFallback>>,
    round_stroke: Option<ID2D1StrokeStyle>,
    dot_stroke: Option<ID2D1StrokeStyle>,
    family: Option<String>,
    locale: Vec<u16>,
    formats: Vec<(TextStyle, IDWriteTextFormat)>,
    metrics: Vec<MetricsEntry>,
    layouts: Vec<LayoutEntry>,
    clock: u64,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

/// The single-threaded Direct2D factory.
pub fn d2d() -> Option<ID2D1Factory> {
    if let Some(f) = with(|s| s.d2d.clone()) {
        return Some(f);
    }
    let opts = D2D1_FACTORY_OPTIONS {
        debugLevel: D2D1_DEBUG_LEVEL_NONE,
    };
    // SAFETY: plain factory creation; `opts` outlives the call.
    let f: ID2D1Factory =
        unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, Some(&opts)) }.ok()?;
    with(|s| s.d2d = Some(f.clone()));
    Some(f)
}

/// The shared DirectWrite factory.
pub fn dwrite() -> Option<IDWriteFactory> {
    if let Some(f) = with(|s| s.dw.clone()) {
        return Some(f);
    }
    // SAFETY: plain factory creation.
    let f: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.ok()?;
    with(|s| s.dw = Some(f.clone()));
    Some(f)
}

/// DirectWrite 2 (Windows 8.1+, Wine), needed for font fallback.
pub fn dwrite2() -> Option<IDWriteFactory2> {
    if let Some(f) = with(|s| s.dw2.clone()) {
        return f;
    }
    let f = dwrite().and_then(|f| f.cast::<IDWriteFactory2>().ok());
    with(|s| s.dw2 = Some(f.clone()));
    f
}

/// The WIC imaging factory (cover decoding). `None` if COM is not
/// initialised on this thread.
pub fn wic() -> Option<IWICImagingFactory> {
    if let Some(f) = with(|s| s.wic.clone()) {
        return Some(f);
    }
    // SAFETY: creates an in-process COM object; COM is initialised by the caller.
    let f: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.ok()?;
    with(|s| s.wic = Some(f.clone()));
    Some(f)
}

fn make_stroke(
    dash: D2D1_DASH_STYLE,
    cap: D2D1_CAP_STYLE,
    join: D2D1_LINE_JOIN,
) -> Option<ID2D1StrokeStyle> {
    let props = D2D1_STROKE_STYLE_PROPERTIES {
        startCap: cap,
        endCap: cap,
        dashCap: cap,
        lineJoin: join,
        miterLimit: 10.0,
        dashStyle: dash,
        dashOffset: 0.0,
    };
    // SAFETY: `props` is a valid stroke description; no custom dashes.
    unsafe { d2d()?.CreateStrokeStyle(&props, None) }.ok()
}

/// Round caps and joins (icon strokes).
pub fn round_stroke() -> Option<ID2D1StrokeStyle> {
    if let Some(s) = with(|s| s.round_stroke.clone()) {
        return Some(s);
    }
    let s = make_stroke(
        D2D1_DASH_STYLE_SOLID,
        D2D1_CAP_STYLE_ROUND,
        D2D1_LINE_JOIN_ROUND,
    )?;
    with(|st| st.round_stroke = Some(s.clone()));
    Some(s)
}

/// Dotted 1px line (keyboard focus rings).
pub fn dot_stroke() -> Option<ID2D1StrokeStyle> {
    if let Some(s) = with(|s| s.dot_stroke.clone()) {
        return Some(s);
    }
    let s = make_stroke(
        D2D1_DASH_STYLE_DOT,
        D2D1_CAP_STYLE_FLAT,
        D2D1_LINE_JOIN_MITER,
    )?;
    with(|st| st.dot_stroke = Some(s.clone()));
    Some(s)
}

fn system_collection() -> Option<IDWriteFontCollection> {
    let f = dwrite()?;
    let mut col = None;
    // SAFETY: out-pointer to a local Option.
    unsafe { f.GetSystemFontCollection(&mut col, false) }.ok()?;
    col
}

/// Whether a font family is installed.
pub fn family_installed(name: &str) -> bool {
    let Some(col) = system_collection() else {
        return false;
    };
    let w = wide(name);
    let mut idx = 0u32;
    let mut exists = BOOL(0);
    // SAFETY: `w` is NUL-terminated and outlives the call; outs are locals.
    unsafe { col.FindFamilyName(PCWSTR(w.as_ptr()), &mut idx, &mut exists) }.is_ok()
        && exists.as_bool()
}

/// The UI font family: `WP_FONT` if set and installed, else the first
/// installed of Segoe UI, Microsoft YaHei UI and a few common alternatives.
pub fn ui_font() -> String {
    if let Some(f) = with(|s| s.family.clone()) {
        return f;
    }
    let env = std::env::var("WP_FONT")
        .ok()
        .filter(|v| !v.trim().is_empty());
    let fam = match env {
        Some(v) if family_installed(&v) => v,
        _ => UI_FONTS
            .iter()
            .find(|c| family_installed(c))
            .map_or(UI_FONTS[0], |c| *c)
            .to_string(),
    };
    with(|s| s.family = Some(fam.clone()));
    fam
}

/// Overrides the UI font (`None` = automatic). Clears the text caches.
pub fn set_ui_font(family: Option<&str>) {
    with(|s| {
        s.family = family.map(str::to_string);
        s.fallback = None;
        s.formats.clear();
        s.layouts.clear();
    });
}

const CJK_RANGES: &[(u32, u32)] = &[
    (0x1100, 0x11FF),   // Hangul jamo
    (0x2E80, 0x2FDF),   // CJK radicals, Kangxi radicals
    (0x3000, 0x303F),   // CJK symbols & punctuation
    (0x3040, 0x30FF),   // Hiragana, Katakana
    (0x3100, 0x31FF),   // Bopomofo, Hangul compatibility jamo, Katakana ext
    (0x3200, 0x33FF),   // enclosed CJK, CJK compatibility
    (0x3400, 0x4DBF),   // CJK Ext-A
    (0x4E00, 0x9FFF),   // CJK Unified
    (0xA960, 0xA97F),   // Hangul jamo ext-A
    (0xAC00, 0xD7FF),   // Hangul syllables + jamo ext-B
    (0xF900, 0xFAFF),   // CJK compatibility ideographs
    (0xFE30, 0xFE4F),   // CJK compatibility forms
    (0xFF00, 0xFFEF),   // half/full-width forms
    (0x20000, 0x2FA1F), // CJK Ext-B.. and compatibility supplement
];

/// A one-string analysis source (used to probe a fallback).
#[implement(IDWriteTextAnalysisSource)]
struct StringSource {
    text: Vec<u16>,
    locale: Vec<u16>,
}

impl IDWriteTextAnalysisSource_Impl for StringSource_Impl {
    fn GetTextAtPosition(&self, pos: u32, text: *mut *mut u16, len: *mut u32) -> Result<()> {
        if text.is_null() || len.is_null() {
            return Err(E_INVALIDARG.into());
        }
        let n = self.text.len() as u32;
        // SAFETY: both out-pointers were checked non-null; DirectWrite owns
        // them for the duration of the call. The returned pointer stays valid
        // while the source lives (the text is never modified).
        unsafe {
            if pos < n {
                *text = self.text.as_ptr().add(pos as usize).cast_mut();
                *len = n - pos;
            } else {
                *text = std::ptr::null_mut();
                *len = 0;
            }
        }
        Ok(())
    }

    fn GetTextBeforePosition(&self, pos: u32, text: *mut *mut u16, len: *mut u32) -> Result<()> {
        if text.is_null() || len.is_null() {
            return Err(E_INVALIDARG.into());
        }
        let n = self.text.len() as u32;
        // SAFETY: as in GetTextAtPosition.
        unsafe {
            if pos > 0 && pos <= n {
                *text = self.text.as_ptr().cast_mut();
                *len = pos;
            } else {
                *text = std::ptr::null_mut();
                *len = 0;
            }
        }
        Ok(())
    }

    fn GetParagraphReadingDirection(&self) -> DWRITE_READING_DIRECTION {
        DWRITE_READING_DIRECTION_LEFT_TO_RIGHT
    }

    fn GetLocaleName(&self, pos: u32, len: *mut u32, locale: *mut *mut u16) -> Result<()> {
        if len.is_null() || locale.is_null() {
            return Err(E_INVALIDARG.into());
        }
        // SAFETY: out-pointers checked; the locale buffer lives as long as self.
        unsafe {
            *locale = self.locale.as_ptr().cast_mut();
            *len = (self.text.len() as u32).saturating_sub(pos);
        }
        Ok(())
    }

    fn GetNumberSubstitution(
        &self,
        pos: u32,
        len: *mut u32,
        sub: windows::core::OutRef<IDWriteNumberSubstitution>,
    ) -> Result<()> {
        if !len.is_null() {
            // SAFETY: checked non-null.
            unsafe { *len = (self.text.len() as u32).saturating_sub(pos) };
        }
        sub.write(None)
    }
}

struct CachedFont {
    family: String,
    weight: i32,
    style: i32,
    stretch: i32,
    font: Option<IDWriteFont>,
}

/// Hand-written fallback for DirectWrite implementations where builder
/// fallbacks map nothing (Wine 9): per character, the base family if it has
/// the glyph, else the first family of the list that has it, else the
/// system fallback.
#[implement(IDWriteFontFallback)]
struct ListFallback {
    sys: IDWriteFontCollection,
    system_fb: Option<IDWriteFontFallback>,
    families: Vec<String>,
    cache: std::sync::Mutex<Vec<CachedFont>>,
}

impl ListFallback {
    fn font_for(
        &self,
        col: &IDWriteFontCollection,
        family: &str,
        w: DWRITE_FONT_WEIGHT,
        s: DWRITE_FONT_STYLE,
        st: DWRITE_FONT_STRETCH,
    ) -> Option<IDWriteFont> {
        let same_col = col.as_raw() == self.sys.as_raw();
        if same_col {
            if let Some(c) = self.cache.lock().ok()?.iter().find(|c| {
                c.weight == w.0 && c.style == s.0 && c.stretch == st.0 && c.family == family
            }) {
                return c.font.clone();
            }
        }
        let name = wide(family);
        let mut idx = 0;
        let mut exists = BOOL(0);
        // SAFETY: `name` is NUL-terminated; outs are locals; COM calls on live objects.
        let font = unsafe {
            if col
                .FindFamilyName(PCWSTR(name.as_ptr()), &mut idx, &mut exists)
                .is_ok()
                && exists.as_bool()
            {
                col.GetFontFamily(idx)
                    .and_then(|f| f.GetFirstMatchingFont(w, st, s))
                    .ok()
            } else {
                None
            }
        };
        if same_col {
            if let Ok(mut cache) = self.cache.lock() {
                if cache.len() < 128 {
                    cache.push(CachedFont {
                        family: family.to_string(),
                        weight: w.0,
                        style: s.0,
                        stretch: st.0,
                        font: font.clone(),
                    });
                }
            }
        }
        font
    }
}

fn has_char(f: &IDWriteFont, cp: u32) -> bool {
    // SAFETY: COM call on a live font.
    unsafe { f.HasCharacter(cp) }.is_ok_and(|b| b.as_bool())
}

impl IDWriteFontFallback_Impl for ListFallback_Impl {
    fn MapCharacters(
        &self,
        src: Ref<IDWriteTextAnalysisSource>,
        pos: u32,
        length: u32,
        base_col: Ref<IDWriteFontCollection>,
        base_family: &PCWSTR,
        weight: DWRITE_FONT_WEIGHT,
        style: DWRITE_FONT_STYLE,
        stretch: DWRITE_FONT_STRETCH,
        mapped_length: *mut u32,
        mapped_font: windows::core::OutRef<IDWriteFont>,
        scale: *mut f32,
    ) -> Result<()> {
        let src = src
            .as_ref()
            .ok_or(windows::core::Error::from(E_INVALIDARG))?;
        if mapped_length.is_null() || scale.is_null() {
            return Err(E_INVALIDARG.into());
        }
        // SAFETY: both pointers were checked non-null.
        unsafe {
            *mapped_length = 0;
            *scale = 1.0;
        }
        if length == 0 {
            return mapped_font.write(None);
        }
        let col = base_col.as_ref().unwrap_or(&self.sys).clone();
        let base_name = if base_family.is_null() {
            String::new()
        } else {
            // SAFETY: a non-null family name from DirectWrite is NUL-terminated.
            unsafe { base_family.to_string() }.unwrap_or_default()
        };
        let base = if base_name.is_empty() {
            None
        } else {
            self.font_for(&col, &base_name, weight, style, stretch)
        };
        let mut chosen: Option<Option<IDWriteFont>> = None; // Some(None) = "no font"
        let mut i = 0u32;
        while i < length {
            let mut p: *mut u16 = std::ptr::null_mut();
            let mut avail = 0u32;
            // SAFETY: outs are locals; DirectWrite returns a pointer into its text.
            if unsafe { src.GetTextAtPosition(pos + i, &mut p, &mut avail) }.is_err()
                || p.is_null()
                || avail == 0
            {
                break;
            }
            // SAFETY: `p` points to at least `avail` (≥ 1) UTF-16 units.
            let unit0 = unsafe { *p } as u32;
            let (cp, units) = if (0xD800..0xDC00).contains(&unit0) && avail > 1 {
                // SAFETY: avail > 1, so p[1] is readable.
                let lo = unsafe { *p.add(1) } as u32;
                if (0xDC00..0xE000).contains(&lo) {
                    (0x10000 + ((unit0 - 0xD800) << 10) + (lo - 0xDC00), 2)
                } else {
                    (unit0, 1)
                }
            } else {
                (unit0, 1)
            };
            let f = if base.as_ref().is_some_and(|b| has_char(b, cp)) {
                base.clone()
            } else {
                self.families.iter().find_map(|fam| {
                    self.font_for(&self.sys, fam, weight, style, stretch)
                        .filter(|f| has_char(f, cp))
                })
            };
            match &chosen {
                None => {
                    if f.is_none() {
                        if let Some(sys) = &self.system_fb {
                            let mut mf = None;
                            // SAFETY: forwards our own (valid) arguments to the system fallback.
                            unsafe {
                                sys.MapCharacters(
                                    src,
                                    pos,
                                    length,
                                    base_col.as_ref(),
                                    *base_family,
                                    weight,
                                    style,
                                    stretch,
                                    mapped_length,
                                    &mut mf,
                                    scale,
                                )
                            }?;
                            return mapped_font.write(mf);
                        }
                    }
                    chosen = Some(f.or_else(|| base.clone()));
                }
                Some(c) => {
                    let same = match (c, &f) {
                        (Some(a), Some(b)) => a.as_raw() == b.as_raw(),
                        (None, None) => true,
                        _ => false,
                    };
                    if !same {
                        break;
                    }
                }
            }
            i += units;
        }
        // SAFETY: checked non-null above.
        unsafe { *mapped_length = i.clamp(1, length) };
        mapped_font.write(chosen.flatten())
    }
}

fn locale() -> Vec<u16> {
    if let Some(l) = with(|s| (!s.locale.is_empty()).then(|| s.locale.clone())) {
        return l;
    }
    let mut buf = [0u16; 85];
    // SAFETY: the buffer length is passed implicitly by the slice.
    let n = unsafe { GetUserDefaultLocaleName(&mut buf) };
    let l = if n > 1 {
        buf[..n as usize].to_vec()
    } else {
        wide("en-us")
    };
    with(|s| s.locale = l.clone());
    l
}

/// True if `fb` maps a Simplified-Chinese character to some font.
fn fallback_works(fb: &IDWriteFontFallback) -> bool {
    let src: IDWriteTextAnalysisSource = StringSource {
        text: vec![0x4F26],
        locale: wide("zh-cn"),
    }
    .into();
    let mut len = 0u32;
    let mut font = None;
    let mut scale = 1.0f32;
    let empty = wide("");
    // SAFETY: all pointers are locals that outlive the call.
    unsafe {
        fb.MapCharacters(
            &src,
            0,
            1,
            None,
            PCWSTR(empty.as_ptr()),
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            &mut len,
            &mut font,
            &mut scale,
        )
    }
    .is_ok()
        && font.is_some()
}

/// The font fallback used by every text format: the UI font, then the CJK
/// chain ([`CJK_FALLBACK`]), then the system fallback. `None` if DirectWrite
/// 2 is missing or `WP_NO_FONT_FALLBACK=1`.
pub fn font_fallback() -> Option<IDWriteFontFallback> {
    if let Some(f) = with(|s| s.fallback.clone()) {
        return f;
    }
    let fb = build_fallback();
    with(|s| s.fallback = Some(fb.clone()));
    fb
}

fn build_fallback() -> Option<IDWriteFontFallback> {
    if std::env::var("WP_NO_FONT_FALLBACK").is_ok_and(|v| v == "1") {
        return None;
    }
    let f2 = dwrite2()?;
    let ui = ui_font();
    let mut fams: Vec<String> = vec![ui.clone()];
    fams.extend(
        CJK_FALLBACK
            .iter()
            .filter(|c| **c != ui)
            .map(|c| c.to_string()),
    );
    // SAFETY: COM calls on live objects.
    let sys = unsafe { f2.GetSystemFontFallback() }.ok();
    let ranges: Vec<DWRITE_UNICODE_RANGE> = CJK_RANGES
        .iter()
        .map(|&(a, b)| DWRITE_UNICODE_RANGE { first: a, last: b })
        .collect();
    let wides: Vec<Vec<u16>> = fams.iter().map(|f| wide(f)).collect();
    let ptrs: Vec<*const u16> = wides.iter().map(|w| w.as_ptr()).collect();
    // SAFETY: `ranges`, `wides` and `ptrs` outlive the calls; the builder
    // copies what it needs.
    let built = unsafe {
        f2.CreateFontFallbackBuilder().ok().and_then(|b| {
            b.AddMapping(&ranges, &ptrs, None, PCWSTR::null(), PCWSTR::null(), 1.0)
                .ok()?;
            if let Some(sys) = &sys {
                let _ = b.AddMappings(sys);
            }
            b.CreateFontFallback().ok()
        })
    };
    if let Some(b) = built.filter(fallback_works) {
        return Some(b);
    }
    // Builder fallbacks are inert on some DirectWrite implementations
    // (Wine 9): use the hand-written list fallback instead.
    let col = system_collection()?;
    let system_fb = sys.filter(fallback_works);
    Some(
        ListFallback {
            sys: col,
            system_fb,
            families: fams,
            cache: std::sync::Mutex::new(Vec::new()),
        }
        .into(),
    )
}

/// Cached text format for a style (never released until [`set_ui_font`] or
/// [`shutdown`]). Letter spacing and tabular figures are per layout.
pub fn format(st: &TextStyle) -> Option<IDWriteTextFormat> {
    if let Some(f) = with(|s| {
        s.formats
            .iter()
            .find(|(k, _)| fmt_key_eq(k, st))
            .map(|(_, f)| f.clone())
    }) {
        return Some(f);
    }
    let f = dwrite()?;
    let family = st.family.map_or_else(ui_font, str::to_string);
    let fam = wide(&family);
    let loc = locale();
    // SAFETY: strings are NUL-terminated locals that outlive the calls.
    let fmt = unsafe {
        let fmt = f
            .CreateTextFormat(
                PCWSTR(fam.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT(st.weight as i32),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                st.size.max(0.5),
                PCWSTR(loc.as_ptr()),
            )
            .ok()?;
        let _ = fmt.SetTextAlignment(match st.align {
            Align::Start => DWRITE_TEXT_ALIGNMENT_LEADING,
            Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            Align::End => DWRITE_TEXT_ALIGNMENT_TRAILING,
        });
        let _ = fmt.SetParagraphAlignment(match st.valign {
            VAlign::Top => DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            VAlign::Center => DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            VAlign::Bottom => DWRITE_PARAGRAPH_ALIGNMENT_FAR,
        });
        let _ = fmt.SetWordWrapping(if st.wrap {
            DWRITE_WORD_WRAPPING_WRAP
        } else {
            DWRITE_WORD_WRAPPING_NO_WRAP
        });
        // CSS line box: uniform height, baseline from the primary font
        // (half-leading above the ascent), whatever font a fallback picks.
        let (a, d) = font_metrics(&family, st.weight).unwrap_or((1.07, 0.29));
        let lh = st.line_box();
        let base = (lh - (a + d) * st.size) / 2.0 + a * st.size;
        let _ = fmt.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, lh, base);
        if st.ellipsis {
            if let Ok(sign) = f.CreateEllipsisTrimmingSign(&fmt) {
                let trim = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                let _ = fmt.SetTrimming(&trim, &sign);
            }
        }
        if let Some(fb) = font_fallback() {
            if let Ok(f1) = fmt.cast::<IDWriteTextFormat1>() {
                let _ = f1.SetFontFallback(&fb);
            }
        }
        fmt
    };
    with(|s| s.formats.push((*st, fmt.clone())));
    Some(fmt)
}

/// Ascent and descent of a family (fractions of the em), from DirectWrite.
fn font_metrics(family: &str, weight: u16) -> Option<(f32, f32)> {
    if let Some(m) = with(|s| {
        s.metrics
            .iter()
            .find(|(f, w, _)| f == family && *w == weight)
            .map(|(_, _, m)| *m)
    }) {
        return m;
    }
    let m = system_collection().and_then(|col| {
        let name = wide(family);
        let mut idx = 0;
        let mut exists = BOOL(0);
        // SAFETY: `name` is NUL-terminated; outs are locals; COM calls on live objects.
        unsafe {
            col.FindFamilyName(PCWSTR(name.as_ptr()), &mut idx, &mut exists)
                .ok()?;
            if !exists.as_bool() {
                return None;
            }
            let font = col
                .GetFontFamily(idx)
                .and_then(|f| {
                    f.GetFirstMatchingFont(
                        DWRITE_FONT_WEIGHT(weight as i32),
                        DWRITE_FONT_STRETCH_NORMAL,
                        DWRITE_FONT_STYLE_NORMAL,
                    )
                })
                .ok()?;
            let mut fm = DWRITE_FONT_METRICS::default();
            font.GetMetrics(&mut fm);
            let em = fm.designUnitsPerEm.max(1) as f32;
            Some((fm.ascent as f32 / em, fm.descent as f32 / em))
        }
    });
    with(|s| s.metrics.push((family.to_string(), weight, m)));
    m
}

/// Styles that share a text format (letter spacing / tabular are per layout).
fn fmt_key_eq(a: &TextStyle, b: &TextStyle) -> bool {
    a.size == b.size
        && a.weight == b.weight
        && a.align == b.align
        && a.valign == b.valign
        && a.ellipsis == b.ellipsis
        && a.wrap == b.wrap
        && a.line_height == b.line_height
        && a.family == b.family
}

fn hash_text(t: &str) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for b in t.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Cached layout for (text, style, box). Small LRU: repeated draws of the
/// same string cost no allocation.
pub fn layout(text: &str, st: &TextStyle, max_w: f32, max_h: f32) -> Option<IDWriteTextLayout> {
    layout_with_extent(text, st, max_w, max_h).map(|(l, _)| l)
}

/// [`layout`] together with where its text lies (measured once, when the
/// layout is made; `None` if DirectWrite could not measure it).
pub fn layout_with_extent(
    text: &str,
    st: &TextStyle,
    max_w: f32,
    max_h: f32,
) -> Option<(IDWriteTextLayout, Option<TextExtent>)> {
    let (w, h) = (max_w.max(0.0), max_h.max(0.0));
    let hash = hash_text(text);
    let hit = with(|s| {
        s.clock += 1;
        let clock = s.clock;
        s.layouts
            .iter_mut()
            .find(|e| e.hash == hash && e.w == w && e.h == h && e.style == *st && e.text == text)
            .map(|e| {
                e.stamp = clock;
                (e.layout.clone(), e.extent)
            })
    });
    if hit.is_some() {
        return hit;
    }
    let fmt = format(st)?;
    let f = dwrite()?;
    let utf16: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: `utf16` outlives the call; DirectWrite copies the text.
    let lay = unsafe { f.CreateTextLayout(&utf16, &fmt, w, h) }.ok()?;
    let range = DWRITE_TEXT_RANGE {
        startPosition: 0,
        length: utf16.len() as u32,
    };
    if st.letter_spacing != 0.0 {
        if let Ok(l1) = lay.cast::<IDWriteTextLayout1>() {
            // SAFETY: COM call on a live layout.
            let _ = unsafe { l1.SetCharacterSpacing(0.0, st.letter_spacing, 0.0, range) };
        }
    }
    if st.tabular {
        // SAFETY: COM calls on live objects.
        unsafe {
            if let Ok(t) = f.CreateTypography() {
                let _ = t.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                    parameter: 1,
                });
                let _ = lay.SetTypography(&t, range);
            }
        }
    }
    let mut m = DWRITE_TEXT_METRICS::default();
    // SAFETY: out-pointer to a local.
    let extent = unsafe { lay.GetMetrics(&mut m) }
        .is_ok()
        .then_some(TextExtent {
            left: m.left,
            top: m.top,
            width: m.widthIncludingTrailingWhitespace,
            height: m.height,
        });
    with(|s| {
        let e = LayoutEntry {
            hash,
            text: text.to_string(),
            style: *st,
            w,
            h,
            layout: lay.clone(),
            extent,
            stamp: s.clock,
        };
        if s.layouts.len() < LAYOUT_CAPACITY {
            s.layouts.push(e);
        } else if let Some(victim) = s.layouts.iter_mut().min_by_key(|e| e.stamp) {
            *victim = e;
        }
    });
    Some((lay, extent))
}

/// Size of the laid-out text (width includes trailing whitespace).
pub fn measure(text: &str, st: &TextStyle) -> (f32, f32) {
    if text.is_empty() {
        return (0.0, 0.0);
    }
    let mut st = *st;
    st.wrap = false;
    match layout_with_extent(text, &st, 100_000.0, 100_000.0) {
        Some((_, Some(e))) => (e.width, e.height),
        _ => (0.0, 0.0),
    }
}

/// Releases every cached object (call before `CoUninitialize` at exit).
pub fn shutdown() {
    with(|s| *s = State::default());
}
