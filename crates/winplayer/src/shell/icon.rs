//! Window and tray icons from the embedded `app.ico` (resource 1, see
//! `res/winplayer.rc`), loaded at the exact pixel size the shell wants:
//! window icons for the window's DPI, the tray icon for the system DPI.
//! (The C++ app rendered the icon with Direct2D; the `.ico` holds the same
//! design at every standard size.)

use std::cell::RefCell;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, IsWindow, LoadIconW, LoadImageW, SendMessageW, HICON, ICON_BIG, ICON_SMALL,
    IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTCOLOR, SM_CXICON, SM_CXSMICON, WM_SETICON,
};

/// An icon handle we own (destroyed on drop) or a shared system icon.
#[derive(Debug)]
pub struct Icon {
    /// The handle.
    pub handle: HICON,
    owned: bool,
}

impl Drop for Icon {
    fn drop(&mut self) {
        if self.owned && !self.handle.is_invalid() {
            // SAFETY: an icon we loaded and nobody else destroys.
            unsafe {
                let _ = DestroyIcon(self.handle);
            }
        }
    }
}

/// The app icon at `px` × `px` (the shared IDI_APPLICATION if the resource
/// is missing).
pub fn load(px: i32) -> Icon {
    // SAFETY: loads resource 1 of this module (MAKEINTRESOURCE(1)).
    unsafe {
        if let Ok(m) = GetModuleHandleW(PCWSTR::null()) {
            if let Ok(h) = LoadImageW(
                Some(m.into()),
                PCWSTR(std::ptr::without_provenance::<u16>(1)), // MAKEINTRESOURCE(1)
                IMAGE_ICON,
                px,
                px,
                LR_DEFAULTCOLOR,
            ) {
                if !h.is_invalid() {
                    return Icon {
                        handle: HICON(h.0),
                        owned: true,
                    };
                }
            }
        }
        Icon {
            handle: LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
            owned: false,
        }
    }
}

/// Small-icon size at the system DPI (the notification area follows it).
pub fn tray_px() -> i32 {
    // SAFETY: plain calls.
    unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) }
}

thread_local! {
    static WINDOW_ICONS: RefCell<Vec<(isize, Icon, Icon)>> = const { RefCell::new(Vec::new()) };
}

/// Sets `hwnd`'s big and small icons for `dpi` (0 = the window's DPI) with
/// `WM_SETICON`; call again on `WM_DPICHANGED`. Icons it replaces, and those
/// of windows that are gone, are destroyed. UI thread.
pub fn apply_window_icons(hwnd: HWND, dpi: u32) {
    // SAFETY: plain calls on a window handle.
    let dpi = if dpi == 0 {
        unsafe { GetDpiForWindow(hwnd) }
    } else {
        dpi
    };
    let dpi = if dpi == 0 { 96 } else { dpi };
    // SAFETY: plain calls.
    let (big, small) = unsafe {
        (
            load(GetSystemMetricsForDpi(SM_CXICON, dpi)),
            load(GetSystemMetricsForDpi(SM_CXSMICON, dpi)),
        )
    };
    // SAFETY: WM_SETICON with icons that stay alive until replaced below.
    unsafe {
        SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_BIG as usize)),
            Some(LPARAM(big.handle.0 as isize)),
        );
        SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_SMALL as usize)),
            Some(LPARAM(small.handle.0 as isize)),
        );
    }
    WINDOW_ICONS.with(|w| {
        let mut w = w.borrow_mut();
        // SAFETY: IsWindow accepts any value.
        w.retain(|(h, ..)| {
            *h != hwnd.0 as isize && unsafe { IsWindow(Some(HWND(*h as *mut _))).as_bool() }
        });
        w.push((hwnd.0 as isize, big, small));
    });
}

/// Removes `hwnd`'s icons (before it is destroyed) and frees them.
pub fn release_window_icons(hwnd: HWND) {
    WINDOW_ICONS.with(|w| {
        let mut w = w.borrow_mut();
        if let Some(i) = w.iter().position(|(h, ..)| *h == hwnd.0 as isize) {
            // SAFETY: detaches the icons from a live window before freeing them.
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(ICON_BIG as usize)),
                    Some(LPARAM(0)),
                );
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(ICON_SMALL as usize)),
                    Some(LPARAM(0)),
                );
            }
            w.remove(i);
        }
    });
}
