//! Skinned top-level windows and the widget base.
//!
//! A [`Window`] is borderless (no native caption or frame) but keeps the DWM
//! shadow, taskbar animations and the Alt+Space system menu. It renders with
//! an `ID2D1HwndRenderTarget` in DIPs (Per-Monitor-V2 DPI, `WM_DPICHANGED`),
//! repaints only what was invalidated, recreates the target when the device
//! is lost, and owns its widgets. A ~30 Hz coalescable animation timer runs
//! only while something animates and the window is really visible.
//!
//! The app supplies a [`Handler`]: it lays widgets out, paints what is not a
//! widget (backgrounds, lists), and receives widget [`Event`]s, keys, the
//! context-menu request and timers. Widgets never create HWNDs.
//!
//! Re-entrancy: window state lives in a `RefCell`. Win32 sometimes sends
//! messages synchronously while a handler runs (`SetWindowPos` → `WM_SIZE`,
//! `ReleaseCapture` → `WM_CAPTURECHANGED`); those are answered from plain
//! cells and replayed once the outer message is done, never by aliasing the
//! state.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use windows::core::{w, Interface, BOOL, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::geom::Rect;
use crate::gfx::{self, TextStyle};
use crate::paint::{Canvas, Painter};
use crate::theme::{self, HighContrast, Mode, Rgba, Theme, C, G};

// ---------------------------------------------------------------------------
// Widgets
// ---------------------------------------------------------------------------

/// Identifies a widget inside its window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WidgetId(pub u32);

/// What a widget reports to the window's [`Handler`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EventKind {
    /// A button was clicked (released over it).
    Clicked,
    /// A toggle changed; the new checked state.
    Toggled(bool),
    /// A slider / seek bar value (0..=1); `dragging` while the knob is held.
    Changed {
        /// New value 0..=1.
        value: f32,
        /// Still being dragged.
        dragging: bool,
    },
    /// A tab was selected (index).
    Selected(usize),
    /// A scroll position changed (in the scroll bar's units).
    Scrolled(f64),
    /// A list row was clicked (row index).
    RowClicked(usize),
    /// A list row was double-clicked or Enter was pressed on it.
    RowActivated(usize),
    /// Widget-specific notification.
    Custom(u32),
}

/// A widget event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    /// The widget that sent it.
    pub id: WidgetId,
    /// What happened.
    pub kind: EventKind,
}

/// State every widget has. The window maintains `hovered`, `pressed` and
/// `focused`.
#[derive(Clone, Debug, Default)]
pub struct WidgetBase {
    /// Position in client DIPs.
    pub rect: Rect,
    /// Painted and hit-tested.
    pub visible: bool,
    /// Takes input.
    pub enabled: bool,
    /// The pointer is over it (or over it while pressed).
    pub hovered: bool,
    /// The left button went down on it and is still held.
    pub pressed: bool,
    /// Has keyboard focus.
    pub focused: bool,
    /// Keyboard cues are on (focus rings are drawn only after keyboard use).
    pub show_focus: bool,
    /// Static tooltip text ("" = none).
    pub tooltip: String,
    /// Its id (set when added to a window).
    pub id: Option<WidgetId>,
}

impl WidgetBase {
    /// A visible, enabled widget at `rect`.
    pub fn new(rect: Rect) -> WidgetBase {
        WidgetBase {
            rect,
            visible: true,
            enabled: true,
            ..WidgetBase::default()
        }
    }
}

/// Where a tooltip appears.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipPlace {
    /// Below-right of the pointer (after 400 ms).
    Pointer,
    /// Centred on the pointer, 3 DIPs above the widget, following the
    /// pointer (seek time).
    AboveWidget,
}

/// The context a widget callback gets: emit events, request a repaint.
pub struct Cx<'a> {
    id: WidgetId,
    events: &'a mut Vec<Event>,
    dirty: bool,
    tip_dirty: bool,
}

impl Cx<'_> {
    /// Sends an event to the window's handler.
    pub fn emit(&mut self, kind: EventKind) {
        self.events.push(Event { id: self.id, kind });
    }

    /// Repaint the widget (its `paint_bounds`, before and after).
    pub fn invalidate(&mut self) {
        self.dirty = true;
    }

    /// The tooltip text changed (dynamic tips are re-placed).
    pub fn tooltip_changed(&mut self) {
        self.tip_dirty = true;
    }

    /// This widget's id.
    pub fn id(&self) -> WidgetId {
        self.id
    }
}

/// A key press delivered to the focused widget or the handler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    /// Virtual-key code (`VK_*`).
    pub vk: u16,
    /// Ctrl held.
    pub ctrl: bool,
    /// Shift held.
    pub shift: bool,
    /// Alt held.
    pub alt: bool,
    /// Auto-repeat.
    pub repeat: bool,
}

