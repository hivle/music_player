//! [`Screens`]: owns the main window, mini mode and the popups, delivers
//! commands to the model and keeps every window in step with it.
//!
//! Flow: a window handler turns a click into a [`Do`] and queues it
//! ([`Shared::send`]); a hidden message-only window (the *pump*) runs the
//! queue from the message loop, outside every window procedure of the
//! screens, calls [`ViewModel::command`], re-reads the model into a
//! [`Snap`] and hands it to each window. Painting only uses the snapshot,
//! so a modal dialog opened by the model (a file dialog) never meets a
//! borrowed model.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect,
    IsIconic, IsZoomed, PostMessageW, RegisterClassExW, SetWindowLongPtrW, GWLP_USERDATA,
    HWND_MESSAGE, WINDOWPLACEMENT, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WNDCLASSEXW,
};

use wp_ui::geom::Rect;
use wp_ui::theme::{self, Mode};
use wp_ui::window::{self, Window, WindowOptions};

use super::main_window::MainWin;
use super::metrics;
use super::mini::MiniWin;
use super::model::*;
use super::popup::{self, Anchor, PopupReq, PopupWin};

const WM_PUMP: u32 = WM_APP + 0x31;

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
    fn read(m: &dyn ViewModel) -> Snap {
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
}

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
    model: Rc<RefCell<dyn ViewModel>>,
    queue: RefCell<VecDeque<Do>>,
    pump: Cell<HWND>,
    posted: Cell<bool>,
    busy: Cell<bool>,
    /// The model changed for a reason the screens did not cause
    /// ([`Screens::refresh`]) since the last re-read.
    stale: Cell<bool>,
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
}

