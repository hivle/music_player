//! The portable half of a window: [`Ui`] (the widget tree, hover / press /
//! focus, tooltip timing, animation-timer bookkeeping, invalidation) and
//! the app's [`Handler`]. The same code runs on every window backend
//! ([`crate::window`] re-exports all of it).
//!
//! # The platform interface
//!
//! `Ui` does nothing native itself. It holds a `PlatformWin`: a small
//! `Copy` handle to the native window, defined by the backend
//! (`window.rs` on Windows: an `HWND`; `window_winit.rs` elsewhere: the
//! winit window's id) and chosen at compile time, so every call is a
//! direct call. A backend provides, with exactly these names
//! (all `pub(crate)`, all cheap, none calling back into `Ui`):
//!
//! | method | what it does |
//! |---|---|
//! | `null()`, `is_null()` | the handle of no window (before creation, after destruction) |
//! | `id()` | the [`WinId`] |
//! | `invalidate(Option<PxRect>)` | repaint the client area, or part of it (client px) |
//! | `set_size(w, h)` | resize (px), also a fixed-size window |
//! | `move_to(x, y)` | move (screen px) |
//! | `rect()` | the window rectangle (screen px) |
//! | `client_origin()` | the client area's top-left (screen px) |
//! | `client_size()` | the client area's size (px) |
//! | `cursor_pos()` | the pointer (screen px) |
//! | `show(activate)`, `hide()`, `minimize()`, `restore_and_focus()` | visibility |
//! | `request_close()` | ask to close, asynchronously (→ `Handler::close`, `CloseBy::Program`) |
//! | `set_topmost(on)` | always on top |
//! | `focus()` | keyboard focus to the window itself (away from a child control) |
//! | `is_visible()`, `is_minimized()`, `is_cloaked()` | state queries (cloaked: shown, but on another virtual desktop) |
//! | `normal_rect()` | the restored rectangle while minimised / maximised |
//! | `work_area()` | the work area of the window's monitor |
//! | `set_timer(id, ms, tolerance_ms)`, `kill_timer(id)` | repeating timers → `Ui::timer_fired` |
//! | `capture()`, `release_capture()`, `has_capture()` | mouse capture; `release_capture` only releases this window's |
//! | `tip_show(text, TipAnchor, dpi)`, `tip_hide()` | the tooltip popup (one per thread; `tip_hide` only hides this window's) |
//! | `accept_files(on)` | file drops → `Ui::files_dropped` |
//! | `watch_place(on)` | the window's place, the monitors and the pointer on it → `Handler::place` |
//!
//! and the free function `modifiers()` (Ctrl / Shift / Alt now).
//!
//! In the other direction the backend turns native input into calls of
//! the `pub(crate)` dispatch methods at the end of this file
//! (`pointer_moved`, `left_down`, `key_down`, `timer_fired`,
//! `context_menu_at`, `resized`, `paint_all`, `hit_area` …) with its
//! handler, and calls `dispatch_events` after each. It keeps `dpi`,
//! `size`, `theme` and `active` up to date (they are `pub(crate)`
//! fields), owns the drawing target, and decides what a re-entrant
//! native call may do. Where text fields are own-drawn
//! ([`crate::textfield`]) it also forwards typed text and IME events to
//! `text_input`, `ime_preedit` and `ime_commit`, and tells `field_press`
//! about a press before `left_down`.
//!
//! Timers: ids below [`USER_TIMER_BASE`] are `Ui`'s own (animation,
//! tooltip delay, the 1 s probe of a cloaked window); the backend passes
//! every timer it gets to `timer_fired`.

use std::any::Any;
use std::time::Instant;

use crate::geom::Rect;
use crate::keys::VK_TAB;
use crate::layout::{self, TipAnchor};
use crate::paint::Painter;
#[cfg(not(windows))]
use crate::textfield::TextField;
use crate::theme::{self, Theme};
use crate::widget::{Cx, Event, Key, TipPlace, Widget, WidgetId};
use crate::window::PlatformWin;

// ---------------------------------------------------------------------------
// Plain types of the public API
// ---------------------------------------------------------------------------

/// Identifies a native window (an owner for another window or a dialog,
/// the window that took the activation). On Windows it is the `HWND`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WinId(u64);

impl WinId {
    /// From the platform's raw handle value.
    pub fn from_raw(raw: u64) -> WinId {
        WinId(raw)
    }

    /// The platform's raw handle value.
    pub fn raw(self) -> u64 {
        self.0
    }
}

/// A rectangle in whole pixels (screen or client), edges as Win32's `RECT`:
/// `right` and `bottom` are exclusive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PxRect {
    /// Left edge.
    pub left: i32,
    /// Top edge.
    pub top: i32,
    /// Right edge (exclusive).
    pub right: i32,
    /// Bottom edge (exclusive).
    pub bottom: i32,
}

impl PxRect {
    /// Width.
    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    /// Height.
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    /// Whether the point is inside.
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

/// A monitor, and what is at its edges.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Monitor {
    /// All of it (screen pixels).
    pub rect: PxRect,
    /// The part that bars leave free.
    pub work: PxRect,
    /// It among the others in a system where neighbours touch. (That is
    /// `rect`, except on Macs with screens of different resolutions, whose
    /// pixels have gaps between them.)
    pub desk: PxRect,
    /// Edges that have a bar although `work` reaches them: one that hides
    /// until the pointer is there.
    pub bars: Bars,
}

/// Edges with a hidden bar ([`Monitor::bars`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bars {
    /// At the top edge.
    pub top: bool,
    /// At the left edge.
    pub left: bool,
    /// At the right edge.
    pub right: bool,
}

/// What a window hears after [`Ui::watch_place`] ([`Handler::place`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceEvent {
    /// The pointer came onto the window: any part of it, also with files
    /// dragged along, where the system says so.
    PointerOn,
    /// The pointer left the window, or went over a native control in it.
    PointerOff,
    /// The window let go of the mouse: a slider, a scroll bar or a drag
    /// ended.
    Released,
    /// The window is at another place or has another size. Said when that is
    /// over, not at each step.
    Moved {
        /// The user dragged it (else the app or the system moved it).
        by_user: bool,
    },
    /// Monitors, the bars on them or the window's scale changed.
    Screens,
    /// The user minimises the window, by other ways than a button of ours:
    /// the taskbar, the system menu, a key of Windows, Cmd+M. (X11 tells
    /// nothing of it.) Said without [`Ui::watch_place`] too. Answer true to
    /// keep it.
    Minimize,
    /// Windows minimised it without asking ("Show desktop"). Said without
    /// [`Ui::watch_place`] too.
    Minimized,
}

/// The modifier keys held down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    /// Ctrl.
    pub ctrl: bool,
    /// Shift.
    pub shift: bool,
    /// Alt.
    pub alt: bool,
}

/// A mouse button, for [`Handler::button_down`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    /// The left button.
    Left,
    /// The right button.
    Right,
}

// ---------------------------------------------------------------------------
// Window options and handler
// ---------------------------------------------------------------------------

