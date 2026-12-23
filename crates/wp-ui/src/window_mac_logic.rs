//! The parts of the macOS window backend that are plain arithmetic, kept
//! apart so that they are tested on every platform: screen coordinates and
//! what a Mac's editing keys mean to code written for the Windows ones.
//!
//! # Screen pixels
//!
//! macOS places windows in points: one system for all screens, whatever
//! their resolution (`backingScaleFactor`: 1, or 2 on a Retina screen).
//! The rest of the app counts in pixels, and expects of them what Windows
//! gives: a window's size in pixels is its size in DIPs times its scale,
//! and every screen's area is as large as it has pixels. So each screen
//! gets an area of its own size whose corner is the corner in points times
//! the largest scale there is. With screens of one kind these are simply
//! the pixels; with a mixture there are gaps between the areas, but they
//! never overlap, and every pixel names one point.

use crate::keys::{VK_BACK, VK_DELETE, VK_DOWN, VK_END, VK_HOME, VK_LEFT, VK_RIGHT, VK_UP};
use crate::ui::{Bars, Monitor, PxRect};
use crate::widget::Key;

/// A rectangle in points, measured down from the top-left corner of the
/// primary screen (AppKit measures up from its bottom-left corner).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Points {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// One screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Screen {
    pub frame: Points,
    /// Without the menu bar and the Dock.
    pub visible: Points,
    pub scale: f64,
}

/// All screens, the primary one (with the menu bar) first.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Screens(pub Vec<Screen>);

fn round(v: f64) -> i32 {
    v.round() as i32
}

fn overlap(a: &PxRect, b: &PxRect) -> i64 {
    let w = (a.right.min(b.right) - a.left.max(b.left)).max(0);
    let h = (a.bottom.min(b.bottom) - a.top.max(b.top)).max(0);
    i64::from(w) * i64::from(h)
}

/// How far `v` is from `lo..hi`.
fn outside(v: f64, lo: f64, hi: f64) -> f64 {
    (lo - v).max(v - hi).max(0.0)
}

impl Screens {
    fn largest_scale(&self) -> f64 {
        self.0.iter().map(|s| s.scale).fold(1.0, f64::max)
    }

    /// A point of the screen `s` in pixels.
    fn px_on(&self, s: &Screen, x: f64, y: f64) -> (i32, i32) {
        let k = self.largest_scale();
        (
            round(s.frame.x * k + (x - s.frame.x) * s.scale),
            round(s.frame.y * k + (y - s.frame.y) * s.scale),
        )
    }

    /// Part of the screen `s` in pixels.
    fn px_rect(&self, s: &Screen, r: Points) -> PxRect {
        let (left, top) = self.px_on(s, r.x, r.y);
        let (right, bottom) = self.px_on(s, r.x + r.w, r.y + r.h);
        PxRect {
            left,
            top,
            right,
            bottom,
        }
    }

    /// The screens' areas in pixels.
    pub(super) fn monitors(&self) -> Vec<PxRect> {
        self.0.iter().map(|s| self.px_rect(s, s.frame)).collect()
    }

    /// The screens with their work areas. `bars`: what hides itself, on
    /// every screen (nobody says on which).
    pub(super) fn layout(&self, bars: Bars) -> Vec<Monitor> {
        self.0
            .iter()
            .map(|s| Monitor {
                rect: self.px_rect(s, s.frame),
                work: self.px_rect(s, s.visible),
                // In points they lie side by side.
                desk: PxRect {
                    left: round(s.frame.x),
                    top: round(s.frame.y),
                    right: round(s.frame.x + s.frame.w),
                    bottom: round(s.frame.y + s.frame.h),
                },
                bars,
            })
            .collect()
    }

    /// What the menu bar and the Dock leave free of the area `monitor`
    /// (one of [`monitors`](Self::monitors)).
    pub(super) fn work_area(&self, monitor: PxRect) -> PxRect {
        self.0
            .iter()
            .find(|s| self.px_rect(s, s.frame) == monitor)
            .map_or(monitor, |s| self.px_rect(s, s.visible))
    }

