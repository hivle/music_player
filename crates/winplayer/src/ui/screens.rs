//! [`Screens`]: owns the main window, mini mode and the popups, delivers
//! commands to the model and keeps every window in step with it.
//!
//! Flow: a window handler turns a click into a [`Do`] and queues it
//! ([`Shared::send`]); the *pump* ([`Shared::run`], deferred with
//! [`wp_ui::window::defer`]) runs the queue from the event loop, outside
//! every window callback of the screens, calls [`ViewModel::command`],
//! re-reads the model into a
//! [`Snap`] and hands it to each window. Painting only uses the snapshot,
//! so a modal dialog opened by the model (a file dialog) never meets a
//! borrowed model.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::time::Instant;

use wp_ui::geom::Rect;
use wp_ui::theme::{self, Mode};
use wp_ui::window::{self, CloseBy, PlaceEvent, WinId, Window, WindowOptions};

use super::main_window::MainWin;
use super::metrics;
use super::mini::MiniWin;
use super::model::*;
use super::popup::{self, Anchor, Body, PopupReq, PopupWin};
use super::songs::{self, SongList};
use crate::shell::front::{self, AutoMini, Cover, MainState, Report, Want, Watch};

#[path = "edge.rs"]
mod edge;
use edge::Edge;

/// Everything the screens draw, read from the model in one go.
pub(super) struct Snap {
    /// Tab, Lyrics view, album page, playlist, search, mini, empty library.
    pub view: ViewState,
    /// Transport (position as of the read; ticks re-read it).
    pub player: Player,
    /// The song loaded.
    pub now: Option<NowPlaying>,
    /// Its lyrics.
    pub lyrics: Option<Rc<Lyrics>>,
    /// The list on screen.
    pub list: Rc<ListData>,
    /// Up next.
    pub up_next: UpNext,
    /// User playlists.
    pub playlists: Vec<PlaylistEntry>,
    /// Settings menu state.
    pub settings: SettingsState,
}

impl Snap {
    pub(super) fn read(m: &dyn ViewModel) -> Snap {
        Snap {
            view: m.view(),
            player: m.player(),
            now: m.now_playing(),
            lyrics: m.lyrics(),
            list: m.list(),
            up_next: m.up_next(),
            playlists: m.playlists(),
            settings: m.settings(),
        }
    }

    /// The playlist shown on the Playlist tab.
    pub fn shown_playlist(&self) -> Option<&PlaylistEntry> {
        self.playlists.iter().find(|p| p.id == self.view.playlist)
    }
}

/// Decoded covers by (id, px), with their bitmap-cache serials.
type CoverCache = HashMap<(CoverId, u32), (Rc<CoverImage>, u64)>;

/// What a window asks the pump to do.
pub(super) enum Do {
    /// Send a command to the model.
    Cmd(Command),
    /// Open a popup (closing those at its level and above).
    Open(PopupReq, Anchor, usize),
    /// Close the popups from this level up (0 = all).
    Close(usize),
    /// Theme choice from the menu: apply, tell the model.
    Theme(Mode),
    /// The skin button: flip Light ↔ Dark, tell the model.
    FlipTheme,
    /// The user closes the window (its ×, Alt+F4, the taskbar): asks the
    /// first time, else closes.
    CloseButton,
    /// The user minimises a window that has no taskbar button.
    Minimise,
    /// Windows minimised such a window without asking.
    Minimised,
    /// The answer to the message on screen: hand it over, close it.
    Answer(bool),
    /// Show the next message, if none is on screen.
    NextMessage,
    /// The menu's "Uninstall WinPlayer…": asks.
    AskUninstall,
    /// The user confirmed (and wants the program gone too).
    Uninstall(bool),
    /// The tray icon's menu was used.
    Tray(TrayAct),
}

impl Do {
    /// What minimising a window calls for. Without a button in the taskbar
    /// it would leave its title at the bottom of the screen (Windows), or an
    /// icon in the Dock: it hides instead. While a file dialog waits for an
    /// answer (`busy`) nothing can be done, and the window goes together
    /// with the dialog: it minimises, and hides after that if it is still
    /// minimised then.
    fn minimising(e: PlaceEvent, no_button: bool, busy: bool) -> Option<Do> {
        match e {
            PlaceEvent::Minimize if no_button && !busy => Some(Do::Minimise),
            PlaceEvent::Minimized if no_button => Some(Do::Minimised),
            _ => None,
        }
    }

    /// A window was asked to close: its user may be asked back, a program
    /// (`taskkill`) not.
    pub fn closing(by: CloseBy) -> Do {
        match by {
            CloseBy::User => Do::CloseButton,
            CloseBy::Program => Do::Cmd(Command::Close),
        }
    }
}

/// What a [`Message`] looks like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageKind {
    /// Yes / No; No is the default button.
    Question,
    /// Information with an OK button.
    Info,
    /// A problem, with an OK button.
    Warning,
}

/// A question or message for the user ([`Screens::message`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    /// How to show it.
    pub kind: MessageKind,
    /// The text; may have several lines.
    pub text: String,
}

/// An entry of the tray icon's menu ([`Screens::tray_menu`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAct {
    /// Play / Pause.
    PlayPause,
    /// Previous.
    Prev,
    /// Next.
    Next,
    /// Show WinPlayer.
    Show,
    /// Exit.
    Exit,
}

/// Told the answer to a message (`true` = Yes).
type Answer = Box<dyn FnOnce(bool)>;

/// Carries out an entry of the tray menu.
type TrayHandler = Box<dyn FnOnce(TrayAct)>;

/// Which window a popup hangs from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Owner {
    /// The main window.
    Main,
    /// The mini window.
    Mini,
}