/// How the window can be resized by its edges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resize {
    /// Fixed size (only `Ui::set_size`).
    None,
    /// Height only (top / bottom edges and the size grip).
    Vertical,
    /// Both directions.
    Both,
}

/// What a client point is, for the window's hit test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    /// Normal client area (widgets).
    Client,
    /// Drags the window.
    Caption,
    /// Size grip (bottom-right corner).
    Grip,
}

/// How to create a window.
#[derive(Clone, Debug)]
pub struct WindowOptions {
    /// Taskbar / Alt+Tab title.
    pub title: String,
    /// Size in DIPs (scaled by the DPI of the monitor it lands on).
    pub size: (f32, f32),
    /// Screen position in physical pixels; `None` = centred on the primary
    /// work area.
    pub pos: Option<(i32, i32)>,
    /// Owner window (stays above it, minimises with it, no taskbar button).
    pub owner: Option<WinId>,
    /// Edge resizing.
    pub resize: Resize,
    /// Minimum size in DIPs.
    pub min_size: (f32, f32),
    /// Always on top.
    pub topmost: bool,
    /// No taskbar button (tool window).
    pub tool: bool,
    /// Starts without a taskbar button ([`Window::set_skip_taskbar`]).
    ///
    /// [`Window::set_skip_taskbar`]: crate::window::Window::set_skip_taskbar
    pub skip_taskbar: bool,
    /// A click in it does not activate it (a menu: its owner keeps the
    /// keyboard and forwards keys).
    pub no_activate: bool,
    /// End the event loop when this window is destroyed.
    pub quit_on_close: bool,
}

impl Default for WindowOptions {
    fn default() -> Self {
        WindowOptions {
            title: String::new(),
            size: (320.0, 240.0),
            pos: None,
            owner: None,
            resize: Resize::None,
            min_size: (80.0, 24.0),
            topmost: false,
            tool: false,
            skip_taskbar: false,
            no_activate: false,
            quit_on_close: false,
        }
    }
}

/// Who asks a window to close ([`Handler::close`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseBy {
    /// Its user: Alt+F4, the window manager's close button, the system
    /// menu, the taskbar (macOS: Cmd+W, the red button). A question may be
    /// asked.
    User,
    /// A program: [`Ui::close`], and on Windows a bare `WM_CLOSE`
    /// (`taskkill`, an installer), where nobody may be there to answer.
    /// (On X11 these come as signals, not to the window.)
    Program,
}

/// The app side of a window. Every method has a default.
pub trait Handler: Any {
    /// Client size changed (create, resize, DPI change): place widgets.
    fn layout(&mut self, _ui: &mut Ui, _w: f32, _h: f32) {}
    /// Paints what lies under the widgets (backgrounds, lists).
    fn paint(&mut self, _ui: &Ui, _p: &mut Painter) {}
    /// Paints over the widgets (window border, popups drawn in-window).
    fn paint_over(&mut self, _ui: &Ui, _p: &mut Painter) {}
    /// A widget event.
    fn event(&mut self, _ui: &mut Ui, _e: Event) {}
    /// Hit test of a client point not decided by a widget; `None` = default
    /// (caption).
    fn hit_test(&mut self, _ui: &Ui, _x: f32, _y: f32) -> Option<Hit> {
        None
    }
    /// A key nobody else used. Return true if handled.
    fn key(&mut self, _ui: &mut Ui, _key: Key) -> bool {
        false
    }
    /// The right button was released in the window (client area or
    /// caption), or the menu key was pressed. `screen` = where to show a
    /// menu (px); `at` = client DIPs (`None` from the keyboard); `widget`
    /// under it. Return true if handled (else the system menu shows, where
    /// there is one).
    fn context_menu(
        &mut self,
        _ui: &mut Ui,
        _screen: (i32, i32),
        _at: Option<(f32, f32)>,
        _widget: Option<WidgetId>,
    ) -> bool {
        false
    }
    /// Mouse events on areas that are not widgets (lists the handler paints
    /// itself). `kind`: down / up / move / double / leave; return true to
    /// capture the mouse until the button is released.
    fn mouse(&mut self, _ui: &mut Ui, _m: MouseEvent) -> bool {
        false
    }
    /// A mouse button went down anywhere in the window — on a widget, on
    /// the handler's own area, on the caption or a resize edge — before
    /// anything else sees the press (which is then handled as usual). For
    /// "a click elsewhere closes the menu".
    fn button_down(&mut self, _ui: &mut Ui, _button: MouseButton) {}
    /// Wheel over a non-widget area. Return true if used.
    fn wheel(&mut self, _ui: &mut Ui, _x: f32, _y: f32, _notches: f32) -> bool {
        false
    }
    /// The window became the active (foreground) window or stopped being
    /// it. `other` = the window on the other side of the change (the one
    /// activated instead, or the one deactivated), when it is known and
    /// belongs to this process.
    fn activation(&mut self, _ui: &mut Ui, _active: bool, _other: Option<WinId>) {}
    /// Files or folders were dropped on the window (after
    /// [`Ui::accept_files`]); one call per drop, absolute paths. A name
    /// that is not valid Unicode is left out.
    fn files_dropped(&mut self, _ui: &mut Ui, _paths: Vec<String>) {}
    /// A key, before Tab and the focused widget get it: what is open over
    /// the window (a menu) has the arrows, not the list under it. True if
    /// used.
    fn key_first(&mut self, _ui: &mut Ui, _k: Key) -> bool {
        false
    }
    /// Animation tick (when requested with [`Ui::start_animation`]).
    fn tick(&mut self, _ui: &mut Ui, _dt: f32) {}
    /// The animation ticks began, or ended: because nobody wants them any
    /// more, or because the window was hidden, minimised or cloaked (they
    /// come back with it). For what must run only along with them.
    fn animation(&mut self, _ui: &mut Ui, _running: bool) {}
    /// A timer set with [`Ui::set_timer`] fired.
    fn timer(&mut self, _ui: &mut Ui, _id: usize) {}
    /// The visible theme changed (already repainting).
    fn theme_changed(&mut self, _ui: &mut Ui) {}
    /// Something about the window's place or the pointer on it changed (only
    /// after [`Ui::watch_place`], but for the last two). The answer counts for
    /// [`PlaceEvent::Minimize`] alone.
    fn place(&mut self, _ui: &mut Ui, _e: PlaceEvent) -> bool {
        false
    }
    /// The window was asked to close. Return true to destroy.
    fn close(&mut self, _ui: &mut Ui, _by: CloseBy) -> bool {
        true
    }
    /// The window is being destroyed.
    fn destroyed(&mut self, _ui: &mut Ui) {}
    /// Raw message hook (Windows only), called first for every message.
    /// `Some` = handled. For native child controls (the search EDIT);
    /// everything else has a portable hook above.
    #[cfg(windows)]
    fn message(
        &mut self,
        _ui: &mut Ui,
        _msg: u32,
        _wp: windows::Win32::Foundation::WPARAM,
        _lp: windows::Win32::Foundation::LPARAM,
    ) -> Option<windows::Win32::Foundation::LRESULT> {
        None
    }
}

