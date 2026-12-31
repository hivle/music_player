//! The design's drawing primitives, one function per component of
//! `tokens.json` (`components`) with the metrics of the approved mockup.
//! Widgets and app views call these; nothing here keeps state.
//!
//! Conventions follow the mockup's CSS box model: a rectangle passed in is
//! the border box; `border: 1px` is drawn inside it; "below" lines
//! (`0 1px 0` shadows) are drawn just outside its bottom edge.

use crate::geom::{Rect, Xform};
use crate::gfx::TextStyle;
use crate::icons::{self, Icon, Transport};
use crate::paint::{Fill, Painter};
use crate::seg7;
use crate::skin_art as art;
use crate::theme::{Font, Rgba, C, G};

/// Interaction state of a control.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum State {
    /// At rest.
    #[default]
    Normal,
    /// Pointer over it.
    Hover,
    /// Held down.
    Pressed,
    /// Not available.
    Disabled,
}

impl State {
    /// From widget flags.
    pub fn of(enabled: bool, hovered: bool, pressed: bool) -> State {
        if !enabled {
            State::Disabled
        } else if pressed && hovered {
            State::Pressed
        } else if hovered || pressed {
            State::Hover
        } else {
            State::Normal
        }
    }
}

/// The standard normal CDF Φ(x) (Abramowitz–Stegun 7.1.26, error < 2e-7):
/// the coverage profile of a Gaussian-blurred edge.
fn phi(x: f32) -> f32 {
    let z = x.abs() * std::f32::consts::FRAC_1_SQRT_2;
    let t = 1.0 / (1.0 + 0.327_591_1 * z);
    let poly = ((((1.061_405_4 * t - 1.453_152) * t + 1.421_413_7) * t - 0.284_496_74) * t
        + 0.254_829_6)
        * t;
    let erf = 1.0 - poly * (-z * z).exp();
    if x >= 0.0 {
        0.5 * (1.0 + erf)
    } else {
        0.5 * (1.0 - erf)
    }
}

/// Strip width for the blurred shadows, in DIPs (one device pixel at 200 %).
const SHADOW_STEP: f32 = 0.5;

/// CSS `inset 0 dy blur color` inside the padding box `r`: Gaussian
/// profiles along the top (shifted down by `dy`), the sides and the bottom,
/// drawn as thin solid strips. Solid strips (not gradient brushes) because
/// translucent coloured gradient stops are blended wrongly by some Direct2D
/// implementations (Wine), and the strips give the real blur profile.
pub fn inset_shadow(p: &mut Painter, r: Rect, color: Rgba, dy: f32, blur: f32) {
    if color.a <= 0.0 || r.is_empty() || p.theme.high_contrast.is_some() || !p.visible(&r) {
        return;
    }
    if blur <= 0.0 {
        if dy > 0.0 {
            p.fill_rect(Rect::new(r.l, r.t, r.r, (r.t + dy).min(r.b)), color);
        }
        return;
    }
    let sigma = blur / 2.0;
    let reach = 2.0 * sigma;
    p.push_clip(r);
    // Top: alpha(y) = A·(1 − Φ((y − dy) / σ)).
    let mut y = 0.0;
    while y < dy + reach && y < r.h() {
        let a = 1.0 - phi((y + SHADOW_STEP * 0.5 - dy) / sigma);
        let y1 = (y + SHADOW_STEP).min(r.h());
        p.fill_rect(Rect::new(r.l, r.t + y, r.r, r.t + y1), color.fade(a));
        y = y1;
    }
    // Sides: alpha(x) = A·(1 − Φ(x / σ)), below the top band's darkest part.
    let side_top = r.t + dy.max(0.0);
    let mut x = 0.0;
    while x < reach && x * 2.0 < r.w() {
        let a = 1.0 - phi((x + SHADOW_STEP * 0.5) / sigma);
        let x1 = x + SHADOW_STEP;
        p.fill_rect(Rect::new(r.l + x, side_top, r.l + x1, r.b), color.fade(a));
        p.fill_rect(Rect::new(r.r - x1, side_top, r.r - x, r.b), color.fade(a));
        x = x1;
    }
    // Bottom: the hole extends dy past it, so only a faint rim remains.
    let mut yb = 0.0;
    while yb + dy < reach && yb < r.h() {
        let a = 1.0 - phi((yb + SHADOW_STEP * 0.5 + dy) / sigma);
        if a > 0.01 {
            p.fill_rect(
                Rect::new(r.l, r.b - yb - SHADOW_STEP, r.r, r.b - yb),
                color.fade(a),
            );
        }
        yb += SHADOW_STEP;
    }
    p.pop_clip();
}

/// CSS `dx dy blur color` drop shadow of the rounded box `r` (radius
/// `radius`; half the size for a circle): concentric rounded rectangles
/// whose stacked alpha follows the Gaussian edge profile. Draw it before the
/// (opaque) box itself.
#[allow(clippy::too_many_arguments)]
pub fn drop_shadow(
    p: &mut Painter,
    r: Rect,
    radius: f32,
    dx: f32,
    dy: f32,
    blur: f32,
    color: Rgba,
) {
    if color.a <= 0.0 || r.is_empty() || p.theme.high_contrast.is_some() {
        return;
    }
    let s = r.offset(dx, dy);
    if !p.visible(&s.inflate(blur, blur)) {
        return;
    }
    if blur <= 0.0 {
        p.fill_round(s, radius, color);
        return;
    }
    let sigma = blur / 2.0;
    let step = (sigma / 2.5).max(SHADOW_STEP);
    let n = (2.0 * sigma / step).ceil() as i32;
    // Outermost layer first; each layer brings the stacked coverage just
    // inside its edge up to A·Φ(−d / σ).
    let mut laid = 0.0f32;
    for k in (-n..=n).rev() {
        let e = k as f32 * step;
        let target = if k == -n {
            color.a
        } else {
            color.a * phi(-(e - step * 0.5) / sigma)
        };
        let a = 1.0 - (1.0 - target) / (1.0 - laid);
        laid = target;
        if a <= 0.002 {
            continue;
        }
        let l = s.inflate(e, e);
        if l.is_empty() {
            continue;
        }
        p.fill_round(l, (radius + e).max(0.0), color.with_alpha(a));
    }
}

