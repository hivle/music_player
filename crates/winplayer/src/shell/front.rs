//! What is in front of the user: which window is the foreground window, and
//! whether it is a full-screen one. Three features need it:
//!
//! * **always on top** must never sit over a full-screen game or video
//!   ([`classify`], [`must_yield`]);
//! * **mini mode when I click away** acts when the main window loses the
//!   activation to another application ([`AutoMini`]);
//! * a window that **hides at the screen edge** is on top there, and one the
//!   user asked for goes when they turn to another application
//!   ([`super::edge`]).
//!
//! The decisions are pure functions of plain facts, tested on every
//! platform. The facts come from [`Watch`], which on Windows is a
//! `SetWinEventHook` on `EVENT_SYSTEM_FOREGROUND` — out of context, so no
//! DLL enters another process — plus `EVENT_OBJECT_LOCATIONCHANGE` of the
//! foreground window's own thread (a browser going full screen with F11
//! stays the foreground window). On Linux it is the window manager's
//! `_NET_ACTIVE_WINDOW` and that window's `_NET_WM_STATE_FULLSCREEN`, whose
//! changes the X server announces. Nothing polls, and with none of them
//! in use nothing is hooked at all.
//!
//! # Exclusive and borderless full screen
//!
//! *Exclusive*: `SHQueryUserNotificationState` says
//! `QUNS_RUNNING_D3D_FULL_SCREEN`. *Borderless*: the foreground window
//! covers its whole monitor without being an ordinary maximised window.
//! Windows' "full-screen optimizations" run many games that ask for
//! exclusive mode as a borderless window, and those are then reported (and
//! treated) as borderless. X11 has only borderless ones.

use wp_ui::window::{PxRect, WinId};

/// `QUNS_BUSY`: a full-screen application runs (or presentation settings).
pub const QUNS_BUSY: i32 = 2;
/// `QUNS_RUNNING_D3D_FULL_SCREEN`: an exclusive-mode Direct3D application.
pub const QUNS_RUNNING_D3D_FULL_SCREEN: i32 = 3;

const WS_CAPTION: u32 = 0x00C0_0000;
const WS_THICKFRAME: u32 = 0x0004_0000;
const WS_MAXIMIZE: u32 = 0x0100_0000;

/// Window classes of the taskbar and its previews.
const TASKBAR: [&str; 3] = [
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "TaskListThumbnailWnd",
];

/// Other window classes of the shell that can be the foreground window: the
/// desktop, the hidden icons, the task switcher and task view, Start /
/// Search / notification centre.
const SHELL: [&str; 11] = [
    "Progman",
    "WorkerW",
    "#32769",
    "NotifyIconOverflowWindow",
    "TopLevelWindowForOverflowXamlIsland",
    "TaskSwitcherWnd",
    "MultitaskingViewFrame",
    "XamlExplorerHostIslandWindow",
    "ForegroundStaging",
    "Windows.UI.Core.CoreWindow",
    "LauncherTipWnd",
];

/// Whether this window class is the taskbar's.
pub fn is_taskbar_class(class: &str) -> bool {
    TASKBAR.contains(&class)
}

/// Whether this window class is the desktop, the taskbar or another part
/// of the shell, not an application.
pub fn is_shell_class(class: &str) -> bool {
    is_taskbar_class(class) || SHELL.contains(&class)
}

/// What is known about the foreground window. `None` = it could not be read
/// (a window of an elevated program may refuse).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Facts<'a> {
    /// It belongs to this process.
    pub ours: bool,
    /// Its window class.
    pub class: Option<&'a str>,
    /// Its rectangle (screen pixels).
    pub rect: Option<PxRect>,
    /// The whole rectangle of the monitor it is on (with the taskbar).
    pub monitor: Option<PxRect>,
    /// Its window style (`GWL_STYLE`).
    pub style: Option<u32>,
    /// `SHQueryUserNotificationState`, if it was asked.
    pub quns: Option<i32>,
}

/// How the foreground window covers the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cover {
    /// Not a full-screen window.
    #[default]
    None,
    /// A window as large as its monitor (a borderless game, full-screen
    /// video, a browser after F11).
    Borderless,
    /// Exclusive Direct3D full screen.
    Exclusive,
}

fn covers(rect: PxRect, monitor: PxRect) -> bool {
    monitor.width() > 0
        && monitor.height() > 0
        && rect.left <= monitor.left
        && rect.top <= monitor.top
        && rect.right >= monitor.right
        && rect.bottom >= monitor.bottom
}