/// A mouse event on a non-widget area.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MouseEvent {
    /// Left button down.
    Down(f32, f32),
    /// Left button double click.
    Double(f32, f32),
    /// Left button up.
    Up(f32, f32),
    /// Moved (hover, or drag while captured).
    Move(f32, f32),
    /// Left the window.
    Leave,
}

/// What a point of the window does to the window itself: the answer of
/// `Ui::hit_area`, which a backend maps to its own move / resize calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HitArea {
    Client,
    Caption,
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

// ---------------------------------------------------------------------------
// Ui: window state visible to handlers
// ---------------------------------------------------------------------------

pub(crate) const TIMER_ANIM: usize = 1;
pub(crate) const TIMER_TIP: usize = 2;
pub(crate) const TIMER_PROBE: usize = 3;
/// First timer id available to [`Ui::set_timer`].
pub const USER_TIMER_BASE: usize = 100;

/// The window state a [`Handler`] works with: widgets, size, DPI,
/// invalidation, timers.
pub struct Ui {
    pub(crate) plat: PlatformWin,
    pub(crate) dpi: u32,
    pub(crate) size: (f32, f32),
    widgets: Vec<Box<dyn Widget>>,
    hover: Option<WidgetId>,
    pressed: Option<WidgetId>,
    focus: Option<WidgetId>,
    handler_capture: bool,
    show_focus: bool,
    pub(crate) active: bool,
    events: Vec<Event>,
    tip_widget: Option<WidgetId>,
    tip_visible: bool,
    anim_requested: bool,
    /// Period the handler asked for ([`Ui::tick_after`]); 0 = frame rate.
    anim_ms: u32,
    timer_on: bool,
    /// What the handler was told last ([`Handler::animation`]).
    timer_told: bool,
    /// Period of the running animation timer.
    timer_ms: u32,
    probe_on: bool,
    /// The handler hears [`PlaceEvent`]s.
    pub(crate) watched: bool,
    /// See [`Ui::set_concealed`].
    concealed: bool,
    /// See [`Ui::set_flush_top`].
    flush_top: bool,
    last_tick: Instant,
    pub(crate) theme: Theme,
}

impl Ui {
    pub(crate) fn new() -> Ui {
        Ui {
            plat: PlatformWin::null(),
            dpi: 96,
            size: (0.0, 0.0),
            widgets: Vec::new(),
            hover: None,
            pressed: None,
            focus: None,
            handler_capture: false,
            show_focus: false,
            active: false,
            events: Vec::new(),
            tip_widget: None,
            tip_visible: false,
            anim_requested: false,
            anim_ms: 0,
            timer_on: false,
            timer_told: false,
            timer_ms: 0,
            probe_on: false,
            watched: false,
            concealed: false,
            flush_top: false,
            last_tick: Instant::now(),
            theme: theme::current(),
        }
    }

    /// The window's id (an owner for popups and dialogs).
    pub fn id(&self) -> WinId {
        self.plat.id()
    }

    /// Current DPI.
    pub fn dpi(&self) -> u32 {
        self.dpi
    }

    /// Pixels per DIP.
    pub fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    /// DIPs → whole pixels.
    pub fn to_px(&self, dips: f32) -> i32 {
        layout::to_px(dips, self.dpi)
    }

    /// Client size in DIPs.
    pub fn size(&self) -> (f32, f32) {
        self.size
    }

    /// The theme the window draws with.
    pub fn theme(&self) -> Theme {
        self.theme
    }

    /// Whether this is the active (foreground) window.
    pub fn active(&self) -> bool {
        self.active
    }

    /// Adds a widget; returns its id.
    pub fn add<W: Widget>(&mut self, mut w: W) -> WidgetId {
        let id = WidgetId(self.widgets.len() as u32);
        w.base_mut().id = Some(id);
        let b = w.paint_bounds();
        self.widgets.push(Box::new(w));
        self.invalidate_rect(b);
        self.update_animation();
        id
    }

    /// The widget, downcast to its type.
    pub fn get<W: Widget>(&self, id: WidgetId) -> Option<&W> {
        self.widgets.get(id.0 as usize)?.as_any().downcast_ref()
    }

    /// The first widget of this type.
    pub fn find<W: Widget>(&self) -> Option<WidgetId> {
        self.widgets
            .iter()
            .position(|w| w.as_any().is::<W>())
            .map(|i| WidgetId(i as u32))
    }

    /// Changes a widget and repaints it (old and new bounds).
    pub fn update<W: Widget, R>(&mut self, id: WidgetId, f: impl FnOnce(&mut W) -> R) -> Option<R> {
        let w = self.widgets.get_mut(id.0 as usize)?;
        let before = w.paint_bounds();
        let was = (w.base().visible, w.base().enabled);
        let r = f(w.as_any_mut().downcast_mut()?);
        let after = w.paint_bounds();
        let (visible, enabled) = (w.base().visible, w.base().enabled);
        // Always asked, so the widget's record of what it showed stays true.
        let changed = w.changed_area();
        let dirty = layout::dirty_area(before, after, was == (visible, enabled), changed);
        self.invalidate_rect(dirty);
        if !visible || !enabled {
            if self.hover == Some(id) {
                self.set_hover(None);
            }
            if self.pressed == Some(id) {
                self.cancel_press();
            }
        }
        self.update_animation();
        Some(r)
    }

    /// Like [`Ui::update`] but repaints nothing: for a change whose
    /// visible area the caller knows to be smaller than the widget (call
    /// [`Ui::invalidate_rect`] with it). The widget's rectangle, visibility
    /// and enabled state must not change.
    pub fn update_quiet<W: Widget, R>(
        &mut self,
        id: WidgetId,
        f: impl FnOnce(&mut W) -> R,
    ) -> Option<R> {
        let w = self.widgets.get_mut(id.0 as usize)?;
        let r = f(w.as_any_mut().downcast_mut()?);
        self.update_animation();
        Some(r)
    }

    /// Where a widget is.
    pub fn rect(&self, id: WidgetId) -> Option<Rect> {
        self.widgets.get(id.0 as usize).map(|w| w.base().rect)
    }

    /// Moves a widget.
    pub fn set_rect(&mut self, id: WidgetId, r: Rect) {
        if let Some(w) = self.widgets.get_mut(id.0 as usize) {
            let before = w.paint_bounds();
            w.base_mut().rect = r;
            let after = w.paint_bounds();
            self.invalidate_rect(before.union(&after));
        }
    }

    /// Shows or hides a widget.
    pub fn set_visible(&mut self, id: WidgetId, v: bool) {
        if let Some(w) = self.widgets.get_mut(id.0 as usize) {
            if w.base().visible != v {
                w.base_mut().visible = v;
                let b = w.paint_bounds();
                self.invalidate_rect(b);
                if !v && self.hover == Some(id) {
                    self.set_hover(None);
                }
                self.update_animation();
            }
        }
    }

