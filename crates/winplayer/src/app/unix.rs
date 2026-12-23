//! The controller's host on Linux and macOS: a [`Sink`] that receives the controller's
//! wake-ups, timers, the desktop's requests (tray, media keys,
//! notifications, file dialogs: `crate::shell::linux` or
//! `crate::shell::macos`, here `platform`), files forwarded
//! by a second instance and termination signals, and turns them into calls
//! on the [`App`]. The counterpart of the hidden window of `app::win`, with
//! the same methods and the same rules.
//!
//! # Wiring (`main`)
//!
//! ```ignore
//! if shell::instance_unix::forward_to_existing_instance(&args) { return; }
//! window::init();
//! let sink = Sink::new();
//! let app = Rc::new(RefCell::new(App::new(AppConfig::unix()?, sink.host())));
//! sink.attach(&app);
//! sink.subscribe(move |events| ui.on_app_events(events)); // UI repaint etc.
//! sink.set_ui(move |request| ..);                         // see UiRequest
//! // ... create the main window ...
//! sink.set_ui_hidden_probe(..);
//! sink.watch_signals();                                   // SIGTERM & co. → quit
//! sink.init_shell(main_id, true);                         // D-Bus or AppKit, second instances
//! sink.with_app(|a| a.start(&args));
//! window::run();
//! ```
//!
//! # The event loop
//!
//! The sink needs two things from it ([`EventLoop`]): run a closure on the
//! UI thread, and end. [`WindowLoop`] is the app's
//! (`wp_ui::window::{post, quit}`); [`HeadlessLoop`] has no window (tests,
//! `controller-smoke`). Timers need no support from the loop: the sink's
//! own `wp-timer` thread sleeps until the next one is due (for ever when
//! none is set) and posts it, so any loop will do and an idle app does not
//! wake. Like `WM_TIMER`, a timer is never queued twice, and one that was
//! stopped or restarted meanwhile is not delivered.
//!
//! # Borrowing
//!
//! As on Windows: the sink borrows the App for one call at a time and
//! hands events to the subscribers after the borrow ends, one batch after
//! another, never one inside another. What arrives while the App is
//! borrowed is tried again a moment later. Nothing is delivered after
//! [`AppEvent::Quit`].
//!
//! # Dialogs
//!
//! File dialogs run in another process (the desktop portal, `zenity`,
//! `kdialog`) or beside the event loop (macOS): the `*_dialog` methods return at once and the answer is
//! applied when it comes. One can be open at a time; a request for a second
//! is ignored. Questions and messages have no native form here: they go to
//! the UI as a [`Confirm`] ([`Sink::set_ui`]).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wp_audio::engine::PlayState;
use wp_core::paths;
use wp_core::track::TrackInfo;
use wp_ui::window::WinId;

use super::{
    lock, App, AppEvent, Background, Command, DialogKind, Host, Notice, PlaylistId, Timer, Wake,
    Waker,
};
use crate::bridge::cover_path_of;
use crate::covers;
use crate::shell::desktop::{DialogRequest, DialogResult, NowPlaying, TrackMeta};
use crate::shell::instance_unix::{self, Instance, Request, Server};
#[cfg(target_os = "linux")]
use crate::shell::linux::{self as platform, Desktop};
#[cfg(target_os = "macos")]
use crate::shell::macos::{self as platform, Desktop};
use crate::shell::{diag, front, signals, unix};

pub use crate::shell::desktop::ColorScheme;

/// Merges the one-file-per-process launches of a multi-select.
const OPEN_DELAY: Duration = Duration::from_millis(200);
const RETRY_DELAY: Duration = Duration::from_millis(15);
/// A position this far (seconds) from where playback should be is a seek.
const SEEK_JUMP: f64 = 0.5;

// ---------------------------------------------------------------------------
// The event loop
// ---------------------------------------------------------------------------

/// Something to run on the UI thread.
pub type Job = Box<dyn FnOnce() + Send>;

/// The UI thread's event loop, as much of it as the sink needs.
pub trait EventLoop: Send + Sync {
    /// Runs `job` on the UI thread soon, in the order posted. Callable from
    /// any thread; never blocks on the UI thread. Jobs posted before the
    /// loop runs wait for it.
    fn post(&self, job: Job);
    /// Ends the loop. Called on the UI thread.
    fn quit(&self, code: i32);
}

/// The loop of the app's windows (`wp_ui::window::run`).
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowLoop;

impl EventLoop for WindowLoop {
    fn post(&self, job: Job) {
        wp_ui::window::post(job);
    }

    fn quit(&self, code: i32) {
        wp_ui::window::quit(code);
    }
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    quit: Option<i32>,
    ran: u64,
}

/// An event loop without windows.
#[derive(Default)]
pub struct HeadlessLoop {
    q: Mutex<Queue>,
    cv: Condvar,
}

impl std::fmt::Debug for HeadlessLoop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeadlessLoop").finish_non_exhaustive()
    }
}

impl EventLoop for HeadlessLoop {
    fn post(&self, job: Job) {
        lock(&self.q).jobs.push_back(job);
        self.cv.notify_one();
    }

    fn quit(&self, code: i32) {
        lock(&self.q).quit.get_or_insert(code);
        self.cv.notify_one();
    }
}

