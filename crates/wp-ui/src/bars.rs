//! The jumping bars of an old MP3 player, drawn as an LCD draws them: a
//! few columns of blocks, the lit ones from the bottom up, a brighter
//! *cap* over each column, and the unlit blocks always faintly there.
//!
//! Pure drawing: whoever has the levels calls [`Bars::set`] at each step
//! and repaints what it returns. Levels are kept as whole blocks, so a step
//! that moves nothing visible costs no repaint, and any other only the box
//! around the blocks that changed.
//!
//! A skin that is a radio has a needle in their place ([`art::meter`]).
//!
//! Every edge lies on a whole device pixel at any scale ([`Grid`]).
//! Blocks this small would blur otherwise.

use crate::geom::Rect;
use crate::paint::Painter;
use crate::skin_art as art;
use crate::theme::{self, C};

/// Most bars of one [`Bars`].
pub const MAX_BARS: usize = 32;

/// One bar and the gap after it, DIPs.
const PITCH: f32 = 4.0;
/// One block and the gap under it, DIPs.
const ROW: f32 = 3.0;
/// Between bars and between blocks, DIPs.
const GAP: f32 = 1.0;

/// How far below its edge, in blocks, a level must sink before the block
/// goes out. A level that trembles at the edge would make it flicker.
const STICK: f32 = 0.2;

/// How many bars there is room for in `w` DIPs, at most `n`.
pub fn fitting(w: f32, n: usize) -> usize {
    n.min(((w.max(0.0) + GAP) / PITCH) as usize)
}

/// Width of `n` bars, DIPs.
pub fn width(n: usize) -> f32 {
    (n as f32 * PITCH - GAP).max(0.0)
}

/// Where the blocks are, in device pixels.
///
/// The pitch is rounded, not the bar and the gap each: at 150 % both would
/// round up, and eleven bars would be 11 px wider than their place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grid {
    /// Left edge of the first bar.
    pub x: i32,
    /// Bottom edge of the lowest block.
    pub bottom: i32,
    /// Width of a bar, and from one bar to the next.
    pub bar: (i32, i32),
    /// Height of a block, and from one block to the next.
    pub block: (i32, i32),
    /// Blocks in a bar.
    pub rows: usize,
}

impl Grid {
    /// `n` bars of at most `rows` blocks, centred in `r` (DIPs) at `scale`
    /// device pixels per DIP: as many blocks as fit.
    pub fn new(r: Rect, n: usize, rows: usize, scale: f32) -> Grid {
        // Halves go up, as in the design.
        let px = |d: f32| (d * scale + 0.5).floor() as i32;
        let gap = px(GAP).max(1);
        let pitch = |d: f32| px(d).max(gap + 1);
        let (col, row) = (pitch(PITCH), pitch(ROW));
        let (l, t) = (px(r.l), px(r.t));
        let (w, h) = (px(r.w()), px(r.h()));
        let rows = rows.min(((h + gap) / row).max(1) as usize);
        let across = n as i32 * col - gap;
        let up = rows as i32 * row - gap;
        Grid {
            x: l + (w - across).div_euclid(2),
            bottom: t + h - (h - up).div_euclid(2),
            bar: (col - gap, col),
            block: (row - gap, row),
            rows,
        }
    }

    /// The block `row` (0 = the lowest) of bar `i`: left, top, right,
    /// bottom.
    pub fn cell(&self, i: usize, row: usize) -> [i32; 4] {
        let l = self.x + i as i32 * self.bar.1;
        let b = self.bottom - row as i32 * self.block.1;
        [l, b - self.block.0, l + self.bar.0, b]
    }
}

/// A row of bars. See the module documentation.
#[derive(Clone, Debug)]
pub struct Bars {
    /// Their place (DIPs); they stand centred in it.
    rect: Rect,
    n: usize,
    max_rows: usize,
    /// Lit blocks of each bar.
    lit: [u8; MAX_BARS],
    /// The block of its cap, counted from 1 (0 = none).
    cap: [u8; MAX_BARS],
    /// Where the needle is (0..=1) in a skin that has one instead.
    needle: f32,
    /// Where it was last drawn.
    drawn: f32,
}