    /// Enables or disables a widget.
    pub fn set_enabled(&mut self, id: WidgetId, e: bool) {
        if let Some(w) = self.widgets.get_mut(id.0 as usize) {
            if w.base().enabled != e {
                w.base_mut().enabled = e;
                let b = w.paint_bounds();
                self.invalidate_rect(b);
                if !e && self.hover == Some(id) {
                    self.set_hover(None);
                }
            }
        }
    }

    /// The top-most visible widget at a point.
    pub fn widget_at(&self, x: f32, y: f32) -> Option<WidgetId> {
        let y = self.reach(y);
        self.widgets
            .iter()
            .rposition(|w| w.base().visible && w.hit_test(x, y))
            .map(|i| WidgetId(i as u32))
    }

    /// The widget under the pointer.
    pub fn hovered(&self) -> Option<WidgetId> {
        self.hover
    }

    /// Repaints the whole window.
    pub fn invalidate(&self) {
        self.plat.invalidate(None);
    }

    /// Repaints part of the window (DIPs).
    pub fn invalidate_rect(&self, r: Rect) {
        if r.is_empty() || self.plat.is_null() {
            return;
        }
        let s = self.scale();
        let [left, top, right, bottom] = layout::px_rect(r, s);
        self.plat.invalidate(Some(PxRect {
            left,
            top,
            right,
            bottom,
        }));
    }

    /// Resizes the window (DIPs); works for fixed-size windows too.
    pub fn set_size(&mut self, w: f32, h: f32) {
        let (pw, ph) = (self.to_px(w), self.to_px(h));
        self.plat.set_size(pw, ph);
    }

    /// The smallest size (DIPs) the user can give the window from now on; it
    /// does not change the size it has.
    pub fn set_min_size(&mut self, w: f32, h: f32) {
        self.plat.set_min_size(w, h);
    }

    /// The window rectangle in screen pixels.
    pub fn window_rect(&self) -> PxRect {
        self.plat.rect()
    }

    /// A client point (DIPs) in screen pixels.
    pub fn client_to_screen(&self, x: f32, y: f32) -> (i32, i32) {
        let s = self.scale();
        let (ox, oy) = self.plat.client_origin();
        (ox + (x * s).round() as i32, oy + (y * s).round() as i32)
    }

    /// The work area (screen pixels, without the taskbar) of the monitor
    /// the window is on.
    pub fn work_area(&self) -> Option<PxRect> {
        self.plat.work_area()
    }

    /// The window's restored rectangle in screen pixels, also while it is
    /// minimised or maximised.
    pub fn normal_rect(&self) -> Option<PxRect> {
        self.plat.normal_rect()
    }

    /// Moves the window (screen pixels).
    pub fn move_to(&self, x: i32, y: i32) {
        self.plat.move_to(x, y);
    }

    /// Shows the window.
    pub fn show(&self, activate: bool) {
        self.plat.show(activate);
    }

    /// Hides the window.
    pub fn hide(&self) {
        self.plat.hide();
    }

    /// Minimises the window.
    pub fn minimize(&self) {
        self.plat.minimize();
    }

    /// Whether the window is minimised.
    pub fn is_minimized(&self) -> bool {
        self.plat.is_minimized()
    }

    /// Restores the window if it is minimised and brings it to the front.
    pub fn restore_and_focus(&self) {
        self.plat.restore_and_focus();
    }

    /// Gives the keyboard focus to the window itself (taking it from a
    /// native child control such as the search field).
    pub fn focus_window(&self) {
        self.plat.focus();
    }

    /// Asks the window to close ([`CloseBy::Program`]). Posted, so it is safe
    /// from inside a handler.
    pub fn close(&self) {
        self.plat.request_close();
    }

    /// Always on top on / off.
    pub fn set_topmost(&self, on: bool) {
        self.plat.set_topmost(on);
    }

    /// Lets files be dropped on the window ([`Handler::files_dropped`]).
    pub fn accept_files(&self, on: bool) {
        self.plat.accept_files(on);
    }

    /// Tells the handler from now on where the window and the pointer are
    /// ([`Handler::place`]), or no more. Nothing is hooked or asked for
    /// without it.
    pub fn watch_place(&mut self, on: bool) {
        if std::mem::replace(&mut self.watched, on) != on {
            self.plat.watch_place(on);
        }
    }

    /// The app has put the window where nobody sees it (all but a strip):
    /// animations stop as in a minimised window, until it says otherwise.
    pub fn set_concealed(&mut self, on: bool) {
        if std::mem::replace(&mut self.concealed, on) != on {
            if on {
                self.tip_hide();
            }
            self.update_animation();
        }
    }

    /// See [`Ui::set_concealed`].
    pub fn is_concealed(&self) -> bool {
        self.concealed
    }

    /// The window stands against the top of the screen and is to stay there:
    /// its top edge does not resize it. A pointer thrown against the edge
    /// of the screen is on the title bar's buttons then, or drags the window.
    pub fn set_flush_top(&mut self, on: bool) {
        self.flush_top = on;
    }

    /// The outermost line of a window [flush with the top](Self::set_flush_top)
    /// is its border: what is right below it is meant.
    fn reach(&self, y: f32) -> f32 {
        if self.flush_top && (0.0..1.0).contains(&y) {
            1.0
        } else {
            y
        }
    }

    /// The mouse belongs to something in the window until its button is
    /// released: a slider, a scroll bar, rows being dragged.
    pub fn is_captured(&self) -> bool {
        self.pressed.is_some() || self.handler_capture
    }

    /// The modifier keys held down now.
    pub fn modifiers(&self) -> Modifiers {
        crate::window::modifiers()
    }

    /// Starts a one-shot or repeating app timer: [`Handler::timer`] gets
    /// `id` (≥ [`USER_TIMER_BASE`]).
    pub fn set_timer(&self, id: usize, ms: u32) {
        self.plat.set_timer(id.max(USER_TIMER_BASE), ms, 10);
    }

    /// Stops an app timer.
    pub fn kill_timer(&self, id: usize) {
        self.plat.kill_timer(id.max(USER_TIMER_BASE));
    }

    /// Requests animation ticks ([`Handler::tick`]) until
    /// [`Ui::stop_animation`].
    pub fn start_animation(&mut self) {
        self.anim_requested = true;
        self.anim_ms = 0;
        self.update_animation();
    }

    /// Requests one [`Handler::tick`] in about `ms` milliseconds (10..=1000)
    /// instead of at the frame rate: for content that changes at known
    /// times (a clock), so an idle-looking window wakes only when something
    /// will change. Ticks repeat at that period until the next call to
    /// `tick_after`, [`Ui::start_animation`] or [`Ui::stop_animation`]; like
    /// animation ticks they pause while the window is hidden, minimised or
    /// cloaked. A widget that wants ticks gets the frame rate.
    pub fn tick_after(&mut self, ms: u32) {
        self.anim_requested = true;
        self.anim_ms = ms.clamp(10, 1000);
        self.update_animation();
    }

