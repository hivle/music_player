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
    /// Green, with hills and leaves.
    Forest,
    /// Black, with a glowing display.
    Black,
    /// Wood and an amber display.
    Walnut,
    /// Pink, with petals.
    Sakura,
}

impl Variant {
    /// Every skin: the light ones, then the dark ones.
    pub const ALL: [Variant; 6] = [
        Variant::Light,
        Variant::Forest,
        Variant::Sakura,
        Variant::Dark,
        Variant::Black,
        Variant::Walnut,
    ];

    /// Light text on dark.
    pub const fn is_dark(self) -> bool {
        matches!(self, Variant::Dark | Variant::Black | Variant::Walnut)
    }

    /// Its name in the settings.
    fn setting(self) -> &'static str {
        match self {
            Variant::Light => "light",
            Variant::Dark => "dark",
            Variant::Forest => "forest",
            Variant::Black => "black",
            Variant::Walnut => "walnut",
            Variant::Sakura => "sakura",
        }
    }

    fn idx(self) -> usize {
        self as usize
    }

    /// The other variant (what the skin button switches to).
    pub fn other(self) -> Variant {
        match self {
            Variant::Light | Variant::Forest | Variant::Sakura => Variant::Dark,
            _ => Variant::Light,
        }
    }

    /// "Light" / "Dark".
    pub fn label(self) -> &'static str {
        match self {
            Variant::Light => "Light",
            Variant::Dark => "Dark",
            Variant::Forest => "Forest",
            Variant::Black => "Black",
            Variant::Walnut => "Walnut",
            Variant::Sakura => "Sakura",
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
    /// A skin of its own.
    Skin(Variant),
    /// As `FollowWindows`, with these skins for light and dark
    /// ([`Mode::follow`] makes it).
    Follow(Variant, Variant),
    /// Follow `AppsUseLightTheme` (missing = light). The default.
    #[default]
    FollowWindows,
}

impl Mode {
    /// This skin, whatever the system does.
    pub fn fixed(v: Variant) -> Mode {
        match v {
            Variant::Light => Mode::Light,
            Variant::Dark => Mode::Dark,
            v => Mode::Skin(v),
        }
    }

    /// One skin while the system is light and one while it is dark.
    pub fn follow(light: Variant, dark: Variant) -> Mode {
        if (light, dark) == (Variant::Light, Variant::Dark) || light.is_dark() || !dark.is_dark() {
            return Mode::FollowWindows;
        }
        Mode::Follow(light, dark)
    }

    /// The skins for a light and a dark system, if the system decides.
    pub fn pair(self) -> Option<(Variant, Variant)> {
        match self {
            Mode::FollowWindows => Some((Variant::Light, Variant::Dark)),
            Mode::Follow(light, dark) => Some((light, dark)),
            _ => None,
        }
    }

    /// The choice after `v` was picked from the list: the only skin, or the
    /// one for its half of the day.
    pub fn picked(self, v: Variant) -> Mode {
        match self.pair() {
            Some((light, _)) if v.is_dark() => Mode::follow(light, v),
            Some((_, dark)) => Mode::follow(v, dark),
            None => Mode::fixed(v),
        }
    }

    /// The choice after "Follow Windows" was switched, while `v` is shown.
    /// `kept` are the skins last chosen for light and dark ([`kept`]).
    pub fn follow_switched(self, v: Variant, kept: (Variant, Variant)) -> Mode {
        match self.pair() {
            Some(_) => Mode::fixed(v),
            None => Mode::follow(kept.0, kept.1).picked(v),
        }
    }

    /// The settings value: the name of a skin, `system`, or
    /// `system:<light>:<dark>`.
    pub fn as_setting(self) -> String {
        match self {
            Mode::Light => "light".into(),
            Mode::Dark => "dark".into(),
            Mode::Skin(v) => v.setting().into(),
            Mode::Follow(l, d) => format!("system:{}:{}", l.setting(), d.setting()),
            Mode::FollowWindows => "system".into(),
        }
    }

