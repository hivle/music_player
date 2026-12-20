//! Drawing helpers shared by the screens: covers, text measuring, the
//! check mark.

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

/// A font role at its alternate (bold) weight.
pub(super) fn alt(f: Font) -> TextStyle {
    TextStyle::role(f).weight(f.spec().alt_weight)
}

const CHECK: &str = "M3.5 8.5 L6.5 11.5 L12.5 4.5";

/// A check mark in a 16 × 16 box (menu gutter).
pub(super) fn check(p: &mut Painter, r: Rect, color: Rgba) {
    p.save_transform(windows::Foundation::Numerics::Matrix3x2::translation(
        r.l, r.t,
    ));
    p.stroke_path(CHECK, color, 1.6, Stroke::Round);
    p.restore();
}

/// The accent text colour for the current theme.
pub(super) fn accent(p: &Painter) -> Rgba {
    p.theme.c(C::AccentText)
}
