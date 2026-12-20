//! The light and dark themes from `docs/design/tokens.json`.
//!
//! Every colour, gradient, icon gradient and font role is a typed enum
//! variant ([`C`], [`G`], [`IconGrad`], [`Font`]) with a light and a dark
//! value, generated at compile time by `build.rs`. Layout never depends on
//! the theme; only values change.
//!
//! The visible theme follows a [`Mode`]: Light, Dark or Follow Windows (the
//! default). Follow Windows uses `AppsUseLightTheme` (read by the window
//! module on Windows). When Windows runs in High Contrast every role maps to
//! a system colour instead.
//!
//! State is per thread (the UI thread). Changing it does not repaint
//! anything by itself: on Windows use `window::apply_theme`, which also
//! updates the DWM frame of every window.

use std::cell::Cell;

/// A colour with straight (not premultiplied) alpha, components 0..=1.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rgba {
    /// Red 0..=1.
    pub r: f32,
    /// Green 0..=1.
    pub g: f32,
    /// Blue 0..=1.
    pub b: f32,
    /// Alpha 0..=1.
    pub a: f32,
}

impl Rgba {
    /// From 8-bit channels and a 0..=1 alpha.
    pub const fn rgb8(r: u8, g: u8, b: u8, a: f32) -> Rgba {
        Rgba {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a,
        }
    }

    /// From `0xRRGGBB`, opaque.
    pub const fn hex(v: u32) -> Rgba {
        Rgba::rgb8((v >> 16) as u8, (v >> 8) as u8, v as u8, 1.0)
    }

    /// Fully transparent black.
    pub const TRANSPARENT: Rgba = Rgba {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };
    /// Opaque white.
    pub const WHITE: Rgba = Rgba {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };

    /// Same colour with alpha multiplied by `k`.
    pub fn fade(self, k: f32) -> Rgba {
        Rgba {
            a: self.a * k,
            ..self
        }
    }

    /// Same colour with alpha replaced.
    pub fn with_alpha(self, a: f32) -> Rgba {
        Rgba { a, ..self }
    }

    /// Moves the colour `k` (0..=1) of the way to white; alpha unchanged.
    /// Used for the design's "brightened N %" hover states.
    pub fn brighten(self, k: f32) -> Rgba {
        Rgba {
            r: self.r + (1.0 - self.r) * k,
            g: self.g + (1.0 - self.g) * k,
            b: self.b + (1.0 - self.b) * k,
            a: self.a,
        }
    }

    /// Linear mix `self → other` by `t`, alpha included.
    pub fn mix(self, other: Rgba, t: f32) -> Rgba {
        Rgba {
            r: self.r + (other.r - self.r) * t,
            g: self.g + (other.g - self.g) * t,
            b: self.b + (other.b - self.b) * t,
            a: self.a + (other.a - self.a) * t,
        }
    }

    /// A key for caches: 8 bits per channel.
    pub fn key(self) -> u32 {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        q(self.r) << 24 | q(self.g) << 16 | q(self.b) << 8 | q(self.a)
    }
}

/// One stop of a [`Gradient`]: offset 0..=1 along the gradient line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientStop {
    /// Position along the gradient, 0..=1.
    pub offset: f32,
    /// Colour at that position.
    pub color: Rgba,
}

/// A linear gradient across a box: top → bottom, or left → right when
/// `horizontal`. Stops are as designed, including the 2010 gloss break.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gradient {
    /// Left → right instead of top → bottom.
    pub horizontal: bool,
    /// Stops in offset order.
    pub stops: &'static [GradientStop],
}

impl Gradient {
    /// The colour at `t` (0..=1) along the gradient.
    pub fn at(&self, t: f32) -> Rgba {
        let s = self.stops;
        match s {
            [] => Rgba::TRANSPARENT,
            [one] => one.color,
            _ => {
                if t <= s[0].offset {
                    return s[0].color;
                }
                for w in s.windows(2) {
                    if t <= w[1].offset {
                        let span = (w[1].offset - w[0].offset).max(1e-6);
                        return w[0].color.mix(w[1].color, (t - w[0].offset) / span);
                    }
                }
                s[s.len() - 1].color
            }
        }
    }
}

/// Size and weight of a text role.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontSpec {
    /// Size in DIPs (CSS px).
    pub size: f32,
    /// Line box height in DIPs; 0 = not specified (use the base 16).
    pub line_height: f32,
    /// CSS weight (400 regular, 700 bold).
    pub weight: u16,
    /// Weight in the role's emphasised state (selected tab, playing row).
    pub alt_weight: u16,
    /// Extra advance per character in DIPs.
    pub letter_spacing: f32,
    /// Digits should use tabular figures.
    pub tabular: bool,
}

include!(concat!(env!("OUT_DIR"), "/tokens.rs"));

