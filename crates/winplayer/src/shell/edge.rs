//! "Hide at the screen edge": a window put against the top, left or right
//! edge of the desktop slides out over it once the pointer has left, and
//! comes back as soon as the pointer touches the strip that stays.
//!
//! Everything here is plain arithmetic, tested on every platform: where a
//! window may hide ([`dock`]), and when it does ([`EdgeHide`]: what happened
//! goes in as an [`Event`] with the [`Facts`] of that moment, what to do
//! comes out as [`Act`]s). `ui::edge` asks the facts and carries out the
//! acts; the events come from [`wp_ui::window::Handler::place`].
//!
//! * Only a free outer edge will do: no other monitor behind it, no taskbar,
//!   panel, Dock or menu bar on it (not a hidden one either). Elsewhere the
//!   window stays where it was put.
//! * The place that counts is the *shown* one ([`EdgeHide::shown`]): it is
//!   what is saved, and what every surprise goes back to.
//! * No timer runs while the window is hidden, nor while the pointer is on
//!   it.
//! * A window manager may refuse to put a window off the screen. That is
//!   looked at after each slide; then the window comes back and stays
//!   ([`Act::Refused`]).

use std::cell::Cell;

use wp_ui::window::{Monitor, PxRect};

/// How long the pointer is away before the window goes.
pub const LEAVE_MS: u32 = 400;
/// The same after a click elsewhere: the user is done with the window.
pub const AWAY_MS: u32 = 10;
/// How long the window slides (not at all if the system asks for less
/// motion).
pub const SLIDE_MS: u32 = 100;
/// Time between two steps of a slide.
pub const FRAME_MS: u32 = 10;
/// The first step of a slide somebody waits for is made at once, as if this
/// much of it were over. (Nobody waits for the window to go by itself: that
/// starts gently.)
const HEAD_START_MS: u64 = 15;
/// When to look whether the window manager has let the window go.
const CHECK_MS: [u32; 2] = [200, 600];
/// So often may something else pull the hidden window back before the app
/// gives up.
const STRIKES: u32 = 3;
/// Only if it happens again within this time is it a fight. (A laptop that
/// is put on its desk and taken away moves windows now and then.)
const STRIKE_MS: u64 = 30_000;
/// A window this near an edge is at it (DIPs).
const NEAR: f32 = 8.0;
/// What stays visible of a hidden window (DIPs, but at least 3 px).
const STRIP: f32 = 4.0;
/// So much more may stay visible if the window manager wants it (DIPs).
const SPARE: f32 = 12.0;
/// A window at the side keeps this much above the screen's bottom (DIPs).
const KEEP: f32 = 48.0;
/// So much of a window's top is needed to take hold of it (DIPs).
const HANDLE: f32 = 12.0;

/// An edge a window can hide at. (Never the bottom one.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The top edge.
    Top,
    /// The left edge.
    Left,
    /// The right edge.
    Right,
}

const SIDES: [Side; 3] = [Side::Top, Side::Left, Side::Right];

/// A window at an edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dock {
    /// Which edge.
    pub side: Side,
    /// The window, shown.
    pub shown: PxRect,
    /// Its top-left corner while it is hidden.
    pub hidden: (i32, i32),
    /// The whole monitor.
    pub monitor: PxRect,
    /// The most that may stay visible (px).
    most: i32,
}

impl Dock {
    /// Shown, its top edge is that of the screen (also of one at the side,
    /// in a corner).
    pub fn at_top(&self) -> bool {
        self.shown.top == self.monitor.top
    }
}

fn px(v: f32, scale: f32) -> i32 {
    (v * scale).round() as i32
}

fn at(r: PxRect, (x, y): (i32, i32)) -> PxRect {
    PxRect {
        left: x,
        top: y,
        right: x + r.width(),
        bottom: y + r.height(),
    }
}

fn corner(r: PxRect) -> (i32, i32) {
    (r.left, r.top)
}

fn overlap(a: PxRect, b: PxRect) -> i64 {
    let w = (a.right.min(b.right) - a.left.max(b.left)).max(0);
    let h = (a.bottom.min(b.bottom) - a.top.max(b.top)).max(0);
    i64::from(w) * i64::from(h)
}

