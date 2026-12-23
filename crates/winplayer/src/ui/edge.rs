//! "Hide at the screen edge" for the window on screen, the main window or
//! the strip: asks the facts for [`EdgeHide`], which decides, and does what
//! it says.
//!
//! The windows' handlers and the pump only leave a [`Cue`]; the machine runs
//! from the event loop right after, outside every window callback. Without
//! the option nothing here has an owner, and nothing happens.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use wp_ui::window::{self, PlaceEvent, PxRect, Ui, WinId, Window};

use super::{front, MainWin, Owner, Shared};
use crate::shell::edge::{self, Act, EdgeHide, Event, Facts, InFront, Scene};
use crate::shell::front::{Front, Report};

// The window's timers (`wp_ui::window::USER_TIMER_BASE` and up).
const TIMER_WAIT: usize = 191;
const TIMER_FRAME: usize = 192;
const TIMER_CHECK: usize = 193;

/// Something happened that the machine wants to know. The facts are asked
/// when it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Cue {
    /// The pointer came onto the window.
    On,
    /// It left.
    Off,
    /// The user asked for the window.
    ShowMe,
    /// Something that kept the window may be over.
    Look,
    /// It was moved or resized.
    Moved {
        /// By the user's mouse.
        by_user: bool,
    },
    /// The monitors changed.
    Screens,
    /// Another window is in front.
    Front {
        who: InFront,
        held: bool,
        clicked: bool,
    },
    /// A timer.
    Waited,
    /// A timer.
    Frame,
    /// A timer.
    Check,
}

/// A window that takes the place of one that closed or was minimised gets
/// the activation this soon.
const HANDED_ON: Duration = Duration::from_millis(500);

/// What [`Shared`] keeps for it.
pub(super) struct Edge {
    /// The window that hides (`None`: the option is off).
    owner: Cell<Option<Owner>>,
    hide: RefCell<EdgeHide>,
    cues: RefCell<Vec<Cue>>,
    due: Cell<bool>,
    since: Instant,
    /// The other application's window that was in front last, and since when
    /// it is not any more.
    other: Cell<Option<(WinId, Option<Instant>)>>,
}

impl Edge {
    pub fn new() -> Edge {
        Edge {
            owner: Cell::new(None),
            hide: RefCell::default(),
            cues: RefCell::default(),
            due: Cell::new(false),
            since: Instant::now(),
            other: Cell::new(None),
        }
    }
}

impl Shared {
    /// Follows the option and the change between main window and strip.
    /// `start`: the app has just opened its window.
    pub(super) fn edge_sync(&self, start: bool) {
        let on = self.snap.borrow().settings.edge_hide;
        let want = on.then(|| match self.owner_id(Owner::Mini) {
            Some(_) => Owner::Mini,
            None => Owner::Main,
        });
        let had = self.edge.owner.get();
        if want == had || (had.is_none() && !edge::supported()) {
            return;
        }
        self.edge_stop();
        let Some(o) = want else { return };
        let Some(w) = self.owner_win(o) else { return };
        // A window the user opened stays until they have been at it; one that
        // was there when the option was switched on need not.
        let kept = start || had.is_some();
        *self.edge.hide.borrow_mut() = EdgeHide::new(kept);
        self.edge.owner.set(Some(o));
        w.on_ui(|ui| ui.watch_place(true));
        self.edge_cue(o, Cue::Moved { by_user: false });
    }

    /// Brings the window back and forgets it.
    pub(super) fn edge_stop(&self) {
        let Some(o) = self.edge.owner.get() else {
            return;
        };
        self.edge_now(o);
        self.edge.owner.set(None);
        self.edge.cues.borrow_mut().clear();
        *self.edge.hide.borrow_mut() = EdgeHide::default();
        self.watch.clicks(false);
        if let Some(w) = self.owner_win(o) {
            for t in [TIMER_WAIT, TIMER_FRAME, TIMER_CHECK] {
                w.kill_timer(t);
            }
            w.on_ui(|ui| {
                ui.watch_place(false);
                ui.set_concealed(false);
                ui.set_flush_top(false);
            });
        }
    }

