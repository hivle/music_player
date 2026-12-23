use wp_ui::window::Bars;

use super::*;

fn rc(left: i32, top: i32, right: i32, bottom: i32) -> PxRect {
    PxRect {
        left,
        top,
        right,
        bottom,
    }
}

/// A window of this size at this corner.
fn win(x: i32, y: i32, w: i32, h: i32) -> PxRect {
    rc(x, y, x + w, y + h)
}

fn monitor(rect: PxRect) -> Monitor {
    Monitor {
        rect,
        work: rect,
        desk: rect,
        bars: Bars::default(),
    }
}

/// One Full HD monitor with a taskbar of 40 at the bottom.
fn single() -> [Monitor; 1] {
    [Monitor {
        work: rc(0, 0, 1920, 1040),
        ..monitor(rc(0, 0, 1920, 1080))
    }]
}

// ---- where a window hides ----

fn side(r: PxRect, all: &[Monitor]) -> Option<Side> {
    dock(r, None, all, 1.0).map(|d| d.side)
}

#[test]
fn a_window_at_or_over_an_edge_docks_flush() {
    let m = single();
    // Pushed over the top by its title bar.
    let d = dock(win(500, -20, 340, 640), None, &m, 1.0).expect("top");
    assert_eq!((d.side, d.shown), (Side::Top, win(500, 0, 340, 640)));
    assert_eq!(d.hidden, (500, 4 - 640), "4 px stay");
    // A few pixels short of the left edge.
    let d = dock(win(8, 200, 340, 640), None, &m, 1.0).expect("left");
    assert_eq!((d.side, d.shown), (Side::Left, win(0, 200, 340, 640)));
    assert_eq!(d.hidden, (4 - 340, 200));
    let d = dock(win(1700, 200, 340, 640), None, &m, 1.0).expect("right");
    assert_eq!((d.side, d.shown), (Side::Right, win(1580, 200, 340, 640)));
    assert_eq!(d.hidden, (1916, 200));
    // Not near, and never at the bottom.
    assert_eq!(side(win(9, 9, 340, 640), &m), None);
    assert_eq!(side(win(500, 440, 340, 640), &m), None);
    assert_eq!(side(win(500, 700, 340, 640), &m), None);
}

#[test]
fn in_a_corner_the_edge_it_was_pushed_over_counts() {
    let m = single();
    assert_eq!(side(win(-100, -10, 340, 640), &m), Some(Side::Left));
    assert_eq!(side(win(-10, -100, 340, 640), &m), Some(Side::Top));
    assert_eq!(side(win(1590, -5, 340, 640), &m), Some(Side::Right));
    let corner = win(0, 0, 340, 640);
    assert_eq!(side(corner, &m), Some(Side::Top));
    // Where it hides already.
    let d = dock(corner, Some(Side::Left), &m, 1.0).expect("left");
    assert_eq!(d.side, Side::Left);
    // Docked at the side it does not stick out at the top.
    let d = dock(win(-100, -10, 340, 640), None, &m, 1.0).expect("left");
    assert_eq!(d.shown, win(0, 0, 340, 640));
    assert!(d.at_top());
    let d = dock(win(-100, 9, 340, 640), None, &m, 1.0).expect("left");
    assert!(!d.at_top());
}

#[test]
fn a_window_dragged_low_keeps_a_part_to_point_at() {
    let m = single();
    let d = dock(win(-50, 900, 340, 640), None, &m, 1.0).expect("left");
    assert_eq!(d.shown.top, 900, "as the user left it");
    let d = dock(win(-50, 1075, 340, 640), None, &m, 1.0).expect("left");
    assert_eq!(d.shown.top, 1080 - 48);
}