/// State shared by the screens' windows and the pump.
pub(super) struct Shared {
    /// Itself, for the closures it defers.
    me: Weak<Shared>,
    model: Rc<RefCell<dyn ViewModel>>,
    queue: RefCell<VecDeque<Do>>,
    posted: Cell<bool>,
    busy: Cell<bool>,
    /// The model changed for a reason the screens did not cause
    /// ([`Screens::refresh`]) since the last re-read.
    stale: Cell<bool>,
    /// Nobody sees the jumping bars any more, but the model was too busy to
    /// hear it ([`Shared::spectrum_off`]).
    unwatched: Cell<bool>,
    snap: RefCell<Rc<Snap>>,
    covers: RefCell<CoverCache>,
    cover_serial: Cell<u64>,
    cover_missed: Cell<bool>,
    pub main: RefCell<Option<Window>>,
    pub mini: RefCell<Option<Window>>,
    /// Open popups, by level (0 = menu, 1 = its submenu …).
    pub popups: RefCell<Vec<(PopupReq, Window)>>,
    /// The last popup closed by a click elsewhere, and when (a click on its
    /// own opener must not reopen it).
    pub closed: Cell<Option<(popup::Kind, Instant)>>,
    pub mini_pos: Cell<Option<(i32, i32)>>,
    /// Watches the foreground window while "Always on top" or "Mini mode
    /// when I click away" needs it.
    watch: Watch,
    auto: Cell<AutoMini>,
    /// The strip is (or is about to be) there because the user clicked
    /// away, not because they asked for it.
    auto_strip: Cell<bool>,
    /// The full-screen window in front, and how it covers the screen.
    cover: Cell<Option<(WinId, Cover)>>,
    /// "Hide at the screen edge".
    edge: Edge,
    /// Messages to show, one after another; the first may be on screen.
    messages: RefCell<VecDeque<(Message, Answer)>>,
    /// Who carries out the tray menu's entries.
    tray: RefCell<Option<TrayHandler>>,
}

impl Shared {
    fn new(model: Rc<RefCell<dyn ViewModel>>, snap: Rc<Snap>) -> Rc<Shared> {
        Rc::new_cyclic(|me: &Weak<Shared>| Shared {
            me: me.clone(),
            model,
            queue: RefCell::new(VecDeque::new()),
            posted: Cell::new(false),
            busy: Cell::new(false),
            stale: Cell::new(false),
            unwatched: Cell::new(false),
            snap: RefCell::new(snap),
            covers: RefCell::new(HashMap::new()),
            cover_serial: Cell::new(0),
            cover_missed: Cell::new(false),
            main: RefCell::new(None),
            mini: RefCell::new(None),
            popups: RefCell::new(Vec::new()),
            closed: Cell::new(None),
            mini_pos: Cell::new(None),
            watch: {
                let me = me.clone();
                Watch::new(move |r| {
                    if let Some(sh) = me.upgrade() {
                        sh.front_changed(r);
                    }
                })
            },
            auto: Cell::new(AutoMini::default()),
            auto_strip: Cell::new(false),
            cover: Cell::new(None),
            edge: Edge::new(),
            messages: RefCell::new(VecDeque::new()),
            tray: RefCell::new(None),
        })
    }

    /// Queues an action for the pump.
    pub fn send(&self, d: Do) {
        self.queue.borrow_mut().push_back(d);
        self.post();
    }

    /// Queues a model command.
    pub fn cmd(&self, c: Command) {
        self.send(Do::Cmd(c));
    }

    fn post(&self) {
        if !self.posted.replace(true) {
            let me = self.me.clone();
            window::defer(move || {
                if let Some(sh) = me.upgrade() {
                    sh.run();
                }
            });
        }
    }

    /// The last snapshot of the model.
    pub fn snap(&self) -> Rc<Snap> {
        self.snap.borrow().clone()
    }

    /// The live transport state, if the model is free (ticks).
    pub fn player_now(&self) -> Option<Player> {
        self.model.try_borrow().ok().map(|m| m.player())
    }

    /// Reads something of the model that no snapshot holds; `None` if it is
    /// busy.
    pub fn read<R>(&self, f: impl FnOnce(&dyn ViewModel) -> R) -> Option<R> {
        self.model.try_borrow().ok().map(|m| f(&*m))
    }

    /// Moves the jumping bars on ([`ViewModel::spectrum`]); `None` if the
    /// model is busy.
    pub fn spectrum(
        &self,
        bands: usize,
        dt: f32,
        show: &mut dyn FnMut(&[f32], &[f32]),
    ) -> Option<bool> {
        let m = self.model.try_borrow().ok()?;
        self.unwatched.set(false);
        Some(m.spectrum(bands, dt, show))
    }

    /// Nobody sees the bars move any more. A window often goes away inside
    /// a command (closing to the tray), when the model is busy: the pump
    /// tells it afterwards.
    pub fn spectrum_off(&self) {
        let told = self.model.try_borrow().is_ok_and(|m| m.spectrum_off());
        if !self.unwatched.replace(!told) && !told {
            self.post();
        }
    }

    /// A cover image near `px` pixels and a serial unique to that image
    /// (the bitmap cache key), or `None` (not decoded yet / no cover).
    pub fn cover(&self, id: CoverId, px: u32) -> Option<(Rc<CoverImage>, u64)> {
        if id == CoverId::NONE {
            return None;
        }
        let key = (id, px);
        if let Some(c) = self.covers.borrow().get(&key) {
            return Some(c.clone());
        }
        let Ok(m) = self.model.try_borrow() else {
            self.cover_missed.set(true);
            return None;
        };
        match m.cover(id, px) {
            Some(img) => {
                let serial = self.cover_serial.get() + 1;
                self.cover_serial.set(serial);
                let mut c = self.covers.borrow_mut();
                if c.len() > 600 {
                    c.clear();
                }
                c.insert(key, (img.clone(), serial));
                Some((img, serial))
            }
            None => {
                self.cover_missed.set(true);
                None
            }
        }
    }

    /// True while a popup (menu, Up next …) is open.
    pub fn popup_open(&self) -> Option<popup::Kind> {
        self.popups
            .borrow()
            .iter()
            .filter(|(_, w)| w.alive())
            .map(|(r, _)| r.kind())
            .next()
    }

