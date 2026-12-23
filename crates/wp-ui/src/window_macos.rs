//! What the winit backend needs from AppKit and winit has no call for (the
//! counterpart of `window_x11.rs`), and the parts of being a Mac app that
//! belong to the windows.
//!
//! * **Coordinates**: one system of pixels over all screens
//!   ([`mac_logic::Screens`]). Windows are moved and sized through their
//!   frame, with the top-left corner fixed.
//! * **Menus and tooltips** are windows of winit's class like all others,
//!   which could become the key window. They must not: AppKit asks
//!   `canBecomeKeyWindow`, and [`patch_window_class`] makes winit's class
//!   answer no for the windows in [`PANELS`]. (An `NSPanel` would do the
//!   same, but winit makes no panels, and changing an object's class would
//!   break the key-value observation winit has on it.) A window with an
//!   owner is attached to it as a child window while it is shown, so it
//!   stays above it, moves with it and leaves the screen with it.
//! * **Pointer moves** are sent to the key window only, so every window has
//!   a tracking area: menus follow the pointer, and an inactive window
//!   shows what is under it as on Windows.
//! * **Levels**: "on top" is `NSFloatingWindowLevel`, menus are at the level
//!   of menus. No window joins all Spaces or is an auxiliary window of a
//!   full-screen Space, so none of them, on top or not, ever appears over
//!   another app's full-screen Space.
//! * **The application delegate** is winit's object. Its class lacks the
//!   methods that open documents, answer a click on the Dock icon and are
//!   asked before the app ends; [`add_delegate_methods`] adds them. They end
//!   up in the function given to [`set_app_handler`].
//!
//! Everything here runs on the main thread and does nothing on another.
//! Written on Linux against the AppKit bindings, which check every call's
//! types; see `scripts/e2e-macos.sh` for the test on a real Mac.

use std::cell::{Cell, RefCell};
use std::ffi::CString;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::encode::Encode;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{sel, AnyThread, ClassType, MainThreadMarker};
use objc2_app_kit::{
    NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSApplicationActivationPolicy,
    NSApplicationTerminateReply, NSColor, NSEvent, NSEventMask, NSFloatingWindowLevel,
    NSMenuDidBeginTrackingNotification, NSNormalWindowLevel, NSPopUpMenuWindowLevel, NSScreen,
    NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindow, NSWindowCollectionBehavior,
    NSWindowLevel, NSWindowOrderingMode,
};
use objc2_foundation::{
    ns_string, NSArray, NSDictionary, NSNotification, NSNotificationCenter, NSNumber, NSPoint,
    NSRect, NSSize, NSUserDefaults, NSURL,
};
use winit::dpi::PhysicalSize;
use winit::event::MouseButton as WinitButton;
use winit::keyboard::ModifiersState;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window as WinitWindow, WindowAttributes};

use super::mac_logic::{self, Points, Screens};
use crate::ui::{Bars, HitArea, Modifiers, Monitor, PxRect, WindowOptions};
use crate::widget::Key;

/// The level of tooltips: above menus, which have tooltips too.
const TIP_LEVEL: NSWindowLevel = 102;

thread_local! {
    /// The windows that never become the key window: menus and tooltips
    /// (addresses, never followed).
    static PANELS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    /// winit's own answer to `canBecomeKeyWindow`.
    static CAN_BECOME_KEY: Cell<Option<AskWindow>> = const { Cell::new(None) };
    /// The Control key is down.
    static CONTROL: Cell<bool> = const { Cell::new(false) };
    /// The left button is down as a right one (a click with Control).
    static CONTROL_CLICK: Cell<bool> = const { Cell::new(false) };
    /// Hears presses in other apps while a menu is open.
    static PRESSES: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    static APP_HANDLER: RefCell<Option<AppHandler>> = const { RefCell::new(None) };
    /// What came before there was a handler.
    static WAITING: RefCell<Vec<AppRequest>> = const { RefCell::new(Vec::new()) };
}

type AskWindow = extern "C-unwind" fn(&NSWindow, Sel) -> Bool;
type AppHandler = std::rc::Rc<dyn Fn(AppRequest)>;

fn mtm() -> Option<MainThreadMarker> {
    MainThreadMarker::new()
}

/// winit's view and window.
fn native(w: &WinitWindow) -> Option<(Retained<NSView>, Retained<NSWindow>)> {
    mtm()?;
    let RawWindowHandle::AppKit(h) = w.window_handle().ok()?.as_raw() else {
        return None;
    };
    // SAFETY: winit's handle holds its live content view, and `w` keeps it
    // alive while it is retained here. We are on the main thread.
    let view: Retained<NSView> = unsafe { Retained::retain(h.ns_view.as_ptr().cast()) }?;
    let window = view.window()?;
    Some((view, window))
}

/// The shared state of one of our windows by its native one.
fn shared(w: &NSWindow) -> Option<std::rc::Rc<super::Shared>> {
    super::find(std::ptr::from_ref(w) as usize as u64)
}