/// A retained widget drawn inside a [`Window`]. Coordinates are client DIPs.
pub trait Widget: Any {
    /// Shared state.
    fn base(&self) -> &WidgetBase;
    /// Shared state, mutable.
    fn base_mut(&mut self) -> &mut WidgetBase;
    /// Draws the widget.
    fn paint(&self, p: &mut Painter);
    /// Points where the widget takes the mouse (else the window treats the
    /// point as caption = draggable).
    fn hit_test(&self, x: f32, y: f32) -> bool {
        self.base().rect.contains(x, y)
    }
    /// The area to repaint when the widget changes.
    fn paint_bounds(&self) -> Rect {
        self.base().rect.inflate(2.0, 2.0)
    }
    /// Called by [`Ui::update`] after every change: the part of
    /// `paint_bounds` the change made stale, when the widget can tell that
    /// it is smaller (one step of a karaoke sweep); `None` = all of it.
    /// The window uses the answer only while the widget's bounds,
    /// visibility and enabled state stay as they were. A widget that
    /// answers must compare against what it showed at the previous call.
    fn changed_area(&mut self) -> Option<Rect> {
        None
    }
    /// Left button down.
    fn mouse_down(&mut self, _cx: &mut Cx, _x: f32, _y: f32) {}
    /// Left button up; `inside` = released over the widget.
    fn mouse_up(&mut self, _cx: &mut Cx, _x: f32, _y: f32, _inside: bool) {}
    /// Pointer moved over (or, while pressed, anywhere).
    fn mouse_move(&mut self, _cx: &mut Cx, _x: f32, _y: f32) {}
    /// Double click (default: another press).
    fn double_click(&mut self, cx: &mut Cx, x: f32, y: f32) {
        self.mouse_down(cx, x, y)
    }
    /// Wheel notches (+1 = away from the user). Return true if used.
    fn wheel(&mut self, _cx: &mut Cx, _notches: f32) -> bool {
        false
    }
    /// The pointer left.
    fn mouse_leave(&mut self, _cx: &mut Cx) {}
    /// The press was cancelled (capture taken away).
    fn capture_lost(&mut self, _cx: &mut Cx) {}
    /// A key while focused. Return true if used.
    fn key(&mut self, _cx: &mut Cx, _key: Key) -> bool {
        false
    }
    /// Takes keyboard focus with Tab.
    fn focusable(&self) -> bool {
        false
    }
    /// Tooltip text now (`None` = no tooltip).
    fn tooltip(&self) -> Option<String> {
        let t = &self.base().tooltip;
        (!t.is_empty()).then(|| t.clone())
    }
    /// Where the tooltip goes.
    fn tip_place(&self) -> TipPlace {
        TipPlace::Pointer
    }
    /// Wants animation ticks now.
    fn wants_tick(&self) -> bool {
        false
    }
    /// Animation tick (seconds since the last one).
    fn tick(&mut self, _cx: &mut Cx, _dt: f32) {}
    /// For downcasting.
    fn as_any(&self) -> &dyn Any;
    /// For downcasting.
    fn as_any_mut(&mut self) -> &mut dyn Any;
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

/// What a client point is, for `WM_NCHITTEST`.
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
    pub owner: Option<HWND>,
    /// Edge resizing.
    pub resize: Resize,
    /// Minimum size in DIPs.
    pub min_size: (f32, f32),
    /// Always on top.
    pub topmost: bool,
    /// No taskbar button (tool window).
    pub tool: bool,
    /// Post `WM_QUIT` when this window is destroyed.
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
            quit_on_close: false,
        }
    }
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
    /// Right click or the menu key. `screen` = where to show a menu (px);
    /// `at` = client DIPs (`None` from the keyboard); `widget` under it.
    /// Return true if handled (else the system menu shows).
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
    /// Wheel over a non-widget area. Return true if used.
    fn wheel(&mut self, _ui: &mut Ui, _x: f32, _y: f32, _notches: f32) -> bool {
        false
    }
    /// Animation tick (when requested with [`Ui::start_animation`]).
    fn tick(&mut self, _ui: &mut Ui, _dt: f32) {}
    /// A timer set with [`Ui::set_timer`] fired.
    fn timer(&mut self, _ui: &mut Ui, _id: usize) {}
    /// The visible theme changed (already repainting).
    fn theme_changed(&mut self, _ui: &mut Ui) {}
    /// The user asked to close (Alt+F4, taskbar). Return true to destroy.
    fn close(&mut self, _ui: &mut Ui) -> bool {
        true
    }
    /// The window is being destroyed.
    fn destroyed(&mut self, _ui: &mut Ui) {}
    /// Raw message hook, called first for every message. `Some` = handled.
    fn message(&mut self, _ui: &mut Ui, _msg: u32, _wp: WPARAM, _lp: LPARAM) -> Option<LRESULT> {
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

// ---------------------------------------------------------------------------
// Ui: window state visible to handlers
// ---------------------------------------------------------------------------

const TIMER_ANIM: usize = 1;
const TIMER_TIP: usize = 2;
const TIMER_PROBE: usize = 3;
/// First timer id available to [`Ui::set_timer`].
pub const USER_TIMER_BASE: usize = 100;

/// The window state a [`Handler`] works with: widgets, size, DPI,
/// invalidation, timers.
pub struct Ui {
    hwnd: HWND,
    dpi: u32,
    size: (f32, f32),
    widgets: Vec<Box<dyn Widget>>,
    hover: Option<WidgetId>,
    pressed: Option<WidgetId>,
    focus: Option<WidgetId>,
    handler_capture: bool,
    tracking_leave: bool,
    show_focus: bool,
    active: bool,
    events: Vec<Event>,
    tip_widget: Option<WidgetId>,
    tip_visible: bool,
    anim_requested: bool,
    /// Period the handler asked for ([`Ui::tick_after`]); 0 = frame rate.
    anim_ms: u32,
    timer_on: bool,
    /// Period of the running animation timer.
    timer_ms: u32,
    probe_on: bool,
    last_tick: i64,
    theme: Theme,
}

impl Ui {
    fn new() -> Ui {
        Ui {
            hwnd: HWND::default(),
            dpi: 96,
            size: (0.0, 0.0),
            widgets: Vec::new(),
            hover: None,
            pressed: None,
            focus: None,
            handler_capture: false,
            tracking_leave: false,
            show_focus: false,
            active: false,
            events: Vec::new(),
            tip_widget: None,
            tip_visible: false,
            anim_requested: false,
            anim_ms: 0,
            timer_on: false,
            timer_ms: 0,
            probe_on: false,
            last_tick: 0,
            theme: theme::current(),
        }
    }

    /// The window handle.
    pub fn hwnd(&self) -> HWND {
        self.hwnd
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
        (dips * self.scale()).round() as i32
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

    /// Changes a widget and repaints it (old and new bounds).
    pub fn update<W: Widget, R>(&mut self, id: WidgetId, f: impl FnOnce(&mut W) -> R) -> Option<R> {
        let w = self.widgets.get_mut(id.0 as usize)?;
        let before = w.paint_bounds();
        let was = (w.base().visible, w.base().enabled);
        let r = f(w.as_any_mut().downcast_mut()?);
        let after = w.paint_bounds();
        let (visible, enabled) = (w.base().visible, w.base().enabled);
        // Always asked, so the widget's record of what it showed stays true.
        let dirty = match w.changed_area() {
            Some(part) if before == after && was == (visible, enabled) => part.intersect(&after),
            _ => before.union(&after),
        };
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
        // SAFETY: plain call on our own window.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// Repaints part of the window (DIPs).
    pub fn invalidate_rect(&self, r: Rect) {
        if r.is_empty() || self.hwnd.is_invalid() {
            return;
        }
        let s = self.scale();
        let pr = RECT {
            left: (r.l * s).floor() as i32 - 1,
            top: (r.t * s).floor() as i32 - 1,
            right: (r.r * s).ceil() as i32 + 1,
            bottom: (r.b * s).ceil() as i32 + 1,
        };
        // SAFETY: plain call on our own window with a local rect.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), Some(&pr), false);
        }
    }

    /// Resizes the window (DIPs); works for fixed-size windows too.
    pub fn set_size(&mut self, w: f32, h: f32) {
        let (pw, ph) = (self.to_px(w), self.to_px(h));
        with_internal_size(self.hwnd, || {
            // SAFETY: plain call on our own window.
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    0,
                    0,
                    pw,
                    ph,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        });
    }

    /// The window rectangle in screen pixels.
    pub fn window_rect(&self) -> RECT {
        let mut r = RECT::default();
        // SAFETY: out-pointer to a local.
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut r);
        }
        r
    }

    /// Moves the window (screen pixels).
    pub fn move_to(&self, x: i32, y: i32) {
        // SAFETY: plain call on our own window.
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    /// Shows the window.
    pub fn show(&self, activate: bool) {
        // SAFETY: plain call on our own window.
        unsafe {
            let _ = ShowWindow(
                self.hwnd,
                if activate { SW_SHOW } else { SW_SHOWNOACTIVATE },
            );
        }
    }

    /// Hides the window.
    pub fn hide(&self) {
        // SAFETY: plain call on our own window.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    /// Minimises the window.
    pub fn minimize(&self) {
        // SAFETY: plain call on our own window.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_MINIMIZE);
        }
    }

    /// Asks the window to close (as Alt+F4 would). Posted, so it is safe
    /// from inside a handler.
    pub fn close(&self) {
        // SAFETY: posts to our own window.
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    /// Always on top on / off.
    pub fn set_topmost(&self, on: bool) {
        // SAFETY: plain call on our own window.
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(if on { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    /// Starts a one-shot or repeating app timer: [`Handler::timer`] gets
    /// `id` (≥ [`USER_TIMER_BASE`]).
    pub fn set_timer(&self, id: usize, ms: u32) {
        set_coalescable_timer(self.hwnd, id.max(USER_TIMER_BASE), ms, 10);
    }

    /// Stops an app timer.
    pub fn kill_timer(&self, id: usize) {
        // SAFETY: plain call on our own window.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), id.max(USER_TIMER_BASE));
        }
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

    /// Visible, not minimised and not DWM-cloaked (another virtual desktop).
    pub fn is_really_visible(&self) -> bool {
        // SAFETY: queries on our own window; out-pointer to a local.
        unsafe {
            if !IsWindowVisible(self.hwnd).as_bool() || IsIconic(self.hwnd).as_bool() {
                return false;
            }
            let mut cloaked = 0u32;
            let ok = DwmGetWindowAttribute(
                self.hwnd,
                DWMWA_CLOAKED,
                (&mut cloaked as *mut u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
            !(ok.is_ok() && cloaked != 0)
        }
    }

    /// Gives a widget keyboard focus.
    pub fn set_focus(&mut self, id: Option<WidgetId>) {
        if self.focus == id {
            return;
        }
        for fid in [self.focus, id].into_iter().flatten() {
            if let Some(w) = self.widgets.get_mut(fid.0 as usize) {
                w.base_mut().focused = Some(fid) == id;
                let b = w.paint_bounds();
                self.invalidate_rect(b);
            }
        }
        self.focus = id;
    }

    fn update_animation(&mut self) {
        if self.hwnd.is_invalid() {
            return;
        }
        let widget_ticks = self
            .widgets
            .iter()
            .any(|w| w.base().visible && w.wants_tick());
        let want = self.anim_requested || widget_ticks;
        let vis = want && self.is_really_visible();
        let ms = if self.anim_ms == 0 || widget_ticks {
            33
        } else {
            self.anim_ms
        };
        if vis && (!self.timer_on || ms != self.timer_ms) {
            // SetTimer on a running id restarts its countdown.
            set_coalescable_timer(self.hwnd, TIMER_ANIM, ms, (ms / 8).clamp(10, 32));
            if !self.timer_on {
                self.last_tick = perf_counter();
            }
            self.timer_ms = ms;
        }
        if !vis && self.timer_on {
            // SAFETY: plain call on our own window.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_ANIM);
            }
        }
        self.timer_on = vis;
        // Cloaked windows get no message when uncloaked: probe slowly instead.
        // SAFETY: queries on our own window.
        let probe = want
            && !vis
            && unsafe { IsWindowVisible(self.hwnd).as_bool() && !IsIconic(self.hwnd).as_bool() };
        if probe != self.probe_on {
            if probe {
                set_coalescable_timer(self.hwnd, TIMER_PROBE, 1000, 500);
            } else {
                // SAFETY: plain call on our own window.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_PROBE);
                }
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
                set_coalescable_timer(self.hwnd, TIMER_TIP, ms, 20);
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
        release_capture_of(self.hwnd);
    }

    fn mouse_move(&mut self, x: f32, y: f32) {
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
        // SAFETY: plain call on our own window.
        unsafe { SetCapture(self.hwnd) };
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
        let Some(id) = self.pressed.take() else {
            return false;
        };
        self.widgets[id.0 as usize].base_mut().pressed = false;
        let inside = self.widgets[id.0 as usize].hit_test(x, y);
        release_capture_of(self.hwnd);
        self.with_widget(id, |w, cx| {
            w.mouse_up(cx, x, y, inside);
            cx.invalidate();
        });
        let mut pt = POINT::default();
        // SAFETY: out-pointers to locals; calls on our own window.
        let inside_client = unsafe {
            let _ = GetCursorPos(&mut pt);
            let _ = ScreenToClient(self.hwnd, &mut pt);
            let mut rc = RECT::default();
            let _ = GetClientRect(self.hwnd, &mut rc);
            pt.x >= rc.left && pt.x < rc.right && pt.y >= rc.top && pt.y < rc.bottom
        };
        if inside_client {
            let s = self.scale();
            self.mouse_move(pt.x as f32 / s, pt.y as f32 / s);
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

    fn set_show_focus(&mut self, on: bool) {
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

    // ---- tooltips ----

    fn tip_hover_changed(&mut self) {
        // SAFETY: plain call on our own window.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_TIP);
        }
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
            set_coalescable_timer(self.hwnd, TIMER_TIP, 120, 10);
        } else {
            set_coalescable_timer(self.hwnd, TIMER_TIP, 400, 20);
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
        let mut pt = POINT::default();
        // SAFETY: out-pointer to a local.
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        let s = self.scale();
        let anchor = match place {
            TipPlace::Pointer => TipAnchor::Below {
                x: pt.x + self.to_px(12.0),
                y: pt.y + self.to_px(20.0),
            },
            TipPlace::AboveWidget => {
                let mut top = POINT {
                    x: 0,
                    y: (widget_top * s).floor() as i32,
                };
                // SAFETY: converts a local point for our own window.
                unsafe {
                    let _ = ClientToScreen(self.hwnd, &mut top);
                }
                TipAnchor::Above {
                    cx: pt.x,
                    bottom: top.y - self.to_px(3.0),
                }
            }
        };
        tooltip::show(self.hwnd, &text, anchor, self.dpi);
        self.tip_visible = true;
    }

    fn tip_hide(&mut self) {
        if !self.hwnd.is_invalid() {
            // SAFETY: plain call on our own window.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_TIP);
            }
        }
        if self.tip_visible {
            tooltip::hide(self.hwnd);
            self.tip_visible = false;
        }
    }

    /// Re-reads the hovered widget's tooltip now (e.g. its text changed).
    pub fn refresh_tooltip(&mut self) {
        if self.tip_visible {
            self.tip_show();
        }
    }

    fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }
}

fn perf_counter() -> i64 {
    let mut v = 0i64;
    // SAFETY: out-pointer to a local.
    unsafe {
        let _ = QueryPerformanceCounter(&mut v);
    }
    v
}

fn release_capture_of(hwnd: HWND) {
    // SAFETY: plain calls; only releases a capture this window holds.
    unsafe {
        if GetCapture() == hwnd {
            let _ = ReleaseCapture();
        }
    }
}

// ---------------------------------------------------------------------------
// Dynamically loaded user32 functions (Windows 10+ only)
// ---------------------------------------------------------------------------

fn proc_addr(module: PCWSTR, name: &[u8]) -> Option<unsafe extern "system" fn() -> isize> {
    // SAFETY: `name` is a NUL-terminated ASCII literal; the module is a
    // system DLL already loaded by this process.
    unsafe {
        let m = GetModuleHandleW(module).ok()?;
        GetProcAddress(m, windows::core::PCSTR(name.as_ptr()))
    }
}

fn dpi_of(hwnd: HWND) -> u32 {
    type Fn = unsafe extern "system" fn(HWND) -> u32;
    thread_local!(static F: Option<Fn> = proc_addr(w!("user32.dll"), b"GetDpiForWindow\0").map(|p| {
        // SAFETY: GetDpiForWindow has exactly this signature.
        unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, Fn>(p) }
    }));
    if let Some(f) = F.with(|f| *f) {
        // SAFETY: calls GetDpiForWindow with a window handle.
        let d = unsafe { f(hwnd) };
        if d > 0 {
            return d;
        }
    }
    // SAFETY: DC of our window (or the screen), released right after.
    unsafe {
        let dc = GetDC(Some(hwnd));
        let d = if dc.is_invalid() {
            96
        } else {
            GetDeviceCaps(Some(dc), LOGPIXELSX)
        };
        if !dc.is_invalid() {
            ReleaseDC(Some(hwnd), dc);
        }
        if d > 0 {
            d as u32
        } else {
            96
        }
    }
}

/// `SetCoalescableTimer` (Windows 8+) when available, else `SetTimer`: lets
/// the system batch our wakeups with others.
fn set_coalescable_timer(hwnd: HWND, id: usize, ms: u32, tolerance: u32) {
    type Fn = unsafe extern "system" fn(HWND, usize, u32, TIMERPROC, u32) -> usize;
    thread_local!(static F: Option<Fn> = proc_addr(w!("user32.dll"), b"SetCoalescableTimer\0").map(|p| {
        // SAFETY: SetCoalescableTimer has exactly this signature.
        unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, Fn>(p) }
    }));
    // SAFETY: timer calls on our own window, no callback procedure.
    unsafe {
        if let Some(f) = F.with(|f| *f) {
            if f(hwnd, id, ms, None, tolerance) != 0 {
                return;
            }
        }
        SetTimer(Some(hwnd), id, ms, None);
    }
}

fn is_win11() -> bool {
    #[repr(C)]
    struct OsVer {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        csd: [u16; 128],
    }
    type Fn = unsafe extern "system" fn(*mut OsVer) -> i32;
    thread_local!(static WIN11: bool = {
        proc_addr(w!("ntdll.dll"), b"RtlGetVersion\0").is_some_and(|p| {
            // SAFETY: RtlGetVersion has exactly this signature and fills the
            // struct whose size we pass in.
            unsafe {
                let f = std::mem::transmute::<unsafe extern "system" fn() -> isize, Fn>(p);
                let mut v = OsVer { size: std::mem::size_of::<OsVer>() as u32, major: 0, minor: 0, build: 0, platform: 0, csd: [0; 128] };
                f(&mut v) == 0 && v.major >= 10 && v.build >= 22000
            }
        })
    });
    WIN11.with(|w| *w)
}

// ---------------------------------------------------------------------------
// Process setup, theme from the system
// ---------------------------------------------------------------------------

/// Call once at start-up on the UI thread: Per-Monitor-V2 DPI awareness
/// (when the manifest did not set it), COM (apartment-threaded) and the
/// system theme state.
pub fn init() {
    type Fn = unsafe extern "system" fn(isize) -> BOOL;
    if let Some(p) = proc_addr(w!("user32.dll"), b"SetProcessDpiAwarenessContext\0") {
        // SAFETY: SetProcessDpiAwarenessContext takes a DPI_AWARENESS_CONTEXT
        // (pointer-sized); -4 = PER_MONITOR_AWARE_V2.
        unsafe {
            let f = std::mem::transmute::<unsafe extern "system" fn() -> isize, Fn>(p);
            let _ = f(-4);
        }
    }
    // SAFETY: initialises COM for this thread (a repeat call is harmless).
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    refresh_system_theme();
}

/// Whether Windows asks apps for dark mode: `AppsUseLightTheme` = 0.
/// A missing value (Windows 7, 8) means light.
pub fn system_prefers_dark() -> bool {
    let mut v = 1u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: reads a DWORD into a local with its size.
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut v as *mut u32).cast()),
            Some(&mut size),
        )
    };
    r == ERROR_SUCCESS && v == 0
}

fn sys_color(i: SYS_COLOR_INDEX) -> Rgba {
    // SAFETY: plain query.
    let c = unsafe { GetSysColor(i) };
    Rgba::rgb8(
        (c & 0xFF) as u8,
        (c >> 8 & 0xFF) as u8,
        (c >> 16 & 0xFF) as u8,
        1.0,
    )
}

/// High Contrast system colours if High Contrast is on.
pub fn system_high_contrast() -> Option<HighContrast> {
    let mut hc = HIGHCONTRASTW {
        cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: passes a correctly sized struct.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            Some((&mut hc as *mut HIGHCONTRASTW).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if ok.is_err() || (hc.dwFlags & HCF_HIGHCONTRASTON).0 == 0 {
        return None;
    }
    Some(HighContrast {
        window: sys_color(COLOR_WINDOW),
        window_text: sys_color(COLOR_WINDOWTEXT),
        highlight: sys_color(COLOR_HIGHLIGHT),
        highlight_text: sys_color(COLOR_HIGHLIGHTTEXT),
        button_face: sys_color(COLOR_BTNFACE),
        button_text: sys_color(COLOR_BTNTEXT),
        gray_text: sys_color(COLOR_GRAYTEXT),
        hot: sys_color(COLOR_HOTLIGHT),
    })
}

/// Re-reads `AppsUseLightTheme` and High Contrast; if the visible theme
/// changed, repaints every window. Returns whether it changed.
pub fn refresh_system_theme() -> bool {
    let changed = theme::set_system(system_prefers_dark(), system_high_contrast());
    if changed {
        apply_theme();
    }
    changed
}

/// Sets the theme mode (Light / Dark / Follow Windows) and repaints every
/// window if the visible theme changed.
pub fn set_theme_mode(mode: Mode) {
    if theme::set_mode(mode) {
        apply_theme();
    }
}

/// The skin button: flips Light ↔ Dark (leaving Follow Windows), repaints.
/// Returns the stored mode.
pub fn flip_theme() -> Mode {
    let m = theme::flip();
    apply_theme();
    m
}

/// Applies the current theme to every window: DWM dark frame attribute,
/// brush table, repaint, [`Handler::theme_changed`].
pub fn apply_theme() {
    let all: Vec<Rc<Shared>> =
        WINDOWS.with(|w| w.borrow().iter().filter_map(Weak::upgrade).collect());
    for s in all {
        s.pending_theme.set(true);
        set_dark_frame(s.hwnd.get(), theme::current().is_dark());
        // SAFETY: plain call on a live window of ours.
        unsafe {
            let _ = InvalidateRect(Some(s.hwnd.get()), None, false);
        }
        flush_pending(&s);
    }
    tooltip::theme_changed();
}

fn set_dark_frame(hwnd: HWND, dark: bool) {
    if hwnd.is_invalid() {
        return;
    }
    let v = BOOL::from(dark);
    // SAFETY: passes a BOOL with its size.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&v as *const BOOL).cast(),
            std::mem::size_of::<BOOL>() as u32,
        );
    }
}

// ---------------------------------------------------------------------------
// Window
// ---------------------------------------------------------------------------

struct Gfx {
    rt: Option<ID2D1HwndRenderTarget>,
    canvas: Canvas,
    full_paint: bool,
}

struct State {
    ui: Ui,
    gfx: Gfx,
    handler: Box<dyn Handler>,
}

/// Fields readable while the state is borrowed (re-entrant messages).
struct Shared {
    hwnd: Cell<HWND>,
    /// WM_NCCREATE stored the creation reference in GWLP_USERDATA (from
    /// then on WM_NCDESTROY releases it, even if creation fails later).
    adopted: Cell<bool>,
    dpi: Cell<u32>,
    resize: Cell<Resize>,
    min_size: Cell<(f32, f32)>,
    base_width: Cell<f32>,
    internal_size: Cell<bool>,
    quit_on_close: bool,
    pending_layout: Cell<bool>,
    pending_capture: Cell<bool>,
    pending_paint: Cell<bool>,
    pending_theme: Cell<bool>,
    state: RefCell<State>,
}

thread_local! {
    static WINDOWS: RefCell<Vec<Weak<Shared>>> = const { RefCell::new(Vec::new()) };
}

fn with_internal_size(hwnd: HWND, f: impl FnOnce()) {
    let s = shared_of(hwnd);
    if let Some(s) = &s {
        s.internal_size.set(true);
    }
    f();
    if let Some(s) = &s {
        s.internal_size.set(false);
    }
}

fn shared_of(hwnd: HWND) -> Option<Rc<Shared>> {
    // SAFETY: reads our own user-data slot.
    let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const Shared;
    if p.is_null() {
        return None;
    }
    // SAFETY: the slot holds a strong reference made by Rc::into_raw in
    // create() and released only in WM_NCDESTROY; we add one for the caller.
    unsafe {
        Rc::increment_strong_count(p);
        Some(Rc::from_raw(p))
    }
}

/// A skinned top-level window. Cloning gives another handle to the same
/// window. The window lives until it is destroyed (closed), not until the
/// handle is dropped.
#[derive(Clone)]
pub struct Window {
    shared: Rc<Shared>,
}

const CLASS_NAME: PCWSTR = w!("WinPlayerSkinWindow");

fn register_class() -> bool {
    thread_local!(static DONE: Cell<bool> = const { Cell::new(false) });
    if DONE.with(Cell::get) {
        return true;
    }
    // SAFETY: registers a class with our static window procedure.
    let ok = unsafe {
        let inst = GetModuleHandleW(None).unwrap_or_default();
        let icon = LoadIconW(Some(inst.into()), PCWSTR(1 as _))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: icon,
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        RegisterClassExW(&wc) != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS
    };
    DONE.with(|d| d.set(ok));
    ok
}

impl Window {
    /// Creates a window (hidden; call [`Window::show`]).
    pub fn create(opts: WindowOptions, handler: impl Handler) -> Option<Window> {
        if !register_class() {
            return None;
        }
        let shared = Rc::new(Shared {
            hwnd: Cell::new(HWND::default()),
            adopted: Cell::new(false),
            dpi: Cell::new(96),
            resize: Cell::new(opts.resize),
            min_size: Cell::new((
                opts.min_size.0.min(opts.size.0),
                opts.min_size.1.min(opts.size.1),
            )),
            base_width: Cell::new(opts.size.0),
            internal_size: Cell::new(true),
            quit_on_close: opts.quit_on_close,
            pending_layout: Cell::new(false),
            pending_capture: Cell::new(false),
            pending_paint: Cell::new(false),
            pending_theme: Cell::new(false),
            state: RefCell::new(State {
                ui: Ui::new(),
                gfx: Gfx {
                    rt: None,
                    canvas: Canvas::default(),
                    full_paint: true,
                },
                handler: Box::new(handler),
            }),
        });
        let mut style = WS_POPUP | WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_CLIPCHILDREN;
        if opts.owner.is_none() {
            style |= WS_MINIMIZEBOX;
        }
        let mut ex = WINDOW_EX_STYLE(0);
        if opts.topmost {
            ex |= WS_EX_TOPMOST;
        }
        if opts.tool {
            ex |= WS_EX_TOOLWINDOW;
        }
        let title = gfx::wide(&opts.title);
        let raw = Rc::into_raw(shared.clone());
        // SAFETY: creates our window; `raw` is handed to WM_NCCREATE, which
        // stores it in GWLP_USERDATA (released in WM_NCDESTROY).
        let created = unsafe {
            let inst = GetModuleHandleW(None).unwrap_or_default();
            CreateWindowExW(
                ex,
                CLASS_NAME,
                PCWSTR(title.as_ptr()),
                style,
                0,
                0,
                opts.size.0 as i32,
                opts.size.1 as i32,
                opts.owner,
                None,
                Some(inst.into()),
                Some(raw.cast()),
            )
        };
        let Ok(hwnd) = created else {
            // WM_NCCREATE never ran: take the reference back. (If it ran,
            // WM_NCDESTROY of the failed window already released it.)
            if !shared.adopted.get() {
                // SAFETY: `raw` came from Rc::into_raw above and was not stored.
                unsafe { drop(Rc::from_raw(raw)) };
            }
            return None;
        };
        let dpi = dpi_of(hwnd);
        shared.dpi.set(dpi);
        let scale = dpi as f32 / 96.0;
        let (wpx, hpx) = (
            (opts.size.0 * scale).round() as i32,
            (opts.size.1 * scale).round() as i32,
        );
        let (x, y) = match opts.pos {
            Some(p) => p,
            None => {
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                // SAFETY: monitor queries with a correctly sized struct.
                unsafe {
                    let _ =
                        GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY), &mut mi);
                }
                let wa = mi.rcWork;
                (
                    wa.left + ((wa.right - wa.left) - wpx) / 2,
                    wa.top + ((wa.bottom - wa.top) - hpx) / 2,
                )
            }
        };
        apply_frame(hwnd);
        // SAFETY: plain calls on the new window.
        unsafe {
            let sys = GetSystemMenu(hwnd, false);
            if !sys.is_invalid() {
                let _ = DeleteMenu(sys, SC_MAXIMIZE, MF_BYCOMMAND);
                if opts.resize == Resize::None {
                    let _ = DeleteMenu(sys, SC_SIZE, MF_BYCOMMAND);
                }
            }
            let _ = SetWindowPos(
                hwnd,
                None,
                x,
                y,
                wpx,
                hpx,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
        shared.internal_size.set(false);
        flush_pending(&shared);
        WINDOWS.with(|w| {
            let mut w = w.borrow_mut();
            w.retain(|x| x.strong_count() > 0);
            w.push(Rc::downgrade(&shared));
        });
        Some(Window { shared })
    }

    /// The window handle (invalid once destroyed).
    pub fn hwnd(&self) -> HWND {
        self.shared.hwnd.get()
    }

    /// Whether the window still exists.
    pub fn alive(&self) -> bool {
        !self.shared.hwnd.get().is_invalid()
    }

    /// Shows the window.
    pub fn show(&self, activate: bool) {
        if self.alive() {
            // SAFETY: plain call on our own window.
            unsafe {
                let _ = ShowWindow(
                    self.hwnd(),
                    if activate { SW_SHOW } else { SW_SHOWNOACTIVATE },
                );
            }
        }
    }

    /// Whether the window is shown.
    pub fn visible(&self) -> bool {
        // SAFETY: plain query on our own (or an invalid) handle.
        self.alive() && unsafe { IsWindowVisible(self.hwnd()).as_bool() }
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
            dispatch_events(st);
            r
        };
        flush_pending(&self.shared);
        Some(r)
    }

    /// Destroys the window.
    pub fn destroy(&self) {
        if self.alive() {
            // SAFETY: destroys our own window.
            unsafe {
                let _ = DestroyWindow(self.hwnd());
            }
        }
    }
}