    /// Closes popups from `level` up now (from a window procedure of the
    /// owner: safe, the popups are other windows).
    pub fn close_popups(&self, level: usize, by_click: bool) {
        let closing: Vec<(PopupReq, Window)> = {
            let mut p = self.popups.borrow_mut();
            if p.len() <= level {
                return;
            }
            p.split_off(level)
        };
        if by_click {
            if let Some((r, _)) = closing.first() {
                self.closed.set(Some((r.kind(), Instant::now())));
            }
        }
        let mut unanswered = None;
        for (r, w) in closing.into_iter().rev() {
            if matches!(r, PopupReq::Message(_)) {
                // Closed for another popup or with the windows: "no".
                unanswered = self.messages.borrow_mut().pop_front();
            }
            w.destroy();
        }
        if let Some((_, answer)) = unanswered {
            window::defer(move || answer(false));
            self.send(Do::NextMessage);
        }
        self.sync_openers();
        self.edge_look();
    }

    /// A question or message waits for its answer.
    fn message_open(&self) -> bool {
        let p = self.popups.borrow();
        p.iter()
            .any(|(r, w)| matches!(r, PopupReq::Message(_)) && w.alive())
    }

    /// Shows the first message, if it is not on screen yet.
    fn next_message(self: &Rc<Self>) {
        if self.message_open() {
            return;
        }
        let next = self.messages.borrow().front().map(|(m, _)| m.clone());
        let Some(m) = next else { return };
        self.open(PopupReq::Message(m), Anchor::message(self.top_owner()), 0);
        if !self.message_open() {
            // No window to show it over: "no".
            let dropped = self.messages.borrow_mut().pop_front();
            if let Some((_, answer)) = dropped {
                answer(false);
            }
        }
    }

    /// Whether `kind` was just closed by the click now being handled.
    pub fn just_closed(&self, kind: popup::Kind) -> bool {
        matches!(self.closed.get(), Some((k, t)) if k == kind && t.elapsed().as_millis() < 400)
    }

    /// Whether `id` is one of the open popups.
    pub fn is_popup(&self, id: Option<WinId>) -> bool {
        id.is_some_and(|id| self.popups.borrow().iter().any(|(_, w)| w.id() == id))
    }

    /// Forwards a key to the top popup. True if used.
    pub fn popup_key(&self, key: window::Key) -> bool {
        let top = self.popups.borrow().last().map(|(_, w)| w.clone());
        match top {
            Some(w) if w.alive() => w
                .with::<PopupWin, _>(|h, ui| h.key(ui, key))
                .unwrap_or(false),
            _ => false,
        }
    }

    /// The wheel turned over the strip: its song list has it, if it is open.
    pub fn songs_wheel(&self, notches: f32) -> bool {
        let top = self.popups.borrow().last().map(|(_, w)| w.clone());
        top.and_then(|w| w.with::<PopupWin, _>(|h, ui| h.songs_wheel(ui, notches)))
            .unwrap_or(false)
    }

    /// Pressed looks of the openers (settings ▾, picker ▾, NEXT; ▾ in the
    /// strip).
    fn sync_openers(&self) {
        self.tell_openers(true);
    }

    fn tell_openers(&self, again: bool) {
        let open = self.popup_open();
        let main = self.owner_win(Owner::Main);
        let mini = self.owner_win(Owner::Mini);
        let told = main.is_none_or(|w| {
            w.with::<MainWin, _>(|h, ui| h.set_openers(ui, open))
                .is_some()
        });
        let told_mini = mini.is_none_or(|w| {
            w.with::<MiniWin, _>(|h, ui| h.set_openers(ui, open))
                .is_some()
        });
        if !(told && told_mini) && again {
            // The window is busy: the popup was closed by a click in it.
            // Nothing else would come by to release the button.
            let me = self.me.clone();
            window::defer(move || {
                if let Some(sh) = me.upgrade() {
                    sh.tell_openers(false);
                }
            });
        }
    }

    /// The window popups of `o` hang from, while it exists.
    fn owner_win(&self, o: Owner) -> Option<Window> {
        let w = match o {
            Owner::Main => self.main.borrow().clone(),
            Owner::Mini => self.mini.borrow().clone(),
        };
        w.filter(Window::alive)
    }

    pub(super) fn owner_id(&self, o: Owner) -> Option<WinId> {
        self.owner_win(o).map(|w| w.id())
    }

    // ---- the pump ----

    fn run(self: &Rc<Self>) {
        self.posted.set(false);
        if self.busy.get() {
            // Re-entered from a modal loop the model runs: later.
            return;
        }
        self.busy.set(true);
        let mut model_changed = false;
        let mut rounds = 0;
        loop {
            let next = self.queue.borrow_mut().pop_front();
            let Some(d) = next else { break };
            rounds += 1;
            match d {
                Do::Cmd(c) => {
                    if let Ok(mut m) = self.model.try_borrow_mut() {
                        m.command(c);
                    }
                    model_changed = true;
                }
                Do::Theme(m) => {
                    window::set_theme_mode(m);
                    if let Ok(mut md) = self.model.try_borrow_mut() {
                        md.command(Command::ThemeChanged(m));
                    }
                    model_changed = true;
                }
                Do::FlipTheme => {
                    let m = window::flip_theme();
                    if let Ok(mut md) = self.model.try_borrow_mut() {
                        md.command(Command::ThemeChanged(m));
                    }
                    model_changed = true;
                }
                Do::CloseButton => self.close_button(),
                Do::Minimise => {
                    self.minimise();
                    model_changed = true;
                }
                Do::Minimised => {
                    // (Not one that came back while this waited for a file
                    // dialog.)
                    let w = self.owner_win(self.top_owner());
                    if w.is_some_and(|w| w.is_minimized()) {
                        self.minimise();
                        model_changed = true;
                    }
                }
                Do::Close(level) => self.close_popups(level, false),
                Do::Answer(yes) => {
                    let done = self.messages.borrow_mut().pop_front();
                    // (Taken off first: closing it is not another answer.)
                    let open = std::mem::take(&mut *self.popups.borrow_mut());
                    for (_, w) in open.into_iter().rev() {
                        w.destroy();
                    }
                    self.sync_openers();
                    self.edge_look();
                    if let Some((_, answer)) = done {
                        answer(yes);
                    }
                    self.next_message();
                }
                Do::NextMessage => self.next_message(),
                Do::AskUninstall => self.ask_uninstall(),
                Do::Uninstall(program) => {
                    self.uninstall(program);
                    model_changed = true;
                }
                Do::Tray(act) => {
                    let f = self.tray.borrow_mut().take();
                    if let Some(f) = f {
                        f(act);
                    }
                }
                Do::Open(req, anchor, level) => {
                    // (Options depend on the window manager, which does not
                    // tell when it changes.)
                    if model_changed || req == PopupReq::Options {
                        self.reread();
                        model_changed = false;
                    }
                    self.open(req, anchor, level);
                }
            }
            if rounds > 1000 {
                break;
            }
        }
        // One re-read covers the commands just run and the refreshes their
        // events asked for meanwhile (a command's own App events arrive
        // inside it): the wake-up those posted then finds nothing to do.
        if model_changed || self.stale.get() {
            self.reread();
        }
        if self.unwatched.get() {
            self.spectrum_off();
        }
        self.busy.set(false);
        self.edge_look();
        if !self.queue.borrow().is_empty() {
            self.post();
        }
    }