/// Whether the foreground window covers the screen, and how.
pub fn classify(f: &Facts) -> Cover {
    // Ours is never full screen (there is no maximise). The shell's
    // desktop, and Start on a tablet, are as large as the monitor.
    if f.ours || f.class.is_some_and(is_shell_class) {
        return Cover::None;
    }
    if f.quns == Some(QUNS_RUNNING_D3D_FULL_SCREEN) {
        return Cover::Exclusive;
    }
    let (Some(rect), Some(monitor)) = (f.rect, f.monitor) else {
        // Nothing to measure: believe the system if it says that something
        // runs full screen.
        return if f.quns == Some(QUNS_BUSY) {
            Cover::Borderless
        } else {
            Cover::None
        };
    };
    if !covers(rect, monitor) {
        return Cover::None;
    }
    // A maximised window hangs over the monitor's edges by its frame, and
    // with the taskbar set to hide it covers the monitor: still an ordinary
    // window. Full-screen windows drop the caption and the frame.
    let maximised = f.style.is_some_and(|s| {
        s & WS_MAXIMIZE != 0 && (s & WS_CAPTION == WS_CAPTION || s & WS_THICKFRAME != 0)
    });
    if maximised {
        Cover::None
    } else {
        Cover::Borderless
    }
}

/// Whether a full-screen window is on our window's monitor. `same`: the
/// system says that both are on the same one; a window across several
/// monitors is said to be on one of them, but covers `monitor` (ours) too.
pub fn shares_monitor(same: bool, monitor: Option<PxRect>, full_screen: Option<PxRect>) -> bool {
    same || matches!((full_screen, monitor), (Some(r), Some(m)) if covers(r, m))
}

/// Whether an on-top window of ours has to go under a foreground window
/// that covers the screen this way. `same_monitor`: [`shares_monitor`]; `over_borderless`: the option "Stay on top of borderless full
/// screen".
pub fn must_yield(cover: Cover, same_monitor: bool, over_borderless: bool) -> bool {
    match cover {
        Cover::None => false,
        Cover::Exclusive => true,
        Cover::Borderless => same_monitor && !over_borderless,
    }
}

/// Whose the foreground window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Front {
    /// A window of this process.
    Own(WinId),
    /// The desktop, the taskbar, Start, the task switcher … or, for a
    /// moment, no window at all.
    Shell,
    /// Another application's window.
    Other,
}

/// What [`Watch`] reports: the foreground window changed, or the one there
/// moved or resized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    /// Whose window it is.
    pub front: Front,
    /// The window (to restack below it).
    pub window: Option<WinId>,
    /// Our window has just become the foreground window with the pointer on
    /// the taskbar: its button was clicked.
    pub from_taskbar: bool,
    /// A mouse button is held (the user may be dragging a file). Another
    /// report follows when it is released.
    pub held: bool,
    /// The button of a `held` report was released over this window of ours.
    pub dropped_on: Option<WinId>,
    /// How the window covers its screen.
    pub cover: Cover,
}

/// The main window's state, for [`AutoMini::report`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MainState {
    /// The main window.
    pub id: WinId,
    /// Shown and not minimised (not in the tray, not in mini mode).
    pub on_screen: bool,
    /// It takes input: no modal dialog of ours is open over it.
    pub enabled: bool,
    /// It is being moved or resized.
    pub moving: bool,
    /// It is at a screen edge, where it hides instead.
    pub docked: bool,
}

/// Decides when "Mini mode when I click away" acts: once each time the main
/// window *had* the activation and another application's window takes it.
/// After the switch the main window must be active again first, so coming
/// back from the strip cannot collapse it at once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AutoMini {
    armed: bool,
}

impl AutoMini {
    /// True: switch to mini mode now.
    pub fn report(&mut self, r: &Report, main: MainState) -> bool {
        if !main.on_screen {
            // Minimised, closed to the tray, already the strip.
            self.armed = false;
            return false;
        }
        match r.front {
            Front::Own(id) => {
                // A popup, the name prompt or a dialog changes nothing.
                self.armed |= id == main.id;
                false
            }
            // The taskbar (perhaps our own button, which minimises), the
            // desktop or the task switcher: what comes next decides.
            Front::Shell => false,
            // (Until it is active again, also if it leaves the edge.)
            Front::Other if main.docked => {
                self.armed = false;
                false
            }
            Front::Other if !self.armed || r.held || !main.enabled || main.moving => false,
            // Never over an exclusive game; when the user is back at an
            // ordinary window is soon enough.
            Front::Other if r.cover == Cover::Exclusive => false,
            Front::Other => {
                self.armed = false;
                // A file was just dropped on the window: it stays.
                r.dropped_on != Some(main.id)
            }
        }
    }
}

