//! The notification-area icon. Callback message [`WM_APP_TRAY`]
//! (`NOTIFYICON_VERSION_4`: `LOWORD(lParam)` = event, `wParam` = anchor
//! point). The owner window re-adds it on `TaskbarCreated` (Explorer
//! restarted) with [`Tray::readd`].
//!
//! Notifications ([`Tray::balloon`]) use `NIF_INFO` on the same icon: a
//! balloon on old Windows, a toast on Windows 10 / 11. They are silent,
//! respect quiet hours and are dropped rather than queued when they cannot
//! be shown at once. The pointer over the icon ([`Tray::pointer_over`])
//! turns on the wheel hook of [`super::wheel`].
//!
//! [`WM_APP_TRAY`]: crate::app::WM_APP_TRAY

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconGetRect, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_REALTIME,
    NIF_SHOWTIP, NIF_TIP, NIIF_LARGE_ICON, NIIF_NOSOUND, NIIF_RESPECT_QUIET_TIME, NIIF_USER,
    NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER,
    NOTIFYICON_VERSION_4,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, FindWindowW, GetSystemMetrics, PostMessageW,
    SetForegroundWindow, SetMenuDefaultItem, TrackPopupMenuEx, MF_SEPARATOR, MF_STRING, SM_CXICON,
    SM_MENUDROPALIGNMENT, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTALIGN, TPM_RIGHTBUTTON, WM_NULL,
};

use super::icon::{self, Icon};
use crate::app::{Command, WM_APP_TRAY};

const TRAY_ID: u32 = 1;

/// There is a notification area: Explorer runs.
pub fn has_area() -> bool {
    // SAFETY: plain query for a window by its class.
    unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.is_ok()
}

/// The tray icon of one owner window.
#[derive(Debug)]
pub struct Tray {
    owner: HWND,
    icon: Icon,
    icon_px: i32,
    tip: Vec<u16>,
    /// A temporary tooltip shown instead of `tip` ("Volume 70%").
    tip_override: Option<Vec<u16>>,
    /// The large app icon of notifications, loaded for the first one.
    balloon_icon: Option<Icon>,
    added: bool,
}