impl Bars {
    /// `n` bars (at most [`MAX_BARS`]) of at most `rows` blocks, at rest.
    pub fn new(rect: Rect, n: usize, rows: usize) -> Bars {
        Bars {
            rect,
            n: n.min(MAX_BARS),
            max_rows: rows,
            lit: [0; MAX_BARS],
            cap: [0; MAX_BARS],
            needle: 0.0,
            drawn: 0.0,
        }
    }

    /// Their place (DIPs).
    pub fn rect(&self) -> Rect {
        self.rect
    }

    /// How many bars there are.
    pub fn count(&self) -> usize {
        self.n
    }

    /// Moves them, and changes their number. A new number starts at rest.
    pub fn place(&mut self, rect: Rect, n: usize) {
        self.rect = rect;
        if n != self.n {
            self.n = n.min(MAX_BARS);
            self.clear();
        }
    }

    /// The levels and the caps of the bars, 0..=1 each, low notes first
    /// (missing ones are 0), for a window at `scale` device pixels per DIP.
    /// Returns what needs a repaint (DIPs); `None` if no block changed.
    pub fn set(&mut self, levels: &[f32], caps: &[f32], scale: f32) -> Option<Rect> {
        let g = self.grid(scale);
        // (NaN becomes 0.)
        let height = |v: Option<&f32>| v.copied().unwrap_or(0.0).clamp(0.0, 1.0) * g.rows as f32;
        let mut dirty: Option<[i32; 4]> = None;
        for i in 0..self.n {
            let (level, was) = (height(levels.get(i)), self.lit[i]);
            let mut lit = level.round() as u8;
            if lit < was && level >= f32::from(was) - 0.5 - STICK {
                lit = was;
            }
            let cap = (height(caps.get(i)).round() as u8).max(lit);
            // The blocks that may look different: from the one under the
            // lowest top that moved to the highest.
            let (mut lo, mut hi) = (u8::MAX, 0);
            for (now, was) in [(lit, &mut self.lit[i]), (cap, &mut self.cap[i])] {
                if now != *was {
                    (lo, hi) = (lo.min(now).min(*was), hi.max(now).max(*was));
                    *was = now;
                }
            }
            if hi > 0 {
                let low = g.cell(i, usize::from(lo.saturating_sub(1)));
                let high = g.cell(i, usize::from(hi - 1));
                let d = dirty.get_or_insert([low[0], high[1], low[2], low[3]]);
                *d = [
                    d[0].min(low[0]),
                    d[1].min(high[1]),
                    low[2],
                    d[3].max(low[3]),
                ];
            }
        }
        let moved = self.swing(levels);
        if art::radio(&theme::current()) {
            return moved.then_some(self.rect);
        }
        dirty.map(|d| {
            let [l, t, r, b] = d.map(|v| v as f32 / scale);
            Rect::new(l, t, r, b)
        })
    }

    /// Puts every block out. Returns what needs a repaint, if any was lit.
    pub fn clear(&mut self) -> Option<Rect> {
        let lit = self.lit.iter().chain(&self.cap).any(|&v| v != 0);
        let lit = lit || self.drawn > 0.0;
        self.lit = [0; MAX_BARS];
        self.cap = [0; MAX_BARS];
        (self.needle, self.drawn) = (0.0, 0.0);
        lit.then_some(self.rect)
    }

    /// Moves the needle a step towards how loud all the bars are together:
    /// it is heavier than they are. Returns whether that can be seen.
    fn swing(&mut self, levels: &[f32]) -> bool {
        let bars = levels.iter().take(self.n);
        let sum: f32 = bars.map(|v| v.clamp(0.0, 1.0)).filter(|v| *v > 0.0).sum();
        let loud = (sum / self.n.max(1) as f32 * 1.35).min(1.0);
        self.needle += (loud - self.needle) * if loud > self.needle { 0.45 } else { 0.22 };
        if self.needle < 0.004 {
            self.needle = 0.0;
        }
        let seen =
            (self.needle - self.drawn).abs() > 0.008 || (self.needle == 0.0 && self.drawn > 0.0);
        if seen {
            self.drawn = self.needle;
        }
        seen
    }

    fn grid(&self, scale: f32) -> Grid {
        Grid::new(self.rect, self.n, self.max_rows, scale)
    }