impl HeadlessLoop {
    /// An empty loop.
    pub fn new() -> Arc<HeadlessLoop> {
        Arc::default()
    }

    /// Runs jobs on this thread until [`EventLoop::quit`]; its code.
    pub fn run(&self) -> i32 {
        self.run_for(None).unwrap_or(0) // (without a limit always a code)
    }

    /// Runs jobs until the loop ends (its code) or `time` has passed with
    /// no job waiting (`None`).
    pub fn run_for(&self, time: Option<Duration>) -> Option<i32> {
        let end = time.map(|t| Instant::now() + t);
        loop {
            let job = {
                let mut q = lock(&self.q);
                loop {
                    if q.quit.is_some() {
                        return q.quit;
                    }
                    if let Some(j) = q.jobs.pop_front() {
                        q.ran += 1;
                        break j;
                    }
                    q = match end {
                        None => self.cv.wait(q).unwrap_or_else(|e| e.into_inner()),
                        Some(end) => {
                            let left = end.checked_duration_since(Instant::now())?;
                            self.cv
                                .wait_timeout(q, left)
                                .unwrap_or_else(|e| e.into_inner())
                                .0
                        }
                    };
                }
            };
            job();
        }
    }

    /// How many jobs have run (an idle app adds none).
    pub fn jobs_run(&self) -> u64 {
        lock(&self.q).ran
    }
}

// ---------------------------------------------------------------------------
// From other threads to the sink
// ---------------------------------------------------------------------------

/// What other threads send to the UI thread.
enum Msg {
    Wake(Wake),
    Timer(TimerKey, u64),
    Desktop(platform::Event),
    Launch(Request),
    Signal,
}

thread_local! {
    /// The sinks of this thread, for the closures posted to it (which must
    /// be `Send`, so they carry a number).
    static SINKS: RefCell<HashMap<u64, Weak<Inner>>> = RefCell::new(HashMap::new());
}

/// Reaches a sink from any thread.
#[derive(Clone)]
struct Remote {
    id: u64,
    event_loop: Arc<dyn EventLoop>,
}

impl Remote {
    fn send(&self, m: Msg) {
        let id = self.id;
        self.event_loop.post(Box::new(move || {
            // (A sink that is gone, or a thread that is ending: dropped.)
            let sink = SINKS
                .try_with(|s| s.borrow().get(&id).and_then(Weak::upgrade))
                .ok()
                .flatten();
            if let Some(s) = sink {
                s.on_message(m);
            }
        }));
    }
}

impl Waker for Remote {
    fn wake(&self, w: Wake) {
        self.send(Msg::Wake(w));
    }
}

// ---------------------------------------------------------------------------
// Timers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimerKey {
    App(Timer),
    /// What arrived while the App was borrowed.
    Retry,
    /// Forwarded files are complete.
    Open,
}

#[derive(Debug)]
struct Armed {
    key: TimerKey,
    /// Tells a restarted timer from what was posted for the old one.
    serial: u64,
    period: Duration,
    /// `None` while the UI thread has yet to handle it.
    due: Option<Instant>,
}

#[derive(Debug, Default)]
struct TimerState {
    armed: Vec<Armed>,
    serial: u64,
    stop: bool,
}

/// Repeating timers on a thread that sleeps until the next one is due.
struct Timers {
    shared: Arc<(Mutex<TimerState>, Condvar)>,
    thread: RefCell<Option<JoinHandle<()>>>,
    remote: Remote,
}

impl Timers {
    fn new(remote: Remote) -> Timers {
        Timers {
            shared: Arc::default(),
            thread: RefCell::new(None),
            remote,
        }
    }

    fn set(&self, key: TimerKey, period: Option<Duration>) {
        {
            let mut st = lock(&self.shared.0);
            st.armed.retain(|a| a.key != key);
            let Some(period) = period else {
                return; // (The thread finds nothing when it wakes, once.)
            };
            st.serial += 1;
            let serial = st.serial;
            st.armed.push(Armed {
                key,
                serial,
                period,
                due: Some(Instant::now() + period),
            });
        }
        self.shared.1.notify_one();
        let mut thread = self.thread.borrow_mut();
        if thread.is_none() {
            let (shared, remote) = (Arc::clone(&self.shared), self.remote.clone());
            *thread = std::thread::Builder::new()
                .name("wp-timer".into())
                .spawn(move || Timers::run(&shared, &remote))
                .ok();
        }
    }

    fn run((state, cv): &(Mutex<TimerState>, Condvar), remote: &Remote) {
        let mut st = lock(state);
        while !st.stop {
            let now = Instant::now();
            for a in &mut st.armed {
                if a.due.is_some_and(|d| d <= now) {
                    a.due = None;
                    // (Posting never blocks.)
                    remote.send(Msg::Timer(a.key, a.serial));
                }
            }
            let next = st.armed.iter().filter_map(|a| a.due).min();
            st = match next {
                Some(t) => {
                    cv.wait_timeout(st, t.saturating_duration_since(now))
                        .unwrap_or_else(|e| e.into_inner())
                        .0
                }
                None => cv.wait(st).unwrap_or_else(|e| e.into_inner()),
            };
        }
    }