    /// The windows are about to be destroyed: nothing moves any more.
    pub(super) fn edge_forget(&self) {
        self.edge.owner.set(None);
    }

    /// Tells the machine from the event loop, if `o` is its window.
    pub(in crate::ui) fn edge_cue(&self, o: Owner, c: Cue) {
        if self.edge.owner.get() != Some(o) {
            return;
        }
        // Away from the edges only its place matters. (News of that is not
        // heard while it is minimised or in the tray: asked when it is back.)
        let docked = self.edge.hide.borrow().dock().is_some();
        if !docked && !matches!(c, Cue::Moved { .. } | Cue::ShowMe) {
            let e = match c {
                Cue::On => Event::On,
                Cue::Off => Event::Off,
                _ => return,
            };
            let f = Facts {
                over: c == Cue::On,
                ..Facts::default()
            };
            self.edge.hide.borrow_mut().step(e, &f);
            return;
        }
        if c == Cue::ShowMe {
            let mut cues = self.edge.cues.borrow_mut();
            cues.push(Cue::Moved { by_user: false });
        }
        self.edge.cues.borrow_mut().push(c);
        if !self.edge.due.replace(true) {
            let me = self.me.clone();
            window::defer(move || {
                if let Some(sh) = me.upgrade() {
                    sh.edge.due.set(false);
                    sh.edge_run();
                }
            });
        }
    }

    /// Something that kept the window at the edge may be over (a popup, a
    /// command, the search box).
    pub(in crate::ui) fn edge_look(&self) {
        if let Some(o) = self.edge.owner.get() {
            self.edge_cue(o, Cue::Look);
        }
    }

    /// The user asked for the window. Before it is shown (from the tray)
    /// it goes to its place unseen.
    pub(super) fn edge_show_me(&self) {
        let Some(o) = self.edge.owner.get() else {
            return;
        };
        if self.owner_win(o).is_some_and(|w| !w.visible()) {
            self.edge_now(o);
        }
        self.edge_cue(o, Cue::ShowMe);
    }

    /// The window was activated, not from another one of ours. The user
    /// asked for it (taskbar, Alt+Tab), unless the window before it closed
    /// and the system gave the activation to the next one.
    pub(in crate::ui) fn edge_activated(&self, o: Owner) {
        let handed_on = self.edge.other.get().is_some_and(|(w, left)| {
            left.is_none_or(|t| t.elapsed() < HANDED_ON) && !front::is_there(w)
        });
        self.edge_cue(o, if handed_on { Cue::Look } else { Cue::ShowMe });
    }

    /// Ends a slide or brings the window back at once: something is about to
    /// happen at the place where it is shown.
    pub(in crate::ui) fn edge_now(&self, o: Owner) {
        if self.edge.owner.get() == Some(o) && self.edge.hide.borrow().away() {
            if let Some(w) = self.owner_win(o) {
                self.edge_step(&w, Event::Now, &self.edge_facts(o, &w));
            }
        }
    }

    /// The other application's window that came to the front, or ours.
    pub(super) fn edge_front(&self, r: &Report) {
        let who = match r.front {
            Front::Other => InFront::Other(r.window.map(WinId::raw)),
            Front::Own(_) => InFront::Ours,
            Front::Shell => InFront::Shell,
        };
        let other = match (r.front, self.edge.other.get()) {
            (Front::Other, _) => r.window.map(|w| (w, None)),
            (_, Some((w, None))) => Some((w, Some(Instant::now()))),
            (_, before) => before,
        };
        self.edge.other.set(other);
        if let Some(o) = self.edge.owner.get() {
            let (held, clicked) = (r.held, r.clicked);
            self.edge_cue(o, Cue::Front { who, held, clicked });
        }
    }