/// A 1px line just below `r`, inset by `radius` at both ends (CSS
/// `0 1px 0 color` under a rounded box).
pub fn below_line(p: &mut Painter, r: Rect, radius: f32, color: Rgba) {
    let k = (radius * 0.6).floor();
    p.hline(r.l + k, r.r - k, r.b, color);
}

// ---------------------------------------------------------------------------
// Window chrome
// ---------------------------------------------------------------------------

/// The 1px window border around the whole client area (`w × h` DIPs) and,
/// in dark, the faint inner line (top / left / right). Paint last.
pub fn window_border(p: &mut Painter, w: f32, h: f32) {
    let t = p.theme;
    p.stroke_rect(Rect::new(0.0, 0.0, w, h), t.c(C::WindowBorder));
    let inner = t.c(C::WindowInnerLine);
    if inner.a > 0.0 {
        p.hline(1.0, w - 1.0, 1.0, inner);
        p.vline(1.0, 2.0, h - 1.0, inner);
        p.vline(w - 2.0, 2.0, h - 1.0, inner);
    }
}

/// Title bar band (28 tall): `gradients.titleBar` with the top highlight.
pub fn title_bar(p: &mut Painter, r: Rect) {
    let t = p.theme;
    p.fill_rect(r, t.g(G::TitleBar));
    art::title_bar(p, r);
    p.hline(r.l, r.r, r.t, t.c(C::Highlight));
}

/// Header band under the title bar (`gradients.header`).
pub fn header(p: &mut Painter, r: Rect) {
    let t = p.theme;
    p.fill_rect(r, t.g(G::Header));
    art::header(p, r);
}

/// What a skin has behind the mini strip (`r`), over `gradients.mini`.
pub fn mini_art(p: &mut Painter, r: Rect) {
    art::mini(p, r);
}

/// The logo of a skin in the middle of `r` (18 × 18).
pub fn skin_logo(p: &mut Painter, r: Rect, skin: crate::theme::Mode) {
    art::logo(p, r, skin);
}

/// App logo (18) and name at (x, y): the brand of the title bar.
pub fn brand(p: &mut Painter, x: f32, y: f32, name: &str) {
    let t = p.theme;
    icons::draw(p, Icon::Logo, Rect::xywh(x, y, 18.0, 18.0), Rgba::WHITE);
    let st = TextStyle::role(Font::Brand).no_ellipsis();
    // The approved render sets the name 1px above a centred 16px line box
    // (its baseline is 13 below the logo top, not 14); match it.
    p.text_drop(
        name,
        Rect::xywh(x + 24.0, y - 1.0, 200.0, 18.0),
        &st,
        t.c(C::BrandText),
        t.c(C::TextDrop),
    );
}

/// Kinds of caption buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapKind {
    /// Skin (T-shirt) — flips light / dark.
    Skin,
    /// Settings gear with ▾.
    Settings,
    /// Always on top, off (a tilted pin).
    Pin,
    /// Always on top, on (looks pressed, a blue pin).
    Pinned,
    /// Go to mini mode.
    Mini,
    /// Back to the full window (in mini mode).
    Full,
    /// Minimise.
    Minimize,
    /// Close (red).
    Close,
}

/// The frame of the caption group: hangs from the top edge, 1px
/// `capBorder` without a top edge, bottom corners rounded 4, etched line
/// below. `r` is the whole group (border box).
pub fn caption_frame(p: &mut Painter, r: Rect) {
    let t = p.theme;
    below_line(p, r, 4.0, t.c(C::EtchLight));
    p.push_clip(r);
    p.stroke_round(Rect::new(r.l, r.t - 6.0, r.r, r.b), 4.0, t.c(C::CapBorder));
    p.pop_clip();
}