impl C {
    /// The token name in `tokens.json` (`colors.<name>`).
    pub fn token(self) -> &'static str {
        COLOR_NAMES[self.index()]
    }
}

impl Font {
    /// Size, weight and spacing of this role.
    pub fn spec(self) -> FontSpec {
        FONTS[self.index()]
    }
}

/// Which of the two designed themes is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Variant {
    /// From "Silver".
    Light,
    /// From "Midnight".
    Dark,
}

impl Variant {
    fn idx(self) -> usize {
        match self {
            Variant::Light => 0,
            Variant::Dark => 1,
        }
    }

    /// The other variant (what the skin button switches to).
    pub fn other(self) -> Variant {
        match self {
            Variant::Light => Variant::Dark,
            Variant::Dark => Variant::Light,
        }
    }

    /// "Light" / "Dark".
    pub fn label(self) -> &'static str {
        match self {
            Variant::Light => "Light",
            Variant::Dark => "Dark",
        }
    }
}

/// The user's theme choice (settings key `theme`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Mode {
    /// Always light.
    Light,
    /// Always dark.
    Dark,
    /// Follow `AppsUseLightTheme` (missing = light). The default.
    #[default]
    FollowWindows,
}

impl Mode {
    /// The settings value: `light`, `dark` or `system`.
    pub fn as_setting(self) -> &'static str {
        match self {
            Mode::Light => "light",
            Mode::Dark => "dark",
            Mode::FollowWindows => "system",
        }
    }

    /// Parses a settings value; anything unknown is Follow Windows.
    pub fn from_setting(s: &str) -> Mode {
        match s.trim() {
            "light" => Mode::Light,
            "dark" => Mode::Dark,
            _ => Mode::FollowWindows,
        }
    }
}

/// System colours used in High Contrast mode instead of the designed values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HighContrast {
    /// COLOR_WINDOW
    pub window: Rgba,
    /// COLOR_WINDOWTEXT
    pub window_text: Rgba,
    /// COLOR_HIGHLIGHT
    pub highlight: Rgba,
    /// COLOR_HIGHLIGHTTEXT
    pub highlight_text: Rgba,
    /// COLOR_BTNFACE
    pub button_face: Rgba,
    /// COLOR_BTNTEXT
    pub button_text: Rgba,
    /// COLOR_GRAYTEXT
    pub gray_text: Rgba,
    /// COLOR_HOTLIGHT
    pub hot: Rgba,
}

/// Which system colour a role becomes in High Contrast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HcRole {
    Window,
    WindowText,
    Highlight,
    HighlightText,
    Face,
    FaceText,
    Gray,
    Hot,
    None,
}

fn hc_role_for(name: &str) -> HcRole {
    let has = |s: &str| name.contains(s);
    if has("Drop")
        || has("Shadow")
        || has("Inset")
        || has("Below")
        || has("highlight")
        || has("Highlight")
        || has("Inner")
        || has("HoverBg")
        || has("PressedBg")
        || has("HoverHi")
        || has("HoverLo")
        || name == "etchLight"
        || name == "lcdSegOff"
        || name == "menuGutterLight"
    {
        return HcRole::None;
    }
    if name.starts_with("rowSelText") || name == "focusRingOnSel" {
        return HcRole::HighlightText;
    }
    if name.starts_with("rowSel")
        || name == "llineBar"
        || name == "repeatBadge"
        || name == "lcdProgress"
        || name == "radioDot"
    {
        return HcRole::Highlight;
    }
    if has("accent")
        || has("playing")
        || has("karaoke")
        || name == "lcdSegOn"
        || has("Checked")
        || name == "lyricStamp"
    {
        return HcRole::Hot;
    }
    if name == "placeholder"
        || name == "text3"
        || name == "transportGlyphOff"
        || name == "llineBarOff"
        || has("Far")
    {
        return HcRole::Gray;
    }
    if name.starts_with("btn")
        || name.starts_with("cap")
        || name.starts_with("transport")
        || name.starts_with("tab")
    {
        return HcRole::FaceText;
    }
    if has("Bg") || name == "rowAlt" || name == "listBg" || has("Track") {
        return HcRole::Window;
    }
    HcRole::WindowText
}

fn hc_gradient_role(g: G) -> HcRole {
    match g {
        G::RowSel | G::Fill | G::KnobDot | G::TabRule | G::PlayGel => HcRole::Highlight,
        G::Field
        | G::LyricsBg
        | G::LyricsFadeTop
        | G::LyricsFadeBottom
        | G::Lcd
        | G::Groove
        | G::SbTrack => HcRole::Window,
        G::RowHover | G::MenuHover | G::BtnHover => HcRole::Hot,
        _ => HcRole::Face,
    }
}