    /// The screen a window with this frame is on: the one it covers most,
    /// else the nearest to its middle.
    pub(super) fn of_frame(&self, f: Points) -> Option<&Screen> {
        let cover = |s: &&Screen| {
            let a = &s.frame;
            let w = ((a.x + a.w).min(f.x + f.w) - a.x.max(f.x)).max(0.0);
            let h = ((a.y + a.h).min(f.y + f.h) - a.y.max(f.y)).max(0.0);
            w * h
        };
        let mut best = self.0.first()?;
        for s in &self.0 {
            if cover(&s) > cover(&best) {
                best = s;
            }
        }
        if cover(&best) > 0.0 {
            return Some(best);
        }
        self.at(f.x + f.w / 2.0, f.y + f.h / 2.0)
    }

    /// The screen a point is on, else the nearest.
    fn at(&self, x: f64, y: f64) -> Option<&Screen> {
        let far = |s: &Screen| {
            let a = &s.frame;
            // (The far edges belong to the next screen.)
            let dx = outside(x, a.x, a.x + a.w - 0.001);
            let dy = outside(y, a.y, a.y + a.h - 0.001);
            dx * dx + dy * dy
        };
        self.0.iter().min_by(|a, b| far(a).total_cmp(&far(b)))
    }

    /// The corner of a window with this frame, in pixels.
    pub(super) fn origin_px(&self, f: Points) -> (i32, i32) {
        self.of_frame(f)
            .map_or((round(f.x), round(f.y)), |s| self.px_on(s, f.x, f.y))
    }

    /// The pointer in pixels.
    pub(super) fn point_px(&self, x: f64, y: f64) -> (i32, i32) {
        self.at(x, y)
            .map_or((round(x), round(y)), |s| self.px_on(s, x, y))
    }

    /// Where a `w × h` pixel window at the pixel `(x, y)` has its corner,
    /// in points, and the scale of the screen that is on.
    pub(super) fn corner_points(&self, (x, y): (i32, i32), (w, h): (i32, i32)) -> (f64, f64, f64) {
        let r = PxRect {
            left: x,
            top: y,
            right: x + w.max(1),
            bottom: y + h.max(1),
        };
        let area = |s: &Screen| self.px_rect(s, s.frame);
        let far = |s: &Screen| {
            let a = area(s);
            let dx = outside(f64::from(x), f64::from(a.left), f64::from(a.right));
            let dy = outside(f64::from(y), f64::from(a.top), f64::from(a.bottom));
            dx * dx + dy * dy
        };
        let best = self.0.iter().min_by(|a, b| {
            (overlap(&area(b), &r).cmp(&overlap(&area(a), &r))).then(far(a).total_cmp(&far(b)))
        });
        let Some(s) = best else {
            return (f64::from(x), f64::from(y), 1.0);
        };
        let k = self.largest_scale();
        (
            s.frame.x + (f64::from(x) - s.frame.x * k) / s.scale,
            s.frame.y + (f64::from(y) - s.frame.y * k) / s.scale,
            s.scale,
        )
    }
}