fn apply_frame(hwnd: HWND) {
    // Keep the DWM frame (shadow, animations) but no visible non-client area.
    let m = MARGINS {
        cxLeftWidth: 0,
        cxRightWidth: 0,
        cyTopHeight: 0,
        cyBottomHeight: 1,
    };
    // SAFETY: DWM calls on our own window with local data of the right size.
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(hwnd, &m);
        if is_win11() {
            let pref = DWMWCP_DONOTROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&pref as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
                std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            );
        }
    }
    set_dark_frame(hwnd, theme::current().is_dark());
}

/// Ends the message loop ([`run`] returns `code`).
pub fn quit(code: i32) {
    // SAFETY: posts WM_QUIT to this thread.
    unsafe { PostQuitMessage(code) };
}

/// Runs the message loop until `WM_QUIT`; returns its exit code.
pub fn run() -> i32 {
    let mut msg = MSG::default();
    let tracing = trace::on();
    // SAFETY: standard message loop with a local MSG.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if tracing {
                trace::record(msg.message, msg.wParam.0 as u32);
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    trace::dump();
    msg.wParam.0 as i32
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

fn dispatch_events(st: &mut State) {
    loop {
        let events = st.ui.take_events();
        if events.is_empty() {
            break;
        }
        for e in events {
            st.handler.event(&mut st.ui, e);
        }
    }
}

/// Replays what re-entrant messages could not do while the state was busy.
fn flush_pending(s: &Rc<Shared>) {
    for _ in 0..4 {
        let any = s.pending_layout.get()
            || s.pending_capture.get()
            || s.pending_paint.get()
            || s.pending_theme.get();
        if !any {
            return;
        }
        let Ok(mut st) = s.state.try_borrow_mut() else {
            return;
        };
        let st = &mut *st;
        let hwnd = s.hwnd.get();
        if hwnd.is_invalid() {
            return;
        }
        if s.pending_layout.replace(false) {
            let mut rc = RECT::default();
            // SAFETY: out-pointer to a local.
            unsafe {
                let _ = GetClientRect(hwnd, &mut rc);
            }
            resized(st, rc.right as u32, rc.bottom as u32);
        }
        if s.pending_capture.replace(false) && st.ui.pressed.is_some() {
            // SAFETY: plain query.
            if unsafe { GetCapture() } != hwnd {
                st.ui.cancel_press();
            }
        }
        if s.pending_theme.replace(false) {
            st.ui.theme = theme::current();
            st.handler.theme_changed(&mut st.ui);
        }
        if s.pending_paint.replace(false) {
            st.gfx.full_paint = true;
            st.ui.invalidate();
        }
        dispatch_events(st);
    }
}

fn resized(st: &mut State, wpx: u32, hpx: u32) {
    let s = st.ui.scale();
    st.ui.size = (wpx as f32 / s, hpx as f32 / s);
    if let Some(rt) = &st.gfx.rt {
        // SAFETY: resizes our own target.
        if unsafe {
            rt.Resize(&D2D_SIZE_U {
                width: wpx.max(1),
                height: hpx.max(1),
            })
        }
        .is_err()
        {
            st.gfx.rt = None;
            st.gfx.canvas.reset();
        }
    }
    st.gfx.full_paint = true;
    let (w, h) = st.ui.size;
    st.handler.layout(&mut st.ui, w, h);
    st.ui.invalidate();
    st.ui.update_animation();
}

fn ensure_target(st: &mut State) -> bool {
    if st.gfx.rt.is_some() {
        return true;
    }
    let Some(f) = gfx::d2d() else { return false };
    let hwnd = st.ui.hwnd;
    let mut rc = RECT::default();
    // SAFETY: out-pointer to a local.
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    let dpi = st.ui.dpi as f32;
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_IGNORE,
        },
        dpiX: dpi,
        dpiY: dpi,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    };
    let hp = D2D1_HWND_RENDER_TARGET_PROPERTIES {
        hwnd,
        pixelSize: D2D_SIZE_U {
            width: rc.right.max(1) as u32,
            height: rc.bottom.max(1) as u32,
        },
        presentOptions: D2D1_PRESENT_OPTIONS_RETAIN_CONTENTS | D2D1_PRESENT_OPTIONS_IMMEDIATELY,
    };
    // SAFETY: creates a target for our own window from local descriptions.
    match unsafe { f.CreateHwndRenderTarget(&props, &hp) } {
        Ok(rt) => {
            st.gfx.rt = Some(rt);
            st.gfx.canvas.reset();
            st.gfx.full_paint = true;
            true
        }
        Err(_) => false,
    }
}