    /// Stops requested ticks (widgets may still ask for their own).
    pub fn stop_animation(&mut self) {
        self.anim_requested = false;
        self.update_animation();
    }

    /// Visible, not minimised, not cloaked (on another virtual desktop) and
    /// not concealed ([`Ui::set_concealed`]).
    pub fn is_really_visible(&self) -> bool {
        !self.concealed
            && self.plat.is_visible()
            && !self.plat.is_minimized()
            && !self.plat.is_cloaked()
    }

    /// Gives a widget keyboard focus (`None`: no widget has it). Both
    /// widgets are told ([`Widget::focus_changed`]).
    pub fn set_focus(&mut self, id: Option<WidgetId>) {
        if self.focus == id {
            return;
        }
        let old = self.focus;
        for fid in [old, id].into_iter().flatten() {
            if let Some(w) = self.widgets.get_mut(fid.0 as usize) {
                w.base_mut().focused = Some(fid) == id;
                let b = w.paint_bounds();
                self.invalidate_rect(b);
            }
        }
        self.focus = id;
        // The one that lost it first, then the one that got it.
        for (fid, focused) in [(old, false), (id, true)] {
            if let Some(fid) = fid {
                self.with_widget(fid, |w, cx| w.focus_changed(cx, focused));
            }
        }
    }

    /// Turns the keyboard cues (focus rings) on or off, as the first Tab
    /// press does.
    pub fn set_show_focus(&mut self, on: bool) {
        if self.show_focus == on {
            return;
        }
        self.show_focus = on;
        for w in &mut self.widgets {
            w.base_mut().show_focus = on;
        }
        if let Some(f) = self.focus {
            let b = self.widgets[f.0 as usize].paint_bounds();
            self.invalidate_rect(b);
        }
    }

    /// Re-reads the hovered widget's tooltip now (e.g. its text changed).
    pub fn refresh_tooltip(&mut self) {
        if self.tip_visible {
            self.tip_show();
        }
    }

    pub(crate) fn update_animation(&mut self) {
        if self.plat.is_null() {
            return;
        }
        let widget_ms = (self.widgets.iter())
            .filter(|w| w.base().visible && w.wants_tick())
            .map(|w| w.tick_ms())
            .min();
        let want = self.anim_requested || widget_ms.is_some();
        let vis = want && self.is_really_visible();
        let asked_ms = if self.anim_ms == 0 { 33 } else { self.anim_ms };
        let ms = match widget_ms {
            Some(w) if self.anim_requested => w.min(asked_ms.max(33)),
            Some(w) => w,
            None => asked_ms,
        };
        if vis && (!self.timer_on || ms != self.timer_ms) {
            // Setting a running timer restarts its countdown.
            self.plat.set_timer(TIMER_ANIM, ms, (ms / 8).clamp(10, 32));
            if !self.timer_on {
                self.last_tick = Instant::now();
            }
            self.timer_ms = ms;
        }
        if !vis && self.timer_on {
            self.plat.kill_timer(TIMER_ANIM);
        }
        self.timer_on = vis;
        // Cloaked windows get no message when uncloaked: probe slowly instead.
        let gone = vis || self.concealed;
        let probe = want && !gone && self.plat.is_visible() && !self.plat.is_minimized();
        if probe != self.probe_on {
            if probe {
                self.plat.set_timer(TIMER_PROBE, 1000, 500);
            } else {
                self.plat.kill_timer(TIMER_PROBE);
            }
            self.probe_on = probe;
        }
    }

    /// Returns whether the visible tooltip was placed again.
    fn with_widget(&mut self, id: WidgetId, f: impl FnOnce(&mut dyn Widget, &mut Cx)) -> bool {
        let Some(w) = self.widgets.get_mut(id.0 as usize) else {
            return false;
        };
        let before = w.paint_bounds();
        let mut cx = Cx {
            id,
            events: &mut self.events,
            dirty: false,
            tip_dirty: false,
        };
        f(w.as_mut(), &mut cx);
        let (dirty, tip_dirty) = (cx.dirty, cx.tip_dirty);
        if dirty {
            let after = self.widgets[id.0 as usize].paint_bounds();
            self.invalidate_rect(before.union(&after));
        }
        if tip_dirty && self.tip_widget == Some(id) {
            if self.tip_visible {
                self.tip_show();
                return true;
            } else {
                // The text appeared (e.g. a caption segment became hovered).
                let ms = if self.widgets[id.0 as usize].tip_place() == TipPlace::AboveWidget {
                    120
                } else {
                    400
                };
                self.plat.set_timer(TIMER_TIP, ms, 20);
            }
        }
        false
    }

    fn set_hover(&mut self, id: Option<WidgetId>) {
        if id == self.hover {
            return;
        }
        if let Some(old) = self.hover {
            if let Some(w) = self.widgets.get_mut(old.0 as usize) {
                w.base_mut().hovered = false;
            }
            self.with_widget(old, |w, cx| {
                w.mouse_leave(cx);
                cx.invalidate();
            });
        }
        self.hover = id;
        if let Some(new) = id {
            if let Some(w) = self.widgets.get_mut(new.0 as usize) {
                w.base_mut().hovered = true;
                let b = w.paint_bounds();
                self.invalidate_rect(b);
            }
        }
        self.tip_hover_changed();
    }

    fn cancel_press(&mut self) {
        let Some(id) = self.pressed.take() else {
            return;
        };
        if let Some(w) = self.widgets.get_mut(id.0 as usize) {
            w.base_mut().pressed = false;
        }
        self.with_widget(id, |w, cx| {
            w.capture_lost(cx);
            cx.invalidate();
        });
        self.plat.release_capture();
    }

    fn mouse_move(&mut self, x: f32, y: f32) {
        let y = self.reach(y);
        if let Some(id) = self.pressed {
            let inside = self.widgets[id.0 as usize].hit_test(x, y);
            if self.widgets[id.0 as usize].base().hovered != inside {
                self.widgets[id.0 as usize].base_mut().hovered = inside;
                let b = self.widgets[id.0 as usize].paint_bounds();
                self.invalidate_rect(b);
            }
            self.with_widget(id, |w, cx| w.mouse_move(cx, x, y));
            return;
        }
        let hit = self
            .widget_at(x, y)
            .filter(|id| self.widgets[id.0 as usize].base().enabled);
        self.set_hover(hit);
        if let Some(id) = hit {
            let placed = self.with_widget(id, |w, cx| w.mouse_move(cx, x, y));
            if !placed
                && self.tip_visible
                && self.tip_widget == Some(id)
                && self.widgets[id.0 as usize].tip_place() == TipPlace::AboveWidget
            {
                self.tip_show();
            }
        }
    }

