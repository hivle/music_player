//! How text is styled and which fonts it uses: the part of [`crate::gfx`]
//! that does not depend on the text backend.

/// CJK families tried, in order, for characters the UI font lacks: the
/// Windows UI fonts first, then fonts Wine setups commonly have.
#[cfg(not(target_os = "macos"))]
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
/// CJK families tried, in order, for characters the UI font lacks. PingFang
/// is the system's own, but newer systems keep it where only their text
/// engine finds it; the others are plain font files on every Mac.
#[cfg(target_os = "macos")]
pub const CJK_FALLBACK: &[&str] = &[
    "PingFang SC",
    "Hiragino Sans GB",
    "Heiti SC",
    "Hiragino Sans",
    "Apple SD Gothic Neo",
    "Heiti TC",
    "Arial Unicode MS",
];

/// The code points drawn with the CJK fallback chain when the UI font
/// lacks them; everything else the UI font lacks goes to the system's own
/// fallback.
pub const CJK_RANGES: &[(u32, u32)] = &[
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

/// UI font candidates when `WP_FONT` is not set (first installed wins).
#[cfg(not(target_os = "macos"))]
pub const UI_FONTS: &[&str] = &[
    "Segoe UI",
    "Microsoft YaHei UI",
    "Tahoma",
    "Noto Sans",
    "DejaVu Sans",
    "Liberation Sans",
    "Arial",
];
/// UI font candidates when `WP_FONT` is not set (first usable one wins).
/// The first two are the names the system's font (San Francisco) has in its
/// file.
#[cfg(target_os = "macos")]
pub const UI_FONTS: &[&str] = &[
    "System Font",
    ".SF NS",
    "Helvetica Neue",
    "Lucida Grande",
    "Arial",
];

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