fn on_paint(st: &mut State) {
    let hwnd = st.ui.hwnd;
    // Two small changes far apart (the seek knob and a lyric sweep) would
    // otherwise repaint the whole box around both: paint the parts.
    let mut parts = [RECT::default(); MAX_PARTS];
    let nparts = update_parts(hwnd, &mut parts);
    let mut ps = PAINTSTRUCT::default();
    // SAFETY: BeginPaint/EndPaint pair on our own window.
    unsafe { BeginPaint(hwnd, &mut ps) };
    // SAFETY: plain query.
    let iconic = unsafe { IsIconic(hwnd).as_bool() };
    if !iconic && ensure_target(st) {
        let mut cr = RECT::default();
        // SAFETY: out-pointer to a local.
        unsafe {
            let _ = GetClientRect(hwnd, &mut cr);
        }
        let u = ps.rcPaint;
        let full = st.gfx.full_paint
            || (u.left <= 0 && u.top <= 0 && u.right >= cr.right && u.bottom >= cr.bottom);
        let s = st.ui.scale();
        let (w, h) = st.ui.size;
        let dip = |r: &RECT| {
            Rect::new(
                r.left as f32 / s,
                r.top as f32 / s,
                r.right as f32 / s,
                r.bottom as f32 / s,
            )
        };
        let mut clips = [Rect::default(); MAX_PARTS];
        let n = if full {
            clips[0] = Rect::new(0.0, 0.0, w, h);
            1
        } else if nparts > 1 {
            for (c, r) in clips.iter_mut().zip(&parts[..nparts]) {
                *c = dip(r);
            }
            nparts
        } else {
            clips[0] = dip(&u);
            1
        };
        st.ui.theme = theme::current();
        let theme = st.ui.theme;
        let rt = st.gfx.rt.clone();
        if let Some(rt) = rt {
            let base: ID2D1RenderTarget =
                rt.cast().expect("an HWND render target is a render target");
            st.gfx.canvas.begin_frame();
            // SAFETY: one BeginDraw/EndDraw frame on our own target.
            unsafe {
                base.BeginDraw();
                base.SetTransform(&windows::Foundation::Numerics::Matrix3x2::identity());
            }
            let bg = theme.c(C::ListBg);
            for clip in &clips[..n] {
                // SAFETY: balanced clip push / pop inside the frame.
                unsafe {
                    if !full {
                        base.PushAxisAlignedClip(
                            &D2D_RECT_F {
                                left: clip.l,
                                top: clip.t,
                                right: clip.r,
                                bottom: clip.b,
                            },
                            D2D1_ANTIALIAS_MODE_ALIASED,
                        );
                    }
                    base.Clear(Some(&D2D1_COLOR_F {
                        r: bg.r,
                        g: bg.g,
                        b: bg.b,
                        a: 1.0,
                    }));
                }
                {
                    let mut p = Painter::new(&base, &mut st.gfx.canvas, theme, *clip);
                    st.handler.paint(&st.ui, &mut p);
                    for wdg in &st.ui.widgets {
                        if wdg.base().visible && wdg.paint_bounds().intersects(clip) {
                            wdg.paint(&mut p);
                        }
                    }
                    st.handler.paint_over(&st.ui, &mut p);
                }
                if !full {
                    // SAFETY: pops the clip pushed above.
                    unsafe { base.PopAxisAlignedClip() };
                }
            }
            // SAFETY: closes the frame opened above.
            let hr = unsafe { base.EndDraw(None, None) };
            match hr {
                Err(e) if e.code() == D2DERR_RECREATE_TARGET => {
                    st.gfx.rt = None;
                    st.gfx.canvas.reset();
                    st.gfx.full_paint = true;
                    st.ui.invalidate();
                }
                _ => st.gfx.full_paint = false,
            }
            if trace::on() {
                let area: f32 = clips[..n].iter().map(|c| c.w() * c.h() * s * s).sum();
                trace::record(trace::PAINT_DONE, area as u32);
            }
        }
    }
    // SAFETY: ends the paint begun above.
    unsafe {
        let _ = EndPaint(hwnd, &ps);
    }
}

