//! Single instance, compatible with the C++ app: the named mutex
//! `Local\WinPlayer.SingleInstance`, a message-only window of class
//! `WinPlayer.Instance` (created by the sink, `crate::app::win`), and a
//! `WM_COPYDATA` of NUL-separated absolute paths ([`super::COPYDATA_MAGIC`]).

use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, HANDLE, LPARAM, WPARAM,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowExW, GetWindowThreadProcessId, SendMessageTimeoutW,
    ASFW_ANY, HWND_MESSAGE, SMTO_ABORTIFHUNG, SMTO_BLOCK, WM_COPYDATA,
};

/// The instance window's class.
pub const CLASS: PCWSTR = w!("WinPlayer.Instance");
const MUTEX: PCWSTR = w!("Local\\WinPlayer.SingleInstance");

/// Held for the process lifetime once we are the instance.
static MUTEX_HANDLE: AtomicIsize = AtomicIsize::new(0);

/// Call first thing at startup, before any window exists. If WinPlayer
/// already runs in this session: brings it to the front, hands it `args`
/// (made absolute here; empty = just activate) and returns true — the
/// caller exits. Otherwise keeps the single-instance mutex for the process
/// lifetime and returns false (also when the other instance is hung).
pub fn forward_to_existing_instance(args: &[String]) -> bool {
    if MUTEX_HANDLE.load(Ordering::SeqCst) != 0 {
        return false; // we are the instance
    }
    // SAFETY: plain calls; the handle is kept or closed below.
    let (m, err) = unsafe {
        let m = CreateMutexW(None, false, MUTEX).ok();
        (m, GetLastError())
    };
    // ACCESS_DENIED: it exists but was created in another security context.
    let exists = match m {
        Some(_) => err == ERROR_ALREADY_EXISTS,
        None => err == ERROR_ACCESS_DENIED,
    };
    let keep = |m: Option<HANDLE>| {
        if let Some(h) = m {
            MUTEX_HANDLE.store(h.0 as isize, Ordering::SeqCst);
        }
    };
    if !exists {
        keep(m);
        return false;
    }

    // The first instance may still be starting: wait up to ~5 s for it.
    let mut target = None;
    for _ in 0..100 {
        // SAFETY: plain call.
        if let Ok(h) = unsafe { FindWindowExW(Some(HWND_MESSAGE), None, CLASS, PCWSTR::null()) } {
            if !h.is_invalid() {
                target = Some(h);
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let abs: Vec<String> = args
        .iter()
        .filter(|p| !p.is_empty())
        .map(|p| wp_core::paths::absolute(p))
        .collect();
    let payload = super::encode_paths(&abs);
    let mut reply = 0usize;
    if let Some(t) = target {
        let cds = COPYDATASTRUCT {
            dwData: super::COPYDATA_MAGIC,
            cbData: (payload.len() * 2) as u32,
            lpData: if payload.is_empty() {
                std::ptr::null_mut()
            } else {
                payload.as_ptr() as *mut _
            },
        };
        // SAFETY: `cds` and `payload` outlive the synchronous send.
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            if SendMessageTimeoutW(
                t,
                WM_COPYDATA,
                WPARAM(0),
                LPARAM(&cds as *const COPYDATASTRUCT as isize),
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                5000,
                Some(&mut reply),
            )
            .0 == 0
            {
                reply = 0;
            }
        }
    }
    if reply != 0 {
        if let Some(h) = m {
            // SAFETY: our own handle, closed once.
            unsafe {
                let _ = CloseHandle(h);
            }
        }
        return true;
    }
    // Stale or hung instance: run normally (keep the mutex reference).
    keep(m);
    false
}

/// Stops being the instance, for a process that goes on for a moment after
/// everything is saved and its windows are gone (an update's restart). The
/// next launch is the instance then.
pub fn release() {
    let h = MUTEX_HANDLE.swap(0, Ordering::SeqCst);
    if h != 0 {
        // SAFETY: our own handle, closed once.
        unsafe {
            let _ = CloseHandle(HANDLE(h as *mut _));
        }
    }
}

/// Whether another process has an instance window: one that runs beside
/// this one because one of them hung when the other started.
pub fn another() -> bool {
    let mut after = None;
    // (Bounded: windows may come and go meanwhile.)
    for _ in 0..100 {
        // SAFETY: plain calls; the id is written to a live local.
        let other = unsafe {
            let found = FindWindowExW(Some(HWND_MESSAGE), after, CLASS, PCWSTR::null());
            let Some(h) = found.ok().filter(|h| !h.is_invalid()) else {
                return false;
            };
            after = Some(h);
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            pid != 0 && pid != GetCurrentProcessId()
        };
        if other {
            return true;
        }
    }
    false
}

/// The paths of a `WM_COPYDATA` sent by [`forward_to_existing_instance`]
/// (or the C++ app); `None` if it is not ours.
///
/// # Safety
/// `lparam` must be the `LPARAM` of a `WM_COPYDATA` being handled.
pub unsafe fn paths_from_copydata(lparam: LPARAM) -> Option<Vec<String>> {
    // SAFETY: the caller guarantees a live COPYDATASTRUCT for the duration
    // of the message.
    let cds = unsafe { (lparam.0 as *const COPYDATASTRUCT).as_ref()? };
    if cds.dwData != super::COPYDATA_MAGIC {
        return None;
    }
    if cds.lpData.is_null() || cds.cbData < 2 {
        return Some(Vec::new());
    }
    // SAFETY: cbData bytes at lpData, valid during the message.
    let units =
        unsafe { std::slice::from_raw_parts(cds.lpData as *const u16, cds.cbData as usize / 2) };
    Some(super::decode_paths(units))
}
