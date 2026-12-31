//! The controller's Windows host: a hidden top-level "sink" window
//! (class `WinPlayer.AppSink`) that receives the controller's wake-ups,
//! timers, the tray icon, SMTC buttons, media-key hotkeys, files forwarded
//! by a second instance and session-end broadcasts, and turns them into
//! calls on the [`App`].
//!
//! # Wiring (the integrator's `main`)
//!
//! ```ignore
//! // COM (STA) initialised; single instance checked first:
//! if shell::instance::forward_to_existing_instance(&args) { return; }
//! let sink = Sink::new()?;                                  // hidden window
//! let app = Rc::new(RefCell::new(App::new(AppConfig::windows()?, sink.host())));
//! sink.attach(&app);
//! sink.subscribe(move |events| ui.on_app_events(events));   // UI repaint etc.
//! // ... create the main window ...
//! sink.init_shell(main_hwnd, true);                         // tray, SMTC, instance window
//! app.borrow_mut().start(&args);
//! // message loop; the main window's proc calls
//! //   sink.handle_main_message(hwnd, msg, wp, lp)  first (WM_APPCOMMAND, WM_DPICHANGED)
//! //   app.borrow_mut().set_ui_visible(..)          on show / hide / minimise / restore
//! ```
//!
//! # Messages (all `WM_APP + n`, see [`super::host`])
//!
//! | id | from | meaning |
//! |---|---|---|
//! | `WM_APP_ENGINE` (+1) | engine decode thread | engine events queued → [`App::handle_wake`] |
//! | `WM_APP_TAGS` (+2) | tag loader | tag results |
//! | `WM_APP_TRAY` (+3) | `Shell_NotifyIcon` | tray click / menu |
//! | `WM_APP_COVER` (+4) | cover worker | decoded covers |
//! | `WM_APP_SMTC` (+5) | SMTC (system thread) | `wParam` = [`Command::code`] |
//! | `WM_APP_LIBRARY` (+6) | scanner | scan results |
//! | `WM_APP_OPEN` (+7) | instance window | forwarded files are ready |
//! | `WM_APP_EVENTS` (+8) | the App itself | [`AppEvent`]s queued → subscribers |
//! | `WM_APP_LYRICS` (+9) | lyrics loader | lyrics loaded |
//! | `WM_APP_UPDATE` (+11) | update check | the version file was read (or not) |
//! | `WM_APP_TRAY_WHEEL` (+12) | wheel hook (`shell::wheel`) | wheel over the tray icon: `wParam` notches; `lParam` 1 = pointer left |
//!
//! Timers on the sink: [`Timer::Position`] (0x5701), [`Timer::SavePlaylists`]
//! (0x5702), a retry timer (0x5703) and the one-shots [`Timer::TrackNotice`]
//! (0x5704) and [`Timer::UpdateCheck`] (0x5705). Hotkeys `0x5750..0x5753`
//! (media keys, only when SMTC is unavailable).
//!
//! # Tray
//!
//! Besides clicks and the menu: [`Host::notify`] shows a notification on
//! the icon when no window is on screen ([`Sink::set_ui_hidden_probe`]
//! tells), a click on it shows the window, and while the pointer is over
//! the icon the mouse wheel changes the volume.
//!
//! # Borrowing
//!
//! The App is shared as `Rc<RefCell<App>>`. The sink borrows it only for
//! the duration of one call and hands events to the subscribers after the
//! borrow ends, so subscribers may borrow it again. Never hold a borrow
//! across a modal loop (dialogs, message boxes, popup menus): use the
//! dialog helpers below, which borrow before and after the dialog only. If
//! a message arrives while the App is borrowed anyway, it is retried a
//! moment later instead of being dropped.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Arc;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayoutList, MapVirtualKeyExW, RegisterHotKey, SendInput, ToUnicodeEx,
    UnregisterHotKey, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    MAPVK_VK_TO_VSC, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, VIRTUAL_KEY, VK_CONTROL, VK_MENU,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos,
    GetWindowLongPtrW, KillTimer, PostMessageW, PostQuitMessage, RegisterClassExW,
    RegisterWindowMessageW, SetTimer, SetWindowLongPtrW, GWLP_USERDATA, HWND_MESSAGE, MSGFLT_ALLOW,
    WINDOW_EX_STYLE, WM_APPCOMMAND, WM_CLOSE, WM_CONTEXTMENU, WM_COPYDATA, WM_DISPLAYCHANGE,
    WM_DPICHANGED, WM_ENDSESSION, WM_HOTKEY, WM_MBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY,
    WM_QUERYENDSESSION, WM_SETTINGCHANGE, WM_TIMER, WM_USER, WNDCLASSEXW, WS_EX_TOOLWINDOW,
    WS_POPUP,
};

use wp_audio::engine::PlayState;
use wp_core::track::TrackInfo;

use super::{
    App, AppEvent, Background, Command, GlobalKeys, Host, Notice, Timer, Wake, Waker, WM_APP_OPEN,
    WM_APP_RETRY, WM_APP_SMTC, WM_APP_TRAY, WM_APP_TRAY_WHEEL,
};
use crate::shell::{self, dialogs, media_keys, smtc::Smtc, tray::Tray};

const SINK_CLASS: PCWSTR = w!("WinPlayer.AppSink");
const RETRY_TIMER: usize = 0x5703;
const OPEN_TIMER: usize = 1; // on the instance window
const OPEN_DELAY_MS: u32 = 200; // merges the one-file-per-process launches of a multi-select
const NIN_SELECT: u32 = WM_USER;
const NIN_KEYSELECT: u32 = WM_USER + 1;
const NIN_BALLOONUSERCLICK: u32 = WM_USER + 5;
const NIN_POPUPOPEN: u32 = WM_USER + 6;
/// Most notches one wheel message may apply (a free-spinning wheel).
const MAX_WHEEL_NOTCHES: isize = 20;

/// Posts wakes to the sink window from any thread.
struct PostWaker {
    hwnd: AtomicIsize,
}