#[test]
fn no_edge_with_a_bar_even_one_that_hides() {
    let all = |work, bars| {
        [Monitor {
            work,
            bars,
            ..monitor(rc(0, 0, 1920, 1080))
        }]
    };
    let whole = rc(0, 0, 1920, 1080);
    let (top, left, right) = (
        win(500, -20, 340, 64),
        win(-20, 200, 340, 64),
        win(1600, 200, 340, 64),
    );
    let m = all(rc(0, 24, 1920, 1080), Bars::default());
    assert_eq!(side(top, &m), None);
    assert_eq!(side(left, &m), Some(Side::Left));
    // In the corner, the free edge of the two.
    assert_eq!(side(win(0, -40, 340, 64), &m), Some(Side::Left));
    // At the side it goes no higher than the bar.
    let d = dock(win(-20, 3, 340, 64), None, &m, 1.0).expect("left");
    assert_eq!(d.shown.top, 24);
    let m = all(rc(60, 0, 1920, 1080), Bars::default());
    assert_eq!(side(left, &m), None);
    assert_eq!(side(right, &m), Some(Side::Right));
    let m = all(rc(0, 0, 1860, 1080), Bars::default());
    assert_eq!(side(right, &m), None);
    let bar = |top, left, right| all(whole, Bars { top, left, right });
    assert_eq!(side(top, &bar(true, false, false)), None);
    assert_eq!(side(left, &bar(false, true, false)), None);
    assert_eq!(side(right, &bar(false, false, true)), None);
    assert_eq!(side(right, &bar(true, true, false)), Some(Side::Right));
}

#[test]
fn an_edge_shared_with_another_monitor_is_none() {
    // The second one to the left of the primary one: negative coordinates.
    let m = [
        monitor(rc(0, 0, 1920, 1080)),
        monitor(rc(-1280, 0, 0, 1024)),
    ];
    assert_eq!(side(win(3, 200, 340, 640), &m), None, "shared");
    assert_eq!(side(win(-343, 200, 340, 640), &m), None, "its other side");
    let d = dock(win(-1290, 200, 340, 640), None, &m, 1.0).expect("outer left");
    assert_eq!((d.side, d.shown.left), (Side::Left, -1280));
    assert_eq!(d.hidden, (-1280 - 336, 200));
    assert_eq!(side(win(1590, 200, 340, 640), &m), Some(Side::Right));
    let d = dock(win(-800, -5, 340, 640), None, &m, 1.0).expect("top");
    assert_eq!((d.side, d.shown), (Side::Top, win(-800, 0, 340, 640)));
    // One above the other.
    let m = [
        monitor(rc(0, 0, 1920, 1080)),
        monitor(rc(200, -900, 1640, 0)),
    ];
    assert_eq!(side(win(500, -5, 340, 640), &m), None);
    assert_eq!(side(win(500, -905, 340, 640), &m), Some(Side::Top));
}

#[test]
fn a_partly_shared_edge_is_free_where_nothing_is_behind_it() {
    // A tall monitor with a lower one at its left, tops not aligned.
    let m = [
        monitor(rc(0, 0, 1200, 1920)),
        monitor(rc(-1920, 840, 0, 1920)),
    ];
    assert_eq!(side(win(-5, 100, 340, 640), &m), Some(Side::Left));
    assert_eq!(side(win(-5, 400, 340, 640), &m), None, "half of it is not");
    assert_eq!(side(win(-5, 1000, 340, 640), &m), None);
    // Mirrored monitors are one.
    let m = [monitor(rc(0, 0, 1920, 1080)); 2];
    assert_eq!(side(win(-5, 100, 340, 640), &m), Some(Side::Left));
}

#[test]
fn sizes_follow_the_scale() {
    let m = [
        monitor(rc(0, 0, 3840, 2160)),
        monitor(rc(3840, 0, 5760, 1080)),
    ];
    // 200 %: 340 × 640 DIPs are 680 × 1280.
    let d = dock(win(14, 100, 680, 1280), None, &m, 2.0).expect("within 16");
    assert_eq!(d.hidden, (8 - 680, 100), "4 DIPs stay");
    let d = dock(win(-3, 100, 425, 800), None, &m, 1.25).expect("125 %");
    assert_eq!(d.hidden.0, 5 - 425);
    // At 50 % (no such thing) still 3 pixels.
    let d = dock(win(-3, 100, 170, 320), None, &m, 0.5).expect("small");
    assert_eq!(d.hidden.0, 3 - 170);
}

#[test]
fn macs_with_two_kinds_of_screens_have_gaps_between_the_pixels() {
    // A Retina screen (1440 × 900 points) and a plain one at its left: in
    // pixels 1920 are missing between them.
    let m = [
        Monitor {
            desk: rc(0, 0, 1440, 900),
            ..monitor(rc(0, 0, 2880, 1800))
        },
        Monitor {
            desk: rc(-1920, 0, 0, 1080),
            ..monitor(rc(-3840, 0, -1920, 1080))
        },
    ];
    assert_eq!(dock(win(4, 200, 680, 1280), None, &m, 2.0), None);
    assert_eq!(dock(win(-2262, 200, 340, 640), None, &m, 1.0), None);
    let d = dock(win(-3845, 200, 340, 640), None, &m, 1.0).expect("outer");
    assert_eq!(d.side, Side::Left);
    let d = dock(win(2300, 200, 680, 1280), None, &m, 2.0).expect("outer");
    assert_eq!(d.side, Side::Right);
}