    /// The posted timer is still wanted.
    fn is_current(&self, key: TimerKey, serial: u64) -> bool {
        lock(&self.shared.0)
            .armed
            .iter()
            .any(|a| a.key == key && a.serial == serial)
    }

    /// The posted timer was handled: count to the next time, unless it was
    /// stopped or restarted.
    fn handled(&self, key: TimerKey, serial: u64) {
        let mut st = lock(&self.shared.0);
        if let Some(a) = st
            .armed
            .iter_mut()
            .find(|a| a.key == key && a.serial == serial)
        {
            a.due = Some(Instant::now() + a.period);
            drop(st);
            self.shared.1.notify_one();
        }
    }

    fn stop(&self) {
        lock(&self.shared.0).stop = true;
        self.shared.1.notify_one();
        if let Some(t) = self.thread.borrow_mut().take() {
            let _ = t.join();
        }
    }
}

// ---------------------------------------------------------------------------
// Requests to the UI
// ---------------------------------------------------------------------------

/// What the host needs drawn by the UI ([`Sink::set_ui`]).
#[derive(Debug)]
pub enum UiRequest {
    /// Ask or tell the user something. Without a UI handler it is dropped,
    /// which answers "no".
    Confirm(Confirm),
    /// The desktop shows our tray icon but no menus: show the tray menu
    /// (Play / Pause, Previous, Next, Show, Exit → [`Sink::command`]) at
    /// this screen position. Without a UI handler the window is shown.
    TrayMenu {
        /// Screen x (px).
        x: i32,
        /// Screen y (px).
        y: i32,
    },
    /// The desktop's dark / light preference is now this
    /// (`wp_ui::theme::set_system`, then `wp_ui::window::apply_theme`).
    ColorScheme(ColorScheme),
    /// The file dialog is gone, whatever its answer: a window that waited
    /// for that may hide at the screen edge again.
    DialogClosed,
}

/// What a [`Confirm`] looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmKind {
    /// Yes / No; No is the default button.
    Question,
    /// Information with an OK button.
    Info,
    /// A problem, with an OK button.
    Warning,
}

/// A question or message for the user, shown by the UI as a modal popup
/// over [`owner`](Self::owner). For a question call
/// [`answer`](Self::answer) with the user's choice, whenever it comes (no
/// borrow of the App needed); dropping it means "no". A message needs no
/// answer.
pub struct Confirm {
    /// How to show it.
    pub kind: ConfirmKind,
    /// The window it belongs to (raw id 0 = none).
    pub owner: WinId,
    /// The text, in the UI language; may have several lines. The title is
    /// "WinPlayer".
    pub text: String,
    sink: Weak<Inner>,
    yes: Option<Pending>,
}

impl std::fmt::Debug for Confirm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Confirm")
            .field("kind", &self.kind)
            .field("text", &self.text)
            .finish_non_exhaustive()
    }
}

impl Confirm {
    /// The user's answer (`true` = Yes). Does what was asked about.
    pub fn answer(self, yes: bool) {
        if let (true, Some(p), Some(s)) = (yes, self.yes, self.sink.upgrade()) {
            s.deliver(p);
        }
    }
}

// ---------------------------------------------------------------------------
// The sink
// ---------------------------------------------------------------------------

/// What a file dialog is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileJob {
    Open,
    AddFolder,
    Import,
    Export(PlaylistId),
}

/// Something to run on the App, possibly later (when it was busy).
#[derive(Debug, Clone)]
enum Pending {
    Wake(Wake),
    Timer(Timer),
    Command(Command),
    /// `show`: from a second instance, which also brings up the window.
    Open {
        paths: Vec<String>,
        show: bool,
    },
    Seek(f64),
    Volume(f32),
    Picked(FileJob, Vec<String>, WinId),
    DeletePlaylist(PlaylistId),
    ClearHistory,
}

type Subscriber = Box<dyn FnMut(&[AppEvent])>;
type UiHandler = Rc<dyn Fn(UiRequest)>;

/// The playback position last told to the desktop.
struct Shown {
    path: String,
    position: f64,
    playing: bool,
    at: Instant,
}

impl Shown {
    /// Being at `position` in `path` now takes a seek.
    fn jumped_to(&self, path: &str, position: f64) -> bool {
        let played = if self.playing {
            self.at.elapsed().as_secs_f64()
        } else {
            0.0
        };
        self.path == path && (position - self.position - played).abs() > SEEK_JUMP
    }
}

struct Inner {
    remote: Remote,
    timers: Timers,
    app: RefCell<Weak<RefCell<App>>>,
    subscribers: RefCell<Vec<Subscriber>>,
    dispatching: Cell<bool>,
    backlog: RefCell<Vec<AppEvent>>,
    pending: RefCell<Vec<Pending>>,
    desktop: RefCell<Option<Desktop>>,
    server: RefCell<Option<Server>>,
    open_paths: RefCell<Vec<String>>,
    shell_up: Cell<bool>,
    quit: Cell<bool>,
    /// The close button hid the window in the tray.
    hidden_to_tray: Cell<bool>,
    /// The desktop's picture of the player may be out of date.
    stale: Cell<bool>,
    shown: RefCell<Option<Shown>>,
    /// The current track's cover file, as last looked up for this path.
    art: RefCell<Option<(String, Option<String>)>>,
    /// The file dialog on screen.
    dialog: Cell<Option<(u32, FileJob, WinId)>>,
    dialog_serial: Cell<u32>,
    ui: RefCell<Option<UiHandler>>,
    /// "No window is on screen" (set by the UI; must not borrow the App).
    ui_hidden: RefCell<Option<Box<dyn Fn() -> bool>>>,
}