fn native_of(id: u64) -> Option<Retained<NSWindow>> {
    let w = super::find(id)?.win()?;
    native(&w).map(|n| n.1)
}

// ---------------------------------------------------------------------------
// Coordinates
// ---------------------------------------------------------------------------

/// The height that turns AppKit's coordinates upside down: the primary
/// screen's.
fn flip_height(m: MainThreadMarker) -> f64 {
    NSScreen::screens(m)
        .firstObject()
        .map_or(0.0, |s| s.frame().size.height)
}

fn from_ns(r: NSRect, flip: f64) -> Points {
    Points {
        x: r.origin.x,
        y: flip - (r.origin.y + r.size.height),
        w: r.size.width,
        h: r.size.height,
    }
}

fn to_ns(p: Points, flip: f64) -> NSRect {
    NSRect::new(NSPoint::new(p.x, flip - (p.y + p.h)), NSSize::new(p.w, p.h))
}

fn screens(m: MainThreadMarker) -> Screens {
    let flip = flip_height(m);
    let list = NSScreen::screens(m)
        .iter()
        .map(|s| mac_logic::Screen {
            frame: from_ns(s.frame(), flip),
            visible: from_ns(s.visibleFrame(), flip),
            scale: s.backingScaleFactor(),
        })
        .collect();
    Screens(list)
}

fn frame(m: MainThreadMarker, w: &NSWindow) -> Points {
    from_ns(w.frame(), flip_height(m))
}

fn set_frame(m: MainThreadMarker, w: &NSWindow, p: Points) {
    let r = to_ns(p, flip_height(m));
    if w.frame() != r {
        w.setFrame_display(r, false);
    }
}

/// The scale the window's sizes are counted in now.
fn scale_of(m: MainThreadMarker, w: &NSWindow) -> f64 {
    shared(w).map_or_else(|| screen_scale(m, w), |s| f64::from(s.dpi.get()) / 96.0)
}

/// The scale of the screen the window is on (also a hidden one, which
/// AppKit counts to the screen it was on last).
fn screen_scale(m: MainThreadMarker, w: &NSWindow) -> f64 {
    screens(m)
        .of_frame(frame(m, w))
        .map_or_else(|| w.backingScaleFactor(), |s| s.scale)
}

/// Pixels per DIP on the screen the window is on.
pub(super) fn scale_factor(w: &WinitWindow) -> f64 {
    mtm()
        .zip(native(w))
        .map_or_else(|| w.scale_factor(), |(m, (_, n))| screen_scale(m, &n))
}

/// Whether winit's news of a change to this scale is out of date. It sends
/// the scale a window was created with later, from the loop, and by then
/// the window may be on another screen.
pub(super) fn stale_scale(w: &WinitWindow, scale: f64) -> bool {
    w.scale_factor() != scale
}

/// The window's size in pixels of the scale it is counted in now. (winit
/// tells it in those of the screen, which may have changed since.)
pub(super) fn size(w: &WinitWindow) -> Option<(i32, i32)> {
    let (m, (_, n)) = mtm().zip(native(w))?;
    let (f, scale) = (n.frame().size, scale_of(m, &n));
    let px = |v: f64| (v * scale).round() as i32;
    Some((px(f.width), px(f.height)))
}

/// The top-left of the window on the screen.
pub(super) fn origin(w: &WinitWindow) -> Option<(i32, i32)> {
    let (m, (_, n)) = mtm().zip(native(w))?;
    Some(screens(m).origin_px(frame(m, &n)))
}

/// The pointer on the screen.
pub(super) fn cursor() -> Option<(i32, i32)> {
    let m = mtm()?;
    let p = NSEvent::mouseLocation();
    Some(screens(m).point_px(p.x, flip_height(m) - p.y))
}

/// Moves (and with `size` resizes) the window.
pub(super) fn place(w: &WinitWindow, at: (i32, i32), size: Option<(i32, i32)>) {
    let Some((m, (_, n))) = mtm().zip(native(w)) else {
        return;
    };
    let old = frame(m, &n);
    let scale = scale_of(m, &n);
    let px = size.unwrap_or(((old.w * scale) as i32, (old.h * scale) as i32));
    let (x, y, there) = screens(m).corner_points(at, px);
    // A tooltip is no window of `super::find`; its size is in the pixels of
    // the screen it appears on.
    let scale = shared(&n).map_or(there, |_| scale);
    let (w, h) = size.map_or((old.w, old.h), |(w, h)| {
        (f64::from(w.max(1)) / scale, f64::from(h.max(1)) / scale)
    });
    set_frame(m, &n, Points { x, y, w, h });
}

/// Gives the window this size (pixels); its top-left corner stays.
pub(super) fn resize(w: &WinitWindow, size: PhysicalSize<u32>) {
    let Some((m, (_, n))) = mtm().zip(native(w)) else {
        return;
    };
    let scale = scale_of(m, &n);
    let p = Points {
        w: f64::from(size.width.max(1)) / scale,
        h: f64::from(size.height.max(1)) / scale,
        ..frame(m, &n)
    };
    set_frame(m, &n, p);
}

