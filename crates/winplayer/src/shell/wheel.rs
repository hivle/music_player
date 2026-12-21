//! The mouse wheel over the tray icon (it changes the volume).
//!
//! A notification-area icon gets clicks and pointer moves but never wheel
//! messages. So, only **while the pointer is over our icon**, a low-level
//! mouse hook (`WH_MOUSE_LL`) is installed on the UI thread:
//!
//! * the tray callback reports the pointer over the icon → the owner calls
//!   [`pointer_over`] with the icon's rectangle, which installs the hook;
//! * in the hook, a wheel event inside that rectangle is swallowed and
//!   posted to the owner as [`WM_APP_TRAY_WHEEL`] (whole notches; fractions
//!   of a high-resolution wheel are added up);
//! * any mouse event outside the rectangle removes the hook at once and
//!   tells the owner (`lParam` = 1).
//!
//! The hook procedure does no allocation, takes no lock and makes no
//! blocking call: it compares a point with four atomics and at most posts a
//! message. The owner re-checks the icon's rectangle when a wheel message
//! arrives (the icon may have moved) and calls [`remove`] when the tray
//! icon goes away. Nothing is installed while the pointer is elsewhere.
//!
//! [`WM_APP_TRAY_WHEEL`]: crate::app::WM_APP_TRAY_WHEEL

use std::sync::atomic::{AtomicI32, AtomicIsize, Ordering::Relaxed};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetCursorPos, PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx, HC_ACTION,
    HHOOK, MSLLHOOKSTRUCT, WHEEL_DELTA, WH_MOUSE_LL, WM_MOUSEWHEEL,
};

use crate::app::WM_APP_TRAY_WHEEL;

/// The installed hook (0 = none).
static HOOK: AtomicIsize = AtomicIsize::new(0);
/// The window that gets [`WM_APP_TRAY_WHEEL`].
static OWNER: AtomicIsize = AtomicIsize::new(0);
/// The icon's rectangle, screen pixels (left, top, right, bottom).
static RECT_L: AtomicI32 = AtomicI32::new(0);
static RECT_T: AtomicI32 = AtomicI32::new(0);
static RECT_R: AtomicI32 = AtomicI32::new(0);
static RECT_B: AtomicI32 = AtomicI32::new(0);
/// Wheel movement not yet worth a whole notch.
static PARTIAL: AtomicI32 = AtomicI32::new(0);

fn inside(pt: POINT) -> bool {
    pt.x >= RECT_L.load(Relaxed)
        && pt.x < RECT_R.load(Relaxed)
        && pt.y >= RECT_T.load(Relaxed)
        && pt.y < RECT_B.load(Relaxed)
}

fn post(notches: isize, left: bool) {
    let owner = OWNER.load(Relaxed);
    if owner != 0 {
        // SAFETY: posting to a window handle never blocks; a destroyed
        // window just makes the call fail.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(owner as *mut _)),
                WM_APP_TRAY_WHEEL,
                WPARAM(notches as usize),
                LPARAM(isize::from(left)),
            );
        }
    }
}

/// Whole notches in `partial + delta`, and what is left over.
pub(crate) fn notches(partial: i32, delta: i32) -> (i32, i32) {
    let sum = partial.saturating_add(delta);
    let step = WHEEL_DELTA as i32;
    (sum / step, sum % step)
}