/// One caption segment (`r` = its box inside the group border, including
/// its right divider unless `last`).
pub fn caption_segment(
    p: &mut Painter,
    r: Rect,
    kind: CapKind,
    state: State,
    latched: bool,
    last: bool,
    bottom_radius: (bool, bool),
) {
    let t = p.theme;
    let latched = latched || kind == CapKind::Pinned;
    let face = Rect::new(r.l, r.t, if last { r.r } else { r.r - 1.0 }, r.b);
    // Round the outer bottom corners with the group (clip a rounded fill).
    let fill: Fill = if kind == CapKind::Close {
        let g = t.g(G::CapClose);
        if state == State::Hover {
            Fill::Grad(g).brightened(0.10)
        } else if state == State::Pressed {
            Fill::Grad(g).reversed()
        } else {
            Fill::Grad(g)
        }
    } else if state == State::Pressed || latched {
        Fill::Grad(t.g(G::CapPressed))
    } else if state == State::Hover {
        Fill::Grad(t.g(G::BtnHover))
    } else {
        Fill::Grad(t.g(G::CapBtn))
    };
    let (rl, rr) = bottom_radius;
    if rl || rr {
        p.push_clip(face);
        let ext = Rect::new(
            if rl { face.l } else { face.l - 4.0 },
            face.t - 4.0,
            if rr { face.r } else { face.r + 4.0 },
            face.b,
        );
        p.fill_round(ext, 3.0, fill);
        p.pop_clip();
    } else {
        p.fill_rect(face, fill);
    }
    if kind != CapKind::Close && (state == State::Pressed || latched) {
        inset_shadow(p, face, t.c(C::BtnCheckedInset), 1.0, 2.0);
    }
    // inset 1px 0 0: a light line on the left edge of each segment
    let left_line = if kind == CapKind::Close {
        Rgba::WHITE.with_alpha(0.3)
    } else {
        t.c(C::EtchLight)
    };
    p.vline(
        face.l,
        face.t,
        face.b - if rl { 2.0 } else { 0.0 },
        left_line,
    );
    if !last {
        p.vline(r.r - 1.0, r.t, r.b, t.c(C::CapDivider));
    }
    let dy = if kind != CapKind::Close && (state == State::Pressed || latched) {
        1.0
    } else {
        0.0
    };
    let c = face.offset(0.0, dy);
    let (cx, cy) = (c.cx(), c.cy());
    match kind {
        CapKind::Skin => icons::draw(
            p,
            Icon::Skin,
            Rect::xywh(cx - 8.0, cy - 7.0, 16.0, 14.0),
            t.c(C::CapGlyph),
        ),
        CapKind::Settings => {
            // gear 14 + gap 3 + ▾ 7 = 24 wide
            let x = (cx - 12.0).round();
            icons::draw(
                p,
                Icon::Gear,
                Rect::xywh(x, cy - 7.0, 14.0, 14.0),
                t.c(C::CapGlyph),
            );
            icons::draw(
                p,
                Icon::DropDown,
                Rect::xywh(x + 17.0, cy - 2.0, 7.0, 4.0),
                t.c(C::CapGlyph),
            );
        }
        CapKind::Pin | CapKind::Pinned => icons::draw(
            p,
            if kind == CapKind::Pinned {
                Icon::Pinned
            } else {
                Icon::Pin
            },
            Rect::xywh(cx - 7.0, cy - 7.0, 14.0, 14.0),
            t.c(C::CapGlyph),
        ),
        CapKind::Mini => icons::draw(
            p,
            Icon::ToMini,
            Rect::xywh(cx - 7.0, cy - 7.0, 14.0, 14.0),
            t.c(C::CapGlyph),
        ),
        CapKind::Full => icons::draw(
            p,
            Icon::ToFull,
            Rect::xywh(cx - 7.0, cy - 7.0, 14.0, 14.0),
            t.c(C::CapGlyph),
        ),
        CapKind::Minimize => icons::draw(
            p,
            Icon::CapMin,
            Rect::xywh(cx - 5.0, cy - 5.0, 10.0, 10.0),
            t.c(C::CapGlyph),
        ),
        CapKind::Close => icons::draw(
            p,
            Icon::CapClose,
            Rect::xywh(cx - 5.0, cy - 5.0, 10.0, 10.0),
            Rgba::WHITE,
        ),
    }
}

// ---------------------------------------------------------------------------
// Covers
// ---------------------------------------------------------------------------

/// The frame around a cover image: 1px `coverBorder` ring outside `r`;
/// `raised` adds the drop shadow (0 2 4) and the inner `coverInner` ring.
/// Call [`cover_frame`] before drawing the image and [`cover_inner`] after.
pub fn cover_frame(p: &mut Painter, r: Rect, raised: bool) {
    let t = p.theme;
    if raised {
        drop_shadow(p, r, 0.0, 0.0, 2.0, 4.0, t.c(C::CoverShadow));
    }
    p.stroke_rect(r.inflate(1.0, 1.0), t.c(C::CoverBorder));
}

/// The inner 1px light ring of a raised cover (drawn over the image).
pub fn cover_inner(p: &mut Painter, r: Rect) {
    let t = p.theme;
    p.stroke_rect(r, t.c(C::CoverInner));
}

/// The placeholder for a missing cover: group-header gradient and a disc.
pub fn cover_placeholder(p: &mut Painter, r: Rect) {
    let t = p.theme;
    p.fill_rect(r, t.g(G::GroupHead));
    let s = (r.w() * 0.625).round();
    icons::draw(p, Icon::Disc, r.centered(s, s), Rgba::WHITE);
}

// ---------------------------------------------------------------------------
// LCD
// ---------------------------------------------------------------------------

/// The LCD panel: `gradients.lcd`, 1px `lcdBorder`, radius 4, inset shadow
/// and a `lcdBelow` line under it.
pub fn lcd_panel(p: &mut Painter, r: Rect) {
    let t = p.theme;
    below_line(p, r, 4.0, t.c(C::LcdBelow));
    p.fill_round(r, 4.0, t.g(G::Lcd));
    inset_shadow(p, r.inset(1.0), t.c(C::LcdInset), 2.0, 3.0);
    p.stroke_round(r, 4.0, t.c(C::LcdBorder));
}

