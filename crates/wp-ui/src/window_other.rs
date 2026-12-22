//! The parts of [`super`] that are X11 requests on Linux, for the other
//! winit platforms (macOS): the nearest winit call, or nothing. Written to
//! type-check and to be a starting point; never run.

use std::cell::Cell;

use winit::window::{Window as WinitWindow, WindowAttributes, WindowLevel};

use crate::ui::{HitArea, PxRect, WindowOptions};

thread_local! {
    /// The pointer as the last event told it.
    static CURSOR: Cell<Option<(i32, i32)>> = const { Cell::new(None) };
}

/// Remembers where an event said the pointer is (screen px).
pub(super) fn cursor_seen(at: (i32, i32)) {
    CURSOR.with(|c| c.set(Some(at)));
}

pub(super) fn has_wm() -> bool {
    true
}

pub(super) fn attributes(a: WindowAttributes, _opts: &WindowOptions) -> WindowAttributes {
    a
}

pub(super) fn tip_attributes(a: WindowAttributes) -> WindowAttributes {
    a.with_window_level(WindowLevel::AlwaysOnTop)
        .with_active(false)
}

pub(super) fn created(_w: &WinitWindow, _opts: &WindowOptions) {}

pub(super) fn accept_files(_w: &WinitWindow, _on: bool) {}

pub(super) fn before_show(w: &WinitWindow, _opts: &WindowOptions, topmost: bool, _activate: bool) {
    set_topmost(w, topmost);
}

pub(super) fn after_hide(_w: &WinitWindow) {}

pub(super) fn set_topmost(w: &WinitWindow, on: bool) {
    w.set_window_level(if on {
        WindowLevel::AlwaysOnTop
    } else {
        WindowLevel::Normal
    });
}

pub(super) fn origin(w: &WinitWindow) -> Option<(i32, i32)> {
    w.inner_position().ok().map(|p| (p.x, p.y))
}

pub(super) fn cursor() -> Option<(i32, i32)> {
    CURSOR.with(Cell::get)
}

pub(super) fn place(w: &WinitWindow, (x, y): (i32, i32), size: Option<(i32, i32)>) {
    w.set_outer_position(winit::dpi::PhysicalPosition::new(x, y));
    if let Some((cw, ch)) = size {
        let _ = w.request_inner_size(winit::dpi::PhysicalSize::new(
            cw.max(1) as u32,
            ch.max(1) as u32,
        ));
    }
}

pub(super) fn viewable(w: &WinitWindow) -> bool {
    w.is_visible() != Some(false) && !minimized(w)
}

pub(super) fn minimized(w: &WinitWindow) -> bool {
    w.is_minimized() == Some(true)
}

pub(super) fn maximized(w: &WinitWindow) -> bool {
    w.is_maximized()
}

pub(super) fn minimize(w: &WinitWindow) {
    w.set_minimized(true);
}

pub(super) fn activate(w: &WinitWindow) {
    if minimized(w) {
        w.set_minimized(false);
    }
    w.focus_window();
}

pub(super) fn watch_presses(_on: bool) {}

pub(super) fn watch_keys(_on: bool) {}

pub(super) fn focused() -> Option<u64> {
    None
}

pub(super) fn drag(w: &WinitWindow, area: HitArea) -> bool {
    match super::resize_direction(area) {
        Some(d) => w.drag_resize_window(d).is_ok(),
        None => w.drag_window().is_ok(),
    }
}

pub(super) fn monitors() -> Vec<PxRect> {
    super::winit_monitors()
}

pub(super) fn work_area(monitor: PxRect) -> PxRect {
    monitor
}

pub(super) fn shape_tip(win: &WinitWindow, _w: i32, _h: i32, _corner: i32) -> bool {
    win.set_cursor_hittest(false).is_ok()
}

// The window in front is not known here yet: nothing is ever reported.

pub(super) fn watch_front(_on: bool) {}

pub(super) fn watch_release(_on: bool) {}

pub(super) fn front_window(_ours: &dyn Fn(u64) -> bool) -> super::FrontWindow {
    super::FrontWindow::default()
}

pub(super) fn under_pointer() -> (Vec<u64>, bool) {
    (Vec::new(), false)
}

pub(super) fn rect_of(_w: u64) -> Option<PxRect> {
    None
}

pub(super) fn place_below(_w: &WinitWindow, _above: u64) {}

pub(super) fn on_top_support() -> (bool, bool) {
    (true, false)
}

pub(super) fn can_minimize() -> bool {
    true
}
