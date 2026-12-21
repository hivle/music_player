//! Linux desktop integration over the session D-Bus, the counterpart of the
//! Windows `shell::{tray, smtc, dialogs}`:
//!
//! | job | D-Bus interface | module |
//! |---|---|---|
//! | tray icon, its menu, wheel = volume | `org.kde.StatusNotifierItem` + `com.canonical.dbusmenu` | `tray` |
//! | notifications | `org.freedesktop.Notifications` | `notify` |
//! | media keys, now playing | MPRIS 2 (`org.mpris.MediaPlayer2.winplayer`) | `mpris` |
//! | file dialogs | `org.freedesktop.portal.FileChooser`, else `zenity` / `kdialog` | `portal` |
//! | dark / light preference | `org.freedesktop.portal.Settings` | `portal` |
//! | show in folder | `org.freedesktop.FileManager1` | `portal` |
//! | update check download | a `curl` process (no D-Bus) | [`fetch`] |
//!
//! There is no D-Bus library underneath: [`wire`] and [`conn`] speak the
//! protocol on a Unix socket with `std` alone (no async runtime, no GTK,
//! nothing added to the dependency tree).
//!
//! # How a host uses it
//!
//! ```ignore
//! // Once, on the UI thread. Never fails: without a session bus the
//! // object is inert (no tray, no notifications; dialogs still fall back
//! // to zenity / kdialog).
//! let desktop = Desktop::start(Config::default(), move |event| {
//!     // Called on a worker thread: hand the event to the UI thread
//!     // (queue it and wake the event loop) and return at once.
//!     tx.send(event).ok();
//!     waker.wake();
//! });
//!
//! // `Host` (see `app::host`), all on the UI thread, none of them blocks:
//! //   now_playing(track, state) -> desktop.set_now_playing(&NowPlaying { .. })
//! //   has_tray()                -> desktop.has_tray()
//! //   notify(notice)            -> desktop.notify(&notice.title, &notice.text)
//! // and after a seek:              desktop.seeked(position)
//! // when the UI language changes:  desktop.set_language(chinese)
//!
//! // On the UI thread, for each event:
//! match event {
//!     Event::Command(c) => app.command(c),          // tray, menu, MPRIS, notification click
//!     Event::SeekTo(s) => app.seek(s),              // MPRIS Seek / SetPosition
//!     Event::SetVolume(v) => app.set_volume(v),     // MPRIS Volume
//!     Event::Open(paths) => app.open_paths(&paths), // MPRIS OpenUri
//!     Event::TrayChanged(false) => { /* show the window if it is hidden in the tray */ }
//!     Event::TrayChanged(true) => {}
//!     Event::TrayMenu { x, y } => { /* a host without dbusmenu asks for the menu at x, y */ }
//!     Event::ColorScheme(s) => { /* follow the system theme */ }
//!     Event::Dialog { token, result } => { /* the answer to show_dialog(token, ..) */ }
//! }
//! ```
//!
//! Close-to-tray must ask [`Desktop::has_tray`] first: it is true only
//! while a StatusNotifierWatcher has accepted the icon *and* reports a
//! registered host. When that stops being true [`Event::TrayChanged`]
//! `(false)` arrives; a window hidden in the tray has to come back then.
//!
//! # Threads
//!
//! One thread, `wp-dbus`, owns the read side of the socket and blocks in
//! `read`: no timer, no polling, no wake-up while the bus is quiet. It
//! connects (so [`Desktop::start`] returns at once), answers the desktop's
//! calls (tray, menu, MPRIS properties) from the state the UI thread last
//! set, and calls the event callback. The UI-thread methods only update
//! that state and write messages to the socket; they never wait for an
//! answer. Two things can take time and therefore run on short-lived
//! threads of their own: a file dialog (`wp-dialog`, until the user closes
//! it) and "show in folder" (`wp-files`, until the file manager answers or
//! [`Config::call_timeout`] passes).

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use wp_audio::engine::PlayState;