impl Host for Inner {
    fn waker(&self) -> Arc<dyn Waker> {
        Arc::new(self.remote.clone())
    }

    fn set_timer(&self, timer: Timer, period_ms: Option<u32>) {
        self.timers.set(
            TimerKey::App(timer),
            period_ms.map(|ms| Duration::from_millis(ms.into())),
        );
    }

    fn now_playing(&self, _track: Option<&TrackInfo>, _state: PlayState) {
        // The desktop also wants the position and the volume, which need
        // the App: told when this call into it is over.
        self.stale.set(true);
    }

    fn background(&self) -> Option<Background> {
        if cfg!(target_os = "macos") {
            // The Dock icon is always there, whatever the menu bar shows.
            Some(Background::Dock)
        } else if self.has_tray() {
            Some(Background::Tray)
        } else {
            wp_ui::window::can_minimize().then_some(Background::Minimise)
        }
    }

    /// (On Linux not before the panel has said so: nobody tells when there
    /// is none.)
    fn tray_icon(&self) -> bool {
        self.has_tray() || (cfg!(target_os = "macos") && self.desktop.borrow().is_none())
    }

    /// (Unlike on Windows a notification needs no tray icon.)
    fn ui_hidden(&self) -> bool {
        self.desktop.borrow().is_some() && self.ui_hidden.borrow().as_ref().is_some_and(|f| f())
    }

    fn notify(&self, notice: &Notice) {
        if let Some(d) = self.desktop.borrow().as_ref() {
            d.notify(&notice.title, &notice.text);
        }
    }
}

/// These change something the desktop shows.
fn concerns_desktop(e: &AppEvent) -> bool {
    matches!(
        e,
        AppEvent::TrackChanged
            | AppEvent::PlayState(_)
            | AppEvent::Position { .. }
            | AppEvent::QueueChanged
            | AppEvent::LibraryChanged
            | AppEvent::ModesChanged(_)
            | AppEvent::VolumeChanged
            | AppEvent::CoverReady
            | AppEvent::SettingsChanged
    )
}

impl Inner {
    /// The desktop shows the tray icon.
    fn has_tray(&self) -> bool {
        self.desktop
            .borrow()
            .as_ref()
            .is_some_and(Desktop::has_tray)
    }

    fn app(&self) -> Option<Rc<RefCell<App>>> {
        self.app.borrow().upgrade()
    }

    fn on_message(self: &Rc<Self>, m: Msg) {
        if self.quit.get() {
            return; // (A launch whose request is dropped takes over.)
        }
        match m {
            Msg::Wake(w) => self.deliver(Pending::Wake(w)),
            Msg::Timer(key, serial) => {
                if !self.timers.is_current(key, serial) {
                    return;
                }
                match key {
                    TimerKey::App(t) => self.deliver(Pending::Timer(t)),
                    TimerKey::Retry => {
                        self.timers.set(key, None);
                        self.retry();
                    }
                    TimerKey::Open => {
                        self.timers.set(key, None);
                        let paths = std::mem::take(&mut *self.open_paths.borrow_mut());
                        self.deliver(Pending::Open { paths, show: true });
                    }
                }
                self.timers.handled(key, serial);
            }
            Msg::Desktop(e) => self.on_desktop(e),
            Msg::Launch(r) => {
                if let Some(paths) = r.accept() {
                    diag::step(format_args!("a second launch hands over {paths:?}"));
                    self.open_paths.borrow_mut().extend(paths);
                    // Open a moment later, so files arriving together
                    // become one queue.
                    self.timers.set(TimerKey::Open, Some(OPEN_DELAY));
                }
            }
            Msg::Signal => {
                diag::step("a signal asks to end");
                self.deliver(Pending::Command(Command::Exit));
            }
        }
    }

    fn on_desktop(self: &Rc<Self>, e: platform::Event) {
        use platform::Event;
        diag::step(format_args!("from the desktop: {e:?}"));
        match e {
            Event::Command(c) => self.deliver(Pending::Command(c)),
            Event::SeekTo(s) => self.deliver(Pending::Seek(s)),
            Event::SetVolume(v) => self.deliver(Pending::Volume(v)),
            Event::Open(paths) => self.deliver(Pending::Open { paths, show: false }),
            Event::TrayChanged(there) => {
                // The way back to a hidden window is gone.
                if !there && self.hidden_to_tray.get() {
                    self.deliver(Pending::Command(Command::ShowWindow));
                }
                // What × does and the option for it depend on the tray.
                self.dispatch(vec![AppEvent::SettingsChanged]);
            }
            Event::TrayMenu { x, y } => {
                if !self.ask_ui(UiRequest::TrayMenu { x, y }) {
                    self.deliver(Pending::Command(Command::ShowWindow));
                }
            }
            Event::ColorScheme(s) => {
                self.ask_ui(UiRequest::ColorScheme(s));
            }
            Event::LessMotion(on) => {
                self.with_app(|a| a.set_less_motion(on));
            }
            Event::Dialog { token, result } => {
                let Some((_, job, owner)) = self.dialog.take().filter(|d| d.0 == token) else {
                    return;
                };
                front::dialog_open(false);
                self.ask_ui(UiRequest::DialogClosed);
                match result {
                    DialogResult::Picked(files) => {
                        self.deliver(Pending::Picked(job, files, owner));
                    }
                    DialogResult::Cancelled => {}
                    DialogResult::Unavailable => self.tell(
                        ConfirmKind::Warning,
                        owner,
                        if self.zh() {
                            "无法显示文件对话框。\n请安装 xdg-desktop-portal、zenity 或 kdialog。"
                        } else {
                            "Could not show a file dialog.\n\
                             Please install xdg-desktop-portal, zenity or kdialog."
                        }
                        .to_owned(),
                    ),
                }
            }
        }
    }

