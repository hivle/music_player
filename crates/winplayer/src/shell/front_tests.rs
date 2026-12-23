use super::*;

const WS_POPUP: u32 = 0x8000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
const PLAIN: u32 = WS_VISIBLE | WS_OVERLAPPEDWINDOW;
/// `QUNS_ACCEPTS_NOTIFICATIONS`.
const QUNS_NORMAL: i32 = 5;

fn rc(left: i32, top: i32, right: i32, bottom: i32) -> PxRect {
    PxRect {
        left,
        top,
        right,
        bottom,
    }
}

const FIRST: PxRect = PxRect {
    left: 0,
    top: 0,
    right: 1920,
    bottom: 1080,
};

/// A window of another application on the first monitor.
fn win(rect: PxRect, style: u32) -> Facts<'static> {
    Facts {
        ours: false,
        class: Some("InventedGame"),
        rect: Some(rect),
        monitor: Some(FIRST),
        style: Some(style),
        quns: Some(QUNS_NORMAL),
    }
}

#[test]
fn ordinary_windows_do_not_cover_the_screen() {
    assert_eq!(classify(&win(rc(100, 100, 900, 700), PLAIN)), Cover::None);
    // A borderless window a pixel short, or beside the taskbar.
    let popup = WS_POPUP | WS_VISIBLE;
    assert_eq!(classify(&win(rc(0, 0, 1920, 1079), popup)), Cover::None);
    assert_eq!(classify(&win(rc(1, 0, 1920, 1080), popup)), Cover::None);
    assert_eq!(classify(&win(rc(0, 0, 1920, 1040), popup)), Cover::None);
}

#[test]
fn a_maximised_window_is_ordinary_even_with_the_taskbar_hidden() {
    let max = PLAIN | WS_MAXIMIZE;
    // The taskbar on screen: the work area plus the frame.
    assert_eq!(classify(&win(rc(-8, -8, 1928, 1048), max)), Cover::None);
    // Auto-hide: it covers the monitor, frame outside.
    assert_eq!(classify(&win(rc(-8, -8, 1928, 1088), max)), Cover::None);
    assert_eq!(classify(&win(FIRST, max)), Cover::None);
    // A maximised window that draws its own title bar keeps the frame.
    let own = WS_VISIBLE | WS_POPUP | WS_THICKFRAME | WS_MAXIMIZE;
    assert_eq!(classify(&win(FIRST, own)), Cover::None);
    // WS_BORDER or WS_DLGFRAME alone is not a caption.
    let border = WS_VISIBLE | WS_POPUP | 0x0080_0000 | WS_MAXIMIZE;
    assert_eq!(classify(&win(FIRST, border)), Cover::Borderless);
}

#[test]
fn borderless_games_and_browser_video_cover_the_screen() {
    let popup = WS_POPUP | WS_VISIBLE;
    assert_eq!(classify(&win(FIRST, popup)), Cover::Borderless);
    // A little larger than the monitor.
    assert_eq!(
        classify(&win(rc(-1, -1, 1921, 1081), popup)),
        Cover::Borderless
    );
    // A browser after F11 / full-screen video: caption and frame gone, the
    // maximised state may stay.
    let browser = Facts {
        class: Some("Chrome_WidgetWin_1"),
        ..win(FIRST, WS_VISIBLE | 0x000B_0000)
    };
    assert_eq!(classify(&browser), Cover::Borderless);
    let kept = Facts {
        style: Some(WS_VISIBLE | WS_POPUP | WS_MAXIMIZE),
        ..browser
    };
    assert_eq!(classify(&kept), Cover::Borderless);
    // A game that keeps its caption and pushes it off the screen.
    assert_eq!(
        classify(&win(rc(-8, -31, 1928, 1088), PLAIN)),
        Cover::Borderless
    );
    // The system calls it busy, or was not asked: the same.
    for quns in [None, Some(QUNS_BUSY), Some(4), Some(7)] {
        let f = Facts {
            quns,
            ..win(FIRST, popup)
        };
        assert_eq!(classify(&f), Cover::Borderless);
    }
}

#[test]
fn the_monitor_the_window_is_on_counts() {
    let popup = WS_POPUP | WS_VISIBLE;
    // A second monitor to the left, taller and at negative coordinates.
    let second = rc(-1440, -480, 0, 2080);
    let f = Facts {
        monitor: Some(second),
        ..win(second, popup)
    };
    assert_eq!(classify(&f), Cover::Borderless);
    // As large as the first monitor, but on the second.
    let f = Facts {
        monitor: Some(second),
        ..win(rc(-1440, 0, 480, 1080), popup)
    };
    assert_eq!(classify(&f), Cover::None);
    // Across both monitors.
    assert_eq!(
        classify(&win(rc(-1440, -480, 1920, 2080), popup)),
        Cover::Borderless
    );
    // No sizes at all is not a monitor.
    let f = Facts {
        monitor: Some(PxRect::default()),
        ..win(rc(0, 0, 0, 0), popup)
    };
    assert_eq!(classify(&f), Cover::None);
}