/// The screens, the one with the menu bar first.
pub(super) fn monitors() -> Vec<PxRect> {
    mtm().map_or_else(Vec::new, |m| screens(m).monitors())
}

/// The screens with their work areas.
pub(super) fn layout() -> Vec<Monitor> {
    mtm().map_or_else(Vec::new, |m| screens(m).layout(hidden_bars()))
}

/// A menu bar or a Dock that hides itself comes out at its edge when the
/// pointer is there, and no work area shows it: the user's settings do.
fn hidden_bars() -> Bars {
    let own = NSUserDefaults::standardUserDefaults();
    let dock = NSUserDefaults::initWithSuiteName(
        NSUserDefaults::alloc(),
        Some(ns_string!("com.apple.dock")),
    );
    let hides = (dock.as_ref()).is_some_and(|d| d.boolForKey(ns_string!("autohide")));
    let side = (dock.filter(|_| hides))
        .and_then(|d| d.stringForKey(ns_string!("orientation")))
        .map(|s| s.to_string());
    Bars {
        // (In the settings of all apps, which every app sees.)
        top: own.boolForKey(ns_string!("_HIHideMenuBar")),
        left: side.as_deref() == Some("left"),
        right: side.as_deref() == Some("right"),
    }
}

/// Whether windows can be put off the screen and stay there: AppKit keeps
/// only those with a title bar on it.
pub(super) fn edge_support() -> bool {
    true
}

/// (See `window_x11.rs`: here windows go off the screen.)
pub(super) const CUTS: bool = false;

pub(super) fn cut(_w: &WinitWindow, _part: Option<PxRect>) {}

pub(super) fn is_cut(_w: &WinitWindow) -> bool {
    false
}

/// The part of a screen that the menu bar and the Dock leave free.
pub(super) fn work_area(monitor: PxRect) -> PxRect {
    mtm().map_or(monitor, |m| screens(m).work_area(monitor))
}

// ---------------------------------------------------------------------------
// Making windows
// ---------------------------------------------------------------------------

/// There is one, in the sense of the backend: the system keeps the focus,
/// and moves windows.
pub(super) fn has_wm() -> bool {
    true
}

/// Whether a size that was asked for is given by the time the call
/// returns.
pub(super) const RESIZES_AT_ONCE: bool = true;

/// Whether typing with these modifiers makes text (Option types special
/// characters).
pub(super) fn types_text(m: Modifiers) -> bool {
    !m.ctrl && !CONTROL.with(Cell::get)
}

pub(super) fn attributes(a: WindowAttributes, _opts: &WindowOptions) -> WindowAttributes {
    a
}

pub(super) fn tip_attributes(a: WindowAttributes) -> WindowAttributes {
    a
}

/// `-canBecomeKeyWindow` of winit's window class.
extern "C-unwind" fn can_become_key(w: &NSWindow, cmd: Sel) -> Bool {
    let id = std::ptr::from_ref(w) as usize;
    if PANELS.with(|p| p.try_borrow().is_ok_and(|p| p.contains(&id))) {
        return Bool::NO;
    }
    CAN_BECOME_KEY
        .with(Cell::get)
        .map_or(Bool::YES, |f| f(w, cmd))
}

/// Replaces `canBecomeKeyWindow` of winit's window class (once).
fn patch_window_class() {
    if CAN_BECOME_KEY.with(Cell::get).is_some() {
        return;
    }
    let cmd = sel!(canBecomeKeyWindow);
    let ours = AnyClass::get(c"WinitWindow").and_then(|c| c.instance_method(cmd));
    let inherited = NSWindow::class().instance_method(cmd);
    let (Some(ours), Some(inherited)) = (ours, inherited) else {
        return;
    };
    if std::ptr::eq(ours, inherited) {
        // It stopped overriding the method: a change would be to every
        // window of AppKit. Menus then take the keyboard when clicked.
        return;
    }
    // SAFETY: `AskWindow` is this method's signature (`BOOL` for `self` and
    // `_cmd`), as is `can_become_key`'s; function pointers have one size.
    unsafe {
        let f = std::mem::transmute::<AskWindow, Imp>(can_become_key);
        let before = ours.set_implementation(f);
        CAN_BECOME_KEY.with(|c| c.set(Some(std::mem::transmute::<Imp, AskWindow>(before))));
    }
}

fn is_panel(n: &NSWindow) -> bool {
    let id = std::ptr::from_ref(n) as usize;
    PANELS.with(|p| p.borrow().contains(&id))
}

fn make_panel(n: &NSWindow) {
    patch_window_class();
    PANELS.with(|p| p.borrow_mut().push(std::ptr::from_ref(n) as usize));
    n.setCollectionBehavior(
        NSWindowCollectionBehavior::Transient
            | NSWindowCollectionBehavior::IgnoresCycle
            | NSWindowCollectionBehavior::FullScreenNone,
    );
}