#[test]
fn a_window_as_large_as_the_screen_is_not_put_away() {
    let m = single();
    assert_eq!(side(win(0, 0, 1920, 1040), &m), Some(Side::Top));
    assert_eq!(side(win(0, 0, 1920, 1080), &m), None);
    assert_eq!(side(win(-3000, 0, 340, 640), &m), None, "on no monitor");
    assert_eq!(side(win(0, 0, 340, 640), &[]), None);
}

#[test]
fn the_strip_opens_at_the_edge_of_the_main_window() {
    let m = single();
    let at = |r| in_place_of(&dock(r, None, &m, 1.0).expect("docked"), (360, 64));
    assert_eq!(at(win(1590, 100, 340, 640)), (1560, 100));
    assert_eq!(at(win(-5, 100, 340, 640)), (0, 100));
    assert_eq!(at(win(700, -5, 340, 640)), (700, 0));
}

// ---- when it does ----

/// A window, the machine, and a clock.
struct Rig {
    m: EdgeHide,
    f: Facts,
    all: Vec<Monitor>,
    at: PxRect,
    /// The running wait and slide.
    wait: Option<u64>,
    frames: bool,
    check: Option<u64>,
    concealed: bool,
    refused: bool,
    moves: usize,
    /// The window manager: where a window asked to go there goes.
    wm: fn((i32, i32)) -> (i32, i32),
}

impl Rig {
    fn new(kept: bool) -> Rig {
        Rig {
            m: EdgeHide::new(kept),
            f: Facts {
                up: true,
                ..Facts::default()
            },
            all: single().to_vec(),
            at: win(500, 0, 340, 640),
            wait: None,
            frames: false,
            check: None,
            concealed: false,
            refused: false,
            moves: 0,
            wm: |p| p,
        }
    }

    /// One that is docked at the top and was not asked for.
    fn docked() -> Rig {
        let mut r = Rig::new(false);
        r.place(r.at, false);
        r
    }

    fn step(&mut self, e: Event) {
        for a in self.m.step(e, &self.f) {
            match a {
                Act::Move(to) => {
                    self.moves += 1;
                    self.at = at(self.at, (self.wm)(to));
                }
                Act::Wait(ms) => self.wait = ms.map(|ms| self.f.now + u64::from(ms)),
                Act::Frames(on) => self.frames = on,
                Act::Check(ms) => self.check = Some(self.f.now + u64::from(ms)),
                Act::Conceal(on) => self.concealed = on,
                Act::Refused => self.refused = true,
            }
        }
    }

    fn place(&mut self, rect: PxRect, by_user: bool) {
        self.at = rect;
        let all = self.all.clone();
        let scene = Scene {
            all: &all,
            scale: 1.0,
        };
        self.step(Event::Placed {
            rect,
            by_user,
            scene,
        });
    }

    fn screens(&mut self, all: &[Monitor]) {
        self.all = all.to_vec();
        let scene = Scene { all, scale: 1.0 };
        let size = (self.at.width(), self.at.height());
        self.step(Event::Screens { size, scene });
    }

    /// Lets time pass, with the timers it brings.
    fn run(&mut self, ms: u64) {
        let end = self.f.now + ms;
        while self.f.now < end {
            self.f.now += 1;
            if self.wait == Some(self.f.now) {
                self.wait = None;
                self.step(Event::Waited);
            }
            if self.check == Some(self.f.now) {
                self.check = None;
                self.step(Event::Checked(self.at));
            }
            if self.frames && self.f.now.is_multiple_of(u64::from(FRAME_MS)) {
                self.step(Event::Frame);
            }
        }
    }

    fn enter(&mut self) {
        self.f.over = true;
        self.step(Event::On);
    }

    fn leave(&mut self) {
        self.f.over = false;
        self.step(Event::Off);
    }

    fn is_quiet(&self) -> bool {
        self.wait.is_none() && !self.frames && self.check.is_none()
    }

    fn is_shown(&self) -> bool {
        !self.m.away() && !self.concealed && Some(self.at) == self.m.shown()
    }