impl Waker for PostWaker {
    fn wake(&self, w: Wake) {
        let h = self.hwnd.load(Ordering::SeqCst);
        if h != 0 {
            // SAFETY: posting to a window handle is allowed from any thread;
            // a destroyed window just makes the call fail.
            unsafe {
                let _ = PostMessageW(Some(HWND(h as *mut _)), w.message(), WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Something to run on the App, possibly later (when it was busy).
#[derive(Debug, Clone)]
enum Pending {
    Wake(Wake),
    Timer(Timer),
    Command(Command),
    Open(Vec<String>),
    SaveState,
    EndSession,
}

type Subscriber = Box<dyn FnMut(&[AppEvent])>;

struct Inner {
    hwnd: Cell<isize>,
    instance: Cell<isize>,
    main: Cell<isize>,
    waker: Arc<PostWaker>,
    app: RefCell<Weak<RefCell<App>>>,
    subscribers: RefCell<Vec<Subscriber>>,
    dispatching: Cell<bool>,
    backlog: RefCell<Vec<AppEvent>>,
    pending: RefCell<Vec<Pending>>,
    tray: RefCell<Option<Tray>>,
    smtc: RefCell<Option<Smtc>>,
    hotkeys: Cell<bool>,
    /// [`media_keys::GLOBAL`] are ours.
    global: Cell<bool>,
    taskbar_created: Cell<u32>,
    open_paths: RefCell<Vec<String>>,
    shell_up: Cell<bool>,
    /// The close button hid the window in the tray.
    hidden_to_tray: Cell<bool>,
    /// "No window is on screen" (set by the UI; must not borrow the App).
    ui_hidden: RefCell<Option<Box<dyn Fn() -> bool>>>,
}

fn hwnd(h: isize) -> HWND {
    HWND(h as *mut _)
}

/// The application with the keyboard sees Alt go down and up, but not the key
/// between, and would open its menu; it sees a key that means nothing.
fn keep_menus_closed() {
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0xE8), // unassigned
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let keys = [key(Default::default()), key(KEYEVENTF_KEYUP)];
    // SAFETY: a correctly sized array of keyboard inputs.
    unsafe { SendInput(&keys, std::mem::size_of::<INPUT>() as i32) };
}

/// Ctrl+Alt is AltGr: on some keyboards (Polish, Hungarian, ...) it types a
/// letter with J, K or L, which a hotkey would take away everywhere.
fn ctrl_alt_types() -> bool {
    let mut state = [0u8; 256];
    state[usize::from(VK_CONTROL.0)] = 0x80;
    state[usize::from(VK_MENU.0)] = 0x80;
    // SAFETY: queries with local buffers; flag 4 leaves the keyboard's own
    // state (dead keys) alone.
    unsafe {
        let mut layouts = vec![HKL::default(); GetKeyboardLayoutList(None).max(0) as usize];
        let n = GetKeyboardLayoutList(Some(&mut layouts)).max(0) as usize;
        layouts.iter().take(n).any(|&l| {
            media_keys::GLOBAL.iter().any(|k| {
                let vk = u32::from(k.0);
                let scan = MapVirtualKeyExW(vk, MAPVK_VK_TO_VSC, Some(l));
                let mut out = [0u16; 8];
                let n = ToUnicodeEx(vk, scan, &state, &mut out, 4, Some(l));
                // (Below 0: a dead key. Control characters are not typed.)
                n < 0 || out[..n as usize].iter().any(|&c| c >= 0x20)
            })
        })
    }
}

impl Host for Inner {
    fn global_keys(&self, on: bool) -> GlobalKeys {
        let sink = Some(hwnd(self.hwnd.get()));
        let id = |i: usize| media_keys::GLOBAL_BASE + i as i32;
        let release = |n: usize| {
            for i in 0..n {
                // SAFETY: hotkeys we registered on our window.
                let _ = unsafe { UnregisterHotKey(sink, id(i)) };
            }
        };
        if self.global.replace(false) {
            release(media_keys::GLOBAL.len());
        }
        if !on {
            return GlobalKeys::Off;
        }
        // All three with the same keys held, or none.
        for (mods, got) in [
            (MOD_ALT, GlobalKeys::Alt),
            (MOD_CONTROL | MOD_ALT, GlobalKeys::CtrlAlt),
        ] {
            if got == GlobalKeys::CtrlAlt && ctrl_alt_types() {
                break;
            }
            let refused = media_keys::GLOBAL.iter().enumerate().position(|(i, k)| {
                // SAFETY: a hotkey on our own window; it may be taken.
                unsafe { RegisterHotKey(sink, id(i), mods | MOD_NOREPEAT, u32::from(k.0)) }.is_err()
            });
            match refused {
                None => {
                    self.global.set(true);
                    return got;
                }
                Some(n) => release(n),
            }
        }
        GlobalKeys::Taken
    }

    fn waker(&self) -> Arc<dyn Waker> {
        Arc::clone(&self.waker) as Arc<dyn Waker>
    }

    fn set_timer(&self, timer: Timer, period_ms: Option<u32>) {
        let h = hwnd(self.hwnd.get());
        // SAFETY: timers on our own window.
        unsafe {
            match period_ms {
                Some(p) => {
                    SetTimer(Some(h), timer.id(), p, None);
                }
                None => {
                    let _ = KillTimer(Some(h), timer.id());
                }
            }
        }
    }

    fn now_playing(&self, track: Option<&TrackInfo>, state: PlayState) {
        if let Some(t) = self.tray.borrow_mut().as_mut() {
            t.set_tip(shell::tooltip_for(track));
        }
        if let Some(s) = self.smtc.borrow_mut().as_mut() {
            s.update(track, state);
        }
    }

    fn background(&self) -> Option<Background> {
        if self.has_tray() {
            Some(Background::Tray)
        } else {
            // (No notification area: Explorer is not running.)
            Some(Background::Minimise)
        }
    }

    fn tray_icon(&self) -> bool {
        if self.shell_up.get() {
            self.has_tray()
        } else {
            // The window is made before the icon: without a button from the
            // beginning, not with one that goes again.
            shell::tray::has_area()
        }
    }

    fn ui_hidden(&self) -> bool {
        self.has_tray() && self.ui_hidden.borrow().as_ref().is_some_and(|f| f())
    }

    fn notify(&self, notice: &Notice) {
        // Nothing over an exclusive full-screen game.
        if shell::front::exclusive_full_screen() {
            return;
        }
        // Called from inside the App: `try_borrow` in case the tray is
        // busy (it never is on this path; a skipped notice is harmless).
        if let Ok(mut t) = self.tray.try_borrow_mut() {
            if let Some(t) = t.as_mut() {
                let (title, text) = shell::notice_fields(notice);
                t.balloon(&title, &text);
            }
        }
    }
}

impl Inner {
    /// The notification-area icon exists.
    fn has_tray(&self) -> bool {
        self.tray.borrow().as_ref().is_some_and(Tray::is_added)
    }

    fn app(&self) -> Option<Rc<RefCell<App>>> {
        self.app.borrow().upgrade()
    }

    fn arm_retry(&self) {
        // SAFETY: a timer on our own window.
        unsafe {
            SetTimer(Some(hwnd(self.hwnd.get())), RETRY_TIMER, 15, None);
        }
    }

    /// Runs `p` on the App now, or queues it for the retry timer if the
    /// App is borrowed.
    fn deliver(&self, p: Pending) {
        let Some(app) = self.app() else {
            return;
        };
        let events = match app.try_borrow_mut() {
            Ok(mut a) => {
                run(&mut a, p);
                a.take_events()
            }
            Err(_) => {
                self.pending.borrow_mut().push(p);
                self.arm_retry();
                return;
            }
        };
        self.dispatch(events);
    }

    fn retry(&self) {
        // SAFETY: our own timer.
        unsafe {
            let _ = KillTimer(Some(hwnd(self.hwnd.get())), RETRY_TIMER);
        }
        let list = std::mem::take(&mut *self.pending.borrow_mut());
        for p in list {
            self.deliver(p);
        }
    }

    /// Hands events to the subscribers (no App borrow is held).
    fn dispatch(&self, events: Vec<AppEvent>) {
        if events.is_empty() {
            return;
        }
        if self.dispatching.get() {
            // A subscriber ran a nested loop: deliver after it returns.
            self.backlog.borrow_mut().extend(events);
            return;
        }
        self.dispatching.set(true);
        let mut subs = std::mem::take(&mut *self.subscribers.borrow_mut());
        let mut batch = events;
        loop {
            if batch.contains(&AppEvent::ShowWindow) {
                self.hidden_to_tray.set(false);
            }
            for s in subs.iter_mut() {
                s(&batch);
            }
            let quit = batch.contains(&AppEvent::Quit);
            if quit {
                self.shutdown_shell();
                // SAFETY: plain call on the UI thread.
                unsafe { PostQuitMessage(0) };
            }
            batch = std::mem::take(&mut *self.backlog.borrow_mut());
            if batch.is_empty() {
                break;
            }
        }
        let mut added = std::mem::take(&mut *self.subscribers.borrow_mut());
        subs.append(&mut added);
        *self.subscribers.borrow_mut() = subs;
        self.dispatching.set(false);
    }

    /// Runs `f` on the App (if it is not borrowed) and dispatches the
    /// events it caused.
    fn with_app<R>(&self, f: impl FnOnce(&mut App) -> R) -> Option<R> {
        let app = self.app()?;
        let (r, events) = {
            let mut a = app.try_borrow_mut().ok()?;
            let r = f(&mut a);
            (r, a.take_events())
        };
        self.dispatch(events);
        Some(r)
    }

    fn read_app<R>(&self, f: impl FnOnce(&App) -> R) -> Option<R> {
        let app = self.app()?;
        let a = app.try_borrow().ok()?;
        Some(f(&a))
    }

    fn shutdown_shell(&self) {
        if let Some(mut t) = self.tray.borrow_mut().take() {
            t.remove();
        }
        self.smtc.borrow_mut().take();
        if self.hotkeys.replace(false) {
            for i in 0..media_keys::KEYS.len() {
                // SAFETY: hotkeys we registered on our window.
                unsafe {
                    let _ = UnregisterHotKey(
                        Some(hwnd(self.hwnd.get())),
                        media_keys::HOTKEY_BASE + i as i32,
                    );
                }
            }
        }
        self.global_keys(false);
        let inst = self.instance.replace(0);
        if inst != 0 {
            // SAFETY: our own window.
            unsafe {
                let _ = DestroyWindow(hwnd(inst));
            }
        }
        self.shell_up.set(false);
    }

    /// The tray icon may have come or gone.
    fn tray_changed(&self) {
        // The way back to a hidden window is gone.
        if self.hidden_to_tray.get() && !self.has_tray() {
            self.deliver(Pending::Command(Command::ShowWindow));
        }
        // What × does and the option for it depend on the tray.
        self.dispatch(vec![AppEvent::SettingsChanged]);
    }

    fn tray_event(&self, event: u32, wp: WPARAM) {
        match event {
            NIN_SELECT | NIN_KEYSELECT | NIN_BALLOONUSERCLICK => {
                self.deliver(Pending::Command(Command::ShowWindow));
            }
            // (The mouse messages come too in version 4; this one has no
            // meaning of its own there.)
            WM_MBUTTONUP => self.deliver(Pending::Command(Command::PlayPause)),
            WM_MOUSEMOVE | NIN_POPUPOPEN => {
                if let Some(t) = self.tray.borrow().as_ref() {
                    t.pointer_over();
                }
            }
            WM_CONTEXTMENU => {
                let mut pt = POINT {
                    x: (wp.0 & 0xFFFF) as i16 as i32,
                    y: ((wp.0 >> 16) & 0xFFFF) as i16 as i32,
                };
                if pt.x == 0 && pt.y == 0 {
                    // SAFETY: out-parameter is a live local.
                    unsafe {
                        let _ = GetCursorPos(&mut pt);
                    }
                }
                let (playing, zh) = self
                    .read_app(|a| (a.state() == PlayState::Playing, a.is_chinese()))
                    .unwrap_or((false, false));
                let owner = hwnd(self.hwnd.get());
                if let Some(c) = shell::tray::show_menu(owner, pt, playing, zh) {
                    self.deliver(Pending::Command(c));
                }
            }
            _ => {}
        }
    }
}

impl Inner {
    /// `WM_APP_TRAY_WHEEL`: the wheel turned over the tray icon (`notches`,
    /// positive = up), or the pointer left it (`left`).
    fn tray_wheel(&self, notches: isize, left: bool) {
        if left {
            if let Some(t) = self.tray.borrow_mut().as_mut() {
                t.set_tip_override(None);
            }
            return;
        }
        // The icon may have moved since the hook saw the event.
        let over = self
            .tray
            .borrow()
            .as_ref()
            .is_some_and(Tray::wheel_still_over);
        if !over {
            if let Some(t) = self.tray.borrow_mut().as_mut() {
                t.set_tip_override(None);
            }
            return;
        }
        if notches == 0 {
            return;
        }
        let cmd = if notches > 0 {
            Command::VolumeUp
        } else {
            Command::VolumeDown
        };
        for _ in 0..notches.abs().min(MAX_WHEEL_NOTCHES) {
            self.deliver(Pending::Command(cmd));
        }
        if let Some(tip) =
            self.read_app(|a| shell::volume_tip(a.volume(), a.muted(), a.is_chinese()))
        {
            if let Some(t) = self.tray.borrow_mut().as_mut() {
                t.set_tip_override(Some(tip));
            }
        }
    }
}

fn run(a: &mut App, p: Pending) {
    match p {
        Pending::Wake(w) => a.handle_wake(w),
        Pending::Timer(t) => a.on_timer(t),
        Pending::Command(c) => a.command(c),
        Pending::Open(paths) => {
            if !paths.is_empty() {
                a.open_paths(&paths);
            }
            a.command(Command::ShowWindow);
        }
        Pending::SaveState => a.save_state(),
        Pending::EndSession => {
            a.save_state();
            a.stop();
        }
    }
}

/// The sink window. See the module docs. Dropping it destroys the window
/// (after [`shutdown_shell`](Sink::shutdown_shell)).
pub struct Sink {
    inner: Rc<Inner>,
}

impl std::fmt::Debug for Sink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sink")
            .field("hwnd", &self.inner.hwnd.get())
            .finish()
    }
}

fn inner_of(h: HWND) -> Option<Rc<Inner>> {
    // SAFETY: GWLP_USERDATA holds a `Weak<Inner>` from `Weak::into_raw` (or
    // 0); it is only reclaimed in WM_NCDESTROY.
    unsafe {
        let p = GetWindowLongPtrW(h, GWLP_USERDATA) as *const Inner;
        if p.is_null() {
            return None;
        }
        let w = std::mem::ManuallyDrop::new(Weak::from_raw(p));
        w.upgrade()
    }
}

fn release_userdata(h: HWND) {
    // SAFETY: reclaims the Weak stored by `store_userdata`, once.
    unsafe {
        let p = SetWindowLongPtrW(h, GWLP_USERDATA, 0) as *const Inner;
        if !p.is_null() {
            drop(Weak::from_raw(p));
        }
    }
}

fn store_userdata(h: HWND, inner: &Rc<Inner>) {
    let raw = Weak::into_raw(Rc::downgrade(inner));
    // SAFETY: stores a pointer we own; reclaimed in WM_NCDESTROY.
    unsafe {
        SetWindowLongPtrW(h, GWLP_USERDATA, raw as isize);
    }
}

extern "system" fn sink_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCDESTROY {
        release_userdata(h);
        // SAFETY: default handling.
        return unsafe { DefWindowProcW(h, msg, wp, lp) };
    }
    let Some(inner) = inner_of(h) else {
        // SAFETY: default handling.
        return unsafe { DefWindowProcW(h, msg, wp, lp) };
    };
    if let Some(w) = Wake::from_message(msg) {
        inner.deliver(Pending::Wake(w));
        return LRESULT(0);
    }
    match msg {
        WM_TIMER => {
            if wp.0 == RETRY_TIMER {
                inner.retry();
            } else if let Some(t) = Timer::from_id(wp.0) {
                inner.deliver(Pending::Timer(t));
            }
            LRESULT(0)
        }
        WM_APP_RETRY => {
            inner.retry();
            LRESULT(0)
        }
        WM_APP_TRAY => {
            inner.tray_event((lp.0 as u32) & 0xFFFF, wp);
            LRESULT(0)
        }
        WM_APP_TRAY_WHEEL => {
            inner.tray_wheel(wp.0 as isize, lp.0 == 1);
            LRESULT(0)
        }
        WM_APP_SMTC => {
            if let Some(c) = Command::from_code(wp.0) {
                inner.deliver(Pending::Command(c));
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            let i = wp.0 as i32 - media_keys::HOTKEY_BASE;
            if inner.hotkeys.get() && (0..media_keys::KEYS.len() as i32).contains(&i) {
                inner.deliver(Pending::Command(media_keys::KEYS[i as usize].1));
            }
            let i = wp.0 as i32 - media_keys::GLOBAL_BASE;
            if inner.global.get() && (0..media_keys::GLOBAL.len() as i32).contains(&i) {
                keep_menus_closed();
                inner.deliver(Pending::Command(media_keys::GLOBAL[i as usize].1));
            }
            LRESULT(0)
        }
        WM_APP_OPEN => {
            let paths = std::mem::take(&mut *inner.open_paths.borrow_mut());
            inner.deliver(Pending::Open(paths));
            LRESULT(0)
        }
        WM_CLOSE => {
            // Something asks every window of the process to close
            // (`taskkill`, an installer's Restart Manager). The default
            // would destroy this window and leave the app running without
            // its tray icon and its wake-ups: exit properly instead.
            inner.deliver(Pending::Command(Command::Exit));
            LRESULT(0)
        }
        WM_QUERYENDSESSION => {
            inner.deliver(Pending::SaveState);
            LRESULT(1)
        }
        WM_ENDSESSION => {
            if wp.0 != 0 {
                inner.deliver(Pending::EndSession);
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE | WM_DISPLAYCHANGE => {
            if let Some(t) = inner.tray.borrow_mut().as_mut() {
                t.refresh_icon();
            }
            // SAFETY: default handling.
            unsafe { DefWindowProcW(h, msg, wp, lp) }
        }
        _ if msg != 0 && msg == inner.taskbar_created.get() => {
            // Explorer restarted: the notification area is new.
            if let Some(t) = inner.tray.borrow_mut().as_mut() {
                t.readd();
            }
            inner.tray_changed();
            LRESULT(0)
        }
        // SAFETY: default handling.
        _ => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

extern "system" fn instance_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCDESTROY {
        release_userdata(h);
        // SAFETY: default handling.
        return unsafe { DefWindowProcW(h, msg, wp, lp) };
    }
    match (msg, inner_of(h)) {
        (WM_COPYDATA, Some(inner)) => {
            // SAFETY: lp is the LPARAM of the WM_COPYDATA being handled.
            match unsafe { shell::instance::paths_from_copydata(lp) } {
                Some(paths) => {
                    inner.open_paths.borrow_mut().extend(paths);
                    // Reply at once so the sender can exit; open a moment
                    // later so files arriving together become one queue.
                    // SAFETY: a timer on our own window.
                    unsafe {
                        SetTimer(Some(h), OPEN_TIMER, OPEN_DELAY_MS, None);
                    }
                    LRESULT(1)
                }
                None => LRESULT(0),
            }
        }
        (WM_TIMER, Some(inner)) if wp.0 == OPEN_TIMER => {
            // SAFETY: our own timer / window.
            unsafe {
                let _ = KillTimer(Some(h), OPEN_TIMER);
                let _ = PostMessageW(
                    Some(hwnd(inner.hwnd.get())),
                    WM_APP_OPEN,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
            LRESULT(0)
        }
        // SAFETY: default handling.
        _ => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

fn register_class(
    name: PCWSTR,
    proc_: windows::Win32::UI::WindowsAndMessaging::WNDPROC,
) -> windows::core::Result<()> {
    // SAFETY: registers a class with a static name and procedure; a second
    // registration fails harmlessly (class exists).
    unsafe {
        let inst = GetModuleHandleW(PCWSTR::null())?;
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: proc_,
            hInstance: inst.into(),
            lpszClassName: name,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            let e = windows::core::Error::from_thread();
            // ERROR_CLASS_ALREADY_EXISTS (1410): registered by an earlier sink.
            if e.code() != windows::Win32::Foundation::ERROR_CLASS_ALREADY_EXISTS.to_hresult() {
                return Err(e);
            }
        }
    }
    Ok(())
}

impl Sink {
    /// Creates the hidden sink window (UI thread).
    pub fn new() -> windows::core::Result<Sink> {
        register_class(SINK_CLASS, Some(sink_proc))?;
        // SAFETY: creates a never-shown top-level popup (it must be
        // top-level to receive TaskbarCreated and session-end broadcasts).
        let h = unsafe {
            let inst = GetModuleHandleW(PCWSTR::null())?;
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                SINK_CLASS,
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
            )?
        };
        let inner = Rc::new(Inner {
            hwnd: Cell::new(h.0 as isize),
            instance: Cell::new(0),
            main: Cell::new(0),
            waker: Arc::new(PostWaker {
                hwnd: AtomicIsize::new(h.0 as isize),
            }),
            app: RefCell::new(Weak::new()),
            subscribers: RefCell::new(Vec::new()),
            dispatching: Cell::new(false),
            backlog: RefCell::new(Vec::new()),
            pending: RefCell::new(Vec::new()),
            tray: RefCell::new(None),
            smtc: RefCell::new(None),
            hotkeys: Cell::new(false),
            global: Cell::new(false),
            taskbar_created: Cell::new(0),
            open_paths: RefCell::new(Vec::new()),
            shell_up: Cell::new(false),
            hidden_to_tray: Cell::new(false),
            ui_hidden: RefCell::new(None),
        });
        store_userdata(h, &inner);
        // SAFETY: plain calls.
        unsafe {
            let tc = RegisterWindowMessageW(w!("TaskbarCreated"));
            if tc != 0 {
                let _ = ChangeWindowMessageFilterEx(h, tc, MSGFLT_ALLOW, None);
            }
            inner.taskbar_created.set(tc);
        }
        Ok(Sink { inner })
    }

    /// The [`Host`] to build the [`App`] with.
    pub fn host(&self) -> Rc<dyn Host> {
        Rc::clone(&self.inner) as Rc<dyn Host>
    }

    /// The sink window.
    pub fn hwnd(&self) -> HWND {
        hwnd(self.inner.hwnd.get())
    }

    /// Connects the App (kept as a weak reference).
    pub fn attach(&self, app: &Rc<RefCell<App>>) {
        *self.inner.app.borrow_mut() = Rc::downgrade(app);
    }

    /// Calls `f` with every batch of [`AppEvent`]s, on the UI thread, with
    /// no borrow of the App held. After a batch holding
    /// [`AppEvent::Quit`] the sink removes the tray / SMTC and posts
    /// `WM_QUIT` (destroy the windows in `f`).
    pub fn subscribe(&self, f: impl FnMut(&[AppEvent]) + 'static) {
        self.inner.subscribers.borrow_mut().push(Box::new(f));
    }

    /// Once the main window exists: the instance window (files from a
    /// second launch), the tray icon (`tray`), SMTC for `main` (falling back
    /// to media-key hotkeys), and the current track pushed to both.
    pub fn init_shell(&self, main: HWND, tray: bool) {
        let expected = self.inner.tray_icon();
        if self.inner.shell_up.replace(true) {
            return;
        }
        self.inner.main.set(main.0 as isize);
        let sink = self.hwnd();
        // Instance window.
        if register_class(shell::instance::CLASS, Some(instance_proc)).is_ok() {
            // SAFETY: a message-only window of our own class.
            let inst = unsafe {
                let m = GetModuleHandleW(PCWSTR::null()).ok();
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    shell::instance::CLASS,
                    w!("WinPlayer"),
                    Default::default(),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    m.map(Into::into),
                    None,
                )
            };
            if let Ok(i) = inst {
                store_userdata(i, &self.inner);
                // SAFETY: plain call.
                unsafe {
                    let _ = ChangeWindowMessageFilterEx(i, WM_COPYDATA, MSGFLT_ALLOW, None);
                }
                self.inner.instance.set(i.0 as isize);
            }
        }
        if tray {
            *self.inner.tray.borrow_mut() = Some(Tray::new(sink));
        }
        let target = if main.is_invalid() { sink } else { main };
        match Smtc::new(target, sink) {
            Ok(s) => *self.inner.smtc.borrow_mut() = Some(s),
            Err(_) => {
                for (i, (vk, _)) in media_keys::KEYS.iter().enumerate() {
                    // SAFETY: hotkeys on our window (one may be taken).
                    unsafe {
                        let _ = RegisterHotKey(
                            Some(sink),
                            media_keys::HOTKEY_BASE + i as i32,
                            MOD_NOREPEAT,
                            u32::from(*vk),
                        );
                    }
                }
                self.inner.hotkeys.set(true);
            }
        }
        self.inner.with_app(|a| {
            a.refresh_shell();
            a.start_global_keys();
        });
        if self.inner.has_tray() != expected {
            // The window was made for the other case.
            self.inner.tray_changed();
        }
    }

    /// Tells the sink how to find out that no window of the app is on
    /// screen (hidden in the tray or minimised): only then are tray
    /// notifications shown. `f` is called from inside App calls, so it must
    /// not borrow the App. Without a probe nothing is ever notified.
    pub fn set_ui_hidden_probe(&self, f: impl Fn() -> bool + 'static) {
        *self.inner.ui_hidden.borrow_mut() = Some(Box::new(f));
    }

    /// The UI has just hidden its windows in the tray. If the icon cannot
    /// be put back after Explorer restarted, [`AppEvent::ShowWindow`] brings
    /// them back.
    pub fn note_hidden_to_tray(&self) {
        self.inner.hidden_to_tray.set(true);
    }

    /// SMTC is active (else media-key hotkeys are used).
    pub fn smtc_active(&self) -> bool {
        self.inner.smtc.borrow().is_some()
    }

    /// Removes the tray icon, releases SMTC and hotkeys, destroys the
    /// instance window. Idempotent (also done on Quit and drop).
    pub fn shutdown_shell(&self) {
        self.inner.shutdown_shell();
    }

    /// Call first from the main window's procedure: handles `WM_APPCOMMAND`
    /// media keys (returns the result) and re-renders the window icons on
    /// `WM_DPICHANGED` (returns `None`: the window still handles it).
    pub fn handle_main_message(
        &self,
        h: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> Option<LRESULT> {
        match msg {
            WM_APPCOMMAND => {
                let c = media_keys::from_appcommand(lp.0)?;
                self.inner.deliver(Pending::Command(c));
                Some(LRESULT(1))
            }
            WM_DPICHANGED => {
                shell::icon::apply_window_icons(h, (wp.0 & 0xFFFF) as u32);
                None
            }
            _ => None,
        }
    }

    /// Runs a [`Command`] on the App (or soon, if it is borrowed).
    pub fn command(&self, c: Command) {
        self.inner.deliver(Pending::Command(c));
    }

    /// Runs `f` on the App now and dispatches the events it caused; `None`
    /// if the App is borrowed or gone.
    pub fn with_app<R>(&self, f: impl FnOnce(&mut App) -> R) -> Option<R> {
        self.inner.with_app(f)
    }

    // ---- dialogs (borrow only around the modal part) -------------------

    fn zh(&self) -> bool {
        self.inner.read_app(App::is_chinese).unwrap_or(false)
    }

    /// "Open…": plays the chosen files.
    pub fn open_files_dialog(&self, owner: HWND) {
        let start = self
            .inner
            .read_app(|a| a.dialog_dir(super::DialogKind::Audio))
            .flatten();
        if let Some(files) = dialogs::open_audio_files(owner, start.as_deref(), self.zh()) {
            self.inner.with_app(|a| {
                a.remember_dialog_path(super::DialogKind::Audio, &files[0]);
                a.open_paths(&files);
            });
        }
    }

    /// Settings → Music folders → Add folder….
    pub fn add_music_folder_dialog(&self, owner: HWND) {
        let start = self
            .inner
            .read_app(|a| a.dialog_dir(super::DialogKind::Folder))
            .flatten();
        if let Some(dir) = dialogs::pick_folder(owner, start.as_deref(), self.zh()) {
            self.inner.with_app(|a| {
                a.remember_dialog_path(super::DialogKind::Folder, &dir);
                a.add_music_folder(&dir);
            });
        }
    }

    /// Import playlists…: a new playlist from each `.m3u` / `.m3u8`.
    pub fn import_playlist_dialog(&self, owner: HWND) {
        let zh = self.zh();
        let start = self
            .inner
            .read_app(|a| a.dialog_dir(super::DialogKind::Playlist))
            .flatten();
        let Some(files) = dialogs::open_playlist_files(owner, start.as_deref(), zh) else {
            return;
        };
        let problem = self.inner.with_app(|a| a.import_playlists(&files));
        if let Some(text) = problem.flatten() {
            dialogs::warn(owner, &text);
        }
    }

    /// Export playlist…: saves a playlist as `.m3u8`.
    pub fn export_playlist_dialog(&self, owner: HWND, id: super::PlaylistId) {
        let zh = self.zh();
        let Some((name, start)) = self
            .inner
            .read_app(|a| {
                a.playlist(id).map(|l| {
                    (
                        l.list.name.clone(),
                        a.dialog_dir(super::DialogKind::Playlist),
                    )
                })
            })
            .flatten()
        else {
            return;
        };
        let Some(file) = dialogs::save_playlist_file(owner, start.as_deref(), &name, zh) else {
            return;
        };
        if let Some(Err(e)) = self.inner.with_app(|a| a.export_playlist(id, &file)) {
            let head = if zh {
                "无法保存歌单：\n"
            } else {
                "Could not save the playlist:\n"
            };
            dialogs::warn(owner, &format!("{head}{e}"));
        }
    }

    /// Deletes a playlist, asking first when it is not empty.
    pub fn delete_playlist_confirmed(&self, owner: HWND, id: super::PlaylistId) {
        let zh = self.zh();
        let Some((name, len)) = self
            .inner
            .read_app(|a| a.playlist(id).map(|l| (l.list.name.clone(), l.list.len())))
            .flatten()
        else {
            return;
        };
        if len > 0 {
            let q = if zh {
                format!("删除歌单“{name}”吗？")
            } else {
                format!("Delete the playlist \u{201c}{name}\u{201d}?")
            };
            if !dialogs::confirm(owner, &q) {
                return;
            }
        }
        self.inner.with_app(|a| a.delete_playlist(id));
    }

    /// Clears the play history after asking.
    pub fn clear_history_confirmed(&self, owner: HWND) {
        let zh = self.zh();
        let q = if zh {
            "清空播放历史吗？"
        } else {
            "Clear the play history?"
        };
        if dialogs::confirm(owner, q) {
            self.inner.with_app(App::clear_history);
        }
    }

    /// After a language change: the notice that it applies after a restart.
    pub fn language_notice(&self, owner: HWND) {
        dialogs::inform(
            owner,
            "WinPlayer",
            if self.zh() {
                "新语言将在重新启动 WinPlayer 后生效。\nThe new language takes effect after WinPlayer restarts."
            } else {
                "The new language takes effect after WinPlayer restarts.\n新语言将在重新启动 WinPlayer 后生效。"
            },
        );
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        self.inner.shutdown_shell();
        self.inner.ui_hidden.borrow_mut().take();
        self.inner.waker.hwnd.store(0, Ordering::SeqCst);
        let h = self.inner.hwnd.replace(0);
        if h != 0 {
            // SAFETY: our own window.
            unsafe {
                let _ = DestroyWindow(hwnd(h));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    //! The sink on a real (hidden) window: run under Wine or on Windows.

    use super::*;
    use crate::app::testutil::{write_wav, TempDir};
    use crate::app::{AppConfig, WM_APP_ENGINE, WM_APP_EVENTS};
    use std::time::{Duration, Instant};
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, PeekMessageW, SendMessageW, MSG, PM_REMOVE, WM_QUIT,
    };
    use wp_audio::engine::EngineOptions;

    struct Fx {
        sink: Sink,
        app: Rc<RefCell<App>>,
        /// Every batch the subscriber got.
        batches: Rc<RefCell<Vec<Vec<AppEvent>>>>,
        /// The App could be borrowed each time the subscriber ran.
        free: Rc<Cell<bool>>,
        quits: Rc<Cell<u32>>,
    }

    fn fixture(data: &str, music: Option<&str>) -> Fx {
        let sink = Sink::new().expect("sink window");
        let mut cfg = AppConfig::new(data, EngineOptions::offline(8000));
        cfg.default_music_folder = music.map(str::to_owned);
        let app = Rc::new(RefCell::new(App::new(cfg, sink.host())));
        sink.attach(&app);
        let batches = Rc::new(RefCell::new(Vec::new()));
        let free = Rc::new(Cell::new(true));
        {
            let (b, f, a) = (Rc::clone(&batches), Rc::clone(&free), Rc::downgrade(&app));
            sink.subscribe(move |ev| {
                if let Some(app) = a.upgrade() {
                    if app.try_borrow_mut().is_err() {
                        f.set(false);
                    }
                }
                b.borrow_mut().push(ev.to_vec());
            });
        }
        Fx {
            sink,
            app,
            batches,
            free,
            quits: Rc::new(Cell::new(0)),
        }
    }

    impl Fx {
        /// The message loop, until `done` (panics after 15 s).
        fn pump_until(&self, what: &str, mut done: impl FnMut(&Fx) -> bool) {
            let end = Instant::now() + Duration::from_secs(15);
            loop {
                let mut msg = MSG::default();
                // SAFETY: a plain message loop on this thread's queue.
                unsafe {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        if msg.message == WM_QUIT {
                            self.quits.set(self.quits.get() + 1);
                            continue;
                        }
                        DispatchMessageW(&msg);
                    }
                }
                if done(self) {
                    return;
                }
                assert!(
                    Instant::now() < end,
                    "timed out waiting for {what}: {:?}",
                    self.batches.borrow()
                );
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        fn pump_for(&self, ms: u64) {
            let end = Instant::now() + Duration::from_millis(ms);
            self.pump_until("time", |_| Instant::now() >= end);
        }

        fn events(&self) -> Vec<AppEvent> {
            self.batches.borrow().iter().flatten().cloned().collect()
        }

        fn saw(&self, e: &AppEvent) -> bool {
            self.batches.borrow().iter().flatten().any(|x| x == e)
        }

        /// Renders offline audio (the engine posts its events to the sink).
        fn render(&self, seconds: f64) {
            let app = self.app.borrow();
            let Some(e) = app.engine.as_ref() else {
                return;
            };
            let mut buf = vec![0f32; 2 * 512];
            for _ in 0..(seconds * 8000.0 / 512.0).ceil() as usize {
                e.render_offline(&mut buf);
            }
            e.render_offline(&mut []);
        }

        fn post(&self, msg: u32, wp: usize) {
            // SAFETY: posting to our own window.
            unsafe {
                PostMessageW(Some(self.sink.hwnd()), msg, WPARAM(wp), LPARAM(0)).unwrap();
            }
        }

        fn post_lp(&self, msg: u32, wp: usize, lp: isize) {
            // SAFETY: posting to our own window.
            unsafe {
                PostMessageW(Some(self.sink.hwnd()), msg, WPARAM(wp), LPARAM(lp)).unwrap();
            }
        }

        fn send(&self, msg: u32, wp: usize) -> isize {
            // SAFETY: sending to our own window on its own thread.
            unsafe { SendMessageW(self.sink.hwnd(), msg, Some(WPARAM(wp)), Some(LPARAM(0))).0 }
        }
    }

    fn songs(tmp: &TempDir) -> String {
        let m = tmp.path("Music");
        for f in ["Alpha/01 Dawn.wav", "Alpha/02 Noon.wav", "Beta/01 Dusk.wav"] {
            write_wav(&wp_core::paths::join(&m, f), 0.4, 8000);
        }
        m
    }

    /// Worker threads reach the App only through window messages, and the
    /// UI hears about it afterwards, with the App free to be used.
    #[test]
    fn workers_wake_the_app_through_the_window() {
        let tmp = TempDir::new("sink_wakes");
        let m = songs(&tmp);
        let f = fixture(&tmp.path("data"), Some(&m));
        f.sink.with_app(|a| a.start(&[])).unwrap();
        f.pump_until("scan", |f| {
            let a = f.app.borrow();
            a.library().tracks().len() == 3 && !a.scan_status().scanning
        });
        assert!(f.saw(&AppEvent::LibraryChanged));
        assert!(f.saw(&AppEvent::NavChanged));
        // Play: the engine's events arrive as WM_APP_ENGINE.
        let first = wp_core::paths::join(&m, "Alpha/01 Dawn.wav");
        f.sink
            .with_app(|a| a.open_paths(std::slice::from_ref(&first)))
            .unwrap();
        assert!(f.saw(&AppEvent::TrackChanged));
        f.render(0.1);
        f.pump_until("history", |f| f.app.borrow().history().list().len() == 1);
        assert!(f.saw(&AppEvent::PlaylistContent(crate::app::ListRef::History)));
        // Lyrics and tags came in the same way (no lyrics: loading ends).
        f.pump_until("lyrics", |f| !f.app.borrow().lyrics_loading());
        assert!(f.free.get(), "a subscriber ran while the App was borrowed");
        // Nothing is left behind: an idle app gets no messages at all.
        f.pump_for(100);
        let before = f.batches.borrow().len();
        f.pump_for(150);
        assert_eq!(f.batches.borrow().len(), before, "{:?}", f.events());
        // A stray wake with nothing behind it is harmless.
        f.post(WM_APP_ENGINE, 0);
        f.post(WM_APP_EVENTS, 0);
        f.pump_for(30);
        assert_eq!(f.app.borrow().history().list().len(), 1);
    }

    /// The position timer is a real window timer: it ticks while playing
    /// and visible, and stops when hidden.
    #[test]
    fn the_position_timer_ticks_only_while_visible() {
        let tmp = TempDir::new("sink_timer");
        let m = songs(&tmp);
        let f = fixture(&tmp.path("data"), None);
        f.sink.with_app(|a| a.start(&[])).unwrap();
        f.sink
            .with_app(|a| a.open_paths(&[wp_core::paths::join(&m, "Beta/01 Dusk.wav")]))
            .unwrap();
        let ticks = |f: &Fx| {
            f.events()
                .iter()
                .filter(|e| matches!(e, AppEvent::Position { .. }))
                .count()
        };
        f.pump_for(50);
        let hidden = ticks(&f);
        f.pump_for(2 * u64::from(crate::app::POSITION_TICK_MS) + 100);
        assert_eq!(ticks(&f), hidden, "no ticks while the window is hidden");
        f.sink.with_app(|a| a.set_ui_visible(true)).unwrap();
        let shown = ticks(&f);
        f.pump_until("two ticks", |f| ticks(f) >= shown + 2);
        f.sink.with_app(|a| a.set_ui_visible(false)).unwrap();
        f.pump_for(30);
        let after = ticks(&f);
        f.pump_for(2 * u64::from(crate::app::POSITION_TICK_MS) + 100);
        assert_eq!(ticks(&f), after, "the timer was stopped");
    }

    /// Events caused by a subscriber (it changes something while handling
    /// a batch) are delivered after the batch, never inside it.
    #[test]
    fn events_are_never_delivered_reentrantly() {
        let tmp = TempDir::new("sink_reentrant");
        let f = fixture(&tmp.path("data"), None);
        let depth = Rc::new(Cell::new(0u32));
        let max_depth = Rc::new(Cell::new(0u32));
        let order = Rc::new(RefCell::new(Vec::<String>::new()));
        {
            let (d, m, o) = (Rc::clone(&depth), Rc::clone(&max_depth), Rc::clone(&order));
            let inner = Rc::downgrade(&f.sink.inner);
            f.sink.subscribe(move |ev| {
                d.set(d.get() + 1);
                m.set(m.get().max(d.get()));
                o.borrow_mut().push(format!("begin {ev:?}"));
                if ev.contains(&AppEvent::VolumeChanged) && !o.borrow().iter().any(|l| l == "react")
                {
                    o.borrow_mut().push("react".into());
                    // Like a click handler that reacts by changing a mode.
                    if let Some(i) = inner.upgrade() {
                        i.with_app(|a| a.set_muted(false)).unwrap();
                        i.with_app(|a| a.set_shuffle(true)).unwrap();
                    }
                }
                o.borrow_mut().push(format!("end {ev:?}"));
                d.set(d.get() - 1);
            });
        }
        f.sink.with_app(|a| a.set_volume(0.5)).unwrap();
        assert_eq!(max_depth.get(), 1, "{:?}", order.borrow());
        let order = order.borrow();
        assert!(order.len() >= 4, "{order:?}");
        // begin/end pairs never interleave.
        let order: Vec<&String> = order.iter().filter(|l| *l != "react").collect();
        for pair in order.chunks(2) {
            assert!(
                pair[0].starts_with("begin") && pair[1].starts_with("end"),
                "{order:?}"
            );
        }
        assert!(
            order.iter().any(|l| l.contains("ModesChanged")),
            "{order:?}"
        );
        assert!(f.app.borrow().modes().shuffle);
        assert!(f.free.get());
        // The first subscriber saw the same batches, in the same order.
        let seen: Vec<bool> = f
            .batches
            .borrow()
            .iter()
            .map(|b| b.contains(&AppEvent::VolumeChanged))
            .collect();
        assert_eq!(
            seen.iter().filter(|v| **v).count(),
            2,
            "{:?}",
            f.batches.borrow()
        );
        assert!(seen[0]);
    }

    /// A message that arrives while the App is in use is handled a moment
    /// later, once, instead of being dropped or panicking.
    #[test]
    fn a_message_while_the_app_is_busy_is_retried() {
        let tmp = TempDir::new("sink_busy");
        let f = fixture(&tmp.path("data"), None);
        let v0 = f.app.borrow().volume();
        {
            let _busy = f.app.borrow_mut();
            f.sink.command(Command::VolumeDown);
            f.post(WM_APP_SMTC, Command::Mute.code());
            assert!(f.sink.with_app(|a| a.volume()).is_none());
            // Still busy when the retry timer fires: it keeps waiting.
            f.pump_for(60);
            assert!(f.batches.borrow().is_empty());
        }
        f.pump_until("retry", |f| f.saw(&AppEvent::VolumeChanged));
        f.pump_for(60);
        let a = f.app.borrow();
        assert!(
            (a.volume() - (v0 - crate::app::VOLUME_STEP)).abs() < 1e-6,
            "applied once"
        );
        assert!(a.muted());
        assert!(f.free.get());
    }

    /// Media keys, the media flyout and Windows shutting down.
    #[test]
    fn shell_messages_become_commands_and_saves() {
        let tmp = TempDir::new("sink_shell");
        let m = songs(&tmp);
        let data = tmp.path("data");
        let f = fixture(&data, None);
        f.sink.with_app(|a| a.start(&[])).unwrap();
        f.sink
            .with_app(|a| {
                a.open_paths(&[
                    wp_core::paths::join(&m, "Alpha/01 Dawn.wav"),
                    wp_core::paths::join(&m, "Alpha/02 Noon.wav"),
                ])
            })
            .unwrap();
        let title = |f: &Fx| {
            let a = f.app.borrow();
            a.now_playing()
                .map(|t| crate::app::track_title(t).to_owned())
        };
        // A media-flyout button (posted from a system thread).
        f.post(WM_APP_SMTC, Command::Next.code());
        f.pump_until("next", |f| title(f).as_deref() == Some("02 Noon"));
        f.post(WM_APP_SMTC, 9_999); // not a command
                                    // A media key that reached the main window.
        let appcommand = |cmd: isize| LPARAM(cmd << 16);
        let r = f
            .sink
            .handle_main_message(f.sink.hwnd(), WM_APPCOMMAND, WPARAM(0), appcommand(12));
        assert_eq!(r, Some(LRESULT(1)));
        assert_eq!(title(&f).as_deref(), Some("01 Dawn"));
        // Volume keys and other messages are left to the system.
        assert!(f
            .sink
            .handle_main_message(f.sink.hwnd(), WM_APPCOMMAND, WPARAM(0), appcommand(10))
            .is_none());
        assert!(f
            .sink
            .handle_main_message(f.sink.hwnd(), WM_TIMER, WPARAM(1), LPARAM(0))
            .is_none());
        // Hotkey messages are ignored unless the hotkey fallback is on.
        f.post(WM_HOTKEY, media_keys::HOTKEY_BASE as usize + 1);
        f.pump_for(30);
        assert_eq!(title(&f).as_deref(), Some("01 Dawn"));

        // Alt+J / K / L: only while switched on, and given back after.
        let next = media_keys::GLOBAL_BASE as usize + 2;
        f.post(WM_HOTKEY, next);
        f.pump_for(30);
        assert_eq!(title(&f).as_deref(), Some("01 Dawn"));
        // Another program's key, for as long as it is wanted.
        // SAFETY: hotkeys of this thread.
        let take = |id: i32, mods| unsafe { RegisterHotKey(None, id, mods, u32::from(b'L')) };
        let give = |id: i32| {
            // SAFETY: as above.
            let _ = unsafe { UnregisterHotKey(None, id) };
        };
        let set = |on| {
            let mut a = f.app.borrow_mut();
            a.set_global_keys(on);
            a.global_keys()
        };
        assert_eq!(set(true), GlobalKeys::Alt);
        assert!(take(1, MOD_ALT).is_err());
        f.post(WM_HOTKEY, next);
        f.pump_until("next by key", |f| title(f).as_deref() == Some("02 Noon"));
        f.post(WM_HOTKEY, media_keys::GLOBAL_BASE as usize);
        f.pump_until("back by key", |f| title(f).as_deref() == Some("01 Dawn"));
        assert_eq!(set(false), GlobalKeys::Off);
        // Taken: with Ctrl; those taken too: none, and none is kept.
        assert!(take(1, MOD_ALT).is_ok());
        assert_eq!(set(true), GlobalKeys::CtrlAlt);
        assert!(take(2, MOD_CONTROL | MOD_ALT).is_err());
        assert_eq!(set(false), GlobalKeys::Off);
        assert!(take(2, MOD_CONTROL | MOD_ALT).is_ok());
        assert_eq!(set(true), GlobalKeys::Taken);
        f.post(WM_HOTKEY, next);
        f.pump_for(30);
        assert_eq!(title(&f).as_deref(), Some("01 Dawn"));
        give(1);
        give(2);
        assert_eq!(set(true), GlobalKeys::Alt);
        assert_eq!(set(false), GlobalKeys::Off);

        // Windows asks to end the session: everything is saved and the
        // answer is "go ahead"; the app keeps running if it is cancelled.
        let ini = wp_core::paths::join(&data, "settings.ini");
        let queue = wp_core::paths::join(&data, crate::app::QUEUE_FILE_NAME);
        assert!(!wp_core::paths::exists(&queue));
        assert_eq!(f.send(WM_QUERYENDSESSION, 0), 1);
        assert!(wp_core::paths::is_file(&queue));
        let text = String::from_utf8(std::fs::read(&ini).unwrap()).unwrap();
        assert!(text.contains("session.index=0"), "{text}");
        assert_eq!(f.send(WM_ENDSESSION, 0), 0); // cancelled
        assert_eq!(f.app.borrow().state(), PlayState::Playing);
        f.sink.with_app(|a| a.next()).unwrap();
        // The session really ends: saved again, playback stopped.
        assert_eq!(f.send(WM_ENDSESSION, 1), 0);
        assert_eq!(f.app.borrow().state(), PlayState::Stopped);
        let text = String::from_utf8(std::fs::read(&ini).unwrap()).unwrap();
        assert!(text.contains("session.index=1"), "{text}");
        assert!(!f.app.borrow().is_quitting());
    }

    /// The tray's part that needs no pointer: a click on a notification
    /// shows the window, the notification timer is a real one-shot window
    /// timer, and wheel messages count only while the pointer is over the
    /// icon.
    #[test]
    fn tray_notifications_and_wheel_messages() {
        let _one = shell::wheel::TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = TempDir::new("sink_tray");
        let m = songs(&tmp);
        let f = fixture(&tmp.path("data"), None);
        let hidden = Rc::new(Cell::new(true));
        {
            let h = Rc::clone(&hidden);
            f.sink.set_ui_hidden_probe(move || h.get());
        }
        // No tray icon yet: nothing can be notified, so nothing is armed.
        assert!(!f.sink.host().ui_hidden());
        // (Whether there will be one is known: from the notification area.)
        let expected = f.sink.host().tray_icon();
        f.sink.with_app(|a| a.start(&[])).unwrap();
        f.sink.init_shell(HWND::default(), true);
        let has_tray = f.sink.inner.has_tray();
        assert_eq!(expected, has_tray);
        assert_eq!(f.sink.host().tray_icon(), has_tray);
        let to = if has_tray {
            Background::Tray
        } else {
            Background::Minimise
        };
        assert_eq!(f.sink.host().background(), Some(to));
        assert_eq!(f.sink.host().ui_hidden(), has_tray);
        f.app.borrow_mut().set_notify_on_track_change(true);
        f.sink
            .with_app(|a| a.open_paths(&[wp_core::paths::join(&m, "Alpha/01 Dawn.wav")]))
            .unwrap();
        f.render(0.05);
        f.pump_until("the track", |f| f.app.borrow().history().list().len() == 1);
        assert_eq!(f.app.borrow().track_notice, has_tray);
        // The one-shot fires through the window and stops itself (with a
        // notification area this shows the notification).
        f.pump_until("the notice timer", |f| !f.app.borrow().track_notice);
        f.pump_for(1200);
        assert!(!f.app.borrow().track_notice);
        // A window is on screen again: the next start arms nothing.
        hidden.set(false);
        f.sink.with_app(|a| a.stop()).unwrap();
        f.sink.with_app(|a| a.play_pause()).unwrap();
        f.render(0.05);
        f.pump_for(50);
        assert!(!f.app.borrow().track_notice);

        // A click on the notification shows the window.
        assert!(!f.saw(&AppEvent::ShowWindow));
        f.post_lp(WM_APP_TRAY, 0, NIN_BALLOONUSERCLICK as isize);
        f.pump_until("show", |f| f.saw(&AppEvent::ShowWindow));
        // A middle click plays and pauses.
        let before = f.app.borrow().state();
        f.post_lp(WM_APP_TRAY, 0, WM_MBUTTONUP as isize);
        f.pump_until("play / pause", |f| f.app.borrow().state() != before);
        f.post_lp(WM_APP_TRAY, 0, WM_MBUTTONUP as isize);
        f.pump_until("and back", |f| f.app.borrow().state() == before);
        // Pointer moves over the icon are harmless without an icon
        // rectangle under the pointer; so is "the pointer left".
        f.post_lp(WM_APP_TRAY, 0, WM_MOUSEMOVE as isize);
        f.post_lp(WM_APP_TRAY, 0, NIN_POPUPOPEN as isize);
        f.post_lp(WM_APP_TRAY_WHEEL, 0, 1);
        // Wheel notches count only while the pointer is over the icon
        // (the hook is the only sender; a stray message changes nothing).
        let v0 = f.app.borrow().volume();
        f.post_lp(WM_APP_TRAY_WHEEL, 3, 0);
        f.post_lp(WM_APP_TRAY_WHEEL, (-2isize) as usize, 0);
        f.pump_for(60);
        if !shell::wheel::is_installed() {
            assert_eq!(f.app.borrow().volume(), v0);
        }
        // Explorer restarted while the window was in the tray: it stays
        // there if the icon could be put back, else it returns.
        f.batches.borrow_mut().clear();
        f.sink.note_hidden_to_tray();
        f.post_lp(f.sink.inner.taskbar_created.get(), 0, 0);
        f.pump_until("the new tray", |f| f.saw(&AppEvent::SettingsChanged));
        assert_eq!(f.saw(&AppEvent::ShowWindow), !has_tray);
        // Removing the tray removes the hook, whatever happened. Without
        // the icon the window comes back.
        f.sink.shutdown_shell();
        f.sink.note_hidden_to_tray();
        f.post_lp(f.sink.inner.taskbar_created.get(), 0, 0);
        f.pump_until("the window", |f| f.saw(&AppEvent::ShowWindow));
        assert!(!shell::wheel::is_installed());
        assert!(!f.sink.host().ui_hidden());
    }

    /// `taskkill` and installers send `WM_CLOSE` to every window of the
    /// process, this hidden one included: the app exits (saving first)
    /// instead of losing the window its tray icon and workers talk to.
    #[test]
    fn wm_close_on_the_sink_exits_the_app() {
        let tmp = TempDir::new("sink_close");
        let f = fixture(&tmp.path("data"), None);
        f.sink.with_app(|a| a.start(&[])).unwrap();
        assert_eq!(f.send(WM_CLOSE, 0), 0);
        // SAFETY: plain query.
        assert!(unsafe {
            windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(f.sink.hwnd())).as_bool()
        });
        f.pump_until("WM_QUIT", |f| f.quits.get() > 0);
        assert!(f.app.borrow().is_quitting());
        assert!(f.saw(&AppEvent::Quit));
    }

    #[test]
    fn quit_reaches_the_subscribers_once_and_ends_the_loop() {
        let tmp = TempDir::new("sink_quit");
        let m = songs(&tmp);
        let f = fixture(&tmp.path("data"), Some(&m));
        f.sink.with_app(|a| a.start(&[])).unwrap(); // a scan is running
        f.sink.command(Command::Exit);
        f.sink.command(Command::Exit);
        f.post(WM_APP_SMTC, Command::Exit.code());
        f.post(WM_CLOSE, 0);
        f.pump_until("WM_QUIT", |f| f.quits.get() > 0);
        f.pump_for(80);
        assert_eq!(f.quits.get(), 1);
        let ev = f.events();
        assert_eq!(ev.iter().filter(|e| **e == AppEvent::Quit).count(), 1);
        assert_eq!(ev.last(), Some(&AppEvent::Quit), "nothing after the quit");
        assert!(f.app.borrow().is_quitting());
        assert!(f.free.get());
        // Late messages and calls after the quit do nothing.
        f.post(WM_APP_SMTC, Command::PlayPause.code());
        f.post(WM_TIMER, Timer::SavePlaylists.id());
        f.post(WM_APP_ENGINE, 0);
        f.sink.shutdown_shell();
        f.pump_for(50);
        assert_eq!(f.events().len(), ev.len());
        // Dropping the sink first, then the App, is fine (and the other
        // way round): wakes to a destroyed window go nowhere.
        let Fx { sink, app, .. } = f;
        drop(sink);
        drop(app);
        let f = fixture(&tmp.path("data2"), Some(&m));
        f.sink.with_app(|a| a.start(&[])).unwrap();
        let Fx { sink, app, .. } = f;
        drop(app);
        assert!(sink.with_app(|a| a.volume()).is_none());
        sink.command(Command::PlayPause);
        drop(sink);
    }
}