use crate::app::Command;
use conn::{lock, CallResult, Conn, DBUS, PROPERTIES};
use wire::{Kind, Msg, Value};

pub mod conn;
pub mod fetch;
pub mod icon;
mod mpris;
mod notify;
mod portal;
mod tray;
pub mod wire;

pub use icon::IconImage;
pub use mpris::{NowPlaying, TrackMeta};
pub use portal::{safe_file_name, ColorScheme, DialogKind, DialogRequest, DialogResult, Filter};

/// Something the desktop asked for or told us. Delivered to the callback
/// of [`Desktop::start`] on a worker thread.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A tray click ([`Command::ShowWindow`]), a tray menu item, one wheel
    /// notch over the tray icon ([`Command::VolumeUp`] /
    /// [`Command::VolumeDown`]), a media key or MPRIS method, or a click on
    /// the notification ([`Command::ShowWindow`]).
    Command(Command),
    /// MPRIS: seek to this position (seconds, inside the track).
    SeekTo(f64),
    /// MPRIS: set the volume (0 … 1).
    SetVolume(f32),
    /// MPRIS `OpenUri`: play these files (absolute paths).
    Open(Vec<String>),
    /// [`Desktop::has_tray`] changed to this.
    TrayChanged(bool),
    /// The tray host has no menu support of its own and wants the tray
    /// menu shown at this screen position.
    TrayMenu {
        /// Screen x.
        x: i32,
        /// Screen y.
        y: i32,
    },
    /// The system's dark / light preference is now this.
    ColorScheme(ColorScheme),
    /// The dialog started with [`Desktop::show_dialog`]`(token, ..)` ended.
    Dialog {
        /// The caller's token.
        token: u32,
        /// What the user chose.
        result: DialogResult,
    },
}

/// What [`Desktop::start`] sets up.
#[derive(Debug, Clone)]
pub struct Config {
    /// Show a tray icon.
    pub tray: bool,
    /// Offer MPRIS (media keys, now playing).
    pub mpris: bool,
    /// The app icon for the tray and notifications; empty = the built-in
    /// icon ([`icon::app_icons`]).
    pub icons: Vec<IconImage>,
    /// The icon's name in the icon theme (`winplayer` once installed);
    /// hosts prefer it over the pixels. Empty = pixels only.
    pub icon_name: String,
    /// The UI language is Chinese (tray menu, notification action).
    pub chinese: bool,
    /// How long the portal (before a dialog falls back to zenity /
    /// kdialog) and the file manager may take to answer a call.
    pub call_timeout: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            tray: true,
            mpris: true,
            icons: Vec::new(),
            icon_name: String::new(),
            chinese: false,
            call_timeout: Duration::from_secs(4),
        }
    }
}

/// Which request a reply belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tag {
    TrayRegistered(u32),
    TrayHost(u32),
    NoteCaps(u32),
    Notified(u32),
    Scheme { legacy: bool },
}

/// What handling one message or one host call produced. Sent after the
/// state lock is released.
#[derive(Debug, Default)]
struct Out {
    msgs: Vec<Msg>,
    calls: Vec<(Msg, Tag)>,
    events: Vec<Event>,
}

impl Out {
    fn send(&mut self, m: Msg) {
        self.msgs.push(m);
    }

    fn call(&mut self, m: Msg, tag: Tag) {
        self.calls.push((m, tag));
    }

    fn event(&mut self, e: Event) {
        self.events.push(e);
    }
}

/// An error reply to a method call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fail(&'static str);

impl Fail {
    fn args() -> Fail {
        Fail("org.freedesktop.DBus.Error.InvalidArgs")
    }

    fn unknown_method() -> Fail {
        Fail("org.freedesktop.DBus.Error.UnknownMethod")
    }

    fn unknown_object() -> Fail {
        Fail("org.freedesktop.DBus.Error.UnknownObject")
    }

    fn read_only() -> Fail {
        Fail("org.freedesktop.DBus.Error.PropertyReadOnly")
    }
}