/// Finishes a new, still hidden window: at `pos`, with the size of the
/// options, so that it belongs to the right screen before its scale counts.
pub(super) fn first_place(w: &WinitWindow, opts: &WindowOptions) {
    let Some((m, (_, n))) = mtm().zip(native(w)) else {
        return;
    };
    let s = screens(m);
    let size = (f64::from(opts.size.0), f64::from(opts.size.1));
    let (x, y) = match opts.pos {
        // (Which screen: decided with the size in DIPs, which is at most
        // the one in pixels.)
        Some(at) => {
            let (x, y, _) = s.corner_points(at, (size.0 as i32, size.1 as i32));
            (x, y)
        }
        None => (0.0, 0.0),
    };
    set_frame(
        m,
        &n,
        Points {
            x,
            y,
            w: size.0,
            h: size.1,
        },
    );
}

/// Finishes a new, still hidden window.
pub(super) fn created(w: &WinitWindow, opts: &WindowOptions) {
    let Some((view, n)) = native(w) else { return };
    if opts.no_activate {
        make_panel(&n);
    } else {
        // (A window without a title bar has no full-screen button, and the
        // app no full-screen mode.)
        let mut b = NSWindowCollectionBehavior::FullScreenNone;
        if opts.owner.is_none() {
            // In one Space, also on top: AppKit's default for a window at
            // another level than the normal one is to float in all.
            b |= NSWindowCollectionBehavior::Managed;
        }
        if opts.tool || opts.owner.is_some() {
            b |= NSWindowCollectionBehavior::IgnoresCycle;
        }
        n.setCollectionBehavior(b);
    }
    // winit registers every window as a drop target.
    n.unregisterDraggedTypes();
    // Pointer moves come from the tracking area, for every window alike.
    n.setAcceptsMouseMovedEvents(false);
    let options = NSTrackingAreaOptions::MouseMoved
        | NSTrackingAreaOptions::ActiveAlways
        | NSTrackingAreaOptions::InVisibleRect;
    // SAFETY: the owner is the view itself, which removes its tracking
    // areas before it goes, and implements `mouseMoved:` (winit's view
    // does, for the moves of the key window). There is no user info.
    let area = unsafe {
        NSTrackingArea::initWithRect_options_owner_userInfo(
            NSTrackingArea::alloc(),
            NSRect::ZERO,
            options,
            Some(&view),
            None,
        )
    };
    view.addTrackingArea(&area);
}

/// Hears of the pointer coming and going, also while another app is active,
/// or no more. (winit's own tracking rectangle is an old call whose
/// documentation does not promise that.)
pub(super) fn watch_pointer(w: &WinitWindow, on: bool) {
    let Some((view, _)) = native(w) else { return };
    let options = NSTrackingAreaOptions::MouseEnteredAndExited
        | NSTrackingAreaOptions::ActiveAlways
        | NSTrackingAreaOptions::InVisibleRect;
    for a in view
        .trackingAreas()
        .iter()
        .filter(|a| a.options() == options)
    {
        view.removeTrackingArea(&a);
    }
    if on {
        // SAFETY: as in `created`; winit's view implements `mouseEntered:`
        // and `mouseExited:`.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                options,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
    }
}

/// The window is about to be destroyed.
pub(super) fn destroying(w: &WinitWindow) {
    if let Some((_, n)) = native(w) {
        detach(&n);
        let id = std::ptr::from_ref(&*n) as usize;
        PANELS.with(|p| p.borrow_mut().retain(|&p| p != id));
    }
}

/// Whether files can be dropped on the window.
pub(super) fn accept_files(w: &WinitWindow, on: bool) {
    let Some((_, n)) = native(w) else { return };
    if on {
        // The type winit's `draggingEntered:` reads.
        n.registerForDraggedTypes(&NSArray::from_slice(&[ns_string!("NSFilenamesPboardType")]));
    } else {
        n.unregisterDraggedTypes();
    }
}

/// Shapes the tooltip window: rounded corners (`corner` = their diameter),
/// and the pointer goes through it. False if it did not work.
pub(super) fn shape_tip(win: &WinitWindow, _w: i32, _h: i32, corner: i32) -> bool {
    let Some((m, (view, n))) = mtm().zip(native(win)) else {
        return false;
    };
    if !is_panel(&n) {
        make_panel(&n);
        n.setLevel(TIP_LEVEL);
        n.setIgnoresMouseEvents(true);
        n.setHidesOnDeactivate(true);
        n.setOpaque(false);
        n.setBackgroundColor(Some(&NSColor::clearColor()));
    }
    let Some(layer) = view.layer() else {
        return false;
    };
    layer.setCornerRadius(f64::from(corner) / 2.0 / screen_scale(m, &n));
    layer.setMasksToBounds(true);
    n.invalidateShadow();
    true
}

// ---------------------------------------------------------------------------
// Showing them
// ---------------------------------------------------------------------------

