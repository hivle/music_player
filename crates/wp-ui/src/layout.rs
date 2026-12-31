//! The arithmetic behind the widgets and the window that needs no
//! Windows API: slider and tab geometry, list rows and scrolling, the
//! scroll-bar thumb, the karaoke sweep strip, repaint areas, DIP → pixel
//! rounding and tooltip placement. Kept apart from the Win32 code so it
//! builds and is unit-tested on every platform.

use crate::geom::Rect;
use crate::ui::PxRect;

// ---------------------------------------------------------------------------
// Slider and seek bar
// ---------------------------------------------------------------------------

/// The 7-DIP groove of a slider whose hit area is `r` (vertically centred
/// on a whole DIP).
pub fn groove_rect(r: Rect) -> Rect {
    let t = (r.cy() - 3.5).round();
    Rect::new(r.l, t, r.r, t + 7.0)
}

/// The value 0..=1 at client `x` on a slider in `r` (clamped at the ends;
/// the groove has a 1-DIP border each side).
pub fn value_at(r: Rect, x: f32) -> f32 {
    let g = groove_rect(r);
    let w = (g.w() - 2.0).max(1.0);
    ((x - g.l - 1.0) / w).clamp(0.0, 1.0)
}

/// The x of the knob centre for value `v` (clamped to 0..=1).
pub fn knob_x(r: Rect, v: f32) -> f32 {
    let g = groove_rect(r);
    g.l + 1.0 + (g.w() - 2.0) * v.clamp(0.0, 1.0)
}

// ---------------------------------------------------------------------------
// Tabs
// ---------------------------------------------------------------------------

/// Border box of tab `i` of `n` equal-width tabs in the strip `r` (8 DIPs
/// of margin each side, 2 between tabs; the selected tab is 2 taller and
/// reaches the strip's bottom line).
pub fn tab_rect(r: Rect, n: usize, i: usize, selected: usize) -> Rect {
    let n = n.max(1) as f32;
    let inner = r.w() - 16.0 - 2.0 * (n - 1.0);
    let w = inner / n;
    let l = (r.l + 8.0 + i as f32 * (w + 2.0)).round();
    let rr = (r.l + 8.0 + i as f32 * (w + 2.0) + w).round();
    if i == selected {
        Rect::new(l, r.b - 23.0, rr, r.b)
    } else {
        Rect::new(l, r.b - 21.0, rr, r.b - 1.0)
    }
}

/// The tab under a point, if any.
pub fn tab_at(r: Rect, n: usize, selected: usize, x: f32, y: f32) -> Option<usize> {
    (0..n).find(|&i| tab_rect(r, n, i, selected).contains(x, y))
}

// ---------------------------------------------------------------------------
// List rows and scrolling
// ---------------------------------------------------------------------------

/// Fills `tops` with the top of every row followed by the content height
/// (so it holds one more entry than there are rows).
pub fn row_tops(heights: impl Iterator<Item = f32>, tops: &mut Vec<f32>) {
    tops.clear();
    let mut y = 0.0;
    for h in heights {
        tops.push(y);
        y += h;
    }
    tops.push(y);
}

/// The row at content offset `cy` (0 = top of the first row) among `rows`
/// rows laid out as `tops` (see [`row_tops`]); `None` above the first row
/// and below the last.
pub fn row_at(tops: &[f32], rows: usize, cy: f32) -> Option<usize> {
    let content = tops.last().copied().unwrap_or(0.0);
    if cy < 0.0 || cy >= content {
        return None;
    }
    let i = tops.partition_point(|&t| t <= cy);
    i.checked_sub(1).filter(|&i| i < rows)
}

/// A scroll offset kept within `0..=content − page`.
pub fn clamp_scroll(scroll: f32, content: f32, page: f32) -> f32 {
    scroll.clamp(0.0, (content - page).max(0.0))
}