/// `v` within `lo..=hi`; `lo` if there is no room.
fn within(v: i32, lo: i32, hi: i32) -> i32 {
    v.min(hi).max(lo)
}

/// How far the window reaches over the edge (negative: it is short of it).
fn over(r: PxRect, side: Side, m: PxRect) -> i32 {
    match side {
        Side::Top => m.top - r.top,
        Side::Left => m.left - r.left,
        Side::Right => r.right - m.right,
    }
}

/// Nothing is at this edge of the monitor where the window would go: no
/// bar, and no other monitor.
fn free(gone: PxRect, side: Side, m: &Monitor, all: &[Monitor]) -> bool {
    let (work, rect) = (m.work, m.rect);
    let bar = match side {
        Side::Top => work.top != rect.top || m.bars.top,
        Side::Left => work.left != rect.left || m.bars.left,
        Side::Right => work.right != rect.right || m.bars.right,
    };
    if bar || rect.width() <= 0 || rect.height() <= 0 {
        return false;
    }
    // The part beyond the edge, measured where the monitors lie side by side.
    let mut beyond = gone;
    match side {
        Side::Top => beyond.bottom = rect.top,
        Side::Left => beyond.right = rect.left,
        Side::Right => beyond.left = rect.right,
    }
    let map = |v: i32, from: i32, size: i32, to: i32, to_size: i32| {
        f64::from(to) + f64::from(v - from) * f64::from(to_size) / f64::from(size)
    };
    let (d, w, h) = (m.desk, rect.width(), rect.height());
    let x = |v| map(v, rect.left, w, d.left, d.width());
    let y = |v| map(v, rect.top, h, d.top, d.height());
    let b = PxRect {
        left: x(beyond.left).floor() as i32,
        top: y(beyond.top).floor() as i32,
        right: x(beyond.right).ceil() as i32,
        bottom: y(beyond.bottom).ceil() as i32,
    };
    all.iter()
        .filter(|o| o.rect != rect)
        .all(|o| overlap(b, o.desk) == 0)
}

/// The window put flush against this edge, if it can hide there.
fn flush(r: PxRect, side: Side, m: &Monitor, all: &[Monitor], scale: f32) -> Option<Dock> {
    let (s, work) = (m.rect, m.work);
    // (A maximised or tiled window is not put away.)
    let fits = match side {
        Side::Top => r.height() < s.height(),
        Side::Left | Side::Right => r.width() < s.width(),
    };
    if !fits {
        return None;
    }
    let x = || within(r.left, work.left, work.right - r.width());
    let y = || within(r.top, work.top, s.bottom - px(KEEP, scale));
    let shown = at(
        r,
        match side {
            Side::Top => (x(), s.top),
            Side::Left => (s.left, y()),
            Side::Right => (s.right - r.width(), y()),
        },
    );
    let strip = px(STRIP, scale).max(3);
    let hidden = match side {
        Side::Top => (shown.left, s.top - r.height() + strip),
        Side::Left => (s.left - r.width() + strip, shown.top),
        Side::Right => (s.right - strip, shown.top),
    };
    free(at(r, hidden), side, m, all).then_some(Dock {
        side,
        shown,
        hidden,
        monitor: s,
        most: strip + px(SPARE, scale),
    })
}

/// The monitor most of the window is on.
fn monitor_of(r: PxRect, all: &[Monitor]) -> Option<&Monitor> {
    // (The first of equals: the primary one.)
    let mut best: Option<(&Monitor, i64)> = None;
    for m in all {
        let a = overlap(r, m.rect);
        if a > best.map_or(0, |b| b.1) {
            best = Some((m, a));
        }
    }
    best.map(|b| b.0)
}