impl Shared {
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
            // SAFETY: posts to our own message-only window.
            unsafe {
                let _ = PostMessageW(Some(self.pump.get()), WM_PUMP, WPARAM(0), LPARAM(0));
            }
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
        for (_, w) in closing.into_iter().rev() {
            w.destroy();
        }
        self.sync_openers();
    }

    /// Whether `kind` was just closed by the click now being handled.
    pub fn just_closed(&self, kind: popup::Kind) -> bool {
        matches!(self.closed.get(), Some((k, t)) if k == kind && t.elapsed().as_millis() < 400)
    }

    /// Whether `h` is one of the open popups.
    pub fn is_popup(&self, h: HWND) -> bool {
        !h.is_invalid() && self.popups.borrow().iter().any(|(_, w)| w.hwnd() == h)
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

    /// Pressed looks of the openers (settings ▾, picker ▾, NEXT).
    fn sync_openers(&self) {
        let open = self.popup_open();
        let main = self.main.borrow().clone();
        if let Some(m) = main {
            m.with::<MainWin, _>(|h, ui| h.set_openers(ui, open));
        }
    }

    pub(super) fn owner_hwnd(&self, o: Owner) -> Option<HWND> {
        let w = match o {
            Owner::Main => self.main.borrow().clone(),
            Owner::Mini => self.mini.borrow().clone(),
        };
        w.filter(Window::alive).map(|w| w.hwnd())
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
                Do::Close(level) => self.close_popups(level, false),
                Do::Open(req, anchor, level) => {
                    if model_changed {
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
        self.busy.set(false);
        if !self.queue.borrow().is_empty() {
            self.post();
        }
    }

    fn reread(self: &Rc<Self>) {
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

    fn open(self: &Rc<Self>, req: PopupReq, anchor: Anchor, level: usize) {
        self.close_popups(level, false);
        let snap = self.snap();
        let Some(owner) = self.owner_hwnd(anchor.owner) else {
            return;
        };
        let body = popup::build(&req, &snap);
        let (w, h) = body.size();
        // Screen position: the anchor's client point on the owner, kept
        // inside the work area of its monitor.
        let scale = window_scale(owner);
        let (wpx, hpx) = ((w * scale).round() as i32, (h * scale).round() as i32);
        let (mut x, mut y) = match anchor.screen {
            Some(p) => p,
            None => {
                let mut pt = POINT {
                    x: (anchor.x * scale).round() as i32,
                    y: (anchor.y * scale).round() as i32,
                };
                // SAFETY: converts a point of our own window.
                unsafe {
                    let _ = ClientToScreen(owner, &mut pt);
                }
                (pt.x, pt.y)
            }
        };
        if anchor.right_aligned {
            x -= wpx;
        }
        if anchor.above {
            y -= hpx;
        }
        if let Some(wa) = work_area(x, y) {
            if x + wpx > wa.right {
                x = (wa.right - wpx).max(wa.left);
            }
            if y + hpx > wa.bottom {
                y = (wa.bottom - hpx).max(wa.top);
            }
            x = x.max(wa.left);
            y = y.max(wa.top);
        }
        let opts = WindowOptions {
            title: String::new(),
            size: (w, h),
            pos: Some((x, y)),
            owner: Some(owner),
            topmost: true,
            tool: true,
            ..WindowOptions::default()
        };
        let activate = req.kind() == popup::Kind::Prompt;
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
        let pos = self.mini_pos.get().or_else(|| {
            // Default: the main window's top-left.
            let main = self.main.borrow().clone()?;
            let mut r = RECT::default();
            // SAFETY: reads our own window's rectangle.
            unsafe { GetWindowRect(main.hwnd(), &mut r).ok()? };
            Some((r.left, r.top))
        });
        let opts = WindowOptions {
            title: "WinPlayer".into(),
            size: (360.0, 64.0),
            pos,
            topmost: true,
            ..WindowOptions::default()
        };
        if let Some(w) = Window::create(opts, MiniWin::new(self.clone())) {
            let snap = self.snap();
            w.with::<MiniWin, _>(|h, ui| h.sync(ui, &snap));
            w.show(true);
            *self.mini.borrow_mut() = Some(w);
            let main = self.main.borrow().clone();
            if let Some(m) = main {
                m.with::<MainWin, _>(|_, ui| ui.hide());
            }
        }
    }

    fn close_mini(self: &Rc<Self>) {
        self.close_popups(0, false);
        let mini = self.mini.borrow_mut().take();
        if let Some(w) = mini {
            let mut r = RECT::default();
            // SAFETY: reads our own window's rectangle.
            if unsafe { GetWindowRect(w.hwnd(), &mut r) }.is_ok() {
                self.mini_pos.set(Some((r.left, r.top)));
            }
            let main = self.main.borrow().clone();
            if let Some(m) = main {
                m.show(true);
            }
            w.destroy();
        }
    }
}

/// `WM_RBUTTONUP` → `WM_CONTEXTMENU`, posted. `DefWindowProc` sends
/// `WM_CONTEXTMENU` from inside the window procedure, where wp-ui's state
/// is busy and drops it (its re-entrant path only defers `WM_COMMAND`);
/// a posted one arrives through the normal path.
/// `screen`: `lp` is already in screen coordinates (`WM_NCRBUTTONUP`).
pub(super) fn post_context_menu(hwnd: HWND, lp: LPARAM, screen: bool) {
    let mut pt = POINT {
        x: (lp.0 & 0xFFFF) as i16 as i32,
        y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32,
    };
    // SAFETY: converts a point of our own window and posts to it.
    unsafe {
        if !screen {
            let _ = ClientToScreen(hwnd, &mut pt);
        }
        let packed = ((pt.y as u32 & 0xFFFF) << 16) | (pt.x as u32 & 0xFFFF);
        let _ = PostMessageW(
            Some(hwnd),
            windows::Win32::UI::WindowsAndMessaging::WM_CONTEXTMENU,
            WPARAM(hwnd.0 as usize),
            LPARAM(packed as i32 as isize),
        );
    }
}

fn work_area(x: i32, y: i32) -> Option<RECT> {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: monitor queries with a correctly sized struct.
    unsafe {
        let m = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(m, &mut mi).as_bool().then_some(mi.rcWork)
    }
}

fn window_scale(hwnd: HWND) -> f32 {
    // SAFETY: plain query on our own window.
    let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) };
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

// ---------------------------------------------------------------------------
// The pump window
// ---------------------------------------------------------------------------

extern "system" fn pump_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_PUMP {
        // SAFETY: GWLP_USERDATA holds a pointer from Rc::into_raw (set in
        // Screens::new, never released: the pump lives as long as the app).
        let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const Shared;
        if !p.is_null() {
            // SAFETY: see above; take a new strong reference for the call.
            let sh = unsafe {
                Rc::increment_strong_count(p);
                Rc::from_raw(p)
            };
            sh.run();
        }
        return LRESULT(0);
    }
    // SAFETY: default processing.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn create_pump() -> Option<HWND> {
    // SAFETY: registers a class and creates a message-only window.
    unsafe {
        let inst = GetModuleHandleW(None).ok()?;
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(pump_proc),
            hInstance: inst.into(),
            lpszClassName: w!("WinPlayerScreensPump"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("WinPlayerScreensPump"),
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
        .ok()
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
        let pump = create_pump()?;
        let snap = Rc::new(Snap::read(&*model.borrow()));
        if snap.settings.theme != theme::mode() {
            window::set_theme_mode(snap.settings.theme);
        }
        let sh = Rc::new(Shared {
            model,
            queue: RefCell::new(VecDeque::new()),
            pump: Cell::new(pump),
            posted: Cell::new(false),
            busy: Cell::new(false),
            stale: Cell::new(false),
            snap: RefCell::new(snap.clone()),
            covers: RefCell::new(HashMap::new()),
            cover_serial: Cell::new(0),
            cover_missed: Cell::new(false),
            main: RefCell::new(None),
            mini: RefCell::new(None),
            popups: RefCell::new(Vec::new()),
            closed: Cell::new(None),
            mini_pos: Cell::new(None),
        });
        // SAFETY: stores a strong reference for the pump's lifetime.
        unsafe {
            SetWindowLongPtrW(pump, GWLP_USERDATA, Rc::into_raw(sh.clone()) as isize);
        }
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
        Some(Screens { sh })
    }

    /// Re-reads the model soon (coalesced; cheap to call often).
    pub fn refresh(&self) {
        self.sh.stale.set(true);
        self.sh.post();
    }

    /// The main window handle (tray, media keys, dialogs' owner).
    pub fn main_hwnd(&self) -> HWND {
        self.sh
            .main
            .borrow()
            .as_ref()
            .map(Window::hwnd)
            .unwrap_or_default()
    }

    /// The mini window handle while mini mode is on.
    pub fn mini_hwnd(&self) -> Option<HWND> {
        self.sh.owner_hwnd(Owner::Mini)
    }

    /// The window the user sees (mini or main): the owner for dialogs.
    pub fn top_hwnd(&self) -> HWND {
        self.mini_hwnd().unwrap_or_else(|| self.main_hwnd())
    }

    /// Shows the visible window again (tray click, second instance).
    pub fn show(&self) {
        self.sh.close_popups(0, false);
        let w = if self.sh.owner_hwnd(Owner::Mini).is_some() {
            self.sh.mini.borrow().clone()
        } else {
            self.sh.main.borrow().clone()
        };
        if let Some(w) = w {
            w.show(true);
            // SAFETY: brings our own window to the front.
            unsafe {
                use windows::Win32::UI::WindowsAndMessaging::{
                    IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE,
                };
                if IsIconic(w.hwnd()).as_bool() {
                    let _ = ShowWindow(w.hwnd(), SW_RESTORE);
                }
                let _ = SetForegroundWindow(w.hwnd());
            }
        }
    }

    /// Hides every window (close to tray).
    pub fn hide(&self) {
        self.sh.close_popups(0, false);
        for w in [self.sh.main.borrow().clone(), self.sh.mini.borrow().clone()]
            .into_iter()
            .flatten()
        {
            if w.alive() {
                // SAFETY: hides our own window.
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                        w.hwnd(),
                        windows::Win32::UI::WindowsAndMessaging::SW_HIDE,
                    );
                }
            }
        }
    }

    /// Whether the main or the mini window is on screen.
    pub fn is_visible(&self) -> bool {
        [self.sh.main.borrow().clone(), self.sh.mini.borrow().clone()]
            .into_iter()
            .flatten()
            .any(|w| w.visible())
    }

    /// Whether the user can see the main or the mini window: shown and
    /// not minimised.
    pub fn is_on_screen(&self) -> bool {
        [self.sh.main.borrow().clone(), self.sh.mini.borrow().clone()]
            .into_iter()
            .flatten()
            // SAFETY: plain query on our own window.
            .any(|w| w.visible() && !unsafe { IsIconic(w.hwnd()) }.as_bool())
    }

    /// Main window position (physical px) and size (width, height; DIPs),
    /// to save.
    pub fn placement(&self) -> Option<((i32, i32), (f32, f32))> {
        let main = self.sh.main.borrow().clone()?;
        let r = normal_rect(main.hwnd())?;
        let s = window_scale(main.hwnd());
        let dips = |px: i32| (px as f32 / s).round();
        Some((
            (r.left, r.top),
            (dips(r.right - r.left), dips(r.bottom - r.top)),
        ))
    }

    /// Destroys every window of the screens.
    pub fn destroy(&self) {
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
    /// Popups open through the pump, so call [`wp_ui::window::run`] after.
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
            Demo::ContextMenu(row) => {
                main.with::<MainWin, _>(|h, ui| h.demo_context(ui, row));
                self.hover_popup(1);
            }
            Demo::FocusList => {
                main.with::<MainWin, _>(|h, ui| h.demo(ui, Demo::FocusList));
                // Keyboard cues on, as after a Tab press.
                // SAFETY: posts to our own window.
                unsafe {
                    let _ = PostMessageW(
                        Some(main.hwnd()),
                        windows::Win32::UI::WindowsAndMessaging::WM_UPDATEUISTATE,
                        WPARAM(2 | (1 << 16)),
                        LPARAM(0),
                    );
                }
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

    /// Ties a pending demo hover to the popup once it exists (called by the
    /// demo after one turn of the message loop).
    pub fn demo_settle(&self) {
        if DEMO_SUB.with(Cell::get) {
            // Stays pending until the menu exists (call again after
            // another turn of the loop).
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

/// The window's restored rectangle in screen coordinates, also while it is
/// minimised or maximised (`GetWindowRect` then gives the icon's or the
/// maximised rectangle), as the C++ app's `normal_rect`.
fn normal_rect(h: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    // SAFETY: queries on our own window; out-parameters are live locals.
    unsafe {
        if !IsIconic(h).as_bool() && !IsZoomed(h).as_bool() {
            GetWindowRect(h, &mut r).ok()?;
            return Some(r);
        }
        let mut wpl = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        GetWindowPlacement(h, &mut wpl).ok()?;
        r = wpl.rcNormalPosition; // workspace coordinates
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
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
    }
    Some(r)
}