fn level_of(opts: &WindowOptions, topmost: bool) -> NSWindowLevel {
    if opts.no_activate {
        NSPopUpMenuWindowLevel
    } else if topmost {
        NSFloatingWindowLevel
    } else {
        NSNormalWindowLevel
    }
}

/// The level of one of our windows: its own, but never below its owner's,
/// which would cover it.
fn level(s: &super::Shared) -> NSWindowLevel {
    let own = level_of(&s.opts, s.topmost.get());
    let owner = s.opts.owner.and_then(|o| super::find(o.raw()));
    owner.map_or(own, |o| own.max(level(&o)))
}

/// Attaches the window to its owner, if that is on the screen.
fn attach(s: &super::Shared, n: &NSWindow) {
    let owner = s.opts.owner.and_then(|o| native_of(o.raw()));
    if let Some(o) = owner.filter(|o| o.isVisible() && n.parentWindow().is_none()) {
        // SAFETY: an owner exists before the windows it owns, so there is
        // no cycle of parents.
        unsafe { o.addChildWindow_ordered(n, NSWindowOrderingMode::Above) };
        // (AppKit may have given it its parent's level.)
        n.setLevel(level(s));
    }
}

/// Takes the window from its owner.
fn detach(n: &NSWindow) {
    if let Some(p) = n.parentWindow() {
        p.removeChildWindow(n);
    }
}

pub(super) fn before_show(
    w: &WinitWindow,
    opts: &WindowOptions,
    topmost: bool,
    _skip_taskbar: bool,
    _activate: bool,
    _minimized: bool,
) {
    if let Some((_, n)) = native(w) {
        n.setLevel(level_of(opts, topmost));
    }
}

/// Shows the window, with the keyboard if `activate`, or hides it.
pub(super) fn set_visible(w: &WinitWindow, on: bool, activate: bool) {
    let Some((_, n)) = native(w) else { return };
    if !on {
        detach(&n);
        n.orderOut(None);
        return;
    }
    if activate {
        self::activate(w);
    } else {
        // Also while another app is active: the mini window appears then.
        n.orderFrontRegardless();
    }
    let Some(s) = shared(&n) else { return };
    attach(&s, &n);
    // Those it owns left the screen with it, or were shown without it.
    let id = Some(crate::ui::WinId::from_raw(s.id.get()));
    for o in super::windows() {
        if o.opts.owner == id && o.shown.get() {
            if let Some(w) = o.win() {
                set_visible(&w, true, false);
            }
        }
    }
}

pub(super) fn after_hide(_w: &WinitWindow) {}

/// Always on top (already in the window's state), for a window that is
/// shown; the windows it owns stay above it.
pub(super) fn set_topmost(_w: &WinitWindow, _on: bool) {
    for s in super::windows().iter().filter(|s| s.shown.get()) {
        if let Some((_, n)) = s.win().and_then(|w| native(&w)) {
            let to = level(s);
            if n.level() != to {
                n.setLevel(to);
            }
        }
    }
}

/// The app has a Dock icon or not, hidden windows or none: here this is the
/// app's, not a window's.
pub(super) const SKIP_IS_THE_APPS: bool = true;

/// Takes the app out of the Dock and Command+Tab, or puts it back: an
/// "accessory" app has windows and a menu-bar item, but no Dock icon and no
/// menus in the menu bar. (The key equivalents of those menus go on working
/// while one of its windows has the keyboard.)
pub(super) fn set_skip_taskbar(_w: &WinitWindow, on: bool) {
    let Some(m) = mtm() else { return };
    let to = if on {
        NSApplicationActivationPolicy::Accessory
    } else {
        NSApplicationActivationPolicy::Regular
    };
    let app = NSApplication::sharedApplication(m);
    if app.activationPolicy() == to {
        return;
    }
    let key = focused().filter(|_| app.isActive()).and_then(super::find);
    app.setActivationPolicy(to);
    // The change takes the activation from the app and may hide its windows.
    if let Some(w) = key.and_then(|s| s.win()) {
        activate(&w);
    }
}

/// Whether the window is on the screen now: not hidden (alone or with the
/// app), in the Dock, or on another Space.
pub(super) fn viewable(w: &WinitWindow) -> bool {
    native(w).is_some_and(|(_, n)| n.isVisible() && !n.isMiniaturized() && n.isOnActiveSpace())
}

/// Whether the window is in the Dock, and whether it is [`viewable`].
pub(super) fn on_screen(w: &WinitWindow) -> (bool, bool) {
    let minimized = native(w).is_some_and(|(_, n)| n.isMiniaturized());
    (minimized, viewable(w))
}

/// Whether the window fills its screen's work area. (`isZoomed` does not
/// work without a title bar, and winit's way around that changes the
/// window's style for the question.)
pub(super) fn maximized(w: &WinitWindow) -> bool {
    let Some((m, (_, n))) = mtm().zip(native(w)) else {
        return false;
    };
    let f = frame(m, &n);
    screens(m).of_frame(f).is_some_and(|s| s.visible == f)
}