    /// Runs `p` on the App now, or queues it for the retry timer if the
    /// App is borrowed.
    fn deliver(self: &Rc<Self>, p: Pending) {
        if self.quit.get() {
            return;
        }
        let Some(app) = self.app() else {
            return;
        };
        let (events, problem) = match app.try_borrow_mut() {
            Ok(mut a) => {
                let problem = run(&mut a, p);
                (a.take_events(), problem)
            }
            Err(_) => {
                self.pending.borrow_mut().push(p);
                self.timers.set(TimerKey::Retry, Some(RETRY_DELAY));
                return;
            }
        };
        self.dispatch(events);
        if let Some((owner, text)) = problem {
            self.tell(ConfirmKind::Warning, owner, text);
        }
    }

    fn retry(self: &Rc<Self>) {
        let list = std::mem::take(&mut *self.pending.borrow_mut());
        for p in list {
            self.deliver(p);
        }
    }

    /// Hands events to the subscribers (no App borrow is held).
    fn dispatch(&self, events: Vec<AppEvent>) {
        if self.quit.get() {
            return;
        }
        self.update_desktop(&events);
        if events.is_empty() {
            return;
        }
        if self.dispatching.get() {
            // Caused by a subscriber: delivered after it returns.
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
            if batch.contains(&AppEvent::Quit) {
                self.quit.set(true);
                self.shutdown_shell();
                self.remote.event_loop.quit(0);
                self.backlog.borrow_mut().clear();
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

    fn zh(&self) -> bool {
        self.read_app(App::is_chinese).unwrap_or(false)
    }

    /// Tells the tray and MPRIS what is playing, if that may have changed.
    /// (`Desktop` compares: only real changes go anywhere.)
    fn update_desktop(&self, events: &[AppEvent]) {
        if events.contains(&AppEvent::CoverReady) {
            // Its file may exist now.
            self.art.borrow_mut().take_if(|(_, art)| art.is_none());
        }
        if events.iter().any(concerns_desktop) {
            self.stale.set(true);
        }
        let desktop = self.desktop.borrow();
        let Some(d) = desktop.as_ref().filter(|_| self.stale.get()) else {
            return;
        };
        let told = self.read_app(|a| {
            let track = a.now_playing();
            let now = NowPlaying {
                track: track.map(|t| TrackMeta::from_track(t, self.cover_file(a, t))),
                state: a.state(),
                position: a.position(),
                volume: a.volume(),
                can_next: a.queue.next_auto(a.modes).is_some()
                    || a.queue.list().peek_next(a.modes.user_mode()).is_some(),
                can_prev: track.is_some(),
                can_play: a.can_play(),
            };
            let new = track.map(|t| Shown {
                path: t.path.clone(),
                position: now.position,
                playing: now.state == PlayState::Playing,
                at: Instant::now(),
            });
            let old = self.shown.replace(new);
            if old.is_some_and(|o| track.is_some_and(|t| o.jumped_to(&t.path, now.position))) {
                d.seeked(now.position);
            }
            #[cfg(target_os = "macos")]
            d.set_menu_bar(platform::Look {
                buttons: a.menu_bar_buttons(),
                title: a.menu_bar_title(),
            });
            d.set_now_playing(&now);
            if events.contains(&AppEvent::SettingsChanged) {
                d.set_language(a.is_chinese());
            }
        });
        // (Borrowed: whoever holds the App ends up here again.)
        if told.is_some() {
            self.stale.set(false);
        }
    }

    /// The largest thumbnail file of the track's cover that exists (the
    /// cover cache writes them when the UI asks for a cover, which it does
    /// for the album's).
    fn cover_file(&self, a: &App, t: &TrackInfo) -> Option<String> {
        let path = t.path.as_str();
        let mut known = self.art.borrow_mut();
        if let Some((_, art)) = known.as_ref().filter(|(p, _)| p == path) {
            return art.clone();
        }
        let source = cover_path_of(a.library(), t);
        let art = paths::file_stat(&source).and_then(|st| {
            let dir = paths::join(&a.data_dir, "covers");
            covers::BUCKETS
                .iter()
                .rev()
                .map(|&px| paths::join(&dir, &covers::thumb_name(&source, st.size, st.mtime, px)))
                .find(|f| paths::is_file(f))
        });
        *known = Some((path.to_owned(), art.clone()));
        art
    }

    /// Hands `r` to the UI; false if there is none.
    fn ask_ui(&self, r: UiRequest) -> bool {
        let ui = self.ui.borrow().clone();
        if let Some(f) = &ui {
            f(r);
        }
        ui.is_some()
    }

    fn tell(self: &Rc<Self>, kind: ConfirmKind, owner: WinId, text: String) {
        self.ask(kind, owner, text, None);
    }

    fn ask(self: &Rc<Self>, kind: ConfirmKind, owner: WinId, text: String, yes: Option<Pending>) {
        self.ask_ui(UiRequest::Confirm(Confirm {
            kind,
            owner,
            text,
            sink: Rc::downgrade(self),
            yes,
        }));
    }

    fn file_dialog(&self, owner: WinId, job: FileJob, request: DialogRequest) {
        let desktop = self.desktop.borrow();
        let Some(d) = desktop.as_ref().filter(|_| self.dialog.get().is_none()) else {
            return;
        };
        let request = match u32::try_from(owner.raw()) {
            Ok(xid) if xid != 0 => request.with_parent(xid),
            _ => request,
        };
        let token = self.dialog_serial.get().wrapping_add(1);
        self.dialog_serial.set(token);
        if d.show_dialog(token, request) {
            self.dialog.set(Some((token, job, owner)));
            front::dialog_open(true);
        }
    }

    fn dialog_dir(&self, kind: DialogKind) -> Option<String> {
        self.read_app(|a| a.dialog_dir(kind)).flatten()
    }

    fn serve(&self, instance: Instance) {
        let remote = self.remote.clone();
        if let Ok(s) = instance.serve(move |r| remote.send(Msg::Launch(r))) {
            *self.server.borrow_mut() = Some(s);
        }
    }

    fn shutdown_shell(&self) {
        // The desktop first: once the socket is gone another instance may
        // start and wants its names on the bus.
        let desktop = self.desktop.borrow_mut().take();
        drop(desktop);
        let server = self.server.borrow_mut().take();
        drop(server);
        self.dialog.set(None);
        front::dialog_open(false);
        self.shell_up.set(false);
    }
}

/// Runs `p`. A problem to tell the user about is returned (with the window
/// it belongs to).
fn run(a: &mut App, p: Pending) -> Option<(WinId, String)> {
    match p {
        Pending::Wake(w) => a.handle_wake(w),
        Pending::Timer(t) => a.on_timer(t),
        Pending::Command(c) => a.command(c),
        Pending::Open { paths, show } => {
            if !paths.is_empty() {
                a.open_paths(&paths);
            }
            if show {
                a.command(Command::ShowWindow);
            }
        }
        Pending::Seek(s) => a.seek(s),
        Pending::Volume(v) => a.set_volume(v),
        Pending::Picked(job, files, owner) => return picked(a, job, &files, owner),
        Pending::DeletePlaylist(id) => {
            a.delete_playlist(id);
        }
        Pending::ClearHistory => a.clear_history(),
    }
    None
}

fn picked(a: &mut App, job: FileJob, files: &[String], owner: WinId) -> Option<(WinId, String)> {
    let first = files.first()?;
    let zh = a.is_chinese();
    let problem = match job {
        FileJob::Open => {
            a.remember_dialog_path(DialogKind::Audio, first);
            a.open_paths(files);
            None
        }
        FileJob::AddFolder => {
            a.remember_dialog_path(DialogKind::Folder, first);
            a.add_music_folder(first);
            None
        }
        FileJob::Import => a.import_playlist(first).err().map(|e| {
            if zh {
                format!("无法读取歌单：\n{e}")
            } else {
                format!("Could not read the playlist:\n{e}")
            }
        }),
        FileJob::Export(id) => a.export_playlist(id, first).err().map(|e| {
            if zh {
                format!("无法保存歌单：\n{e}")
            } else {
                format!("Could not save the playlist:\n{e}")
            }
        }),
    };
    problem.map(|text| (owner, text))
}

/// The controller's host. See the module docs. Lives on the UI thread.
pub struct Sink {
    inner: Rc<Inner>,
}

impl std::fmt::Debug for Sink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sink")
            .field("id", &self.inner.remote.id)
            .finish_non_exhaustive()
    }
}

impl Default for Sink {
    fn default() -> Self {
        Sink::new()
    }
}

impl Sink {
    /// A sink on the app's window loop. Create it on the UI thread.
    pub fn new() -> Sink {
        Sink::with_loop(Arc::new(WindowLoop))
    }