    /// The user closes the window: with nothing chosen yet, asks.
    fn close_button(self: &Rc<Self>) {
        // Asked now: the tray icon may have come or gone since the last
        // re-read.
        let ask = self
            .model
            .try_borrow()
            .is_ok_and(|m| m.settings().ask_close);
        if !ask {
            return self.cmd(Command::Close);
        }
        let open = self.popups.borrow().first().cloned();
        if let Some((PopupReq::AskClose, w)) = open.filter(|(_, w)| w.alive()) {
            // The question waits already: once is enough.
            return w.restore_and_focus();
        }
        // Over the window that is there now: mini mode may have been turned
        // on or off just before.
        self.reread();
        let (owner, margin) = match self.owner_id(Owner::Mini) {
            Some(_) => (Owner::Mini, 7.0),
            None => (Owner::Main, 9.0),
        };
        let Some(win) = self.owner_win(owner) else {
            return;
        };
        if win.is_minimized() {
            // Closed from the taskbar: the question needs its window.
            win.restore_and_focus();
        }
        let width = win.rect().map_or(0, |r| r.width()) as f32 / win.scale();
        self.open(
            PopupReq::AskClose,
            Anchor::ask_close(owner, width - margin),
            0,
        );
    }

    /// The user minimises the window: into the tray if it has no taskbar
    /// button. Asked now: the tray icon may have gone, and the button is
    /// back then.
    fn minimise(self: &Rc<Self>) {
        self.reread();
        if !self.snap().settings.no_button() {
            return self.minimise_window();
        }
        if let Ok(mut m) = self.model.try_borrow_mut() {
            m.command(Command::HideToTray);
        }
    }

    /// Minimises the window the user sees.
    fn minimise_window(&self) {
        self.close_popups(0, false);
        if let Some(w) = self.owner_win(self.top_owner()) {
            w.on_ui(|ui| ui.minimize());
        }
    }

    /// A window's [`Handler::place`](wp_ui::window::Handler::place).
    pub fn window_place(&self, o: Owner, e: PlaceEvent) -> bool {
        if self.edge_place(o, e) {
            return true;
        }
        let no_button = self.snap.borrow().settings.no_button();
        let todo = Do::minimising(e, no_button, self.busy.get());
        let keep = matches!(todo, Some(Do::Minimise));
        if let Some(d) = todo {
            self.send(d);
        }
        keep
    }

    /// The windows have a taskbar button, or none.
    fn sync_button(&self) {
        let none = self.snap.borrow().settings.no_button();
        for o in [Owner::Main, Owner::Mini] {
            if let Some(w) = self.owner_win(o) {
                w.set_skip_taskbar(none);
            }
        }
    }

    /// The window the user sees.
    fn top_owner(&self) -> Owner {
        if self.owner_id(Owner::Mini).is_some() {
            Owner::Mini
        } else {
            Owner::Main
        }
    }

    fn ask_uninstall(self: &Rc<Self>) {
        let plan = self.model.try_borrow().ok().map(|m| m.uninstall_plan());
        if let Some(p) = plan {
            let anchor = Anchor::message(self.top_owner());
            self.open(PopupReq::Uninstall(Rc::new(p)), anchor, 0);
        }
    }

    fn uninstall(self: &Rc<Self>, program: bool) {
        self.close_popups(0, false);
        let Ok(mut m) = self.model.try_borrow_mut() else {
            return;
        };
        let report = m.uninstall(program);
        drop(m);
        let Some(text) = super::uninstall::report_text(&report) else {
            return; // the app exits
        };
        let kind = MessageKind::Warning;
        // Answered or not (the message may be closed in other ways): that
        // was all.
        let me = self.me.clone();
        let end = move |_| {
            if let Some(sh) = me.upgrade().filter(|_| !report.busy) {
                sh.cmd(Command::Exit);
            }
        };
        let m = (Message { kind, text }, Box::new(end) as Answer);
        self.messages.borrow_mut().push_back(m);
        self.next_message();
    }

    fn reread(self: &Rc<Self>) {
        if self.main_id().is_none() {
            // Exiting (the command just run was it): a strip that is gone
            // must not be opened again.
            return;
        }
        let snap = match self.model.try_borrow() {
            Ok(m) => Rc::new(Snap::read(&*m)),
            Err(_) => return,
        };
        self.stale.set(false);
        if snap.settings.theme != theme::mode() {
            window::set_theme_mode(snap.settings.theme);
        }
        let had_notice = self.snap.borrow().settings.update.is_some();
        *self.snap.borrow_mut() = snap.clone();
        // The update banner coming or going moves what the picker, Up next
        // and a context menu hang from: close them rather than leave them
        // where their anchor was. (The settings menu hangs from the title
        // bar and stays: its Options toggle can make the banner go.)
        if had_notice != snap.settings.update.is_some()
            && self.popup_open().is_some_and(|k| {
                matches!(
                    k,
                    popup::Kind::Picker | popup::Kind::UpNext | popup::Kind::Context
                )
            })
        {
            self.close_popups(0, false);
        }
        // Only decoded covers are kept (a miss is asked for again when it
        // is next painted), so nothing needs dropping here.
        let missed = self.cover_missed.replace(false);
        // Mini mode follows the model.
        let mini_alive = self.mini.borrow().as_ref().is_some_and(Window::alive);
        if snap.view.mini && !mini_alive {
            self.open_mini();
        } else if !snap.view.mini && mini_alive {
            self.close_mini();
        }
        self.edge_sync(false);
        self.sync_on_top();
        self.sync_button();
        let main = self.main.borrow().clone();
        if let Some(m) = main.filter(Window::alive) {
            m.with::<MainWin, _>(|h, ui| h.sync(ui, &snap, missed));
        }
        let mini = self.mini.borrow().clone();
        if let Some(m) = mini.filter(Window::alive) {
            m.with::<MiniWin, _>(|h, ui| h.sync(ui, &snap));
        }
        let pops: Vec<Window> = self
            .popups
            .borrow()
            .iter()
            .map(|(_, w)| w.clone())
            .collect();
        for w in pops.into_iter().filter(Window::alive) {
            w.with::<PopupWin, _>(|h, ui| h.sync(ui, &snap));
        }
    }