/// The edge a window put at `r` hides at. Of several the one it was pushed
/// over most, then `keep` (where it hides now), then the top one. `scale`:
/// the window's pixels per DIP.
pub fn dock(r: PxRect, keep: Option<Side>, all: &[Monitor], scale: f32) -> Option<Dock> {
    let m = monitor_of(r, all)?;
    let near = px(NEAR, scale);
    let mut best: Option<(i32, Dock)> = None;
    for side in keep.into_iter().chain(SIDES) {
        let by = over(r, side, m.rect);
        if by < -near || best.is_some_and(|b| b.0 >= by) {
            continue;
        }
        if let Some(d) = flush(r, side, m, all, scale) {
            best = Some((by, d));
        }
    }
    best.map(|b| b.1)
}

/// Where a docked window belongs after the monitors, the bars on them or its
/// own size changed: at the same edge if that is still free, else inside
/// the nearest monitor.
fn again(old: &Dock, size: (i32, i32), all: &[Monitor], scale: f32) -> Result<Dock, (i32, i32)> {
    let (l, t) = corner(old.shown);
    let r = PxRect {
        // (One at the right edge grows to the left.)
        left: if old.side == Side::Right {
            old.shown.right - size.0
        } else {
            l
        },
        top: t,
        right: if old.side == Side::Right {
            old.shown.right
        } else {
            l + size.0
        },
        bottom: t + size.1,
    };
    let Some(m) = nearest(r, all) else {
        return Err(corner(r));
    };
    flush(r, old.side, m, all, scale).ok_or(inside(r, m))
}

/// The monitor most of the window is on, or the one it is least far from.
fn nearest(r: PxRect, all: &[Monitor]) -> Option<&Monitor> {
    let far = |m: &&Monitor| {
        let dx = (m.rect.left - r.right).max(r.left - m.rect.right).max(0);
        let dy = (m.rect.top - r.bottom).max(r.top - m.rect.bottom).max(0);
        i64::from(dx) * i64::from(dx) + i64::from(dy) * i64::from(dy)
    };
    monitor_of(r, all).or_else(|| all.iter().min_by_key(far))
}

/// The window's corner when all of it is on the monitor.
fn inside(r: PxRect, m: &Monitor) -> (i32, i32) {
    (
        within(r.left, m.work.left, m.work.right - r.width()),
        within(r.top, m.work.top, m.work.bottom - r.height()),
    )
}

/// Too little of the window's top is on a monitor to take hold of it: where
/// it is brought back to.
fn lost(r: PxRect, all: &[Monitor], scale: f32) -> Option<(i32, i32)> {
    let handle = PxRect {
        bottom: r.top + 2 * px(HANDLE, scale),
        ..r
    };
    let seen = |m: &Monitor| {
        let (a, b) = (handle, m.rect);
        a.right.min(b.right) - a.left.max(b.left) >= px(KEEP, scale).min(r.width())
            && a.bottom.min(b.bottom) - a.top.max(b.top) >= px(HANDLE, scale)
    };
    if all.iter().any(seen) {
        return None;
    }
    nearest(r, all).map(|m| inside(r, m))
}

/// Where a window of another size goes that takes the place of `r`, docked
/// at `d` (the strip opens where the main window was): to the same edge.
pub fn in_place_of(d: &Dock, size: (i32, i32)) -> (i32, i32) {
    match d.side {
        Side::Right => (d.monitor.right - size.0, d.shown.top),
        Side::Top | Side::Left => corner(d.shown),
    }
}

/// What the machine must know when something happens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// Milliseconds since some fixed moment.
    pub now: u64,
    /// The pointer is over the window (whatever [`Event::Off`] said: it may
    /// be over a native control in it).
    pub over: bool,
    /// The window must stay: a popup, question or dialog of it is open, it is
    /// dragged or something in it is, or the user types in it. An event
    /// follows when that ends.
    pub busy: bool,
    /// As `busy`, but nobody will tell when it ends: look again.
    pub unsure: bool,
    /// The window is on the screen (hidden at the edge or not): not
    /// minimised, not in the tray.
    pub up: bool,
    /// A full-screen window is over it ([`super::front::must_yield`]).
    pub covered: bool,
    /// The system asks for less motion: nothing slides.
    pub still: bool,
    /// A mouse button is held (asked for [`Event::Waited`] only).
    pub held: bool,
}