/// The resolved theme: a designed variant, or High Contrast system colours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    /// The designed variant (also used for High Contrast icon shapes).
    pub variant: Variant,
    /// Set when Windows is in High Contrast: draw with these instead.
    pub high_contrast: Option<HighContrast>,
}

impl Theme {
    /// The designed light theme.
    pub const LIGHT: Theme = Theme {
        variant: Variant::Light,
        high_contrast: None,
    };
    /// The designed dark theme.
    pub const DARK: Theme = Theme {
        variant: Variant::Dark,
        high_contrast: None,
    };

    fn hc(&self, role: HcRole) -> Option<Rgba> {
        let h = self.high_contrast?;
        Some(match role {
            HcRole::Window => h.window,
            HcRole::WindowText => h.window_text,
            HcRole::Highlight => h.highlight,
            HcRole::HighlightText => h.highlight_text,
            HcRole::Face => h.button_face,
            HcRole::FaceText => h.button_text,
            HcRole::Gray => h.gray_text,
            HcRole::Hot => h.hot,
            HcRole::None => Rgba::TRANSPARENT,
        })
    }

    /// True for the dark variant.
    pub fn is_dark(&self) -> bool {
        self.variant == Variant::Dark
    }

    /// A colour role.
    pub fn c(&self, c: C) -> Rgba {
        if self.high_contrast.is_some() {
            return self.hc(hc_role_for(c.token())).unwrap_or_default();
        }
        COLORS[c.index()][self.variant.idx()]
    }

    /// A gradient role. In High Contrast this is a flat system colour.
    pub fn g(&self, g: G) -> Gradient {
        if let Some(col) = self.hc(hc_gradient_role(g)) {
            return Gradient {
                horizontal: false,
                stops: hc_stops(col),
            };
        }
        GRADIENTS[g.index()][self.variant.idx()]
    }

    /// An icon gradient (top, bottom).
    pub fn icon(&self, g: IconGrad) -> [Rgba; 2] {
        if let Some(col) = self.hc(HcRole::WindowText) {
            return [col, col];
        }
        ICON_GRADIENTS[g.index()][self.variant.idx()]
    }

    /// Picks the light or the dark value of a pair not in the tokens
    /// (icon outline strokes written inline in the mockup).
    pub fn pick(&self, light: Rgba, dark: Rgba) -> Rgba {
        if let Some(col) = self.hc(HcRole::WindowText) {
            return col;
        }
        match self.variant {
            Variant::Light => light,
            Variant::Dark => dark,
        }
    }
}

/// High Contrast gradients are flat; their single stop must be 'static.
/// The few distinct system colours are leaked once each (bounded: the
/// cache holds at most 64 entries, then reuses the last).
fn hc_stops(c: Rgba) -> &'static [GradientStop] {
    thread_local! {
        static CACHE: std::cell::RefCell<Vec<(u32, &'static [GradientStop])>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let k = c.key();
        if let Some((_, s)) = cache.iter().find(|(key, _)| *key == k) {
            return *s;
        }
        let s: &'static [GradientStop] = Box::leak(Box::new([GradientStop {
            offset: 0.0,
            color: c,
        }]));
        if cache.len() < 64 {
            cache.push((k, s));
        }
        s
    })
}

#[derive(Clone, Copy)]
struct State {
    mode: Mode,
    system_dark: bool,
    high_contrast: Option<HighContrast>,
    generation: u32,
}

thread_local! {
    static STATE: Cell<State> = const {
        Cell::new(State { mode: Mode::FollowWindows, system_dark: false, high_contrast: None, generation: 0 })
    };
}

fn resolve(s: &State) -> Theme {
    let variant = match s.mode {
        Mode::Light => Variant::Light,
        Mode::Dark => Variant::Dark,
        Mode::FollowWindows if s.system_dark => Variant::Dark,
        Mode::FollowWindows => Variant::Light,
    };
    Theme {
        variant,
        high_contrast: s.high_contrast,
    }
}

fn update(f: impl FnOnce(&mut State)) -> bool {
    STATE.with(|cell| {
        let mut s = cell.get();
        let before = resolve(&s);
        f(&mut s);
        let changed = resolve(&s) != before;
        if changed {
            s.generation = s.generation.wrapping_add(1);
        }
        cell.set(s);
        changed
    })
}

/// The theme to draw with now.
pub fn current() -> Theme {
    STATE.with(|c| resolve(&c.get()))
}

/// The user's choice.
pub fn mode() -> Mode {
    STATE.with(|c| c.get().mode)
}

/// Whether Windows currently asks apps for dark mode (as last reported).
pub fn system_dark() -> bool {
    STATE.with(|c| c.get().system_dark)
}

/// Bumped every time the visible theme changes (windows compare it to know
/// when to drop cached colours).
pub fn generation() -> u32 {
    STATE.with(|c| c.get().generation)
}

