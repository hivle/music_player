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
//!
//! Timers on the sink: [`Timer::Position`] (0x5701), [`Timer::SavePlaylists`]
//! (0x5702) and a retry timer (0x5703). Hotkeys `0x5750..0x5753` (media
//! keys, only when SMTC is unavailable).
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
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos,
    GetWindowLongPtrW, KillTimer, PostMessageW, PostQuitMessage, RegisterClassExW,
    RegisterWindowMessageW, SetTimer, SetWindowLongPtrW, GWLP_USERDATA, HWND_MESSAGE, MSGFLT_ALLOW,
    WINDOW_EX_STYLE, WM_APPCOMMAND, WM_CONTEXTMENU, WM_COPYDATA, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_ENDSESSION, WM_HOTKEY, WM_NCDESTROY, WM_QUERYENDSESSION, WM_SETTINGCHANGE, WM_TIMER,
    WM_USER, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
};

use wp_audio::engine::PlayState;
use wp_core::track::TrackInfo;

use super::{
    App, AppEvent, Command, Host, Timer, Wake, Waker, WM_APP_OPEN, WM_APP_RETRY, WM_APP_SMTC,
    WM_APP_TRAY,
};
use crate::shell::{self, dialogs, media_keys, smtc::Smtc, tray::Tray};

const SINK_CLASS: PCWSTR = w!("WinPlayer.AppSink");
const RETRY_TIMER: usize = 0x5703;
const OPEN_TIMER: usize = 1; // on the instance window
const OPEN_DELAY_MS: u32 = 200; // merges the one-file-per-process launches of a multi-select
const NIN_SELECT: u32 = WM_USER;
const NIN_KEYSELECT: u32 = WM_USER + 1;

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
    taskbar_created: Cell<u32>,
    open_paths: RefCell<Vec<String>>,
    shell_up: Cell<bool>,
}

fn hwnd(h: isize) -> HWND {
    HWND(h as *mut _)
}

impl Host for Inner {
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

    fn has_tray(&self) -> bool {
        self.tray.borrow().as_ref().is_some_and(Tray::is_added)
    }
}

impl Inner {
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
        let inst = self.instance.replace(0);
        if inst != 0 {
            // SAFETY: our own window.
            unsafe {
                let _ = DestroyWindow(hwnd(inst));
            }
        }
        self.shell_up.set(false);
    }

    fn tray_event(&self, event: u32, wp: WPARAM) {
        match event {
            NIN_SELECT | NIN_KEYSELECT => self.deliver(Pending::Command(Command::ShowWindow)),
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
            LRESULT(0)
        }
        WM_APP_OPEN => {
            let paths = std::mem::take(&mut *inner.open_paths.borrow_mut());
            inner.deliver(Pending::Open(paths));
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
            taskbar_created: Cell::new(0),
            open_paths: RefCell::new(Vec::new()),
            shell_up: Cell::new(false),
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
        self.inner.with_app(|a| a.refresh_shell());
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

    /// Import playlist…: a new playlist from a `.m3u` / `.m3u8` (shown).
    pub fn import_playlist_dialog(&self, owner: HWND) {
        let zh = self.zh();
        let start = self
            .inner
            .read_app(|a| a.dialog_dir(super::DialogKind::Playlist))
            .flatten();
        let Some(file) = dialogs::open_playlist_file(owner, start.as_deref(), zh) else {
            return;
        };
        if let Some(Err(e)) = self.inner.with_app(|a| a.import_playlist(&file)) {
            let head = if zh {
                "无法读取歌单：\n"
            } else {
                "Could not read the playlist:\n"
            };
            dialogs::warn(owner, &format!("{head}{e}"));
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

    /// The About box.
    pub fn about(&self, owner: HWND) {
        let zh = self.zh();
        let text = format!(
            "WinPlayer {}\n\n{}",
            env!("CARGO_PKG_VERSION"),
            if zh {
                "一个小巧的 Windows 音乐播放器。"
            } else {
                "A small music player for Windows."
            }
        );
        dialogs::inform(
            owner,
            if zh {
                "关于 WinPlayer"
            } else {
                "About WinPlayer"
            },
            &text,
        );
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