/// What a key press on a Mac keyboard is in terms of the Windows keys the
/// app and its text field know: one press, or two (both to be done). `k`
/// has Command as `ctrl` and Option as `alt`; `control` is the Control key;
/// `in_field`: a text field has the focus.
///
/// Text fields: Command with an arrow goes to the end of the line or text,
/// Option with an arrow by words, Option / Command with Backspace deletes a
/// word / to the start of the line, Control with a letter is the Emacs-like
/// key AppKit's own fields have. Elsewhere Command+Backspace is Delete (as
/// in the Finder: small Mac keyboards have no other Delete key).
pub(super) fn keys(k: Key, control: bool, in_field: bool) -> (Key, Option<Key>) {
    let plain = Key {
        ctrl: false,
        alt: false,
        ..k
    };
    let to = |vk| Key { vk, ..plain };
    let word = Key {
        ctrl: true,
        ..plain
    };
    let ctrl_to = |vk| Key { vk, ..word };
    // To the end of the line in that direction, selecting, then away.
    let delete_to = |vk| {
        let select = Key {
            shift: true,
            ..to(vk)
        };
        (
            select,
            Some(Key {
                shift: false,
                ..to(VK_DELETE)
            }),
        )
    };
    if !in_field {
        return match k.vk {
            VK_BACK if k.ctrl && !k.alt => (to(VK_DELETE), None),
            _ => (k, None),
        };
    }
    if control && !k.ctrl && !k.alt {
        let one = match u8::try_from(k.vk).unwrap_or(0) {
            b'A' => VK_HOME,
            b'E' => VK_END,
            b'B' => VK_LEFT,
            b'F' => VK_RIGHT,
            b'P' => VK_UP,
            b'N' => VK_DOWN,
            b'D' => VK_DELETE,
            b'H' => VK_BACK,
            b'K' => return delete_to(VK_END),
            _ => return (k, None),
        };
        return (to(one), None);
    }
    match (k.vk, k.ctrl, k.alt) {
        (VK_LEFT, true, false) => (to(VK_HOME), None),
        (VK_RIGHT, true, false) => (to(VK_END), None),
        (VK_UP, true, false) => (ctrl_to(VK_HOME), None),
        (VK_DOWN, true, false) => (ctrl_to(VK_END), None),
        (VK_LEFT | VK_RIGHT | VK_BACK | VK_DELETE, false, true) => (word, None),
        (VK_BACK, true, false) => delete_to(VK_HOME),
        _ => (k, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pts(x: f64, y: f64, w: f64, h: f64) -> Points {
        Points { x, y, w, h }
    }

    fn screen(x: f64, y: f64, w: f64, h: f64, scale: f64) -> Screen {
        Screen {
            frame: pts(x, y, w, h),
            visible: pts(x, y + 25.0, w, h - 25.0 - 70.0),
            scale,
        }
    }

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> PxRect {
        PxRect {
            left,
            top,
            right,
            bottom,
        }
    }

    /// A Retina laptop, an ordinary monitor right of it, a Retina one
    /// left of and above it.
    fn mixed() -> Screens {
        Screens(vec![
            screen(0.0, 0.0, 1440.0, 900.0, 2.0),
            screen(1440.0, -180.0, 1920.0, 1080.0, 1.0),
            screen(-1512.0, -100.0, 1512.0, 982.0, 2.0),
        ])
    }

    #[test]
    fn a_retina_screen_has_its_pixels() {
        let s = Screens(vec![screen(0.0, 0.0, 1440.0, 900.0, 2.0)]);
        assert_eq!(s.monitors(), [rect(0, 0, 2880, 1800)]);
        assert_eq!(s.work_area(s.monitors()[0]), rect(0, 50, 2880, 1660));
        assert_eq!(s.origin_px(pts(100.0, 50.0, 340.0, 600.0)), (200, 100));
        assert_eq!(s.corner_points((200, 100), (680, 1200)), (100.0, 50.0, 2.0));
        // Off the screen it goes on in the same way.
        assert_eq!(s.origin_px(pts(-10.0, 890.0, 340.0, 600.0)), (-20, 1780));
        assert_eq!(s.corner_points((-20, 1780), (680, 1200)).0, -10.0);
    }

    #[test]
    fn areas_never_overlap_and_have_the_size_in_pixels() {
        let s = mixed();
        let m = s.monitors();
        assert_eq!(m[0], rect(0, 0, 2880, 1800));
        assert_eq!(m[1], rect(2880, -360, 4800, 720));
        assert_eq!(m[2], rect(-3024, -200, 0, 1764));
        for (i, a) in m.iter().enumerate() {
            for b in &m[i + 1..] {
                assert_eq!(overlap(a, b), 0, "{a:?} {b:?}");
            }
        }
        assert_eq!(s.work_area(m[1]), rect(2880, -335, 4800, 650));
        // Not one of them: itself.
        assert_eq!(s.work_area(rect(1, 2, 3, 4)), rect(1, 2, 3, 4));
        // In points neighbours touch, also where their pixels do not.
        let hidden = Bars {
            left: true,
            ..Bars::default()
        };
        let l = s.layout(hidden);
        assert_eq!(l.iter().map(|m| m.rect).collect::<Vec<_>>(), m);
        assert_eq!(l[1].work, rect(2880, -335, 4800, 650));
        assert_eq!(l[1].desk, rect(1440, -180, 3360, 900));
        assert_eq!(l[0].desk.right, l[1].desk.left);
        assert_eq!((l[2].desk.right, l[2].bars), (l[0].desk.left, hidden));
    }

    #[test]
    fn there_and_back() {
        let s = mixed();
        for f in [
            pts(10.0, 30.0, 340.0, 500.0),
            pts(1100.0, 30.0, 340.0, 500.0),
            pts(1500.0, -100.0, 340.0, 500.0),
            pts(3000.0, 300.0, 340.0, 500.0),
            pts(-1500.0, -90.0, 340.0, 500.0),
            pts(-400.0, 100.5, 340.0, 500.0),
        ] {
            let k = s.of_frame(f).unwrap().scale;
            let size = ((f.w * k) as i32, (f.h * k) as i32);
            let (x, y, back) = s.corner_points(s.origin_px(f), size);
            assert_eq!((x, y, back), (f.x, f.y, k), "{f:?}");
        }
        // The pointer: the seam belongs to the screen that begins there.
        assert_eq!(s.point_px(1439.0, 10.0), (2878, 20));
        assert_eq!(s.point_px(1440.0, 10.0), (2880, -170));
    }

    #[test]
    fn no_screens() {
        let s = Screens::default();
        assert!(s.monitors().is_empty());
        assert_eq!(s.origin_px(pts(3.0, 4.0, 5.0, 6.0)), (3, 4));
        assert_eq!(s.point_px(3.0, 4.0), (3, 4));
        assert_eq!(s.corner_points((3, 4), (5, 6)), (3.0, 4.0, 1.0));
    }

    fn key(vk: u16, cmd: bool, option: bool, shift: bool) -> Key {
        Key {
            vk,
            ctrl: cmd,
            shift,
            alt: option,
            repeat: false,
        }
    }

    /// (vk, ctrl, shift, alt) of a key.
    fn parts(k: Key) -> (u16, bool, bool, bool) {
        (k.vk, k.ctrl, k.shift, k.alt)
    }

    #[test]
    fn editing_keys() {
        let field = |k| {
            let (a, b) = keys(k, false, true);
            assert!(b.is_none());
            parts(a)
        };
        assert_eq!(
            field(key(VK_LEFT, true, false, true)),
            (VK_HOME, false, true, false)
        );
        assert_eq!(
            field(key(VK_RIGHT, true, false, false)),
            (VK_END, false, false, false)
        );
        assert_eq!(
            field(key(VK_LEFT, false, true, false)),
            (VK_LEFT, true, false, false)
        );
        assert_eq!(
            field(key(VK_BACK, false, true, false)),
            (VK_BACK, true, false, false)
        );
        // Command+C and plain keys are what they were.
        assert_eq!(
            field(key(b'C'.into(), true, false, false)),
            (b'C'.into(), true, false, false)
        );
        assert_eq!(
            field(key(VK_BACK, false, false, false)),
            (VK_BACK, false, false, false)
        );
        // Command+Backspace: select to the start of the line, delete.
        let (a, b) = keys(key(VK_BACK, true, false, false), false, true);
        assert_eq!(parts(a), (VK_HOME, false, true, false));
        assert_eq!(
            b.map(parts),
            Some((VK_DELETE, false, false, false)),
            "not Shift+Delete, which cuts"
        );
    }

    #[test]
    fn control_keys_of_text_fields() {
        let press = |c: u8, field| keys(key(c.into(), false, false, false), true, field);
        assert_eq!(press(b'A', true).0.vk, VK_HOME);
        assert_eq!(press(b'E', true).0.vk, VK_END);
        assert_eq!(press(b'K', true).1.map(|k| k.vk), Some(VK_DELETE));
        assert_eq!(press(b'Z', true).0.vk, u16::from(b'Z'));
        assert_eq!(press(b'A', false).0.vk, u16::from(b'A'));
    }

    #[test]
    fn outside_a_field() {
        let list = |k| {
            let (a, b) = keys(k, false, false);
            assert!(b.is_none());
            parts(a)
        };
        assert_eq!(
            list(key(VK_BACK, true, false, false)),
            (VK_DELETE, false, false, false)
        );
        assert_eq!(
            list(key(VK_BACK, false, false, false)),
            (VK_BACK, false, false, false)
        );
        assert_eq!(
            list(key(VK_LEFT, true, false, false)),
            (VK_LEFT, true, false, false)
        );
    }
}