/// Sets the user's choice. Returns true if the visible theme changed.
pub fn set_mode(mode: Mode) -> bool {
    update(|s| s.mode = mode)
}

/// Records the system state (AppsUseLightTheme, High Contrast). Returns true
/// if the visible theme changed.
pub fn set_system(dark: bool, high_contrast: Option<HighContrast>) -> bool {
    update(|s| {
        s.system_dark = dark;
        s.high_contrast = high_contrast;
    })
}

/// The skin (T-shirt) button: flips the visible variant and stores that as
/// an explicit choice, leaving Follow Windows. Returns the new mode.
pub fn flip() -> Mode {
    let next = match current().variant.other() {
        Variant::Light => Mode::Light,
        Variant::Dark => Mode::Dark,
    };
    set_mode(next);
    next
}

/// Tooltip of the skin button, e.g. "Skin: Light (Follow Windows) · click: Dark".
pub fn skin_tooltip() -> String {
    let v = current().variant;
    let follow = if mode() == Mode::FollowWindows {
        " (Follow Windows)"
    } else {
        ""
    };
    format!("Skin: {}{follow} · click: {}", v.label(), v.other().label())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_loaded_per_theme() {
        assert_eq!(Theme::LIGHT.c(C::ListBg), Rgba::hex(0xffffff));
        assert_eq!(Theme::DARK.c(C::ListBg), Rgba::hex(0x151b23));
        assert_eq!(Theme::DARK.c(C::Highlight), Rgba::rgb8(255, 255, 255, 0.16));
        assert_eq!(C::WindowBorder.token(), "windowBorder");
        let g = Theme::LIGHT.g(G::CapBtn);
        assert!(!g.horizontal);
        assert_eq!(g.stops.len(), 4);
        assert!(Theme::DARK.g(G::SbTrack).horizontal);
        assert_eq!(Theme::LIGHT.icon(IconGrad::Blue)[0], Rgba::hex(0x7ab6f2));
        assert_eq!(Font::LcdLabel.spec().weight, 700);
        assert_eq!(Font::Tab.spec().alt_weight, 700);
        assert!(Font::RowTime.spec().tabular);
        assert_eq!(Font::Base.spec().line_height, 16.0);
    }

    #[test]
    fn seven_segment_tables() {
        assert_eq!(SEG_POLYS.len(), 7);
        assert_eq!(SEG_DIGITS[8], 0x7f);
        assert_eq!(SEG_DIGITS[1].count_ones(), 2);
        assert_eq!(SEG_DASH.count_ones(), 1);
    }

    #[test]
    fn gradient_sampling() {
        let g = Theme::LIGHT.g(G::TitleBar);
        assert_eq!(g.at(0.0), Rgba::hex(0xf2f6fb));
        assert_eq!(g.at(1.0), Rgba::hex(0xe2e9f3));
        let mid = g.at(0.5);
        assert!(mid.r < 0.95 && mid.r > 0.88);
    }

    #[test]
    fn mode_resolution_and_skin_flip() {
        assert_eq!(Mode::from_setting("dark"), Mode::Dark);
        assert_eq!(Mode::from_setting("bogus"), Mode::FollowWindows);
        assert_eq!(Mode::FollowWindows.as_setting(), "system");

        set_mode(Mode::FollowWindows);
        set_system(false, None);
        assert_eq!(current().variant, Variant::Light);
        assert_eq!(skin_tooltip(), "Skin: Light (Follow Windows) · click: Dark");
        let g = generation();
        assert!(set_system(true, None));
        assert_eq!(current().variant, Variant::Dark);
        assert_ne!(generation(), g);
        assert!(!set_mode(Mode::Dark)); // same visible theme
        assert_eq!(flip(), Mode::Light);
        assert_eq!(current().variant, Variant::Light);
        assert_eq!(skin_tooltip(), "Skin: Light · click: Dark");
    }

    #[test]
    fn high_contrast_uses_system_colours() {
        let hc = HighContrast {
            window: Rgba::hex(0x000000),
            window_text: Rgba::hex(0xffffff),
            highlight: Rgba::hex(0x1aebff),
            highlight_text: Rgba::hex(0x000000),
            button_face: Rgba::hex(0x000000),
            button_text: Rgba::hex(0xffffff),
            gray_text: Rgba::hex(0x3ff23f),
            hot: Rgba::hex(0xffff00),
        };
        let t = Theme {
            variant: Variant::Light,
            high_contrast: Some(hc),
        };
        assert_eq!(t.c(C::ListBg), hc.window);
        assert_eq!(t.c(C::RowText), hc.window_text);
        assert_eq!(t.c(C::RowSelText), hc.highlight_text);
        assert_eq!(t.c(C::PlayingText), hc.hot);
        assert_eq!(t.c(C::TextDrop).a, 0.0);
        assert_eq!(t.g(G::RowSel).at(0.3), hc.highlight);
    }
}