#[test]
fn exclusive_mode_is_what_the_system_says() {
    for (rect, style) in [
        (Some(FIRST), Some(WS_POPUP | WS_VISIBLE)),
        // The desktop's size is changing: the rectangles lag behind.
        (Some(rc(0, 0, 1280, 720)), Some(WS_POPUP | WS_VISIBLE)),
        (Some(FIRST), Some(PLAIN | WS_MAXIMIZE)),
        (None, None),
    ] {
        let f = Facts {
            rect,
            style,
            quns: Some(QUNS_RUNNING_D3D_FULL_SCREEN),
            ..win(FIRST, 0)
        };
        assert_eq!(classify(&f), Cover::Exclusive);
    }
}

#[test]
fn the_shell_and_our_own_windows_never_count() {
    let popup = WS_POPUP | WS_VISIBLE;
    for class in [
        "Progman",
        "WorkerW",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "Windows.UI.Core.CoreWindow",
        "XamlExplorerHostIslandWindow",
    ] {
        for quns in [QUNS_NORMAL, QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN] {
            let f = Facts {
                class: Some(class),
                quns: Some(quns),
                ..win(FIRST, popup)
            };
            assert_eq!(classify(&f), Cover::None, "{class}");
        }
    }
    let f = Facts {
        ours: true,
        quns: Some(QUNS_RUNNING_D3D_FULL_SCREEN),
        ..win(FIRST, popup)
    };
    assert_eq!(classify(&f), Cover::None);
    assert!(is_taskbar_class("Shell_TrayWnd") && !is_taskbar_class("Progman"));
    assert!(
        !is_shell_class("CabinetWClass"),
        "an Explorer window is an application"
    );
}

#[test]
fn windows_that_cannot_be_read_are_taken_for_games() {
    // An elevated game: only its place is known.
    let f = Facts {
        class: None,
        style: None,
        quns: None,
        ..win(FIRST, 0)
    };
    assert_eq!(classify(&f), Cover::Borderless);
    let f = Facts {
        rect: Some(rc(50, 50, 800, 600)),
        ..f
    };
    assert_eq!(classify(&f), Cover::None);
    // Not even that: only if the system says something is full screen.
    for (rect, monitor) in [(None, Some(FIRST)), (Some(FIRST), None), (None, None)] {
        let f = |quns| Facts {
            rect,
            monitor,
            quns,
            ..Facts::default()
        };
        assert_eq!(classify(&f(Some(QUNS_BUSY))), Cover::Borderless);
        assert_eq!(classify(&f(Some(QUNS_NORMAL))), Cover::None);
        assert_eq!(classify(&f(None)), Cover::None);
    }
}

#[test]
fn who_yields_to_what() {
    for same in [false, true] {
        for over in [false, true] {
            assert!(!must_yield(Cover::None, same, over));
            assert!(must_yield(Cover::Exclusive, same, over));
        }
    }
    assert!(must_yield(Cover::Borderless, true, false));
    assert!(!must_yield(Cover::Borderless, true, true), "the option");
    assert!(
        !must_yield(Cover::Borderless, false, false),
        "other monitor"
    );
}

#[test]
fn a_game_across_two_monitors_is_on_both() {
    let second = rc(1920, 0, 3840, 1080);
    let both = Some(rc(0, 0, 3840, 1080));
    // The system says it is on the first; our window is on the second.
    assert!(shares_monitor(false, Some(second), both));
    assert!(!shares_monitor(false, Some(second), Some(FIRST)));
    assert!(!shares_monitor(
        false,
        Some(second),
        Some(rc(-8, -8, 1928, 1088))
    ));
    assert!(shares_monitor(true, None, None));
    assert!(!shares_monitor(false, None, both));
}

#[test]
fn what_is_watched_follows_the_settings() {
    assert_eq!(
        Want::of(false, false, false),
        Want::default(),
        "costs nothing"
    );
    let cover_only = Want {
        front: false,
        cover: true,
    };
    assert_eq!(Want::of(true, false, false), cover_only);
    // Also with the main window not pinned: the strip that comes by itself
    // must not come over a game.
    assert!(Want::of(false, true, false).cover && Want::of(false, true, false).front);
}

// ---- mini mode when I click away ----

fn main_id() -> WinId {
    WinId::from_raw(10)
}

const PROMPT: u64 = 11;

fn main_state() -> MainState {
    MainState {
        id: main_id(),
        on_screen: true,
        enabled: true,
        moving: false,
        docked: false,
    }
}

fn rep(front: Front) -> Report {
    Report {
        front,
        window: None,
        from_taskbar: false,
        held: false,
        dropped_on: None,
        cover: Cover::None,
    }
}

fn own(id: u64) -> Report {
    rep(Front::Own(WinId::from_raw(id)))
}

fn armed() -> AutoMini {
    let mut a = AutoMini::default();
    assert!(!a.report(&own(10), main_state()));
    a
}

