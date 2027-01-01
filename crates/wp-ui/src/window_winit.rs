//! Skinned top-level windows off Windows: winit for windows and input,
//! softbuffer to put pixels on them, the software painter
//! ([`crate::paint`]) to make those pixels. The same names and behaviour
//! as `window.rs`, the Windows backend, so the app is written once.
//!
//! On Linux this is X11 (also under XWayland): menus are placed at a point
//! of the screen and never take the keyboard, which Wayland has no way to
//! ask for. The X11 requests winit has no call for are in `window_x11.rs`,
//! the AppKit ones for macOS in `window_macos.rs` (and [`mac`]).
//!
//! # The loop
//!
//! winit calls [`App`] for every event. An event goes to its window's
//! [`Ui`] and handler right away. When the queue is empty
//! (`about_to_wait`) come, in this order: closures from [`defer`], timers
//! that are due, dropped files as one list, the input method's place, and
//! last the repaints, so any number of changes make one frame. Then the
//! loop sleeps until the next event or the next timer; with no timer set
//! it sleeps until an event. [`post`] wakes it from other threads.
//!
//! winit makes windows only from its loop, but the app makes its first
//! one before [`run`]. The loop object is therefore made by [`init`] and
//! creates windows itself until it runs; while it runs, the reference it
//! passes to every callback does ([`with_loop`]).
//!
//! # Re-entrancy
//!
//! As on Windows, a window's state is in a `RefCell` that is borrowed
//! while its handler runs. Nothing native calls back into a handler here,
//! but handlers reach windows (their own through `Ui`, others through
//! [`Window`]) whose state is busy: those requests only set plain cells,
//! which `flush_pending` turns into calls when the state is free.
//!
//! # What X11 does by itself
//!
//! While a button is held, the pointer's events go to the window it was
//! pressed in: that is the mouse capture, so `capture` only keeps the
//! book. Moves outside the window without a capture are dropped, as
//! Windows never sends them. Moving and resizing by the caption and edges
//! is the window manager's work where one runs (it starts with the first
//! motion, not with the press, so a plain click cannot leave it holding
//! the window) and done here where none does.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{
    ElementState, Ime, KeyEvent, MouseButton as WinitButton, MouseScrollDelta, StartCause,
    WindowEvent,
};
use winit::event_loop::{
    ActiveEventLoop, ControlFlow, DeviceEvents, EventLoop, EventLoopProxy, OwnedDisplayHandle,
};
use winit::keyboard::{Key as WinitKey, KeyCode, KeyLocation, NamedKey, PhysicalKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::platform::run_on_demand::EventLoopExtRunOnDemand;
use winit::window::{
    CursorIcon, Icon, ResizeDirection, Window as WinitWindow, WindowAttributes, WindowId as WinitId,
};

use crate::geom::Rect;
use crate::gfx::{self, TextStyle};
use crate::keys::{
    VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_NEXT,
    VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use crate::layout::{self, TipAnchor, TipShown};
use crate::paint::{Canvas, Painter, Surface};
use crate::theme::{self, HighContrast, Mode, Theme, C, G};
use crate::ui::HitArea;

pub use crate::ui::{
    trace, Bars, CloseBy, Handler, Hit, Modifiers, Monitor, MouseButton, MouseEvent, PlaceEvent,
    PxRect, Resize, Ui, WinId, WindowOptions, USER_TIMER_BASE,
};
pub use crate::widget::{Cx, Event, EventKind, Key, TipPlace, Widget, WidgetBase, WidgetId};

#[cfg(any(target_os = "macos", test))]
#[path = "window_mac_logic.rs"]
mod mac_logic;
#[cfg(target_os = "macos")]
#[path = "window_macos.rs"]
mod native;
/// What the system asks of an app on macOS, and the actions of the menu
/// bar's Window menu.
#[cfg(target_os = "macos")]
pub mod mac {
    pub use super::native::{
        clear_app_handler, close_key_window, minimize_key_window, set_app_handler, AppRequest,
    };
}
#[cfg(not(target_os = "macos"))]
#[path = "window_x11.rs"]
mod native;

/// Two presses this close in time and place are a double click (the
/// Windows defaults).
const DOUBLE_CLICK: Duration = Duration::from_millis(500);
const DOUBLE_CLICK_PX: f64 = 2.0;

/// The shortest timer period, as on Windows.
const MIN_TIMER_MS: u32 = 10;

/// The menu key and F-keys (no constants in [`crate::keys`]).
const VK_MENU: u16 = 0x12;
const VK_APPS: u16 = 0x5D;
const VK_F1: u16 = 0x70;

/// Asks who has the keyboard focus ([`Shared::focus_ms`]); no timer of the
/// app or of `Ui` has this id.
const FOCUS_TIMER: usize = usize::MAX;
/// The first wait for that. Each one after it is twice as long, up to the
/// last, about 6 s after the first: nothing wakes for it any more then.
const FOCUS_FIRST_MS: u32 = 50;
const FOCUS_LAST_MS: u32 = 3200;

/// Runs from the first news of a window at another place until no button is
/// held ([`Shared::moving`]): nobody says that a drag by the window manager
/// is over.
const PLACE_TIMER: usize = usize::MAX - 1;
const PLACE_MS: u32 = 50;

/// Message numbers in the wake-up trace, as Windows has them.
const TRACE_TIMER: u32 = 0x113;
/// Pseudo message: the loop woke up.
const TRACE_WAKE: u32 = 0x1_0001;

// ---------------------------------------------------------------------------
// PlatformWin: the native calls of `Ui` (see the table in ui.rs)
// ---------------------------------------------------------------------------

/// The native window a [`Ui`] talks to: winit's id of it (on X11 the
/// window's XID; 0 = none).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PlatformWin(u64);

impl PlatformWin {
    pub(crate) fn null() -> PlatformWin {
        PlatformWin(0)
    }

    pub(crate) fn is_null(&self) -> bool {
        self.0 == 0
    }

    pub(crate) fn id(&self) -> WinId {
        WinId::from_raw(self.0)
    }

    fn shared(&self) -> Option<Rc<Shared>> {
        find(self.0)
    }

    /// Runs `f` with the window, if it still exists.
    fn on<R>(&self, f: impl FnOnce(&Rc<Shared>, &Rc<WinitWindow>) -> R) -> Option<R> {
        let s = self.shared()?;
        let w = s.win()?;
        Some(f(&s, &w))
    }

    pub(crate) fn invalidate(&self, r: Option<PxRect>) {
        if let Some(s) = self.shared() {
            s.dirty.borrow_mut().add(r);
        }
    }

    pub(crate) fn set_size(&self, w: i32, h: i32) {
        self.on(|s, win| {
            let (w, h) = s.allowed_size(w, h);
            native::resize(win, PhysicalSize::new(w as u32, h as u32));
            // Nobody can refuse this: it has the size now. A window
            // manager may, so its windows wait for the event.
            let sure = native::RESIZES_AT_ONCE || !native::has_wm();
            if s.opts.no_activate || !s.shown.get() || sure {
                s.now_sized((w, h));
                flush_pending(s);
            }
        });
    }

    pub(crate) fn set_min_size(&self, w: f32, h: f32) {
        self.on(|s, win| {
            s.min_size.set((w, h));
            s.set_limits(win);
        });
    }

    pub(crate) fn move_to(&self, x: i32, y: i32) {
        self.on(|_, win| native::place(win, (x, y), None));
    }

    /// Tells the window's handler of its place and of the monitors
    /// ([`Handler::place`]), or no more.
    pub(crate) fn watch_place(&self, on: bool) {
        let Some(s) = self.shared() else { return };
        s.watched.set(on);
        if !on {
            s.over.set(false);
            s.moving.set(None);
            self.kill_timer(PLACE_TIMER);
        }
        self.on(|_, win| native::watch_pointer(win, on));
        native::watch_screens(windows().iter().any(|s| s.watched.get()));
    }

    pub(crate) fn rect(&self) -> PxRect {
        self.on(|s, _| {
            let ((l, t), (w, h)) = (s.origin(), s.size.get());
            px(l, t, w, h)
        })
        .unwrap_or_default()
    }

    pub(crate) fn client_origin(&self) -> (i32, i32) {
        self.shared().map_or((0, 0), |s| s.origin())
    }

    pub(crate) fn client_size(&self) -> (i32, i32) {
        self.shared().map_or((0, 0), |s| s.size.get())
    }

    pub(crate) fn cursor_pos(&self) -> (i32, i32) {
        if self.is_null() {
            return (0, 0);
        }
        native::cursor().unwrap_or_default()
    }

    pub(crate) fn show(&self, activate: bool) {
        self.show_as(activate, false);
    }

    fn show_as(&self, activate: bool, minimized: bool) {
        self.on(|s, win| {
            let activate = activate && !minimized && !s.opts.no_activate;
            if s.shown.get() {
                if activate {
                    native::activate(win);
                }
                return;
            }
            native::before_show(
                win,
                &s.opts,
                s.topmost.get(),
                s.skip.get(),
                activate,
                minimized,
            );
            native::set_visible(win, true, activate);
            if minimized {
                native::minimize(win);
            }
            s.on_screen.set(None);
            s.shown.set(true);
            s.want_focus.set(activate);
            s.pending_shown.set(true);
            watch_presses();
            // A menu that none of our windows can pass the keys on to (the
            // tray icon's) takes them itself while it is open.
            if is_open_menu(s) && !windows().iter().any(|w| is_active(w)) {
                native::watch_keys(true);
            }
            flush_pending(s);
        });
    }

    pub(crate) fn hide(&self) {
        self.on(|s, win| {
            if !s.shown.replace(false) {
                return;
            }
            native::set_visible(win, false, false);
            native::after_hide(win);
            s.on_screen.set(None);
            s.gone_from_screen();
            s.pending_shown.set(true);
            watch_presses();
            flush_pending(s);
        });
    }

    pub(crate) fn minimize(&self) {
        self.on(|s, win| {
            native::minimize(win);
            s.on_screen.set(None);
        });
    }

    pub(crate) fn restore_and_focus(&self) {
        self.on(|s, win| {
            if s.shown.get() {
                native::activate(win);
            }
        });
    }

    pub(crate) fn request_close(&self) {
        let id = self.0;
        defer(move || {
            if let Some(s) = find(id) {
                close(&s, CloseBy::Program);
            }
        });
    }

    pub(crate) fn set_topmost(&self, on: bool) {
        self.on(|s, win| {
            // A hidden window gets it when it is shown.
            if s.topmost.replace(on) != on && s.shown.get() {
                native::set_topmost(win, on);
            }
        });
    }

    /// There are no child controls to take the focus from; the own-drawn
    /// text field gives it up through `Ui::set_focus`.
    pub(crate) fn focus(&self) {}

    pub(crate) fn is_visible(&self) -> bool {
        self.shared().is_some_and(|s| s.shown.get())
    }

    pub(crate) fn is_minimized(&self) -> bool {
        self.shared().is_some_and(|s| s.on_screen().minimized)
    }

    /// Shown, but not on the screen: on another desktop, or not mapped by
    /// the window manager yet.
    pub(crate) fn is_cloaked(&self) -> bool {
        self.shared()
            .is_some_and(|s| s.shown.get() && !s.on_screen().viewable)
    }

    pub(crate) fn normal_rect(&self) -> Option<PxRect> {
        self.on(|s, win| {
            if native::maximized(win) {
                s.normal.get().unwrap_or_else(|| self.rect())
            } else {
                self.rect()
            }
        })
    }

    pub(crate) fn work_area(&self) -> Option<PxRect> {
        let r = self.on(|_, _| self.rect())?;
        // The monitor it covers most, else the one nearest to it.
        let mons = native::monitors();
        let best = mons.iter().max_by_key(|m| area(&intersect(m, &r)))?;
        if area(&intersect(best, &r)) > 0 {
            Some(native::work_area(*best))
        } else {
            work_area_at(r.left, r.top)
        }
    }

    /// Restarts the timer if it runs. Never fires early; the tolerance
    /// lets it wait for another timer that is due soon after.
    pub(crate) fn set_timer(&self, id: usize, ms: u32, tolerance_ms: u32) {
        let Some(s) = self.shared() else { return };
        let period = Duration::from_millis(ms.max(MIN_TIMER_MS) as u64);
        let t = Timer {
            id,
            due: Instant::now() + period,
            period,
            tolerance: Duration::from_millis(tolerance_ms as u64),
        };
        let mut timers = s.timers.borrow_mut();
        match timers.iter_mut().find(|t| t.id == id) {
            Some(old) => *old = t,
            None => timers.push(t),
        }
    }

    pub(crate) fn kill_timer(&self, id: usize) {
        if let Some(s) = self.shared() {
            s.timers.borrow_mut().retain(|t| t.id != id);
        }
    }

    pub(crate) fn capture(&self) {
        let before = CAPTURE.with(|c| c.replace(self.0));
        if before != self.0 {
            if let Some(o) = find(before) {
                o.pending_capture.set(true);
                flush_pending(&o);
            }
        }
    }

    /// Only releases a capture this window holds.
    pub(crate) fn release_capture(&self) {
        if self.has_capture() {
            CAPTURE.with(|c| c.set(0));
        }
    }

    pub(crate) fn has_capture(&self) -> bool {
        !self.is_null() && CAPTURE.with(Cell::get) == self.0
    }

    pub(crate) fn tip_show(&self, text: &str, anchor: TipAnchor, dpi: u32) {
        if !self.is_null() {
            tooltip::show(self.0, text, anchor, dpi);
        }
    }

    pub(crate) fn tip_hide(&self) {
        tooltip::hide(self.0);
    }

    pub(crate) fn accept_files(&self, on: bool) {
        self.on(|s, win| {
            if s.accept.replace(on) != on {
                native::accept_files(win, on);
            }
        });
    }
}

/// The modifier keys held down now (as of the event being handled).
pub fn modifiers() -> Modifiers {
    MODS.with(Cell::get)
}

/// The work area (screen pixels, without panels) of the monitor nearest
/// to a screen point.
pub fn work_area_at(x: i32, y: i32) -> Option<PxRect> {
    let far = |m: &PxRect| {
        let dx = (m.left - x).max(x - (m.right - 1)).max(0) as i64;
        let dy = (m.top - y).max(y - (m.bottom - 1)).max(0) as i64;
        dx * dx + dy * dy
    };
    let m = native::monitors().into_iter().min_by_key(far)?;
    Some(native::work_area(m))
}

/// Whether a screen point is on a monitor (a saved window position may
/// be on one that is gone).
pub fn on_screen(x: i32, y: i32) -> bool {
    native::monitors().iter().any(|m| m.contains(x, y))
}

/// All monitors.
pub fn monitors() -> Vec<Monitor> {
    native::layout()
}

/// Whether windows can be put off the screen and stay there, on top of
/// others, as far as one can tell before it is tried. Asks the window
/// manager; cheap, but not free.
pub fn edge_support() -> bool {
    native::edge_support()
}

/// The monitors or the bars on them changed (called from the loop).
fn screens_changed() {
    for s in windows().iter().filter(|s| s.watched.get()) {
        dispatch(s, |ui, h| {
            ui.tell_place(h, PlaceEvent::Screens);
        });
    }
}

/// Whether the user is dragging or resizing one of our windows (known only
/// of those with [`Ui::watch_place`]).
pub fn being_moved() -> bool {
    let dragged = |s: &Rc<Shared>| {
        s.moving.get().is_some_and(|m| m.held) || (s.watched.get() && s.drag.get().is_some())
    };
    windows().iter().any(dragged)
}

// ---------------------------------------------------------------------------
// Running something from the loop: defer (this thread), post (any)
// ---------------------------------------------------------------------------

type Deferred = Box<dyn FnOnce()>;
type Posted = Box<dyn FnOnce() + Send>;

/// What [`post`] hands to the UI thread.
struct PostBox {
    queue: VecDeque<Posted>,
    /// Wakes the loop; `None` before [`init`].
    proxy: Option<EventLoopProxy<()>>,
    /// A wake-up is on its way: more closures need no other.
    woken: bool,
}

impl PostBox {
    fn wake(&mut self) {
        if self.queue.is_empty() || self.woken {
            return;
        }
        if let Some(p) = &self.proxy {
            self.woken = p.send_event(()).is_ok();
        }
    }
}

static POSTED: Mutex<PostBox> = Mutex::new(PostBox {
    queue: VecDeque::new(),
    proxy: None,
    woken: false,
});

/// Runs `f` on this thread from the loop, soon: outside every handler, so
/// it may use any window ([`Window::with`]). Closures run in the order
/// they were deferred.
pub fn defer(f: impl FnOnce() + 'static) {
    DEFERRED.with(|q| q.borrow_mut().push_back(Box::new(f)));
}

/// Runs `f` on the UI thread (the one that called [`init`]) from its
/// loop; callable from any thread, never blocks on the UI thread.
/// Closures run in the order they were posted. Before [`init`] they wait
/// for it.
pub fn post(f: impl FnOnce() + Send + 'static) {
    if let Ok(mut b) = POSTED.lock() {
        b.queue.push_back(Box::new(f));
        b.wake();
    }
}

/// Runs what was posted up to now.
fn run_posted() {
    let waiting = POSTED.lock().map_or(0, |mut b| {
        b.woken = false;
        b.queue.len()
    });
    for _ in 0..waiting {
        let f = POSTED.lock().ok().and_then(|mut b| b.queue.pop_front());
        if let Some(f) = f {
            f();
        }
    }
}

/// Runs what was deferred up to now. What that defers waits for the next
/// round, after the events that came meanwhile.
fn run_deferred() {
    let waiting = DEFERRED.with(|q| q.borrow().len());
    for _ in 0..waiting {
        let f = DEFERRED.with(|q| q.borrow_mut().pop_front());
        if let Some(f) = f {
            f();
        }
    }
}

// ---------------------------------------------------------------------------
// Process setup, theme from the system
// ---------------------------------------------------------------------------

thread_local! {
    /// See [`take_released`].
    static RELEASED: Cell<bool> = const { Cell::new(false) };
    static WINDOWS: RefCell<Vec<Rc<Shared>>> = const { RefCell::new(Vec::new()) };
    /// The loop while it is not running.
    static LOOP: RefCell<Option<EventLoop<()>>> = const { RefCell::new(None) };
    /// The loop while a callback of it runs (else null): see [`Entered`].
    static ACTIVE: Cell<*const ActiveEventLoop> = const { Cell::new(std::ptr::null()) };
    static DISPLAY: RefCell<Option<softbuffer::Context<OwnedDisplayHandle>>> =
        const { RefCell::new(None) };
    static DEFERRED: RefCell<VecDeque<Deferred>> = const { RefCell::new(VecDeque::new()) };
    static QUIT: Cell<Option<i32>> = const { Cell::new(None) };
    static MODS: Cell<Modifiers> = const { Cell::new(Modifiers { ctrl: false, shift: false, alt: false }) };
    /// The window that has the mouse capture (0 = none).
    static CAPTURE: Cell<u64> = const { Cell::new(0) };
    /// The window whose deactivation named another one of ours, until
    /// that one's activation names it.
    static LEFT_FOR: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
    static SYSTEM_DARK: Cell<bool> = const { Cell::new(false) };
    static APP_ICON: RefCell<Option<Icon>> = const { RefCell::new(None) };
    /// Told when the window in front may have changed ([`watch_front`]).
    static FRONT: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
    static CLIPBOARD: RefCell<Option<arboard::Clipboard>> = const { RefCell::new(None) };
}

/// Call once at start-up on the UI thread: connects to the display and
/// makes this thread the one [`post`] runs closures on. Without a display
/// it says so on standard error; [`Window::create`] then returns `None`.
pub fn init() {
    if LOOP.with(|l| l.borrow().is_some()) {
        return;
    }
    #[cfg(target_os = "macos")]
    native::before_init();
    let mut b = EventLoop::<()>::with_user_event();
    #[cfg(target_os = "macos")]
    {
        // The app makes its own menu bar: winit's would end the process
        // without asking the app.
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        b.with_default_menu(false);
    }
    #[cfg(not(target_os = "macos"))]
    {
        use winit::platform::x11::EventLoopBuilderExtX11;
        b.with_x11();
        #[cfg(test)]
        b.with_any_thread(true);
    }
    // winit loads the X libraries when it is needed, and panics (with a
    // message naming it) if one is missing, such as libxkbcommon-x11.
    let el = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.build())) {
        Ok(Ok(el)) => el,
        Ok(Err(e)) => {
            eprintln!("cannot open a display: {e}");
            return;
        }
        Err(_) => return,
    };
    // Raw input of the whole screen would wake the loop on every pointer
    // move anywhere.
    el.listen_device_events(DeviceEvents::Never);
    let display = softbuffer::Context::new(el.owned_display_handle());
    match display {
        Ok(d) => DISPLAY.with(|c| *c.borrow_mut() = Some(d)),
        Err(e) => eprintln!("cannot draw on this display: {e}"),
    }
    if let Ok(mut b) = POSTED.lock() {
        b.proxy = Some(el.create_proxy());
        b.woken = false;
        b.wake();
    }
    LOOP.with(|l| *l.borrow_mut() = Some(el));
    #[cfg(target_os = "macos")]
    {
        native::after_init();
        now_dark(native::system_dark());
        defer(catch_up);
    }
    refresh_system_theme();
}