    fn is_hidden(&self) -> bool {
        self.m.hidden()
            && self.concealed
            && Some(corner(self.at)) == self.m.dock().map(|d| d.hidden)
    }

    /// Hidden, and everything quiet.
    fn hidden() -> Rig {
        let mut r = Rig::docked();
        r.run(2000);
        assert!(r.is_hidden() && r.is_quiet());
        r
    }
}

#[test]
fn it_goes_a_moment_after_the_pointer_left_and_comes_at_once() {
    let mut r = Rig::docked();
    r.enter();
    r.run(5000);
    assert!(r.is_shown() && r.is_quiet(), "no timer under the pointer");
    r.leave();
    r.run(u64::from(LEAVE_MS) - 1);
    assert!(r.is_shown());
    r.run(1);
    assert!(r.m.away());
    r.run(20);
    assert!((-80..0).contains(&r.at.top), "it starts gently");
    r.run(100);
    assert!(r.is_hidden());
    r.run(1000);
    assert!(r.is_quiet(), "nothing runs while it is hidden");

    let before = r.at.top;
    r.enter();
    assert!(r.at.top > before + 200, "no dwell, and a large first step");
    assert!(!r.concealed && r.frames);
    r.run(u64::from(SLIDE_MS));
    assert!(r.is_shown() && r.is_quiet());
    r.leave();
    r.run(600);
    assert!(r.is_hidden(), "and again");
}

#[test]
fn a_quick_way_out_and_back_changes_nothing() {
    let mut r = Rig::docked();
    r.enter();
    for _ in 0..5 {
        r.leave();
        r.run(300);
        r.enter();
    }
    assert!(r.is_shown() && r.moves == 0 && r.is_quiet());
    // Back while it slides out: it turns round where it is.
    r.leave();
    r.run(430);
    let half = r.at.top;
    assert!(half < 0 && half > r.m.dock().expect("docked").hidden.1);
    r.enter();
    assert!(r.at.top > half);
    r.run(100);
    assert!(r.is_shown());
}

#[test]
fn with_less_motion_it_jumps() {
    let mut r = Rig::docked();
    r.f.still = true;
    r.run(400);
    assert!(r.is_hidden() && r.moves == 1);
    r.enter();
    assert!(r.is_shown() && r.moves == 2 && !r.frames);
}

#[test]
fn it_stays_while_something_holds_it() {
    let mut r = Rig::docked();
    r.enter();
    r.f.busy = true; // a menu
    r.leave();
    r.run(5000);
    assert!(r.is_shown() && r.is_quiet(), "no looking again and again");
    r.f.busy = false;
    r.step(Event::Look);
    r.run(399);
    assert!(r.is_shown());
    r.run(200);
    assert!(r.is_hidden());
    // It opens while the time runs.
    r.enter();
    r.leave();
    r.run(300);
    r.f.busy = true;
    r.step(Event::Look);
    assert!(r.wait.is_none());
    r.run(500);
    assert!(r.is_shown());
    // Nobody says when the system's own menu closes.
    r.f = Facts {
        busy: false,
        unsure: true,
        ..r.f
    };
    r.step(Event::Look);
    r.run(3000);
    assert!(r.is_shown() && r.wait.is_some());
    r.f.unsure = false;
    r.run(600);
    assert!(r.is_hidden());
}

#[test]
fn over_a_native_control_the_window_is_not_left() {
    let mut r = Rig::docked();
    r.enter();
    // It says that the pointer left, but it is still over the window.
    r.step(Event::Off);
    r.run(3000);
    assert!(r.is_shown() && r.wait.is_some(), "asked again");
    r.f.over = false; // and nobody says so
    r.run(900);
    assert!(r.is_hidden());
}

#[test]
fn asked_for_it_stays_until_it_was_visited() {
    let mut r = Rig::hidden();
    r.step(Event::ShowMe);
    r.run(100);
    assert!(r.is_shown());
    r.run(10_000);
    assert!(r.is_shown() && r.is_quiet());
    r.enter();
    r.leave();
    r.run(600);
    assert!(r.is_hidden());
    // The same for a window that has just been opened.
    let mut r = Rig::new(true);
    r.place(r.at, false);
    r.run(10_000);
    assert!(r.is_shown() && r.is_quiet());
    r.enter();
    r.leave();
    r.run(600);
    assert!(r.is_hidden());
}