/// Most separately painted parts of one frame.
const MAX_PARTS: usize = 4;

/// The update region as up to [`MAX_PARTS`] rectangles (device pixels), if
/// painting them one by one saves at least half of its bounding box;
/// otherwise 0 (paint the bounding box). No allocation.
fn update_parts(hwnd: HWND, out: &mut [RECT; MAX_PARTS]) -> usize {
    // RGNDATAHEADER (32 bytes) + 16 RECTs, 4-byte aligned.
    let mut buf = [0u32; (32 + 16 * 16) / 4];
    // SAFETY: a temporary region we own; GetRegionData writes at most the
    // size we pass into our local buffer, and we read the header and the
    // rectangles it reports from that buffer only.
    unsafe {
        let rgn = CreateRectRgn(0, 0, 0, 0);
        if rgn.is_invalid() {
            return 0;
        }
        let kind = GetUpdateRgn(hwnd, rgn, false);
        let mut n = 0;
        if kind == COMPLEXREGION {
            let got = GetRegionData(
                rgn,
                std::mem::size_of_val(&buf) as u32,
                Some(buf.as_mut_ptr().cast::<RGNDATA>()),
            );
            if got > 0 {
                let hdr = &*buf.as_ptr().cast::<RGNDATAHEADER>();
                let count = hdr.nCount as usize;
                let rects = std::slice::from_raw_parts(
                    buf.as_ptr()
                        .cast::<u8>()
                        .add(hdr.dwSize as usize)
                        .cast::<RECT>(),
                    count.min(16),
                );
                let b = hdr.rcBound;
                let area = |r: &RECT| i64::from(r.right - r.left) * i64::from(r.bottom - r.top);
                let sum: i64 = rects.iter().map(area).sum();
                if (2..=MAX_PARTS).contains(&count) && sum * 2 <= area(&b) {
                    out[..count].copy_from_slice(rects);
                    n = count;
                }
            }
        }
        let _ = DeleteObject(rgn.into());
        n
    }
}