pub(super) fn minimize(w: &WinitWindow) {
    if let Some((_, n)) = native(w) {
        n.miniaturize(None);
    }
}

/// Brings the window (and the app) to the front with the keyboard focus,
/// restoring it if it is in the Dock.
pub(super) fn activate(w: &WinitWindow) {
    let Some((m, (_, n))) = mtm().zip(native(w)) else {
        return;
    };
    let app = NSApplication::sharedApplication(m);
    if app.isHidden() {
        app.unhide(None);
    }
    // (`activate`, its successor, exists from macOS 14 on, and leaves an
    // app in the background that another one has not made way for.)
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    if n.isMiniaturized() {
        n.deminiaturize(None);
    }
    n.makeKeyAndOrderFront(None);
}

/// The window that has the keyboard focus (0 = none of ours).
pub(super) fn focused() -> Option<u64> {
    let app = NSApplication::sharedApplication(mtm()?);
    let key = app.keyWindow().filter(|w| w.isKeyWindow());
    // (winit's window id is the address of the window.)
    Some(key.map_or(0, |w| std::ptr::from_ref(&*w) as usize as u64))
}

/// Lets the system move the window with the held button. Resizing is done
/// by the backend: outside the few points at the edges where AppKit does
/// it for every resizable window, which it does before the event gets here.
pub(super) fn drag(w: &WinitWindow, area: HitArea) -> bool {
    super::resize_direction(area).is_none() && w.drag_window().is_ok()
}

// ---------------------------------------------------------------------------
// Input
// ---------------------------------------------------------------------------

/// Command is the modifier of shortcuts, in the place of Ctrl.
pub(super) fn modifiers(m: ModifiersState) -> Modifiers {
    CONTROL.with(|c| c.set(m.control_key()));
    Modifiers {
        ctrl: m.super_key(),
        shift: m.shift_key(),
        alt: m.alt_key(),
    }
}

/// See [`mac_logic::keys`].
pub(super) fn keys(k: Key, in_field: bool) -> (Key, Option<Key>) {
    mac_logic::keys(k, CONTROL.with(Cell::get), in_field)
}

/// A click with Control held is a click with the right button.
pub(super) fn button(b: WinitButton, pressed: bool) -> WinitButton {
    if b != WinitButton::Left {
        return b;
    }
    let right = if pressed {
        let c = CONTROL.with(Cell::get);
        CONTROL_CLICK.with(|r| r.set(c));
        c
    } else {
        CONTROL_CLICK.with(|r| r.replace(false))
    };
    if right {
        WinitButton::Right
    } else {
        b
    }
}

/// Taking the keyboard for a menu that has no window in front is not needed
/// here: the menu-bar item's menu is AppKit's own.
pub(super) fn watch_keys(_on: bool) {}

/// Every window can be minimised to the Dock.
pub(super) fn can_minimize() -> bool {
    true
}

/// Calls [`super::pressed_at`] for every press in another app (a panel, the
/// desktop, a menu-bar item), or stops. Needs no permission: that is asked
/// for keys only.
pub(super) fn watch_presses(on: bool) {
    PRESSES.with(|p| {
        let mut p = p.borrow_mut();
        if on == p.is_some() || mtm().is_none() {
            return;
        }
        if let Some(monitor) = p.take() {
            // SAFETY: the object `addGlobalMonitor…` returned, once.
            unsafe { NSEvent::removeMonitor(&monitor) };
            return;
        }
        let press = RcBlock::new(|_: NonNull<NSEvent>| {
            if let Some((x, y)) = cursor() {
                super::post(move || super::pressed_at(x, y));
            }
        });
        let mask =
            NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
        *p = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &press);
    });
}

// ---------------------------------------------------------------------------
// The application
// ---------------------------------------------------------------------------

/// What the system asks of the app ([`set_app_handler`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppRequest {
    /// Open these files (absolute paths): "Open With", a double click in
    /// the Finder, files dropped on the Dock icon.
    Open(Vec<String>),
    /// The Dock icon was clicked, or the app opened again, while no window
    /// is on the screen.
    Reopen,
    /// End: the Dock's Quit, logging out, shutting down. Whatever the
    /// handler gives to [`post`](super::post) runs at once, and the process
    /// ends after it if that called [`quit`](super::quit).
    Quit,
}

/// Who gets the system's requests to the app; what came before is handed
/// over at once. `f` is called on the UI thread, outside the windows' handlers.
pub fn set_app_handler(f: impl Fn(AppRequest) + 'static) {
    let f: AppHandler = std::rc::Rc::new(f);
    APP_HANDLER.with(|h| *h.borrow_mut() = Some(f.clone()));
    for r in WAITING.with(RefCell::take) {
        f(r);
    }
}

/// Forgets the handler.
pub fn clear_app_handler() {
    APP_HANDLER.with(|h| *h.borrow_mut() = None);
}