/// `file://` URI of an absolute path.
pub fn file_uri(path: &str) -> String {
    let mut s = String::with_capacity(path.len() + 8);
    s.push_str("file://");
    for &b in path.as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

/// The absolute path a local `file://` URI names. `None` for other
/// schemes, other hosts, bad escapes and paths that are not UTF-8.
pub fn path_from_uri(uri: &str) -> Option<String> {
    let rest = uri
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("file://"))
        .map(|_| &uri[7..])?;
    let slash = rest.find('/')?;
    let (host, path) = rest.split_at(slash);
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return None;
    }
    let b = path.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok().filter(|&c| c != 0)?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

const INTROSPECTABLE: &str = "org.freedesktop.DBus.Introspectable";
const STANDARD_XML: &str = r#"<interface name="org.freedesktop.DBus.Properties">
<method name="Get"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="out"/></method>
<method name="GetAll"><arg type="s" direction="in"/><arg type="a{sv}" direction="out"/></method>
<method name="Set"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="in"/></method>
<signal name="PropertiesChanged"><arg type="s"/><arg type="a{sv}"/><arg type="as"/></signal>
</interface>
<interface name="org.freedesktop.DBus.Introspectable">
<method name="Introspect"><arg type="s" direction="out"/></method>
</interface>
"#;

/// Introspection data for `path`: an object, or a node on the way to one.
fn introspect(path: &str) -> Option<String> {
    const OBJECTS: [(&str, &str); 3] = [
        (tray::ITEM_PATH, tray::ITEM_XML),
        (tray::MENU_PATH, tray::MENU_XML),
        (mpris::PATH, mpris::XML),
    ];
    let mut xml = String::from(
        "<!DOCTYPE node PUBLIC \"-//freedesktop//DTD D-BUS Object Introspection 1.0//EN\" \
         \"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd\">\n<node>\n",
    );
    let mut known = false;
    let prefix = if path == "/" {
        "/"
    } else {
        &format!("{path}/")
    };
    let mut children: Vec<&str> = Vec::new();
    for (p, body) in OBJECTS {
        if p == path {
            known = true;
            xml.push_str(body);
            xml.push_str(STANDARD_XML);
        } else if let Some(child) = p.strip_prefix(prefix).and_then(|r| r.split('/').next()) {
            if !children.contains(&child) {
                children.push(child);
            }
        }
    }
    for c in &children {
        xml.push_str(&format!("<node name=\"{c}\"/>\n"));
    }
    xml.push_str("</node>\n");
    (known || !children.is_empty()).then_some(xml)
}

/// Everything the D-Bus thread and the UI thread share.
struct State {
    tray: tray::Tray,
    notes: notify::Notes,
    player: mpris::Player,
    /// Where the `Response` of the dialog on screen goes.
    waiter: Option<portal::Waiter>,
    tray_on: bool,
    mpris_on: bool,
    playing: bool,
    zh: bool,
}

impl State {
    fn handle_call(&mut self, m: &Msg, out: &mut Out) -> Result<Vec<Value>, Fail> {
        if m.interface == "org.freedesktop.DBus.Peer" && m.member == "Ping" {
            return Ok(Vec::new());
        }
        if m.member == "Introspect" && (m.interface.is_empty() || m.interface == INTROSPECTABLE) {
            return introspect(&m.path)
                .map(|x| vec![Value::Str(x)])
                .ok_or_else(Fail::unknown_object);
        }
        let on_tray = match m.path.as_str() {
            tray::ITEM_PATH | tray::MENU_PATH if self.tray_on => true,
            mpris::PATH if self.mpris_on => false,
            _ => return Err(Fail::unknown_object()),
        };
        if m.interface != PROPERTIES {
            return if on_tray {
                self.tray.call(m, out)
            } else {
                self.player.call(m, out)
            };
        }
        let props = |iface: &str| {
            if on_tray {
                self.tray.props(iface)
            } else {
                self.player.props(iface)
            }
            .ok_or_else(Fail::args)
        };
        match m.member.as_str() {
            "Get" => {
                let name = m.arg_str(1);
                let found = props(m.arg_str(0))?.into_iter().find(|(k, _)| *k == name);
                found
                    .map(|(_, v)| vec![Value::variant(v)])
                    .ok_or_else(Fail::args)
            }
            "GetAll" => Ok(vec![Value::vardict(props(m.arg_str(0))?)]),
            "Set" if !on_tray => {
                let v = m.arg(2).ok_or_else(Fail::args)?;
                self.player.set(m.arg_str(0), m.arg_str(1), v, out)?;
                Ok(Vec::new())
            }
            "Set" => Err(Fail::read_only()),
            _ => Err(Fail::unknown_method()),
        }
    }
}