/// Seven-segment text (digits, ':' and '-') `h` DIPs tall with its left
/// edge at `x`, top at `y`; unlit segments in `off`. Returns the width.
pub fn seven_seg(p: &mut Painter, x: f32, y: f32, h: f32, text: &str, on: Rgba, off: Rgba) -> f32 {
    let (glyphs, w) = seg7::layout(text);
    let s = h / seg7::CELL_H;
    if art::radio(&p.theme) {
        // Printed, in the same place.
        let mut style = TextStyle::role(Font::LcdTotal).no_ellipsis().center();
        style.size = (h * 1.02).round();
        style.line_height = 0.0;
        style.weight = 700;
        let place = Rect::new(x - 3.0, y - h / 2.0, x + w * s + 3.0, y + h * 1.5);
        p.text(text, place, &style, on);
        return w * s;
    }
    // translate(x, y) · scale(s) · skewX(-5°) · translate(1.2, 0)
    p.save_transform(
        Xform::translation(1.2, 0.0)
            * Xform::skew(seg7::SKEW_DEG, 0.0)
            * Xform::scale(s, s)
            * Xform::translation(x, y),
    );
    let polys = seg7::segment_polygons();
    let glow = art::glow(p);
    for g in glyphs {
        match g {
            seg7::Glyph::Digit { x: gx, lit } => {
                p.translate(gx, 0.0);
                if glow > 0.0 {
                    // (Each lit segment again, larger and faint.)
                    for (i, poly) in polys.iter().enumerate() {
                        if lit & (1 << i) != 0 {
                            glow_around(p, poly, on.with_alpha(glow));
                        }
                    }
                }
                for (i, poly) in polys.iter().enumerate() {
                    p.fill_polygon(poly, if lit & (1 << i) != 0 { on } else { off });
                }
                p.restore();
            }
            seg7::Glyph::Colon { x: gx } => {
                for (dx, dy, cw, ch) in seg7::COLON_DOTS {
                    p.fill_rect(Rect::xywh(gx + dx, dy, cw, ch), on);
                }
            }
        }
    }
    p.restore();
    w * s
}

/// A soft light around a segment: its box, larger each time.
fn glow_around(p: &mut Painter, poly: &[(f32, f32)], color: Rgba) {
    let (mut l, mut t, mut r, mut b) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for &(x, y) in poly {
        (l, t, r, b) = (l.min(x), t.min(y), r.max(x), b.max(y));
    }
    for k in [0.7, 1.7, 2.9] {
        p.fill_round(
            Rect::new(l - k, t - k, r + k, b + k),
            k + 1.0,
            color.fade(0.6),
        );
    }
}

/// The raised / pressed frame of the LCD's NEXT area.
pub fn lcd_next_frame(p: &mut Painter, r: Rect, pressed: bool) {
    let t = p.theme;
    let (hi, lo) = (t.c(C::LcdHoverHi), t.c(C::LcdHoverLo));
    p.fill_round(
        r,
        3.0,
        if pressed {
            t.c(C::LcdPressedBg)
        } else {
            t.c(C::LcdHoverBg)
        },
    );
    let (top, bottom) = if pressed { (lo, hi) } else { (hi, lo) };
    p.stroke_round_tsb(r, 3.0, top, top.mix(bottom, 0.5), bottom);
}

// ---------------------------------------------------------------------------
// Lyric line
// ---------------------------------------------------------------------------

/// The slim lyric line's frame: inset display, 2px accent bar at the left
/// (`bar_on` = accent, else the grey status bar).
pub fn lyric_line_frame(p: &mut Painter, r: Rect, hover: bool, bar_on: bool) {
    let t = p.theme;
    below_line(p, r, 3.0, t.c(C::LlineBelow));
    p.fill_round(
        r,
        3.0,
        if hover {
            t.c(C::LlineHoverBg)
        } else {
            t.c(C::LlineBg)
        },
    );
    inset_shadow(p, r.inset(1.0), t.c(C::LlineInset), 1.0, 2.0);
    p.stroke_round(
        r,
        3.0,
        if hover {
            t.c(C::LlineHoverBorder)
        } else {
            t.c(C::LlineBorder)
        },
    );
    let bar = Rect::new(r.l + 1.0, r.t + 1.0, r.l + 3.0, r.b - 1.0);
    p.push_clip(bar);
    p.fill_round(
        Rect::new(bar.l, bar.t, bar.r + 3.0, bar.b),
        2.0,
        if bar_on {
            t.c(C::LlineBar)
        } else {
            t.c(C::LlineBarOff)
        },
    );
    p.pop_clip();
}

/// Karaoke text: `text` in `base`, the first `sung` fraction of its width
/// over-painted in `sung_color`. Returns the text width.
#[allow(clippy::too_many_arguments)]
pub fn karaoke(
    p: &mut Painter,
    text: &str,
    r: Rect,
    st: &TextStyle,
    base: Rgba,
    sung_color: Rgba,
    sung: f32,
    drop: Rgba,
) -> f32 {
    let (w, _) = crate::gfx::measure(text, st);
    p.text_drop(text, r, st, base, drop);
    if sung > 0.0 {
        let cut = r.l + w * sung.clamp(0.0, 1.0);
        p.push_clip(Rect::new(r.l - 1.0, r.t, cut, r.b));
        p.text(text, r, st, sung_color);
        p.pop_clip();
    }
    w
}

// ---------------------------------------------------------------------------
// Play bar
// ---------------------------------------------------------------------------

/// The play bar band: `gradients.playBar`, top / bottom borders and the
/// highlight under the top border. `r` includes both borders.
pub fn play_bar(p: &mut Painter, r: Rect) {
    let t = p.theme;
    p.fill_rect(r, t.g(G::PlayBar));
    art::play_bar(p, r);
    p.hline(r.l, r.r, r.t, t.c(C::PlayBarTop));
    p.hline(r.l, r.r, r.b - 1.0, t.c(C::PlayBarBottom));
    p.hline(r.l, r.r, r.t + 1.0, t.c(C::PlayBarHighlight));
}