#[test]
fn a_visit_that_is_heard_of_late_counts() {
    // The app was busy (starting): when it hears that the pointer came, it
    // is gone already.
    let mut r = Rig::new(true);
    r.place(r.at, false);
    r.step(Event::On);
    r.step(Event::Off);
    r.run(600);
    assert!(r.is_hidden());
}

#[test]
fn another_application_ends_the_stay_but_not_the_one_before() {
    let other = |id| Event::Front {
        who: InFront::Other(Some(id)),
        held: false,
        clicked: false,
    };
    let mut r = Rig::hidden();
    r.step(other(7));
    r.step(Event::ShowMe);
    r.run(200);
    // Our window did not get the activation: still the same one in front,
    // which moved or was looked at again.
    r.step(other(7));
    r.run(2000);
    assert!(r.is_shown());
    r.step(Event::Front {
        who: InFront::Ours,
        held: false,
        clicked: false,
    });
    r.run(2000);
    assert!(r.is_shown(), "ours is active");
    r.step(other(7));
    r.run(600);
    assert!(r.is_hidden());
    r.step(Event::ShowMe);
    r.step(other(8));
    r.run(700);
    assert!(r.is_hidden(), "from one to the next");
    // Not while the pointer is on it.
    r.enter();
    r.step(other(9));
    r.run(2000);
    assert!(r.is_shown());
}

#[test]
fn a_click_elsewhere_sends_it_at_once() {
    let front = |who, held| Event::Front {
        who,
        held,
        clicked: false,
    };
    let quick = u64::from(AWAY_MS + SLIDE_MS + 2 * FRAME_MS);
    let active = || {
        let mut r = Rig::hidden();
        r.step(Event::ShowMe);
        r.step(front(InFront::Ours, false));
        r.run(200);
        r.enter();
        r.leave();
        r
    };
    for who in [InFront::Other(Some(7)), InFront::Shell] {
        let mut r = active();
        r.step(front(who, false));
        r.run(quick);
        assert!(r.is_hidden(), "{who:?}");
        // The next time only the pointer leaves: with the usual pause.
        r.enter();
        r.run(300);
        r.leave();
        r.run(u64::from(LEAVE_MS) - 1);
        assert!(r.is_shown());
        r.run(300);
        assert!(r.is_hidden());
    }
    // Clicked elsewhere while it is still coming.
    let mut r = Rig::hidden();
    r.step(front(InFront::Ours, false));
    r.step(Event::ShowMe);
    r.step(front(InFront::Shell, false));
    r.run(u64::from(SLIDE_MS) + quick);
    assert!(r.is_hidden());
    // Asked for and never visited: the click ends that too.
    let mut r = Rig::hidden();
    r.step(front(InFront::Shell, false));
    r.step(Event::ShowMe);
    r.step(front(InFront::Ours, false));
    r.run(2000);
    assert!(r.is_shown());
    r.step(front(InFront::Shell, false));
    r.run(quick);
    assert!(r.is_hidden());
}

#[test]
fn a_click_in_the_window_that_was_in_front_all_along_counts() {
    // The pointer brought it, nothing in it was clicked: the browser is in
    // front before, meanwhile and after.
    let front = |held, clicked| Event::Front {
        who: InFront::Other(Some(7)),
        held,
        clicked,
    };
    let quick = u64::from(AWAY_MS + SLIDE_MS + 2 * FRAME_MS);
    let mut r = Rig::hidden();
    r.step(front(false, false));
    assert!(!r.m.wants_clicks(), "hidden: nobody listens");
    r.enter();
    r.run(300);
    assert!(!r.m.wants_clicks(), "nor with the pointer on it");
    r.leave();
    r.run(50);
    assert!(r.m.wants_clicks());
    r.step(front(false, true));
    r.run(quick);
    assert!(r.is_hidden() && !r.m.wants_clicks());
    // Without a click: the usual pause.
    r.enter();
    r.run(300);
    r.leave();
    r.run(u64::from(LEAVE_MS) - 1);
    assert!(r.is_shown());
    r.run(300);
    assert!(r.is_hidden());
    // Held there (a file on its way here): it stays, and goes at the release.
    r.enter();
    r.run(300);
    r.leave();
    r.f.held = true;
    r.run(3000);
    assert!(r.is_shown() && r.m.wants_clicks());
    r.f.held = false;
    r.step(front(false, true));
    r.run(quick);
    assert!(r.is_hidden());
}