fn request(r: AppRequest) {
    let f = APP_HANDLER.with(|h| h.borrow().clone());
    match f {
        Some(f) => f(r),
        None => WAITING.with(|w| w.borrow_mut().push(r)),
    }
}

/// Command+W: asks the window with the keyboard focus to close, as its
/// close button would. False if none of ours has it.
pub fn close_key_window() -> bool {
    let id = focused().unwrap_or(0);
    let there = super::find(id).is_some();
    if there {
        super::defer(move || {
            if let Some(s) = super::find(id) {
                super::close(&s, super::CloseBy::User);
            }
        });
    }
    there
}

/// Command+M: puts the window with the keyboard focus into the Dock (not
/// one that belongs to another).
pub fn minimize_key_window() -> bool {
    let s = focused().and_then(super::find);
    let Some(s) = s.filter(|s| s.opts.owner.is_none()) else {
        return false;
    };
    // (From the menu's action, outside every handler of the window.)
    super::defer(move || {
        let mut stays = false;
        super::dispatch(&s, |ui, h| {
            stays = ui.tell_place(h, super::PlaceEvent::Minimize)
        });
        if let Some(w) = s.win().filter(|_| !stays) {
            minimize(&w);
        }
    });
    true
}

/// Whether the system is in dark mode.
pub(super) fn system_dark() -> bool {
    let Some(m) = mtm() else { return false };
    let now = NSApplication::sharedApplication(m).effectiveAppearance();
    // SAFETY: constants of AppKit, there since macOS 10.14.
    let (light, dark) = unsafe { (NSAppearanceNameAqua, NSAppearanceNameDarkAqua) };
    now.bestMatchFromAppearancesWithNames(&NSArray::from_slice(&[light, dark]))
        .is_some_and(|n| *n == *dark)
}

/// Before the application object exists.
pub(super) fn before_init() {
    let (no, yes) = (NSNumber::new_bool(false), NSNumber::new_bool(true));
    let (no, yes): (&AnyObject, &AnyObject) = (&no, &yes);
    // (AppKit compares this one with the text.)
    let no_text: &AnyObject = ns_string!("NO");
    let defaults = NSDictionary::from_slices(
        &[
            // AppKit would open the files on the command line as documents,
            // a second time: the app reads the command line itself.
            ns_string!("NSTreatUnknownArgumentsAsOpen"),
            // A held key repeats; the accents AppKit offers instead would
            // be typed after the letter, not in its place.
            ns_string!("ApplePressAndHoldEnabled"),
            // The app restores its session itself: no question about
            // windows to reopen after a crash.
            ns_string!("ApplePersistenceIgnoreState"),
        ],
        &[no_text, no, yes],
    );
    // SAFETY: string keys and numbers, as property lists have them.
    unsafe { NSUserDefaults::standardUserDefaults().registerDefaults(&defaults) };
}

/// Once the event loop exists (and with it winit's delegate).
pub(super) fn after_init() {
    let Some(m) = mtm() else { return };
    add_delegate_methods(m);
    NSWindow::setAllowsAutomaticWindowTabbing(false, m);
    // Our own menu-bar menus take no activation from the window, but close
    // the menus we draw.
    let began = RcBlock::new(|_: NonNull<NSNotification>| {
        super::post(|| super::pressed_at(i32::MIN, i32::MIN));
    });
    // SAFETY: a notification of AppKit's, any sender, delivered on the
    // thread that posts it (the main thread); the block uses nothing that
    // is bound to one. The observer stays for as long as the process runs.
    unsafe {
        let _ = NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSMenuDidBeginTrackingNotification),
            None,
            None,
            &began,
        );
    }
}

/// `-application:openURLs:`
extern "C-unwind" fn open_urls(
    _this: &AnyObject,
    _cmd: Sel,
    _app: &NSApplication,
    urls: &NSArray<NSURL>,
) {
    let paths: Vec<String> = urls
        .iter()
        .filter(|u| u.isFileURL())
        .filter_map(|u| u.path())
        .map(|p| p.to_string())
        .collect();
    if !paths.is_empty() {
        request(AppRequest::Open(paths));
    }
}

/// `-applicationShouldHandleReopen:hasVisibleWindows:`
extern "C-unwind" fn reopen(
    _this: &AnyObject,
    _cmd: Sel,
    _app: &NSApplication,
    _visible: Bool,
) -> Bool {
    // (AppKit's own answer may count windows that are not ours, such as the
    // menu-bar item's. `isVisible` is also true on another Space, where
    // AppKit goes by itself.)
    // (Nor does one that is hidden at the edge of the screen count.)
    let visible = super::windows()
        .iter()
        .filter(|s| s.opts.owner.is_none())
        .filter(|s| !s.state.try_borrow().is_ok_and(|st| st.ui.is_concealed()))
        .filter_map(|s| s.win().and_then(|w| native(&w)))
        .any(|(_, n)| n.isVisible() && !n.isMiniaturized());
    if !visible {
        request(AppRequest::Reopen);
    }
    Bool::YES
}