#[test]
fn clicking_another_application_switches_once() {
    let mut a = armed();
    assert!(a.report(&rep(Front::Other), main_state()));
    // Restored from the strip, but not active yet, or late events: stays.
    assert!(!a.report(&rep(Front::Other), main_state()));
    assert!(!a.report(&rep(Front::Shell), main_state()));
    assert!(!a.report(&rep(Front::Other), main_state()));
    // Active again: the next click away counts.
    assert!(!a.report(&own(10), main_state()));
    assert!(a.report(&rep(Front::Other), main_state()));
    // Never active (started behind another window).
    let mut b = AutoMini::default();
    assert!(!b.report(&rep(Front::Other), main_state()));
}

#[test]
fn our_own_windows_and_the_shell_do_not_switch() {
    let mut a = armed();
    for _ in 0..3 {
        assert!(!a.report(&own(PROMPT), main_state()));
        assert!(!a.report(&rep(Front::Shell), main_state()));
    }
    // From the prompt, or by way of the task switcher, to another window.
    assert!(a.report(&rep(Front::Other), main_state()));
}

#[test]
fn minimised_hidden_and_mini_do_not_switch() {
    let mut a = armed();
    let away = MainState {
        on_screen: false,
        ..main_state()
    };
    // Our taskbar button: the taskbar, then minimised, then what is behind.
    assert!(!a.report(&rep(Front::Shell), main_state()));
    assert!(!a.report(&rep(Front::Other), away));
    // Shown without the activation: not until it has been active.
    assert!(!a.report(&rep(Front::Other), main_state()));
}

#[test]
fn at_a_screen_edge_it_hides_instead() {
    let docked = MainState {
        docked: true,
        ..main_state()
    };
    // Active at the edge, then dragged away from it (no new report of its
    // activation): the next click away counts.
    let mut a = AutoMini::default();
    assert!(!a.report(&own(10), docked));
    assert!(a.report(&rep(Front::Other), main_state()));
    // Clicked away while at the edge: it only hides, and does not turn into
    // the strip later while the user is elsewhere.
    let mut a = armed();
    assert!(!a.report(&rep(Front::Other), docked));
    assert!(!a.report(&rep(Front::Other), main_state()));
}

#[test]
fn dialogs_drags_and_moves_hold_it_back() {
    // A file dialog is open over the window.
    let mut a = armed();
    let disabled = MainState {
        enabled: false,
        ..main_state()
    };
    assert!(!a.report(&rep(Front::Other), disabled));
    assert!(a.report(&rep(Front::Other), main_state()));

    let mut a = armed();
    let moving = MainState {
        moving: true,
        ..main_state()
    };
    assert!(!a.report(&rep(Front::Other), moving));

    // A press in Explorer: wait for the release …
    let held = Report {
        held: true,
        ..rep(Front::Other)
    };
    let mut a = armed();
    assert!(!a.report(&held, main_state()));
    // … which was a click there:
    assert!(a.report(&rep(Front::Other), main_state()));
    // … or a file dropped on the window: it stays, also afterwards.
    let mut a = armed();
    assert!(!a.report(&held, main_state()));
    let dropped = Report {
        dropped_on: Some(main_id()),
        ..rep(Front::Other)
    };
    assert!(!a.report(&dropped, main_state()));
    assert!(!a.report(&rep(Front::Other), main_state()));
}

#[test]
fn an_exclusive_game_waits_until_it_is_over() {
    let mut a = armed();
    let game = Report {
        cover: Cover::Exclusive,
        ..rep(Front::Other)
    };
    assert!(!a.report(&game, main_state()));
    assert!(a.report(&rep(Front::Other), main_state()));
}

/// The hooks exist only while something is wanted (Wine / Windows).
#[cfg(windows)]
#[test]
fn nothing_is_hooked_unless_wanted() {
    use std::cell::Cell;
    use std::rc::Rc;
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, PeekMessageW, MSG, PM_REMOVE};

    let pump = || {
        let mut msg = MSG::default();
        // SAFETY: standard message dispatch with a local MSG.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
    };
    let reports = Rc::new(Cell::new(0));
    let n = Rc::clone(&reports);
    let w = Watch::new(move |_| n.set(n.get() + 1));
    w.activation();
    pump();
    assert!(!w.hooked());
    assert_eq!(reports.get(), 0, "nothing wanted, nothing looked at");

    let front = Want {
        front: true,
        cover: false,
    };
    w.set(front);
    assert!(w.hooked());
    pump();
    assert_eq!(reports.get(), 1, "how things are now");
    w.set(front);
    pump();
    assert_eq!(reports.get(), 1, "no change, no look");
    w.set(Want {
        cover: true,
        ..front
    });
    // Several changes before the loop runs are one look.
    w.activation();
    w.activation();
    pump();
    assert_eq!(reports.get(), 2);
    w.set(Want::default());
    assert!(!w.hooked());
    w.activation();
    pump();
    assert_eq!(reports.get(), 2);
}