/// What [`Watch`] looks at. Nothing wanted = nothing hooked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Want {
    /// Changes of the foreground window ("Mini mode when I click away";
    /// also reports the release of a mouse button held during the change).
    pub front: bool,
    /// Full-screen windows (one of our windows is to stay on top).
    pub cover: bool,
}

impl Want {
    /// What the settings need. `on_top`: the window on screen is to stay on
    /// top. Mini mode by itself needs to know about full-screen windows
    /// before the strip exists: it must not appear over one. `docked`: the
    /// window is at a screen edge and hides there, where it is on top too,
    /// and goes when another application is activated.
    pub fn of(on_top: bool, auto_mini: bool, docked: bool) -> Want {
        Want {
            front: auto_mini || docked,
            cover: on_top || auto_mini || docked,
        }
    }
}

#[cfg(windows)]
pub use win::{
    exclusive_full_screen, in_menu, is_enabled, is_moving, is_there, is_topmost,
    own_window_at_pointer, place_below, pointer_on_taskbar, raise, same_monitor, Watch,
};

#[cfg(not(windows))]
pub use portable::{
    dialog_open, in_menu, is_enabled, is_moving, is_there, is_topmost, on_top_support,
    own_window_at_pointer, place_below, pointer_on_taskbar, raise, same_monitor, Watch,
};

/// The watch on wp-ui's window backend, which on X11 hears of the active
/// window and its full-screen state from the window manager.
#[cfg(not(windows))]
mod portable {
    use std::cell::Cell;
    use std::rc::{Rc, Weak};

    use wp_ui::window::{self, FrontKind};

    pub use wp_ui::window::{
        is_there, is_topmost, on_top_support, place_below, raise, same_monitor,
    };

    use super::{Cover, Front, Report, Want, WinId};

    struct Inner {
        report: Box<dyn Fn(Report)>,
        want: Cell<Want>,
        /// The window in front at the last look.
        front: Cell<Option<WinId>>,
        /// A look is already deferred.
        due: Cell<bool>,
        /// The last report was `held`.
        held: Cell<bool>,
    }

    /// Watches the window in front for the UI thread (one at a time).
    pub struct Watch {
        inner: Rc<Inner>,
    }