/// The pointer is over the icon at `rect` (screen pixels): wheel events
/// there go to `owner` from now until the pointer leaves. UI thread (the
/// hook runs on the thread that installs it, from its message loop).
pub fn pointer_over(owner: HWND, rect: RECT) {
    let mut pt = POINT::default();
    // SAFETY: the out-parameter is a live local.
    if unsafe { GetCursorPos(&mut pt) }.is_err() {
        return;
    }
    RECT_L.store(rect.left, Relaxed);
    RECT_T.store(rect.top, Relaxed);
    RECT_R.store(rect.right, Relaxed);
    RECT_B.store(rect.bottom, Relaxed);
    OWNER.store(owner.0 as isize, Relaxed);
    if !inside(pt) {
        // The report is stale (the pointer has moved on).
        remove();
        return;
    }
    if HOOK.load(Relaxed) != 0 {
        return;
    }
    PARTIAL.store(0, Relaxed);
    // SAFETY: installs a hook whose procedure is a static function of this
    // module; it is removed by `remove` / the procedure itself.
    unsafe {
        let module = GetModuleHandleW(None).ok().map(Into::into);
        if let Ok(h) = SetWindowsHookExW(WH_MOUSE_LL, Some(hook_proc), module, 0) {
            HOOK.store(h.0 as isize, Relaxed);
        }
    }
}

/// The hook is installed (the pointer is over the icon).
pub fn is_installed() -> bool {
    HOOK.load(Relaxed) != 0
}

/// Removes the hook. Idempotent; UI thread.
pub fn remove() {
    let h = HOOK.swap(0, Relaxed);
    if h != 0 {
        // SAFETY: a hook this module installed, removed once.
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(h as *mut _));
        }
    }
}

unsafe extern "system" fn hook_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lp.0 != 0 {
        // SAFETY: for WH_MOUSE_LL with HC_ACTION, lParam points to an
        // MSLLHOOKSTRUCT that is valid for this call.
        let info = unsafe { &*(lp.0 as *const MSLLHOOKSTRUCT) };
        if !inside(info.pt) {
            // The pointer left the icon: no hook from here on.
            remove();
            post(0, true);
        } else if wp.0 as u32 == WM_MOUSEWHEEL {
            let delta = i32::from((info.mouseData >> 16) as u16 as i16);
            let (n, rest) = notches(PARTIAL.load(Relaxed), delta);
            PARTIAL.store(rest, Relaxed);
            if n != 0 {
                post(n as isize, false);
            }
            // Swallowed: whatever is under the icon does not scroll.
            return LRESULT(1);
        }
    }
    // SAFETY: passes the event on unchanged.
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