    /// The song list and where it hangs: under the strip, or above it.
    fn songs(&self, strip: &Window) -> Option<(Body, Anchor)> {
        let (r, scale) = (strip.rect()?, strip.scale());
        let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
        let work = window::work_area_at(cx, cy)?;
        self.read(|m| {
            let songs = m.songs();
            let (rows, above) = songs::room(r, work, scale, songs.len);
            let list = SongList::open(m, songs, rows, above);
            let y = if above { r.top } else { r.bottom };
            let anchor = Anchor {
                screen: Some((songs::left(r, work), y)),
                above,
                ..Anchor::at(Owner::Mini, 0.0, 0.0)
            };
            (Body::Songs(Box::new(list)), anchor)
        })
    }

    fn open(self: &Rc<Self>, req: PopupReq, mut anchor: Anchor, level: usize) {
        self.close_popups(level, false);
        let snap = self.snap();
        let Some(owner) = self.owner_win(anchor.owner) else {
            return;
        };
        if anchor.screen.is_none() {
            // It hangs from the window: not from one off the screen.
            self.edge_now(anchor.owner);
        }
        let body = if req == PopupReq::Songs {
            let Some((body, at)) = self.songs(&owner) else {
                return;
            };
            anchor = at;
            body
        } else {
            popup::build(&req, &snap)
        };
        let activate = req.kind() == popup::Kind::Prompt;
        let (w, h) = body.size();
        // Screen position: the anchor's client point on the owner, kept
        // inside the work area of its monitor.
        let scale = owner.scale();
        let (wpx, hpx) = ((w * scale).round() as i32, (h * scale).round() as i32);
        let (ow, oh) = owner.rect().map_or((0, 0), |r| (r.width(), r.height()));
        let (mut x, mut y) = match anchor.screen {
            None if anchor.centred => {
                // Over the window, a little above its middle; under the
                // strip, which is lower than a message.
                let y = if hpx < oh { (oh - hpx) / 3 } else { oh + 4 };
                let (x0, y0) = owner.client_to_screen(0.0, 0.0);
                (x0 + (ow - wpx) / 2, y0 + y)
            }
            Some(p) => p,
            None => owner.client_to_screen(anchor.x, anchor.y),
        };
        if anchor.right_aligned {
            x -= wpx;
        }
        if anchor.above {
            y -= hpx;
        }
        if let Some(wa) = window::work_area_at(x, y) {
            x = popup::across(x, wpx, anchor.flip, (wa.left, wa.right));
            if y + hpx > wa.bottom {
                y = (wa.bottom - hpx).max(wa.top);
            }
            y = y.max(wa.top);
        }
        let opts = WindowOptions {
            title: String::new(),
            size: (w, h),
            pos: Some((x, y)),
            owner: Some(owner.id()),
            topmost: true,
            tool: true,
            // Menus never take the activation; the name prompt does.
            no_activate: !activate,
            ..WindowOptions::default()
        };
        let handler = PopupWin::new(self.clone(), req.clone(), body, anchor.owner, level);
        if let Some(win) = Window::create(opts, handler) {
            win.show(activate);
            self.popups.borrow_mut().push((req, win.clone()));
            if activate {
                win.with::<PopupWin, _>(|h, ui| h.activated(ui));
            }
        }
        self.sync_openers();
    }

    fn open_mini(self: &Rc<Self>) {
        self.close_popups(0, false);
        // The main window goes: it has to be active again before the next
        // click away counts, however the strip was opened and closed.
        self.auto.set(AutoMini::default());
        let auto = self.auto_strip.get();
        let size = (super::mini::W, 64.0);
        let pos = self.mini_pos.get().or_else(|| {
            // Default: the main window's top-left (at a screen edge: there
            // too).
            let main = self.main.borrow().clone()?;
            self.edge_in_place(size, main.scale()).or_else(|| {
                let r = main.rect()?;
                Some((r.left, r.top))
            })
        });
        let opts = WindowOptions {
            title: "WinPlayer".into(),
            size,
            pos,
            // Not over a full-screen window the user went to (`sync_on_top`
            // follows and knows the strip's own monitor).
            topmost: self.snap().settings.mini_on_top && self.cover.get().is_none(),
            skip_taskbar: self.snap().settings.no_button(),
            ..WindowOptions::default()
        };
        if let Some(w) = Window::create(opts, MiniWin::new(self.clone())) {
            let snap = self.snap();
            w.with::<MiniWin, _>(|h, ui| h.sync(ui, &snap));
            // The user is at another window: do not take the keyboard.
            w.show(!auto);
            if let Some(f) = self.yields_to(w.id()) {
                front::place_below(w.id(), f);
            }
            *self.mini.borrow_mut() = Some(w);
            let main = self.main.borrow().clone();
            if let Some(m) = main {
                m.with::<MainWin, _>(|_, ui| ui.hide());
            }
        }
    }

    fn close_mini(self: &Rc<Self>) {
        self.auto_strip.set(false);
        self.close_popups(0, false);
        let mini = self.mini.borrow_mut().take();
        if let Some(w) = mini {
            if let Some(r) = self.edge_shown(Owner::Mini).or_else(|| w.rect()) {
                self.mini_pos.set(Some((r.left, r.top)));
            }
            let main = self.main.borrow().clone();
            if let Some(m) = main {
                m.show(true);
            }
            w.destroy();
            // (The main window asks again if its bars move.)
            self.spectrum_off();
        }
    }