    fn mouse_down(&mut self, x: f32, y: f32, dbl: bool) -> bool {
        let y = self.reach(y);
        let Some(id) = self.widget_at(x, y) else {
            return false;
        };
        if !self.widgets[id.0 as usize].base().enabled {
            return true;
        }
        if self.pressed.is_some() {
            self.cancel_press();
        }
        self.set_hover(Some(id));
        if self.widgets[id.0 as usize].tip_place() != TipPlace::AboveWidget {
            self.tip_hide();
        }
        self.pressed = Some(id);
        self.widgets[id.0 as usize].base_mut().pressed = true;
        self.plat.capture();
        self.with_widget(id, |w, cx| {
            if dbl {
                w.double_click(cx, x, y);
            } else {
                w.mouse_down(cx, x, y);
            }
            cx.invalidate();
        });
        true
    }

    fn mouse_up(&mut self, x: f32, y: f32) -> bool {
        let y = self.reach(y);
        let Some(id) = self.pressed.take() else {
            return false;
        };
        self.widgets[id.0 as usize].base_mut().pressed = false;
        let inside = self.widgets[id.0 as usize].hit_test(x, y);
        self.plat.release_capture();
        self.with_widget(id, |w, cx| {
            w.mouse_up(cx, x, y, inside);
            cx.invalidate();
        });
        // Where the pointer is now (the release may have moved things).
        let (cx, cy) = self.plat.cursor_pos();
        let (ox, oy) = self.plat.client_origin();
        let (px, py) = (cx - ox, cy - oy);
        let (cw, ch) = self.plat.client_size();
        if px >= 0 && px < cw && py >= 0 && py < ch {
            let s = self.scale();
            self.mouse_move(px as f32 / s, py as f32 / s);
        } else {
            self.set_hover(None);
        }
        true
    }

    fn focus_next(&mut self, back: bool) -> bool {
        let n = self.widgets.len();
        if n == 0 {
            return false;
        }
        let start = self
            .focus
            .map_or(if back { 0 } else { n - 1 }, |f| f.0 as usize);
        for step in 1..=n {
            let i = if back {
                (start + n - step % n) % n
            } else {
                (start + step) % n
            };
            let w = &self.widgets[i];
            if w.base().visible && w.base().enabled && w.focusable() {
                self.set_focus(Some(WidgetId(i as u32)));
                return true;
            }
        }
        false
    }

    // ---- tooltips ----

    fn tip_hover_changed(&mut self) {
        self.plat.kill_timer(TIMER_TIP);
        if self.tip_widget == self.hover {
            return;
        }
        self.tip_hide();
        self.tip_widget = self.hover;
        let Some(id) = self.hover else { return };
        // Started even when the widget has no text yet: it may get one on
        // the first mouse move (tip_show skips an empty tooltip).
        let w = &self.widgets[id.0 as usize];
        if w.tip_place() == TipPlace::AboveWidget {
            self.plat.set_timer(TIMER_TIP, 120, 10);
        } else {
            self.plat.set_timer(TIMER_TIP, 400, 20);
        }
    }

    fn tip_show(&mut self) {
        let Some(id) = self.tip_widget else { return };
        let w = &self.widgets[id.0 as usize];
        let Some(text) = w.tooltip() else {
            self.tip_hide();
            return;
        };
        let place = w.tip_place();
        let widget_top = w.base().rect.t;
        let (px, py) = self.plat.cursor_pos();
        let s = self.scale();
        let anchor = match place {
            TipPlace::Pointer => TipAnchor::Below {
                x: px + self.to_px(12.0),
                y: py + self.to_px(20.0),
            },
            TipPlace::AboveWidget => {
                let top = self.plat.client_origin().1 + (widget_top * s).floor() as i32;
                TipAnchor::Above {
                    cx: px,
                    bottom: top - self.to_px(3.0),
                }
            }
        };
        self.plat.tip_show(&text, anchor, self.dpi);
        self.tip_visible = true;
    }

    pub(crate) fn tip_hide(&mut self) {
        if !self.plat.is_null() {
            self.plat.kill_timer(TIMER_TIP);
        }
        if self.tip_visible {
            self.plat.tip_hide();
            self.tip_visible = false;
        }
    }

    // -----------------------------------------------------------------------
    // Dispatch: what a backend calls for native input. `h` is the window's
    // handler; the backend calls `dispatch_events` afterwards.
    // -----------------------------------------------------------------------

    /// Delivers the events widgets emitted to the handler (which may make
    /// widgets emit more).
    pub(crate) fn dispatch_events(&mut self, h: &mut dyn Handler) {
        loop {
            let events = std::mem::take(&mut self.events);
            if events.is_empty() {
                break;
            }
            for e in events {
                h.event(self, e);
            }
        }
        if self.timer_told != self.timer_on {
            self.timer_told = self.timer_on;
            h.animation(self, self.timer_on);
        }
    }

    /// The client area has a new size (px): lay out again, repaint all.
    pub(crate) fn resized(&mut self, h: &mut dyn Handler, wpx: u32, hpx: u32) {
        let s = self.scale();
        self.size = (wpx as f32 / s, hpx as f32 / s);
        let (w, hh) = self.size;
        h.layout(self, w, hh);
        self.invalidate();
        self.update_animation();
    }

    /// The window was minimised.
    pub(crate) fn minimized(&mut self) {
        self.tip_hide();
        self.update_animation();
    }

    /// Paints one clip rectangle of a frame: the handler's background, the
    /// widgets that touch it, the handler's overlay.
    pub(crate) fn paint_all(&self, h: &mut dyn Handler, p: &mut Painter, clip: &Rect) {
        h.paint(self, p);
        for wdg in &self.widgets {
            if wdg.base().visible && wdg.paint_bounds().intersects(clip) {
                wdg.paint(p);
            }
        }
        h.paint_over(self, p);
    }

    /// What the screen point `(px, py)` does to the window, whose rectangle
    /// is `wr`: resize edges and corners first (not when `zoomed`), then
    /// widgets, then the handler's answer (default: caption).
    pub(crate) fn hit_area(
        &self,
        h: &mut dyn Handler,
        resize: Resize,
        zoomed: bool,
        (px, py): (i32, i32),
        wr: PxRect,
    ) -> HitArea {
        let scale = self.scale();
        let (ox, oy) = self.plat.client_origin();
        let (x, y) = ((px - ox) as f32 / scale, (py - oy) as f32 / scale);
        let widget = self.widget_at(x, y);
        // (The strip of a concealed window is no edge to pull at either.)
        if resize != Resize::None && !zoomed && !self.concealed {
            let b = self.to_px(5.0).max(4);
            // The caption group hangs from the top edge: over a widget
            // only a thin top band resizes, so the buttons stay clickable
            // right up to the edge.
            let bt = if widget.is_some() {
                self.to_px(2.0).max(2)
            } else {
                b
            };
            let (t, bo) = (!self.flush_top && py < wr.top + bt, py >= wr.bottom - b);
            let (l, r) = (px < wr.left + b, px >= wr.right - b);
            if resize == Resize::Both {
                let c = self.to_px(12.0).max(8);
                let (lc, rc, tc, bc) = (
                    px < wr.left + c,
                    px >= wr.right - c,
                    !self.flush_top && py < wr.top + c,
                    py >= wr.bottom - c,
                );
                if (t && lc) || (l && tc) {
                    return HitArea::TopLeft;
                }
                if (t && rc) || (r && tc) {
                    return HitArea::TopRight;
                }
                if (bo && lc) || (l && bc) {
                    return HitArea::BottomLeft;
                }
                if (bo && rc) || (r && bc) {
                    return HitArea::BottomRight;
                }
                if l {
                    return HitArea::Left;
                }
                if r {
                    return HitArea::Right;
                }
            }
            if t {
                return HitArea::Top;
            }
            if bo {
                return HitArea::Bottom;
            }
        }
        if widget.is_some() {
            return HitArea::Client;
        }
        match h.hit_test(self, x, y) {
            Some(Hit::Client) => HitArea::Client,
            Some(Hit::Grip) if resize == Resize::Both => HitArea::BottomRight,
            Some(Hit::Grip) if resize == Resize::Vertical => HitArea::Bottom,
            Some(Hit::Grip) => HitArea::Client,
            _ => HitArea::Caption,
        }
    }

