//! Drawing helpers shared by the screens: covers, text measuring, the
//! check mark.

use wp_core::quality::Quality;
use wp_ui::geom::Rect;
use wp_ui::gfx::{self, TextStyle};
use wp_ui::paint::{Painter, Stroke};
use wp_ui::skin;
use wp_ui::theme::{Font, Rgba, C};

use super::model::CoverId;
use super::screens::Shared;

/// How a cover is framed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Frame {
    /// Header / mini: drop shadow, 1px ring and the inner light ring.
    Raised,
    /// Lists and popups: the 1px ring only.
    Flat,
    /// The 1px ring is drawn by the caller (or none).
    None,
}

/// Draws cover `id` into `r` (DIPs) at `scale` device px per DIP; the
/// placeholder (disc) when there is none or it is not decoded yet.
pub(super) fn cover(p: &mut Painter, sh: &Shared, id: CoverId, r: Rect, scale: f32, frame: Frame) {
    if frame != Frame::None {
        skin::cover_frame(p, r, frame == Frame::Raised);
    }
    let px = ((r.w() * scale).round() as u32).max(8);
    match sh.cover(id, px) {
        Some((img, serial)) => {
            p.bitmap(serial, img.w, img.h, &img.bgra, r, 1.0);
        }
        None => skin::cover_placeholder(p, r),
    }
    if frame == Frame::Raised {
        skin::cover_inner(p, r);
    }
}

/// Text width in DIPs.
pub(super) fn text_w(s: &str, st: &TextStyle) -> f32 {
    gfx::measure(s, st).0
}

const BADGE_PAD: f32 = 3.0;

fn badge_text(q: Quality) -> (&'static str, TextStyle) {
    let s = match q {
        Quality::HiRes => "Hi-Res",
        Quality::Lossless => "SQ",
        Quality::High => "HQ",
    };
    (s, TextStyle::new(9.0).bold().center().no_ellipsis())
}

/// The room a song's badge takes after its title, with the gap before it.
pub(super) fn badge_w(q: Option<Quality>) -> f32 {
    q.map_or(0.0, |q| {
        let (s, st) = badge_text(q);
        BADGE_GAP + text_w(s, &st).ceil() + 2.0 * BADGE_PAD
    })
}

/// The gap between a title and its badge.
pub(super) const BADGE_GAP: f32 = 5.0;

/// The badge of a song's quality after its title, which ends at `x`: on the
/// selection and on the LCD in the colour of the text there.
pub(super) fn badge(p: &mut Painter, q: Option<Quality>, x: f32, cy: f32, one: Option<Rgba>) {
    let Some(q) = q else { return };
    let (s, st) = badge_text(q);
    let t = p.theme;
    let col = one.unwrap_or_else(|| match q {
        Quality::HiRes => t.c(C::HiRes),
        Quality::Lossless => t.c(C::PlayingText),
        Quality::High => t.c(C::Text2),
    });
    let l = (x + BADGE_GAP).round();
    let w = badge_w(Some(q)) - BADGE_GAP;
    let r = Rect::xywh(l, (cy - 6.0).round(), w, 12.0);
    p.stroke_round(
        r,
        2.0,
        Rgba {
            a: col.a * 0.7,
            ..col
        },
    );
    p.text(s, Rect::new(r.l, r.cy() - 8.0, r.r, r.cy() + 8.0), &st, col);
}

/// A font role at its alternate (bold) weight.
pub(super) fn alt(f: Font) -> TextStyle {
    TextStyle::role(f).weight(f.spec().alt_weight)
}

const CHECK: &str = "M3.5 8.5 L6.5 11.5 L12.5 4.5";

/// A check mark in a 16 × 16 box (menu gutter).
pub(super) fn check(p: &mut Painter, r: Rect, color: Rgba) {
    p.translate(r.l, r.t);
    p.stroke_path(CHECK, color, 1.6, Stroke::Round);
    p.restore();
}

/// The accent text colour for the current theme.
pub(super) fn accent(p: &Painter) -> Rgba {
    p.theme.c(C::AccentText)
}