/// The first thing in the loop: winit drops what AppKit says before that
/// (a window became the key window, dark mode).
#[cfg(target_os = "macos")]
fn catch_up() {
    now_dark(native::system_dark());
    for s in windows() {
        if s.shown.get() && !is_active(&s) && has_focus(&s) {
            s.want_focus.set(false);
            set_active(&s, true);
        }
    }
}

/// Whether the system asks apps for dark mode: what
/// [`set_system_dark`] said last (light before that).
pub fn system_prefers_dark() -> bool {
    SYSTEM_DARK.with(Cell::get)
}

/// Tells the windows the desktop's light / dark preference: at start-up
/// and whenever it changes. Linux desktops publish it on D-Bus, which this
/// crate does not speak, so the app passes it on (on this thread). On macOS
/// the backend does all of it.
pub fn set_system_dark(dark: bool) {
    // (There the backend knows better than whoever asks for this.)
    #[cfg(target_os = "macos")]
    let dark = {
        let _ = dark;
        native::system_dark()
    };
    now_dark(dark);
}

fn now_dark(dark: bool) {
    SYSTEM_DARK.with(|d| d.set(dark));
    refresh_system_theme();
}

/// High Contrast system colours: only Windows has them.
pub fn system_high_contrast() -> Option<HighContrast> {
    None
}

/// Applies the system's preference again; if the visible theme changed,
/// repaints every window. Returns whether it changed.
pub fn refresh_system_theme() -> bool {
    let changed = theme::set_system(system_prefers_dark(), system_high_contrast());
    if changed {
        apply_theme();
    }
    changed
}

/// Sets the theme mode (Light / Dark / Follow the system) and repaints
/// every window if the visible theme changed.
pub fn set_theme_mode(mode: Mode) {
    if theme::set_mode(mode) {
        apply_theme();
    }
}

/// The skin button: flips Light ↔ Dark (leaving Follow the system),
/// repaints. Returns the stored mode.
pub fn flip_theme() -> Mode {
    let m = theme::flip();
    apply_theme();
    m
}

/// Applies the current theme to every window: repaint,
/// [`Handler::theme_changed`].
pub fn apply_theme() {
    for s in windows() {
        s.pending_theme.set(true);
        s.dirty.borrow_mut().add(None);
        flush_pending(&s);
    }
    tooltip::theme_changed();
}

/// The icon of windows created from now on (taskbar, Alt+Tab): `w × h`
/// pixels, R G B A straight alpha. On Windows it comes from the exe's
/// resources instead. False if the size and the data do not match.
pub fn set_app_icon(rgba: Vec<u8>, w: u32, h: u32) -> bool {
    let icon = Icon::from_rgba(rgba, w, h).ok();
    let ok = icon.is_some();
    APP_ICON.with(|i| *i.borrow_mut() = icon);
    ok
}

// ---------------------------------------------------------------------------
// The window in front of the user, always on top
// ---------------------------------------------------------------------------

/// Whose window has the keyboard ([`front_window`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrontKind {
    /// None, the desktop or a panel.
    #[default]
    Desktop,
    /// A window of this process.
    Own,
    /// Another application's window.
    Other,
}

/// What is in front of the user, as the window manager says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrontWindow {
    /// Whose window it is.
    pub kind: FrontKind,
    /// The window, if it is known.
    pub id: Option<WinId>,
    /// It is shown full screen.
    pub full_screen: bool,
    /// A mouse button is held.
    pub held: bool,
}

/// Calls `f` from the loop whenever the window in front may have changed,
/// went full screen or back, or a mouse button was released
/// ([`watch_release`]); `None` stops. Nothing polls: a thread sleeps until the
/// display says so, and nothing is asked for while nobody listens.
pub fn watch_front(f: Option<Rc<dyn Fn()>>) {
    let on = f.is_some();
    FRONT.with(|c| *c.borrow_mut() = f);
    native::watch_front(on);
}

/// Something about the window in front changed (called from the loop).
fn front_changed() {
    let f = FRONT.with(|c| c.borrow().clone());
    if let Some(f) = f {
        f();
    }
}

/// The window in front now. With [`watch_front`] on, its changes are
/// reported from here on.
pub fn front_window() -> FrontWindow {
    native::front_window(&|id| find(id).is_some())
}