/// Whose window is in front of the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InFront {
    /// Ours.
    Ours,
    /// The desktop, the taskbar or another part of the system.
    Shell,
    /// Another application's (the window, if it is known).
    Other(Option<u64>),
}

/// The monitors and the window's pixels per DIP.
#[derive(Clone, Copy, Debug)]
pub struct Scene<'a> {
    /// All monitors.
    pub all: &'a [Monitor],
    /// Pixels per DIP.
    pub scale: f32,
}

/// Something happened.
#[derive(Clone, Copy, Debug)]
pub enum Event<'a> {
    /// The window is at this place: the user let go of it (`by_user`), or
    /// something else moved it. Also said once at the beginning.
    Placed {
        /// The window.
        rect: PxRect,
        /// It was dragged.
        by_user: bool,
        /// The monitors.
        scene: Scene<'a>,
    },
    /// Monitors, bars or the window's scale changed; the window's size now.
    /// Also said of a window that is not up.
    Screens {
        /// Width and height (px).
        size: (i32, i32),
        /// The monitors.
        scene: Scene<'a>,
    },
    /// The pointer came onto the window.
    On,
    /// The pointer left it.
    Off,
    /// The user asked for the window: tray icon, taskbar button, a second
    /// start.
    ShowMe,
    /// Something needs the window now (a popup hangs from it): no slide.
    Now,
    /// Another window came to the front, or a button was released.
    Front {
        /// Whose it is.
        who: InFront,
        /// A mouse button is held (perhaps to drag a file from there to the
        /// window): the same event follows when it is released.
        held: bool,
        /// A button was released while [`EdgeHide::wants_clicks`]: a click
        /// elsewhere, perhaps in the window that was in front all along.
        clicked: bool,
    },
    /// The time of [`Act::Wait`] is over.
    Waited,
    /// The next step of a slide.
    Frame,
    /// The time of [`Act::Check`] is over; where the window really is.
    Checked(PxRect),
    /// One of the facts may have changed.
    Look,
}

/// What to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Move the window's corner here.
    Move((i32, i32)),
    /// Say [`Event::Waited`] in so many milliseconds; `None`: not any more.
    Wait(Option<u32>),
    /// Say [`Event::Frame`] every [`FRAME_MS`], or stop.
    Frames(bool),
    /// Say [`Event::Checked`] in so many milliseconds.
    Check(u32),
    /// Nobody can see the window: stop everything that moves in it. Or: it
    /// is seen again.
    Conceal(bool),
    /// Windows cannot be hidden here: do not offer it any more.
    Refused,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    /// Shown.
    #[default]
    Shown,
    /// Sliding since then, from there; to the hidden place or back.
    Slide {
        hide: bool,
        from: (i32, i32),
        since: u64,
        /// Fast at first, as always when it comes.
        brisk: bool,
    },
    /// Hidden; looked at so many times whether it really is.
    Hidden { checks: usize },
}

/// Decides when a window at the edge goes and comes. One per window.
#[derive(Clone, Debug, Default)]
pub struct EdgeHide {
    dock: Option<Dock>,
    phase: Phase,
    /// The window's corner, as last asked for.
    now_at: (i32, i32),
    /// Where the window was last put flush against its edge without the user.
    tidied: Option<(i32, i32)>,
    /// The last event about the pointer was [`Event::On`].
    tracked: bool,
    /// Shown because the user asked for it: stays until the pointer has been
    /// on it and left, or another application comes to the front.
    kept: bool,
    /// The pointer has been on it since.
    visited: bool,
    /// The time that runs ([`Act::Wait`]).
    waiting: Option<u32>,
    /// A mouse button is held elsewhere: the window stays until that is
    /// released.
    pressed: bool,
    /// The user clicked elsewhere: it goes at once.
    hurry: bool,
    /// The pointer was on the window at the last event.
    was_over: bool,
    front: Option<InFront>,
    strikes: u32,
    struck: u64,
    given_up: bool,
}