struct Shared {
    on_event: Box<dyn Fn(Event) + Send + Sync>,
    conn: OnceLock<Conn>,
    state: Mutex<State>,
    has_tray: AtomicBool,
    scheme: AtomicU8,
    quit: AtomicBool,
    dialog_open: AtomicBool,
    dialog_serial: AtomicU32,
    timeout: Duration,
    qt: bool,
}

impl Shared {
    fn emit(&self, e: Event) {
        if !self.quit.load(Ordering::SeqCst) {
            (self.on_event)(e);
        }
    }

    /// The live connection, if any.
    fn bus(&self) -> Option<&Conn> {
        self.conn.get().filter(|c| !c.is_closed())
    }

    /// Runs `f` on the state, then sends what it produced (with the state
    /// unlocked: sending can call back into here).
    fn with<R>(self: &Arc<Self>, f: impl FnOnce(&mut State, &mut Out) -> R) -> R {
        let mut out = Out::default();
        let r = {
            let mut st = lock(&self.state);
            let r = f(&mut st, &mut out);
            let tray = st.tray.has_tray();
            if self.has_tray.swap(tray, Ordering::SeqCst) != tray {
                out.event(Event::TrayChanged(tray));
            }
            r
        };
        if let Some(c) = self.conn.get() {
            for m in out.msgs {
                c.send(m);
            }
            for (m, tag) in out.calls {
                let me = Arc::clone(self);
                c.call(m, move |res| me.on_reply(tag, &res));
            }
        }
        for e in out.events {
            self.emit(e);
        }
        r
    }

    fn set_scheme(&self, s: ColorScheme, out: &mut Out) {
        if self.scheme.swap(s.code(), Ordering::SeqCst) != s.code() {
            out.event(Event::ColorScheme(s));
        }
    }

    fn on_reply(self: &Arc<Self>, tag: Tag, res: &CallResult) {
        self.with(|st, out| match tag {
            Tag::TrayRegistered(g) => st.tray.on_registered(g, res, out),
            Tag::TrayHost(g) => st.tray.on_host(g, res),
            Tag::NoteCaps(g) => st.notes.on_caps(g, res, out),
            Tag::Notified(g) => st.notes.on_notified(g, res, out),
            Tag::Scheme { legacy } => match res {
                Ok(m) => {
                    let s = m
                        .arg(0)
                        .map_or(ColorScheme::NoPreference, portal::scheme_of);
                    self.set_scheme(s, out);
                }
                Err(e) if !legacy && e.name == "org.freedesktop.DBus.Error.UnknownMethod" => {
                    out.call(portal::read_scheme(true), Tag::Scheme { legacy: true });
                }
                Err(_) => {}
            },
        });
    }