/// Every release of a mouse button is reported to [`watch_front`]'s closure
/// (and [`take_released`] says that it was one), or no more.
pub fn watch_release(on: bool) {
    native::watch_release(on);
}

/// A button was released: [`watch_release`].
fn button_released() {
    RELEASED.with(|r| r.set(true));
    front_changed();
}

/// Whether a button was released since this was last asked.
pub fn take_released() -> bool {
    RELEASED.with(|r| r.replace(false))
}

/// A mouse button is held.
pub fn button_held() -> bool {
    native::button_held()
}

/// The window of this process under the pointer, and whether a panel (the
/// taskbar) is there.
pub fn under_pointer() -> (Option<WinId>, bool) {
    let (ids, panel) = native::under_pointer();
    let own = ids.into_iter().find(|&id| find(id).is_some());
    (own.map(WinId::from_raw), panel)
}

/// Whether the window was asked to stay on top.
pub fn is_topmost(w: WinId) -> bool {
    find(w.raw()).is_some_and(|s| s.topmost.get())
}

/// Puts our window right below another one.
pub fn place_below(w: WinId, above: WinId) {
    if let Some(win) = find(w.raw()).and_then(|s| s.win()) {
        native::place_below(&win, above.raw());
    }
}

/// Puts a window that is to stay on top above the others, where no window
/// manager does it.
pub fn raise(w: WinId) {
    if let Some(win) = find(w.raw()).and_then(|s| s.win()) {
        native::raise(&win);
    }
}

/// Whether a window, also another application's, still exists and is on the
/// screen (as far as that is known).
pub fn is_there(w: WinId) -> bool {
    native::is_there(w.raw())
}

/// Whether two windows are on the same monitor (a full-screen window over
/// several is on each of them).
pub fn same_monitor(w: WinId, other: WinId) -> bool {
    let (Some(a), Some(b)) = (native::rect_of(w.raw()), native::rect_of(other.raw())) else {
        return false;
    };
    let mons = native::monitors();
    let Some(m) = mons.iter().max_by_key(|m| area(&intersect(m, &a))) else {
        return false;
    };
    let on_it = area(&intersect(m, &b));
    // Its own monitor, or most of ours.
    on_it * 2 > area(&b) || on_it * 2 > area(m)
}

/// What the window manager offers: whether a window can stay on top, and
/// whether it can do so over a full-screen window.
pub fn on_top_support() -> (bool, bool) {
    native::on_top_support()
}

/// Whether windows can be minimised here and brought back: not without a
/// window manager, nor with one that knows no such thing (a tiling one).
/// Asks the window manager; cheap, but not free.
pub fn can_minimize() -> bool {
    native::can_minimize()
}

