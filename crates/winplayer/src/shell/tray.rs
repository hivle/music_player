//! The notification-area icon. Callback message [`WM_APP_TRAY`]
//! (`NOTIFYICON_VERSION_4`: `LOWORD(lParam)` = event, `wParam` = anchor
//! point). The owner window re-adds it on `TaskbarCreated` (Explorer
//! restarted) with [`Tray::readd`].
//!
//! [`WM_APP_TRAY`]: crate::app::WM_APP_TRAY

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NIM_SETVERSION, NOTIFYICONDATAW, NOTIFYICON_VERSION_4,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetSystemMetrics, PostMessageW, SetForegroundWindow,
    SetMenuDefaultItem, TrackPopupMenuEx, MF_SEPARATOR, MF_STRING, SM_MENUDROPALIGNMENT,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTALIGN, TPM_RIGHTBUTTON,
    WM_NULL,
};

use super::icon::{self, Icon};
use crate::app::{Command, WM_APP_TRAY};

const TRAY_ID: u32 = 1;

/// The tray icon of one owner window.
#[derive(Debug)]
pub struct Tray {
    owner: HWND,
    icon: Icon,
    icon_px: i32,
    tip: Vec<u16>,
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

    /// The icon is in the notification area.
    pub fn is_added(&self) -> bool {
        self.added
    }

    /// Explorer restarted (`TaskbarCreated`) or the DPI changed: re-render
    /// if the size changed and add the icon again.
    pub fn readd(&mut self) {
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
    /// text is not re-sent.
    pub fn set_tip(&mut self, tip: Vec<u16>) {
        if tip == self.tip {
            return;
        }
        self.tip = tip;
        if !self.added {
            return;
        }
        let mut nid = self.data();
        nid.uFlags = NIF_TIP | NIF_SHOWTIP;
        Self::copy_tip(&mut nid, &self.tip);
        // SAFETY: initialised struct.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    /// Removes the icon. Idempotent (also on drop).
    pub fn remove(&mut self) {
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
