//! The window in front of the user, on macOS: the counterpart of the X11
//! functions of the same names in `window_x11.rs`, for `Always on top` and
//! "Hide at the screen edge".
//!
//! Which app is active is all an app may know of others here without
//! asking for permission, and it is enough: another app's full-screen
//! window has a Space of its own, where ours never appear.

use std::cell::RefCell;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2_app_kit::{
    NSApplication, NSApplicationDidChangeScreenParametersNotification, NSEvent, NSEventMask,
    NSWindow, NSWindowOrderingMode, NSWorkspace, NSWorkspaceActiveSpaceDidChangeNotification,
    NSWorkspaceDidActivateApplicationNotification,
};
use objc2_foundation::{NSNotification, NSNotificationCenter};
use winit::window::Window as WinitWindow;

use super::super::{button_released, front_changed, post, screens_changed, FrontKind, FrontWindow};
use super::{focused, frame, mtm, native, native_of, scale_of, screens};
use crate::ui::{PxRect, WinId};

/// Apps that are the desktop rather than an app: a click on the empty
/// desktop makes the Finder active.
const SHELL: [&str; 5] = [
    "com.apple.finder",
    "com.apple.dock",
    "com.apple.Spotlight",
    "com.apple.systemuiserver",
    "com.apple.controlcenter",
];

type Observer = Retained<ProtocolObject<dyn NSObjectProtocol>>;

thread_local! {
    static FRONT: RefCell<Vec<Observer>> = const { RefCell::new(Vec::new()) };
    static SCREENS: RefCell<Option<Observer>> = const { RefCell::new(None) };
    static RELEASE: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
}

/// Calls [`front_changed`] when another app becomes active, or stops.
pub(in super::super) fn watch_front(on: bool) {
    if mtm().is_none() {
        return;
    }
    let center = NSWorkspace::sharedWorkspace().notificationCenter();
    FRONT.with(|f| {
        let mut f = f.borrow_mut();
        for o in f.drain(..) {
            // SAFETY: an observer this center returned, once.
            unsafe { center.removeObserver(o.as_ref()) };
        }
        if !on {
            return;
        }
        // SAFETY: constants of AppKit.
        let names = unsafe {
            [
                NSWorkspaceDidActivateApplicationNotification,
                NSWorkspaceActiveSpaceDidChangeNotification,
            ]
        };
        for name in names {
            let changed = RcBlock::new(|_: NonNull<NSNotification>| post(front_changed));
            // SAFETY: any sender, on the thread that posts it (the main
            // one); the block may run on every thread.
            f.push(unsafe {
                center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &changed)
            });
        }
    });
}

/// Calls [`screens_changed`] when the screens or the space the Dock takes
/// change, or stops.
pub(in super::super) fn watch_screens(on: bool) {
    let center = NSNotificationCenter::defaultCenter();
    SCREENS.with(|s| {
        let mut s = s.borrow_mut();
        if on == s.is_some() || mtm().is_none() {
            return;
        }
        if let Some(o) = s.take() {
            // SAFETY: an observer this center returned, once.
            unsafe { center.removeObserver(o.as_ref()) };
            return;
        }
        let changed = RcBlock::new(|_: NonNull<NSNotification>| post(screens_changed));
        // SAFETY: a constant of AppKit; any sender, on the thread that posts
        // it (the main one); the block may run on every thread.
        *s = Some(unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSApplicationDidChangeScreenParametersNotification),
                None,
                None,
                &changed,
            )
        });
    });
}

/// A mouse button is held.
pub(in super::super) fn button_held() -> bool {
    NSEvent::pressedMouseButtons() != 0
}

/// (Other apps' windows have no names here.)
pub(in super::super) fn is_there(_w: u64) -> bool {
    true
}

/// (A window at its level is above those below without more ado.)
pub(in super::super) fn raise(_w: &WinitWindow) {}

/// Calls [`button_released`] for the release of a mouse button outside our
/// windows, or stops.
pub(in super::super) fn watch_release(on: bool) {
    RELEASE.with(|r| {
        let mut r = r.borrow_mut();
        if on == r.is_some() || mtm().is_none() {
            return;
        }
        if let Some(monitor) = r.take() {
            // SAFETY: the object `addGlobalMonitor…` returned, once.
            unsafe { NSEvent::removeMonitor(&monitor) };
            return;
        }
        let up = RcBlock::new(|_: NonNull<NSEvent>| post(button_released));
        let mask = NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp | NSEventMask::OtherMouseUp;
        *r = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &up);
    });
}

/// What is in front; `ours` says which windows are this process's.
pub(in super::super) fn front_window(ours: &dyn Fn(u64) -> bool) -> FrontWindow {
    let mut w = FrontWindow {
        held: NSEvent::pressedMouseButtons() != 0,
        ..FrontWindow::default()
    };
    let Some(m) = mtm() else { return w };
    if NSApplication::sharedApplication(m).isActive() {
        // (Without one of our windows: a file dialog, or none at all.)
        if let Some(id) = focused().filter(|&id| ours(id)) {
            w.kind = FrontKind::Own;
            w.id = Some(WinId::from_raw(id));
        }
        return w;
    }
    let app = NSWorkspace::sharedWorkspace().frontmostApplication();
    let shell = app.is_none_or(|a| {
        (a.bundleIdentifier()).is_some_and(|i| SHELL.contains(&i.to_string().as_str()))
    });
    if !shell {
        w.kind = FrontKind::Other;
    }
    w
}

/// Our window under the pointer, if one is, and whether a panel is there
/// (which is not known here).
pub(in super::super) fn under_pointer() -> (Vec<u64>, bool) {
    let Some(m) = mtm() else {
        return (Vec::new(), false);
    };
    let number =
        NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(NSEvent::mouseLocation(), 0, m);
    let w = NSApplication::sharedApplication(m).windowWithWindowNumber(number);
    let id = w.map(|w| std::ptr::from_ref(&*w) as usize as u64);
    (id.into_iter().collect(), false)
}

/// The rectangle of one of our windows on the screen.
pub(in super::super) fn rect_of(w: u64) -> Option<PxRect> {
    let (m, n) = mtm().zip(native_of(w))?;
    let (f, scale) = (frame(m, &n), scale_of(m, &n));
    let (left, top) = screens(m).origin_px(f);
    Some(PxRect {
        left,
        top,
        right: left + (f.w * scale).round() as i32,
        bottom: top + (f.h * scale).round() as i32,
    })
}

/// Puts the window right below another one of ours.
pub(in super::super) fn place_below(w: &WinitWindow, above: u64) {
    if let (Some((_, n)), Some(a)) = (native(w), native_of(above)) {
        n.orderWindow_relativeTo(NSWindowOrderingMode::Below, a.windowNumber());
    }
}

/// A window can stay on top, but not over a full-screen one.
pub(in super::super) fn on_top_support() -> (bool, bool) {
    (true, false)
}