/// How much of the way is done. When somebody waits for it (it comes, or goes
/// after a click elsewhere) it is fast at first; else it starts and ends
/// gently.
fn eased(t: f32, brisk: bool) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if brisk {
        1.0 - (1.0 - t).powi(3)
    } else {
        t * t * (3.0 - 2.0 * t)
    }
}

impl EdgeHide {
    /// `kept`: the window has just been opened by the user, and stays until
    /// they have been at it.
    pub fn new(kept: bool) -> EdgeHide {
        EdgeHide {
            kept,
            ..EdgeHide::default()
        }
    }

    /// The edge the window is at.
    pub fn dock(&self) -> Option<Dock> {
        self.dock
    }

    /// The window's shown place while it is at an edge.
    pub fn shown(&self) -> Option<PxRect> {
        self.dock.map(|d| d.shown)
    }

    /// Only the strip is left on the screen.
    pub fn hidden(&self) -> bool {
        matches!(self.phase, Phase::Hidden { .. })
    }

    /// The window at an edge is where it was last put: no news.
    pub fn is_at(&self, r: PxRect) -> bool {
        let size = |r: PxRect| (r.width(), r.height());
        corner(r) == self.now_at && self.dock.is_some_and(|d| size(d.shown) == size(r))
    }

    /// The window is not, or not yet, where it is shown.
    pub fn away(&self) -> bool {
        self.phase != Phase::Shown
    }

    /// The pointer has left and the window is about to go: a click elsewhere
    /// makes it go at once. (It need not bring another window to the front:
    /// the window may have come and gone without ever being clicked.)
    pub fn wants_clicks(&self) -> bool {
        self.dock.is_some() && (self.pressed || (self.waiting.is_some() && !self.hurry))
    }

    /// What to do now that `e` happened.
    pub fn step(&mut self, e: Event, f: &Facts) -> Vec<Act> {
        let mut out = Vec::new();
        match e {
            Event::Placed {
                rect,
                by_user,
                scene,
            } => self.placed(rect, by_user, scene, f.now, &mut out),
            Event::Screens { size, scene } => self.screens(size, scene, &mut out),
            Event::On => {
                // (Not over it any more, or not yet: what it leaves next may
                // go unsaid.)
                self.tracked = f.over;
                // (It may be gone again by now, if the app was busy.)
                self.visited = true;
                if self.hidden() {
                    // It has stayed away until now: nothing is pulling at it.
                    self.strikes = 0;
                }
                if self.going() && !f.covered {
                    self.slide(false, f, &mut out);
                }
            }
            Event::Off => self.tracked = false,
            Event::ShowMe => {
                (self.kept, self.visited) = (true, false);
                (self.pressed, self.hurry) = (false, false);
                if !f.up {
                    self.back(&mut out);
                } else if self.going() {
                    self.slide(false, f, &mut out);
                }
            }
            Event::Now => self.back(&mut out),
            Event::Front { who, held, clicked } => {
                // (The first one only says how things are.)
                let before = self.front.replace(who).unwrap_or(who);
                if who == InFront::Ours {
                    (self.pressed, self.hurry) = (false, false);
                } else {
                    let left = before != who;
                    if left && (who != InFront::Shell || before == InFront::Ours) {
                        self.kept = false;
                    }
                    self.pressed |= left;
                    if self.pressed && !held {
                        (self.pressed, self.hurry) = (false, true);
                    }
                }
                self.hurry |= clicked && !held;
            }
            Event::Waited => {
                self.waiting = None;
                // (Pressed on something elsewhere, perhaps to drag it here.)
                self.pressed |= f.held && !f.over;
                // (Left just now, unsaid: the time begins.)
                if self.may_go(f) && !self.was_over {
                    self.kept = false;
                    self.slide(true, f, &mut out);
                }
            }
            Event::Frame => self.frame(f, &mut out),
            Event::Checked(rect) => self.checked(rect, f, &mut out),
            Event::Look => {}
        }
        // The pointer has been waiting on the strip (under a full-screen
        // window that is gone now).
        if self.tracked && f.over && !f.covered && f.up && self.hidden() {
            self.slide(false, f, &mut out);
        }
        self.wait(f, &mut out);
        out
    }