    fn on_signal(self: &Arc<Self>, own_name: &str, m: &Msg) {
        self.with(|st, out| match (m.interface.as_str(), m.member.as_str()) {
            (DBUS, "NameOwnerChanged") if m.sender == DBUS => {
                let new_owner = m.arg_str(2);
                match m.arg_str(0) {
                    tray::WATCHER => st.tray.watcher_changed(new_owner, own_name, out),
                    notify::NAME => st.notes.service_changed(out),
                    portal::NAME => {
                        // A dialog of the old portal will never answer.
                        st.waiter = None;
                        if !new_owner.is_empty() {
                            out.call(portal::read_scheme(false), Tag::Scheme { legacy: false });
                        }
                    }
                    _ => {}
                }
            }
            (tray::WATCHER, _) => st.tray.watcher_signal(out),
            (notify::NAME, _) => st.notes.signal(m, out),
            (portal::SETTINGS, "SettingChanged")
                if m.arg_str(0) == portal::APPEARANCE && m.arg_str(1) == "color-scheme" =>
            {
                if let Some(v) = m.arg(2) {
                    self.set_scheme(portal::scheme_of(v), out);
                }
            }
            (portal::REQUEST, "Response") if st.waiter.as_ref().is_some_and(|w| w.wants(m)) => {
                if let Some(w) = st.waiter.take() {
                    let _ = w.tx.send(m.clone());
                }
            }
            _ => {}
        });
    }

    fn on_message(self: &Arc<Self>, conn: &Conn, m: Msg) {
        if m.kind == Kind::Signal {
            self.on_signal(conn.name(), &m);
            return;
        }
        let result = self.with(|st, out| st.handle_call(&m, out));
        if !m.no_reply {
            conn.send(match result {
                Ok(body) => m.reply(body),
                Err(Fail(name)) => m.error_reply(name, &m.member),
            });
        }
    }

    /// The `wp-dbus` thread: connect, announce, then serve until the
    /// connection ends.
    fn run(self: &Arc<Self>) {
        let Ok((conn, incoming)) = Conn::session() else {
            return; // No session bus: stay inert
        };
        if self.conn.set(conn.clone()).is_err() {
            return;
        }
        if self.quit.load(Ordering::SeqCst) {
            conn.close();
            return;
        }
        let (tray_on, mpris_on) = {
            let st = lock(&self.state);
            (st.tray_on, st.mpris_on)
        };
        let owner_rule = |name: &str| {
            format!(
                "type='signal',sender='{DBUS}',interface='{DBUS}',\
                 member='NameOwnerChanged',arg0='{name}'"
            )
        };
        if tray_on {
            conn.add_match(&owner_rule(tray::WATCHER));
            conn.add_match(&format!("type='signal',interface='{}'", tray::WATCHER));
        }
        conn.add_match(&owner_rule(notify::NAME));
        conn.add_match(&format!("type='signal',interface='{}'", notify::NAME));
        conn.add_match(&owner_rule(portal::NAME));
        conn.add_match(&format!(
            "type='signal',interface='{}',member='SettingChanged',arg0='{}'",
            portal::SETTINGS,
            portal::APPEARANCE
        ));
        if mpris_on {
            conn.request_name(mpris::NAME);
        }
        self.with(|st, out| {
            st.tray.register(conn.name(), out);
            st.notes.set_online(out);
            out.call(portal::read_scheme(false), Tag::Scheme { legacy: false });
        });
        conn.run(incoming, |c, m| self.on_message(c, m));
        // The bus is gone: so is the tray, and no dialog will answer.
        self.with(|st, out| {
            st.waiter = None;
            st.tray.watcher_changed("", "", out);
        });
    }
}

/// The desktop integration of one app instance. Dropping it removes the
/// tray icon and the MPRIS player and ends the `wp-dbus` thread.
pub struct Desktop {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Desktop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Desktop")
            .field("has_tray", &self.has_tray())
            .field("color_scheme", &self.color_scheme())
            .finish_non_exhaustive()
    }
}