    /// The pointer moved over the client area (DIPs), or anywhere while
    /// the window has the capture.
    pub(crate) fn pointer_moved(&mut self, h: &mut dyn Handler, x: f32, y: f32) {
        if self.handler_capture {
            h.mouse(self, MouseEvent::Move(x, y));
        } else {
            self.mouse_move(x, y);
            if self.pressed.is_none() && self.hover.is_none() {
                h.mouse(self, MouseEvent::Move(x, y));
            } else if self.hover.is_some() {
                h.mouse(self, MouseEvent::Leave);
            }
        }
    }

    /// The pointer moved over a part of the window that drags it (DIPs).
    /// Returns whether a widget has a tooltip there: then `pointer_left`
    /// must follow when the pointer leaves that part.
    pub(crate) fn caption_moved(&mut self, h: &mut dyn Handler, x: f32, y: f32) -> bool {
        let w = (self.widgets.iter()).rposition(|w| w.base().visible && w.tip_only(x, y));
        let Some(i) = w.filter(|_| self.pressed.is_none() && !self.handler_capture) else {
            self.pointer_left(h);
            return false;
        };
        self.set_hover(Some(WidgetId(i as u32)));
        true
    }

    /// The pointer left the window.
    pub(crate) fn pointer_left(&mut self, h: &mut dyn Handler) {
        if self.pressed.is_none() && !self.handler_capture {
            self.set_hover(None);
            self.tip_hide();
            h.mouse(self, MouseEvent::Leave);
        }
    }

    /// The left button went down in the client area (`dbl`: the second
    /// press of a double click).
    pub(crate) fn left_down(&mut self, h: &mut dyn Handler, x: f32, y: f32, dbl: bool) {
        if !self.mouse_down(x, y, dbl) {
            self.tip_hide();
            let ev = if dbl {
                MouseEvent::Double(x, y)
            } else {
                MouseEvent::Down(x, y)
            };
            if h.mouse(self, ev) {
                self.handler_capture = true;
                self.plat.capture();
            }
        }
    }

    /// The left button was released.
    pub(crate) fn left_up(&mut self, h: &mut dyn Handler, x: f32, y: f32) {
        if self.handler_capture {
            self.handler_capture = false;
            self.plat.release_capture();
            h.mouse(self, MouseEvent::Up(x, y));
        } else if !self.mouse_up(x, y) {
            h.mouse(self, MouseEvent::Up(x, y));
        }
        self.tell_place(h, PlaceEvent::Released);
    }

    /// Tells the handler, if it wants to know.
    pub(crate) fn tell_place(&mut self, h: &mut dyn Handler, e: PlaceEvent) -> bool {
        let always = matches!(e, PlaceEvent::Minimize | PlaceEvent::Minimized);
        (self.watched || always) && h.place(self, e)
    }

    /// The mouse capture went to another window.
    pub(crate) fn capture_lost(&mut self, h: &mut dyn Handler) {
        if self.pressed.is_some() {
            self.cancel_press();
        }
        if self.handler_capture {
            self.handler_capture = false;
            h.mouse(self, MouseEvent::Leave);
        }
        self.tell_place(h, PlaceEvent::Released);
    }