    // ---- always on top, full-screen windows, mini mode when I click away ----

    /// The main window or the strip was activated or deactivated.
    pub fn activation(&self) {
        self.watch.activation();
    }

    fn main_id(&self) -> Option<WinId> {
        self.owner_id(Owner::Main)
    }

    /// The full-screen window that our window `w` has to stay under now.
    fn yields_to(&self, w: WinId) -> Option<WinId> {
        let (win, cover) = self.cover.get()?;
        let over = self.snap.borrow().settings.over_borderless;
        front::must_yield(cover, front::same_monitor(w, win), over).then_some(win)
    }

    /// Watches what the settings need watched, and applies "Always on top"
    /// to both windows.
    fn sync_on_top(&self) {
        let snap = self.snap();
        let st = &snap.settings;
        let on_top = if snap.view.mini {
            st.mini_on_top
        } else {
            st.on_top
        };
        let docked = [Owner::Main, Owner::Mini].map(|o| self.edge_docked(o));
        let watched = Want::of(on_top, st.auto_mini, docked.contains(&true));
        self.watch.set(watched);
        if !watched.cover {
            self.cover.set(None);
        }
        for (owner, want) in [
            (Owner::Main, st.on_top || docked[0]),
            (Owner::Mini, st.mini_on_top || docked[1]),
        ] {
            let Some(w) = self.owner_win(owner) else {
                continue;
            };
            let id = w.id();
            let under = self.yields_to(id).filter(|_| want);
            let on = want && under.is_none();
            if front::is_topmost(id) != on {
                match owner {
                    Owner::Main => w.with::<MainWin, _>(|_, ui| ui.set_topmost(on)),
                    Owner::Mini => w.with::<MiniWin, _>(|_, ui| ui.set_topmost(on)),
                };
            }
            // At every look: the full-screen window may only now have come
            // to the top of the ordinary ones.
            if let Some(f) = under {
                front::place_below(id, f);
            }
        }
    }

    /// The foreground window changed, or the one there went full screen or
    /// back (from the event loop).
    fn front_changed(&self, r: Report) {
        self.cover.set(
            r.window
                .filter(|_| r.cover != Cover::None)
                .map(|w| (w, r.cover)),
        );
        self.sync_on_top();
        self.edge_front(&r);
        let snap = self.snap();
        let mini = self.owner_id(Owner::Mini);
        if mini.is_some() {
            // The taskbar button of a strip that came by itself brings the
            // app back as the user left it.
            // (Not while it asks something: closed from the taskbar, it has
            // just come back for the question.)
            if r.from_taskbar
                && self.auto_strip.get()
                && r.window == mini
                && self.popup_open() != Some(popup::Kind::Prompt)
            {
                self.cmd(Command::SetMini(false));
            }
            return;
        }
        if !snap.settings.auto_mini || snap.view.mini {
            return;
        }
        let Some(main) = self.owner_win(Owner::Main) else {
            return;
        };
        let state = MainState {
            id: main.id(),
            on_screen: main.visible() && !main.is_minimized(),
            // A modal dialog runs inside a command, or disables its owner.
            enabled: !self.busy.get() && !self.message_open() && front::is_enabled(main.id()),
            moving: front::is_moving(),
            docked: self.edge_docked(Owner::Main),
        };
        let mut auto = self.auto.get();
        let go = auto.report(&r, state);
        self.auto.set(auto);
        if go {
            self.auto_strip.set(true);
            self.cmd(Command::SetMini(true));
        }
    }
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Where and how the main window starts.
#[derive(Clone, Debug, Default)]
pub struct StartOptions {
    /// Screen position in physical pixels (`None` = centred).
    pub pos: Option<(i32, i32)>,
    /// Width in DIPs (`None` = the design's 340, which is also the
    /// minimum).
    pub width: Option<f32>,
    /// Height in DIPs (`None` = 640; minimum 480).
    pub height: Option<f32>,
    /// Show the window now (false: start hidden, e.g. in the tray).
    pub show: bool,
}

/// States the screens can be put in without a pointer (screenshots, tests).
#[derive(Clone, Debug, PartialEq)]
pub enum Demo {
    /// The settings menu, the pointer on Follow Windows.
    SettingsMenu,
    /// The playlist picker drop-down, the pointer on the third playlist.
    Picker,
    /// The Up next popup, the pointer on its second row.
    UpNext,
    /// Mini mode's song list, the pointer on its fifth song.
    MiniList,
    /// The list context menu on this row (pointer on "Play next").
    ContextMenu(usize),
    /// The pointer over this list row.
    HoverRow(usize),
    /// Select these list rows.
    Select(Vec<usize>),
    /// Scroll the list so this row is the first one shown.
    ScrollTo(usize),
    /// The pointer over this line of the Lyrics view.
    HoverLyric(usize),
    /// Keyboard focus cues on, focus on the list.
    FocusList,
    /// The settings menu with its Options submenu open.
    OptionsMenu,
    /// The question of the first click on ×.
    AskClose,
    /// The question of "Uninstall WinPlayer…".
    Uninstall,
}

/// The screens: main window, mini mode and popups.
///
/// Create it once on the UI thread after [`wp_ui::window::init`]; keep it
/// (it is a cheap handle: clones share the windows). Call
/// [`Screens::refresh`] whenever the model changes for a reason the screens
/// did not cause (engine events, scan results, a decoded cover).
#[derive(Clone)]
pub struct Screens {
    sh: Rc<Shared>,
}

impl Screens {
    /// Creates the main window for `model` (and mini mode if the model is
    /// in it). `None` if a window could not be created.
    pub fn new(model: Rc<RefCell<dyn ViewModel>>, opts: StartOptions) -> Option<Screens> {
        let snap = Rc::new(Snap::read(&*model.borrow()));
        if snap.settings.theme != theme::mode() {
            window::set_theme_mode(snap.settings.theme);
        }
        let sh = Shared::new(model, snap.clone());
        let w = opts.width.unwrap_or(metrics::MIN_W).max(metrics::MIN_W);
        let h = opts
            .height
            .unwrap_or(metrics::DEFAULT_H)
            .max(metrics::MIN_H);
        let wo = WindowOptions {
            title: "WinPlayer".into(),
            size: (w, h),
            pos: opts.pos,
            resize: window::Resize::Both,
            min_size: (metrics::MIN_W, metrics::MIN_H),
            skip_taskbar: snap.settings.no_button(),
            ..WindowOptions::default()
        };
        let main = Window::create(wo, MainWin::new(sh.clone()))?;
        main.with::<MainWin, _>(|h, ui| h.sync(ui, &snap, false));
        *sh.main.borrow_mut() = Some(main.clone());
        if snap.view.mini {
            sh.open_mini();
        } else if opts.show {
            main.show(true);
        }
        sh.edge_sync(true);
        sh.sync_on_top();
        Some(Screens { sh })
    }