    /// The window is at an edge, hidden or not.
    pub(super) fn edge_docked(&self, o: Owner) -> bool {
        self.edge_shown(o).is_some()
    }

    /// Where a window at an edge is shown (also while it is hidden).
    pub(super) fn edge_shown(&self, o: Owner) -> Option<PxRect> {
        if self.edge.owner.get() != Some(o) {
            return None;
        }
        self.edge.hide.borrow().shown()
    }

    /// Where the strip opens in place of a main window at an edge.
    pub(super) fn edge_in_place(&self, size: (f32, f32), scale: f32) -> Option<(i32, i32)> {
        if self.edge.owner.get() != Some(Owner::Main) {
            return None;
        }
        let d = self.edge.hide.borrow().dock()?;
        let px = |v: f32| (v * scale).round() as i32;
        Some(edge::in_place_of(&d, (px(size.0), px(size.1))))
    }

    /// Only a strip of the window is on the screen.
    pub(super) fn edge_hidden(&self) -> bool {
        self.edge.owner.get().is_some() && self.edge.hide.borrow().hidden()
    }

    /// The part of [`Shared::window_place`] that is the edge's.
    pub(super) fn edge_place(&self, o: Owner, e: PlaceEvent) -> bool {
        let c = match e {
            PlaceEvent::PointerOn => Cue::On,
            PlaceEvent::PointerOff => Cue::Off,
            PlaceEvent::Released => Cue::Look,
            PlaceEvent::Moved { by_user } => Cue::Moved { by_user },
            PlaceEvent::Screens => Cue::Screens,
            PlaceEvent::Minimize => {
                // The taskbar button of the active window minimises it. Of
                // one that nobody can see, it is meant to bring it.
                let show = self.edge.owner.get() == Some(o)
                    && self.edge_hidden()
                    && front::pointer_on_taskbar();
                if show {
                    self.edge_cue(o, Cue::ShowMe);
                }
                return show;
            }
            PlaceEvent::Minimized => return false,
        };
        // (On Windows each step of a slide says so too.)
        let own = c == Cue::Moved { by_user: false }
            && self.edge.owner.get() == Some(o)
            && (self.owner_win(o).and_then(|w| w.put_rect()))
                .is_some_and(|r| self.edge.hide.borrow().is_at(r));
        if !own {
            self.edge_cue(o, c);
        }
        false
    }

    /// A window's [`Handler::timer`](wp_ui::window::Handler::timer). True if
    /// the timer is one of these.
    pub(in crate::ui) fn edge_timer(&self, o: Owner, ui: &mut Ui, id: usize) -> bool {
        let c = match id {
            TIMER_WAIT => Cue::Waited,
            TIMER_CHECK => Cue::Check,
            TIMER_FRAME => Cue::Frame,
            _ => return false,
        };
        if c != Cue::Frame {
            ui.kill_timer(id); // once
        }
        self.edge_cue(o, c);
        true
    }