    impl std::fmt::Debug for Watch {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Watch")
                .field("want", &self.inner.want.get())
                .finish_non_exhaustive()
        }
    }

    impl Watch {
        /// A watch that looks at nothing yet ([`Watch::set`]). `f` gets the
        /// reports from the event loop, outside every window callback.
        pub fn new(f: impl Fn(Report) + 'static) -> Watch {
            Watch {
                inner: Rc::new(Inner {
                    report: Box::new(f),
                    want: Cell::default(),
                    front: Cell::new(None),
                    due: Cell::new(false),
                    held: Cell::new(false),
                }),
            }
        }

        /// Starts, changes or stops watching. A change is followed by a
        /// report of how things are now.
        pub fn set(&self, want: Want) {
            let s = &self.inner;
            let old = s.want.replace(want);
            if old == want {
                return;
            }
            if want == Want::default() {
                s.stop();
                return;
            }
            if old == Want::default() {
                let me = Rc::downgrade(s);
                window::watch_front(Some(Rc::new(move || {
                    if let Some(s) = me.upgrade() {
                        look_soon(&s);
                    }
                })));
            }
            look_soon(s);
        }

        /// One of our windows was activated or deactivated: look (without
        /// a window manager nobody else says so).
        pub fn activation(&self) {
            if self.inner.want.get() != Want::default() {
                look_soon(&self.inner);
            }
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            if self.inner.want.replace(Want::default()) != Want::default() {
                self.inner.stop();
            }
        }
    }

    /// Looks from the event loop, once for any number of events until then.
    fn look_soon(s: &Rc<Inner>) {
        if !s.due.replace(true) {
            let me: Weak<Inner> = Rc::downgrade(s);
            window::defer(move || {
                if let Some(s) = me.upgrade() {
                    s.due.set(false);
                    s.look();
                }
            });
        }
    }

    impl Inner {
        fn stop(&self) {
            window::watch_front(None);
            window::watch_release(false);
            self.front.set(None);
            self.held.set(false);
        }

        fn look(&self) {
            let want = self.want.get();
            if want == Want::default() {
                return;
            }
            let w = window::front_window();
            let new = self.front.replace(w.id) != w.id;
            let front = match (w.kind, w.id) {
                (FrontKind::Own, Some(id)) => Front::Own(id),
                (FrontKind::Other, _) => Front::Other,
                _ => Front::Shell,
            };
            // A button held while another window came to the front: its
            // release is reported too.
            let held = want.front && front == Front::Other && w.held;
            let was_held = self.held.replace(held);
            window::watch_release(held);
            let dropped_on = if was_held && !held {
                window::under_pointer().0
            } else {
                None
            };
            let ours = matches!(front, Front::Own(_));
            (self.report)(Report {
                front,
                window: w.id,
                from_taskbar: ours && new && window::under_pointer().1,
                held,
                dropped_on,
                // (X11 has no exclusive mode: a full-screen game is an
                // ordinary window that covers the screen.)
                cover: if want.cover && w.full_screen {
                    Cover::Borderless
                } else {
                    Cover::None
                },
            });
        }
    }

    thread_local! {
        static DIALOG: Cell<bool> = const { Cell::new(false) };
    }

    /// A file dialog of ours is on screen or was closed. It belongs to
    /// another process, but the user has not left the app.
    pub fn dialog_open(open: bool) {
        DIALOG.with(|d| d.set(open));
    }

    /// Whether the window takes input (no file dialog is open over it).
    pub fn is_enabled(_w: WinId) -> bool {
        !DIALOG.with(Cell::get)
    }

    /// (The window manager moves windows; they stay active meanwhile.)
    /// Known only while one may hide at the screen edge.
    pub fn is_moving() -> bool {
        window::being_moved()
    }

    /// (The windows have no system menu of ours.)
    pub fn in_menu() -> bool {
        false
    }

    /// The window under the pointer if it is of this process.
    pub fn own_window_at_pointer() -> Option<WinId> {
        window::under_pointer().0
    }

    /// Whether the taskbar is under the pointer.
    pub fn pointer_on_taskbar() -> bool {
        window::under_pointer().1
    }
}

/// Whether "Always on top" and "Stay on top of borderless full screen" can
/// work here (on Windows they do).
#[cfg(windows)]
pub fn on_top_support() -> (bool, bool) {
    (true, true)
}