/// The design's vertical separator (etched 2px).
pub fn vsep(p: &mut Painter, x: f32, y0: f32, y1: f32) {
    p.etched_v(x, y0, y1);
}

/// A slider groove (border box `r`, 7 tall): `gradients.groove`, radius 4,
/// etched line under it.
pub fn groove(p: &mut Painter, r: Rect) {
    let t = p.theme;
    below_line(p, r, 4.0, t.c(C::EtchLight));
    p.fill_round(r, 4.0, t.g(G::Groove));
    art::dial(p, r, r.r - 3.0);
    p.stroke_round(r, 4.0, t.c(C::GrooveBorder));
}

/// The filled part of a groove from its left edge to `x` (exclusive).
pub fn groove_fill(p: &mut Painter, groove: Rect, x: f32, muted: bool) {
    let t = p.theme;
    if x <= groove.l + 1.0 {
        return;
    }
    let r = Rect::new(groove.l, groove.t, x.min(groove.r), groove.b);
    let (fill, border) = if muted {
        (t.g(G::FillMuted), t.c(C::FillMutedBorder))
    } else {
        (t.g(G::Fill), t.c(C::FillBorder))
    };
    p.push_clip(r);
    let ext = Rect::new(r.l, r.t, r.r + 4.0, r.b);
    p.fill_round(ext, 4.0, fill);
    p.hline(r.l + 3.0, r.r, r.t + 1.0, Rgba::WHITE.with_alpha(0.3));
    p.stroke_round(ext, 4.0, border);
    art::dial(p, groove, r.r);
    p.pop_clip();
}

/// A slider knob of diameter `d` centred at (cx, cy): `gradients.knob`,
/// `knobBorder`, a `knobDot` centre; hover / drag faces per the design.
pub fn knob(p: &mut Painter, cx: f32, cy: f32, d: f32, state: State) {
    if art::knob(p, cx, cy, d, state) {
        return;
    }
    let t = p.theme;
    let r = Rect::xywh(cx - (d / 2.0).ceil(), cy - (d / 2.0).ceil(), d, d);
    if state != State::Pressed {
        // 0 1px 2px rgba(0,0,0,.35); the dragged knob has only its inset.
        drop_shadow(p, r, d / 2.0, 0.0, 1.0, 2.0, Rgba::rgb8(0, 0, 0, 0.35));
    }
    let (face, border) = match state {
        State::Hover => (t.g(G::BtnHover), t.c(C::BtnHoverBorder)),
        State::Pressed => (t.g(G::BtnChecked), t.c(C::BtnCheckedBorder)),
        _ => (t.g(G::Knob), t.c(C::KnobBorder)),
    };
    p.fill_ellipse(r, border);
    p.fill_ellipse(r.inset(1.0), face);
    if state != State::Pressed {
        // inset 0 1px 0 #fff
        highlight_arc(p, r.inset(1.0), 1.0);
    }
    let dot = if d >= 13.0 { 5.0 } else { 3.0 };
    let dr = Rect::xywh(r.l + 4.0, r.t + 4.0, dot, dot);
    p.fill_ellipse(dr, t.g(G::KnobDot));
}

/// The 1px accent tick at the pointer on a hovered seek bar.
pub fn seek_hover_tick(p: &mut Painter, x: f32, groove: Rect) {
    let t = p.theme;
    p.vline(x - 1.0, groove.t - 2.0, groove.b + 2.0, t.c(C::AccentText));
}

/// A round transport button (border box `r`): bezel + face; `gel` = the
/// blue Play gel. Draws the glyph too. `glyph_size` = glyph box edge.
pub fn round_button(
    p: &mut Painter,
    r: Rect,
    state: State,
    gel: bool,
    glyph: Transport,
    glyph_size: f32,
) {
    let t = p.theme;
    let disabled = state == State::Disabled;
    let gel = gel && !disabled;
    // 0 1px 0 etchLight + 0 1px 2px rgba(0,0,0,.28)
    drop_shadow(p, r, r.w() / 2.0, 0.0, 1.0, 2.0, Rgba::rgb8(0, 0, 0, 0.28));
    p.fill_ellipse(r.offset(0.0, 1.0), t.c(C::EtchLight));
    p.fill_ellipse(r, t.c(C::RoundBorder));
    p.fill_ellipse(r.inset(1.0), t.g(G::RoundBezel));
    let face = r.inset(2.0);
    if gel {
        let g = Fill::Grad(t.g(G::PlayGel));
        let g = match state {
            State::Hover => g.brightened(0.08),
            State::Pressed => g.reversed(),
            _ => g,
        };
        p.fill_ellipse(face, t.c(C::PlayGelBorder));
        p.fill_ellipse(face.inset(1.0), g);
        highlight_arc(p, face.inset(1.0), 0.55);
    } else {
        let g = match state {
            State::Hover => Fill::Grad(t.g(G::BtnHover)),
            State::Pressed => Fill::Grad(t.g(G::RoundFace)).reversed(),
            _ => Fill::Grad(t.g(G::RoundFace)),
        };
        p.fill_ellipse(face, g);
        highlight_arc(p, face, 0.45);
    }
    let dy = if state == State::Pressed { 1.0 } else { 0.0 };
    let (fg, drop) = if gel {
        (Rgba::WHITE, Rgba::rgb8(0, 30, 70, 0.55))
    } else if disabled {
        (t.c(C::TransportGlyphOff), t.c(C::TransportGlyphDrop))
    } else {
        (t.c(C::TransportGlyph), t.c(C::TransportGlyphDrop))
    };
    let g = Rect::xywh(
        r.cx() - glyph_size / 2.0,
        r.cy() - glyph_size / 2.0 + dy,
        glyph_size,
        glyph_size,
    );
    icons::transport(p, glyph, g, fg, drop);
}