/// The scroll offset that makes row `i` fully visible in a `page`-tall
/// view scrolled to `scroll`; `None` if it already is (or there is no such
/// row). Not clamped.
pub fn scroll_to_show(tops: &[f32], i: usize, scroll: f32, page: f32) -> Option<f32> {
    let (&t, &b) = (tops.get(i)?, tops.get(i.checked_add(1)?)?);
    if t < scroll {
        Some(t)
    } else if b > scroll + page {
        Some(b - page)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Scroll bar
// ---------------------------------------------------------------------------

/// Which part of a scroll bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SbPart {
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Thumb.
    Thumb,
    /// Track above / below the thumb.
    Track,
}

/// Arrow height of the scroll bar.
pub const SB_ARROW: f32 = 15.0;
/// Scroll bar width (incl. its left line).
pub const SB_WIDTH: f32 = 15.0;

/// Thumb rectangle for a scroll bar in `r`: `total` content, `page`
/// visible, `pos` first visible (same units). `None` if nothing scrolls.
pub fn scroll_thumb(r: Rect, total: f32, page: f32, pos: f32) -> Option<Rect> {
    if total <= page || page <= 0.0 {
        return None;
    }
    let track_t = r.t + SB_ARROW + 1.0;
    let track_h = (r.h() - 2.0 * SB_ARROW - 2.0).max(0.0);
    let h = (track_h * page / total)
        .round()
        .clamp(18.0_f32.min(track_h), track_h);
    let max = (total - page).max(1.0);
    let y = track_t + ((track_h - h) * (pos / max).clamp(0.0, 1.0)).round();
    Some(Rect::new(r.l + 1.0, y, r.r, y + h))
}

/// The part of the scroll bar in `r` at client `y`; `None` if nothing
/// scrolls.
pub fn sb_part_at(r: Rect, total: f32, page: f32, pos: f32, y: f32) -> Option<SbPart> {
    if total <= page {
        return None;
    }
    if y < r.t + SB_ARROW {
        return Some(SbPart::Up);
    }
    if y >= r.b - SB_ARROW {
        return Some(SbPart::Down);
    }
    let th = scroll_thumb(r, total, page, pos)?;
    Some(if y >= th.t && y < th.b {
        SbPart::Thumb
    } else {
        SbPart::Track
    })
}

/// The scroll position while the thumb is dragged with the pointer at
/// client `y`, `grab` DIPs below the thumb's top.
pub fn sb_drag(r: Rect, total: f32, page: f32, pos: f32, grab: f32, y: f32) -> f32 {
    let Some(th) = scroll_thumb(r, total, page, pos) else {
        return pos;
    };
    let track_t = r.t + SB_ARROW + 1.0;
    let track_h = (r.h() - 2.0 * SB_ARROW - 2.0 - th.h()).max(1.0);
    ((y - grab - track_t) / track_h).clamp(0.0, 1.0) * (total - page).max(0.0)
}

// ---------------------------------------------------------------------------
// Karaoke sweep and repaint areas
// ---------------------------------------------------------------------------

/// Where the sung colour of a karaoke line ends: `text_w` wide text
/// starting at `text_left`, `sung` 0..=1 of it sung. Nothing sung: no
/// overlay at all, which starts 1 left of the text.
pub fn sweep_cut(text_left: f32, text_w: f32, sung: f32) -> f32 {
    if sung > 0.0 {
        text_left + text_w * sung.clamp(0.0, 1.0)
    } else {
        text_left - 1.0
    }
}

/// The strip of the line in `r` that a sweep step from `before` to `now`
/// made stale: between the two cuts plus 1 DIP each side for the cut's
/// rounding to device pixels. Empty (the default rectangle) when the cut
/// did not move.
pub fn sweep_strip(r: Rect, text_left: f32, text_w: f32, before: f32, now: f32) -> Rect {
    let (a, b) = (
        sweep_cut(text_left, text_w, before),
        sweep_cut(text_left, text_w, now),
    );
    if a == b {
        return Rect::default();
    }
    Rect::new(a.min(b) - 1.0, r.t, a.max(b) + 1.0, r.b)
}

/// What to repaint after a widget changed: its bounds `before` and `after`
/// the change, or only the part the widget reported (`changed`, see
/// `Widget::changed_area`) when its bounds, visibility and enabled state
/// stayed as they were (`same_state`).
pub fn dirty_area(before: Rect, after: Rect, same_state: bool, changed: Option<Rect>) -> Rect {
    match changed {
        Some(part) if before == after && same_state => part.intersect(&after),
        _ => before.union(&after),
    }
}

/// Where text may leave ink when a layout drawn at the top-left of `r`
/// has its text at (`left`, `top`) relative to that corner, `width` ×
/// `height` in size: the box itself, widened by any overflow.
pub fn ink_bounds(r: Rect, left: f32, top: f32, width: f32, height: f32) -> Rect {
    let (l, t) = (r.l + left, r.t + top);
    Rect::new(
        l.min(r.l),
        t.min(r.t),
        (l + width).max(r.r),
        (t + height).max(r.b),
    )
}

// ---------------------------------------------------------------------------
// DPI
// ---------------------------------------------------------------------------

/// DIPs → whole pixels at `dpi` (96 = 100 %), rounded to nearest.
pub fn to_px(dips: f32, dpi: u32) -> i32 {
    (dips * (dpi as f32 / 96.0)).round() as i32
}

/// The pixel rectangle `[left, top, right, bottom]` to invalidate for the
/// DIP rectangle `r` at `scale` pixels per DIP: rounded outwards plus one
/// pixel each side (antialiased edges).
pub fn px_rect(r: Rect, scale: f32) -> [i32; 4] {
    [
        (r.l * scale).floor() as i32 - 1,
        (r.t * scale).floor() as i32 - 1,
        (r.r * scale).ceil() as i32 + 1,
        (r.b * scale).ceil() as i32 + 1,
    ]
}

// ---------------------------------------------------------------------------
// Tooltip
// ---------------------------------------------------------------------------

/// Where a tooltip goes, in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipAnchor {
    /// Top-left at the point (below-right of the pointer).
    Below {
        /// Left edge.
        x: i32,
        /// Top edge.
        y: i32,
    },
    /// Centred on `cx`, bottom edge at `bottom`.
    Above {
        /// Horizontal centre.
        cx: i32,
        /// Bottom edge.
        bottom: i32,
    },
}