/// All windows as the backend and the system see them, for a log.
pub fn describe() -> String {
    use std::fmt::Write;
    let mut out = String::new();
    #[cfg(target_os = "macos")]
    let _ = writeln!(out, "  {}", native::describe_app());
    let _ = writeln!(
        out,
        "  monitors {:?}, in front {:?}, dark {}",
        native::monitors(),
        front_window(),
        system_prefers_dark()
    );
    for s in windows() {
        let o = s.on_screen();
        let _ = writeln!(
            out,
            "  window {:#x} {:?}: shown {}, {:?} px at {:?}, {} dpi, topmost {}, \
             viewable {}, minimized {}, active {}, {} pictures, to paint {}, owner {:?}",
            s.id.get(),
            s.opts.title,
            s.shown.get(),
            s.size.get(),
            s.origin(),
            s.dpi.get(),
            s.topmost.get(),
            o.viewable,
            o.minimized,
            is_active(&s),
            s.frames.get(),
            !s.dirty.borrow().is_empty(),
            s.opts.owner,
        );
        #[cfg(target_os = "macos")]
        if let Some(w) = s.win() {
            let _ = writeln!(out, "    {}", native::describe(&w));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Clipboard
// ---------------------------------------------------------------------------

/// The desktop's clipboard, for
/// [`TextField::set_clipboard`](crate::textfield::TextField::set_clipboard).
///
/// On X11 the program that copied has to answer everybody who pastes, for
/// as long as it runs, so this needs a window and a thread of its own;
/// arboard is both (text only here), on the X11 library winit already
/// brings. It starts at the first copy or paste, and sleeps otherwise.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClipboard;

impl SystemClipboard {
    fn on<R>(f: impl FnOnce(&mut arboard::Clipboard) -> Result<R, arboard::Error>) -> Option<R> {
        CLIPBOARD.with(|c| {
            let mut c = c.borrow_mut();
            if c.is_none() {
                *c = arboard::Clipboard::new().ok();
            }
            f(c.as_mut()?).ok()
        })
    }
}

impl crate::textfield::Clipboard for SystemClipboard {
    fn get_text(&mut self) -> Option<String> {
        SystemClipboard::on(arboard::Clipboard::get_text)
    }

    fn set_text(&mut self, text: &str) {
        SystemClipboard::on(|c| c.set_text(text));
    }
}

// ---------------------------------------------------------------------------
// Rectangles, timers, dirty areas: no window needed
// ---------------------------------------------------------------------------

fn px(l: i32, t: i32, w: i32, h: i32) -> PxRect {
    PxRect {
        left: l,
        top: t,
        right: l + w,
        bottom: t + h,
    }
}

fn intersect(a: &PxRect, b: &PxRect) -> PxRect {
    PxRect {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    }
}

fn union(a: &PxRect, b: &PxRect) -> PxRect {
    PxRect {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

/// Pixels in it (0 if it is inside out).
fn area(r: &PxRect) -> i64 {
    r.width().max(0) as i64 * r.height().max(0) as i64
}

/// The largest part of `monitor` inside one of `rects` (x, y, w, h each);
/// all of it if none touches it.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn best_work_area(monitor: PxRect, rects: &[u32]) -> PxRect {
    rects
        .chunks_exact(4)
        .map(|r| {
            let r = [r[0] as i32, r[1] as i32, r[2] as i32, r[3] as i32];
            intersect(&monitor, &px(r[0], r[1], r[2], r[3]))
        })
        .filter(|r| r.width() > 0 && r.height() > 0)
        .max_by_key(area)
        .unwrap_or(monitor)
}

/// A `w × h` box with round corners of diameter `d`, as rows of pixels.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn round_rows(w: i32, h: i32, d: i32) -> Vec<PxRect> {
    let r = (d / 2).min(w / 2).min(h / 2).max(0);
    let mut out = Vec::with_capacity(2 * r as usize + 1);
    for y in 0..r {
        // How far the circle is from the edge at the middle of this row.
        let dy = r as f32 - (y as f32 + 0.5);
        let inset = (r as f32 - ((r * r) as f32 - dy * dy).sqrt()).round() as i32;
        out.push(px(inset, y, w - 2 * inset, 1));
        out.push(px(inset, h - 1 - y, w - 2 * inset, 1));
    }
    out.push(px(0, r, w, h - 2 * r));
    out
}

/// What is left of a window of this size (client px) that goes away `by`
/// from its place, over the edge it stands at; `None`: all of it.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn cut_by((w, h): (i32, i32), by: (i32, i32)) -> Option<PxRect> {
    (by != (0, 0)).then(|| intersect(&px(0, 0, w, h), &px(by.0, by.1, w, h)))
}

/// Which edges a hit area moves: (left, top, right, bottom).
fn edges(a: HitArea) -> (bool, bool, bool, bool) {
    match a {
        HitArea::Client | HitArea::Caption => (false, false, false, false),
        HitArea::Left => (true, false, false, false),
        HitArea::Right => (false, false, true, false),
        HitArea::Top => (false, true, false, false),
        HitArea::Bottom => (false, false, false, true),
        HitArea::TopLeft => (true, true, false, false),
        HitArea::TopRight => (false, true, true, false),
        HitArea::BottomLeft => (true, false, false, true),
        HitArea::BottomRight => (false, false, true, true),
    }
}

/// winit's name for a resize area (`None`: it moves the window).
fn resize_direction(a: HitArea) -> Option<ResizeDirection> {
    Some(match a {
        HitArea::Client | HitArea::Caption => return None,
        HitArea::Left => ResizeDirection::West,
        HitArea::Right => ResizeDirection::East,
        HitArea::Top => ResizeDirection::North,
        HitArea::Bottom => ResizeDirection::South,
        HitArea::TopLeft => ResizeDirection::NorthWest,
        HitArea::TopRight => ResizeDirection::NorthEast,
        HitArea::BottomLeft => ResizeDirection::SouthWest,
        HitArea::BottomRight => ResizeDirection::SouthEast,
    })
}

/// Where a window dragged by `a` for `(dx, dy)` pixels goes. The edge
/// opposite to the dragged one stays where it was, also at the minimum.
fn dragged(a: HitArea, r: PxRect, (dx, dy): (i32, i32), min: (i32, i32)) -> PxRect {
    if a == HitArea::Caption {
        return px(r.left + dx, r.top + dy, r.width(), r.height());
    }
    let (l, t, rt, b) = edges(a);
    let mut n = r;
    if l {
        n.left = (r.left + dx).min(r.right - min.0);
    }
    if t {
        n.top = (r.top + dy).min(r.bottom - min.1);
    }
    if rt {
        n.right = (r.right + dx).max(r.left + min.0);
    }
    if b {
        n.bottom = (r.bottom + dy).max(r.top + min.1);
    }
    n
}

/// Most separately painted parts of one frame.
const MAX_PARTS: usize = 4;

/// What has to be repainted (client px).
#[derive(Default)]
struct Dirty {
    all: bool,
    parts: Vec<PxRect>,
}

impl Dirty {
    /// Adds a part, or everything.
    fn add(&mut self, r: Option<PxRect>) {
        let Some(r) = r else {
            self.all = true;
            self.parts.clear();
            return;
        };
        if self.all || area(&r) == 0 || self.parts.iter().any(|p| union(p, &r) == *p) {
            return;
        }
        self.parts.retain(|p| union(p, &r) != r);
        if self.parts.len() < MAX_PARTS {
            self.parts.push(r);
            return;
        }
        // Full: grow the part that grows least.
        let grown = |p: &PxRect| area(&union(p, &r)) - area(p);
        if let Some(p) = self.parts.iter_mut().min_by_key(|p| grown(p)) {
            *p = union(p, &r);
        }
    }

    fn is_empty(&self) -> bool {
        !self.all && self.parts.is_empty()
    }

    /// Empties it into the rectangles to paint in a `w × h` client area:
    /// the parts, if painting them one by one saves at least half of the
    /// box around them, else that box (`None` = everything).
    fn take(&mut self, w: i32, h: i32) -> Option<Vec<PxRect>> {
        let full = px(0, 0, w, h);
        if std::mem::take(&mut self.all) {
            self.parts.clear();
            return None;
        }
        let mut parts = std::mem::take(&mut self.parts);
        for p in &mut parts {
            *p = intersect(p, &full);
        }
        parts.retain(|p| p.width() > 0 && p.height() > 0);
        let bounds = parts.iter().copied().reduce(|a, b| union(&a, &b));
        if bounds == Some(full) && parts.len() == 1 {
            return None;
        }
        if let Some(b) = bounds {
            if parts.iter().map(area).sum::<i64>() * 2 > area(&b) {
                parts = vec![b];
            }
        }
        Some(parts)
    }
}

#[derive(Clone, Copy, Debug)]
struct Timer {
    id: usize,
    due: Instant,
    period: Duration,
    /// How much later it may fire.
    tolerance: Duration,
}

impl Timer {
    /// Sets the next time after it fired at `now`; missed ones are
    /// skipped, not made up for.
    fn again(&mut self, now: Instant) {
        self.due += self.period;
        if self.due <= now {
            self.due = now + self.period;
        }
    }
}

/// When to wake for these timers: at the last one that is due before any
/// of them would be later than it may be. One wake-up then serves all of
/// them, and a timer on its own fires on time.
fn next_wake(timers: impl Iterator<Item = Timer> + Clone) -> Option<Instant> {
    let limit = timers.clone().map(|t| t.due + t.tolerance).min()?;
    timers.map(|t| t.due).filter(|d| *d <= limit).max()
}

/// Counts presses: whether one is the second of a double click. The third
/// starts again, as on Windows (a text field makes its own triple click
/// of a double click and a press).
#[derive(Clone, Copy, Debug, Default)]
struct Clicks {
    last: Option<(Instant, u64, f64, f64)>,
}

impl Clicks {
    fn press(&mut self, now: Instant, win: u64, (x, y): (f64, f64)) -> bool {
        let double = self.last.take().is_some_and(|(at, w, lx, ly)| {
            w == win
                && now.duration_since(at) <= DOUBLE_CLICK
                && (x - lx).abs() <= DOUBLE_CLICK_PX
                && (y - ly).abs() <= DOUBLE_CLICK_PX
        });
        if !double {
            self.last = Some((now, win, x, y));
        }
        double
    }
}

thread_local! {
    static CLICKS: RefCell<Clicks> = const { RefCell::new(Clicks { last: None }) };
}

/// The Windows virtual-key code of a key (0 = it has none here).
///
/// `logical` is what the key means with the modifiers, `plain` without.
/// Letters go by the character on the key, so Ctrl+A is where the layout
/// has its A; on a layout without Latin letters, and for everything else
/// that types, the place on the keyboard decides.
fn vk_of(logical: &WinitKey, plain: &WinitKey, physical: PhysicalKey, at: KeyLocation) -> u16 {
    use NamedKey as N;
    let pad = at == KeyLocation::Numpad;
    if let WinitKey::Named(n) = logical {
        let vk = match n {
            N::Backspace => VK_BACK,
            N::Tab => VK_TAB,
            N::Enter => VK_RETURN,
            N::Shift => VK_SHIFT,
            N::Control => VK_CONTROL,
            N::Alt => VK_MENU,
            N::Escape => VK_ESCAPE,
            N::Space => VK_SPACE,
            N::PageUp => VK_PRIOR,
            N::PageDown => VK_NEXT,
            N::End => VK_END,
            N::Home => VK_HOME,
            N::ArrowLeft => VK_LEFT,
            N::ArrowUp => VK_UP,
            N::ArrowRight => VK_RIGHT,
            N::ArrowDown => VK_DOWN,
            N::Insert => 0x2D,
            N::Delete => VK_DELETE,
            N::ContextMenu => VK_APPS,
            N::Pause => 0x13,
            N::CapsLock => 0x14,
            N::NumLock => 0x90,
            N::ScrollLock => 0x91,
            N::BrowserBack => 0xA6,
            N::BrowserForward => 0xA7,
            N::AudioVolumeMute => 0xAD,
            N::AudioVolumeDown => 0xAE,
            N::AudioVolumeUp => 0xAF,
            N::MediaTrackNext => 0xB0,
            N::MediaTrackPrevious => 0xB1,
            N::MediaStop => 0xB2,
            N::MediaPlayPause => 0xB3,
            N::F1 => VK_F1,
            N::F2 => VK_F1 + 1,
            N::F3 => VK_F1 + 2,
            N::F4 => VK_F1 + 3,
            N::F5 => VK_F1 + 4,
            N::F6 => VK_F1 + 5,
            N::F7 => VK_F1 + 6,
            N::F8 => VK_F1 + 7,
            N::F9 => VK_F1 + 8,
            N::F10 => VK_F1 + 9,
            N::F11 => VK_F1 + 10,
            N::F12 => VK_F1 + 11,
            _ => 0,
        };
        if vk != 0 {
            return vk;
        }
    }
    if !pad {
        for k in [plain, logical] {
            if let WinitKey::Character(s) = k {
                if let [c] = s.as_bytes() {
                    if c.is_ascii_alphanumeric() {
                        return c.to_ascii_uppercase() as u16;
                    }
                }
            }
        }
    }
    let PhysicalKey::Code(code) = physical else {
        return 0;
    };
    use KeyCode as K;
    let letter = |c: u8| c as u16;
    match code {
        K::KeyA => letter(b'A'),
        K::KeyB => letter(b'B'),
        K::KeyC => letter(b'C'),
        K::KeyD => letter(b'D'),
        K::KeyE => letter(b'E'),
        K::KeyF => letter(b'F'),
        K::KeyG => letter(b'G'),
        K::KeyH => letter(b'H'),
        K::KeyI => letter(b'I'),
        K::KeyJ => letter(b'J'),
        K::KeyK => letter(b'K'),
        K::KeyL => letter(b'L'),
        K::KeyM => letter(b'M'),
        K::KeyN => letter(b'N'),
        K::KeyO => letter(b'O'),
        K::KeyP => letter(b'P'),
        K::KeyQ => letter(b'Q'),
        K::KeyR => letter(b'R'),
        K::KeyS => letter(b'S'),
        K::KeyT => letter(b'T'),
        K::KeyU => letter(b'U'),
        K::KeyV => letter(b'V'),
        K::KeyW => letter(b'W'),
        K::KeyX => letter(b'X'),
        K::KeyY => letter(b'Y'),
        K::KeyZ => letter(b'Z'),
        K::Digit0 => letter(b'0'),
        K::Digit1 => letter(b'1'),
        K::Digit2 => letter(b'2'),
        K::Digit3 => letter(b'3'),
        K::Digit4 => letter(b'4'),
        K::Digit5 => letter(b'5'),
        K::Digit6 => letter(b'6'),
        K::Digit7 => letter(b'7'),
        K::Digit8 => letter(b'8'),
        K::Digit9 => letter(b'9'),
        K::Numpad0 => 0x60,
        K::Numpad1 => 0x61,
        K::Numpad2 => 0x62,
        K::Numpad3 => 0x63,
        K::Numpad4 => 0x64,
        K::Numpad5 => 0x65,
        K::Numpad6 => 0x66,
        K::Numpad7 => 0x67,
        K::Numpad8 => 0x68,
        K::Numpad9 => 0x69,
        K::NumpadMultiply => 0x6A,
        K::NumpadAdd => 0x6B,
        K::NumpadSubtract => 0x6D,
        K::NumpadDecimal => 0x6E,
        K::NumpadDivide => 0x6F,
        K::Semicolon => 0xBA,
        K::Equal => 0xBB,
        K::Comma => 0xBC,
        K::Minus => 0xBD,
        K::Period => 0xBE,
        K::Slash => 0xBF,
        K::Backquote => 0xC0,
        K::BracketLeft => 0xDB,
        K::Backslash => 0xDC,
        K::BracketRight => 0xDD,
        K::Quote => 0xDE,
        K::IntlBackslash => 0xE2,
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// Pixels on a window
// ---------------------------------------------------------------------------

/// A window's picture: the persistent [`Surface`] frames are painted on
/// and the buffer it is copied to for the display.
struct Target {
    out: softbuffer::Surface<OwnedDisplayHandle, Rc<WinitWindow>>,
    surf: Surface,
    canvas: Canvas,
}

impl Target {
    fn new(win: &Rc<WinitWindow>) -> Option<Target> {
        let out = DISPLAY.with(|d| {
            softbuffer::Surface::new(d.borrow().as_ref()?, win.clone())
                .map_err(|e| eprintln!("cannot draw on the window: {e}"))
                .ok()
        })?;
        Some(Target {
            out,
            surf: Surface::default(),
            canvas: Canvas::default(),
        })
    }

    /// Paints `parts` (`None` = everything) and shows them; `exposed` =
    /// the display lost the rest too. Returns the painted area (px²).
    fn frame(
        &mut self,
        (w, h): (i32, i32),
        scale: f32,
        theme: Theme,
        parts: Option<Vec<PxRect>>,
        exposed: bool,
        mut draw: impl FnMut(&mut Painter, &Rect),
    ) -> i64 {
        let (Some(nw), Some(nh)) = (NonZeroU32::new(w as u32), NonZeroU32::new(h as u32)) else {
            return 0;
        };
        let full = px(0, 0, w, h);
        let mut parts = parts.unwrap_or_else(|| vec![full]);
        let same = (self.surf.width(), self.surf.height()) == (nw.get(), nh.get());
        if !same || self.surf.scale() != scale {
            if self.surf.scale() != scale {
                self.canvas.reset();
            }
            self.surf.resize(nw.get(), nh.get(), scale);
            parts = vec![full];
        }
        if self.out.resize(nw, nh).is_err() {
            return 0;
        }
        if !parts.is_empty() {
            self.canvas.begin_frame();
        }
        let dips = |v: i32| v as f32 / scale;
        for r in &parts {
            let clip = Rect::new(dips(r.left), dips(r.top), dips(r.right), dips(r.bottom));
            let mut p = Painter::new(&mut self.surf, &mut self.canvas, theme, clip);
            p.fill_rect(clip, theme.c(C::ListBg));
            draw(&mut p, &clip);
        }
        let Ok(mut buf) = self.out.buffer_mut() else {
            return 0;
        };
        // The buffer keeps what was shown last (age 1); a new one is empty.
        let all = [full];
        let copy: &[PxRect] = if buf.age() == 1 { &parts } else { &all };
        let row = w as usize;
        for r in copy {
            for y in r.top as usize..r.bottom as usize {
                let (a, b) = (y * row + r.left as usize, y * row + r.right as usize);
                let from = self.surf.data()[a * 4..b * 4].chunks_exact(4);
                for (d, s) in buf[a..b].iter_mut().zip(from) {
                    *d = u32::from_le_bytes([s[0], s[1], s[2], 0]);
                }
            }
        }
        let show: &[PxRect] = if exposed { &all } else { copy };
        let damage: Vec<softbuffer::Rect> = show
            .iter()
            .filter_map(|r| {
                Some(softbuffer::Rect {
                    x: r.left as u32,
                    y: r.top as u32,
                    width: NonZeroU32::new(r.width() as u32)?,
                    height: NonZeroU32::new(r.height() as u32)?,
                })
            })
            .collect();
        if !damage.is_empty() {
            let _ = buf.present_with_damage(&damage);
        }
        parts.iter().map(area).sum()
    }
}

// ---------------------------------------------------------------------------
// Window
// ---------------------------------------------------------------------------

struct State {
    ui: Ui,
    target: Option<Target>,
    handler: Box<dyn Handler>,
}

/// A move or resize done here, for want of a window manager.
#[derive(Clone, Copy)]
struct Drag {
    area: HitArea,
    /// The pointer and the window when it began.
    from: (i32, i32),
    rect: PxRect,
}

/// A window that is or was on the move ([`PLACE_TIMER`]).
#[derive(Clone, Copy)]
struct Moving {
    /// A mouse button was held meanwhile.
    held: bool,
    /// Its size changed too.
    sized: bool,
}

/// Whether the window can be seen.
#[derive(Clone, Copy)]
struct OnScreen {
    minimized: bool,
    /// Mapped: not minimised, not on another desktop.
    viewable: bool,
}

/// Everything of a window that can be read and set while its state is
/// borrowed.
struct Shared {
    /// 0 once destroyed.
    id: Cell<u64>,
    win: RefCell<Option<Rc<WinitWindow>>>,
    opts: WindowOptions,
    /// As in the options, or what it was changed to.
    min_size: Cell<(f32, f32)>,
    dpi: Cell<u32>,
    /// The client area, which is the window (px).
    size: Cell<(i32, i32)>,
    /// Shown by the app ([`Window::show`]), minimised or not.
    shown: Cell<bool>,
    topmost: Cell<bool>,
    /// No taskbar button.
    skip: Cell<bool>,
    zoomed: Cell<bool>,
    /// The rectangle when it last was not maximised.
    normal: Cell<Option<PxRect>>,
    /// Answers for the window's position during a hit test, where only
    /// the difference to the pointer counts: saves asking the server on
    /// every pointer move.
    origin_stub: Cell<Option<(i32, i32)>>,
    /// What the server said during this callback ([`Shared::on_screen`]).
    on_screen: Cell<Option<OnScreen>>,
    /// Focus it once it is on the screen.
    want_focus: Cell<bool>,
    /// What winit said about the focus is not what the display says, or
    /// may change unsaid: how long to wait before asking again (0 = all is
    /// well; see [`focused`]).
    focus_ms: Cell<u32>,
    dirty: RefCell<Dirty>,
    /// The display lost the picture.
    exposed: Cell<bool>,
    /// Pictures shown so far ([`describe`]).
    frames: Cell<u32>,
    timers: RefCell<Vec<Timer>>,
    accept: Cell<bool>,
    files: RefCell<Vec<String>>,
    /// The pointer (client px) as last heard.
    pointer: Cell<(f64, f64)>,
    /// The pointer's place came with this round of events.
    moved: Cell<bool>,
    /// The handler was last told of the pointer inside the client area.
    inside: Cell<bool>,
    icon: Cell<CursorIcon>,
    /// The left button went down on the caption or an edge, with the
    /// pointer there on the screen; a drag begins with the next motion.
    pressed_frame: Cell<Option<(HitArea, (i32, i32))>>,
    drag: Cell<Option<Drag>>,
    /// The handler wants [`PlaceEvent`]s; it was last told that the pointer
    /// is on the window.
    watched: Cell<bool>,
    over: Cell<bool>,
    /// Where the app put the window last ([`Window::put`]): no news. And how
    /// far away from there it looks, where that is only looks.
    put: Cell<Option<(i32, i32)>>,
    away: Cell<(i32, i32)>,
    moving: Cell<Option<Moving>>,
    /// Where the input method was told to be (`None` = off).
    ime: Cell<Option<PxRect>>,
    pending_layout: Cell<bool>,
    pending_capture: Cell<bool>,
    pending_theme: Cell<bool>,
    pending_shown: Cell<bool>,
    pending_destroy: Cell<bool>,
    state: RefCell<State>,
}

fn windows() -> Vec<Rc<Shared>> {
    WINDOWS.with(|w| w.borrow().clone())
}

fn find(id: u64) -> Option<Rc<Shared>> {
    if id == 0 {
        return None;
    }
    WINDOWS.with(|w| w.borrow().iter().find(|s| s.id.get() == id).cloned())
}

impl Shared {
    fn win(&self) -> Option<Rc<WinitWindow>> {
        self.win.borrow().clone()
    }

    /// Asks the server at most once per callback: an animation wants to
    /// know several times per frame.
    fn on_screen(&self) -> OnScreen {
        if let Some(o) = self.on_screen.get() {
            return o;
        }
        let o = self.win().map_or(
            OnScreen {
                minimized: false,
                viewable: false,
            },
            |w| {
                let (minimized, viewable) = native::on_screen(&w);
                OnScreen {
                    minimized,
                    viewable,
                }
            },
        );
        self.on_screen.set(Some(o));
        o
    }

    fn origin(&self) -> (i32, i32) {
        self.origin_stub.get().unwrap_or_else(|| {
            self.win()
                .and_then(|w| native::origin(&w))
                .unwrap_or_default()
        })
    }

    fn to_px(&self, dips: f32) -> i32 {
        layout::to_px(dips, self.dpi.get())
    }

    fn min_px(&self) -> (i32, i32) {
        let (w, h) = self.min_size.get();
        let w = if self.opts.resize == Resize::Vertical {
            self.opts.size.0
        } else {
            w
        };
        (self.to_px(w).max(1), self.to_px(h).max(1))
    }

    /// A requested size within what the window allows (as Windows does
    /// with `WM_GETMINMAXINFO`).
    fn allowed_size(&self, w: i32, h: i32) -> (i32, i32) {
        let min = self.min_px();
        match self.opts.resize {
            Resize::None => (w.max(1), h.max(1)),
            Resize::Vertical => (min.0, h.max(min.1)),
            Resize::Both => (w.max(min.0), h.max(min.1)),
        }
    }

    /// Tells the window manager the smallest and largest size.
    fn set_limits(&self, win: &WinitWindow) {
        if self.opts.resize == Resize::None {
            return;
        }
        let (w, h) = self.min_px();
        win.set_min_inner_size(Some(PhysicalSize::new(w as u32, h as u32)));
        if self.opts.resize == Resize::Vertical {
            win.set_max_inner_size(Some(PhysicalSize::new(w as u32, i16::MAX as u32)));
        }
    }

    /// The window has this size now.
    fn now_sized(&self, size: (i32, i32)) {
        if self.size.replace(size) != size {
            self.pending_layout.set(true);
        }
    }

    /// Remembers the rectangle, unless the window is maximised (or fills
    /// the work area: the window manager may say so only afterwards).
    fn note_place(&self, win: &WinitWindow) {
        if self.opts.resize != Resize::Both {
            return;
        }
        let plat = PlatformWin(self.id.get());
        let r = plat.rect();
        let zoomed = native::maximized(win);
        self.zoomed.set(zoomed);
        let fills = plat
            .work_area()
            .is_some_and(|a| r.width() >= a.width() && r.height() >= a.height());
        if !zoomed && !fills {
            self.normal.set(Some(r));
        }
    }

    /// Hidden or destroyed: whatever the mouse was doing is over.
    fn gone_from_screen(&self) {
        self.pressed_frame.set(None);
        self.drag.set(None);
        self.inside.set(false);
        if CAPTURE.with(Cell::get) == self.id.get() {
            CAPTURE.with(|c| c.set(0));
            self.pending_capture.set(true);
        }
        // With no window manager nobody gives the focus back.
        let had = self.state.try_borrow().map_or(true, |st| st.ui.active);
        if had && !native::has_wm() {
            if let Some(o) = self.opts.owner.and_then(|o| find(o.raw())) {
                if let Some(w) = o.win().filter(|_| o.shown.get()) {
                    native::activate(&w);
                }
            }
        }
    }
}

/// Whether it is a menu on the screen: owned, never active.
fn is_open_menu(s: &Shared) -> bool {
    s.shown.get() && s.opts.no_activate && s.opts.owner.is_some()
}

/// A click on the desktop or a panel closes a menu, but need not move the
/// focus, so nothing would say so: while a menu is open, presses anywhere
/// on the screen are watched ([`pressed_at`]).
fn watch_presses() {
    let any = windows().iter().any(|s| is_open_menu(s));
    native::watch_presses(any);
    if !any {
        native::watch_keys(false);
    }
}

/// A key went down while a menu has the keyboard for itself: its owner
/// passes it on, as it does when it is active.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn menu_key(vk: u16, m: Modifiers) {
    let owner = windows()
        .iter()
        .rfind(|s| is_open_menu(s))
        .and_then(|s| find(s.opts.owner?.raw()));
    let Some(s) = owner else { return };
    let k = Key {
        vk,
        ctrl: m.ctrl,
        shift: m.shift,
        alt: m.alt,
        repeat: false,
    };
    dispatch(&s, |ui, h| {
        h.key_first(ui, k);
    });
}

/// A button went down at this screen point while a menu was open. Outside
/// our windows that is what Windows calls losing the activation, and the
/// menus' owners are told so (the keyboard stays where it is).
fn pressed_at(x: i32, y: i32) {
    let all = windows();
    // (One of which only a strip is on the screen is as good as not there.)
    let hit = |s: &Rc<Shared>| {
        s.shown.get() && s.away.get() == (0, 0) && PlatformWin(s.id.get()).rect().contains(x, y)
    };
    if all.iter().any(hit) {
        return;
    }
    let mut owners: Vec<WinId> = Vec::new();
    for o in all
        .iter()
        .filter(|s| is_open_menu(s))
        .filter_map(|s| s.opts.owner)
    {
        if !owners.contains(&o) {
            owners.push(o);
        }
    }
    for s in owners.iter().filter_map(|o| find(o.raw())) {
        dispatch(&s, |ui, h| h.activation(ui, false, None));
    }
}

/// Runs `f` on the window's state, delivers the events that makes, and
/// does what was asked of the window meanwhile. Nothing if it is busy.
fn dispatch(s: &Rc<Shared>, f: impl FnOnce(&mut Ui, &mut dyn Handler)) {
    if s.id.get() == 0 {
        return;
    }
    if let Ok(mut st) = s.state.try_borrow_mut() {
        let st = &mut *st;
        f(&mut st.ui, st.handler.as_mut());
        st.ui.dispatch_events(st.handler.as_mut());
    }
    flush_pending(s);
}

/// Does what could not be done while the state was busy.
fn flush_pending(s: &Rc<Shared>) {
    for _ in 0..4 {
        let any = s.pending_layout.get()
            || s.pending_capture.get()
            || s.pending_theme.get()
            || s.pending_shown.get();
        if !any || s.id.get() == 0 {
            break;
        }
        let Ok(mut st) = s.state.try_borrow_mut() else {
            return;
        };
        let st = &mut *st;
        let h = st.handler.as_mut();
        if s.pending_layout.replace(false) {
            let (w, hh) = s.size.get();
            st.ui.resized(h, w as u32, hh as u32);
        }
        if s.pending_capture.replace(false) && !st.ui.plat.has_capture() {
            st.ui.capture_lost(h);
        }
        if s.pending_theme.replace(false) {
            st.ui.theme = theme::current();
            h.theme_changed(&mut st.ui);
        }
        if s.pending_shown.replace(false) {
            if !s.shown.get() {
                st.ui.tip_hide();
            }
            st.ui.update_animation();
        }
        st.ui.dispatch_events(h);
    }
    if s.pending_destroy.get() {
        destroy(s);
    }
}

/// The user or the app asked the window to close.
fn close(s: &Rc<Shared>, by: CloseBy) {
    let mut yes = false;
    dispatch(s, |ui, h| yes = h.close(ui, by));
    if yes {
        destroy(s);
    }
}

/// Destroys the window (later, if its handler is running): the windows it
/// owns first, as Windows does.
fn destroy(s: &Rc<Shared>) {
    let id = s.id.get();
    if id == 0 {
        return;
    }
    if s.state.try_borrow_mut().is_err() {
        s.pending_destroy.set(true);
        return;
    }
    s.pending_destroy.set(false);
    for o in windows() {
        if o.opts.owner == Some(WinId::from_raw(id)) {
            destroy(&o);
        }
    }
    if is_active(s) && !native::SKIP_IS_THE_APPS {
        // Window managers pass a closed dialog's focus on to its owner, but
        // some (Openbox) not to one without a taskbar button.
        let owner = s.opts.owner.and_then(|o| find(o.raw()));
        let owner = owner.filter(|o| o.skip.get() && o.shown.get());
        if let Some(w) = owner.and_then(|o| o.win()) {
            native::activate(&w);
        }
    }
    s.gone_from_screen();
    s.shown.set(false);
    watch_presses();
    if let Ok(mut st) = s.state.try_borrow_mut() {
        let st = &mut *st;
        st.ui.destroying(st.handler.as_mut());
        st.ui.dispatch_events(st.handler.as_mut());
        st.target = None;
        st.ui.plat = PlatformWin::null();
    }
    s.id.set(0);
    WINDOWS.with(|w| w.borrow_mut().retain(|o| !Rc::ptr_eq(o, s)));
    s.timers.borrow_mut().clear();
    // Dropping winit's window destroys the native one.
    let win = s.win.borrow_mut().take();
    #[cfg(target_os = "macos")]
    if let Some(w) = &win {
        native::destroying(w);
    }
    drop(win);
    if s.opts.quit_on_close {
        quit(0);
    }
}

/// The loop as it is passed to a callback, for as long as that runs.
struct Entered {
    before: *const ActiveEventLoop,
}

impl Entered {
    fn new(el: &ActiveEventLoop) -> Entered {
        for s in windows() {
            s.on_screen.set(None);
        }
        Entered {
            before: ACTIVE.with(|a| a.replace(el)),
        }
    }
}

impl Drop for Entered {
    fn drop(&mut self) {
        ACTIVE.with(|a| a.set(self.before));
    }
}

/// Creates a native window, whether the loop runs yet or not.
fn create_native(a: WindowAttributes) -> Option<Rc<WinitWindow>> {
    let active = ACTIVE.with(Cell::get);
    let made = if active.is_null() {
        // `EventLoop::create_window` is deprecated for the sake of
        // platforms whose windows cannot exist before the loop runs
        // (mobile ones); on X11 and macOS it is the same call.
        #[allow(deprecated)]
        LOOP.with(|l| l.borrow().as_ref().map(|el| el.create_window(a)))?
    } else {
        // SAFETY: `active` was made from the reference winit passed to the
        // callback we are in: `Entered` stores it when a callback begins
        // and takes it back when that returns, and the cell belongs to
        // this thread, so the reference is still live here.
        unsafe { &*active }.create_window(a)
    };
    made.map_err(|e| eprintln!("cannot create a window: {e}"))
        .ok()
        .map(Rc::new)
}

fn dpi_of(win: &WinitWindow) -> u32 {
    (native::scale_factor(win) * 96.0).round().max(1.0) as u32
}

/// A skinned top-level window. Cloning gives another handle to the same
/// window. The window lives until it is destroyed (closed), not until the
/// handle is dropped.
#[derive(Clone)]
pub struct Window {
    shared: Rc<Shared>,
}

impl Window {
    /// Creates a window (hidden; call [`Window::show`]). [`init`] must
    /// have been called.
    pub fn create(mut opts: WindowOptions, handler: impl Handler) -> Option<Window> {
        opts.min_size = (
            opts.min_size.0.min(opts.size.0),
            opts.min_size.1.min(opts.size.1),
        );
        // The position counts as the user's choice (`USPosition`), so a
        // window manager keeps it; the real one is set below.
        let (x, y) = opts.pos.unwrap_or((0, 0));
        let a = WinitWindow::default_attributes()
            .with_title(opts.title.clone())
            .with_decorations(false)
            .with_visible(false)
            .with_resizable(opts.resize != Resize::None)
            .with_window_icon(APP_ICON.with(|i| i.borrow().clone()))
            .with_inner_size(LogicalSize::new(opts.size.0, opts.size.1))
            .with_position(PhysicalPosition::new(x, y));
        let win = create_native(native::attributes(a, &opts))?;
        #[cfg(target_os = "macos")]
        native::first_place(&win, &opts);
        let id = u64::from(win.id());
        let dpi = dpi_of(&win);
        let mut ui = Ui::new();
        ui.plat = PlatformWin(id);
        ui.dpi = dpi;
        let topmost = opts.topmost;
        let shared = Rc::new(Shared {
            id: Cell::new(id),
            win: RefCell::new(Some(win.clone())),
            min_size: Cell::new(opts.min_size),
            opts,
            dpi: Cell::new(dpi),
            size: Cell::new((0, 0)),
            shown: Cell::new(false),
            topmost: Cell::new(topmost),
            skip: Cell::new(false),
            zoomed: Cell::new(false),
            normal: Cell::new(None),
            origin_stub: Cell::new(None),
            on_screen: Cell::new(None),
            want_focus: Cell::new(false),
            focus_ms: Cell::new(0),
            dirty: RefCell::default(),
            exposed: Cell::new(false),
            frames: Cell::new(0),
            timers: RefCell::default(),
            accept: Cell::new(false),
            files: RefCell::default(),
            pointer: Cell::new((-1.0, -1.0)),
            moved: Cell::new(false),
            inside: Cell::new(false),
            icon: Cell::new(CursorIcon::Default),
            pressed_frame: Cell::new(None),
            drag: Cell::new(None),
            watched: Cell::new(false),
            over: Cell::new(false),
            put: Cell::new(None),
            away: Cell::new((0, 0)),
            moving: Cell::new(None),
            ime: Cell::new(None),
            pending_layout: Cell::new(false),
            pending_capture: Cell::new(false),
            pending_theme: Cell::new(false),
            pending_shown: Cell::new(false),
            pending_destroy: Cell::new(false),
            state: RefCell::new(State {
                ui,
                target: None,
                handler: Box::new(handler),
            }),
        });
        WINDOWS.with(|w| w.borrow_mut().push(shared.clone()));
        let s = &shared;
        native::created(&win, &s.opts);
        s.set_limits(&win);
        let size = (s.to_px(s.opts.size.0), s.to_px(s.opts.size.1));
        native::resize(&win, PhysicalSize::new(size.0 as u32, size.1 as u32));
        if s.opts.pos.is_none() {
            // Centred on the primary work area.
            if let Some(m) = native::monitors().first() {
                let a = native::work_area(*m);
                let at = (
                    a.left + (a.width() - size.0) / 2,
                    a.top + (a.height() - size.1) / 2,
                );
                native::place(&win, at, None);
            }
        }
        s.now_sized(size);
        flush_pending(s);
        let w = Window { shared };
        w.set_skip_taskbar(w.shared.opts.skip_taskbar);
        Some(w)
    }

    fn plat(&self) -> PlatformWin {
        PlatformWin(self.shared.id.get())
    }

    /// The window's id (an owner for popups and dialogs). On X11 its raw
    /// value is the XID, which portal dialogs take as `x11:<hex>`.
    pub fn id(&self) -> WinId {
        self.plat().id()
    }

    /// Pixels per DIP on the monitor the window is on.
    pub fn scale(&self) -> f32 {
        self.shared.dpi.get() as f32 / 96.0
    }

    /// The window rectangle in screen pixels (`None` once destroyed).
    pub fn rect(&self) -> Option<PxRect> {
        self.alive().then(|| self.plat().rect())
    }

    /// The window's restored rectangle in screen pixels, also while it is
    /// minimised or maximised.
    pub fn normal_rect(&self) -> Option<PxRect> {
        self.plat().normal_rect()
    }

    /// A client point (DIPs) in screen pixels.
    pub fn client_to_screen(&self, x: f32, y: f32) -> (i32, i32) {
        let s = self.scale();
        let (ox, oy) = self.plat().client_origin();
        (ox + (x * s).round() as i32, oy + (y * s).round() as i32)
    }

    /// The work area (screen pixels, without panels) of the monitor the
    /// window is on.
    pub fn work_area(&self) -> Option<PxRect> {
        self.plat().work_area()
    }

    /// Puts the window at this place of the screen (pixels), or so far away
    /// `by` from it, over the edge of the screen. Also while a handler of it
    /// runs. Minimised or hidden, it comes back there.
    ///
    /// On X11 it never leaves its place: window managers do not let windows
    /// go where they cannot be seen. What would be over the edge is cut off
    /// instead, which looks the same but for what the rest shows.
    pub fn put(&self, home: (i32, i32), by: (i32, i32)) {
        let s = &self.shared;
        let Some(w) = s.win() else { return };
        let to = if native::CUTS {
            if s.away.replace(by) != by {
                native::cut(&w, cut_by(s.size.get(), by));
            }
            home
        } else {
            (home.0 + by.0, home.1 + by.1)
        };
        if s.put.replace(Some(to)) != Some(to) || s.origin() != to {
            native::place(&w, to, None);
        }
    }

    /// Where [`Window::put`] has got it. (On X11: where it would be; at home
    /// if the window manager shows all of it.)
    pub fn put_rect(&self) -> Option<PxRect> {
        let r = self.rect()?;
        let (dx, dy) = self.shared.away.get();
        if (dx, dy) == (0, 0) || !self.shared.win().is_some_and(|w| native::is_cut(&w)) {
            return Some(r);
        }
        Some(px(r.left + dx, r.top + dy, r.width(), r.height()))
    }

    /// [`Ui::set_timer`], also while a handler of the window runs.
    pub fn set_timer(&self, id: usize, ms: u32) {
        self.plat().set_timer(id.max(USER_TIMER_BASE), ms, 10);
    }

    /// The same for a short movement: the system may not put it off to save
    /// a wake-up.
    pub fn set_exact_timer(&self, id: usize, ms: u32) {
        self.plat().set_timer(id.max(USER_TIMER_BASE), ms, 0);
    }

    /// Stops a timer of the app.
    pub fn kill_timer(&self, id: usize) {
        self.plat().kill_timer(id.max(USER_TIMER_BASE));
    }

    /// Without a taskbar button from now on, or with one again. The window
    /// stays as it is on the screen, and keeps the keyboard. Also while a
    /// handler of it runs. On macOS it is the Dock icon, and the app's: the
    /// last window told decides.
    pub fn set_skip_taskbar(&self, on: bool) {
        self.plat().on(|s, win| {
            // A hidden window gets it when it is shown.
            let told = s.shown.get() || native::SKIP_IS_THE_APPS;
            if s.skip.replace(on) != on && told {
                native::set_skip_taskbar(win, on);
            }
        });
    }

    /// Hides the window.
    pub fn hide(&self) {
        self.plat().hide();
    }

    /// Whether the window is minimised.
    pub fn is_minimized(&self) -> bool {
        self.plat().is_minimized()
    }

    /// Restores the window if it is minimised and brings it to the front.
    pub fn restore_and_focus(&self) {
        self.plat().restore_and_focus();
    }

    /// Whether the window still exists.
    pub fn alive(&self) -> bool {
        self.shared.id.get() != 0
    }

    /// Shows the window.
    pub fn show(&self, activate: bool) {
        self.plat().show(activate);
    }

    /// Shows a hidden window minimised.
    pub fn show_minimized(&self) {
        self.plat().show_as(false, true);
    }

    /// Whether the window is shown.
    pub fn visible(&self) -> bool {
        self.plat().is_visible()
    }

    /// Runs `f` with the window state and handler (downcast to `H`).
    /// Returns `None` if the window is busy (called from inside one of its
    /// own handlers) or `H` is not its handler type.
    pub fn with<H: Handler, R>(&self, f: impl FnOnce(&mut H, &mut Ui) -> R) -> Option<R> {
        let r = {
            let mut st = self.shared.state.try_borrow_mut().ok()?;
            let st = &mut *st;
            let h: &mut dyn Any = st.handler.as_mut() as &mut dyn Any;
            let h = h.downcast_mut::<H>()?;
            let r = f(h, &mut st.ui);
            st.ui.dispatch_events(st.handler.as_mut());
            r
        };
        flush_pending(&self.shared);
        Some(r)
    }

    /// Runs `f` with the window's [`Ui`], whatever its handler is. `None` if
    /// the window is busy.
    pub fn on_ui<R>(&self, f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
        let r = {
            let mut st = self.shared.state.try_borrow_mut().ok()?;
            let st = &mut *st;
            let r = f(&mut st.ui);
            st.ui.dispatch_events(st.handler.as_mut());
            r
        };
        flush_pending(&self.shared);
        Some(r)
    }

    /// Destroys the window.
    pub fn destroy(&self) {
        destroy(&self.shared);
    }
}

/// Ends the loop ([`run`] returns `code`).
pub fn quit(code: i32) {
    QUIT.with(|q| q.set(Some(code)));
}

/// Runs the loop until [`quit`]; returns its exit code (1 if there is no
/// display to run on).
pub fn run() -> i32 {
    let Some(mut el) = LOOP.with(|l| l.borrow_mut().take()) else {
        return 1;
    };
    let ran = el.run_app_on_demand(&mut App);
    LOOP.with(|l| *l.borrow_mut() = Some(el));
    // Hands copied text to the desktop's clipboard manager, if one runs.
    CLIPBOARD.with(|c| c.borrow_mut().take());
    trace::dump();
    if let Err(e) = &ran {
        eprintln!("the display connection failed: {e}");
    }
    QUIT.with(Cell::take).unwrap_or(1)
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

/// What winit calls. All state is in the thread's cells.
struct App;

impl ApplicationHandler<()> for App {
    fn resumed(&mut self, _el: &ActiveEventLoop) {}

    fn new_events(&mut self, _el: &ActiveEventLoop, _cause: StartCause) {
        if trace::on() {
            trace::record(TRACE_WAKE, 0);
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, _: ()) {
        let _in = Entered::new(el);
        run_posted();
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WinitId, e: WindowEvent) {
        let _in = Entered::new(el);
        let id = u64::from(id);
        if let Some(s) = find(id) {
            on_event(&s, e);
        } else if matches!(e, WindowEvent::RedrawRequested) {
            tooltip::exposed(id);
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let _in = Entered::new(el);
        LEFT_FOR.with(|l| l.set(None));
        run_deferred();
        fire_timers();
        for s in windows() {
            s.moved.set(false);
            drop_files(&s);
        }
        for s in windows() {
            place_ime(&s);
        }
        for s in windows() {
            paint(&s);
        }
        tooltip::paint();
        // Painting may have asked for more (as a WM_PAINT handler may).
        let more = windows().iter().any(|s| needs_paint(s));
        if QUIT.with(Cell::get).is_some() {
            el.exit();
            return;
        }
        let again = more || DEFERRED.with(|q| !q.borrow().is_empty());
        el.set_control_flow(if again {
            ControlFlow::Poll
        } else {
            let timers: Vec<Timer> = windows()
                .iter()
                .flat_map(|s| s.timers.borrow().clone())
                .collect();
            next_wake(timers.iter().copied()).map_or(ControlFlow::Wait, ControlFlow::WaitUntil)
        });
    }
}

fn fire_timers() {
    let now = Instant::now();
    for s in windows() {
        let due: Vec<usize> = (s.timers.borrow().iter())
            .filter(|t| t.due <= now)
            .map(|t| t.id)
            .collect();
        for id in due {
            // One before it may have stopped or restarted it.
            let fires = (s.timers.borrow_mut().iter_mut())
                .find(|t| t.id == id && t.due <= now)
                .map(|t| t.again(now))
                .is_some();
            if fires {
                if trace::on() {
                    trace::record(TRACE_TIMER, id as u32);
                }
                match id {
                    FOCUS_TIMER => {
                        check_focus(&s);
                        continue;
                    }
                    PLACE_TIMER => {
                        check_place(&s);
                        continue;
                    }
                    _ => {}
                }
                dispatch(&s, |ui, h| ui.timer_fired(h, id));
            }
        }
    }
}

/// winit sends one event per file of a drop, all in one go: here they are
/// one drop again.
fn drop_files(s: &Rc<Shared>) {
    let files = s.files.take();
    if !files.is_empty() {
        dispatch(s, |ui, h| h.files_dropped(ui, files));
    }
}

/// Turns the input method on while a text field has the focus, and keeps
/// it told where the text is.
fn place_ime(s: &Rc<Shared>) {
    let Some(win) = s.win() else { return };
    let Ok(st) = s.state.try_borrow() else { return };
    let scale = st.ui.scale();
    let want = (st.ui.active.then(|| st.ui.ime_area()).flatten()).map(|r| {
        let [left, top, right, bottom] = layout::px_rect(r, scale);
        PxRect {
            left,
            top,
            right,
            bottom,
        }
    });
    drop(st);
    let had = s.ime.replace(want);
    if had.is_some() != want.is_some() {
        win.set_ime_allowed(want.is_some());
    }
    if let Some(r) = want.filter(|_| want != had) {
        // X input methods open their list below the point they are given
        // and know no area: give them the bottom of the text, not to
        // cover it.
        let top = if cfg!(target_os = "macos") {
            r.top
        } else {
            r.bottom
        };
        win.set_ime_cursor_area(
            PhysicalPosition::new(r.left, top),
            PhysicalSize::new(r.width() as u32, r.height() as u32),
        );
    }
}

/// Whether something has to be repainted that can be.
fn needs_paint(s: &Shared) -> bool {
    s.shown.get()
        && !s.dirty.borrow().is_empty()
        && s.on_screen().viewable
        && s.state.try_borrow().is_ok_and(|st| st.target.is_some())
}

/// Repaints what changed.
fn paint(s: &Rc<Shared>) {
    if !s.shown.get() || (!s.exposed.get() && s.dirty.borrow().is_empty()) {
        return;
    }
    let Some(win) = s.win() else { return };
    // Not on the screen (yet): the display asks when it is.
    if !s.on_screen().viewable {
        return;
    }
    let Ok(mut st) = s.state.try_borrow_mut() else {
        return;
    };
    let st = &mut *st;
    if st.target.is_none() {
        st.target = Target::new(&win);
        s.dirty.borrow_mut().add(None);
    }
    let Some(target) = &mut st.target else {
        return;
    };
    let (w, h) = s.size.get();
    let parts = s.dirty.borrow_mut().take(w, h);
    let exposed = s.exposed.replace(false);
    st.ui.theme = theme::current();
    let (ui, handler) = (&st.ui, st.handler.as_mut());
    let painted = target.frame((w, h), ui.scale(), ui.theme, parts, exposed, |p, clip| {
        ui.paint_all(handler, p, clip)
    });
    if painted > 0 {
        s.frames.set(s.frames.get().wrapping_add(1));
    }
    if trace::on() && painted > 0 {
        trace::record(trace::PAINT_DONE, painted as u32);
    }
}

fn on_event(s: &Rc<Shared>, e: WindowEvent) {
    match e {
        WindowEvent::RedrawRequested => s.exposed.set(true),
        WindowEvent::Resized(z) => {
            let z = (z.width as i32, z.height as i32);
            #[cfg(target_os = "macos")]
            let z = s.win().and_then(|w| native::size(&w)).unwrap_or(z);
            s.now_sized(z);
            if let Some(w) = s.win() {
                s.note_place(&w);
            }
            flush_pending(s);
            place_changed(s, true);
        }
        WindowEvent::Moved(_) => {
            if let Some(w) = s.win() {
                s.note_place(&w);
            }
            place_changed(s, false);
        }
        #[cfg(target_os = "macos")]
        WindowEvent::ScaleFactorChanged { scale_factor, .. }
            if (s.win()).is_some_and(|w| native::stale_scale(&w, scale_factor)) => {}
        WindowEvent::ScaleFactorChanged {
            scale_factor,
            mut inner_size_writer,
        } => {
            let dpi = (scale_factor * 96.0).round().max(1.0) as u32;
            let mut size = s.size.get();
            s.dpi.set(dpi);
            dispatch(s, |ui, _| {
                // Keep the DIP size exact.
                let (w, h) = ui.size;
                ui.dpi = dpi;
                ui.tip_hide();
                size = (ui.to_px(w), ui.to_px(h));
            });
            let _ = inner_size_writer
                .request_inner_size(PhysicalSize::new(size.0 as u32, size.1 as u32));
            if let Some(w) = s.win() {
                s.set_limits(&w);
            }
            s.size.set(size);
            s.pending_layout.set(true);
            s.dirty.borrow_mut().add(None);
            flush_pending(s);
            dispatch(s, |ui, h| {
                ui.tell_place(h, PlaceEvent::Screens);
            });
        }
        WindowEvent::ThemeChanged(t) => now_dark(t == winit::window::Theme::Dark),
        // (X11 does not say whether it was Alt+F4, the title bar or the
        // taskbar, nor does it need to: they are all the user.)
        WindowEvent::CloseRequested => close(s, CloseBy::User),
        WindowEvent::Focused(on) => focused(s, on),
        WindowEvent::ModifiersChanged(m) => {
            let m = native::modifiers(m.state());
            MODS.with(|c| c.set(m));
        }
        WindowEvent::KeyboardInput {
            event,
            is_synthetic: false,
            ..
        } => key(s, &event),
        WindowEvent::Ime(i) => dispatch(s, |ui, _| {
            match i {
                Ime::Preedit(text, cursor) => ui.ime_preedit(&text, cursor),
                Ime::Commit(text) => ui.ime_commit(&text),
                Ime::Enabled | Ime::Disabled => ui.ime_preedit("", None),
            };
        }),
        WindowEvent::CursorMoved { position, .. } => {
            s.pointer.set((position.x, position.y));
            s.moved.set(true);
            if in_client(s) {
                pointer_on(s, true);
            }
            pointer_moved(s);
        }
        WindowEvent::CursorEntered { .. } => pointer_on(s, true),
        // Files dragged by another application, which has the mouse.
        WindowEvent::HoveredFile(_) if s.accept.get() => pointer_on(s, true),
        WindowEvent::HoveredFileCancelled => pointer_on(s, false),
        // Also sent for a motion that leaves the pointer at the same place
        // in the window, because the window moved with it.
        WindowEvent::AxisMotion { .. } if s.drag.get().is_some() => drag_on(s),
        // A motion without a place: winit leaves it out when it is the one
        // of its last motion event, although the pointer was elsewhere
        // since (over a popup, say). A click there would go to the wrong
        // place.
        #[cfg(not(target_os = "macos"))]
        WindowEvent::AxisMotion { .. } if !s.moved.replace(true) => {
            if let Some((x, y)) = native::cursor() {
                let (ox, oy) = s.origin();
                let at = ((x - ox) as f64, (y - oy) as f64);
                if s.pointer.replace(at) != at {
                    pointer_moved(s);
                }
            }
        }
        WindowEvent::CursorLeft { .. } => {
            pointer_on(s, false);
            if s.drag.get().is_none() && !PlatformWin(s.id.get()).has_capture() {
                s.pointer.set((-1.0, -1.0));
                pointer_left(s);
            }
        }
        // Hidden or shown again by way of the Dock, another Space, or the
        // app as a whole: animations stop and go with it.
        #[cfg(target_os = "macos")]
        WindowEvent::Occluded(_) => set_active(s, is_active(s)),
        WindowEvent::MouseInput { state, button, .. } => match (
            native::button(button, state == ElementState::Pressed),
            state,
        ) {
            (WinitButton::Left, ElementState::Pressed) => left_down(s),
            (WinitButton::Left, ElementState::Released) => left_up(s),
            (WinitButton::Right, ElementState::Pressed) => {
                dispatch(s, |ui, h| h.button_down(ui, MouseButton::Right));
            }
            (WinitButton::Right, ElementState::Released) if in_client(s) => {
                let ((ox, oy), (x, y)) = (s.origin(), s.pointer.get());
                let at = (ox + x.floor() as i32, oy + y.floor() as i32);
                dispatch(s, |ui, h| {
                    ui.context_menu_at(h, Some(at));
                });
            }
            _ => {}
        },
        WindowEvent::MouseWheel { delta, .. } => {
            let notches = notches(delta, s.dpi.get() as f32 / 96.0);
            if notches != 0.0 && in_client(s) {
                let (x, y) = pointer_dips(s);
                dispatch(s, |ui, h| {
                    ui.wheel(h, x, y, notches);
                });
            }
        }
        WindowEvent::DroppedFile(path) if s.accept.get() => {
            if let Some(p) = path.to_str() {
                s.files.borrow_mut().push(p.to_string());
            }
            // (Told again by the pointer itself, now that it is free.)
            pointer_on(s, false);
        }
        _ => {}
    }
}

/// Wheel notches (+1 = away from the user). A touch pad may send parts of
/// a notch, or pixels: 40 DIPs of those are one.
fn notches(d: MouseScrollDelta, scale: f32) -> f32 {
    match d {
        MouseScrollDelta::LineDelta(_, y) => y,
        MouseScrollDelta::PixelDelta(p) => p.y as f32 / (40.0 * scale),
    }
}

/// winit says the window got or lost the focus. Both can be wrong:
///
/// - Lost is also said when a program grabs the keyboard: the window
///   manager for a drag of the window or for a shortcut (volume, input
///   language). The focus stays, and Windows would say nothing; only an
///   open menu closes. But if it moves during the grab, nobody says so.
/// - Got is also said when the focus went to the desktop while the pointer
///   is over the window, as when its minimise button is clicked. winit
///   then takes the window for focused and does not say when it really is.
///
/// So the display is asked, and asked again for a short while.
fn focused(s: &Rc<Shared>, on: bool) {
    let really = has_focus(s);
    // winit also says it when the window appears on the screen.
    if s.want_focus.get() && s.shown.get() {
        s.want_focus.set(false);
        if let Some(w) = s.win().filter(|_| !(on && really)) {
            native::activate(&w);
        }
    }
    stop_focus_checks(s);
    let grab = !on
        && native::focused() == Some(s.id.get())
        && really
        && is_active(s)
        && !windows().iter().any(|s| is_open_menu(s));
    if !grab {
        set_active(s, on && really);
    }
    if grab || (on && !really && !s.opts.no_activate) {
        check_focus_in(s, FOCUS_FIRST_MS);
    }
}

fn is_active(s: &Shared) -> bool {
    s.state.try_borrow().is_ok_and(|st| st.ui.active)
}

/// Whether the display has the keyboard focus on the window, whoever may
/// have grabbed the keyboard.
fn has_focus(s: &Shared) -> bool {
    native::focused().is_none_or(|f| f == s.id.get()) && !s.on_screen().minimized
}

fn check_focus_in(s: &Shared, ms: u32) {
    s.focus_ms.set(ms);
    PlatformWin(s.id.get()).set_timer(FOCUS_TIMER, ms, ms / 2);
}

fn stop_focus_checks(s: &Shared) -> u32 {
    PlatformWin(s.id.get()).kill_timer(FOCUS_TIMER);
    s.focus_ms.replace(0)
}

fn check_focus(s: &Rc<Shared>) {
    let ms = stop_focus_checks(s);
    let (is, was) = (has_focus(s), is_active(s));
    if is != was {
        set_active(s, is);
    } else if ms < FOCUS_LAST_MS {
        check_focus_in(s, ms * 2);
    } else if was {
        // The keyboard has been grabbed for long (a locked screen, say).
        set_active(s, false);
    }
}

/// The window is active or inactive now.
fn set_active(s: &Rc<Shared>, on: bool) {
    let (id, was) = (s.id.get(), is_active(s));
    let minimized = !on && PlatformWin(id).is_minimized();
    if on == was {
        // It appeared, or was minimised or restored without the focus.
        return dispatch(s, |ui, _| {
            if minimized {
                ui.minimized();
            } else {
                ui.update_animation();
            }
        });
    }
    let other = if on {
        LEFT_FOR
            .with(Cell::take)
            .and_then(|(from, to)| (to == id).then_some(from))
    } else {
        // The server has moved the focus already.
        MODS.with(|m| m.set(Modifiers::default()));
        let to = native::focused().filter(|&w| w != id && find(w).is_some());
        LEFT_FOR.with(|l| l.set(to.map(|to| (id, to))));
        if PlatformWin(id).has_capture() {
            CAPTURE.with(|c| c.set(0));
            s.pending_capture.set(true);
        }
        to
    };
    dispatch(s, |ui, h| {
        ui.active = on;
        if !on {
            ui.tip_hide();
            ui.leave_field();
        }
        h.activation(ui, on, other.map(WinId::from_raw));
        if minimized {
            ui.minimized();
        } else {
            ui.update_animation();
        }
    });
}

fn key(s: &Rc<Shared>, e: &KeyEvent) {
    let vk = vk_of(
        &e.logical_key,
        &e.key_without_modifiers(),
        e.physical_key,
        e.location,
    );
    if e.state == ElementState::Released {
        // Windows opens a menu on the release of the menu key.
        if vk == VK_APPS {
            dispatch(s, |ui, h| {
                ui.context_menu_at(h, None);
            });
        }
        return;
    }
    if !is_active(s) && has_focus(s) {
        stop_focus_checks(s);
        set_active(s, true);
    }
    let m = modifiers();
    let k = Key {
        vk,
        ctrl: m.ctrl,
        shift: m.shift,
        alt: m.alt,
        repeat: e.repeat,
    };
    let field = (s.state.try_borrow()).is_ok_and(|st| st.ui.focused_field().is_some());
    let (k, then) = native::keys(k, field);
    key_pressed(s, k, e.text.as_deref());
    if let Some(k) = then {
        key_pressed(s, k, None);
    }
}

/// A key went down, which types `text`.
fn key_pressed(s: &Rc<Shared>, k: Key, text: Option<&str>) {
    let (vk, m) = (k.vk, modifiers());
    let field = |s: &Shared| (s.state.try_borrow().ok()).and_then(|st| st.ui.focused_field());
    let before = field(s);
    let mut used = false;
    if vk != 0 {
        dispatch(s, |ui, h| {
            used = ui.key_down(h, k);
            // A text field's selection may have become a caret, which
            // blinks (here and below).
            ui.update_animation();
        });
    }
    if !used && !m.ctrl && vk == VK_F1 + 9 && m.shift {
        dispatch(s, |ui, h| {
            ui.context_menu_at(h, None);
        });
    } else if !used && m.alt && vk == VK_F1 + 3 {
        // Alt+F4: here only when no window manager takes it.
        close(s, CloseBy::User);
    }
    // Like WM_CHAR: after the key, to what had the focus when it went
    // down (Space on a button that opens a field types no space there).
    // Text with Ctrl or Alt is a shortcut (AltGr is neither of them, nor
    // is a Mac's Option key).
    if let Some(t) = text.filter(|_| native::types_text(m)) {
        if before.is_some() && before == field(s) && t.chars().any(|c| !c.is_control()) {
            dispatch(s, |ui, _| {
                ui.text_input(t);
            });
        }
    }
}

// ---- the window's place ----

/// The pointer came onto the window or left it.
fn pointer_on(s: &Rc<Shared>, on: bool) {
    if s.watched.get() && s.over.replace(on) != on {
        let e = if on {
            PlaceEvent::PointerOn
        } else {
            PlaceEvent::PointerOff
        };
        dispatch(s, |ui, h| {
            ui.tell_place(h, e);
        });
    }
}

/// The window is at another place or (`sized`) has another size.
fn place_changed(s: &Rc<Shared>, sized: bool) {
    if !s.watched.get() {
        return;
    }
    let now = s.moving.get();
    if now.is_none() && !sized && s.put.get() == Some(s.origin()) {
        return; // the app did it
    }
    s.moving.set(Some(Moving {
        held: now.is_some_and(|m| m.held) || native::button_held(),
        sized: now.is_some_and(|m| m.sized) || sized,
    }));
    if now.is_none() {
        PlatformWin(s.id.get()).set_timer(PLACE_TIMER, PLACE_MS, PLACE_MS / 2);
    }
}

fn check_place(s: &Rc<Shared>) {
    let held = native::button_held();
    let Some(m) = s.moving.get().filter(|_| !held) else {
        // (Still dragged: again after the same time.)
        if let Some(m) = s.moving.get() {
            s.moving.set(Some(Moving { held: true, ..m }));
        }
        return;
    };
    s.moving.set(None);
    PlatformWin(s.id.get()).kill_timer(PLACE_TIMER);
    let elsewhere = s.put.get() != Some(s.origin());
    if elsewhere {
        // (Coming back to where the app once put it is news again.)
        s.put.set(None);
    }
    if m.held || m.sized || elsewhere {
        dispatch(s, |ui, h| {
            ui.tell_place(h, PlaceEvent::Moved { by_user: m.held });
        });
    }
}

// ---- the pointer ----

fn in_client(s: &Shared) -> bool {
    let ((x, y), (w, h)) = (s.pointer.get(), s.size.get());
    x >= 0.0 && y >= 0.0 && x < w as f64 && y < h as f64
}

/// The pointer in client DIPs.
fn pointer_dips(s: &Shared) -> (f32, f32) {
    let ((x, y), scale) = (s.pointer.get(), s.dpi.get() as f32 / 96.0);
    // Whole pixels, as Windows reports them.
    (x.floor() as f32 / scale, y.floor() as f32 / scale)
}

/// What is under the pointer.
fn hit(s: &Rc<Shared>) -> HitArea {
    if PlatformWin(s.id.get()).has_capture() {
        return HitArea::Client;
    }
    let (w, h) = s.size.get();
    let (x, y) = s.pointer.get();
    let Ok(mut st) = s.state.try_borrow_mut() else {
        return HitArea::Client;
    };
    let st = &mut *st;
    s.origin_stub.set(Some((0, 0)));
    let a = st.ui.hit_area(
        st.handler.as_mut(),
        s.opts.resize,
        s.zoomed.get(),
        (x.floor() as i32, y.floor() as i32),
        px(0, 0, w, h),
    );
    s.origin_stub.set(None);
    a
}

fn pointer_moved(s: &Rc<Shared>) {
    if s.drag.get().is_some() {
        return drag_on(s);
    }
    if let Some((a, from)) = s.pressed_frame.take() {
        return drag_begin(s, a, from);
    }
    if !in_client(s) && !PlatformWin(s.id.get()).has_capture() {
        return pointer_left(s);
    }
    let a = hit(s);
    let (x, y) = pointer_dips(s);
    let (mut text, mut slide) = (false, false);
    if a == HitArea::Client {
        s.inside.set(true);
        dispatch(s, |ui, h| {
            ui.pointer_moved(h, x, y);
            text = ui.over_field(x, y);
            slide = ui.over_slide(x, y);
        });
    } else if a == HitArea::Caption {
        let mut tip = false;
        dispatch(s, |ui, h| tip = ui.caption_moved(h, x, y));
        s.inside.set(tip);
    } else {
        pointer_left(s);
    }
    let icon = match a {
        HitArea::Client if slide => CursorIcon::EwResize,
        HitArea::Client if text => CursorIcon::Text,
        HitArea::Client | HitArea::Caption => CursorIcon::Default,
        HitArea::Left | HitArea::Right => CursorIcon::EwResize,
        HitArea::Top | HitArea::Bottom => CursorIcon::NsResize,
        HitArea::TopLeft | HitArea::BottomRight => CursorIcon::NwseResize,
        HitArea::TopRight | HitArea::BottomLeft => CursorIcon::NeswResize,
    };
    if s.icon.replace(icon) != icon {
        if let Some(w) = s.win() {
            w.set_cursor(icon);
        }
    }
}

fn pointer_left(s: &Rc<Shared>) {
    if s.inside.replace(false) {
        dispatch(s, |ui, h| ui.pointer_left(h));
    }
}

fn left_down(s: &Rc<Shared>) {
    if !s.opts.no_activate && !is_active(s) {
        if let Some(w) = s.win().filter(|_| !native::has_wm()) {
            native::activate(&w);
        }
        check_focus_in(s, FOCUS_FIRST_MS);
    }
    let a = hit(s);
    if a != HitArea::Client {
        let ((ox, oy), (x, y)) = (s.origin(), s.pointer.get());
        let from = (ox + x.floor() as i32, oy + y.floor() as i32);
        s.pressed_frame.set(Some((a, from)));
        return dispatch(s, |ui, h| {
            ui.tip_hide();
            h.button_down(ui, MouseButton::Left);
        });
    }
    let dbl = CLICKS.with(|c| {
        c.borrow_mut()
            .press(Instant::now(), s.id.get(), s.pointer.get())
    });
    let (x, y) = pointer_dips(s);
    dispatch(s, |ui, h| {
        ui.field_press(x, y);
        // As on Windows, where the second press is a message of its own.
        if !dbl {
            h.button_down(ui, MouseButton::Left);
        }
        ui.left_down(h, x, y, dbl);
        ui.update_animation();
    });
}

fn left_up(s: &Rc<Shared>) {
    s.pressed_frame.set(None);
    if s.drag.get().is_some() {
        drag_on(s);
        s.drag.set(None);
        return dispatch(s, |ui, h| {
            ui.tell_place(h, PlaceEvent::Moved { by_user: true });
        });
    }
    if in_client(s) || PlatformWin(s.id.get()).has_capture() {
        let (x, y) = pointer_dips(s);
        dispatch(s, |ui, h| {
            ui.left_up(h, x, y);
            ui.update_animation();
        });
        if !in_client(s) {
            pointer_left(s);
        }
    }
}

/// The caption or an edge is being dragged, from this screen point.
fn drag_begin(s: &Rc<Shared>, area: HitArea, from: (i32, i32)) {
    pointer_left(s);
    dispatch(s, |ui, _| ui.tip_hide());
    let Some(w) = s.win() else { return };
    if s.opts.no_activate || !native::drag(&w, area) {
        let rect = PlatformWin(s.id.get()).rect();
        s.drag.set(Some(Drag { area, from, rect }));
        drag_on(s);
    }
}

/// Follows the pointer in a drag done here.
fn drag_on(s: &Rc<Shared>) {
    let (Some(d), Some(w), Some(at)) = (s.drag.get(), s.win(), native::cursor()) else {
        return;
    };
    let by = (at.0 - d.from.0, at.1 - d.from.1);
    let r = dragged(d.area, d.rect, by, s.min_px());
    let size = (r.width(), r.height());
    let resized = (size != s.size.get()).then_some(size);
    native::place(&w, (r.left, r.top), resized);
    if resized.is_some() {
        s.now_sized(size);
        flush_pending(s);
    }
}

// ---------------------------------------------------------------------------
// Tooltip: one drawn popup per thread
// ---------------------------------------------------------------------------

mod tooltip {
    use super::*;

    struct Tip {
        win: Rc<WinitWindow>,
        owner: u64,
        text: String,
        dpi: u32,
        target: Option<Target>,
        visible: bool,
        dirty: bool,
        exposed: bool,
        size: (i32, i32),
        /// Where it was last put and the shape of its window.
        shown: TipShown,
        /// The work area it must stay in, since it became visible.
        area: Option<PxRect>,
    }

    thread_local! {
        static TIP: RefCell<Option<Tip>> = const { RefCell::new(None) };
    }

    fn style() -> TextStyle {
        TextStyle::role(theme::Font::Tooltip).no_ellipsis()
    }

    fn create() -> Option<Tip> {
        let a = WinitWindow::default_attributes()
            .with_decorations(false)
            .with_visible(false)
            .with_inner_size(PhysicalSize::new(10u32, 10u32));
        let win = create_native(native::tip_attributes(a))?;
        Some(Tip {
            target: Target::new(&win),
            win,
            owner: 0,
            text: String::new(),
            dpi: 96,
            visible: false,
            dirty: false,
            exposed: false,
            size: (0, 0),
            shown: TipShown::default(),
            area: None,
        })
    }

    pub(super) fn show(owner: u64, text: &str, anchor: TipAnchor, dpi: u32) {
        let (tw, _) = gfx::measure(text, &style());
        let tb = layout::tip_box(tw, anchor, dpi);
        TIP.with(|t| {
            let mut t = t.borrow_mut();
            if t.is_none() {
                *t = create();
            }
            let Some(t) = t.as_mut() else { return };
            let changed = t.text != text || t.dpi != dpi || !t.visible;
            if !t.visible {
                // (Asks the server: not at every move of the pointer.)
                let (px, py) = anchor.point(dpi);
                t.area = super::work_area_at(px, py);
            }
            let tb = tb.within(t.area, anchor, dpi);
            if t.text != text {
                t.text.clear();
                t.text.push_str(text);
            }
            t.owner = owner;
            t.dpi = dpi;
            // (move, reshape): a tip following the pointer is mostly only
            // moved.
            let (moved, reshape) = t.shown.place(changed, tb);
            if !moved {
                return;
            }
            t.dirty |= changed;
            if reshape && !native::shape_tip(&t.win, tb.w, tb.h, tb.corner) {
                t.shown.region_failed();
            }
            let size = (tb.w, tb.h);
            let resized = (t.size != size).then_some(size);
            t.size = size;
            native::place(&t.win, (tb.x, tb.y), resized);
            if !t.visible {
                t.visible = true;
                native::set_visible(&t.win, true, false);
            }
        });
    }

    pub(super) fn hide(owner: u64) {
        TIP.with(|t| {
            if let Some(t) = t.borrow_mut().as_mut() {
                if t.visible && t.owner == owner {
                    t.visible = false;
                    t.shown.hidden();
                    native::set_visible(&t.win, false, false);
                }
            }
        });
    }

    pub(super) fn theme_changed() {
        TIP.with(|t| {
            if let Some(t) = t.borrow_mut().as_mut() {
                t.dirty = true;
            }
        });
    }

    /// The display lost the window's picture (if `id` is the tooltip's).
    pub(super) fn exposed(id: u64) {
        TIP.with(|t| {
            if let Some(t) = t.borrow_mut().as_mut() {
                t.exposed |= u64::from(t.win.id()) == id;
            }
        });
    }

    pub(super) fn paint() {
        TIP.with(|t| {
            let mut t = t.borrow_mut();
            let Some(t) = t.as_mut() else { return };
            if !t.visible || !(t.dirty || t.exposed) || !native::viewable(&t.win) {
                return;
            }
            let Some(target) = &mut t.target else { return };
            let parts = if t.dirty { None } else { Some(Vec::new()) };
            let (scale, th) = (t.dpi as f32 / 96.0, theme::current());
            let text = &t.text;
            target.frame(t.size, scale, th, parts, t.exposed, |p, r| {
                let r = *r;
                p.fill_rect(r, th.c(C::TipBorder));
                p.fill_round(r, 3.0, th.g(G::Tip));
                p.stroke_round(r, 3.0, th.c(C::TipBorder));
                p.text(
                    text,
                    Rect::new(r.l + 7.0, r.t, r.r - 6.0, r.b),
                    &style(),
                    th.c(C::TipText),
                );
            });
            (t.dirty, t.exposed) = (false, false);
        });
    }
}

#[cfg(test)]
#[path = "window_winit_tests.rs"]
mod tests;