    /// Parses a settings value; anything unknown is Follow Windows.
    pub fn from_setting(s: &str) -> Mode {
        let skin = |s: &str| Variant::ALL.into_iter().find(|v| v.setting() == s);
        let s = s.trim();
        if let Some((l, d)) = s.strip_prefix("system:").and_then(|p| p.split_once(':')) {
            let light = skin(l).unwrap_or(Variant::Light);
            return Mode::follow(light, skin(d).unwrap_or(Variant::Dark));
        }
        skin(s).map_or(Mode::FollowWindows, Mode::fixed)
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
        || name == "barsOff"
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
        || name == "barsOn"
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
        | G::SbTrack
        | G::Notice => HcRole::Window,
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
        self.variant.is_dark()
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
        if self.is_dark() {
            dark
        } else {
            light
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
    /// The skins last chosen for light and for dark.
    kept: (Variant, Variant),
    system_dark: bool,
    high_contrast: Option<HighContrast>,
    generation: u32,
}

thread_local! {
    static STATE: Cell<State> = const {
        Cell::new(State { mode: Mode::FollowWindows, kept: (Variant::Light, Variant::Dark), system_dark: false, high_contrast: None, generation: 0 })
    };
}

fn resolve(s: &State) -> Theme {
    let variant = match (s.mode, s.mode.pair()) {
        (_, Some((_, dark))) if s.system_dark => dark,
        (_, Some((light, _))) => light,
        (Mode::Light, _) => Variant::Light,
        (Mode::Dark, _) => Variant::Dark,
        (Mode::Skin(v), _) => v,
        (Mode::FollowWindows | Mode::Follow(..), None) => Variant::Light,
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
    update(|s| {
        s.mode = mode;
        s.kept = match mode.pair() {
            Some(pair) => pair,
            None => {
                let v = resolve(s).variant;
                if v.is_dark() {
                    (s.kept.0, v)
                } else {
                    (v, s.kept.1)
                }
            }
        };
    })
}

/// The skins last chosen for light and for dark (since the start).
pub fn kept() -> (Variant, Variant) {
    STATE.with(|c| c.get().kept)
}

/// Records the system state (AppsUseLightTheme, High Contrast). Returns true
/// if the visible theme changed.
pub fn set_system(dark: bool, high_contrast: Option<HighContrast>) -> bool {
    update(|s| {
        s.system_dark = dark;
        s.high_contrast = high_contrast;
    })
}

/// Ctrl+T: from light to dark or back, to the skin last chosen there, and
/// stores that as an explicit choice, leaving Follow Windows. Returns the
/// new mode.
pub fn flip() -> Mode {
    let (light, dark) = kept();
    let to = if current().variant.is_dark() {
        light
    } else {
        dark
    };
    let next = Mode::fixed(to);
    set_mode(next);
    next
}

/// Tooltip of the skin button, e.g. "Skin: Light (Follow Windows) · click:
/// Dark" (elsewhere: "Follow the system").
pub fn skin_tooltip() -> String {
    let v = current().variant;
    let follow = if mode().pair().is_some() {
        if cfg!(windows) {
            " (Follow Windows)"
        } else {
            " (Follow the system)"
        }
    } else {
        ""
    };
    format!("Skin: {}{follow} · click: {}", v.label(), v.other().label())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::Value;
    use crate::recolor::Skin;

    #[test]
    fn tokens_are_loaded_per_theme() {
        assert_eq!(Theme::LIGHT.c(C::ListBg), Rgba::hex(0xffffff));
        assert_eq!(Theme::DARK.c(C::ListBg), Rgba::hex(0x181818));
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
    fn quality_badges_keep_their_colours() {
        for v in Variant::ALL {
            let t = Theme {
                variant: v,
                high_contrast: None,
            };
            let base = if v.is_dark() {
                &Theme::DARK
            } else {
                &Theme::LIGHT
            };
            for c in [C::HiRes, C::Sq, C::Hq] {
                assert_eq!(t.c(c), base.c(c), "{v:?} {c:?}");
            }
        }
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
        assert_eq!(g.at(0.0), Rgba::hex(0xfcfcfd));
        assert_eq!(g.at(1.0), Rgba::hex(0xe9eaec));
        let mid = g.at(0.5);
        assert!(mid.r < 0.98 && mid.r > 0.92);
    }

    #[test]
    fn a_skin_for_light_and_one_for_dark() {
        use Variant::*;
        let at = |m: Mode, dark: bool| {
            let s = State {
                mode: m,
                kept: (Light, Dark),
                system_dark: dark,
                high_contrast: None,
                generation: 0,
            };
            resolve(&s).variant
        };
        // Alone: whatever the system does.
        let forest = Mode::FollowWindows
            .follow_switched(Light, (Light, Dark))
            .picked(Forest);
        assert_eq!((at(forest, false), at(forest, true)), (Forest, Forest));
        assert_eq!(forest.picked(Black), Mode::fixed(Black));
        // Each for its half; the first one is kept.
        let both = forest.follow_switched(Forest, (Forest, Dark)).picked(Black);
        assert_eq!((at(both, false), at(both, true)), (Forest, Black));
        assert_eq!(both.picked(Sakura), Mode::Follow(Sakura, Black));
        assert_eq!(
            both.follow_switched(Black, (Forest, Black)),
            Mode::fixed(Black)
        );
        assert_eq!(both.picked(Light).picked(Dark), Mode::FollowWindows);
        // Off and on again: the pair is as it was.
        set_mode(both);
        set_mode(both.follow_switched(Forest, kept()));
        assert_eq!(mode(), Mode::fixed(Forest));
        assert_eq!(mode().follow_switched(Forest, kept()), both);
        // Ctrl+T goes between the two, not to Chrome and Midnight.
        assert_eq!(flip(), Mode::fixed(Black));
        assert_eq!(flip(), Mode::fixed(Forest));
        set_mode(Mode::fixed(Walnut));
        assert_eq!((flip(), flip()), (Mode::fixed(Forest), Mode::fixed(Walnut)));
        set_mode(Mode::FollowWindows);
    }

    #[test]
    fn every_skin_can_be_read() {
        fn light(c: Rgba) -> f32 {
            let f = |v: f32| {
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b)
        }
        // `c` as it looks on `on`.
        fn over(c: Rgba, on: Rgba) -> Rgba {
            let m = |a: f32, b: f32| a * c.a + b * (1.0 - c.a);
            Rgba {
                r: m(c.r, on.r),
                g: m(c.g, on.g),
                b: m(c.b, on.b),
                a: 1.0,
            }
        }
        let mut bad = Vec::new();
        for v in Variant::ALL {
            let t = Theme {
                variant: v,
                high_contrast: None,
            };
            let list = t.c(C::ListBg);
            let (lyrics, lcd) = (t.g(G::LyricsBg), t.g(G::Lcd));
            let mut check = |what: &str, c: C, on: Rgba, least: f32| {
                let (a, b) = (light(over(t.c(c), on)), light(on));
                let got = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                if got < least {
                    bad.push(format!("{v:?}: {c:?} on {what}: {got:.2} < {least}"));
                }
            };
            for c in [C::Text, C::RowText] {
                check("the list", c, list, 7.0);
            }
            for c in [C::PlayingText, C::Text2] {
                check("the list", c, list, 4.0);
            }
            for at in [0.0, 0.5, 1.0] {
                for c in [C::LcdSegOn, C::LcdText, C::LcdTotal] {
                    check("the display", c, lcd.at(at), 4.5);
                }
                for c in [C::LcdLabel, C::LcdText2] {
                    check("the display", c, lcd.at(at), 3.0);
                }
                // (Faded on purpose, but there.)
                for c in [C::LyricFar2, C::LyricFar2Tr, C::LyricFarTr] {
                    check("the lyrics", c, lyrics.at(at), 1.9);
                }
                check(
                    "a button",
                    C::TransportGlyphOff,
                    t.g(G::RoundFace).at(at),
                    1.5,
                );
                check("the play bar", C::Speaker, t.g(G::PlayBar).at(at), 3.0);
                check("a button", C::BtnText, t.g(G::Btn).at(at), 4.5);
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }

    #[test]
    fn mode_resolution_and_skin_flip() {
        assert_eq!(Mode::from_setting("dark"), Mode::Dark);
        assert_eq!(Mode::from_setting("bogus"), Mode::FollowWindows);
        assert_eq!(Mode::FollowWindows.as_setting(), "system");

        set_mode(Mode::FollowWindows);
        set_system(false, None);
        assert_eq!(current().variant, Variant::Light);
        let system = if cfg!(windows) {
            "Windows"
        } else {
            "the system"
        };
        assert_eq!(
            skin_tooltip(),
            format!("Skin: Light (Follow {system}) · click: Dark")
        );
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

    /// The design, read again at test time: what the generated tables must
    /// say.
    fn tokens() -> crate::json::Value {
        crate::json::parse(include_str!("../../../docs/design/tokens.json")).unwrap()
    }

    fn css(v: &crate::json::Value, what: &str) -> Rgba {
        let s = v.as_str().unwrap_or_else(|| panic!("{what}: not a string"));
        let c = crate::json::parse_css_color(s).unwrap_or_else(|| panic!("{what}: {s:?}"));
        Rgba::rgb8(c[0] as u8, c[1] as u8, c[2] as u8, c[3])
    }

    /// Every theme with its entry in `skins` (in the order of the tables).
    fn themes(root: &Value) -> Vec<(Theme, &str, Skin<'_>)> {
        let skins = root.get("skins").unwrap().as_object().unwrap();
        assert_eq!(skins.len(), Variant::ALL.len());
        let theme = |name: &str| Theme {
            variant: Variant::ALL
                .into_iter()
                .find(|v| v.setting() == name)
                .unwrap(),
            high_contrast: None,
        };
        skins
            .iter()
            .map(|(name, v)| {
                let base = v.get("base").unwrap().as_str().unwrap();
                assert_eq!(base == "dark", theme(name).is_dark(), "{name}");
                (theme(name), name.as_str(), Skin { base, v })
            })
            .collect()
    }

    /// The design's value `v` of `role`, in `skin`.
    fn recoloured(skin: &Skin<'_>, v: &Value, role: &str) -> Rgba {
        let text = skin.css(v.as_str().unwrap(), role);
        css(&Value::Str(text), role)
    }

    const BOTH: [(Theme, &str); 2] = [(Theme::LIGHT, "light"), (Theme::DARK, "dark")];

    #[test]
    fn every_colour_token_is_loaded_for_every_skin() {
        let root = tokens();
        let themes = themes(&root);
        let colors = root.get("colors").unwrap().as_object().unwrap();
        assert_eq!(colors.len(), C::COUNT, "one role per token");
        assert_eq!(C::ALL.len(), C::COUNT);
        for (i, c) in C::ALL.into_iter().enumerate() {
            assert_eq!(c.index(), i);
            // Same order as the design, so the name finds the same token.
            assert_eq!(colors[i].0, c.token());
            let entry = root.get("colors").unwrap().get(c.token()).unwrap();
            assert_eq!(
                entry.as_object().map(|o| o.len()),
                Some(2),
                "{}: exactly light and dark",
                c.token()
            );
            for (theme, name, skin) in &themes {
                let what = format!("colors.{}: {name}", c.token());
                let own = skin.v.get("colors").and_then(|o| o.get(c.token()));
                let want = match own {
                    Some(own) => css(own, &what),
                    None => recoloured(skin, entry.get(skin.base).unwrap(), c.token()),
                };
                assert_eq!(theme.c(c), want, "{what}");
            }
        }
        // Token names are unique: no role shadows another.
        let mut names: Vec<&str> = C::ALL.iter().map(|c| c.token()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), C::COUNT);
    }

    #[test]
    fn colours_are_valid_in_both_themes() {
        for (theme, key) in BOTH {
            for c in C::ALL {
                let v = theme.c(c);
                for ch in [v.r, v.g, v.b, v.a] {
                    assert!((0.0..=1.0).contains(&ch), "{} ({key}): {v:?}", c.token());
                }
            }
            // Text must be readable on the list: not the background colour.
            assert_ne!(theme.c(C::Text), theme.c(C::ListBg), "{key}");
            assert_eq!(theme.c(C::Text).a, 1.0);
            assert_eq!(theme.c(C::ListBg).a, 1.0);
        }
        // The two themes are two designs, not one twice.
        let same = C::ALL
            .iter()
            .filter(|&&c| Theme::LIGHT.c(c) == Theme::DARK.c(c))
            .count();
        assert!(
            same < C::COUNT / 2,
            "{same} of {} roles identical",
            C::COUNT
        );
        assert!(Theme::DARK.is_dark() && !Theme::LIGHT.is_dark());
    }

    #[test]
    fn every_gradient_token_is_loaded_for_every_skin() {
        let root = tokens();
        let themes = themes(&root);
        let grads = root.get("gradients").unwrap().as_object().unwrap();
        assert_eq!(grads.len(), G::COUNT);
        for (i, g) in G::ALL.into_iter().enumerate() {
            assert_eq!(g.index(), i);
            let (name, entry) = &grads[i];
            for (theme, of, skin) in &themes {
                let what = format!("gradients.{name}: {of}");
                let own = skin.v.get("gradients").and_then(|o| o.get(name));
                let d = own.unwrap_or_else(|| entry.get(skin.base).unwrap());
                let got = theme.g(g);
                let horizontal = d.get("dir").and_then(|v| v.as_str()) == Some("horizontal");
                assert_eq!(got.horizontal, horizontal, "{what}");
                let stops = d.get("stops").unwrap().as_array().unwrap();
                assert_eq!(got.stops.len(), stops.len(), "{what}");
                assert!(!got.stops.is_empty(), "{what}");
                for (s, want) in got.stops.iter().zip(stops) {
                    let want = want.as_array().unwrap();
                    assert_eq!(s.offset, want[0].as_f64().unwrap() as f32, "{what}");
                    let colour = match own {
                        Some(_) => css(&want[1], &what),
                        None => recoloured(skin, &want[1], name),
                    };
                    assert_eq!(s.color, colour, "{what}");
                }
                // Offsets run 0..=1 in order: Direct2D needs them sorted.
                assert!((0.0..=1.0).contains(&got.stops[0].offset), "{what}");
                assert!(
                    got.stops.windows(2).all(|w| w[0].offset <= w[1].offset),
                    "{what}"
                );
                assert!(got.stops[got.stops.len() - 1].offset <= 1.0, "{what}");
            }
        }
    }

    #[test]
    fn gradient_sampling_stays_between_its_stops() {
        for (theme, _) in BOTH {
            for g in G::ALL {
                let grad = theme.g(g);
                let first = grad.stops[0].color;
                let last = grad.stops[grad.stops.len() - 1].color;
                assert_eq!(grad.at(-1.0), first);
                assert_eq!(grad.at(0.0), first);
                assert_eq!(grad.at(2.0), last);
                for s in grad.stops {
                    // At a stop: that stop, or the one it shares the offset
                    // with (a hard gloss break).
                    let at = grad.at(s.offset);
                    let near = |o: &GradientStop| {
                        let d = [o.color.r - at.r, o.color.g - at.g, o.color.b - at.b];
                        o.offset == s.offset
                            && d.iter().all(|d| d.abs() < 1e-5)
                            && (o.color.a - at.a).abs() < 1e-5
                    };
                    assert!(grad.stops.iter().any(near), "{g:?} at {}", s.offset);
                }
                for k in 0..=40 {
                    let c = grad.at(k as f32 / 40.0);
                    for ch in [c.r, c.g, c.b, c.a] {
                        assert!((-1e-5..=1.0 + 1e-5).contains(&ch), "{g:?} at {k}/40");
                    }
                }
            }
        }
        let none = Gradient {
            horizontal: false,
            stops: &[],
        };
        assert_eq!(none.at(0.5), Rgba::TRANSPARENT);
        assert_eq!(none.at(f32::NAN), Rgba::TRANSPARENT);
        // NaN never panics; it lands on the last stop.
        let g = Theme::LIGHT.g(G::TitleBar);
        assert_eq!(g.at(f32::NAN), g.stops[g.stops.len() - 1].color);
    }

    #[test]
    fn every_icon_gradient_and_font_role_is_loaded() {
        let root = tokens();
        let themes = themes(&root);
        let ig = root.get("iconGradients").unwrap();
        let names: Vec<&String> = ig
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, _)| k)
            .filter(|k| *k != "note")
            .collect();
        assert_eq!(names.len(), IconGrad::COUNT);
        for (g, name) in IconGrad::ALL.into_iter().zip(names) {
            for (theme, of, skin) in &themes {
                let what = format!("iconGradients.{name}: {of}");
                let pair = ig.get(name).unwrap().get(skin.base).unwrap();
                let pair = pair.as_array().unwrap();
                assert_eq!(pair.len(), 2, "{what}");
                assert_eq!(
                    theme.icon(g),
                    [
                        recoloured(skin, &pair[0], name),
                        recoloured(skin, &pair[1], name)
                    ],
                    "{what}"
                );
            }
        }
        let split = root.get("iconSplit").unwrap().get("gSkin").unwrap();
        let split = split.as_array().unwrap();
        assert_eq!(
            SKIN_SPLIT,
            [css(&split[0], "gSkin"), css(&split[1], "gSkin")]
        );

        let font = root.get("font").unwrap();
        let roles = font.get("roles").unwrap().as_object().unwrap();
        assert_eq!(Font::COUNT, roles.len() + 1, "the roles and the base");
        assert_eq!(Font::ALL[0], Font::Base);
        for (f, (name, v)) in Font::ALL[1..].iter().zip(roles) {
            let spec = f.spec();
            let size = v.get("size").and_then(|s| s.as_f64()).unwrap() as f32;
            assert_eq!(spec.size, size, "font.roles.{name}");
            let weight = v.get("weight").and_then(|s| s.as_f64()).unwrap_or(400.0);
            assert_eq!(spec.weight, weight as u16, "font.roles.{name}");
        }
        for f in Font::ALL {
            let s = f.spec();
            assert!(s.size >= 8.0 && s.size <= 40.0, "{f:?}: {s:?}");
            assert!(s.line_height == 0.0 || s.line_height >= s.size, "{f:?}");
            for w in [s.weight, s.alt_weight] {
                assert!((100..=900).contains(&w) && w % 100 == 0, "{f:?}: {w}");
            }
            assert!(s.alt_weight >= s.weight, "{f:?}: emphasis is not lighter");
            assert!(s.letter_spacing.abs() < 4.0, "{f:?}");
        }
        assert!(!FONT_FAMILIES.is_empty());
        assert!(FONT_FAMILIES.iter().all(|f| !f.trim().is_empty()));
    }

    #[test]
    fn seven_segment_tables_match_the_design() {
        let root = tokens();
        let seg = root.get("sevenSegment").unwrap();
        let segments = seg.get("segments").unwrap().as_object().unwrap();
        let letters: Vec<&str> = segments.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(letters, ["a", "b", "c", "d", "e", "f", "g"]);
        for ((_, pts), poly) in segments.iter().zip(SEG_POLYS) {
            let want: Vec<(f32, f32)> = pts
                .as_str()
                .unwrap()
                .split_whitespace()
                .map(|p| {
                    let (x, y) = p.split_once(',').unwrap();
                    (x.parse().unwrap(), y.parse().unwrap())
                })
                .collect();
            assert_eq!(poly, want.as_slice());
        }
        let digits = seg.get("digits").unwrap();
        for (d, &mask) in SEG_DIGITS.iter().enumerate() {
            let lit = digits.get(&d.to_string()).unwrap().as_str().unwrap();
            let want = lit.bytes().fold(0u8, |m, seg| m | 1 << (seg - b'a'));
            assert_eq!(mask, want, "digit {d} lights {lit}");
        }
        assert_eq!(SEG_DASH, 1 << 6);
    }

    fn high_contrast() -> HighContrast {
        HighContrast {
            window: Rgba::hex(0x000000),
            window_text: Rgba::hex(0xffffff),
            highlight: Rgba::hex(0x1aebff),
            highlight_text: Rgba::hex(0x000000),
            button_face: Rgba::hex(0x101010),
            button_text: Rgba::hex(0xfefefe),
            gray_text: Rgba::hex(0x3ff23f),
            hot: Rgba::hex(0xffff00),
        }
    }

    #[test]
    fn high_contrast_maps_every_role_to_a_system_colour() {
        let hc = high_contrast();
        let system = [
            hc.window,
            hc.window_text,
            hc.highlight,
            hc.highlight_text,
            hc.button_face,
            hc.button_text,
            hc.gray_text,
            hc.hot,
        ];
        for variant in [Variant::Light, Variant::Dark] {
            let t = Theme {
                variant,
                high_contrast: Some(hc),
            };
            for c in C::ALL {
                let v = t.c(c);
                // A system colour, or nothing at all (decoration).
                assert!(
                    system.contains(&v) || v == Rgba::TRANSPARENT,
                    "{}: {v:?}",
                    c.token()
                );
            }
            for g in G::ALL {
                let grad = t.g(g);
                assert_eq!(grad.stops.len(), 1, "{g:?} is flat");
                assert!(system.contains(&grad.stops[0].color), "{g:?}");
                assert_eq!(grad.at(0.0), grad.at(1.0));
            }
            for g in IconGrad::ALL {
                assert_eq!(t.icon(g), [hc.window_text; 2]);
            }
            assert_eq!(
                t.pick(Rgba::hex(0x111111), Rgba::hex(0x222222)),
                hc.window_text
            );
            // The same whichever designed variant is underneath.
            assert_eq!(t.c(C::Text), hc.window_text);
            assert_eq!(t.c(C::ListBg), hc.window);
        }
        // Text on its background stays readable.
        let t = Theme {
            variant: Variant::Dark,
            high_contrast: Some(hc),
        };
        assert_ne!(t.c(C::Text), t.c(C::ListBg));
        assert_ne!(t.c(C::RowSelText), t.g(G::RowSel).at(0.5));
    }

    #[test]
    fn high_contrast_gradients_are_stable_across_many_colours() {
        // More distinct system colours than the cache holds: still flat
        // single-stop gradients, never a panic.
        for i in 0..200u32 {
            let mut hc = high_contrast();
            hc.highlight = Rgba::hex(i * 0x010203);
            let t = Theme {
                variant: Variant::Light,
                high_contrast: Some(hc),
            };
            let g = t.g(G::RowSel);
            assert_eq!(g.stops.len(), 1);
            if i < 32 {
                assert_eq!(g.stops[0].color, hc.highlight);
            }
        }
    }

    #[test]
    fn pick_follows_the_variant() {
        let (l, d) = (Rgba::hex(0x111111), Rgba::hex(0xeeeeee));
        assert_eq!(Theme::LIGHT.pick(l, d), l);
        assert_eq!(Theme::DARK.pick(l, d), d);
        assert_eq!(Variant::Light.other(), Variant::Dark);
        assert_eq!(Variant::Dark.other().other(), Variant::Dark);
        assert_eq!(
            (Variant::Light.label(), Variant::Dark.label()),
            ("Light", "Dark")
        );
    }

    #[test]
    fn rgba_helpers() {
        let c = Rgba::hex(0x336699);
        assert_eq!(c, Rgba::rgb8(0x33, 0x66, 0x99, 1.0));
        assert_eq!(c.key(), 0x336699ff);
        assert_eq!(Rgba::rgb8(255, 0, 128, 0.5).key(), 0xff008080);
        assert_eq!(Rgba::TRANSPARENT.key(), 0);
        assert_eq!(Rgba::WHITE.key(), 0xffffffff);
        // Out-of-range channels are clamped in the key, never wrapped.
        let wild = Rgba {
            r: 7.0,
            g: -3.0,
            b: f32::NAN,
            a: 2.0,
        };
        assert_eq!(wild.key(), 0xff0000ff);
        assert_eq!(c.fade(0.5).a, 0.5);
        assert_eq!(c.fade(0.5).fade(0.5).a, 0.25);
        assert_eq!(c.with_alpha(0.2), Rgba { a: 0.2, ..c });
        assert_eq!(c.brighten(0.0), c);
        assert_eq!(c.brighten(1.0), Rgba::WHITE);
        assert_eq!(c.fade(0.3).brighten(1.0).a, 0.3);
        assert_eq!(c.mix(Rgba::WHITE, 0.0), c);
        assert_eq!(c.mix(Rgba::WHITE, 1.0), Rgba::WHITE);
        let half = Rgba::hex(0x000000).mix(Rgba::WHITE.with_alpha(0.0), 0.5);
        assert_eq!(
            half,
            Rgba {
                r: 0.5,
                g: 0.5,
                b: 0.5,
                a: 0.5
            }
        );
    }

    #[test]
    fn mode_settings_round_trip() {
        for m in Variant::ALL.map(Mode::fixed) {
            assert_eq!(Mode::from_setting(&m.as_setting()), m);
            assert_eq!(m.pair(), None);
        }
        for light in Variant::ALL {
            for dark in Variant::ALL {
                let m = Mode::follow(light, dark);
                assert_eq!(Mode::from_setting(&m.as_setting()), m);
                let fits = !light.is_dark() && dark.is_dark();
                let want = if fits {
                    (light, dark)
                } else {
                    (Variant::Light, Variant::Dark)
                };
                assert_eq!(m.pair(), Some(want));
            }
        }
        assert_eq!(Mode::FollowWindows.as_setting(), "system");
        let pair = Mode::from_setting("system:forest:black");
        assert_eq!(pair, Mode::Follow(Variant::Forest, Variant::Black));
        assert_eq!(
            Mode::from_setting("system:nonsense:black"),
            Mode::follow(Variant::Light, Variant::Black)
        );
        assert_eq!(Mode::default(), Mode::FollowWindows);
        assert_eq!(Mode::from_setting(" dark\r\n"), Mode::Dark);
        // Unknown, empty and differently cased values fall back.
        for s in ["", "Dark", "LIGHT", "auto", "0", "深色"] {
            assert_eq!(Mode::from_setting(s), Mode::FollowWindows, "{s:?}");
        }
    }
}