    /// The capture may have been taken while the window was busy: drop a
    /// widget press that no longer has it.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn check_press_capture(&mut self) {
        if self.pressed.is_some() && !self.plat.has_capture() {
            self.cancel_press();
        }
    }

    /// The wheel turned over the client point (DIPs). True if used.
    pub(crate) fn wheel(&mut self, h: &mut dyn Handler, x: f32, y: f32, notches: f32) -> bool {
        let mut used = false;
        if let Some(id) = self.widget_at(x, y) {
            if self.widgets[id.0 as usize].base().enabled {
                self.with_widget(id, |w, cx| used = w.wheel(cx, notches));
            }
        }
        if used && self.pressed.is_none() {
            // Something else is under the pointer now.
            self.mouse_move(x, y);
        }
        if !used {
            used = h.wheel(self, x, y, notches);
        }
        used
    }

    /// A timer of this window fired (`Ui`'s own or the app's).
    pub(crate) fn timer_fired(&mut self, h: &mut dyn Handler, id: usize) {
        match id {
            TIMER_ANIM => {
                let now = Instant::now();
                let dt = now.duration_since(self.last_tick).as_secs_f32();
                self.last_tick = now;
                // What moves by `dt` must not jump after a pause; a widget
                // that asked for a slower tick gets the time it asked for.
                let part = |ms: u32| dt.clamp(0.0, (ms as f32 * 0.0015).max(0.1));
                if self.is_really_visible() {
                    if self.anim_requested {
                        h.tick(self, part(0));
                    }
                    for i in 0..self.widgets.len() {
                        let w = &self.widgets[i];
                        if w.base().visible && w.wants_tick() {
                            let dt = part(w.tick_ms());
                            self.with_widget(WidgetId(i as u32), |w, cx| w.tick(cx, dt));
                        }
                    }
                }
                self.update_animation();
            }
            TIMER_TIP => {
                self.plat.kill_timer(TIMER_TIP);
                let ok = self.hover.is_some()
                    && self.tip_widget == self.hover
                    && (self.pressed.is_none()
                        || self.hover.is_some_and(|hv| {
                            self.widgets[hv.0 as usize].tip_place() == TipPlace::AboveWidget
                        }));
                if ok {
                    self.tip_show();
                }
            }
            TIMER_PROBE => self.update_animation(),
            id if id >= USER_TIMER_BASE => h.timer(self, id),
            _ => {}
        }
    }

    /// A key went down: Tab moves the focus, then the focused widget, then
    /// the handler. True if used.
    pub(crate) fn key_down(&mut self, h: &mut dyn Handler, key: Key) -> bool {
        let mut used = false;
        if h.key_first(self, key) {
            return true;
        }
        // A text field's Tab is the app's first (the search box hands the
        // focus to the list), as with the native control on Windows.
        #[cfg(not(windows))]
        if key.vk == VK_TAB && self.focused_field().is_some() {
            used = h.key(self, key);
        }
        if !used && key.vk == VK_TAB && !key.ctrl && !key.alt {
            self.set_show_focus(true);
            used = self.focus_next(key.shift);
        }
        if !used {
            if let Some(f) = self.focus {
                // (Hidden, it keeps the focus for when it is back.)
                let b = self.widgets[f.0 as usize].base();
                if b.enabled && b.visible {
                    self.with_widget(f, |w, cx| used = w.key(cx, key));
                }
            }
        }
        if !used {
            used = h.key(self, key);
        }
        used
    }

    /// The focused widget, if it is a text field that takes input.
    #[cfg(not(windows))]
    pub(crate) fn focused_field(&self) -> Option<WidgetId> {
        let id = self.focus?;
        let f = self.get::<TextField>(id)?;
        (f.base.visible && f.base.enabled).then_some(id)
    }

    /// Runs `f` on the focused text field. False if there is none.
    #[cfg(not(windows))]
    fn with_field(&mut self, f: impl FnOnce(&mut TextField, &mut Cx)) -> bool {
        let Some(id) = self.focused_field() else {
            return false;
        };
        self.with_widget(id, |w, cx| {
            if let Some(t) = w.as_any_mut().downcast_mut::<TextField>() {
                f(t, cx);
            }
        });
        // What it shows decides whether its caret blinks.
        self.update_animation();
        true
    }

    /// Typed characters, for the focused text field (after `key_down`).
    #[cfg(not(windows))]
    pub(crate) fn text_input(&mut self, text: &str) -> bool {
        self.with_field(|t, cx| t.text_input(cx, text))
    }

    /// The IME's composition changed.
    #[cfg(not(windows))]
    pub(crate) fn ime_preedit(&mut self, text: &str, cursor: Option<(usize, usize)>) -> bool {
        self.with_field(|t, cx| t.ime_preedit(cx, text, cursor))
    }

    /// The IME committed text.
    #[cfg(not(windows))]
    pub(crate) fn ime_commit(&mut self, text: &str) -> bool {
        self.with_field(|t, cx| t.ime_commit(cx, text))
    }

    /// Where the IME's candidate window belongs (client DIPs); `None`
    /// while no text field has the focus.
    #[cfg(not(windows))]
    pub(crate) fn ime_area(&self) -> Option<Rect> {
        let id = self.focused_field()?;
        self.get::<TextField>(id).map(TextField::ime_cursor_area)
    }

    /// The left button is about to go down in the client area: a press
    /// on a text field focuses it, a press elsewhere takes the focus from
    /// one (as from the native EDIT on Windows).
    #[cfg(not(windows))]
    pub(crate) fn field_press(&mut self, x: f32, y: f32) {
        if self.over_field(x, y) {
            self.set_focus(self.widget_at(x, y));
        } else {
            self.leave_field();
        }
        self.update_animation();
    }

    /// Takes the focus from a text field, if one has it.
    #[cfg(not(windows))]
    pub(crate) fn leave_field(&mut self) {
        if self.focused_field().is_some() {
            self.set_focus(None);
            self.update_animation();
        }
    }

    /// Whether the point is over a text field that takes input.
    #[cfg(not(windows))]
    pub(crate) fn over_slide(&self, x: f32, y: f32) -> bool {
        self.pressed
            .or_else(|| self.widget_at(x, y))
            .is_some_and(|id| self.widgets[id.0 as usize].slides())
    }

    pub(crate) fn over_field(&self, x: f32, y: f32) -> bool {
        self.widget_at(x, y)
            .and_then(|id| self.get::<TextField>(id))
            .is_some_and(|f| f.base.enabled)
    }

    /// A context menu was asked for at the screen point (right button
    /// released), or from the keyboard (`None`). True if the handler
    /// showed one.
    pub(crate) fn context_menu_at(
        &mut self,
        h: &mut dyn Handler,
        screen: Option<(i32, i32)>,
    ) -> bool {
        let scale = self.scale();
        let mut at = None;
        let mut widget = None;
        let (px, py) = match screen {
            None => {
                let wr = self.plat.rect();
                (wr.left + self.to_px(8.0), wr.top + self.to_px(24.0))
            }
            Some((px, py)) => {
                let (ox, oy) = self.plat.client_origin();
                let (x, y) = ((px - ox) as f32 / scale, (py - oy) as f32 / scale);
                at = Some((x, y));
                widget = self.widget_at(x, y);
                (px, py)
            }
        };
        self.tip_hide();
        h.context_menu(self, (px, py), at, widget)
    }

    /// The window is being destroyed: stop its timers, tell the handler.
    pub(crate) fn destroying(&mut self, h: &mut dyn Handler) {
        self.tip_hide();
        self.plat.kill_timer(TIMER_ANIM);
        self.plat.kill_timer(TIMER_PROBE);
        self.timer_on = false;
        self.probe_on = false;
        h.destroyed(self);
    }
}

/// Opt-in wake-up trace for efficiency checks: with `WP_TRACE=<file>` every
/// message the UI thread wakes for, and every frame painted (`PAINT_DONE`,
/// with its area in device pixels), is recorded in memory with a
/// millisecond time stamp and written as text when the loop ends. Off
/// (one bool test per message) otherwise.
pub mod trace {
    use std::cell::RefCell;
    use std::time::Instant;

    /// Pseudo message id of a finished frame; the value is its area (px²).
    pub const PAINT_DONE: u32 = 0x1_0000;

    struct Trace {
        path: String,
        t0: Instant,
        events: Vec<(u32, u32, u32)>,
    }

    thread_local! {
        static T: RefCell<Option<Trace>> = RefCell::new(std::env::var("WP_TRACE").ok().filter(|p| !p.is_empty()).map(|path| Trace {
            path,
            t0: Instant::now(),
            events: Vec::with_capacity(1 << 16),
        }));
    }

    /// Whether tracing is on.
    pub fn on() -> bool {
        T.with(|t| t.borrow().is_some())
    }

    /// Records one event (message id, value).
    pub fn record(msg: u32, value: u32) {
        T.with(|t| {
            if let Some(t) = t.borrow_mut().as_mut() {
                if t.events.len() < 4_000_000 {
                    let ms = t.t0.elapsed().as_millis() as u32;
                    t.events.push((ms, msg, value));
                }
            }
        });
    }

    /// Writes the trace (`ms msg value` per line).
    pub fn dump() {
        T.with(|t| {
            if let Some(t) = t.borrow_mut().take() {
                let mut out = String::with_capacity(t.events.len() * 16);
                for (ms, m, v) in &t.events {
                    out.push_str(&format!("{ms} {m:#x} {v}\n"));
                }
                let _ = std::fs::write(&t.path, out);
            }
        });
    }
}

#[cfg(all(test, not(windows)))]
#[path = "ui_tests.rs"]
mod tests;