    /// A sink on `event_loop`, which runs its jobs on this thread.
    pub fn with_loop(event_loop: Arc<dyn EventLoop>) -> Sink {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let remote = Remote {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            event_loop,
        };
        let inner = Rc::new(Inner {
            timers: Timers::new(remote.clone()),
            remote,
            app: RefCell::new(Weak::new()),
            subscribers: RefCell::new(Vec::new()),
            dispatching: Cell::new(false),
            backlog: RefCell::new(Vec::new()),
            pending: RefCell::new(Vec::new()),
            desktop: RefCell::new(None),
            server: RefCell::new(None),
            open_paths: RefCell::new(Vec::new()),
            shell_up: Cell::new(false),
            quit: Cell::new(false),
            hidden_to_tray: Cell::new(false),
            stale: Cell::new(true),
            shown: RefCell::new(None),
            art: RefCell::new(None),
            dialog: Cell::new(None),
            dialog_serial: Cell::new(0),
            ui: RefCell::new(None),
            ui_hidden: RefCell::new(None),
        });
        SINKS.with(|s| {
            s.borrow_mut()
                .insert(inner.remote.id, Rc::downgrade(&inner))
        });
        Sink { inner }
    }

    /// The [`Host`] to build the [`App`] with.
    pub fn host(&self) -> Rc<dyn Host> {
        Rc::clone(&self.inner) as Rc<dyn Host>
    }