    /// Re-reads the model soon (coalesced; cheap to call often).
    pub fn refresh(&self) {
        self.sh.stale.set(true);
        self.sh.post();
    }

    /// Shows a question or message in the app's own style over the window
    /// the user sees (after those that wait already), for hosts without
    /// message boxes. `answer` is called once from the event loop: `true`
    /// for Yes; a message that is closed any other way answers `false`.
    pub fn message(&self, m: Message, answer: impl FnOnce(bool) + 'static) {
        let mut q = self.sh.messages.borrow_mut();
        q.push_back((m, Box::new(answer)));
        drop(q);
        self.sh.send(Do::NextMessage);
    }

    /// Shows the tray icon's menu at this screen point (px), for desktops
    /// that show the icon but no menus. `f` gets the entry the user chose.
    pub fn tray_menu(&self, x: i32, y: i32, f: impl FnOnce(TrayAct) + 'static) {
        *self.sh.tray.borrow_mut() = Some(Box::new(f));
        let anchor = Anchor {
            screen: Some((x, y)),
            ..Anchor::at(Owner::Main, 0.0, 0.0)
        };
        self.sh.send(Do::Open(PopupReq::Tray, anchor, 0));
    }

    /// The main window (tray, media keys, dialogs' owner); `None` once
    /// it is destroyed.
    pub fn main_id(&self) -> Option<WinId> {
        self.sh.owner_id(Owner::Main)
    }

    /// The mini window while mini mode is on.
    pub fn mini_id(&self) -> Option<WinId> {
        self.sh.owner_id(Owner::Mini)
    }

    /// The window the user sees (mini or main): the owner for dialogs.
    pub fn top_id(&self) -> Option<WinId> {
        self.mini_id().or_else(|| self.main_id())
    }

    /// Shows the visible window again (tray click, second instance).
    pub fn show(&self) {
        self.sh.close_popups(0, false);
        self.sh.edge_show_me();
        let w = if self.sh.owner_id(Owner::Mini).is_some() {
            self.sh.mini.borrow().clone()
        } else {
            self.sh.main.borrow().clone()
        };
        if let Some(w) = w {
            w.show(true);
            w.restore_and_focus();
        }
        // A strip that came by itself: the user is back.
        if self.sh.auto_strip.get() && self.sh.owner_id(Owner::Mini).is_some() {
            self.sh.cmd(Command::SetMini(false));
        }
    }

    /// The window goes and the music stays; [`Screens::show`] brings it
    /// back.
    pub fn to_background(&self, how: Background) {
        match how {
            Background::Tray | Background::Dock => self.hide(),
            Background::Minimise => self.sh.minimise_window(),
        }
    }

    /// Hides every window.
    pub fn hide(&self) {
        self.sh.close_popups(0, false);
        for w in [self.sh.main.borrow().clone(), self.sh.mini.borrow().clone()]
            .into_iter()
            .flatten()
        {
            w.hide();
        }
    }

    /// A file dialog of another process, which the window waited for, is
    /// gone. (On Windows dialogs run inside a command.)
    pub fn dialog_closed(&self) {
        self.sh.edge_look();
    }

    /// Whether the main or the mini window is on screen.
    pub fn is_visible(&self) -> bool {
        [self.sh.main.borrow().clone(), self.sh.mini.borrow().clone()]
            .into_iter()
            .flatten()
            .any(|w| w.visible())
    }

    /// Whether the user can see the main or the mini window: shown and
    /// not minimised, nor hidden at the screen edge.
    pub fn is_on_screen(&self) -> bool {
        !self.sh.edge_hidden()
            && [self.sh.main.borrow().clone(), self.sh.mini.borrow().clone()]
                .into_iter()
                .flatten()
                .any(|w| w.visible() && !w.is_minimized())
    }

    /// Main window position (physical px) and size (width, height; DIPs),
    /// to save.
    pub fn placement(&self) -> Option<((i32, i32), (f32, f32))> {
        let main = self.sh.main.borrow().clone()?;
        let r = main.normal_rect()?;
        // (Hidden at the screen edge: where it is shown.)
        let at = self.sh.edge_shown(Owner::Main).unwrap_or(r);
        let s = main.scale();
        let dips = |px: i32| (px as f32 / s).round();
        Some((
            (at.left, at.top),
            (dips(r.right - r.left), dips(r.bottom - r.top)),
        ))
    }

    /// Destroys every window of the screens.
    pub fn destroy(&self) {
        self.sh.edge_forget();
        self.sh.watch.set(Want::default());
        self.sh.close_popups(0, false);
        for w in [
            self.sh.mini.borrow_mut().take(),
            self.sh.main.borrow_mut().take(),
        ]
        .into_iter()
        .flatten()
        {
            w.destroy();
        }
    }