    /// Draws them (in window coordinates: the painter must not be moved).
    pub fn paint(&self, p: &mut Painter) {
        if self.n == 0 || !p.visible(&self.rect.inflate(1.0, 1.0)) {
            return;
        }
        if art::radio(&p.theme) {
            return art::meter(p, self.rect, self.drawn);
        }
        let (t, s) = (p.theme, p.scale());
        let (on, off, cap) = (t.c(C::BarsOn), t.c(C::BarsOff), t.c(C::BarsCap));
        let g = self.grid(s);
        for i in 0..self.n {
            for row in 0..g.rows {
                let (above, lit) = (row + 1, usize::from(self.lit[i]));
                let color = if above == usize::from(self.cap[i]) && above >= lit {
                    cap
                } else if above <= lit {
                    on
                } else {
                    off
                };
                let [l, t, r, b] = g.cell(i, row).map(|v| v as f32 / s);
                p.fill_rect(Rect::new(l, t, r, b), color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LCD: Rect = Rect {
        l: 244.0,
        t: 76.0,
        r: 287.0,
        b: 96.0,
    };

    #[test]
    fn whole_pixels_that_fit_at_every_scale() {
        // scale, bar, gap, block, space, rows
        for (s, bar, gap, block, space, rows) in [
            (1.0, 3, 1, 2, 1, 7),
            (1.25, 4, 1, 3, 1, 6),
            (1.5, 4, 2, 3, 2, 6),
            (1.75, 5, 2, 3, 2, 7),
            (2.0, 6, 2, 4, 2, 7),
            (3.0, 9, 3, 6, 3, 7),
        ] {
            let g = Grid::new(LCD, 11, 7, s);
            assert_eq!(g.bar, (bar, bar + gap), "{s}");
            assert_eq!(g.block, (block, block + space), "{s}");
            assert_eq!(g.rows, rows, "{s}");
            let first = g.cell(0, 0);
            let last = g.cell(10, g.rows - 1);
            assert!(first[0] as f32 >= LCD.l * s - 1.0, "{s}: {first:?}");
            assert!(first[3] as f32 <= LCD.b * s + 1.0, "{s}: {first:?}");
            assert!(last[2] as f32 <= LCD.r * s + 1.0, "{s}: {last:?}");
            assert!(last[1] as f32 >= LCD.t * s - 1.0, "{s}: {last:?}");
            // In the middle, to the pixel.
            let (left, right) = (first[0] as f32 - LCD.l * s, LCD.r * s - last[2] as f32);
            assert!((left - right).abs() <= 1.5, "{s}: {left} {right}");
        }
        assert_eq!(width(11), 43.0);
        assert_eq!(width(14), 55.0);
        assert_eq!(width(0), 0.0);
        assert_eq!(
            [54.9, 55.0, 90.0, 2.9, -9.0].map(|w| fitting(w, 14)),
            [13, 14, 14, 0, 0]
        );
    }

    #[test]
    fn only_a_block_that_changes_is_a_change() {
        let mut b = Bars::new(LCD, 3, 7);
        assert_eq!(b.set(&[0.0; 3], &[0.0; 3], 1.0), None);
        assert_eq!(b.set(&[0.05, 0.0, 0.0], &[0.06, 0.0, 0.0], 1.0), None);
        assert!(b.set(&[0.5, 0.0, 0.0], &[0.8, 0.0, 0.0], 1.0).is_some());
        assert_eq!((b.lit[0], b.cap[0]), (4, 6));
        assert_eq!(b.set(&[0.52, 0.0, 0.0], &[0.82, 0.0, 0.0], 1.0), None);
        // A level that trembles at the edge of a block (3.5 of 7) keeps it.
        assert_eq!(b.set(&[0.49, 0.0, 0.0], &[0.82, 0.0, 0.0], 1.0), None);
        assert_eq!(b.set(&[0.51, 0.0, 0.0], &[0.82, 0.0, 0.0], 1.0), None);
        assert!(b.set(&[0.46, 0.0, 0.0], &[0.82, 0.0, 0.0], 1.0).is_some());
        assert_eq!(b.set(&[0.49, 0.0, 0.0], &[0.82, 0.0, 0.0], 1.0), None);
        // The cap is never below the bar, and all goes out in the end.
        b.set(&[0.51, 0.0, 0.0], &[0.51, 0.0, 0.0], 1.0);
        b.set(&[0.49, 0.0, 0.0], &[0.49, 0.0, 0.0], 1.0);
        assert_eq!((b.lit[0], b.cap[0]), (4, 4));
        b.set(&[0.0; 3], &[0.0; 3], 1.0);
        assert_eq!((b.lit[0], b.cap[0]), (0, 0));
        // Out of range, not a number, too few.
        assert!(b.set(&[9.0, f32::NAN], &[9.0, -1.0], 1.0).is_some());
        assert_eq!((b.lit[0], b.cap[0]), (7, 7));
        assert_eq!((b.lit[1], b.cap[1]), (0, 0));
        assert_eq!((b.clear(), b.clear()), (Some(LCD), None));
        // Another number of bars starts at rest.
        b.set(&[1.0; 3], &[1.0; 3], 1.0);
        b.place(LCD, 3);
        assert_eq!(b.lit[2], 7);
        b.place(LCD, 5);
        assert_eq!((b.count(), b.lit), (5, [0; MAX_BARS]));
    }

    #[test]
    fn what_to_repaint_is_the_box_around_the_blocks_that_changed() {
        let mut b = Bars::new(Rect::new(0.0, 0.0, 11.0, 20.0), 3, 7);
        b.set(&[1.0, 0.6, 0.6], &[1.0; 3], 1.0);
        // The middle bar falls from 4 blocks to 2 under its cap.
        let d = b.set(&[1.0, 0.3, 0.6], &[1.0; 3], 1.0);
        assert_eq!(d, Some(Rect::new(4.0, 9.0, 7.0, 17.0)));
        // The last cap falls a block.
        let d = b.set(&[1.0, 0.3, 0.6], &[1.0, 1.0, 0.86], 1.0);
        assert_eq!(d, Some(Rect::new(8.0, 0.0, 11.0, 5.0)));
        // Both at once: one box.
        let d = b.set(&[1.0, 0.6, 0.6], &[1.0; 3], 1.0);
        assert_eq!(d, Some(Rect::new(4.0, 0.0, 11.0, 17.0)));
    }

    #[test]
    fn a_radio_has_a_needle_that_follows_and_comes_to_rest() {
        let was = theme::mode();
        theme::set_mode(theme::Mode::fixed(theme::Variant::Walnut));
        let mut b = Bars::new(LCD, 11, 7);
        assert_eq!(b.set(&[0.0; 11], &[0.0; 11], 1.0), None);
        // Up a step at a time, all of its place anew each time.
        assert_eq!(b.set(&[0.6; 11], &[0.6; 11], 1.0), Some(LCD));
        let first = b.drawn;
        for _ in 0..40 {
            b.set(&[0.6; 11], &[0.6; 11], 1.0);
        }
        assert!(first > 0.0 && first < b.drawn && b.drawn <= 1.0);
        // Still: nothing to draw.
        assert_eq!(b.set(&[0.6; 11], &[0.6; 11], 1.0), None);
        // Silence, and nonsense, bring it back to the very start.
        for _ in 0..60 {
            b.set(&[f32::NAN, -3.0], &[], 1.0);
        }
        assert_eq!(b.drawn, 0.0);
        assert_eq!(b.set(&[0.0; 11], &[0.0; 11], 1.0), None);
        assert!(b.set(&[9.0; 11], &[9.0; 11], 1.0).is_some() && b.drawn <= 1.0);
        assert_eq!((b.clear(), b.clear()), (Some(LCD), None));
        theme::set_mode(was);
    }

    #[test]
    fn odd_sizes_do_not_panic() {
        for (n, rows) in [(0, 0), (0, 7), (MAX_BARS + 9, 200), (3, 1)] {
            for s in [0.5, 1.0, 1.5, 7.3] {
                for r in [LCD, Rect::default(), Rect::new(5.0, 5.0, 1.0, 1.0)] {
                    let mut b = Bars::new(r, n, rows);
                    b.set(&[1.0; 40], &[1.0; 40], s);
                    assert!(b.count() <= MAX_BARS);
                }
            }
        }
    }
}