/// `inset 0 1px 0 rgba(255,255,255,a)` on a circle: a thin light arc at
/// the top.
fn highlight_arc(p: &mut Painter, r: Rect, a: f32) {
    p.push_clip(Rect::new(r.l, r.t, r.r, r.t + r.h() * 0.3));
    p.stroke_ellipse(
        r.inset(0.5).offset(0.0, 0.5),
        Rgba::WHITE.with_alpha(a),
        1.0,
    );
    p.pop_clip();
}

/// A push button frame (border box `r`, radius 3). `checked` latches it
/// pressed. `flat` = no frame at rest. Returns (text colour, content dy).
pub fn push_button(
    p: &mut Painter,
    r: Rect,
    state: State,
    checked: bool,
    flat: bool,
    default: bool,
) -> (Rgba, f32) {
    let t = p.theme;
    let down = state == State::Pressed || checked;
    if flat && state == State::Normal && !checked {
        return (t.c(C::BtnText), 0.0);
    }
    if !flat {
        below_line(p, r, 3.0, t.c(C::EtchLight));
    }
    let (face, top, bottom) = if down {
        (
            t.g(G::BtnChecked),
            t.c(C::BtnCheckedBorder),
            t.c(C::BtnCheckedBorder),
        )
    } else if state == State::Hover {
        (
            t.g(G::BtnHover),
            t.c(C::BtnHoverBorder),
            t.c(C::BtnHoverBorder),
        )
    } else if default {
        (
            t.g(G::Btn),
            t.c(C::DefaultBtnBorder),
            t.c(C::DefaultBtnBorder),
        )
    } else {
        (t.g(G::Btn), t.c(C::BtnBorder), t.c(C::BtnBorderBottom))
    };
    p.fill_round(r, 3.0, face);
    if down {
        inset_shadow(p, r.inset(1.0), t.c(C::BtnCheckedInset), 1.0, 3.0);
    } else {
        p.hline(r.l + 2.0, r.r - 2.0, r.t + 1.0, t.c(C::Highlight));
        if default {
            p.stroke_round(r.inset(1.0), 2.0, t.c(C::Highlight));
        }
    }
    if top == bottom {
        p.stroke_round(r, 3.0, top);
    } else {
        p.stroke_round_tsb(r, 3.0, top, top, bottom);
    }
    let text = match state {
        State::Disabled => t.c(C::Text3),
        _ if down => t.c(C::BtnCheckedText),
        _ => t.c(C::BtnText),
    };
    (text, if down { 1.0 } else { 0.0 })
}

/// The keyboard focus ring: 1px dotted, inset 2 (buttons) or 1 (rows).
pub fn focus_ring(p: &mut Painter, r: Rect, inset: f32, on_selection: bool) {
    let t = p.theme;
    p.focus_rect(
        r.inset(inset),
        if on_selection {
            t.c(C::FocusRingOnSel)
        } else {
            t.c(C::FocusRing)
        },
    );
}

// ---------------------------------------------------------------------------
// Tabs, toolbar, fields
// ---------------------------------------------------------------------------

/// The tab strip band (24 tall incl. its bottom line).
pub fn tab_strip(p: &mut Painter, r: Rect) {
    let t = p.theme;
    p.fill_rect(r, t.g(G::TabStrip));
    p.hline(r.l, r.r, r.b - 1.0, t.c(C::TabStripBottom));
}

/// One tab. `r` = its border box (20 tall; the selected one 23 and
/// covering the strip line). Returns the text colour.
pub fn tab(p: &mut Painter, r: Rect, selected: bool, hover: bool) -> Rgba {
    let t = p.theme;
    let (face, border, inner) = if selected {
        (t.g(G::TabSel), t.c(C::TabSelBorder), t.c(C::Highlight))
    } else if hover {
        (t.g(G::BtnHover), t.c(C::TabBorder), t.c(C::TabInnerTop))
    } else {
        (t.g(G::Tab), t.c(C::TabBorder), t.c(C::TabInnerTop))
    };
    p.push_clip(r);
    let ext = Rect::new(r.l, r.t, r.r, r.b + 4.0);
    p.fill_round(ext, 3.0, face);
    p.hline(r.l + 2.0, r.r - 2.0, r.t + 1.0, inner);
    p.stroke_round(ext, 3.0, border);
    p.pop_clip();
    if selected {
        let rule = Rect::new(r.l + 3.0, r.t + 1.0, r.r - 3.0, r.t + 3.0);
        p.push_clip(rule);
        p.fill_round(
            Rect::new(rule.l, rule.t, rule.r, rule.b + 2.0),
            2.0,
            t.g(G::TabRule),
        );
        p.pop_clip();
    }
    if selected {
        t.c(C::TabSelText)
    } else {
        t.c(C::TabText)
    }
}

/// The list toolbar band (28 tall incl. its bottom line).
pub fn toolbar(p: &mut Painter, r: Rect) {
    let t = p.theme;
    p.fill_rect(r, t.g(G::Toolbar));
    p.hline(r.l, r.r, r.b - 1.0, t.c(C::ToolbarBottom));
}