    /// Hidden, or on the way there.
    fn going(&self) -> bool {
        matches!(
            self.phase,
            Phase::Hidden { .. } | Phase::Slide { hide: true, .. }
        )
    }

    fn may_go(&self, f: &Facts) -> bool {
        self.dock.is_some()
            && self.phase == Phase::Shown
            && f.up
            && !(f.over || f.busy || f.unsure || self.stays() || self.pressed)
    }

    fn stays(&self) -> bool {
        self.kept && !self.visited
    }

    /// Lets the time run after which the window goes, if nothing holds it.
    fn wait(&mut self, f: &Facts, out: &mut Vec<Act>) {
        self.visited |= f.over;
        let there = self.dock.is_some() && self.phase == Phase::Shown && f.up;
        let wait = there
            && if f.over {
                // Over it, but it was said to have left: nobody will say so
                // again.
                !self.tracked
            } else {
                !self.stays() && !self.pressed && (!f.busy || f.unsure)
            };
        let left = std::mem::replace(&mut self.was_over, f.over) && !f.over;
        // (Back on it, or gone: the click elsewhere is history.)
        self.hurry &= !f.over && !self.going();
        let time = wait.then_some(if self.hurry { AWAY_MS } else { LEAVE_MS });
        if time != self.waiting || (wait && left) {
            self.waiting = time;
            out.push(Act::Wait(time));
        }
    }

    fn move_to(&mut self, to: (i32, i32), out: &mut Vec<Act>) {
        if self.now_at != to {
            self.now_at = to;
            out.push(Act::Move(to));
        }
    }

    fn set_phase(&mut self, p: Phase, out: &mut Vec<Act>) {
        let was = std::mem::replace(&mut self.phase, p);
        let slides = |p: Phase| matches!(p, Phase::Slide { .. });
        let hidden = |p: Phase| matches!(p, Phase::Hidden { .. });
        if slides(was) != slides(p) {
            out.push(Act::Frames(slides(p)));
        }
        if hidden(was) != hidden(p) {
            out.push(Act::Conceal(hidden(p)));
        }
    }

    /// Shown at its place, without a slide.
    fn back(&mut self, out: &mut Vec<Act>) {
        if self.phase == Phase::Shown {
            return;
        }
        if let Some(d) = self.dock {
            self.move_to(corner(d.shown), out);
        }
        self.set_phase(Phase::Shown, out);
    }

    fn slide(&mut self, hide: bool, f: &Facts, out: &mut Vec<Act>) {
        let from = self.now_at;
        let brisk = !hide || self.hurry;
        self.set_phase(
            Phase::Slide {
                hide,
                from,
                since: f.now.saturating_sub(if brisk { HEAD_START_MS } else { 0 }),
                brisk,
            },
            out,
        );
        self.frame(f, out);
    }

    fn frame(&mut self, f: &Facts, out: &mut Vec<Act>) {
        let Some(d) = self.dock else { return };
        let Phase::Slide {
            hide,
            from,
            since,
            brisk,
        } = self.phase
        else {
            return;
        };
        let to = if hide { d.hidden } else { corner(d.shown) };
        let t = f.now.saturating_sub(since) as f32 / SLIDE_MS as f32;
        if t < 1.0 && !f.still && f.up && from != to {
            let k = eased(t, brisk);
            let mid = |a: i32, b: i32| a + ((b - a) as f32 * k).round() as i32;
            return self.move_to((mid(from.0, to.0), mid(from.1, to.1)), out);
        }
        self.move_to(to, out);
        if hide {
            self.set_phase(Phase::Hidden { checks: 0 }, out);
            out.push(Act::Check(CHECK_MS[0]));
        } else {
            self.set_phase(Phase::Shown, out);
        }
    }