#[test]
fn after_a_click_it_is_fast_at_first() {
    let way = |clicked| {
        let mut r = Rig::hidden();
        r.enter();
        r.run(300);
        r.leave();
        if clicked {
            r.step(Event::Front {
                who: InFront::Shell,
                held: false,
                clicked,
            });
        }
        let from = r.at.top;
        while !r.m.away() {
            r.run(1);
        }
        r.run(u64::from(SLIDE_MS) * 3 / 10);
        from - r.at.top
    };
    assert!(way(true) > 2 * way(false));
}

#[test]
fn a_file_dragged_from_elsewhere_finds_the_window() {
    let front = |held| Event::Front {
        who: InFront::Other(Some(7)),
        held,
        clicked: false,
    };
    let mut r = Rig::hidden();
    r.step(Event::Front {
        who: InFront::Ours,
        held: false,
        clicked: false,
    });
    r.enter();
    // Pressed on a file there; the pointer is on its way with it.
    r.leave();
    r.step(front(true));
    r.run(3000);
    assert!(r.is_shown());
    r.enter();
    r.run(1000);
    r.step(front(false));
    r.run(1000);
    assert!(r.is_shown(), "dropped on it");
}

#[test]
fn never_over_a_full_screen_window() {
    let mut r = Rig::hidden();
    r.f.covered = true;
    r.enter();
    r.run(2000);
    assert!(r.is_hidden());
    // It ends while the pointer waits there.
    r.f.covered = false;
    r.step(Event::Front {
        who: InFront::Ours,
        held: false,
        clicked: false,
    });
    r.run(100);
    assert!(r.is_shown());
}

#[test]
fn dragging_it_away_undocks_it() {
    let mut r = Rig::docked();
    r.enter();
    r.place(win(500, 60, 340, 640), true);
    assert_eq!(r.m.dock(), None);
    r.leave();
    r.run(5000);
    assert!(r.is_quiet() && r.at == win(500, 60, 340, 640));
    // To another edge, not quite there.
    r.enter();
    r.place(win(1575, 100, 340, 640), true);
    assert_eq!(r.at, win(1580, 100, 340, 640), "put flush");
    r.leave();
    r.run(1000);
    assert!(r.is_hidden() && r.at.left == 1916);
    // Pressed on in mid-slide: the drag begins at the shown place.
    r.enter();
    r.step(Event::Now);
    assert!(r.is_shown() && !r.frames);
}

#[test]
fn a_popup_brings_it_back_without_a_slide() {
    let mut r = Rig::hidden();
    let moves = r.moves;
    r.step(Event::Now);
    assert!(r.is_shown() && r.moves == moves + 1 && !r.frames);
    r.f.busy = true;
    r.run(3000);
    // (The wait that ran already ends without a result.)
    assert!(r.is_shown() && r.is_quiet());
    r.f.busy = false;
    r.step(Event::Look);
    r.run(600);
    assert!(r.is_hidden());
}

#[test]
fn minimised_or_in_the_tray_nothing_runs() {
    let mut r = Rig::docked();
    r.f.up = false;
    r.step(Event::Look);
    r.run(3000);
    assert!(r.is_shown() && r.is_quiet());
    // Hidden, then minimised, then asked for: at its place when it comes.
    let mut r = Rig::hidden();
    r.f.up = false;
    assert_eq!(r.m.shown(), Some(win(500, 0, 340, 640)), "what is saved");
    r.step(Event::ShowMe);
    assert!(r.is_shown() && !r.frames);
    // The monitor behind it gets smaller meanwhile: it comes back on it.
    let mut r = Rig::new(false);
    r.place(win(1585, 100, 340, 640), true);
    r.run(1000);
    r.f.up = false;
    r.screens(&[monitor(rc(0, 0, 1280, 720))]);
    assert!(r.is_shown() && r.at == win(940, 100, 340, 640) && r.is_quiet());
    // Minimised in the middle of a slide.
    let mut r = Rig::docked();
    r.run(420);
    assert!(r.frames);
    r.f.up = false;
    r.run(20);
    assert!(r.is_hidden() && !r.frames);
}