impl Tray {
    /// Adds the icon (tooltip "WinPlayer").
    pub fn new(owner: HWND) -> Tray {
        let px = icon::tray_px();
        let mut t = Tray {
            owner,
            icon: icon::load(px),
            icon_px: px,
            tip: super::tooltip_for(None),
            tip_override: None,
            balloon_icon: None,
            added: false,
        };
        t.add();
        t
    }

    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.owner,
            uID: TRAY_ID,
            ..Default::default()
        }
    }

    fn copy_tip(nid: &mut NOTIFYICONDATAW, tip: &[u16]) {
        let n = tip.len().min(nid.szTip.len() - 1);
        nid.szTip[..n].copy_from_slice(&tip[..n]);
        nid.szTip[n] = 0;
    }

    fn add(&mut self) -> bool {
        let mut nid = self.data();
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        nid.uCallbackMessage = WM_APP_TRAY;
        nid.hIcon = self.icon.handle;
        Self::copy_tip(&mut nid, &self.tip);
        // SAFETY: a fully initialised NOTIFYICONDATAW.
        unsafe {
            if !Shell_NotifyIconW(NIM_ADD, &nid).as_bool()
                && !Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool()
            {
                return false;
            }
            nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &nid);
        }
        self.added = true;
        true
    }

    /// The icon is in the notification area. (Not while Explorer is gone:
    /// it takes the notification area with it and says nothing.)
    pub fn is_added(&self) -> bool {
        self.added && has_area()
    }

    /// Explorer restarted (`TaskbarCreated`) or the DPI changed: re-render
    /// if the size changed and add the icon again.
    pub fn readd(&mut self) {
        super::wheel::remove();
        self.tip_override = None;
        self.added = false;
        self.refresh_icon();
        self.add();
    }

    /// Re-loads the icon if the system small-icon size changed.
    pub fn refresh_icon(&mut self) {
        let px = icon::tray_px();
        if px == self.icon_px {
            return;
        }
        self.icon = icon::load(px);
        self.icon_px = px;
        if self.added {
            let mut nid = self.data();
            nid.uFlags = NIF_ICON;
            nid.hIcon = self.icon.handle;
            // SAFETY: initialised struct.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
            }
        }
    }

    /// Sets the tooltip (UTF-16, see [`super::tooltip_for`]); unchanged
    /// text is not re-sent. While a temporary tooltip is up
    /// ([`set_tip_override`](Self::set_tip_override)) it is only
    /// remembered.
    pub fn set_tip(&mut self, tip: Vec<u16>) {
        if tip == self.tip {
            return;
        }
        self.tip = tip;
        if self.tip_override.is_none() {
            self.send_tip();
        }
    }

    /// Shows `tip` instead of the tooltip ("Volume 70%" while the wheel
    /// turns over the icon); `None` brings the tooltip back.
    pub fn set_tip_override(&mut self, tip: Option<Vec<u16>>) {
        if tip == self.tip_override {
            return;
        }
        self.tip_override = tip;
        self.send_tip();
    }

    fn send_tip(&self) {
        if !self.added {
            return;
        }
        let mut nid = self.data();
        nid.uFlags = NIF_TIP | NIF_SHOWTIP;
        Self::copy_tip(&mut nid, self.tip_override.as_ref().unwrap_or(&self.tip));
        // SAFETY: initialised struct.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    /// Shows a notification with the app icon: `title` (at most 63 UTF-16
    /// units) over `text` (at most 255; see [`super::notice_fields`]).
    /// Silent, respects quiet hours, replaces the one on screen, and is
    /// dropped if it cannot be shown now. An empty `text` shows nothing.
    pub fn balloon(&mut self, title: &[u16], text: &[u16]) {
        if !self.added || text.is_empty() {
            return;
        }
        let icon = self
            .balloon_icon
            .get_or_insert_with(|| {
                // SAFETY: plain call.
                icon::load(unsafe { GetSystemMetrics(SM_CXICON) })
            })
            .handle;
        let mut nid = self.data();
        nid.uFlags = NIF_INFO | NIF_REALTIME;
        nid.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON | NIIF_NOSOUND | NIIF_RESPECT_QUIET_TIME;
        nid.hBalloonIcon = icon;
        let n = text.len().min(nid.szInfo.len() - 1);
        nid.szInfo[..n].copy_from_slice(&text[..n]);
        let n = title.len().min(nid.szInfoTitle.len() - 1);
        nid.szInfoTitle[..n].copy_from_slice(&title[..n]);
        // SAFETY: initialised struct (the arrays are NUL-terminated: the
        // rest is zero).
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    /// The icon's rectangle on screen (physical pixels); `None` while it is
    /// not on screen (not added, or in the closed overflow fly-out).
    pub fn icon_rect(&self) -> Option<RECT> {
        if !self.added {
            return None;
        }
        let id = NOTIFYICONIDENTIFIER {
            cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.owner,
            uID: TRAY_ID,
            ..Default::default()
        };
        // SAFETY: an initialised identifier of our own icon.
        let r = unsafe { Shell_NotifyIconGetRect(&id) }.ok()?;
        (r.right > r.left && r.bottom > r.top).then_some(r)
    }

    /// The tray callback reported the pointer over the icon: the wheel now
    /// changes the volume until the pointer leaves (see [`super::wheel`]).
    pub fn pointer_over(&self) {
        if super::wheel::is_installed() {
            return;
        }
        if let Some(r) = self.icon_rect() {
            super::wheel::pointer_over(self.owner, r);
        }
    }

    /// A wheel message arrived: true if the pointer is still over the icon
    /// where it is now. Otherwise the wheel hook is removed.
    pub fn wheel_still_over(&self) -> bool {
        match self.icon_rect() {
            Some(r) => {
                // Refreshes the rectangle; removes the hook if the pointer
                // is no longer inside it.
                super::wheel::pointer_over(self.owner, r);
                super::wheel::is_installed()
            }
            None => {
                super::wheel::remove();
                false
            }
        }
    }

    /// Removes the icon (and the wheel hook). Idempotent (also on drop).
    pub fn remove(&mut self) {
        super::wheel::remove();
        if self.added {
            let nid = self.data();
            // SAFETY: initialised struct.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            self.added = false;
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.remove();
    }
}

/// The tray's right-click menu at `pt` (screen pixels): Play/Pause,
/// Previous, Next | Show WinPlayer | Exit. Modal: call it with no borrow of
/// the App held. Returns the chosen command.
pub fn show_menu(owner: HWND, pt: POINT, playing: bool, chinese: bool) -> Option<Command> {
    const PLAY_PAUSE: usize = 1;
    const PREV: usize = 2;
    const NEXT: usize = 3;
    const SHOW: usize = 4;
    const EXIT: usize = 5;
    let t = |en: PCWSTR, zh: PCWSTR| if chinese { zh } else { en };
    // SAFETY: a menu we create, track and destroy here.
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        let play = if playing {
            t(w!("Pause"), w!("暂停"))
        } else {
            t(w!("Play"), w!("播放"))
        };
        let _ = AppendMenuW(menu, MF_STRING, PLAY_PAUSE, play);
        let _ = AppendMenuW(menu, MF_STRING, PREV, t(w!("Previous"), w!("上一首")));
        let _ = AppendMenuW(menu, MF_STRING, NEXT, t(w!("Next"), w!("下一首")));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            SHOW,
            t(w!("Show WinPlayer"), w!("显示 WinPlayer")),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, EXIT, t(w!("Exit"), w!("退出")));
        let _ = SetMenuDefaultItem(menu, SHOW as u32, 0);
        // Required for the menu to close when the user clicks elsewhere.
        let _ = SetForegroundWindow(owner);
        let align = if GetSystemMetrics(SM_MENUDROPALIGNMENT) != 0 {
            TPM_RIGHTALIGN
        } else {
            TPM_LEFTALIGN
        };
        let cmd = TrackPopupMenuEx(
            menu,
            (TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | align).0,
            pt.x,
            pt.y,
            owner,
            None,
        )
        .0 as usize;
        let _ = PostMessageW(Some(owner), WM_NULL, Default::default(), Default::default());
        let _ = DestroyMenu(menu);
        match cmd {
            PLAY_PAUSE => Some(Command::PlayPause),
            PREV => Some(Command::Prev),
            NEXT => Some(Command::Next),
            SHOW => Some(Command::ShowWindow),
            EXIT => Some(Command::Exit),
            _ => None,
        }
    }
}