/// A text field frame (search box, combo body): `gradients.field`,
/// `fieldBorder` (focus: `btnHoverBorder`), radius 3, inset shadow,
/// etched line under it.
pub fn field(p: &mut Painter, r: Rect, focused: bool, blur: f32) {
    let t = p.theme;
    below_line(p, r, 3.0, t.c(C::EtchLight));
    p.fill_round(r, 3.0, t.g(G::Field));
    inset_shadow(p, r.inset(1.0), t.c(C::FieldInset), 1.0, blur);
    p.stroke_round(
        r,
        3.0,
        if focused {
            t.c(C::BtnHoverBorder)
        } else {
            t.c(C::FieldBorder)
        },
    );
}

/// The arrow box at the right end of a combo (`r` = 18 × 20 inside the
/// combo border); `open` keeps it pressed.
pub fn combo_arrow(p: &mut Painter, r: Rect, open: bool, hover: bool) {
    let t = p.theme;
    let face = if open {
        t.g(G::BtnChecked)
    } else if hover {
        t.g(G::BtnHover)
    } else {
        t.g(G::Btn)
    };
    p.push_clip(r);
    p.fill_round(Rect::new(r.l - 4.0, r.t, r.r, r.b), 2.0, face);
    p.pop_clip();
    if open {
        inset_shadow(p, r, t.c(C::BtnCheckedInset), 1.0, 2.0);
    } else {
        p.hline(r.l + 1.0, r.r - 2.0, r.t, t.c(C::Highlight));
    }
    p.vline(r.l, r.t, r.b, t.c(C::BtnBorder));
    icons::draw(
        p,
        Icon::DropDown,
        Rect::xywh(r.cx() - 3.5 + 0.5, r.cy() - 2.0, 7.0, 4.0),
        t.c(C::BtnGlyph),
    );
}

// ---------------------------------------------------------------------------
// Lists
// ---------------------------------------------------------------------------

/// Album / day group header: `gradients.groupHead`, `groupLine` under it
/// (and over it when `line_above`), inner highlight at the top.
pub fn group_header(p: &mut Painter, r: Rect, line_above: bool) {
    let t = p.theme;
    p.fill_rect(r, t.g(G::GroupHead));
    let mut top = r.t;
    if line_above {
        p.hline(r.l, r.r, r.t, t.c(C::GroupLine));
        top += 1.0;
    }
    p.hline(r.l, r.r, top, t.c(C::GroupHighlight));
    p.hline(r.l, r.r, r.b - 1.0, t.c(C::GroupLine));
}

/// How a list row is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct RowState {
    /// Odd row: `rowAlt` background.
    pub alt: bool,
    /// Pointer over it.
    pub hover: bool,
    /// Selected (blue bar).
    pub selected: bool,
    /// Keyboard focus (dotted ring when cues are on).
    pub focused: bool,
    /// The track playing now.
    pub playing: bool,
}

/// Text colours of a row in a given state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowColors {
    /// Title.
    pub text: Rgba,
    /// Number / time / secondary text.
    pub text2: Rgba,
    /// Time column.
    pub time: Rgba,
    /// Text drop (`selDrop` on the selection, else none).
    pub drop: Rgba,
}

/// A list row background (22 tall: 1px top/bottom borders inside `r`).
/// Returns the colours to draw its text with.
pub fn row(p: &mut Painter, r: Rect, s: RowState) -> RowColors {
    let t = p.theme;
    if s.selected {
        p.fill_rect(r, t.g(G::RowSel));
        p.hline(r.l, r.r, r.t, t.c(C::RowSelTop));
        p.hline(r.l, r.r, r.b - 1.0, t.c(C::RowSelBottom));
    } else if s.hover {
        p.fill_rect(r, t.g(G::RowHover));
        p.hline(r.l, r.r, r.t, t.c(C::RowHoverBorder));
        p.hline(r.l, r.r, r.b - 1.0, t.c(C::RowHoverBorder));
    } else if s.alt {
        p.fill_rect(r, t.c(C::RowAlt));
    }
    if s.focused {
        focus_ring(
            p,
            Rect::new(r.l + 1.0, r.t, r.r - 1.0, r.b),
            0.0,
            s.selected,
        );
    }
    if s.selected {
        RowColors {
            text: t.c(C::RowSelText),
            text2: t.c(C::RowSelText2),
            time: t.c(C::RowSelText2),
            drop: t.c(C::SelDrop),
        }
    } else if s.playing {
        RowColors {
            text: t.c(C::PlayingText),
            text2: t.c(C::RowNum),
            time: t.c(C::PlayingText),
            drop: Rgba::TRANSPARENT,
        }
    } else {
        RowColors {
            text: t.c(C::RowText),
            text2: t.c(C::RowNum),
            time: t.c(C::RowTime),
            drop: Rgba::TRANSPARENT,
        }
    }
}

pub use crate::layout::{scroll_thumb, SbPart, SB_ARROW, SB_WIDTH};