#[test]
fn a_window_manager_that_keeps_windows_on_the_screen_wins() {
    let mut r = Rig::docked();
    r.wm = |(x, y)| (x.max(0), y.max(0));
    r.run(550);
    assert!(!r.refused, "it gets a moment");
    r.run(1000);
    assert!(r.refused && r.is_quiet() && r.m.dock().is_none());
    assert_eq!(r.at, win(500, 0, 340, 640));
    let moves = r.moves;
    r.place(win(500, 0, 340, 640), false);
    r.enter();
    r.leave();
    r.run(5000);
    assert_eq!(r.moves, moves, "no second try");
    // One that is slow, and one that leaves a little more to see, are fine.
    let mut r = Rig::docked();
    r.wm = |(x, y)| (x, y.max(-628));
    r.run(5000);
    assert!(!r.refused && r.m.hidden() && r.at.top == -628);
    let back = r.at;
    r.place(back, false);
    assert!(r.m.hidden(), "its own idea of the place is no news");
}

#[test]
fn something_that_keeps_pulling_it_back_wins_too() {
    let mut r = Rig::docked();
    for i in 0..3 {
        assert!(!r.refused, "{i}");
        r.run(1500);
        r.place(win(500, 0, 340, 640), false);
    }
    assert!(r.refused && r.is_quiet());
    r.run(5000);
    assert_eq!(r.at, win(500, 0, 340, 640));
}

#[test]
fn something_that_moves_it_now_and_then_does_not_end_it() {
    // (Monitors that come and go, for weeks.)
    let mut r = Rig::docked();
    for _ in 0..10 {
        r.run(60_000);
        assert!(r.is_hidden());
        r.place(win(500, 0, 340, 640), false);
        assert!(!r.refused && r.is_shown());
    }
}

#[test]
fn a_few_pixels_off_are_put_right_only_once() {
    // A window manager with a gap of its own.
    let mut r = Rig::new(true);
    r.wm = |(x, _)| (x, 5);
    r.place(win(500, 5, 340, 640), false);
    assert_eq!(r.moves, 1);
    for _ in 0..10 {
        r.place(win(500, 5, 340, 640), false);
    }
    assert_eq!(r.moves, 1);
}

#[test]
fn a_change_of_monitors_brings_it_back() {
    // The right edge moves in.
    let mut r = Rig::new(false);
    r.place(win(1585, 100, 340, 640), true);
    r.run(1000);
    assert!(r.is_hidden());
    r.screens(&[monitor(rc(0, 0, 1280, 720))]);
    assert!(r.is_shown() && r.at == win(940, 100, 340, 640));
    r.run(600);
    assert!(
        r.is_hidden() && r.at.left == 1276,
        "and goes by the usual rule"
    );

    // A taskbar comes to its edge: it stays beside it, undocked.
    let mut r = Rig::hidden();
    let bar = Monitor {
        work: rc(0, 40, 1920, 1080),
        ..monitor(rc(0, 0, 1920, 1080))
    };
    r.screens(&[bar]);
    assert_eq!((r.m.dock(), r.at), (None, win(500, 40, 340, 640)));
    assert!(!r.concealed);
    r.run(3000);
    assert!(r.is_quiet());

    // Its monitor is gone: to the nearest place on the one that is left.
    let two = [
        monitor(rc(0, 0, 1920, 1080)),
        monitor(rc(-1280, 0, 0, 1024)),
    ];
    let mut r = Rig::new(false);
    r.all = two.to_vec();
    r.place(win(-1290, 200, 340, 640), true);
    r.run(1000);
    assert!(r.is_hidden() && r.at.left == -1280 - 336);
    r.screens(&two[..1]);
    assert!(r.is_shown() && r.at == win(0, 200, 340, 640));

    // The other way: a monitor is put behind the edge it hides at.
    let mut r = Rig::new(false);
    r.place(win(-5, 200, 340, 640), true);
    r.run(1000);
    r.screens(&two);
    assert_eq!((r.m.dock(), r.at), (None, win(0, 200, 340, 640)));
}

#[test]
fn news_that_change_nothing_leave_it_hidden() {
    let mut r = Rig::hidden();
    let moves = r.moves;
    let all = r.all.clone();
    r.screens(&all);
    // The taskbar at the bottom grew.
    r.screens(&[Monitor {
        work: rc(0, 0, 1920, 1000),
        ..all[0]
    }]);
    assert!(r.is_hidden() && r.is_quiet() && r.moves == moves);
}