    /// Connects the App (kept as a weak reference).
    pub fn attach(&self, app: &Rc<RefCell<App>>) {
        *self.inner.app.borrow_mut() = Rc::downgrade(app);
    }

    /// Calls `f` with every batch of [`AppEvent`]s, on the UI thread, with
    /// no borrow of the App held. After a batch holding
    /// [`AppEvent::Quit`] the sink shuts the shell down and ends the event
    /// loop (destroy the windows in `f`).
    pub fn subscribe(&self, f: impl FnMut(&[AppEvent]) + 'static) {
        self.inner.subscribers.borrow_mut().push(Box::new(f));
    }

    /// Who draws questions, messages and the fallback tray menu, and
    /// follows the desktop's colour scheme. `f` is called on the UI thread
    /// with no borrow of the App held; it must not wait for the user.
    pub fn set_ui(&self, f: impl Fn(UiRequest) + 'static) {
        *self.inner.ui.borrow_mut() = Some(Rc::new(f));
    }

    /// Once the main window exists: the desktop integration (`tray`: with
    /// a tray icon), told about the current track, and files from later
    /// launches. `main` is unused so far (kept for the signature Windows
    /// has).
    pub fn init_shell(&self, main: WinId, tray: bool) {
        self.init_shell_with(
            main,
            platform::Config {
                tray,
                ..platform::Config::default()
            },
        );
    }

    /// [`init_shell`](Self::init_shell) with the desktop integration's
    /// configuration (its language is set here).
    pub fn init_shell_with(&self, _main: WinId, config: platform::Config) {
        if self.inner.shell_up.replace(true) {
            return;
        }
        let remote = self.inner.remote.clone();
        let config = platform::Config {
            chinese: self.inner.zh(),
            ..config
        };
        let desktop = Desktop::start(config, move |e| remote.send(Msg::Desktop(e)));
        *self.inner.desktop.borrow_mut() = Some(desktop);
        self.inner.stale.set(true);
        self.inner.update_desktop(&[]);
        if let Some(i) = instance_unix::take() {
            self.inner.serve(i);
        }
    }

    /// SIGTERM, SIGINT and SIGHUP exit the app properly from now on
    /// (everything is saved). Once per process.
    pub fn watch_signals(&self) -> std::io::Result<()> {
        let remote = self.inner.remote.clone();
        signals::watch(move |_| remote.send(Msg::Signal))
    }

    /// When the display server goes away (it crashed, or logging out ended
    /// it before us), Xlib calls `exit`: everything is saved then too. Once
    /// per process, on the UI thread, after [`attach`](Self::attach).
    pub fn save_on_exit(&self) {
        let app = self.inner.app.borrow().clone();
        // SAFETY: plain query.
        let thread = unsafe { libc::pthread_self() };
        let new = Box::into_raw(Box::new((thread, app)));
        if !ON_EXIT.swap(new, Ordering::SeqCst).is_null() {
            return; // (Registered. The old one, a few bytes, is leaked.)
        }
        // SAFETY: registers a function that lives as long as the process.
        unsafe {
            libc::atexit(at_exit);
        }
    }

    /// Tells the sink how to find out that no window of the app is on
    /// screen (hidden in the tray or minimised): only then are
    /// notifications shown. `f` is called from inside App calls, so it must
    /// not borrow the App. Without a probe nothing is ever notified.
    pub fn set_ui_hidden_probe(&self, f: impl Fn() -> bool + 'static) {
        *self.inner.ui_hidden.borrow_mut() = Some(Box::new(f));
    }

    /// The UI has just hidden its windows in the tray. If the tray goes
    /// away (or went away just now), [`AppEvent::ShowWindow`] brings them
    /// back.
    pub fn note_hidden_to_tray(&self) {
        self.inner.hidden_to_tray.set(true);
        if !self.inner.has_tray() {
            self.inner
                .remote
                .send(Msg::Desktop(platform::Event::TrayChanged(false)));
        }
    }

    /// The app started with its window hidden in the tray, which has yet to
    /// say that it is there. (The App looks a moment later.)
    pub fn started_in_tray(&self) {
        self.inner.hidden_to_tray.set(true);
    }

    /// The desktop's dark / light preference as last reported.
    pub fn color_scheme(&self) -> ColorScheme {
        self.inner
            .desktop
            .borrow()
            .as_ref()
            .map_or(ColorScheme::NoPreference, Desktop::color_scheme)
    }