fn lparam_xy(lp: LPARAM) -> (i32, i32) {
    (
        (lp.0 & 0xFFFF) as i16 as i32,
        ((lp.0 >> 16) & 0xFFFF) as i16 as i32,
    )
}

fn key_from(wp: WPARAM, lp: LPARAM) -> Key {
    // SAFETY: plain keyboard-state queries.
    let down = |vk: VIRTUAL_KEY| unsafe { GetKeyState(vk.0 as i32) } < 0;
    Key {
        vk: wp.0 as u16,
        ctrl: down(VK_CONTROL),
        shift: down(VK_SHIFT),
        alt: down(VK_MENU),
        repeat: (lp.0 >> 30) & 1 != 0,
    }
}

/// Answers a message that arrived while the state was borrowed.
fn reentrant(s: &Shared, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY (whole function): default processing and plain calls on our
    // own window; pointer parameters come from Windows for this message.
    unsafe {
        match msg {
            WM_NCCALCSIZE if wp.0 != 0 => LRESULT(0),
            WM_NCACTIVATE => DefWindowProcW(hwnd, msg, wp, LPARAM(-1)),
            WM_GETMINMAXINFO => {
                minmax(s, lp);
                LRESULT(0)
            }
            WM_WINDOWPOSCHANGING => {
                keep_fixed_size(s, hwnd, lp);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_SIZE => {
                s.pending_layout.set(true);
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                s.pending_capture.set(true);
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                BeginPaint(hwnd, &mut ps);
                let _ = EndPaint(hwnd, &ps);
                s.pending_paint.set(true);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            // A child control's notification (e.g. EN_KILLFOCUS while we
            // move the focus): deliver it again once we are free.
            WM_COMMAND => {
                let _ = PostMessageW(Some(hwnd), msg, wp, lp);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn minmax(s: &Shared, lp: LPARAM) {
    let scale = s.dpi.get() as f32 / 96.0;
    let (mw, mh) = s.min_size.get();
    // SAFETY: for WM_GETMINMAXINFO, lParam points to a MINMAXINFO.
    let mm = unsafe { &mut *(lp.0 as *mut MINMAXINFO) };
    mm.ptMinTrackSize.x = (mw * scale).round() as i32;
    mm.ptMinTrackSize.y = (mh * scale).round() as i32;
    if s.resize.get() == Resize::Vertical {
        let w = (s.base_width.get() * scale).round() as i32;
        mm.ptMinTrackSize.x = w;
        mm.ptMaxTrackSize.x = w;
    }
}

fn keep_fixed_size(s: &Shared, hwnd: HWND, lp: LPARAM) {
    if s.resize.get() != Resize::None || s.internal_size.get() {
        return;
    }
    // SAFETY: for WM_WINDOWPOSCHANGING, lParam points to a WINDOWPOS.
    let p = unsafe { &mut *(lp.0 as *mut WINDOWPOS) };
    // SAFETY: plain queries on our own window.
    unsafe {
        if p.flags.contains(SWP_NOSIZE) || IsIconic(hwnd).as_bool() || p.x <= -32000 {
            return;
        }
        let mut wr = RECT::default();
        let _ = GetWindowRect(hwnd, &mut wr);
        if wr.right > wr.left && wr.bottom > wr.top {
            p.cx = wr.right - wr.left;
            p.cy = wr.bottom - wr.top;
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        // SAFETY: for WM_NCCREATE, lParam points to the CREATESTRUCTW whose
        // lpCreateParams is the Rc::into_raw pointer from Window::create.
        unsafe {
            let cs = &*(lp.0 as *const CREATESTRUCTW);
            let raw = cs.lpCreateParams as *const Shared;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
            (*raw).adopted.set(true);
            (*raw).hwnd.set(hwnd);
            (*raw).dpi.set(dpi_of(hwnd));
            if let Ok(mut st) = (*raw).state.try_borrow_mut() {
                st.ui.hwnd = hwnd;
                st.ui.dpi = dpi_of(hwnd);
            }
        }
    }
    let Some(s) = shared_of(hwnd) else {
        // SAFETY: default processing for a window without state.
        return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    };
    if msg == WM_NCDESTROY {
        if let Ok(mut st) = s.state.try_borrow_mut() {
            st.gfx.rt = None;
            st.gfx.canvas.reset();
            st.ui.hwnd = HWND::default();
        }
        s.hwnd.set(HWND::default());
        // SAFETY: clears our slot and drops the reference it held (made by
        // Rc::into_raw in create); `s` keeps the object alive until we return.
        unsafe {
            let p = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *const Shared;
            if !p.is_null() {
                drop(Rc::from_raw(p));
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
    }
    if msg == WM_LBUTTONDOWN || msg == WM_LBUTTONDBLCLK {
        // Take the focus from child controls (search EDIT) before the state
        // is borrowed, so their focus notifications are handled normally.
        // SAFETY: focus query and change on our own window.
        unsafe {
            if GetFocus() != hwnd {
                let _ = SetFocus(Some(hwnd));
            }
        }
    }
    let r = match s.state.try_borrow_mut() {
        Ok(mut st) => on_message(&s, &mut st, hwnd, msg, wp, lp),
        Err(_) => return reentrant(&s, hwnd, msg, wp, lp),
    };
    flush_pending(&s);
    r
}

fn on_message(s: &Shared, st: &mut State, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if let Some(r) = st.handler.message(&mut st.ui, msg, wp, lp) {
        dispatch_events(st);
        return r;
    }
    let scale = st.ui.scale();
    let dips = |lp: LPARAM| {
        let (x, y) = lparam_xy(lp);
        (x as f32 / scale, y as f32 / scale)
    };
    // SAFETY (whole match): Win32 calls on our own window; pointer
    // parameters come from Windows for the message being handled.
    let r = unsafe {
        match msg {
            WM_NCCALCSIZE if wp.0 != 0 => LRESULT(0),
            WM_NCACTIVATE => {
                st.ui.active = wp.0 != 0;
                DefWindowProcW(hwnd, msg, wp, LPARAM(-1))
            }
            WM_NCHITTEST => {
                let (px, py) = lparam_xy(lp);
                let mut wr = RECT::default();
                let _ = GetWindowRect(hwnd, &mut wr);
                let resize = s.resize.get();
                let mut cp = POINT { x: px, y: py };
                let _ = ScreenToClient(hwnd, &mut cp);
                let (x, y) = (cp.x as f32 / scale, cp.y as f32 / scale);
                let widget = st.ui.widget_at(x, y);
                if resize != Resize::None && !IsZoomed(hwnd).as_bool() {
                    let b = st.ui.to_px(5.0).max(4);
                    // The caption group hangs from the top edge: over a
                    // widget only a thin top band resizes, so the buttons
                    // stay clickable right up to the edge.
                    let bt = if widget.is_some() {
                        st.ui.to_px(2.0).max(2)
                    } else {
                        b
                    };
                    let (t, bo) = (py < wr.top + bt, py >= wr.bottom - b);
                    let (l, r) = (px < wr.left + b, px >= wr.right - b);
                    if resize == Resize::Both {
                        let c = st.ui.to_px(12.0).max(8);
                        let (lc, rc, tc, bc) = (
                            px < wr.left + c,
                            px >= wr.right - c,
                            py < wr.top + c,
                            py >= wr.bottom - c,
                        );
                        if (t && lc) || (l && tc) {
                            return LRESULT(HTTOPLEFT as isize);
                        }
                        if (t && rc) || (r && tc) {
                            return LRESULT(HTTOPRIGHT as isize);
                        }
                        if (bo && lc) || (l && bc) {
                            return LRESULT(HTBOTTOMLEFT as isize);
                        }
                        if (bo && rc) || (r && bc) {
                            return LRESULT(HTBOTTOMRIGHT as isize);
                        }
                        if l {
                            return LRESULT(HTLEFT as isize);
                        }
                        if r {
                            return LRESULT(HTRIGHT as isize);
                        }
                    }
                    if t {
                        return LRESULT(HTTOP as isize);
                    }
                    if bo {
                        return LRESULT(HTBOTTOM as isize);
                    }
                }
                if widget.is_some() {
                    return LRESULT(HTCLIENT as isize);
                }
                match st.handler.hit_test(&st.ui, x, y) {
                    Some(Hit::Client) => LRESULT(HTCLIENT as isize),
                    Some(Hit::Grip) if resize == Resize::Both => LRESULT(HTBOTTOMRIGHT as isize),
                    Some(Hit::Grip) if resize == Resize::Vertical => LRESULT(HTBOTTOM as isize),
                    Some(Hit::Grip) => LRESULT(HTCLIENT as isize),
                    _ => LRESULT(HTCAPTION as isize),
                }
            }
            WM_GETMINMAXINFO => {
                minmax(s, lp);
                LRESULT(0)
            }
            WM_SYSCOMMAND => {
                let cmd = (wp.0 & 0xFFF0) as u32;
                if (cmd == SC_KEYMENU && lp.0 == 0)
                    || cmd == SC_MAXIMIZE
                    || (cmd == SC_SIZE && s.resize.get() == Resize::None)
                {
                    LRESULT(0)
                } else {
                    DefWindowProcW(hwnd, msg, wp, lp)
                }
            }
            WM_DPICHANGED => {
                let old = st.ui.size;
                let dpi = ((wp.0 >> 16) & 0xFFFF) as u32;
                let dpi = if dpi == 0 { 96 } else { dpi };
                st.ui.dpi = dpi;
                s.dpi.set(dpi);
                st.ui.tip_hide();
                if let Some(rt) = &st.gfx.rt {
                    rt.SetDpi(dpi as f32, dpi as f32);
                }
                st.gfx.canvas.reset();
                st.gfx.full_paint = true;
                let mut r = *(lp.0 as *const RECT);
                // Keep the DIP size exact: the suggested rect is rounded and
                // drifts by a pixel per monitor crossing.
                if old.0 > 0.0 && old.1 > 0.0 {
                    r.right = r.left + st.ui.to_px(old.0);
                    r.bottom = r.top + st.ui.to_px(old.1);
                }
                s.internal_size.set(true);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                s.internal_size.set(false);
                s.pending_layout.set(true);
                LRESULT(0)
            }
            WM_SIZE => {
                if wp.0 == SIZE_MINIMIZED as usize {
                    st.ui.tip_hide();
                    st.ui.update_animation();
                } else {
                    let (w, h) = ((lp.0 & 0xFFFF) as u32, ((lp.0 >> 16) & 0xFFFF) as u32);
                    resized(st, w, h);
                }
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                on_paint(st);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if !st.ui.tracking_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    st.ui.tracking_leave = TrackMouseEvent(&mut tme).is_ok();
                }
                let (x, y) = dips(lp);
                if st.ui.handler_capture {
                    st.handler.mouse(&mut st.ui, MouseEvent::Move(x, y));
                } else {
                    st.ui.mouse_move(x, y);
                    if st.ui.pressed.is_none() && st.ui.hover.is_none() {
                        st.handler.mouse(&mut st.ui, MouseEvent::Move(x, y));
                    } else if st.ui.hover.is_some() {
                        st.handler.mouse(&mut st.ui, MouseEvent::Leave);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                st.ui.tracking_leave = false;
                if st.ui.pressed.is_none() && !st.ui.handler_capture {
                    st.ui.set_hover(None);
                    st.ui.tip_hide();
                    st.handler.mouse(&mut st.ui, MouseEvent::Leave);
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                if GetFocus() != hwnd {
                    let _ = SetFocus(Some(hwnd));
                }
                let (x, y) = dips(lp);
                let dbl = msg == WM_LBUTTONDBLCLK;
                if !st.ui.mouse_down(x, y, dbl) {
                    st.ui.tip_hide();
                    let ev = if dbl {
                        MouseEvent::Double(x, y)
                    } else {
                        MouseEvent::Down(x, y)
                    };
                    if st.handler.mouse(&mut st.ui, ev) {
                        st.ui.handler_capture = true;
                        SetCapture(hwnd);
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = dips(lp);
                if st.ui.handler_capture {
                    st.ui.handler_capture = false;
                    release_capture_of(hwnd);
                    st.handler.mouse(&mut st.ui, MouseEvent::Up(x, y));
                } else if !st.ui.mouse_up(x, y) {
                    st.handler.mouse(&mut st.ui, MouseEvent::Up(x, y));
                }
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                if HWND(lp.0 as *mut _) != hwnd {
                    if st.ui.pressed.is_some() {
                        st.ui.cancel_press();
                    }
                    if st.ui.handler_capture {
                        st.ui.handler_capture = false;
                        st.handler.mouse(&mut st.ui, MouseEvent::Leave);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let (px, py) = lparam_xy(lp);
                let mut pt = POINT { x: px, y: py };
                let _ = ScreenToClient(hwnd, &mut pt);
                let (x, y) = (pt.x as f32 / scale, pt.y as f32 / scale);
                let notches = ((wp.0 >> 16) & 0xFFFF) as i16 as f32 / WHEEL_DELTA as f32;
                let mut used = false;
                if let Some(id) = st.ui.widget_at(x, y) {
                    if st.ui.widgets[id.0 as usize].base().enabled {
                        st.ui.with_widget(id, |w, cx| used = w.wheel(cx, notches));
                    }
                }
                if !used {
                    used = st.handler.wheel(&mut st.ui, x, y, notches);
                }
                if used {
                    LRESULT(0)
                } else {
                    DefWindowProcW(hwnd, msg, wp, lp)
                }
            }
            WM_TIMER => {
                match wp.0 {
                    TIMER_ANIM => {
                        let now = perf_counter();
                        let mut freq = 0i64;
                        let _ = QueryPerformanceFrequency(&mut freq);
                        let dt = if freq > 0 {
                            ((now - st.ui.last_tick) as f64 / freq as f64) as f32
                        } else {
                            0.033
                        };
                        st.ui.last_tick = now;
                        let dt = dt.clamp(0.0, 0.1);
                        if st.ui.is_really_visible() {
                            if st.ui.anim_requested {
                                st.handler.tick(&mut st.ui, dt);
                            }
                            for i in 0..st.ui.widgets.len() {
                                let w = &st.ui.widgets[i];
                                if w.base().visible && w.wants_tick() {
                                    st.ui
                                        .with_widget(WidgetId(i as u32), |w, cx| w.tick(cx, dt));
                                }
                            }
                        }
                        st.ui.update_animation();
                    }
                    TIMER_TIP => {
                        let _ = KillTimer(Some(hwnd), TIMER_TIP);
                        let ok = st.ui.hover.is_some()
                            && st.ui.tip_widget == st.ui.hover
                            && (st.ui.pressed.is_none()
                                || st.ui.hover.is_some_and(|h| {
                                    st.ui.widgets[h.0 as usize].tip_place() == TipPlace::AboveWidget
                                }));
                        if ok {
                            st.ui.tip_show();
                        }
                    }
                    TIMER_PROBE => st.ui.update_animation(),
                    id if id >= USER_TIMER_BASE => st.handler.timer(&mut st.ui, id),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_ACTIVATE => {
                st.ui.active = (wp.0 & 0xFFFF) as u32 != WA_INACTIVE;
                st.ui.update_animation();
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_ACTIVATEAPP | WM_SHOWWINDOW | WM_ENTERSIZEMOVE => {
                if msg == WM_ENTERSIZEMOVE || wp.0 == 0 {
                    st.ui.tip_hide();
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_WINDOWPOSCHANGING => {
                keep_fixed_size(s, hwnd, lp);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_WINDOWPOSCHANGED => {
                let p = &*(lp.0 as *const WINDOWPOS);
                let flags = p.flags;
                let r = DefWindowProcW(hwnd, msg, wp, lp);
                if flags.0 & (SWP_SHOWWINDOW.0 | SWP_HIDEWINDOW.0) != 0 {
                    st.ui.update_animation();
                }
                r
            }
            WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_THEMECHANGED => {
                // Re-read on any of these: "ImmersiveColorSet" (light/dark),
                // SPI_SETHIGHCONTRAST, system colours. apply_theme() repaints
                // the other windows; ours is busy, so mark it pending.
                let changed = theme::set_system(system_prefers_dark(), system_high_contrast());
                if changed {
                    s.pending_theme.set(true);
                    set_dark_frame(hwnd, theme::current().is_dark());
                    st.ui.invalidate();
                    let others: Vec<Rc<Shared>> = WINDOWS.with(|w| {
                        w.borrow()
                            .iter()
                            .filter_map(Weak::upgrade)
                            .filter(|o| o.hwnd.get() != hwnd)
                            .collect()
                    });
                    for o in others {
                        o.pending_theme.set(true);
                        set_dark_frame(o.hwnd.get(), theme::current().is_dark());
                        let _ = InvalidateRect(Some(o.hwnd.get()), None, false);
                        let _ = PostMessageW(Some(o.hwnd.get()), WM_NULL, WPARAM(0), LPARAM(0));
                    }
                    tooltip::theme_changed();
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_NULL => {
                // Wakes a window so flush_pending runs (theme changes).
                LRESULT(0)
            }
            WM_DWMCOMPOSITIONCHANGED => {
                // Windows 7: composition toggled (Basic ↔ Aero) drops the
                // extended frame, and with it the shadow; set it again.
                apply_frame(hwnd);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let key = key_from(wp, lp);
                let mut used = false;
                if key.vk == VK_TAB.0 && !key.ctrl && !key.alt {
                    st.ui.set_show_focus(true);
                    used = st.ui.focus_next(key.shift);
                }
                if !used {
                    if let Some(f) = st.ui.focus {
                        if st.ui.widgets[f.0 as usize].base().enabled {
                            st.ui.with_widget(f, |w, cx| used = w.key(cx, key));
                        }
                    }
                }
                if !used {
                    used = st.handler.key(&mut st.ui, key);
                }
                if used {
                    LRESULT(0)
                } else {
                    DefWindowProcW(hwnd, msg, wp, lp)
                }
            }
            WM_UPDATEUISTATE => {
                let action = (wp.0 & 0xFFFF) as u32;
                let flags = ((wp.0 >> 16) & 0xFFFF) as u32;
                if flags & UISF_HIDEFOCUS != 0 {
                    st.ui.set_show_focus(action == UIS_CLEAR);
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_SETFOCUS | WM_KILLFOCUS => {
                if msg == WM_KILLFOCUS {
                    st.ui.tip_hide();
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_CONTEXTMENU => {
                let (mut px, mut py) = lparam_xy(lp);
                let mut at = None;
                let mut widget = None;
                if lp.0 == -1 {
                    let mut wr = RECT::default();
                    let _ = GetWindowRect(hwnd, &mut wr);
                    px = wr.left + st.ui.to_px(8.0);
                    py = wr.top + st.ui.to_px(24.0);
                } else {
                    let mut c = POINT { x: px, y: py };
                    let _ = ScreenToClient(hwnd, &mut c);
                    let (x, y) = (c.x as f32 / scale, c.y as f32 / scale);
                    at = Some((x, y));
                    widget = st.ui.widget_at(x, y);
                }
                st.ui.tip_hide();
                if st.handler.context_menu(&mut st.ui, (px, py), at, widget) {
                    LRESULT(0)
                } else {
                    DefWindowProcW(hwnd, msg, wp, lp)
                }
            }
            WM_CLOSE => {
                if st.handler.close(&mut st.ui) {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                st.ui.tip_hide();
                let _ = KillTimer(Some(hwnd), TIMER_ANIM);
                let _ = KillTimer(Some(hwnd), TIMER_PROBE);
                st.ui.timer_on = false;
                st.ui.probe_on = false;
                st.handler.destroyed(&mut st.ui);
                if s.quit_on_close {
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    };
    dispatch_events(st);
    r
}

// ---------------------------------------------------------------------------
// Tooltip: one drawn popup per thread (native tooltips cannot take the skin)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum TipAnchor {
    /// Top-left at the point (below-right of the pointer).
    Below { x: i32, y: i32 },
    /// Centred on `cx`, bottom edge at `bottom`.
    Above { cx: i32, bottom: i32 },
}

mod tooltip {
    use super::*;

    struct Tip {
        hwnd: HWND,
        owner: HWND,
        text: String,
        dpi: u32,
        rt: Option<ID2D1HwndRenderTarget>,
        canvas: Canvas,
        visible: bool,
        /// Where it was last put (x, y, w, h in px), while visible.
        placed: Option<(i32, i32, i32, i32)>,
        /// The (w, h, corner) its window region was made for.
        shape: Option<(i32, i32, i32)>,
    }

    thread_local! {
        static TIP: RefCell<Option<Tip>> = const { RefCell::new(None) };
    }

    const TIP_CLASS: PCWSTR = w!("WinPlayerTip");

    fn style() -> TextStyle {
        TextStyle::role(theme::Font::Tooltip).no_ellipsis()
    }

    fn ensure() -> Option<HWND> {
        if let Some(h) = TIP.with(|t| t.borrow().as_ref().map(|t| t.hwnd)) {
            return Some(h);
        }
        // SAFETY: registers a class and creates the popup; drop shadow from
        // the class style (the design's hard 1,2 shadow needs per-pixel
        // alpha, which layered windows do not render reliably everywhere).
        let hwnd = unsafe {
            let inst = GetModuleHandleW(None).ok()?;
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_DROPSHADOW,
                lpfnWndProc: Some(tip_proc),
                hInstance: inst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: TIP_CLASS,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                TIP_CLASS,
                w!(""),
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                Some(inst.into()),
                None,
            )
            .ok()?
        };
        TIP.with(|t| {
            *t.borrow_mut() = Some(Tip {
                hwnd,
                owner: HWND::default(),
                text: String::new(),
                dpi: 96,
                rt: None,
                canvas: Canvas::default(),
                visible: false,
                placed: None,
                shape: None,
            })
        });
        Some(hwnd)
    }

    pub(super) fn show(owner: HWND, text: &str, anchor: TipAnchor, dpi: u32) {
        let Some(hwnd) = ensure() else { return };
        let s = dpi as f32 / 96.0;
        let (tw, _) = gfx::measure(text, &style());
        let w = ((tw + 14.0 + 2.0).ceil() * s).round() as i32;
        let h = (22.0 * s).round() as i32;
        let (x, y) = match anchor {
            TipAnchor::Below { x, y } => (x, y),
            TipAnchor::Above { cx, bottom } => (cx - w / 2, bottom - h),
        };
        let d = ((3.0 * s).round() as i32 * 2).max(2);
        // (repaint, move, reshape): a tip following the pointer is mostly
        // only moved, and pointer moves along the other axis change nothing.
        let (changed, moved, reshape) = TIP.with(|t| {
            let mut t = t.borrow_mut();
            let Some(t) = t.as_mut() else {
                return (false, false, false);
            };
            let changed = t.text != text || t.dpi != dpi || !t.visible;
            if t.text != text {
                t.text.clear();
                t.text.push_str(text);
            }
            t.owner = owner;
            if t.dpi != dpi {
                t.dpi = dpi;
                t.rt = None;
                t.canvas.reset();
            }
            t.visible = true;
            let moved = changed || t.placed != Some((x, y, w, h));
            t.placed = Some((x, y, w, h));
            let reshape = t.shape != Some((w, h, d));
            t.shape = Some((w, h, d));
            (changed, moved, reshape)
        });
        if !moved {
            return;
        }
        // SAFETY: positions and shows our own popup without activating it;
        // the region gives the rounded corners.
        unsafe {
            if reshape {
                let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, d, d);
                if SetWindowRgn(hwnd, Some(rgn), false) == 0 {
                    let _ = DeleteObject(rgn.into());
                    TIP.with(|t| {
                        if let Some(t) = t.borrow_mut().as_mut() {
                            t.shape = None;
                        }
                    });
                }
            }
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            if changed {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
    }

    pub(super) fn hide(owner: HWND) {
        let h = TIP.with(|t| {
            let mut t = t.borrow_mut();
            let t = t.as_mut()?;
            if !t.visible || (t.owner != owner && !owner.is_invalid()) {
                return None;
            }
            t.visible = false;
            t.placed = None;
            Some(t.hwnd)
        });
        if let Some(h) = h {
            // SAFETY: hides our own popup.
            unsafe {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
    }

    pub(super) fn theme_changed() {
        if let Some(h) = TIP.with(|t| t.borrow().as_ref().map(|t| t.hwnd)) {
            // SAFETY: repaint request for our own popup.
            unsafe {
                let _ = InvalidateRect(Some(h), None, false);
            }
        }
    }

    fn paint(t: &mut Tip) {
        let mut rc = RECT::default();
        // SAFETY: out-pointer to a local.
        unsafe {
            let _ = GetClientRect(t.hwnd, &mut rc);
        }
        let size = D2D_SIZE_U {
            width: rc.right.max(1) as u32,
            height: rc.bottom.max(1) as u32,
        };
        if let Some(rt) = &t.rt {
            // SAFETY: resizes our own target.
            if unsafe { rt.Resize(&size) }.is_err() {
                t.rt = None;
            }
        }
        if t.rt.is_none() {
            let Some(f) = gfx::d2d() else { return };
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: t.dpi as f32,
                dpiY: t.dpi as f32,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let hp = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd: t.hwnd,
                pixelSize: size,
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            // SAFETY: creates a target for our own popup.
            t.rt = unsafe { f.CreateHwndRenderTarget(&props, &hp) }.ok();
            t.canvas.reset();
        }
        let Some(rt) = t.rt.clone() else { return };
        let Ok(base) = rt.cast::<ID2D1RenderTarget>() else {
            return;
        };
        let s = t.dpi as f32 / 96.0;
        let r = Rect::new(0.0, 0.0, rc.right as f32 / s, rc.bottom as f32 / s);
        let th = theme::current();
        t.canvas.begin_frame();
        // SAFETY: one frame on our own target.
        unsafe {
            base.BeginDraw();
            let bg = th.c(C::TipBorder);
            base.Clear(Some(&D2D1_COLOR_F {
                r: bg.r,
                g: bg.g,
                b: bg.b,
                a: 1.0,
            }));
        }
        {
            let mut p = Painter::new(&base, &mut t.canvas, th, r);
            p.fill_round(r, 3.0, th.g(G::Tip));
            p.stroke_round(r, 3.0, th.c(C::TipBorder));
            p.text(
                &t.text,
                Rect::new(r.l + 7.0, r.t, r.r - 6.0, r.b),
                &style(),
                th.c(C::TipText),
            );
        }
        // SAFETY: closes the frame.
        if let Err(e) = unsafe { base.EndDraw(None, None) } {
            if e.code() == D2DERR_RECREATE_TARGET {
                t.rt = None;
            }
        }
    }

    extern "system" fn tip_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        // SAFETY (whole function): paint/default processing of our popup.
        unsafe {
            match msg {
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    BeginPaint(hwnd, &mut ps);
                    TIP.with(|t| {
                        if let Ok(mut t) = t.try_borrow_mut() {
                            if let Some(t) = t.as_mut() {
                                paint(t);
                            }
                        }
                    });
                    let _ = EndPaint(hwnd, &ps);
                    LRESULT(0)
                }
                WM_ERASEBKGND => LRESULT(1),
                WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
                WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
                _ => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
    }
}