/// Tests that install or remove the hook hold this (the hook is one per
/// process and tests run in parallel).
#[cfg(test)]
pub(crate) static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_deltas_add_up_to_notches() {
        // An ordinary wheel: one notch per event, either way.
        assert_eq!(notches(0, 120), (1, 0));
        assert_eq!(notches(0, -120), (-1, 0));
        assert_eq!(notches(0, 360), (3, 0));
        // A high-resolution wheel: fractions add up.
        let (mut partial, mut total) = (0, 0);
        for _ in 0..8 {
            let (n, rest) = notches(partial, 30);
            partial = rest;
            total += n;
        }
        assert_eq!((total, partial), (2, 0));
        // Turning back cancels a partial step.
        assert_eq!(notches(90, -30), (0, 60));
        assert_eq!(notches(90, -210), (-1, 0));
        assert_eq!(notches(i32::MAX, 120), (i32::MAX / 120, i32::MAX % 120));
    }

    /// Installing and removing on a real thread (Wine / Windows): never
    /// left installed.
    #[test]
    fn the_hook_is_installed_only_over_the_icon_and_removed() {
        let _one = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut pt = POINT::default();
        // SAFETY: the out-parameter is a live local.
        if unsafe { GetCursorPos(&mut pt) }.is_err() {
            return;
        }
        let owner = HWND::default();
        // The pointer is elsewhere: nothing is installed.
        let away = RECT {
            left: pt.x + 100,
            top: pt.y + 100,
            right: pt.x + 124,
            bottom: pt.y + 124,
        };
        pointer_over(owner, away);
        assert!(!is_installed());
        // Over the icon: installed once; a second report changes nothing.
        let here = RECT {
            left: pt.x - 8,
            top: pt.y - 8,
            right: pt.x + 8,
            bottom: pt.y + 8,
        };
        pointer_over(owner, here);
        let first = HOOK.load(Relaxed);
        if first == 0 {
            return; // hooks are not available here
        }
        pointer_over(owner, here);
        assert_eq!(HOOK.load(Relaxed), first);
        assert!(inside(pt));
        // The icon moved away from under the pointer: removed.
        pointer_over(owner, away);
        assert!(!is_installed());
        pointer_over(owner, here);
        assert!(is_installed());
        remove();
        remove();
        assert!(!is_installed());
    }

    /// The hook itself, driven with injected input: wheel events over the
    /// "icon" are posted to the owner as notches, and the first mouse event
    /// outside removes the hook and says so.
    #[test]
    fn wheel_events_over_the_icon_reach_the_owner_and_leaving_unhooks() {
        use windows::core::w;
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEEVENTF_WHEEL,
            MOUSEINPUT, MOUSE_EVENT_FLAGS,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, PeekMessageW, SetCursorPos, HWND_MESSAGE, MSG,
            PM_REMOVE,
        };

        let _one = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut start = POINT::default();
        // SAFETY: the out-parameter is a live local.
        if unsafe { GetCursorPos(&mut start) }.is_err() {
            return;
        }
        // SAFETY: a message-only window of a system class, destroyed below.
        let Ok(owner) = (unsafe {
            CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                w!(""),
                Default::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }) else {
            return;
        };
        let inject = |flags: MOUSE_EVENT_FLAGS, dx: i32, data: i32| {
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx,
                        dy: dx,
                        mouseData: data as u32,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            // SAFETY: one initialised INPUT.
            unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) }
        };
        // Runs this thread's queue (the hook is called from here) and
        // collects what the hook posted: (notches, left).
        let pump = |want: usize, ms: u64| {
            let mut got = Vec::new();
            let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
            while got.len() < want && std::time::Instant::now() < end {
                let mut msg = MSG::default();
                // SAFETY: a plain message loop on this thread's queue.
                unsafe {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        if msg.hwnd == owner && msg.message == WM_APP_TRAY_WHEEL {
                            got.push((msg.wParam.0 as isize, msg.lParam.0 == 1));
                        }
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            got
        };
        // Where the system says the pointer is once it has been put there
        // (hook events carry that position).
        let mut at = start;
        // SAFETY: plain calls; the out-parameter is a live local.
        unsafe {
            let _ = SetCursorPos(start.x, start.y);
            let _ = GetCursorPos(&mut at);
        }
        let here = RECT {
            left: at.x - 6,
            top: at.y - 6,
            right: at.x + 6,
            bottom: at.y + 6,
        };
        pointer_over(owner, here);
        if is_installed() && inject(MOUSEEVENTF_WHEEL, 0, 120) == 1 {
            let first = pump(1, 3000);
            // Injected input does not reach hooks everywhere (a locked or
            // headless session): then there is nothing to check.
            if !first.is_empty() {
                assert_eq!(first, [(1, false)]);
                // Down two notches in one event, then half steps.
                inject(MOUSEEVENTF_WHEEL, 0, -240);
                inject(MOUSEEVENTF_WHEEL, 0, 60);
                inject(MOUSEEVENTF_WHEEL, 0, 60);
                assert_eq!(pump(2, 3000), [(-2, false), (1, false)]);
                assert!(is_installed(), "still over the icon");
                // The pointer leaves: unhooked at once, the owner is told,
                // and later wheel events are not ours.
                inject(MOUSEEVENTF_MOVE, 40, 0);
                assert_eq!(pump(1, 3000), [(0, true)]);
                assert!(!is_installed());
                inject(MOUSEEVENTF_WHEEL, 0, 120);
                assert_eq!(pump(1, 300), []);
            }
        }
        remove();
        // SAFETY: restores the pointer; destroys our own window.
        unsafe {
            let _ = SetCursorPos(start.x, start.y);
            let _ = DestroyWindow(owner);
        }
        assert!(!is_installed());
    }
}