    /// Removes the tray icon and the media player from the desktop and
    /// stops taking files from later launches. Idempotent (also done on
    /// Quit and drop).
    pub fn shutdown_shell(&self) {
        self.inner.shutdown_shell();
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

    /// Shows `path` in the file manager, selected if it can do that.
    pub fn show_in_folder(&self, path: &str) {
        let p = path.to_owned();
        let fallback = move || {
            unix::show_in_folder(&p);
        };
        match self.inner.desktop.borrow().as_ref() {
            Some(d) if paths::exists(path) => d.show_in_folder(path, fallback),
            _ => fallback(),
        }
    }

    // ---- dialogs (they return at once; see the module docs) --------------

    /// "Open…": plays the chosen files.
    pub fn open_files_dialog(&self, owner: WinId) {
        let start = self.inner.dialog_dir(DialogKind::Audio);
        let r = DialogRequest::open_audio_files(start.as_deref(), self.inner.zh());
        self.inner.file_dialog(owner, FileJob::Open, r);
    }

    /// Settings → Music folders → Add folder….
    pub fn add_music_folder_dialog(&self, owner: WinId) {
        let start = self.inner.dialog_dir(DialogKind::Folder);
        let r = DialogRequest::pick_folder(start.as_deref(), self.inner.zh());
        self.inner.file_dialog(owner, FileJob::AddFolder, r);
    }

    /// Import playlist…: a new playlist from a `.m3u` / `.m3u8` (shown).
    pub fn import_playlist_dialog(&self, owner: WinId) {
        let start = self.inner.dialog_dir(DialogKind::Playlist);
        let r = DialogRequest::open_playlist_file(start.as_deref(), self.inner.zh());
        self.inner.file_dialog(owner, FileJob::Import, r);
    }

    /// Export playlist…: saves a playlist as `.m3u8`.
    pub fn export_playlist_dialog(&self, owner: WinId, id: PlaylistId) {
        let name = self
            .inner
            .read_app(|a| a.playlist(id).map(|l| l.list.name.clone()))
            .flatten();
        let Some(name) = name else { return };
        let start = self.inner.dialog_dir(DialogKind::Playlist);
        let r = DialogRequest::save_playlist_file(start.as_deref(), &name, self.inner.zh());
        self.inner.file_dialog(owner, FileJob::Export(id), r);
    }

    /// Deletes a playlist, asking first when it is not empty.
    pub fn delete_playlist_confirmed(&self, owner: WinId, id: PlaylistId) {
        let found = self
            .inner
            .read_app(|a| a.playlist(id).map(|l| (l.list.name.clone(), l.list.len())))
            .flatten();
        let Some((name, len)) = found else { return };
        let delete = Pending::DeletePlaylist(id);
        if len == 0 {
            self.inner.deliver(delete);
            return;
        }
        let q = if self.inner.zh() {
            format!("删除歌单“{name}”吗？")
        } else {
            format!("Delete the playlist \u{201c}{name}\u{201d}?")
        };
        self.inner
            .ask(ConfirmKind::Question, owner, q, Some(delete));
    }

    /// Clears the play history after asking.
    pub fn clear_history_confirmed(&self, owner: WinId) {
        let q = if self.inner.zh() {
            "清空播放历史吗？"
        } else {
            "Clear the play history?"
        };
        self.inner.ask(
            ConfirmKind::Question,
            owner,
            q.to_owned(),
            Some(Pending::ClearHistory),
        );
    }

    /// After a language change: the notice that it applies after a restart.
    pub fn language_notice(&self, owner: WinId) {
        let en = "The new language takes effect after WinPlayer restarts.";
        let zh = "新语言将在重新启动 WinPlayer 后生效。";
        let text = if self.inner.zh() {
            format!("{zh}\n{en}")
        } else {
            format!("{en}\n{zh}")
        };
        self.inner.tell(ConfirmKind::Info, owner, text);
    }
}

/// Whose state [`at_exit`] saves, and the thread it lives on. Never freed.
static ON_EXIT: AtomicPtr<(libc::pthread_t, Weak<RefCell<App>>)> =
    AtomicPtr::new(std::ptr::null_mut());

/// Runs inside `exit`. After a proper quit there is no App any more.
extern "C" fn at_exit() {
    // SAFETY: null, or from `Box::into_raw` in `save_on_exit` and never
    // freed. Only the thread id is looked at before that is known to be
    // this thread, which made the rest and is the only one to use it.
    let app = unsafe {
        match ON_EXIT.load(Ordering::SeqCst).as_ref() {
            Some((thread, app)) if libc::pthread_equal(*thread, libc::pthread_self()) != 0 => {
                app.upgrade()
            }
            _ => None,
        }
    };
    let Some(app) = app else { return };
    // (The thread's own destructors have run: a panic must not get out.)
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Ok(mut a) = app.try_borrow_mut() {
            a.save_state();
        }
    }));
    // Not the last owner's job here: threads may be waiting for each other.
    std::mem::forget(app);
}

impl Drop for Sink {
    fn drop(&mut self) {
        self.inner.shutdown_shell();
        self.inner.timers.stop();
        self.inner.ui_hidden.borrow_mut().take();
        self.inner.ui.borrow_mut().take();
        let _ = SINKS.try_with(|s| s.borrow_mut().remove(&self.inner.remote.id));
    }
}

#[cfg(test)]
#[path = "unix_tests.rs"]
mod tests;