/// A vertical scroll bar in `r` (15 wide): track with a left line, arrow
/// boxes and the thumb `thumb` (`None` = nothing to scroll). `hover`
/// highlights one part; `pressed` presses one.
pub fn scrollbar(
    p: &mut Painter,
    r: Rect,
    thumb: Option<Rect>,
    hover: Option<SbPart>,
    pressed: Option<SbPart>,
) {
    let t = p.theme;
    p.fill_rect(r, t.g(G::SbTrack));
    p.vline(r.l, r.t, r.b, t.c(C::SbBorder));
    let inner_l = r.l + 1.0;
    let part = |p: &mut Painter, pr: Rect, which: SbPart| {
        let face = if pressed == Some(which) {
            Fill::Grad(t.g(G::BtnChecked))
        } else if hover == Some(which) {
            Fill::Grad(t.g(G::BtnHover))
        } else {
            Fill::Grad(t.g(G::SbPart))
        };
        p.fill_round(pr, 2.0, face);
        p.hline(pr.l + 1.0, pr.r - 2.0, pr.t + 1.0, t.c(C::Highlight));
        p.vline(pr.l + 1.0, pr.t + 2.0, pr.b - 2.0, t.c(C::Highlight));
        p.stroke_round(pr, 2.0, t.c(C::SbPartBorder));
    };
    let up = Rect::new(inner_l, r.t, r.r, r.t + SB_ARROW);
    let down = Rect::new(inner_l, r.b - SB_ARROW, r.r, r.b);
    part(p, up, SbPart::Up);
    part(p, down, SbPart::Down);
    icons::draw(
        p,
        Icon::ScrollUp,
        Rect::xywh(up.cx() - 3.5, up.cy() - 2.0, 7.0, 4.0),
        t.c(C::SbArrow),
    );
    icons::draw(
        p,
        Icon::ScrollDown,
        Rect::xywh(down.cx() - 3.5, down.cy() - 2.0, 7.0, 4.0),
        t.c(C::SbArrow),
    );
    if let Some(th) = thumb {
        part(p, th, SbPart::Thumb);
        // grip: three etched lines 6 × 2, gap 1, 80 % opacity
        let gx = (th.cx() - 3.0).round();
        let gy = (th.cy() - 4.0).round();
        if th.h() > 14.0 {
            for i in 0..3 {
                let y = gy + i as f32 * 3.0;
                p.hline(gx, gx + 6.0, y, t.c(C::SbArrow).fade(0.8));
                p.hline(gx, gx + 6.0, y + 1.0, t.c(C::Highlight).fade(0.8));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Bottom strip
// ---------------------------------------------------------------------------

/// The bottom strip (24 tall incl. its top line).
pub fn status_strip(p: &mut Painter, r: Rect) {
    let t = p.theme;
    p.fill_rect(r, t.g(G::Status));
    p.hline(r.l, r.r, r.t, t.c(C::StatusTop));
    p.hline(r.l, r.r, r.t + 1.0, t.c(C::Highlight));
}

/// The size grip (12 × 12) with its bottom-right corner 2 DIPs inside
/// the strip's.
pub fn size_grip(p: &mut Painter, right: f32, bottom: f32) {
    icons::draw(
        p,
        Icon::Grip,
        Rect::new(right - 14.0, bottom - 14.0, right - 2.0, bottom - 2.0),
        Rgba::WHITE,
    );
}

// ---------------------------------------------------------------------------
// Tooltip / menu bodies (popups draw these)
// ---------------------------------------------------------------------------

/// A Win7-style tooltip body in `r` (22 tall) with its text.
pub fn tooltip_body(p: &mut Painter, r: Rect, text: &str) {
    let t = p.theme;
    p.fill_rect(r.offset(1.0, 2.0), t.c(C::TipShadow));
    p.fill_round(r, 3.0, t.g(G::Tip));
    p.stroke_round(r, 3.0, t.c(C::TipBorder));
    p.text(
        text,
        Rect::new(r.l + 7.0, r.t, r.r - 6.0, r.b),
        &TextStyle::role(Font::Tooltip).no_ellipsis(),
        t.c(C::TipText),
    );
}

/// A popup menu body: `menuBg`, `menuBorder`, hard 2,3 shadow, inner
/// highlight, the etched 28px icon gutter. `round_top` = radius on all
/// four corners (context menus); else only the bottom ones.
pub fn menu_body(p: &mut Painter, r: Rect, round_top: bool, gutter: bool) {
    let t = p.theme;
    p.fill_rect(
        Rect::new(r.l + 2.0, r.t + 3.0, r.r + 2.0, r.b + 3.0),
        t.c(C::MenuShadow),
    );
    let shape = if round_top {
        r
    } else {
        Rect::new(r.l, r.t - 4.0, r.r, r.b)
    };
    p.push_clip(r);
    p.fill_round(shape, 3.0, t.c(C::MenuBg));
    p.stroke_round(shape, 3.0, t.c(C::MenuBorder));
    p.pop_clip();
    p.hline(r.l + 1.0, r.r - 1.0, r.t + 1.0, t.c(C::Highlight));
    if gutter {
        p.vline(r.l + 29.0, r.t + 3.0, r.b - 3.0, t.c(C::MenuGutterDark));
        p.vline(r.l + 30.0, r.t + 3.0, r.b - 3.0, t.c(C::MenuGutterLight));
    }
}

/// A hovered menu item background (`r` = the 22px item box).
pub fn menu_hover(p: &mut Painter, r: Rect) {
    let t = p.theme;
    p.fill_round(r, 3.0, t.g(G::MenuHover));
    p.stroke_round(r, 3.0, t.c(C::MenuHoverBorder));
}

#[cfg(test)]
mod tests {
    use super::phi;

    #[test]
    fn phi_matches_the_normal_cdf() {
        for (x, want) in [
            (0.0f32, 0.5f32),
            (1.0, 0.841_344_7),
            (-1.0, 0.158_655_3),
            (2.0, 0.977_249_9),
            (-3.0, 0.001_349_9),
        ] {
            assert!((phi(x) - want).abs() < 1e-5, "phi({x}) = {}", phi(x));
        }
    }
}
