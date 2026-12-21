//! `wp_ui::window` where there is no window backend yet (everything but
//! Windows): the portable types under the paths the rest of the crate and
//! the app import them by, and a `PlatformWin` that is no window at all.
//!
//! This file is the list of what a backend has to supply to
//! [`crate::ui`]: the winit backend (`window_winit.rs`) replaces it with
//! real implementations of the same `PlatformWin` methods and adds what
//! only a backend can have (`Window`, `init`, `run`, `quit`, `post`,
//! `defer`, the theme functions, `work_area_at`, `on_screen`): see
//! `window.rs`, the Windows backend, for those.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard};

use crate::layout::TipAnchor;

pub use crate::ui::{
    trace, Handler, Hit, Modifiers, MouseButton, MouseEvent, PxRect, Resize, Ui, WinId,
    WindowOptions, USER_TIMER_BASE,
};
pub use crate::widget::{Cx, Event, EventKind, Key, TipPlace, Widget, WidgetBase, WidgetId};

/// The modifier keys held down now (none: there is no keyboard here).
pub fn modifiers() -> Modifiers {
    Modifiers::default()
}

type Job = Box<dyn FnOnce() + Send>;

struct Queue {
    jobs: VecDeque<Job>,
    quit: Option<i32>,
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue {
    jobs: VecDeque::new(),
    quit: None,
});
static POSTED: Condvar = Condvar::new();

fn queue() -> MutexGuard<'static, Queue> {
    QUEUE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Prepares the UI thread (nothing to do here).
pub fn init() {}

/// Runs `f` on the thread in [`run`], in the order posted; from any thread.
pub fn post(f: impl FnOnce() + Send + 'static) {
    queue().jobs.push_back(Box::new(f));
    POSTED.notify_one();
}

/// Ends [`run`], which returns `code`.
pub fn quit(code: i32) {
    queue().quit = Some(code);
    POSTED.notify_one();
}

/// Runs what is [`post`]ed until [`quit`].
pub fn run() -> i32 {
    loop {
        let mut q = queue();
        let job = loop {
            if let Some(code) = q.quit.take() {
                return code;
            }
            match q.jobs.pop_front() {
                Some(j) => break j,
                None => q = POSTED.wait(q).unwrap_or_else(|e| e.into_inner()),
            }
        };
        drop(q);
        job();
    }
}

/// The native window a [`Ui`] talks to: here, none. Every query answers
/// as a window that does not exist and every request is dropped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PlatformWin;

impl PlatformWin {
    pub(crate) fn null() -> PlatformWin {
        PlatformWin
    }
    pub(crate) fn is_null(&self) -> bool {
        true
    }
    pub(crate) fn id(&self) -> WinId {
        WinId::from_raw(0)
    }
    pub(crate) fn invalidate(&self, _r: Option<PxRect>) {}
    pub(crate) fn set_size(&self, _w: i32, _h: i32) {}
    pub(crate) fn move_to(&self, _x: i32, _y: i32) {}
    pub(crate) fn rect(&self) -> PxRect {
        PxRect::default()
    }
    pub(crate) fn client_origin(&self) -> (i32, i32) {
        (0, 0)
    }
    pub(crate) fn client_size(&self) -> (i32, i32) {
        (0, 0)
    }
    pub(crate) fn cursor_pos(&self) -> (i32, i32) {
        (0, 0)
    }
    pub(crate) fn show(&self, _activate: bool) {}
    pub(crate) fn hide(&self) {}
    pub(crate) fn minimize(&self) {}
    pub(crate) fn restore_and_focus(&self) {}
    pub(crate) fn request_close(&self) {}
    pub(crate) fn set_topmost(&self, _on: bool) {}
    pub(crate) fn focus(&self) {}
    pub(crate) fn is_visible(&self) -> bool {
        false
    }
    pub(crate) fn is_minimized(&self) -> bool {
        false
    }
    pub(crate) fn is_cloaked(&self) -> bool {
        false
    }
    pub(crate) fn normal_rect(&self) -> Option<PxRect> {
        None
    }
    pub(crate) fn work_area(&self) -> Option<PxRect> {
        None
    }
    pub(crate) fn set_timer(&self, _id: usize, _ms: u32, _tolerance_ms: u32) {}
    pub(crate) fn kill_timer(&self, _id: usize) {}
    pub(crate) fn capture(&self) {}
    pub(crate) fn release_capture(&self) {}
    pub(crate) fn has_capture(&self) -> bool {
        false
    }
    pub(crate) fn tip_show(&self, _text: &str, _anchor: TipAnchor, _dpi: u32) {}
    pub(crate) fn tip_hide(&self) {}
    pub(crate) fn accept_files(&self, _on: bool) {}
}