    /// Puts the screens into a state without a pointer (screenshots).
    /// Popups open through the pump, so call [`wp_ui::window::run`] after
    /// (and see [`Screens::demo_settle`]).
    pub fn demo(&self, d: Demo) {
        let sh = &self.sh;
        let main = sh.main.borrow().clone();
        let Some(main) = main else { return };
        match d {
            Demo::SettingsMenu => {
                // Under the caption group, wherever the width puts it.
                let right = main
                    .with::<MainWin, _>(|_, ui| ui.size().0 - 9.0)
                    .unwrap_or(metrics::MIN_W - 9.0);
                sh.send(Do::Open(PopupReq::Settings, Anchor::settings(right), 0));
                self.hover_popup(3);
            }
            Demo::OptionsMenu => {
                let right = main
                    .with::<MainWin, _>(|_, ui| ui.size().0 - 9.0)
                    .unwrap_or(metrics::MIN_W - 9.0);
                sh.send(Do::Open(PopupReq::Settings, Anchor::settings(right), 0));
                // The submenu opens from the menu's Options row once the
                // menu exists (`demo_settle`).
                DEMO_SUB.with(|d| d.set(true));
            }
            Demo::AskClose => sh.send(Do::CloseButton),
            Demo::Uninstall => sh.send(Do::AskUninstall),
            Demo::Picker => {
                let top = main.with::<MainWin, _>(|h, _| h.top()).unwrap_or(0.0);
                sh.send(Do::Open(PopupReq::Picker, Anchor::picker(top), 0));
                self.hover_popup(2);
            }
            Demo::UpNext => {
                let top = main.with::<MainWin, _>(|h, _| h.top()).unwrap_or(0.0);
                sh.send(Do::Open(PopupReq::UpNext, Anchor::up_next(top), 0));
                self.hover_popup(1);
            }
            Demo::MiniList => {
                sh.send(Do::Open(PopupReq::Songs, Anchor::songs(), 0));
                self.hover_popup(4);
            }
            Demo::ContextMenu(row) => {
                main.with::<MainWin, _>(|h, ui| h.demo_context(ui, row));
                self.hover_popup(1);
            }
            Demo::FocusList => {
                // Keyboard cues on, as after a Tab press.
                main.with::<MainWin, _>(|h, ui| {
                    h.demo(ui, Demo::FocusList);
                    ui.set_show_focus(true);
                });
            }
            other => {
                main.with::<MainWin, _>(|h, ui| h.demo(ui, other));
            }
        }
    }

    fn hover_popup(&self, item: usize) {
        // Applied by `demo_settle`, after the pump has opened it.
        let sh = self.sh.clone();
        DEMO_HOVER.with(|d| *d.borrow_mut() = Some((sh, item)));
    }

    /// Ties a pending demo hover (or submenu) to the popup once it exists.
    /// The popup opens from the event loop, so call this from a closure
    /// given to [`wp_ui::window::defer`] after [`Screens::demo`]: deferred
    /// closures run in order, and the pump that opens the popup was
    /// deferred first.
    pub fn demo_settle(&self) {
        if DEMO_SUB.with(Cell::get) {
            // Stays pending if the menu does not exist.
            let top = self.sh.popups.borrow().last().map(|(_, w)| w.clone());
            let opened = top
                .and_then(|w| {
                    w.with::<PopupWin, _>(|h, ui| h.demo_open_sub(ui, &PopupReq::Options))
                })
                .is_some();
            if opened {
                DEMO_SUB.with(|d| d.set(false));
            }
            return;
        }
        let pending = DEMO_HOVER.with(|d| d.borrow_mut().take());
        if let Some((sh, item)) = pending {
            let top = sh.popups.borrow().last().map(|(_, w)| w.clone());
            if let Some(w) = top {
                w.with::<PopupWin, _>(|h, ui| h.set_hover(ui, Some(item)));
            }
        }
    }

    /// Lets the screens' windows render a frame of the given rectangle
    /// (main window client DIPs) — for tests.
    pub fn invalidate(&self, r: Option<Rect>) {
        let main = self.sh.main.borrow().clone();
        if let Some(m) = main {
            m.with::<MainWin, _>(|_, ui| match r {
                Some(r) => ui.invalidate_rect(r),
                None => ui.invalidate(),
            });
        }
    }
}

thread_local! {
    static DEMO_SUB: Cell<bool> = const { Cell::new(false) };
    static DEMO_HOVER: RefCell<Option<(Rc<Shared>, usize)>> = const { RefCell::new(None) };
}

#[cfg(test)]
mod tests {
    use super::super::fake::FakeModel;
    use super::*;

    #[test]
    fn only_the_user_is_asked_before_closing() {
        assert!(matches!(Do::closing(CloseBy::User), Do::CloseButton));
        assert!(matches!(
            Do::closing(CloseBy::Program),
            Do::Cmd(Command::Close)
        ));
    }

    #[test]
    fn without_a_button_minimising_hides_but_not_behind_a_dialog() {
        let does = |e, no_button, busy| Do::minimising(e, no_button, busy);
        let (ask, done) = (PlaceEvent::Minimize, PlaceEvent::Minimized);
        for busy in [false, true] {
            assert!(does(ask, false, busy).is_none() && does(done, false, busy).is_none());
            assert!(matches!(does(done, true, busy), Some(Do::Minimised)));
        }
        assert!(matches!(does(ask, true, false), Some(Do::Minimise)));
        assert!(does(ask, true, true).is_none());
        assert!(does(PlaceEvent::PointerOn, true, false).is_none());

        // It came back in the meantime (here: there is no window at all).
        let model = Rc::new(RefCell::new(FakeModel::new()));
        let snap = Rc::new(Snap::read(&*model.borrow()));
        let sh = Shared::new(model.clone(), snap);
        let n = model.borrow().log.len();
        sh.send(Do::Minimised);
        sh.run();
        assert_eq!(model.borrow().log.len(), n);
    }

    #[test]
    fn a_window_hidden_by_a_command_still_ends_the_spectrum() {
        let model = Rc::new(RefCell::new(FakeModel::new()));
        let snap = Rc::new(Snap::read(&*model.borrow()));
        let sh = Shared::new(model.clone(), snap);
        let watched = || model.borrow().watched.get();
        let step = || sh.spectrum(11, 0.033, &mut |_, _| {});
        assert!(step().is_some() && watched());
        sh.spectrum_off();
        assert!(!watched());

        // Closed to the tray: the window goes while the model carries out
        // the command.
        assert!(step().is_some() && watched());
        let busy = model.borrow_mut();
        assert!(step().is_none());
        sh.spectrum_off();
        drop(busy);
        assert!(watched());
        sh.run();
        assert!(!watched());

        // Back before the pump came round: the bars go on.
        assert!(step().is_some());
        let busy = model.borrow_mut();
        sh.spectrum_off();
        drop(busy);
        assert!(step().is_some());
        sh.run();
        assert!(watched());
    }
}