impl Desktop {
    /// Starts the integration and returns at once; connecting and
    /// registering happen on the `wp-dbus` thread. `on_event` is called on
    /// worker threads and must not block (queue the event and wake the UI
    /// thread). Without a session bus nothing is registered and no event
    /// arrives, but dialogs still work through zenity / kdialog.
    pub fn start(config: Config, on_event: impl Fn(Event) + Send + Sync + 'static) -> Desktop {
        let icons = if config.icons.is_empty() {
            icon::app_icons()
        } else {
            config.icons
        };
        let qt = tray::qt_desktop(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default());
        let shared = Arc::new(Shared {
            on_event: Box::new(on_event),
            conn: OnceLock::new(),
            state: Mutex::new(State {
                tray: tray::Tray::new(config.tray, &icons, &config.icon_name, config.chinese, qt),
                notes: notify::Notes::new(
                    icon::nearest(&icons, 48),
                    &config.icon_name,
                    config.chinese,
                ),
                player: mpris::Player::new(),
                waiter: None,
                tray_on: config.tray,
                mpris_on: config.mpris,
                playing: false,
                zh: config.chinese,
            }),
            has_tray: AtomicBool::new(false),
            scheme: AtomicU8::new(ColorScheme::NoPreference.code()),
            quit: AtomicBool::new(false),
            dialog_open: AtomicBool::new(false),
            dialog_serial: AtomicU32::new(1),
            timeout: config.call_timeout,
            qt,
        });
        let me = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("wp-dbus".into())
            .spawn(move || me.run())
            .ok();
        Desktop { shared, thread }
    }

    /// A tray host shows the icon: closing the window may hide it in the
    /// tray. False without a StatusNotifierWatcher, without a registered
    /// host (GNOME without an extension), and before the registration was
    /// answered.
    pub fn has_tray(&self) -> bool {
        self.shared.has_tray.load(Ordering::SeqCst)
    }

    /// The system's dark / light preference as last reported
    /// ([`Event::ColorScheme`] announces changes).
    pub fn color_scheme(&self) -> ColorScheme {
        ColorScheme::from_code(self.shared.scheme.load(Ordering::SeqCst))
    }

    /// The now-playing track, play state, position or volume may have
    /// changed: updates the tray tooltip ("Title – Artist"), the tray
    /// menu's Play / Pause and MPRIS. Call it as often as you like; only
    /// real changes are sent anywhere.
    pub fn set_now_playing(&self, now: &NowPlaying) {
        self.shared.with(|st, out| {
            st.playing = now.track.is_some() && now.state == PlayState::Playing;
            let tip = now.track.as_ref().map_or_else(
                || "WinPlayer".to_owned(),
                |t| notify::cut(&t.tooltip(), 127),
            );
            st.tray.set_tip(&tip, out);
            st.tray.set_menu(st.playing, st.zh, out);
            if st.mpris_on {
                st.player.update(now, out);
            }
        });
    }

    /// Playback jumped to `position` seconds (the user seeked): MPRIS
    /// clients are told. (A jump seen by [`set_now_playing`] is reported
    /// too; this is for hosts that know about the seek at once.)
    ///
    /// [`set_now_playing`]: Self::set_now_playing
    pub fn seeked(&self, position: f64) {
        self.shared.with(|st, out| {
            if st.mpris_on {
                st.player.seeked(position, out);
            }
        });
    }

    /// The UI language changed (tray menu, notification action).
    pub fn set_language(&self, chinese: bool) {
        self.shared.with(|st, out| {
            st.zh = chinese;
            st.notes.set_language(chinese);
            st.tray.set_menu(st.playing, chinese, out);
        });
    }

    /// Shows a notification: `title` in bold over `text`, silently
    /// replacing the previous one. Clicking it sends
    /// [`Command::ShowWindow`]. Dropped when there is no notification
    /// service. (When to notify is the controller's business:
    /// `app::notices`.)
    pub fn notify(&self, title: &str, text: &str) {
        self.shared
            .with(|st, out| st.notes.notify(title, text, out));
    }