#[cfg(windows)]
mod win {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};

    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, IsWindowEnabled, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
    };
    use windows::Win32::UI::Shell::SHQueryUserNotificationState;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, GetAncestor, GetClassNameW,
        GetCursorPos, GetDesktopWindow, GetForegroundWindow, GetGUIThreadInfo, GetShellWindow,
        GetWindow, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, IsIconic,
        IsWindowVisible, KillTimer, RegisterClassExW, SetTimer, SetWindowPos, SetWindowsHookExW,
        UnhookWindowsHookEx, WindowFromPoint, EVENT_OBJECT_LOCATIONCHANGE, EVENT_SYSTEM_FOREGROUND,
        GA_ROOT, GUITHREADINFO, GUI_INMENUMODE, GUI_INMOVESIZE, GUI_POPUPMENUMODE,
        GUI_SYSTEMMENUMODE, GWL_EXSTYLE, GWL_STYLE, GW_HWNDNEXT, HC_ACTION, HHOOK, HWND_MESSAGE,
        OBJID_WINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WH_MOUSE_LL, WINDOW_EX_STYLE,
        WINDOW_STYLE, WINEVENT_OUTOFCONTEXT, WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEMOVE,
        WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WS_EX_TOPMOST,
    };

    use super::*;

    /// A window that starts to cover its screen is looked at once more this
    /// much later: Direct3D reports exclusive mode only after the window
    /// has its new size. One shot, not a poll.
    const SETTLE_MS: u32 = 700;
    const SETTLE_TIMER: usize = 1;

    /// The mouse hook that waits for a button to be released (0 = none).
    static RELEASE_HOOK: AtomicIsize = AtomicIsize::new(0);

    struct Inner {
        report: Box<dyn Fn(Report)>,
        want: Cell<Want>,
        front_hook: Cell<HWINEVENTHOOK>,
        /// The location hook and the thread it is scoped to.
        place_hook: Cell<(HWINEVENTHOOK, u32)>,
        /// The foreground window at the last look.
        front: Cell<isize>,
        /// A look at the foreground window is already deferred.
        due: Cell<bool>,
        /// The last report was `held`; the button has been released since.
        held: Cell<bool>,
        released: Cell<bool>,
        /// The other application's window measured last, and the one that
        /// covered its screen then (0 = none).
        seen: Cell<isize>,
        covering: Cell<isize>,
        timer_window: Cell<HWND>,
    }

    thread_local! {
        static CURRENT: RefCell<Option<Rc<Inner>>> = const { RefCell::new(None) };
    }

    fn current() -> Option<Rc<Inner>> {
        CURRENT.with(|c| c.try_borrow().ok()?.clone())
    }

    /// Watches the foreground window for the UI thread (one per thread; a
    /// new one replaces the last). Unhooked when dropped.
    pub struct Watch {
        inner: Rc<Inner>,
    }

    impl std::fmt::Debug for Watch {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Watch")
                .field("want", &self.inner.want.get())
                .finish_non_exhaustive()
        }
    }

    impl Watch {
        /// A watch that looks at nothing yet ([`Watch::set`]). `f` gets the
        /// reports from the event loop, outside every window procedure.
        pub fn new(f: impl Fn(Report) + 'static) -> Watch {
            let inner = Rc::new(Inner {
                report: Box::new(f),
                want: Cell::new(Want::default()),
                front_hook: Cell::new(HWINEVENTHOOK::default()),
                place_hook: Cell::new((HWINEVENTHOOK::default(), 0)),
                front: Cell::new(0),
                due: Cell::new(false),
                held: Cell::new(false),
                released: Cell::new(false),
                seen: Cell::new(0),
                covering: Cell::new(0),
                timer_window: Cell::new(HWND::default()),
            });
            CURRENT.with(|c| *c.borrow_mut() = Some(Rc::clone(&inner)));
            Watch { inner }
        }

        /// Starts, changes or stops watching. A change is followed by a
        /// report of how things are now.
        pub fn set(&self, want: Want) {
            let s = &self.inner;
            if s.want.replace(want) == want {
                return;
            }
            if want == Want::default() {
                s.stop();
                return;
            }
            if s.front_hook.get().is_invalid() {
                // SAFETY: an out-of-context hook with a static procedure,
                // called on this thread from its message loop; removed in
                // `stop`.
                let h = unsafe {
                    SetWinEventHook(
                        EVENT_SYSTEM_FOREGROUND,
                        EVENT_SYSTEM_FOREGROUND,
                        None,
                        Some(event_proc),
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT,
                    )
                };
                s.front_hook.set(h);
            }
            if !want.cover {
                s.follow(0, 0);
                s.settle(false);
                s.covering.set(0);
            }
            s.look_soon();
        }

        #[cfg(test)]
        pub(super) fn hooked(&self) -> bool {
            let s = &self.inner;
            !s.front_hook.get().is_invalid() || !s.place_hook.get().0.is_invalid()
        }

        /// One of our windows was activated or deactivated: look (a second
        /// source for the same change; Wine has no foreground event).
        pub fn activation(&self) {
            if self.inner.want.get() != Want::default() {
                self.inner.look_soon();
            }
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            self.inner.want.set(Want::default());
            self.inner.stop();
            let w = self.inner.timer_window.replace(HWND::default());
            if !w.is_invalid() {
                // SAFETY: our own window.
                unsafe {
                    let _ = DestroyWindow(w);
                }
            }
            CURRENT.with(|c| {
                if let Ok(mut c) = c.try_borrow_mut() {
                    if c.as_ref().is_some_and(|x| Rc::ptr_eq(x, &self.inner)) {
                        *c = None;
                    }
                }
            });
        }
    }

    impl Inner {
        fn stop(&self) {
            unhook(self.front_hook.replace(HWINEVENTHOOK::default()));
            self.follow(0, 0);
            self.settle(false);
            self.seen.set(0);
            self.covering.set(0);
            self.front.set(0);
            self.held.set(false);
            self.released.set(false);
            remove_release_hook();
        }

        /// Looks at the foreground window from the event loop, once for any
        /// number of events until then.
        fn look_soon(&self) {
            if !self.due.replace(true) {
                wp_ui::window::defer(|| {
                    if let Some(s) = current() {
                        s.due.set(false);
                        s.look();
                    }
                });
            }
        }

        fn look(&self) {
            let want = self.want.get();
            if want == Want::default() {
                return;
            }
            // SAFETY: plain query.
            let h = unsafe { GetForegroundWindow() };
            let new = self.front.replace(h.0 as isize) != h.0 as isize;
            let (mut pid, mut tid) = (0, 0);
            if !h.is_invalid() {
                // SAFETY: the out-parameter is a live local.
                tid = unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            }
            // SAFETY: plain query.
            let ours = pid != 0 && pid == unsafe { GetCurrentProcessId() };
            let class = class_of(h);
            // SAFETY: plain queries.
            let desktop = unsafe { h == GetShellWindow() || h == GetDesktopWindow() };
            let shell = h.is_invalid() || desktop || class.as_deref().is_some_and(is_shell_class);
            let front = if ours {
                Front::Own(WinId::from_hwnd(h))
            } else if shell {
                Front::Shell
            } else {
                Front::Other
            };

            let cover = if want.cover && front == Front::Other {
                self.follow(pid, tid);
                self.measure(h, class.as_deref())
            } else {
                self.follow(0, 0);
                self.settle(false);
                self.seen.set(0);
                self.covering.set(0);
                Cover::None
            };

            // A button held while another window came to the front.
            let was_held = self.held.get();
            let released = self.released.replace(false);
            let held = want.front && front == Front::Other && !released && button_down();
            self.held.set(held);
            if held {
                install_release_hook();
            } else {
                remove_release_hook();
            }
            let dropped_on = (was_held && !held).then(own_window_at_pointer).flatten();

            let from_taskbar = ours && new && pointer_on_taskbar();
            (self.report)(Report {
                front,
                window: (!h.is_invalid()).then(|| WinId::from_hwnd(h)),
                from_taskbar,
                held,
                dropped_on,
                cover,
            });
        }

        /// How another application's foreground window covers its screen.
        fn measure(&self, h: HWND, class: Option<&str>) -> Cover {
            let mut f = Facts {
                class,
                rect: rect_of(h),
                monitor: monitor_of(h),
                style: style_of(h),
                ..Facts::default()
            };
            let first = self.seen.replace(h.0 as isize) != h.0 as isize;
            let new = self.covering.get() != h.0 as isize;
            let shape = classify(&f);
            // Asking the shell is a call into another process: not for each
            // step of a window being dragged about.
            if first || shape != Cover::None || f.rect.is_none() {
                f.quns = notification_state();
            }
            let cover = classify(&f);
            if cover == Cover::None {
                self.covering.set(0);
                self.settle(false);
            } else {
                self.covering.set(h.0 as isize);
                if cover == Cover::Exclusive {
                    self.settle(false);
                } else if new {
                    self.settle(true);
                }
            }
            cover
        }

        /// Follows the position of the windows of this thread (0 = none).
        fn follow(&self, pid: u32, tid: u32) {
            let (old, old_tid) = self.place_hook.get();
            if tid == old_tid {
                return;
            }
            unhook(old);
            // SAFETY: as the foreground hook, limited to one other process
            // and one of its threads (0: all of them).
            let hook = |tid| unsafe {
                SetWinEventHook(
                    EVENT_OBJECT_LOCATIONCHANGE,
                    EVENT_OBJECT_LOCATIONCHANGE,
                    None,
                    Some(event_proc),
                    pid,
                    tid,
                    WINEVENT_OUTOFCONTEXT,
                )
            };
            let mut h = HWINEVENTHOOK::default();
            if tid != 0 {
                h = hook(tid);
                if h.is_invalid() {
                    h = hook(0); // Wine takes no thread of another process
                }
            }
            self.place_hook.set((h, tid));
        }

        /// Starts or stops the one-shot second look.
        fn settle(&self, on: bool) {
            let mut w = self.timer_window.get();
            if on && w.is_invalid() {
                w = timer_window().unwrap_or_default();
                self.timer_window.set(w);
            }
            if w.is_invalid() {
                return;
            }
            // SAFETY: a timer on our own window.
            unsafe {
                if on {
                    SetTimer(Some(w), SETTLE_TIMER, SETTLE_MS, None);
                } else {
                    let _ = KillTimer(Some(w), SETTLE_TIMER);
                }
            }
        }
    }

    fn unhook(h: HWINEVENTHOOK) {
        if !h.is_invalid() {
            // SAFETY: a hook this module installed on this thread, removed
            // once.
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
    }

    unsafe extern "system" fn event_proc(
        _hook: HWINEVENTHOOK,
        event: u32,
        h: HWND,
        object: i32,
        child: i32,
        _thread: u32,
        _time: u32,
    ) {
        let Some(s) = current() else { return };
        if event == EVENT_SYSTEM_FOREGROUND {
            s.look_soon();
        } else if object == OBJID_WINDOW.0 && child == 0 {
            // SAFETY: plain query. (The thread's carets, scroll bars and
            // child windows move too.)
            if h == unsafe { GetForegroundWindow() } {
                s.look_soon();
            }
        }
    }

    extern "system" fn timer_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == WM_TIMER && wp.0 == SETTLE_TIMER {
            // SAFETY: our own timer.
            unsafe {
                let _ = KillTimer(Some(h), SETTLE_TIMER);
            }
            if let Some(s) = current() {
                s.look_soon();
            }
            return LRESULT(0);
        }
        // SAFETY: default handling.
        unsafe { DefWindowProcW(h, msg, wp, lp) }
    }

    fn timer_window() -> Option<HWND> {
        // SAFETY: registers a class with a static procedure (again:
        // harmless) and creates a message-only window of it.
        unsafe {
            let inst = GetModuleHandleW(None).ok()?;
            let class = w!("WinPlayer.FrontWatch");
            RegisterClassExW(&WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(timer_proc),
                hInstance: inst.into(),
                lpszClassName: class,
                ..Default::default()
            });
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(inst.into()),
                None,
            )
            .ok()
        }
    }

    // ---- waiting for a mouse button to be released ----

    fn button_down() -> bool {
        // SAFETY: plain keyboard-state queries.
        [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON]
            .iter()
            .any(|k| unsafe { GetAsyncKeyState(k.0 as i32) } < 0)
    }

    fn install_release_hook() {
        if RELEASE_HOOK.load(Relaxed) != 0 {
            return;
        }
        // SAFETY: a low-level hook with a static procedure, called on this
        // thread; removed by the procedure at the release, or by `look`.
        unsafe {
            let module = GetModuleHandleW(None).ok().map(Into::into);
            if let Ok(h) = SetWindowsHookExW(WH_MOUSE_LL, Some(release_proc), module, 0) {
                RELEASE_HOOK.store(h.0 as isize, Relaxed);
            }
        }
    }

    fn remove_release_hook() {
        let h = RELEASE_HOOK.swap(0, Relaxed);
        if h != 0 {
            // SAFETY: a hook this module installed, removed once.
            unsafe {
                let _ = UnhookWindowsHookEx(HHOOK(h as *mut _));
            }
        }
    }

    unsafe extern "system" fn release_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 {
            let m = wp.0 as u32;
            // A move with no button down: the release was not seen (it went
            // to an elevated window).
            if matches!(m, WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP)
                || (m == WM_MOUSEMOVE && !button_down())
            {
                remove_release_hook();
                if let Some(s) = current() {
                    s.released.set(true);
                    s.look_soon();
                }
            }
        }
        // SAFETY: passes the event on unchanged.
        unsafe { CallNextHookEx(None, code, wp, lp) }
    }

    // ---- questions about windows ----

    fn class_of(h: HWND) -> Option<String> {
        let mut buf = [0u16; 128];
        // SAFETY: writes at most the buffer's length into a live local; a
        // stale handle makes the call fail.
        let n = unsafe { GetClassNameW(h, &mut buf) };
        (n > 0).then(|| String::from_utf16_lossy(&buf[..n as usize]))
    }

    fn rect_of(h: HWND) -> Option<PxRect> {
        let mut r = RECT::default();
        // SAFETY: the out-parameter is a live local.
        unsafe { GetWindowRect(h, &mut r) }.ok()?;
        Some(r.into())
    }

    fn style_of(h: HWND) -> Option<u32> {
        // SAFETY: plain query; 0 = it failed (a shown window has WS_VISIBLE).
        let s = unsafe { GetWindowLongW(h, GWL_STYLE) } as u32;
        (s != 0).then_some(s)
    }

    fn monitor_of(h: HWND) -> Option<PxRect> {
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: monitor queries with a correctly sized struct.
        unsafe {
            GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi)
                .as_bool()
                .then(|| mi.rcMonitor.into())
        }
    }

    fn notification_state() -> Option<i32> {
        // SAFETY: plain query.
        unsafe { SHQueryUserNotificationState() }.ok().map(|q| q.0)
    }

    /// An exclusive-mode Direct3D application runs full screen: show
    /// nothing over it.
    pub fn exclusive_full_screen() -> bool {
        notification_state() == Some(QUNS_RUNNING_D3D_FULL_SCREEN)
    }

    /// The top-level window under the pointer.
    fn window_at_pointer() -> Option<HWND> {
        let mut pt = POINT::default();
        // SAFETY: plain queries; the out-parameter is a live local.
        let h = unsafe {
            GetCursorPos(&mut pt).ok()?;
            GetAncestor(WindowFromPoint(pt), GA_ROOT)
        };
        (!h.is_invalid()).then_some(h)
    }

    /// The top-level window under the pointer if it is of this process.
    pub fn own_window_at_pointer() -> Option<WinId> {
        let h = window_at_pointer()?;
        let mut pid = 0;
        // SAFETY: plain queries; the out-parameter is a live local.
        let own = unsafe {
            GetWindowThreadProcessId(h, Some(&mut pid));
            pid == GetCurrentProcessId()
        };
        own.then(|| WinId::from_hwnd(h))
    }

    /// Whether the taskbar is under the pointer.
    pub fn pointer_on_taskbar() -> bool {
        window_at_pointer()
            .and_then(class_of)
            .is_some_and(|c| is_taskbar_class(&c))
    }

    /// Whether the window is on top of the ordinary ones now.
    pub fn is_topmost(w: WinId) -> bool {
        // SAFETY: plain query.
        let ex = unsafe { GetWindowLongW(w.hwnd(), GWL_EXSTYLE) } as u32;
        ex & WS_EX_TOPMOST.0 != 0
    }

    /// Whether `w` is above `other` in the stack of windows.
    fn is_above(w: WinId, other: WinId) -> bool {
        // SAFETY: walks the top-level windows; a window destroyed meanwhile
        // ends the walk. Bounded in case the order changes under it.
        let mut h = w.hwnd();
        for _ in 0..10_000 {
            match unsafe { GetWindow(h, GW_HWNDNEXT) } {
                Ok(n) if n == other.hwnd() => return true,
                Ok(n) if !n.is_invalid() => h = n,
                _ => return false,
            }
        }
        false
    }

    /// Puts our window `w`, not topmost (any more), right under `above`
    /// unless it is under it already. (Taken out of the topmost windows it
    /// is still above all ordinary ones, a full-screen window among them.)
    pub fn place_below(w: WinId, above: WinId) {
        // Right behind a topmost window it would be topmost itself.
        if is_topmost(above) || !is_above(w, above) {
            return;
        }
        // SAFETY: restacks our own window.
        unsafe {
            let _ = SetWindowPos(
                w.hwnd(),
                Some(above.hwnd()),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    /// Whether the full-screen window is on the monitor of our window `w`.
    pub fn same_monitor(w: WinId, full_screen: WinId) -> bool {
        // SAFETY: plain queries.
        let same = unsafe {
            MonitorFromWindow(w.hwnd(), MONITOR_DEFAULTTONEAREST)
                == MonitorFromWindow(full_screen.hwnd(), MONITOR_DEFAULTTONEAREST)
        };
        shares_monitor(same, monitor_of(w.hwnd()), rect_of(full_screen.hwnd()))
    }

    /// Whether the window takes input (no modal dialog is open over it).
    pub fn is_enabled(w: WinId) -> bool {
        // SAFETY: plain query.
        unsafe { IsWindowEnabled(w.hwnd()).as_bool() }
    }

    /// Whether the window still exists and is on the screen.
    pub fn is_there(w: WinId) -> bool {
        // SAFETY: plain queries; a stale handle answers no.
        unsafe { IsWindowVisible(w.hwnd()).as_bool() && !IsIconic(w.hwnd()).as_bool() }
    }

    /// (A window that is on top stays there.)
    pub fn raise(_w: WinId) {}

    /// Whether the user is moving or resizing a window of this thread.
    pub fn is_moving() -> bool {
        gui_flags() & GUI_INMOVESIZE.0 != 0
    }

    /// Whether a menu of the system's is open over a window of this thread
    /// (the window menu, the tray icon's).
    pub fn in_menu() -> bool {
        gui_flags() & (GUI_INMENUMODE.0 | GUI_POPUPMENUMODE.0 | GUI_SYSTEMMENUMODE.0) != 0
    }

    /// What this thread's windows are busy with.
    fn gui_flags() -> u32 {
        let mut gi = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: a correctly sized struct; the window is of this thread.
        unsafe {
            let tid = windows::Win32::System::Threading::GetCurrentThreadId();
            match GetGUIThreadInfo(tid, &mut gi) {
                Ok(()) => gi.flags.0,
                Err(_) => 0,
            }
        }
    }
}

#[cfg(test)]
#[path = "front_tests.rs"]
mod tests;