/// A tooltip popup in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TipBox {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub w: i32,
    /// Height.
    pub h: i32,
    /// Corner diameter of its window region.
    pub corner: i32,
}

/// The popup for text `text_w` DIPs wide at `dpi`: 7 DIPs of padding and a
/// 1-DIP border each side, 22 DIPs tall, 3-DIP corner radius.
pub fn tip_box(text_w: f32, anchor: TipAnchor, dpi: u32) -> TipBox {
    let s = dpi as f32 / 96.0;
    let w = ((text_w + 14.0 + 2.0).ceil() * s).round() as i32;
    let h = (22.0 * s).round() as i32;
    let (x, y) = match anchor {
        TipAnchor::Below { x, y } => (x, y),
        TipAnchor::Above { cx, bottom } => (cx - w / 2, bottom - h),
    };
    let corner = ((3.0 * s).round() as i32 * 2).max(2);
    TipBox { x, y, w, h, corner }
}

impl TipBox {
    /// All of it in the work area `area` it was made for by `anchor`: moved
    /// in from the sides; at the bottom above the pointer instead of below,
    /// at the top below it instead of above, so that it never covers what
    /// is pointed at.
    pub fn within(mut self, area: Option<PxRect>, anchor: TipAnchor, dpi: u32) -> TipBox {
        let Some(a) = area else { return self };
        let px = |d: f32| (d * dpi as f32 / 96.0).round() as i32;
        match anchor {
            // (`y` is 20 under the pointer.)
            TipAnchor::Below { y, .. } if y + self.h > a.bottom => self.y = y - px(26.0) - self.h,
            TipAnchor::Above { bottom, .. } if bottom - self.h < a.top => {
                self.y = bottom + px(30.0);
            }
            _ => {}
        }
        self.x = self.x.min(a.right - self.w).max(a.left);
        self.y = self.y.min(a.bottom - self.h).max(a.top);
        self
    }
}

impl TipAnchor {
    /// The point that says which monitor is meant.
    pub fn point(self, dpi: u32) -> (i32, i32) {
        let px = |d: f32| (d * dpi as f32 / 96.0).round() as i32;
        match self {
            TipAnchor::Below { x, y } => (x - px(12.0), y - px(20.0)),
            TipAnchor::Above { cx, bottom } => (cx, bottom + px(3.0)),
        }
    }
}

/// What the tooltip popup was last given, to skip window calls that would
/// change nothing (a tip following the pointer is mostly only moved, and
/// pointer moves along the other axis change nothing).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TipShown {
    /// Where it was last put (x, y, w, h), while visible.
    pub placed: Option<(i32, i32, i32, i32)>,
    /// The (w, h, corner) its window region was made for.
    pub shape: Option<(i32, i32, i32)>,
}

impl TipShown {
    /// Records that the popup is shown as `b`; `changed` = its text or DPI
    /// changed or it was hidden. Returns `(moved, reshape)`: whether the
    /// window must be positioned again, and whether it needs a new region.
    pub fn place(&mut self, changed: bool, b: TipBox) -> (bool, bool) {
        let moved = changed || self.placed != Some((b.x, b.y, b.w, b.h));
        self.placed = Some((b.x, b.y, b.w, b.h));
        let reshape = self.shape != Some((b.w, b.h, b.corner));
        self.shape = Some((b.w, b.h, b.corner));
        (moved, reshape)
    }

    /// The popup was hidden: the next show positions it again (its region
    /// is kept).
    pub fn hidden(&mut self) {
        self.placed = None;
    }

    /// Setting the region failed: try again at the next show.
    pub fn region_failed(&mut self) {
        self.shape = None;
    }
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