    /// Opens a file dialog; the answer arrives as [`Event::Dialog`] with
    /// `token`. False (and no event) if a dialog is already open.
    pub fn show_dialog(&self, token: u32, request: DialogRequest) -> bool {
        if self.shared.dialog_open.swap(true, Ordering::SeqCst) {
            return false;
        }
        let shared = Arc::clone(&self.shared);
        let spawned = std::thread::Builder::new()
            .name("wp-dialog".into())
            .spawn(move || {
                let serial = shared.dialog_serial.fetch_add(1, Ordering::Relaxed);
                let result = shared
                    .bus()
                    .and_then(|c| {
                        portal::via_portal(c, &request, serial, shared.timeout, &|w| {
                            lock(&shared.state).waiter = w;
                        })
                    })
                    .unwrap_or_else(|| portal::via_tool(&request, &portal::tools(shared.qt)));
                shared.dialog_open.store(false, Ordering::SeqCst);
                shared.emit(Event::Dialog { token, result });
            });
        if spawned.is_err() {
            self.shared.dialog_open.store(false, Ordering::SeqCst);
        }
        spawned.is_ok()
    }

    /// Asks the file manager to open the folder of `path` with the file
    /// selected. `fallback` runs (on a worker thread, or at once on this
    /// one when there is no bus) if no file manager offers that: open the
    /// folder some other way there.
    pub fn show_in_folder(&self, path: &str, fallback: impl FnOnce() + Send + 'static) {
        let Some(conn) = self.shared.bus().cloned() else {
            fallback();
            return;
        };
        let call = portal::show_items(path);
        let timeout = self.shared.timeout;
        let _ = std::thread::Builder::new()
            .name("wp-files".into())
            .spawn(move || {
                if conn.call_blocking(call, timeout).is_err() {
                    fallback();
                }
            });
    }