#[test]
fn a_new_scale_changes_its_size_and_place() {
    let mut r = Rig::new(false);
    r.place(win(1585, 100, 340, 640), true);
    r.run(1000);
    assert!(r.is_hidden());
    let all = r.all.clone();
    let scene = Scene {
        all: &all,
        scale: 1.5,
    };
    r.at = win(1916, 100, 510, 960);
    r.step(Event::Screens {
        size: (510, 960),
        scene,
    });
    assert_eq!(r.at, win(1410, 100, 510, 960));
    r.run(600);
    assert_eq!(r.at.left, 1920 - 6);
}

#[test]
fn the_monitors_may_change_while_it_is_not_on_the_screen() {
    // Docked at the right edge, minimised (or in the tray), and the edge
    // moves in: it does not come back where there is nothing any more.
    let mut r = Rig::new(false);
    r.place(win(1585, 100, 340, 640), true);
    r.run(1000);
    assert!(r.is_hidden());
    r.f.up = false;
    r.screens(&[monitor(rc(0, 0, 1280, 720))]);
    assert_eq!(r.at, win(940, 100, 340, 640));
    r.run(3000);
    assert!(r.is_quiet());
    r.f.up = true;
    r.step(Event::ShowMe);
    assert!(r.is_shown() && r.at.left == 940);
}

#[test]
fn the_window_may_move_before_the_change_of_monitors_is_told() {
    let small = [monitor(rc(0, 0, 1280, 720))];
    let mut r = Rig::new(false);
    r.place(win(1585, 100, 340, 640), true);
    r.run(1000);
    // The system pulled it back somehow.
    r.all = small.to_vec();
    r.place(win(1000, 60, 340, 640), false);
    assert!(r.is_shown() && r.at == win(940, 100, 340, 640));
    let moves = r.moves;
    r.screens(&small);
    assert_eq!(r.moves, moves);
    // For a moment there may be none at all.
    r.screens(&[]);
    r.all = Vec::new();
    r.place(r.at, false);
    assert!(r.is_shown() && r.moves == moves);
}

#[test]
fn being_pulled_back_now_and_then_is_no_fight() {
    // Games that change the resolution, each time while it is hidden.
    let mut r = Rig::hidden();
    let (big, small) = (r.all.clone(), [monitor(rc(0, 0, 1280, 720))]);
    for _ in 0..5 {
        for all in [&small[..], &big[..]] {
            r.place(win(500, 0, 340, 640), false);
            r.screens(all);
            r.run(1500);
            assert!(!r.refused && r.is_hidden());
        }
    }
    // Something else, but the user had it in between.
    for _ in 0..5 {
        r.place(win(500, 0, 340, 640), false);
        r.run(1500);
        r.enter();
        r.run(300);
        r.leave();
        r.run(1500);
        assert!(!r.refused && r.is_hidden());
    }
}

#[test]
fn a_window_out_of_reach_is_brought_back_once() {
    let m = single();
    // It comes back after the monitor it was on is gone, or got smaller.
    for lost in [
        win(2500, 100, 340, 640),
        win(1890, 100, 340, 640),
        win(500, -300, 340, 640),
        win(500, 1075, 340, 64),
    ] {
        let mut r = Rig::new(true);
        r.place(lost, false);
        let all = |r: PxRect| r.left >= 0 && r.top >= 0 && r.right <= 1920 && r.bottom <= 1040;
        assert!(all(r.at), "{lost:?} -> {:?}", r.at);
        // Not again and again.
        r.wm = |_| (2500, 100);
        r.place(lost, false);
        let moves = r.moves;
        for _ in 0..5 {
            r.place(lost, false);
        }
        assert_eq!(r.moves, moves, "{lost:?}");
    }
    // Where the user puts it is their business.
    let mut r = Rig::new(true);
    r.place(win(500, 1060, 340, 640), true);
    assert_eq!(r.moves, 0);
    assert_eq!(lost(win(1800, 500, 340, 640), &m, 1.0), None);
    assert_eq!(lost(win(-200, 500, 340, 640), &m, 1.0), None);
}

#[test]
fn a_window_that_opened_under_the_pointer_is_left_even_unsaid() {
    // The strip opens where the main window was, under the pointer: the
    // system says so before the pointer is found on it, and then never says
    // that it left.
    let mut r = Rig::new(true);
    r.place(win(500, 0, 360, 64), false);
    r.step(Event::On);
    r.f.over = true;
    r.run(3000);
    assert!(r.is_shown());
    r.f.over = false;
    r.run(1500);
    assert!(r.is_hidden() && r.is_quiet());
}