    fn edge_run(&self) {
        let Some(o) = self.edge.owner.get() else {
            return;
        };
        let Some(w) = self.owner_win(o) else { return };
        // Busy: the user is dragging it (Windows). What waits here is done
        // when they let go, which is a cue again.
        if w.on_ui(|_| ()).is_none() {
            return;
        }
        // Whether it is at an edge, and whether its top is the screen's.
        let place = || {
            let d = self.edge.hide.borrow().dock();
            (d.is_some(), d.is_some_and(|d| d.at_top()))
        };
        let was = place();
        for c in self.edge.cues.take() {
            // (Asked each time: a step changes them.)
            let f = Facts {
                held: c == Cue::Waited && front::button_held(),
                ..self.edge_facts(o, &w)
            };
            let (all, scale) = match c {
                Cue::Moved { .. } | Cue::Screens => (window::monitors(), w.scale()),
                _ => (Vec::new(), 1.0),
            };
            let scene = Scene { all: &all, scale };
            let e = match c {
                Cue::On => Event::On,
                Cue::Off => Event::Off,
                Cue::ShowMe => Event::ShowMe,
                Cue::Look => Event::Look,
                Cue::Front { who, held, clicked } => Event::Front { who, held, clicked },
                Cue::Waited => Event::Waited,
                Cue::Frame => Event::Frame,
                Cue::Moved { .. } | Cue::Screens | Cue::Check => {
                    // Minimised or in the tray it is nowhere, but where it
                    // comes back has to be right by then.
                    let rect = if f.up {
                        w.put_rect()
                    } else {
                        self.edge_shown(o).filter(|_| c == Cue::Screens)
                    };
                    let Some(rect) = rect else {
                        continue;
                    };
                    match c {
                        Cue::Moved { by_user } => Event::Placed {
                            rect,
                            by_user,
                            scene,
                        },
                        Cue::Screens => Event::Screens {
                            size: (rect.width(), rect.height()),
                            scene,
                        },
                        _ => Event::Checked(rect),
                    }
                }
            };
            self.edge_step(&w, e, &f);
            if self.edge.owner.get() != Some(o) {
                return; // given up
            }
        }
        let now = place();
        if now.1 != was.1 {
            w.on_ui(|ui| ui.set_flush_top(now.1));
        }
        if now.0 != was.0 {
            // On top at the edge, as the pin says elsewhere.
            self.sync_on_top();
            if !was.0 && self.yields_to(w.id()).is_none() {
                front::raise(w.id());
            }
        }
    }

    fn edge_facts(&self, o: Owner, w: &Window) -> Facts {
        let id = w.id();
        let held = match o {
            Owner::Main => w.with::<MainWin, _>(|h, ui| ui.is_captured() || h.is_typing(ui)),
            Owner::Mini => w.on_ui(|ui| ui.is_captured()),
        };
        Facts {
            now: self.edge.since.elapsed().as_millis() as u64,
            over: front::own_window_at_pointer() == Some(id),
            busy: held.unwrap_or(false)
                || self.busy.get()
                || self.popup_open().is_some()
                || !front::is_enabled(id)
                || front::is_moving(),
            unsure: front::in_menu(),
            up: w.visible() && !w.is_minimized(),
            covered: self.yields_to(id).is_some(),
            still: self.snap.borrow().settings.less_motion,
            held: false,
        }
    }

    fn edge_step(&self, w: &Window, e: Event, f: &Facts) {
        let (acts, dock, clicks) = {
            let mut m = self.edge.hide.borrow_mut();
            (m.step(e, f), m.dock(), m.wants_clicks())
        };
        self.watch.clicks(clicks);
        for a in acts {
            match a {
                Act::Move(to) => match dock.map(|d| d.shown) {
                    Some(s) => w.put((s.left, s.top), (to.0 - s.left, to.1 - s.top)),
                    None => w.put(to, (0, 0)),
                },
                Act::Wait(Some(ms)) => w.set_timer(TIMER_WAIT, ms),
                Act::Wait(None) => w.kill_timer(TIMER_WAIT),
                Act::Frames(true) => {
                    if !f.covered {
                        front::raise(w.id());
                    }
                    w.set_exact_timer(TIMER_FRAME, edge::FRAME_MS);
                }
                Act::Frames(false) => w.kill_timer(TIMER_FRAME),
                Act::Check(ms) => w.set_timer(TIMER_CHECK, ms),
                Act::Conceal(on) => {
                    if w.on_ui(|ui| ui.set_concealed(on)).is_none() {
                        // In a handler of the window: right after it.
                        let w = w.clone();
                        window::defer(move || {
                            w.on_ui(|ui| ui.set_concealed(on));
                        });
                    }
                    if !on {
                        // The clock and the seek bar stood still.
                        self.stale.set(true);
                        self.post();
                    }
                }
                Act::Refused => {
                    edge::refused();
                    self.edge_stop();
                    self.sync_on_top();
                }
            }
        }
    }
}