    /// Removes the tray icon, the notification on screen and the MPRIS
    /// player, and ends the `wp-dbus` thread. No event is delivered after
    /// this returns. Idempotent (also on drop).
    pub fn shutdown(&mut self) {
        self.shared.with(|st, out| st.notes.close(out));
        self.shared.quit.store(true, Ordering::SeqCst);
        if let Some(c) = self.shared.conn.get() {
            c.close();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Held by every test that writes a script and runs it: a process forked
/// by another test while the script is still open for writing would make
/// the `exec` fail ("text file busy").
#[cfg(test)]
static SCRIPT_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uris() {
        assert_eq!(
            file_uri("/m/a b/歌 #1.mp3"),
            "file:///m/a%20b/%E6%AD%8C%20%231.mp3"
        );
        for p in ["/m/a b/歌 #1.mp3", "/100% real?.flac", "/"] {
            assert_eq!(path_from_uri(&file_uri(p)).as_deref(), Some(p));
        }
        assert_eq!(path_from_uri("file://localhost/a").as_deref(), Some("/a"));
        assert_eq!(path_from_uri("FILE:///a").as_deref(), Some("/a"));
        assert_eq!(path_from_uri("file://other/a"), None);
        assert_eq!(path_from_uri("https://x/a"), None);
        assert_eq!(path_from_uri("file:///a%zz"), None);
        assert_eq!(path_from_uri("file:///a%00b"), None);
        assert_eq!(path_from_uri("file:///a%ff"), None);
        assert_eq!(path_from_uri("file:///a%2"), None);
        assert_eq!(path_from_uri("file:"), None);
        assert_eq!(path_from_uri("fil\u{e9}://x"), None);
    }

    #[test]
    fn introspection_covers_objects_and_the_way_to_them() {
        let root = introspect("/").unwrap();
        for child in ["StatusNotifierItem", "MenuBar", "org"] {
            assert!(
                root.contains(&format!("<node name=\"{child}\"/>")),
                "{child}"
            );
        }
        assert!(introspect("/org")
            .unwrap()
            .contains("<node name=\"mpris\"/>"));
        assert!(introspect("/org/mpris").unwrap().contains("MediaPlayer2"));
        let player = introspect(mpris::PATH).unwrap();
        assert!(player.contains("org.mpris.MediaPlayer2.Player"));
        assert!(player.contains("org.freedesktop.DBus.Properties"));
        assert!(introspect(tray::ITEM_PATH).unwrap().contains("Scroll"));
        assert!(introspect("/nope").is_none());
        assert!(introspect("/org/m").is_none());
    }

    fn state(tray: bool, mpris: bool) -> State {
        State {
            tray: tray::Tray::new(tray, &[], "", false, false),
            notes: notify::Notes::new(None, "", false),
            player: mpris::Player::new(),
            waiter: None,
            tray_on: tray,
            mpris_on: mpris,
            playing: false,
            zh: false,
        }
    }

    #[test]
    fn calls_are_routed_by_object() {
        let mut st = state(true, true);
        let mut out = Out::default();
        let get = |path: &str, iface: &str, name: &str| {
            Msg::call("", path, PROPERTIES, "Get").args(vec![Value::str(iface), Value::str(name)])
        };
        let r = st
            .handle_call(
                &get(tray::ITEM_PATH, "org.kde.StatusNotifierItem", "Id"),
                &mut out,
            )
            .unwrap();
        assert_eq!(r, [Value::variant(Value::str("winplayer"))]);
        let r = st
            .handle_call(
                &get(
                    mpris::PATH,
                    "org.mpris.MediaPlayer2.Player",
                    "PlaybackStatus",
                ),
                &mut out,
            )
            .unwrap();
        assert_eq!(r[0].as_str(), Some("Stopped"));
        assert_eq!(
            st.handle_call(
                &get(mpris::PATH, "org.mpris.MediaPlayer2.Player", "Nope"),
                &mut out
            ),
            Err(Fail::args())
        );
        assert_eq!(
            st.handle_call(&get(mpris::PATH, "org.example", "X"), &mut out),
            Err(Fail::args())
        );
        let all = Msg::call("", mpris::PATH, PROPERTIES, "GetAll")
            .args(vec![Value::str("org.mpris.MediaPlayer2")]);
        let r = st.handle_call(&all, &mut out).unwrap();
        assert_eq!(
            r[0].get("Identity").and_then(Value::as_str),
            Some("WinPlayer")
        );
        let set = |path: &str| {
            Msg::call("", path, PROPERTIES, "Set").args(vec![
                Value::str("org.mpris.MediaPlayer2.Player"),
                Value::str("Volume"),
                Value::variant(Value::F64(0.25)),
            ])
        };
        st.handle_call(&set(mpris::PATH), &mut out).unwrap();
        assert_eq!(out.events, [Event::SetVolume(0.25)]);
        assert_eq!(
            st.handle_call(&set(tray::ITEM_PATH), &mut out),
            Err(Fail::read_only())
        );
        st.handle_call(&Msg::call("", mpris::PATH, "", "Next"), &mut out)
            .unwrap();
        assert_eq!(out.events[1], Event::Command(Command::Next));
        st.handle_call(
            &Msg::call("", "/any", "org.freedesktop.DBus.Peer", "Ping"),
            &mut out,
        )
        .unwrap();
        st.handle_call(&Msg::call("", "/", INTROSPECTABLE, "Introspect"), &mut out)
            .unwrap();
        assert_eq!(
            st.handle_call(&Msg::call("", "/nope", "x.Y", "Z"), &mut out),
            Err(Fail::unknown_object())
        );
        // A switched-off part does not exist on the bus.
        let mut off = state(false, false);
        for path in [tray::ITEM_PATH, tray::MENU_PATH, mpris::PATH] {
            assert_eq!(
                off.handle_call(&Msg::call("", path, "", "Activate"), &mut out),
                Err(Fail::unknown_object())
            );
        }
    }

    #[test]
    fn the_host_calls_never_block_or_panic() {
        // With or without a session bus in the test environment. Tray and
        // MPRIS are off and nothing is notified, so a developer's desktop
        // shows nothing.
        let cfg = Config {
            tray: false,
            mpris: false,
            ..Config::default()
        };
        let mut d = Desktop::start(cfg, |_| {});
        d.set_now_playing(&NowPlaying::default());
        d.set_language(true);
        d.seeked(1.0);
        let _ = d.color_scheme();
        assert!(!d.has_tray());
        d.shutdown();
        d.shutdown();
        assert!(!d.has_tray());
    }
}