/// `-applicationShouldTerminate:`. After "now" AppKit ends the process
/// without returning from the loop, so everything has to be saved here.
extern "C-unwind" fn should_terminate(
    _this: &AnyObject,
    _cmd: Sel,
    _app: &NSApplication,
) -> NSApplicationTerminateReply {
    if APP_HANDLER.with(|h| h.borrow().is_none()) {
        return NSApplicationTerminateReply::TerminateNow;
    }
    request(AppRequest::Quit);
    super::run_posted();
    if super::QUIT.with(Cell::get).is_some() {
        NSApplicationTerminateReply::TerminateNow
    } else {
        // The app is busy; it ends by itself as soon as it can.
        NSApplicationTerminateReply::TerminateCancel
    }
}

/// Adds the methods winit's delegate lacks to its class.
fn add_delegate_methods(m: MainThreadMarker) {
    let app = NSApplication::sharedApplication(m);
    let Some(delegate) = app.delegate() else {
        return;
    };
    let d: &AnyObject = delegate.as_ref();
    let class = d.class();
    let bool_ = Bool::ENCODING;
    let reply = NSApplicationTerminateReply::ENCODING;
    let add = |cmd: Sel, f: Imp, types: String| {
        let Ok(types) = CString::new(types) else {
            return;
        };
        if class.instance_method(cmd).is_some() {
            return; // winit has learned it: leave that alone
        }
        // SAFETY: a registered class; `f` has the signature of `cmd` in
        // NSApplicationDelegate, which `types` spells out; the runtime
        // copies the string.
        unsafe {
            objc2::ffi::class_addMethod(
                std::ptr::from_ref(class).cast_mut(),
                cmd,
                f,
                types.as_ptr(),
            );
        }
    };
    // SAFETY: function pointers of one size; each is only ever called with
    // the signature it has, given with it.
    unsafe {
        add(
            sel!(application:openURLs:),
            std::mem::transmute::<
                extern "C-unwind" fn(&AnyObject, Sel, &NSApplication, &NSArray<NSURL>),
                Imp,
            >(open_urls),
            "v@:@@".into(),
        );
        add(
            sel!(applicationShouldHandleReopen:hasVisibleWindows:),
            std::mem::transmute::<
                extern "C-unwind" fn(&AnyObject, Sel, &NSApplication, Bool) -> Bool,
                Imp,
            >(reopen),
            format!("{bool_}@:@{bool_}"),
        );
        add(
            sel!(applicationShouldTerminate:),
            std::mem::transmute::<
                extern "C-unwind" fn(
                    &AnyObject,
                    Sel,
                    &NSApplication,
                ) -> NSApplicationTerminateReply,
                Imp,
            >(should_terminate),
            format!("{reply}@:@"),
        );
    }
    // AppKit looks at what a delegate can do when it is set.
    app.setDelegate(None);
    app.setDelegate(Some(&delegate));
}

/// The application as AppKit sees it, for a log.
pub(super) fn describe_app() -> String {
    let Some(m) = mtm() else {
        return "not the main thread".into();
    };
    let app = NSApplication::sharedApplication(m);
    format!(
        "app: active {}, hidden {}, {:?}, delegate {:?}, {} windows, key window {:#x}, \
         window class patched {}, handler {}, screens {:?}",
        app.isActive(),
        app.isHidden(),
        app.activationPolicy(),
        app.delegate().map(|d| {
            let d: &AnyObject = d.as_ref();
            d.class().name().to_owned()
        }),
        app.windows().count(),
        focused().unwrap_or(0),
        CAN_BECOME_KEY.with(Cell::get).is_some(),
        APP_HANDLER.with(|h| h.borrow().is_some()),
        screens(m),
    )
}

/// The window as AppKit sees it, for a log.
pub(super) fn describe(w: &WinitWindow) -> String {
    let Some((v, n)) = native(w) else {
        return "no native window".into();
    };
    let f = n.frame();
    format!(
        "AppKit: number {}, frame {:?} {:?}, level {}, visible {}, key {}, can become key {}, \
         {:?}, on the active space {}, alpha {}, scale {}, view {:?}, layers {:?}",
        n.windowNumber(),
        f.origin,
        f.size,
        n.level(),
        n.isVisible(),
        n.isKeyWindow(),
        n.canBecomeKeyWindow(),
        n.occlusionState(),
        n.isOnActiveSpace(),
        n.alphaValue(),
        n.backingScaleFactor(),
        v.frame().size,
        v.layer().map(|l| {
            // SAFETY: plain queries; what they return is not changed while
            // it is looked at here, on the thread that changes it.
            let (picture, below) = unsafe { (l.contents().is_some(), l.sublayers()) };
            (l.contentsScale(), picture, below.map_or(0, |s| s.count()))
        }),
    )
}

#[path = "window_macos_front.rs"]
mod front;
pub(super) use front::*;