    fn placed(&mut self, r: PxRect, by_user: bool, scene: Scene, now: u64, out: &mut Vec<Act>) {
        if self.given_up || scene.all.is_empty() {
            return;
        }
        if let Some(d) = self.dock.filter(|_| !by_user) {
            // The system moves windows when the monitors change, and may do
            // so before it says that they did.
            if !scene.all.iter().any(|m| m.rect == d.monitor) {
                return self.screens((r.width(), r.height()), scene, out);
            }
        }
        match self.phase {
            // Late news of the slide itself.
            Phase::Slide { .. } if !by_user => return,
            Phase::Hidden { .. } if corner(r) == self.now_at => return,
            // (The window manager's own idea of "off the screen".)
            Phase::Hidden { .. } if !by_user && self.dock.is_some_and(|d| gone(&d, r)) => return,
            Phase::Hidden { .. } if !by_user => {
                if now.saturating_sub(self.struck) > STRIKE_MS {
                    self.strikes = 0;
                }
                self.struck = now;
                self.strikes += 1;
                if self.strikes >= STRIKES {
                    return self.give_up(out);
                }
            }
            _ => {}
        }
        self.set_phase(Phase::Shown, out);
        let old = self.dock;
        self.dock = dock(r, old.map(|d| d.side), scene.all, scene.scale);
        let Some(d) = self.dock else {
            self.now_at = corner(r);
            // Not where the user put it, and out of their reach (the
            // monitors changed while it was away): brought back, once.
            let back = lost(r, scene.all, scene.scale).filter(|_| !by_user);
            if let Some(to) = back.filter(|&to| self.tidied.replace(to) != Some(to)) {
                self.move_to(to, out);
            }
            return;
        };
        // Put in order once: a window manager that has other ideas about the
        // last few pixels is right.
        self.now_at = corner(r);
        let to = corner(d.shown);
        if by_user {
            self.tidied = None;
        }
        if self.tidied.replace(to) != Some(to) {
            self.move_to(to, out);
        }
    }

    fn screens(&mut self, size: (i32, i32), scene: Scene, out: &mut Vec<Act>) {
        let Some(old) = self.dock else { return };
        if scene.all.is_empty() {
            return; // between two layouts
        }
        let new = again(&old, size, scene.all, scene.scale);
        if new == Ok(old) {
            return;
        }
        self.strikes = 0;
        self.set_phase(Phase::Shown, out);
        self.dock = new.ok();
        // (The system may have moved the window meanwhile: said again even if
        // it is the same place.)
        self.now_at = match new {
            Ok(d) => corner(d.shown),
            Err(to) => to,
        };
        out.push(Act::Move(self.now_at));
    }

    fn checked(&mut self, r: PxRect, f: &Facts, out: &mut Vec<Act>) {
        let (Phase::Hidden { checks }, Some(d)) = (self.phase, self.dock) else {
            return;
        };
        if !f.up || corner(r) == d.hidden || gone(&d, r) {
            return;
        }
        match CHECK_MS.get(checks + 1) {
            Some(&ms) => {
                self.phase = Phase::Hidden { checks: checks + 1 };
                out.push(Act::Check(ms));
            }
            None => self.give_up(out),
        }
    }

    fn give_up(&mut self, out: &mut Vec<Act>) {
        self.given_up = true;
        if let Some(d) = self.dock.take() {
            self.now_at = corner(d.shown);
            out.push(Act::Move(self.now_at));
        }
        self.set_phase(Phase::Shown, out);
        out.push(Act::Refused);
    }
}

/// Whether the window, asked to hide at `d`, is as good as gone at `r`.
fn gone(d: &Dock, r: PxRect) -> bool {
    let m = d.monitor;
    let seen = match d.side {
        Side::Top => r.bottom - m.top,
        Side::Left => r.right - m.left,
        Side::Right => m.right - r.left,
    };
    (1..=d.most).contains(&seen)
}

thread_local! {
    static REFUSED: Cell<bool> = const { Cell::new(false) };
}

/// The window manager did not let a window go: not tried or offered again
/// until the next start.
pub fn refused() {
    REFUSED.with(|r| r.set(true));
}

/// Whether windows can hide at the edge here, as far as one can tell. Asks
/// the window manager; cheap, but not free.
pub fn supported() -> bool {
    !REFUSED.with(Cell::get) && wp_ui::window::edge_support()
}

#[cfg(test)]
#[path = "edge_tests.rs"]
mod tests;
