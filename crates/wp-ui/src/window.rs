//! Skinned top-level windows: the Windows backend.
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
//! What is the same on every platform — the widget tree, hover / press /
//! focus, tooltip timing, the handler trait — is [`crate::ui`]; this file
//! is the `HWND`, the window procedure that feeds it, the drawing target,
//! the tooltip popup, the message loop and the system theme. `PlatformWin`
//! (below) is the handful of Win32 calls `Ui` makes.
//!
//! Re-entrancy: window state lives in a `RefCell`. Win32 sometimes sends
//! messages synchronously while a handler runs (`SetWindowPos` → `WM_SIZE`,
//! `ReleaseCapture` → `WM_CAPTURECHANGED`); those are answered from plain
//! cells and replayed once the outer message is done, never by aliasing the
//! state.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Mutex;

use windows::core::{w, Interface, BOOL, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, SHAppBarMessage, ABE_LEFT, ABE_RIGHT, ABE_TOP,
    ABM_GETAUTOHIDEBAREX, APPBARDATA, HDROP,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::geom::Rect;
use crate::gfx::{self, TextStyle};
use crate::layout::{self, TipAnchor, TipShown};
use crate::paint::{Canvas, Painter};
use crate::theme::{self, HighContrast, Mode, Rgba, C, G};
use crate::ui::HitArea;

pub use crate::ui::{
    trace, Bars, CloseBy, Handler, Hit, Modifiers, Monitor, MouseButton, MouseEvent, PlaceEvent,
    PxRect, Resize, Ui, WinId, WindowOptions, USER_TIMER_BASE,
};
pub use crate::widget::{Cx, Event, EventKind, Key, TipPlace, Widget, WidgetBase, WidgetId};

impl WinId {
    /// The window handle.
    pub fn hwnd(self) -> HWND {
        HWND(self.raw() as usize as *mut _)
    }

    /// The id of a window handle.
    pub fn from_hwnd(h: HWND) -> WinId {
        WinId::from_raw(h.0 as usize as u64)
    }
}

impl From<RECT> for PxRect {
    fn from(r: RECT) -> PxRect {
        PxRect {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

// ---------------------------------------------------------------------------
// PlatformWin: the native calls of `Ui` (see the table in ui.rs)
// ---------------------------------------------------------------------------

/// The native window a [`Ui`] talks to: its `HWND`.
#[derive(Clone, Copy)]
pub(crate) struct PlatformWin(HWND);

// SAFETY (every method): plain Win32 calls on our own window (or, for the
// null handle, calls that fail harmlessly); out-pointers are live locals.
impl PlatformWin {
    pub(crate) fn null() -> PlatformWin {
        PlatformWin(HWND::default())
    }

    pub(crate) fn is_null(&self) -> bool {
        self.0.is_invalid()
    }

    pub(crate) fn id(&self) -> WinId {
        WinId::from_hwnd(self.0)
    }

    pub(crate) fn invalidate(&self, r: Option<PxRect>) {
        let pr = r.map(|r| RECT {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        });
        unsafe {
            let _ = InvalidateRect(Some(self.0), pr.as_ref().map(|r| r as *const RECT), false);
        }
    }

    pub(crate) fn set_size(&self, w: i32, h: i32) {
        with_internal_size(self.0, || unsafe {
            let _ = SetWindowPos(
                self.0,
                None,
                0,
                0,
                w,
                h,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        });
    }

    pub(crate) fn set_min_size(&self, w: f32, h: f32) {
        if let Some(s) = shared_of(self.0) {
            s.min_size.set((w, h));
        }
    }

    pub(crate) fn move_to(&self, x: i32, y: i32) {
        if self.is_minimized() {
            return self.move_restored_to(x, y);
        }
        unsafe {
            let _ = SetWindowPos(
                self.0,
                None,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    /// Changes where the window comes back to from the taskbar.
    fn move_restored_to(&self, x: i32, y: i32) {
        let Some(old) = self.normal_rect() else {
            return;
        };
        let mut wpl = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        unsafe {
            if GetWindowPlacement(self.0, &mut wpl).is_err() {
                return;
            }
            // (In workspace coordinates: moved by as much as on the screen.)
            let (dx, dy) = (x - old.left, y - old.top);
            let r = &mut wpl.rcNormalPosition;
            r.left += dx;
            r.right += dx;
            r.top += dy;
            r.bottom += dy;
            wpl.showCmd = SW_SHOWMINNOACTIVE.0 as u32;
            let _ = SetWindowPlacement(self.0, &wpl);
        }
    }

    /// (The messages come anyway.)
    pub(crate) fn watch_place(&self, _on: bool) {}

    /// The window rectangle, or `None` once the window is gone.
    fn try_rect(&self) -> Option<PxRect> {
        let mut r = RECT::default();
        unsafe { GetWindowRect(self.0, &mut r).ok()? };
        Some(r.into())
    }

    pub(crate) fn rect(&self) -> PxRect {
        self.try_rect().unwrap_or_default()
    }

    pub(crate) fn client_origin(&self) -> (i32, i32) {
        let mut pt = POINT::default();
        unsafe {
            let _ = ClientToScreen(self.0, &mut pt);
        }
        (pt.x, pt.y)
    }

    pub(crate) fn client_size(&self) -> (i32, i32) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.0, &mut rc);
        }
        (rc.right, rc.bottom)
    }

    pub(crate) fn cursor_pos(&self) -> (i32, i32) {
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        (pt.x, pt.y)
    }

    pub(crate) fn show(&self, activate: bool) {
        show_drawn(self.0, activate);
    }

    pub(crate) fn hide(&self) {
        unsafe {
            let _ = ShowWindow(self.0, SW_HIDE);
        }
    }

    pub(crate) fn minimize(&self) {
        unsafe {
            let _ = ShowWindow(self.0, SW_MINIMIZE);
        }
    }

    pub(crate) fn restore_and_focus(&self) {
        unsafe {
            if IsIconic(self.0).as_bool() {
                let _ = ShowWindow(self.0, SW_RESTORE);
            }
            let _ = SetForegroundWindow(self.0);
        }
    }

    pub(crate) fn request_close(&self) {
        unsafe {
            let _ = PostMessageW(Some(self.0), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    pub(crate) fn set_topmost(&self, on: bool) {
        unsafe {
            let _ = SetWindowPos(
                self.0,
                Some(if on { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    pub(crate) fn focus(&self) {
        unsafe {
            let _ = SetFocus(Some(self.0));
        }
    }

    pub(crate) fn is_visible(&self) -> bool {
        unsafe { IsWindowVisible(self.0).as_bool() }
    }

    pub(crate) fn is_minimized(&self) -> bool {
        unsafe { IsIconic(self.0).as_bool() }
    }

    fn is_maximized(&self) -> bool {
        unsafe { IsZoomed(self.0).as_bool() }
    }

    /// DWM-cloaked: on another virtual desktop.
    pub(crate) fn is_cloaked(&self) -> bool {
        let mut cloaked = 0u32;
        let ok = unsafe {
            DwmGetWindowAttribute(
                self.0,
                DWMWA_CLOAKED,
                (&mut cloaked as *mut u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        };
        ok.is_ok() && cloaked != 0
    }

    /// Also while minimised or maximised (`GetWindowRect` then gives the
    /// icon's or the maximised rectangle), as the C++ app's `normal_rect`.
    pub(crate) fn normal_rect(&self) -> Option<PxRect> {
        if !self.is_minimized() && !self.is_maximized() {
            return self.try_rect();
        }
        let mut wpl = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            GetWindowPlacement(self.0, &mut wpl).ok()?;
            let mut r = wpl.rcNormalPosition; // workspace coordinates
            if GetMonitorInfoW(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
                let (dx, dy) = (
                    mi.rcWork.left - mi.rcMonitor.left,
                    mi.rcWork.top - mi.rcMonitor.top,
                );
                r.left += dx;
                r.right += dx;
                r.top += dy;
                r.bottom += dy;
            }
            Some(r.into())
        }
    }

    pub(crate) fn work_area(&self) -> Option<PxRect> {
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            let m = MonitorFromWindow(self.0, MONITOR_DEFAULTTONEAREST);
            GetMonitorInfoW(m, &mut mi)
                .as_bool()
                .then(|| mi.rcWork.into())
        }
    }

    pub(crate) fn set_timer(&self, id: usize, ms: u32, tolerance_ms: u32) {
        set_coalescable_timer(self.0, id, ms, tolerance_ms);
    }

    pub(crate) fn kill_timer(&self, id: usize) {
        unsafe {
            let _ = KillTimer(Some(self.0), id);
        }
    }

    pub(crate) fn capture(&self) {
        unsafe { SetCapture(self.0) };
    }

    /// Only releases a capture this window holds.
    pub(crate) fn release_capture(&self) {
        unsafe {
            if GetCapture() == self.0 {
                let _ = ReleaseCapture();
            }
        }
    }

    pub(crate) fn has_capture(&self) -> bool {
        unsafe { GetCapture() == self.0 }
    }

    pub(crate) fn tip_show(&self, text: &str, anchor: TipAnchor, dpi: u32) {
        tooltip::show(self.0, text, anchor, dpi);
    }

    pub(crate) fn tip_hide(&self) {
        tooltip::hide(self.0);
    }

    pub(crate) fn accept_files(&self, on: bool) {
        unsafe { DragAcceptFiles(self.0, on) };
    }
}

/// The modifier keys held down now.
pub fn modifiers() -> Modifiers {
    // SAFETY: plain keyboard-state queries.
    let down = |vk: VIRTUAL_KEY| unsafe { GetKeyState(vk.0 as i32) } < 0;
    Modifiers {
        ctrl: down(VK_CONTROL),
        shift: down(VK_SHIFT),
        alt: down(VK_MENU),
    }
}

/// The work area (screen pixels, without the taskbar) of the monitor
/// nearest to a screen point.
pub fn work_area_at(x: i32, y: i32) -> Option<PxRect> {
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: monitor queries with a correctly sized struct.
    unsafe {
        let m = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(m, &mut mi)
            .as_bool()
            .then(|| mi.rcWork.into())
    }
}

/// Whether a screen point is on a monitor (a saved window position may
/// be on one that is gone).
pub fn on_screen(x: i32, y: i32) -> bool {
    // SAFETY: plain query.
    let m = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONULL) };
    !m.is_invalid()
}

/// All monitors.
pub fn monitors() -> Vec<Monitor> {
    extern "system" fn one(m: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: a correctly sized struct; `out` is the list below, which
        // nothing else uses while the monitors are enumerated.
        unsafe {
            if GetMonitorInfoW(m, &mut mi).as_bool() {
                (*(out.0 as *mut Vec<Monitor>)).push(Monitor {
                    rect: mi.rcMonitor.into(),
                    work: mi.rcWork.into(),
                    desk: mi.rcMonitor.into(),
                    bars: Bars::default(),
                });
            }
        }
        true.into()
    }
    let mut all: Vec<Monitor> = Vec::new();
    // SAFETY: the callback gets a pointer to a live local, and is not called
    // after this returns.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(one), LPARAM(&mut all as *mut _ as isize));
    }
    for m in &mut all {
        m.bars = Bars {
            top: hidden_bar(m.rect, ABE_TOP),
            left: hidden_bar(m.rect, ABE_LEFT),
            right: hidden_bar(m.rect, ABE_RIGHT),
        };
    }
    all
}

/// Whether this edge of a monitor has a taskbar that hides itself (the work
/// area does not show it).
fn hidden_bar(monitor: PxRect, edge: u32) -> bool {
    let mut d = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        uEdge: edge,
        rc: RECT {
            left: monitor.left,
            top: monitor.top,
            right: monitor.right,
            bottom: monitor.bottom,
        },
        ..Default::default()
    };
    // SAFETY: a correctly sized struct; answers a window handle or 0.
    unsafe { SHAppBarMessage(ABM_GETAUTOHIDEBAREX, &mut d) != 0 }
}

/// Whether windows can be put off the screen and stay there.
pub fn edge_support() -> bool {
    true
}

// ---------------------------------------------------------------------------
// Running something from the message loop: defer (this thread), post (any)
// ---------------------------------------------------------------------------

const WM_DEFERRED: u32 = WM_APP + 0x31;
const WM_POSTED: u32 = WM_APP + 0x32;

type Deferred = Box<dyn FnOnce()>;
type Posted = Box<dyn FnOnce() + Send>;

thread_local! {
    /// This thread's hidden message-only window.
    static WAKE: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static DEFERRED: RefCell<VecDeque<Deferred>> = const { RefCell::new(VecDeque::new()) };
}

/// The UI thread's message-only window, for [`post`] (0 before [`init`]).
static POST_TO: AtomicIsize = AtomicIsize::new(0);
static POSTED: Mutex<VecDeque<Posted>> = Mutex::new(VecDeque::new());

extern "system" fn wake_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // One closure per message, so they run in the order they were queued,
    // between whatever else was posted meanwhile. Nothing is borrowed
    // while a closure runs: it may queue more.
    match msg {
        WM_DEFERRED => {
            let f = DEFERRED.with(|q| q.borrow_mut().pop_front());
            if let Some(f) = f {
                f();
            }
            LRESULT(0)
        }
        WM_POSTED => {
            let f = POSTED.lock().ok().and_then(|mut q| q.pop_front());
            if let Some(f) = f {
                f();
            }
            LRESULT(0)
        }
        // SAFETY: default processing.
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

fn wake_window() -> Option<HWND> {
    let h = WAKE.with(Cell::get);
    if !h.is_invalid() {
        return Some(h);
    }
    // SAFETY: registers a class and creates a message-only window.
    let h = unsafe {
        let inst = GetModuleHandleW(None).ok()?;
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wake_proc),
            hInstance: inst.into(),
            lpszClassName: w!("WinPlayerUiWake"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("WinPlayerUiWake"),
            w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(inst.into()),
            None,
        )
        .ok()?
    };
    WAKE.with(|w| w.set(h));
    Some(h)
}

/// Runs `f` on this thread from the message loop, soon: outside every
/// window procedure of ours, so it may use any window ([`Window::with`]).
/// Closures run in the order they were deferred. (A modal loop — a file
/// dialog, a window being dragged — runs them too.) Dropped without
/// running if the hidden window that carries them cannot be created.
pub fn defer(f: impl FnOnce() + 'static) {
    let Some(h) = wake_window() else { return };
    DEFERRED.with(|q| q.borrow_mut().push_back(Box::new(f)));
    // SAFETY: posts to our own message-only window.
    unsafe {
        let _ = PostMessageW(Some(h), WM_DEFERRED, WPARAM(0), LPARAM(0));
    }
}

/// Runs `f` on the UI thread (the one that called [`init`]) from its
/// message loop; callable from any thread, never blocks on the UI thread.
/// Closures run in the order they were posted. Before [`init`] they wait
/// for it.
pub fn post(f: impl FnOnce() + Send + 'static) {
    if let Ok(mut q) = POSTED.lock() {
        q.push_back(Box::new(f));
    }
    let h = POST_TO.load(Ordering::Acquire);
    if h != 0 {
        // SAFETY: posting to a window from another thread is allowed; if
        // the window is gone the call fails and the closure is never run.
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), WM_POSTED, WPARAM(0), LPARAM(0));
        }
    }
}

/// [`init`]'s part of [`post`]: this thread receives; run what waited.
fn init_post() {
    let Some(h) = wake_window() else { return };
    POST_TO.store(h.0 as isize, Ordering::Release);
    let waiting = POSTED.lock().map_or(0, |q| q.len());
    for _ in 0..waiting {
        // SAFETY: posts to our own message-only window.
        unsafe {
            let _ = PostMessageW(Some(h), WM_POSTED, WPARAM(0), LPARAM(0));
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
/// the system batch our wakeups with others. Tolerance 0: not this one. (To
/// the system 0 means its own tolerance, as `SetTimer` has it.)
fn set_coalescable_timer(hwnd: HWND, id: usize, ms: u32, tolerance: u32) {
    type Fn = unsafe extern "system" fn(HWND, usize, u32, TIMERPROC, u32) -> usize;
    thread_local!(static F: Option<Fn> = proc_addr(w!("user32.dll"), b"SetCoalescableTimer\0").map(|p| {
        // SAFETY: SetCoalescableTimer has exactly this signature.
        unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, Fn>(p) }
    }));
    // SAFETY: timer calls on our own window, no callback procedure.
    unsafe {
        let tolerance = match tolerance {
            0 => TIMERV_NO_COALESCING,
            t => t,
        };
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
    init_post();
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
// A window without a taskbar button
// ---------------------------------------------------------------------------

/// The taskbar has a button for every visible window that nobody owns. A
/// window with a hidden owner has none, whoever asks and whenever: after it
/// was hidden and shown, and for a new Explorer. That is the way Windows'
/// documentation names ("Managing Taskbar Buttons") besides
/// `WS_EX_TOOLWINDOW`, which would take the window out of Alt+Tab as well;
/// with a hidden owner it stays there.
///
/// Explorer looks at the owner when a window appears or is activated, not
/// when it changes. So that the button goes and comes at once, without
/// hiding the window, `ITaskbarList` is asked for it too. That alone would
/// not do: Explorer forgets a `DeleteTab` when the window is shown again,
/// and when it restarts.
///
/// Each window has an owner of its own: Alt+Tab shows one window of those
/// with the same root owner, the one used last, and that may be the hidden
/// main window.
mod no_button {
    use super::*;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{ITaskbarList, TaskbarList};

    extern "system" fn proc_(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        // `taskkill` asks every top-level window to close. This one would
        // take the window it owns along, past all that is to be saved.
        if msg == WM_CLOSE {
            return LRESULT(0);
        }
        // SAFETY: default processing.
        unsafe { DefWindowProcW(h, msg, wp, lp) }
    }

    /// A new hidden window to own one.
    pub(super) fn owner() -> Option<HWND> {
        // SAFETY: registers a class (again: refused) and creates a window
        // that is never shown.
        unsafe {
            let inst = GetModuleHandleW(None).ok()?;
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(proc_),
                hInstance: inst.into(),
                lpszClassName: w!("WinPlayerNoButton"),
                ..Default::default()
            };
            RegisterClassExW(&wc);
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("WinPlayerNoButton"),
                w!("WinPlayer"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(inst.into()),
                None,
            )
            .ok()
        }
    }

    /// Destroys it, once it owns nothing (or what it owns is going).
    pub(super) fn release(held: &Cell<HWND>) {
        let h = held.replace(HWND::default());
        if !h.is_invalid() {
            // SAFETY: our own window.
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
    }

    fn tab(h: HWND, on: bool) {
        // SAFETY: COM calls on the UI thread, with our own window. Without
        // Explorer they fail, and there is no button to care for.
        unsafe {
            let list: windows::core::Result<ITaskbarList> =
                CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER);
            if let Ok(l) = list {
                if l.HrInit().is_ok() {
                    let _ = if on { l.AddTab(h) } else { l.DeleteTab(h) };
                }
            }
        }
    }

    pub(super) fn set(h: HWND, held: &Cell<HWND>, on: bool) {
        // SAFETY: plain calls on our own windows. For a top-level window
        // GWLP_HWNDPARENT is its owner.
        unsafe {
            if on == !held.get().is_invalid() {
                return;
            }
            let shown = IsWindowVisible(h).as_bool();
            if on {
                if GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
                    return;
                }
                let Some(o) = owner() else { return };
                held.set(o);
                SetWindowLongPtrW(h, GWLP_HWNDPARENT, o.0 as isize);
            } else {
                SetWindowLongPtrW(h, GWLP_HWNDPARENT, 0);
            }
            // (A hidden window has no button.)
            if shown {
                tab(h, !on);
            }
            if !on {
                release(held);
            }
        }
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
    /// `TrackMouseEvent` is armed (a `WM_MOUSELEAVE` will come).
    tracking_leave: bool,
    /// The same for the window's non-client parts (`WM_NCMOUSELEAVE`).
    tracking_nc_leave: bool,
    /// The handler was last told that the pointer is on the window.
    over: bool,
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
    no_activate: bool,
    /// The hidden window that owns this one while it has no taskbar button.
    no_button: Cell<HWND>,
    pending_layout: Cell<bool>,
    pending_capture: Cell<bool>,
    pending_paint: Cell<bool>,
    pending_theme: Cell<bool>,
    /// Asked to close while the state was busy.
    pending_close: Cell<Option<CloseBy>>,
    /// The window was moved or resized (by the user?), or the monitors
    /// changed, and the handler has not been told.
    pending_moved: Cell<Option<bool>>,
    pending_screens: Cell<bool>,
    /// It was minimised, and the handler has not been told.
    pending_minimized: Cell<bool>,
    /// The pointer left while the state was busy.
    pending_left: Cell<bool>,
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
            no_activate: opts.no_activate,
            no_button: Cell::new(HWND::default()),
            pending_layout: Cell::new(false),
            pending_capture: Cell::new(false),
            pending_paint: Cell::new(false),
            pending_close: Cell::new(None),
            pending_moved: Cell::new(None),
            pending_screens: Cell::new(false),
            pending_minimized: Cell::new(false),
            pending_left: Cell::new(false),
            pending_theme: Cell::new(false),
            state: RefCell::new(State {
                ui: Ui::new(),
                gfx: Gfx {
                    rt: None,
                    canvas: Canvas::default(),
                    full_paint: true,
                },
                tracking_leave: false,
                tracking_nc_leave: false,
                over: false,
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
        let mut owner = opts.owner.map(WinId::hwnd);
        if opts.skip_taskbar && owner.is_none() {
            owner = no_button::owner();
            shared.no_button.set(owner.unwrap_or_default());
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
                owner,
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
            no_button::release(&shared.no_button);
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

    fn plat(&self) -> PlatformWin {
        PlatformWin(self.shared.hwnd.get())
    }

    /// The window's id (an owner for popups and dialogs).
    pub fn id(&self) -> WinId {
        WinId::from_hwnd(self.shared.hwnd.get())
    }

    /// Pixels per DIP on the monitor the window is on.
    pub fn scale(&self) -> f32 {
        self.shared.dpi.get() as f32 / 96.0
    }

    /// The window rectangle in screen pixels (`None` once destroyed).
    pub fn rect(&self) -> Option<PxRect> {
        self.plat().try_rect()
    }

    /// The window's restored rectangle in screen pixels, also while it is
    /// minimised or maximised.
    pub fn normal_rect(&self) -> Option<PxRect> {
        self.plat().normal_rect()
    }

    /// A client point (DIPs) in screen pixels.
    pub fn client_to_screen(&self, x: f32, y: f32) -> (i32, i32) {
        let s = self.scale();
        let (ox, oy) = self.plat().client_origin();
        (ox + (x * s).round() as i32, oy + (y * s).round() as i32)
    }

    /// The work area (screen pixels, without the taskbar) of the monitor
    /// the window is on.
    pub fn work_area(&self) -> Option<PxRect> {
        self.plat().work_area()
    }

    /// Puts the window at this place of the screen (pixels), or so far away
    /// `by` from it, over the edge of the screen. Also while a handler of it
    /// runs. Minimised or hidden, it comes back there.
    pub fn put(&self, home: (i32, i32), by: (i32, i32)) {
        if self.alive() {
            self.plat().move_to(home.0 + by.0, home.1 + by.1);
        }
    }

    /// Where [`Window::put`] has got it.
    pub fn put_rect(&self) -> Option<PxRect> {
        self.rect()
    }

    /// [`Ui::set_timer`], also while a handler of the window runs.
    pub fn set_timer(&self, id: usize, ms: u32) {
        self.plat().set_timer(id.max(USER_TIMER_BASE), ms, 10);
    }

    /// The same for a short movement: the system may not put it off to save
    /// a wake-up.
    pub fn set_exact_timer(&self, id: usize, ms: u32) {
        self.plat().set_timer(id.max(USER_TIMER_BASE), ms, 0);
    }

    /// Stops a timer of the app.
    pub fn kill_timer(&self, id: usize) {
        self.plat().kill_timer(id.max(USER_TIMER_BASE));
    }

    /// Without a taskbar button from now on, or with one again. The window
    /// stays as it is on the screen and in Alt+Tab, and keeps the keyboard.
    /// Also while a handler of it runs. (Not for windows with an owner:
    /// they have none.)
    pub fn set_skip_taskbar(&self, on: bool) {
        if self.alive() {
            no_button::set(self.hwnd(), &self.shared.no_button, on);
        }
    }

    /// Hides the window.
    pub fn hide(&self) {
        if self.alive() {
            self.plat().hide();
        }
    }

    /// Whether the window is minimised.
    pub fn is_minimized(&self) -> bool {
        self.alive() && self.plat().is_minimized()
    }

    /// Restores the window if it is minimised and brings it to the front.
    pub fn restore_and_focus(&self) {
        if self.alive() {
            self.plat().restore_and_focus();
        }
    }

    /// Whether the window still exists.
    pub fn alive(&self) -> bool {
        !self.shared.hwnd.get().is_invalid()
    }

    /// Shows the window.
    pub fn show(&self, activate: bool) {
        if self.alive() {
            show_drawn(self.hwnd(), activate);
        }
    }

    /// Shows a hidden window minimised.
    pub fn show_minimized(&self) {
        if self.alive() {
            // SAFETY: plain call on our own window.
            unsafe {
                let _ = ShowWindow(self.hwnd(), SW_SHOWMINNOACTIVE);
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
            st.ui.dispatch_events(st.handler.as_mut());
            r
        };
        flush_pending(&self.shared);
        Some(r)
    }

    /// Runs `f` with the window's [`Ui`], whatever its handler is. `None` if
    /// the window is busy.
    pub fn on_ui<R>(&self, f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
        let r = {
            let mut st = self.shared.state.try_borrow_mut().ok()?;
            let st = &mut *st;
            let r = f(&mut st.ui);
            st.ui.dispatch_events(st.handler.as_mut());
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

/// Shows a window with its picture. Windows would show it white until the
/// first one is drawn, which can take a while, so it stays cloaked till then.
fn show_drawn(hwnd: HWND, activate: bool) {
    let cloak = |on: bool| {
        let on = BOOL::from(on);
        // SAFETY: a DWM call on our own window with local data of that size.
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_CLOAK,
                (&on as *const BOOL).cast(),
                std::mem::size_of::<BOOL>() as u32,
            )
        }
        .is_ok()
    };
    // SAFETY: plain calls on our own window.
    unsafe {
        let cloaked = !IsWindowVisible(hwnd).as_bool() && cloak(true);
        let _ = ShowWindow(hwnd, if activate { SW_SHOW } else { SW_SHOWNOACTIVATE });
        if cloaked {
            let _ = UpdateWindow(hwnd);
            let _ = DwmFlush();
            cloak(false);
            // (Should what was drawn unseen have been dropped.)
            let _ = InvalidateRect(Some(hwnd), None, false);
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

/// Replays what re-entrant messages could not do while the state was busy.
fn flush_pending(s: &Rc<Shared>) {
    for _ in 0..4 {
        let any = s.pending_layout.get()
            || s.pending_capture.get()
            || s.pending_paint.get()
            || s.pending_theme.get()
            || s.pending_moved.get().is_some()
            || s.pending_screens.get()
            || s.pending_minimized.get()
            || s.pending_left.get();
        if !any {
            break;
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
        if s.pending_capture.replace(false) {
            st.ui.check_press_capture();
        }
        if s.pending_theme.replace(false) {
            st.ui.theme = theme::current();
            st.handler.theme_changed(&mut st.ui);
        }
        if s.pending_paint.replace(false) {
            st.gfx.full_paint = true;
            st.ui.invalidate();
        }
        // (While the user drags the window the system asks no more whether
        // the pointer leaves it, and says so to nobody.)
        let dragged = s.pending_moved.get() == Some(true);
        if (s.pending_left.replace(false) || dragged) && st.ui.watched {
            st.tracking_leave = false;
            st.tracking_nc_leave = false;
            st.ui.pointer_left(st.handler.as_mut());
            pointer_on(st, false);
        }
        if s.pending_minimized.replace(false) {
            st.ui.tell_place(st.handler.as_mut(), PlaceEvent::Minimized);
        }
        if s.pending_screens.replace(false) {
            st.ui.tell_place(st.handler.as_mut(), PlaceEvent::Screens);
        }
        if let Some(by_user) = s.pending_moved.take() {
            st.ui
                .tell_place(st.handler.as_mut(), PlaceEvent::Moved { by_user });
        }
        st.ui.dispatch_events(st.handler.as_mut());
    }
    let hwnd = s.hwnd.get();
    if s.pending_close.get().is_none() || hwnd.is_invalid() {
        return;
    }
    let Ok(mut st) = s.state.try_borrow_mut() else {
        return;
    };
    let Some(by) = s.pending_close.take() else {
        return;
    };
    let state = &mut *st;
    let yes = state.handler.close(&mut state.ui, by);
    state.ui.dispatch_events(state.handler.as_mut());
    drop(st);
    if yes {
        // SAFETY: destroys our own window.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

fn resized(st: &mut State, wpx: u32, hpx: u32) {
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
    st.ui.resized(st.handler.as_mut(), wpx, hpx);
}

fn ensure_target(st: &mut State) -> bool {
    if st.gfx.rt.is_some() {
        return true;
    }
    let Some(f) = gfx::d2d() else { return false };
    let hwnd = st.ui.plat.0;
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
    let hwnd = st.ui.plat.0;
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
                    st.ui.paint_all(st.handler.as_mut(), &mut p, clip);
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
    let m = modifiers();
    Key {
        vk: wp.0 as u16,
        ctrl: m.ctrl,
        shift: m.shift,
        alt: m.alt,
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
            WM_SETCURSOR if (lp.0 as u32 & 0xFFFF) == HTCLIENT => {
                let (px, py) = st.ui.plat.cursor_pos();
                let (ox, oy) = st.ui.plat.client_origin();
                let scale = st.ui.scale();
                let at = ((px - ox) as f32 / scale, (py - oy) as f32 / scale);
                if st.ui.over_slide(at.0, at.1) {
                    SetCursor(LoadCursorW(None, IDC_SIZEWE).ok());
                    LRESULT(1)
                } else {
                    DefWindowProcW(hwnd, msg, wp, lp)
                }
            }
            WM_GETMINMAXINFO => {
                minmax(s, lp);
                LRESULT(0)
            }
            WM_WINDOWPOSCHANGING => {
                keep_fixed_size(s, hwnd, lp);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_SIZE => {
                if wp.0 == SIZE_MINIMIZED as usize {
                    s.pending_minimized.set(true);
                }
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
            WM_MOUSELEAVE | WM_NCMOUSELEAVE => {
                s.pending_left.set(true);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_WINDOWPOSCHANGED | WM_EXITSIZEMOVE | WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
                note_place(s, hwnd, msg, wp, lp);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            // The default would destroy the window without asking the
            // handler: it is asked once we are free.
            WM_CLOSE => {
                s.pending_close.set(Some(CloseBy::Program));
                LRESULT(0)
            }
            WM_SYSCOMMAND if (wp.0 & 0xFFF0) as u32 == SC_CLOSE => {
                if s.pending_close.get().is_none() && IsWindowEnabled(hwnd).as_bool() {
                    s.pending_close.set(Some(CloseBy::User));
                }
                LRESULT(0)
            }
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

/// Remembers what a message says about the window's place or the monitors,
/// for [`flush_pending`] to pass on.
fn note_place(s: &Shared, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) {
    match msg {
        WM_WINDOWPOSCHANGED => {
            // SAFETY: for this message, lParam points to a WINDOWPOS.
            let flags = unsafe { (*(lp.0 as *const WINDOWPOS)).flags };
            let same = SWP_NOMOVE | SWP_NOSIZE;
            // SAFETY: plain query on our own window.
            if flags & same != same && !unsafe { IsIconic(hwnd).as_bool() } {
                let by_user = s.pending_moved.get().unwrap_or(false);
                s.pending_moved.set(Some(by_user));
            }
        }
        WM_EXITSIZEMOVE => s.pending_moved.set(Some(true)),
        WM_DISPLAYCHANGE => s.pending_screens.set(true),
        WM_SETTINGCHANGE if wp.0 as u32 == SPI_SETWORKAREA.0 => s.pending_screens.set(true),
        _ => {}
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
        // (Coming back from minimised it is still where that puts a window,
        // and as small.)
        if wr.right > wr.left && wr.bottom > wr.top && wr.left > -32000 {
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
                st.ui.plat = PlatformWin(hwnd);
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
            st.ui.plat = PlatformWin::null();
        }
        s.hwnd.set(HWND::default());
        if !s.no_button.get().is_invalid() {
            // (Now it would destroy this window a second time.)
            let s = s.clone();
            defer(move || no_button::release(&s.no_button));
        }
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

/// The files of an Explorer drop (`WM_DROPFILES`'s `wParam`); releases the
/// drop. A name that is not valid Unicode is skipped, never opened lossily.
fn dropped_paths(wp: WPARAM) -> Vec<String> {
    let drop = HDROP(wp.0 as _);
    let mut paths = Vec::new();
    // SAFETY: reads the file names of the drop Windows handed us, then
    // releases it.
    unsafe {
        let n = DragQueryFileW(drop, u32::MAX, None);
        for i in 0..n {
            let len = DragQueryFileW(drop, i, None) as usize;
            let mut buf = vec![0u16; len + 1];
            let got = DragQueryFileW(drop, i, Some(&mut buf)) as usize;
            if let Ok(p) = String::from_utf16(&buf[..got.min(len)]) {
                paths.push(p);
            }
        }
        DragFinish(drop);
    }
    paths
}

/// Asks for a message when the pointer leaves the window (or, with
/// `TME_NONCLIENT`, its frame). False if none will come: ask again at the
/// next motion.
///
/// Where the pointer is not over the window any more, or another window is
/// still in front of it (it has only just been opened there), the request is
/// dropped. Windows then says so with a message at once, Wine does not; a
/// window that hides at the screen edge (`sure`) would wait for it forever.
fn track_leave(hwnd: HWND, flags: TRACKMOUSEEVENT_FLAGS, sure: bool) -> bool {
    let mut tme = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: flags,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    // SAFETY: correctly sized structs, our own window.
    unsafe {
        if TrackMouseEvent(&mut tme).is_err() {
            return false;
        }
        if !sure {
            return true;
        }
        tme.dwFlags = TME_QUERY;
        TrackMouseEvent(&mut tme).is_ok() && tme.hwndTrack == hwnd && tme.dwFlags & flags == flags
    }
}

/// Tells the handler, if it wants to know, that the pointer came onto the
/// window or left it.
fn pointer_on(st: &mut State, on: bool) {
    if !st.ui.watched {
        st.over = false;
    } else if std::mem::replace(&mut st.over, on) != on {
        let e = if on {
            PlaceEvent::PointerOn
        } else {
            PlaceEvent::PointerOff
        };
        st.ui.tell_place(st.handler.as_mut(), e);
    }
}

/// `WM_RBUTTONUP` → `WM_CONTEXTMENU`, posted. `DefWindowProc` would send
/// `WM_CONTEXTMENU` from inside the window procedure, where the state is
/// busy and drops it (the re-entrant path only defers `WM_COMMAND`); a
/// posted one arrives through the normal path.
/// `screen`: `lp` is already in screen coordinates (`WM_NCRBUTTONUP`).
fn post_context_menu(hwnd: HWND, lp: LPARAM, screen: bool) {
    let (x, y) = lparam_xy(lp);
    let mut pt = POINT { x, y };
    // SAFETY: converts a point of our own window and posts to it.
    unsafe {
        if !screen {
            let _ = ClientToScreen(hwnd, &mut pt);
        }
        let packed = ((pt.y as u32 & 0xFFFF) << 16) | (pt.x as u32 & 0xFFFF);
        let _ = PostMessageW(
            Some(hwnd),
            WM_CONTEXTMENU,
            WPARAM(hwnd.0 as usize),
            LPARAM(packed as i32 as isize),
        );
    }
}

fn on_message(s: &Shared, st: &mut State, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if let Some(r) = st.handler.message(&mut st.ui, msg, wp, lp) {
        st.ui.dispatch_events(st.handler.as_mut());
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
                let mut wr = RECT::default();
                let _ = GetWindowRect(hwnd, &mut wr);
                let zoomed = IsZoomed(hwnd).as_bool();
                let area = st.ui.hit_area(
                    st.handler.as_mut(),
                    s.resize.get(),
                    zoomed,
                    lparam_xy(lp),
                    wr.into(),
                );
                LRESULT(match area {
                    HitArea::Client => HTCLIENT,
                    HitArea::Caption => HTCAPTION,
                    HitArea::Left => HTLEFT,
                    HitArea::Right => HTRIGHT,
                    HitArea::Top => HTTOP,
                    HitArea::Bottom => HTBOTTOM,
                    HitArea::TopLeft => HTTOPLEFT,
                    HitArea::TopRight => HTTOPRIGHT,
                    HitArea::BottomLeft => HTBOTTOMLEFT,
                    HitArea::BottomRight => HTBOTTOMRIGHT,
                } as isize)
            }
            WM_GETMINMAXINFO => {
                minmax(s, lp);
                LRESULT(0)
            }
            WM_SYSCOMMAND => {
                let cmd = (wp.0 & 0xFFF0) as u32;
                let stays = cmd == SC_MINIMIZE
                    && st.ui.tell_place(st.handler.as_mut(), PlaceEvent::Minimize);
                if stays
                    || (cmd == SC_KEYMENU && lp.0 == 0)
                    || cmd == SC_MAXIMIZE
                    || (cmd == SC_SIZE && s.resize.get() == Resize::None)
                {
                    LRESULT(0)
                } else if cmd == SC_CLOSE && IsWindowEnabled(hwnd).as_bool() {
                    // From Alt+F4, the system menu and the taskbar; a bare
                    // WM_CLOSE comes from a program. (A window disabled by
                    // a message box takes none of them.)
                    if st.handler.close(&mut st.ui, CloseBy::User) {
                        let _ = DestroyWindow(hwnd);
                    }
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
                s.pending_screens.set(true);
                LRESULT(0)
            }
            WM_SIZE => {
                if wp.0 == SIZE_MINIMIZED as usize {
                    st.ui.minimized();
                    s.pending_minimized.set(true);
                } else {
                    let (w, hh) = ((lp.0 & 0xFFFF) as u32, ((lp.0 >> 16) & 0xFFFF) as u32);
                    resized(st, w, hh);
                }
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                on_paint(st);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if !st.tracking_leave {
                    st.tracking_leave = track_leave(hwnd, TME_LEAVE, st.ui.watched);
                    // (There is one request at a time: this ends the other,
                    // which may not say so.)
                    st.tracking_nc_leave &= !st.ui.watched;
                }
                pointer_on(st, true);
                let (x, y) = dips(lp);
                st.ui.pointer_moved(st.handler.as_mut(), x, y);
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                st.tracking_leave = false;
                st.ui.pointer_left(st.handler.as_mut());
                pointer_on(st, false);
                LRESULT(0)
            }
            WM_NCMOUSEMOVE => {
                let (x, y) = lparam_xy(lp);
                let mut pt = POINT { x, y };
                let _ = ScreenToClient(hwnd, &mut pt);
                let (x, y) = (pt.x as f32 / scale, pt.y as f32 / scale);
                pointer_on(st, true);
                let tip = if wp.0 != HTCAPTION as usize {
                    st.ui.pointer_left(st.handler.as_mut());
                    false
                } else {
                    st.ui.caption_moved(st.handler.as_mut(), x, y)
                };
                if (tip || st.ui.watched) && !st.tracking_nc_leave {
                    st.tracking_nc_leave =
                        track_leave(hwnd, TME_LEAVE | TME_NONCLIENT, st.ui.watched);
                    st.tracking_leave &= !st.ui.watched;
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_NCMOUSELEAVE => {
                st.tracking_nc_leave = false;
                // (Not when the pointer went on to the client area.)
                if !st.tracking_leave {
                    st.ui.pointer_left(st.handler.as_mut());
                    pointer_on(st, false);
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_MOUSEACTIVATE if s.no_activate => LRESULT(MA_NOACTIVATE as isize),
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                if msg == WM_LBUTTONDOWN {
                    st.handler.button_down(&mut st.ui, MouseButton::Left);
                }
                if GetFocus() != hwnd {
                    let _ = SetFocus(Some(hwnd));
                }
                let (x, y) = dips(lp);
                st.ui
                    .left_down(st.handler.as_mut(), x, y, msg == WM_LBUTTONDBLCLK);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = dips(lp);
                st.ui.left_up(st.handler.as_mut(), x, y);
                LRESULT(0)
            }
            WM_NCLBUTTONDOWN => {
                st.ui.tip_hide();
                st.handler.button_down(&mut st.ui, MouseButton::Left);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_RBUTTONDOWN => {
                st.handler.button_down(&mut st.ui, MouseButton::Right);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_NCRBUTTONDOWN => {
                // The caption is ours: no system menu from the default
                // handling; the handler's context menu comes on release.
                st.handler.button_down(&mut st.ui, MouseButton::Right);
                LRESULT(0)
            }
            WM_RBUTTONUP | WM_NCRBUTTONUP => {
                post_context_menu(hwnd, lp, msg == WM_NCRBUTTONUP);
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                if HWND(lp.0 as *mut _) != hwnd {
                    st.ui.capture_lost(st.handler.as_mut());
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let (px, py) = lparam_xy(lp);
                let mut pt = POINT { x: px, y: py };
                let _ = ScreenToClient(hwnd, &mut pt);
                let (x, y) = (pt.x as f32 / scale, pt.y as f32 / scale);
                let notches = ((wp.0 >> 16) & 0xFFFF) as i16 as f32 / WHEEL_DELTA as f32;
                if st.ui.wheel(st.handler.as_mut(), x, y, notches) {
                    LRESULT(0)
                } else {
                    DefWindowProcW(hwnd, msg, wp, lp)
                }
            }
            WM_TIMER => {
                st.ui.timer_fired(st.handler.as_mut(), wp.0);
                LRESULT(0)
            }
            WM_ACTIVATE => {
                let active = (wp.0 & 0xFFFF) as u32 != WA_INACTIVE;
                let other = HWND(lp.0 as *mut _);
                st.handler.activation(
                    &mut st.ui,
                    active,
                    (!other.is_invalid()).then(|| WinId::from_hwnd(other)),
                );
                st.ui.active = active;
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
                note_place(s, hwnd, msg, wp, lp);
                let r = DefWindowProcW(hwnd, msg, wp, lp);
                if flags.0 & (SWP_SHOWWINDOW.0 | SWP_HIDEWINDOW.0) != 0 {
                    st.ui.update_animation();
                }
                r
            }
            WM_EXITSIZEMOVE | WM_DISPLAYCHANGE => {
                note_place(s, hwnd, msg, wp, lp);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_THEMECHANGED => {
                note_place(s, hwnd, msg, wp, lp);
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
                if st.ui.key_down(st.handler.as_mut(), key_from(wp, lp)) {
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
                let screen = (lp.0 != -1).then(|| lparam_xy(lp));
                if st.ui.context_menu_at(st.handler.as_mut(), screen) {
                    LRESULT(0)
                } else {
                    DefWindowProcW(hwnd, msg, wp, lp)
                }
            }
            WM_DROPFILES => {
                let paths = dropped_paths(wp);
                if !paths.is_empty() {
                    st.handler.files_dropped(&mut st.ui, paths);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                if st.handler.close(&mut st.ui, CloseBy::Program) {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                st.ui.destroying(st.handler.as_mut());
                if s.quit_on_close {
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    };
    st.ui.dispatch_events(st.handler.as_mut());
    r
}

// ---------------------------------------------------------------------------
// Tooltip: one drawn popup per thread (native tooltips cannot take the skin)
// ---------------------------------------------------------------------------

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
        /// Where it was last put and the shape of its window region.
        shown: TipShown,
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
                shown: TipShown::default(),
            })
        });
        Some(hwnd)
    }

    pub(super) fn show(owner: HWND, text: &str, anchor: TipAnchor, dpi: u32) {
        let Some(hwnd) = ensure() else { return };
        let (tw, _) = gfx::measure(text, &style());
        let (px, py) = anchor.point(dpi);
        let area = super::work_area_at(px, py);
        let tb = layout::tip_box(tw, anchor, dpi).within(area, anchor, dpi);
        let (x, y, w, h, d) = (tb.x, tb.y, tb.w, tb.h, tb.corner);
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
            let (moved, reshape) = t.shown.place(changed, tb);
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
                            t.shown.region_failed();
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
            t.shown.hidden();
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

#[cfg(test)]
#[path = "window_tests.rs"]
mod tests;
