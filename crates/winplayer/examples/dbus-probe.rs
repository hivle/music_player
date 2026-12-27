//! Dev-only check of the Linux desktop integration (`shell::linux`) against
//! a real session bus, with this process also playing the desktop: a
//! StatusNotifierWatcher with a host, a notification service, the desktop
//! portal and a file manager. MPRIS is exercised from outside, with
//! `busctl`, `dbus-send`, `gdbus` and `playerctl` (whichever are installed).
//!
//! Run it through `scripts/test-dbus.sh`, which starts a private bus
//! (`dbus-run-session`) so nothing touches a real desktop. Exit status 0 =
//! every check passed.
//!
//! `dbus-probe --no-bus` checks the behaviour without any session bus.

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() {
    probe::main();
}

#[cfg(target_os = "linux")]
mod probe {
    use std::collections::VecDeque;
    use std::process::Command as Process;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    use winplayer::app::Command;
    use winplayer::shell::linux::conn::{CallResult, Conn, DBUS, DBUS_PATH, PROPERTIES};
    use winplayer::shell::linux::wire::{Kind, Msg, Value};
    use winplayer::shell::linux::{
        Config, Desktop, DialogRequest, DialogResult, Event, NowPlaying, TrackMeta,
    };
    use wp_audio::engine::PlayState;

    const WATCHER: &str = "org.kde.StatusNotifierWatcher";
    const NOTES: &str = "org.freedesktop.Notifications";
    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    const FILES: &str = "org.freedesktop.FileManager1";
    const MPRIS: &str = "org.mpris.MediaPlayer2.winplayer";
    const MPRIS_PATH: &str = "/org/mpris/MediaPlayer2";
    const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
    const ITEM: &str = "org.kde.StatusNotifierItem";
    const MENU: &str = "com.canonical.dbusmenu";
    const WAIT: Duration = Duration::from_secs(3);
    const CALL_TIMEOUT: Duration = Duration::from_millis(700);

    static FAILED: AtomicU32 = AtomicU32::new(0);
    static PASSED: AtomicU32 = AtomicU32::new(0);

    fn check(ok: bool, what: &str) {
        if ok {
            PASSED.fetch_add(1, Ordering::Relaxed);
            println!("  ok    {what}");
        } else {
            FAILED.fetch_add(1, Ordering::Relaxed);
            println!("  FAIL  {what}");
        }
    }

    fn section(name: &str) {
        println!("{name}");
    }

    /// A queue another thread fills and the checks wait on.
    struct Watch<T> {
        items: Mutex<T>,
        changed: Condvar,
    }

    impl<T> Watch<T> {
        fn new(v: T) -> Arc<Watch<T>> {
            Arc::new(Watch {
                items: Mutex::new(v),
                changed: Condvar::new(),
            })
        }

        fn update<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
            let r = f(&mut self.items.lock().unwrap());
            self.changed.notify_all();
            r
        }

        /// Waits until `f` gives something (or `timeout`).
        fn wait<R>(&self, timeout: Duration, mut f: impl FnMut(&mut T) -> Option<R>) -> Option<R> {
            let end = Instant::now() + timeout;
            let mut g = self.items.lock().unwrap();
            loop {
                if let Some(r) = f(&mut g) {
                    return Some(r);
                }
                let left = end.checked_duration_since(Instant::now())?;
                g = self.changed.wait_timeout(g, left).unwrap().0;
            }
        }
    }

    type Events = Arc<Watch<VecDeque<Event>>>;

    /// Takes the next event (in order) if it arrives in time.
    fn next_event(ev: &Events) -> Option<Event> {
        ev.wait(WAIT, VecDeque::pop_front)
    }

    fn expect_events(ev: &Events, want: &[Event], what: &str) {
        let got: Vec<Event> = want.iter().filter_map(|_| next_event(ev)).collect();
        if got != want {
            println!("        got {got:?}\n        want {want:?}");
        }
        check(got == want, what);
    }

    /// Nothing arrives for a moment.
    fn expect_quiet(ev: &Events, what: &str) {
        let got = ev.wait(Duration::from_millis(250), |q| q.front().cloned());
        if let Some(e) = &got {
            println!("        got {e:?}");
        }
        check(got.is_none(), what);
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Chooser {
        /// The interface is not there.
        Missing,
        /// Accepts the request and answers when told to.
        Manual,
        /// Never replies to the call.
        Hang,
    }

    /// What the pretend desktop saw and how it behaves.
    struct World {
        host: bool,
        registered: Vec<(String, String)>,
        caps: Vec<&'static str>,
        hold_notify: bool,
        held: Vec<Msg>,
        notifies: Vec<Msg>,
        closed_notes: Vec<u32>,
        next_id: u32,
        read_one: bool,
        scheme: u32,
        /// GNOME's `enable-animations`, if this desktop has it.
        animations: Option<bool>,
        chooser: Chooser,
        chooser_calls: Vec<Msg>,
        closed_requests: Vec<String>,
        shown: Vec<String>,
        signals: Vec<Msg>,
    }

    struct Mock {
        conn: Conn,
        world: Arc<Watch<World>>,
    }

    fn request_path(sender: &str, options: &Value) -> String {
        format!(
            "/org/freedesktop/portal/desktop/request/{}/{}",
            sender.trim_start_matches(':').replace('.', "_"),
            options
                .get("handle_token")
                .and_then(Value::as_str)
                .unwrap_or("t")
        )
    }

    impl Mock {
        fn start() -> Mock {
            let (conn, incoming) = Conn::session().expect("the probe needs a session bus");
            let world = Watch::new(World {
                host: true,
                registered: Vec::new(),
                caps: vec!["body", "actions", "body-markup"],
                hold_notify: false,
                held: Vec::new(),
                notifies: Vec::new(),
                closed_notes: Vec::new(),
                next_id: 77,
                read_one: false,
                scheme: 1,
                animations: None,
                chooser: Chooser::Manual,
                chooser_calls: Vec::new(),
                closed_requests: Vec::new(),
                shown: Vec::new(),
                signals: Vec::new(),
            });
            for rule in [
                format!("type='signal',interface='{ITEM}'"),
                format!("type='signal',interface='{MENU}'"),
                format!("type='signal',interface='{PLAYER}'"),
                format!("type='signal',interface='{PROPERTIES}',path='{MPRIS_PATH}'"),
                format!("type='signal',sender='{DBUS}',member='NameOwnerChanged'"),
            ] {
                conn.add_match(&rule);
            }
            let (c, w) = (conn.clone(), Arc::clone(&world));
            std::thread::spawn(move || c.run(incoming, |c, m| Mock::handle(c, &w, m)));
            Mock { conn, world }
        }

        fn handle(conn: &Conn, world: &Watch<World>, m: Msg) {
            if m.kind == Kind::Signal {
                world.update(|w| w.signals.push(m));
                return;
            }
            let unknown = || m.error_reply("org.freedesktop.DBus.Error.UnknownMethod", "no");
            let reply = world.update(|w| match (m.interface.as_str(), m.member.as_str()) {
                (WATCHER, "RegisterStatusNotifierItem") => {
                    w.registered
                        .push((m.arg_str(0).to_owned(), m.sender.clone()));
                    Some(m.reply(vec![]))
                }
                (PROPERTIES, "Get") if m.arg_str(1) == "IsStatusNotifierHostRegistered" => {
                    Some(m.reply(vec![Value::variant(Value::Bool(w.host))]))
                }
                (NOTES, "GetCapabilities") => Some(m.reply(vec![Value::strs(&w.caps)])),
                (NOTES, "Notify") => {
                    w.notifies.push(m.clone());
                    if w.hold_notify {
                        w.held.push(m.clone());
                        None
                    } else {
                        Some(m.reply(vec![Value::U32(w.next_id)]))
                    }
                }
                (NOTES, "CloseNotification") => {
                    w.closed_notes
                        .push(m.arg(0).and_then(Value::as_u32).unwrap_or(0));
                    Some(m.reply(vec![]))
                }
                ("org.freedesktop.portal.Settings", "Read")
                    if m.arg_str(1) == "enable-animations" =>
                {
                    Some(w.animations.map_or_else(unknown, |on| {
                        m.reply(vec![Value::variant(Value::variant(Value::Bool(on)))])
                    }))
                }
                ("org.freedesktop.portal.Settings", "ReadOne") if w.read_one => {
                    Some(m.reply(vec![Value::variant(Value::U32(w.scheme))]))
                }
                ("org.freedesktop.portal.Settings", "Read") => {
                    Some(m.reply(vec![Value::variant(Value::variant(Value::U32(w.scheme)))]))
                }
                ("org.freedesktop.portal.FileChooser", "OpenFile" | "SaveFile") => {
                    match w.chooser {
                        Chooser::Missing => Some(unknown()),
                        Chooser::Hang => {
                            w.chooser_calls.push(m.clone());
                            None
                        }
                        Chooser::Manual => {
                            w.chooser_calls.push(m.clone());
                            let path = request_path(&m.sender, &m.body[2]);
                            Some(m.reply(vec![Value::Path(path)]))
                        }
                    }
                }
                ("org.freedesktop.portal.Request", "Close") => {
                    w.closed_requests.push(m.path.clone());
                    Some(m.reply(vec![]))
                }
                (FILES, "ShowItems") => {
                    w.shown
                        .extend(m.body[0].str_items().into_iter().map(str::to_owned));
                    Some(m.reply(vec![]))
                }
                _ => Some(unknown()),
            });
            if let Some(r) = reply.filter(|_| !m.no_reply) {
                conn.send(r);
            }
        }

        fn call(
            &self,
            dest: &str,
            path: &str,
            iface: &str,
            member: &str,
            args: Vec<Value>,
        ) -> CallResult {
            self.conn
                .call_blocking(Msg::call(dest, path, iface, member).args(args), WAIT)
        }

        fn own(&self, name: &str) {
            let r = self.call(
                DBUS,
                DBUS_PATH,
                DBUS,
                "RequestName",
                vec![Value::str(name), Value::U32(4)],
            );
            assert_eq!(
                r.ok().and_then(|m| m.arg(0).and_then(Value::as_u32)),
                Some(1),
                "could not own {name}"
            );
        }

        fn disown(&self, name: &str) {
            let _ = self.call(DBUS, DBUS_PATH, DBUS, "ReleaseName", vec![Value::str(name)]);
        }

        fn signal(&self, path: &str, iface: &str, member: &str, args: Vec<Value>) {
            self.conn.send(Msg::signal(path, iface, member).args(args));
        }

        fn get(&self, dest: &str, path: &str, iface: &str, name: &str) -> Option<Value> {
            self.call(
                dest,
                path,
                PROPERTIES,
                "Get",
                vec![Value::str(iface), Value::str(name)],
            )
            .ok()
            .and_then(|m| m.body.into_iter().next())
        }

        /// How many signals `member` (of `iface`) arrived so far.
        fn count(&self, iface: &str, member: &str) -> usize {
            self.world.update(|w| {
                w.signals
                    .iter()
                    .filter(|m| m.interface == iface && m.member == member)
                    .count()
            })
        }

        /// Waits until `n` signals `member` arrived; false on timeout.
        fn wait_count(&self, iface: &str, member: &str, n: usize) -> bool {
            self.world
                .wait(WAIT, |w| {
                    let c = w
                        .signals
                        .iter()
                        .filter(|m| m.interface == iface && m.member == member)
                        .count();
                    (c >= n).then_some(())
                })
                .is_some()
        }

        /// Waits for Notify number `n` (from 1).
        fn notify_no(&self, n: usize) -> Option<Msg> {
            self.world.wait(WAIT, |w| w.notifies.get(n - 1).cloned())
        }

        /// Waits for file-chooser call number `n` (from 1).
        fn chooser_no(&self, n: usize) -> Option<Msg> {
            self.world
                .wait(WAIT, |w| w.chooser_calls.get(n - 1).cloned())
        }

        /// Answers a file-chooser request.
        fn respond(&self, request: &Msg, code: u32, uris: &[&str]) {
            let mut m = Msg::signal(
                &request_path(&request.sender, &request.body[2]),
                "org.freedesktop.portal.Request",
                "Response",
            )
            .args(vec![
                Value::U32(code),
                Value::vardict(vec![("uris", Value::strs(uris))]),
            ]);
            m.destination.clone_from(&request.sender);
            self.conn.send(m);
        }
    }

    fn song(state: PlayState) -> NowPlaying {
        NowPlaying {
            track: Some(TrackMeta {
                title: "Paper Boats".into(),
                artist: "The Invented".into(),
                album: "Harbour".into(),
                length: 200.0,
                path: "/music/Paper Boats #1.flac".into(),
                art: Some("/cache/thumb 1.jpg".into()),
            }),
            state,
            position: 20.0,
            volume: 0.8,
            can_next: true,
            can_prev: false,
            can_play: true,
        }
    }

    fn as_refs(v: &[String]) -> Vec<&str> {
        v.iter().map(String::as_str).collect()
    }

    /// Runs a command-line tool; `None` if it is not installed.
    fn tool(program: &str, args: &[&str]) -> Option<(bool, String)> {
        let out = Process::new(program).args(args).output().ok()?;
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        Some((out.status.success(), text.trim().to_owned()))
    }

    /// (voluntary, involuntary) context switches of the threads named
    /// `name` in this process.
    fn switches(name: &str) -> Option<(u64, u64)> {
        let mut found = None;
        for task in std::fs::read_dir("/proc/self/task").ok()?.flatten() {
            let comm = std::fs::read_to_string(task.path().join("comm")).unwrap_or_default();
            if comm.trim() != name {
                continue;
            }
            let status = std::fs::read_to_string(task.path().join("status")).ok()?;
            let field = |key: &str| {
                status
                    .lines()
                    .find_map(|l| l.strip_prefix(key))
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .unwrap_or(0)
            };
            let (v, n) = found.unwrap_or((0, 0));
            found = Some((
                v + field("voluntary_ctxt_switches:"),
                n + field("nonvoluntary_ctxt_switches:"),
            ));
        }
        found
    }

    /// A `zenity` / `kdialog` stand-in first on PATH: prints one path.
    fn install_fake_dialog_tools() -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("wp-dbus-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["zenity", "kdialog"] {
            let p = dir.join(name);
            std::fs::write(&p, "#!/bin/sh\necho '/fake/tool pick.mp3'\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = std::env::var("PATH").unwrap_or_default();
        std::env::set_var("PATH", format!("{}:{path}", dir.display()));
        dir
    }

    fn start_desktop() -> (Desktop, Events) {
        let events: Events = Watch::new(VecDeque::new());
        let sink = Arc::clone(&events);
        let config = Config {
            call_timeout: CALL_TIMEOUT,
            ..Config::default()
        };
        let d = Desktop::start(config, move |e| sink.update(|q| q.push_back(e)));
        (d, events)
    }

    fn dialog_result(ev: &Events, token: u32) -> Option<DialogResult> {
        match next_event(ev) {
            Some(Event::Dialog { token: t, result }) if t == token => Some(result),
            other => {
                println!("        got {other:?}");
                None
            }
        }
    }

    fn no_bus() {
        section("no session bus at all");
        std::env::set_var(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/wp-probe-bus",
        );
        let t = Instant::now();
        let (mut d, ev) = start_desktop();
        d.set_now_playing(&song(PlayState::Playing));
        d.notify("Title", "text");
        d.set_language(true);
        check(!d.has_tray(), "has_tray is false");
        let fell_back = Arc::new(AtomicBool::new(false));
        let f = Arc::clone(&fell_back);
        d.show_in_folder("/music/a.mp3", move || f.store(true, Ordering::SeqCst));
        check(
            fell_back.load(Ordering::SeqCst),
            "show in folder falls back at once",
        );
        check(
            d.show_dialog(1, DialogRequest::pick_folder(None, false)),
            "a dialog still starts",
        );
        check(
            dialog_result(&ev, 1) == Some(DialogResult::Picked(vec!["/fake/tool pick.mp3".into()])),
            "the dialog comes from zenity / kdialog",
        );
        expect_quiet(&ev, "no other event");
        d.shutdown();
        check(t.elapsed() < Duration::from_secs(2), "nothing blocked");
    }

    fn tray(d: &Desktop, ev: &Events, mock: &Mock) -> String {
        section("tray: StatusNotifierItem");
        mock.own(WATCHER);
        expect_events(
            ev,
            &[Event::TrayChanged(true)],
            "watcher with a host appears: the tray exists",
        );
        check(d.has_tray(), "has_tray is true");
        let (service, sender) = mock
            .world
            .update(|w| w.registered.first().cloned())
            .unwrap_or_default();
        check(
            service == sender && sender.starts_with(':'),
            "registered with its unique bus name",
        );
        let item = "/StatusNotifierItem";
        let all = mock
            .call(&sender, item, PROPERTIES, "GetAll", vec![Value::str(ITEM)])
            .ok()
            .map(|m| m.body[0].clone())
            .unwrap_or(Value::U8(0));
        check(
            all.get("Id").and_then(Value::as_str) == Some("winplayer")
                && all.get("Category").and_then(Value::as_str) == Some("ApplicationStatus")
                && all.get("Status").and_then(Value::as_str) == Some("Active"),
            "Id, Category, Status",
        );
        let pix = all.get("IconPixmap").map(Value::items).unwrap_or_default();
        let first = pix.first().map(Value::items).unwrap_or_default();
        check(
            pix.len() == 7
                && matches!(first, [Value::I32(16), Value::I32(16), Value::Bytes(b)] if b.len() == 1024),
            "IconPixmap carries the app icon (7 sizes, ARGB)",
        );
        check(
            all.get("Menu").and_then(Value::as_str) == Some("/MenuBar")
                && all.get("ItemIsMenu").and_then(Value::as_bool) == Some(false),
            "Menu points at the dbusmenu object",
        );
        let tip = |m: &Mock| {
            m.get(&sender, item, ITEM, "ToolTip")
                .and_then(|v| v.items().get(2).and_then(Value::as_str).map(str::to_owned))
        };
        check(
            tip(mock).as_deref() == Some("WinPlayer"),
            "idle tooltip is WinPlayer",
        );

        let xy = || vec![Value::I32(3), Value::I32(4)];
        let _ = mock.call(&sender, item, ITEM, "Activate", xy());
        expect_events(
            ev,
            &[Event::Command(Command::ShowWindow)],
            "Activate (left click) -> ShowWindow",
        );
        let _ = mock.call(&sender, item, ITEM, "SecondaryActivate", xy());
        expect_events(
            ev,
            &[Event::Command(Command::PlayPause)],
            "SecondaryActivate (middle click) -> PlayPause",
        );
        let _ = mock.call(&sender, item, ITEM, "ContextMenu", xy());
        expect_events(
            ev,
            &[Event::TrayMenu { x: 3, y: 4 }],
            "ContextMenu -> TrayMenu",
        );
        let scroll = |delta: i32, o: &str| {
            let _ = mock.call(
                &sender,
                item,
                ITEM,
                "Scroll",
                vec![Value::I32(delta), Value::str(o)],
            );
        };
        scroll(120, "vertical");
        expect_events(
            ev,
            &[Event::Command(Command::VolumeUp)],
            "Scroll +120 (Qt notch up) -> VolumeUp",
        );
        scroll(-240, "Vertical");
        expect_events(
            ev,
            &[
                Event::Command(Command::VolumeDown),
                Event::Command(Command::VolumeDown),
            ],
            "Scroll -240 -> two VolumeDown",
        );
        scroll(40, "vertical");
        scroll(40, "vertical");
        expect_quiet(ev, "two thirds of a notch: nothing yet");
        scroll(40, "vertical");
        expect_events(
            ev,
            &[Event::Command(Command::VolumeUp)],
            "the third third completes the notch",
        );
        scroll(-1, "vertical");
        expect_events(
            ev,
            &[Event::Command(Command::VolumeUp)],
            "Scroll -1 (GTK step up) -> VolumeUp",
        );
        scroll(120, "horizontal");
        expect_quiet(ev, "horizontal scroll is ignored");

        section("tray: menu (dbusmenu)");
        let menu = "/MenuBar";
        let labels = |m: &Mock| -> Vec<String> {
            let r = m.call(
                &sender,
                menu,
                MENU,
                "GetLayout",
                vec![Value::I32(0), Value::I32(-1), Value::strs::<&str>(&[])],
            );
            let Ok(r) = r else { return Vec::new() };
            r.body[1].items()[2]
                .items()
                .iter()
                .map(|c| {
                    let p = &c.items()[1];
                    p.get("label")
                        .or(p.get("type"))
                        .and_then(Value::as_str)
                        .unwrap_or("?")
                        .to_owned()
                })
                .collect()
        };
        check(
            labels(mock)
                == [
                    "Play",
                    "Previous",
                    "Next",
                    "separator",
                    "Show WinPlayer",
                    "separator",
                    "Exit",
                ],
            "layout mirrors the Windows tray menu",
        );
        for (id, cmd) in [
            (1, Command::PlayPause),
            (2, Command::Prev),
            (3, Command::Next),
            (5, Command::ShowWindow),
            (7, Command::Exit),
        ] {
            let _ = mock.call(
                &sender,
                menu,
                MENU,
                "Event",
                vec![
                    Value::I32(id),
                    Value::str("clicked"),
                    Value::variant(Value::I32(0)),
                    Value::U32(0),
                ],
            );
            expect_events(
                ev,
                &[Event::Command(cmd)],
                &format!("menu item {id} -> {cmd:?}"),
            );
        }

        section("tray: follows the player");
        let (tips, layouts) = (
            mock.count(ITEM, "NewToolTip"),
            mock.count(MENU, "LayoutUpdated"),
        );
        d.set_now_playing(&song(PlayState::Playing));
        check(
            mock.wait_count(ITEM, "NewToolTip", tips + 1)
                && mock.wait_count(MENU, "LayoutUpdated", layouts + 1),
            "NewToolTip and LayoutUpdated are signalled",
        );
        check(
            tip(mock).as_deref() == Some("Paper Boats \u{2013} The Invented"),
            "tooltip is title \u{2013} artist",
        );
        check(
            labels(mock).first().map(String::as_str) == Some("Pause"),
            "the menu says Pause while playing",
        );
        d.set_now_playing(&song(PlayState::Playing));
        d.set_language(true);
        check(
            mock.wait_count(MENU, "LayoutUpdated", layouts + 2),
            "language change updates the menu",
        );
        check(
            labels(mock).get(4).map(String::as_str) == Some("显示 WinPlayer"),
            "Chinese labels",
        );
        d.set_language(false);
        std::thread::sleep(Duration::from_millis(150));
        check(
            mock.count(ITEM, "NewToolTip") == tips + 1
                && mock.count(MENU, "LayoutUpdated") == layouts + 3,
            "an unchanged state signals nothing",
        );

        section("tray: watcher and host come and go");
        mock.world.update(|w| w.host = false);
        mock.signal(
            "/StatusNotifierWatcher",
            WATCHER,
            "StatusNotifierHostUnregistered",
            vec![],
        );
        expect_events(
            ev,
            &[Event::TrayChanged(false)],
            "the host unregisters: no tray",
        );
        check(!d.has_tray(), "has_tray is false without a host");
        mock.world.update(|w| w.host = true);
        mock.signal(
            "/StatusNotifierWatcher",
            WATCHER,
            "StatusNotifierHostRegistered",
            vec![],
        );
        expect_events(
            ev,
            &[Event::TrayChanged(true)],
            "a host registers: tray again",
        );
        mock.disown(WATCHER);
        expect_events(
            ev,
            &[Event::TrayChanged(false)],
            "the watcher disappears: no tray",
        );
        mock.own(WATCHER);
        expect_events(
            ev,
            &[Event::TrayChanged(true)],
            "the watcher reappears: re-registered",
        );
        check(
            mock.world.update(|w| w.registered.len()) == 2,
            "exactly one new registration",
        );
        sender
    }

    fn notifications(d: &Desktop, ev: &Events, mock: &Mock) {
        section("notifications");
        let t = Instant::now();
        d.notify("Nobody", "is listening");
        check(
            t.elapsed() < Duration::from_millis(100),
            "no notification service: notify returns at once",
        );
        expect_quiet(ev, "and nothing happens");
        mock.own(NOTES);
        d.notify("Paper Boats", "The Invented \u{b7} R&B <Harbour>");
        let n = mock.notify_no(1);
        let ok = n.as_ref().is_some_and(|m| {
            let hints = &m.body[6];
            m.arg_str(0) == "WinPlayer"
                && m.body[1] == Value::U32(0)
                && m.arg_str(3) == "Paper Boats"
                && m.arg_str(4) == "The Invented \u{b7} R&amp;B &lt;Harbour&gt;"
                && m.body[5].str_items() == ["default", "Show WinPlayer"]
                && hints.get("transient").and_then(Value::as_bool) == Some(true)
                && hints.get("suppress-sound").and_then(Value::as_bool) == Some(true)
                && hints.get("urgency").map(Value::unwrap_variant) == Some(&Value::U8(1))
                && hints.get("image-data").map(|i| i.items()[0].clone()) == Some(Value::I32(48))
                && m.body[7] == Value::I32(-1)
        });
        if !ok {
            println!("        got {n:?}");
        }
        check(
            ok,
            "Notify: summary, escaped body, default action, transient, silent, app icon",
        );

        // Quick skips: the service is slow to answer the first one.
        std::thread::sleep(Duration::from_millis(100));
        mock.world.update(|w| w.hold_notify = true);
        d.notify("Skip 1", "a");
        let first = mock.notify_no(2);
        d.notify("Skip 2", "b");
        d.notify("Skip 3", "c");
        std::thread::sleep(Duration::from_millis(150));
        check(
            mock.world.update(|w| w.notifies.len()) == 2,
            "while one Notify is unanswered no other is sent",
        );
        check(
            first.as_ref().is_some_and(|m| m.body[1] == Value::U32(77)),
            "the next notice replaces the one on screen (replaces_id)",
        );
        mock.world.update(|w| w.hold_notify = false);
        let held = mock.world.update(|w| std::mem::take(&mut w.held));
        for m in &held {
            mock.conn.send(m.reply(vec![Value::U32(77)]));
        }
        let last = mock.notify_no(3);
        check(
            last.as_ref()
                .is_some_and(|m| m.arg_str(3) == "Skip 3" && m.body[1] == Value::U32(77)),
            "then only the newest is shown, replacing again",
        );
        std::thread::sleep(Duration::from_millis(150));
        check(
            mock.world.update(|w| w.notifies.len()) == 3,
            "the skipped one was never sent",
        );

        let path = "/org/freedesktop/Notifications";
        mock.signal(
            path,
            NOTES,
            "ActionInvoked",
            vec![Value::U32(12), Value::str("default")],
        );
        expect_quiet(ev, "another app's notification is not ours");
        mock.signal(
            path,
            NOTES,
            "ActionInvoked",
            vec![Value::U32(77), Value::str("default")],
        );
        expect_events(
            ev,
            &[Event::Command(Command::ShowWindow)],
            "default action -> ShowWindow",
        );
        mock.signal(
            path,
            NOTES,
            "NotificationClosed",
            vec![Value::U32(77), Value::U32(2)],
        );
        std::thread::sleep(Duration::from_millis(100));
        d.notify("After close", "x");
        check(
            mock.notify_no(4)
                .is_some_and(|m| m.body[1] == Value::U32(0)),
            "after it was closed the next one is new",
        );
    }

    fn portal(d: &Desktop, ev: &Events, mock: &Mock) {
        section("portal: colour scheme");
        check(
            format!("{:?}", d.color_scheme()) == "NoPreference",
            "no portal: no preference",
        );
        mock.own(PORTAL);
        let scheme = |ev: &Events| match next_event(ev) {
            Some(Event::ColorScheme(s)) => format!("{s:?}"),
            other => format!("{other:?}"),
        };
        check(
            scheme(ev) == "Dark",
            "portal appears (old one, Read only): dark is read",
        );
        check(
            format!("{:?}", d.color_scheme()) == "Dark",
            "color_scheme() is Dark",
        );
        let changed = |key: &str, v: u32| {
            mock.signal(
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.Settings",
                "SettingChanged",
                vec![
                    Value::str("org.freedesktop.appearance"),
                    Value::str(key),
                    Value::variant(Value::U32(v)),
                ],
            );
        };
        changed("accent-color", 2);
        expect_quiet(ev, "another setting is ignored");
        changed("color-scheme", 2);
        check(scheme(ev) == "Light", "SettingChanged -> light");
        changed("color-scheme", 2);
        expect_quiet(ev, "the same value again is not an event");

        section("portal: file dialogs");
        let t = Instant::now();
        let started = d.show_dialog(
            1,
            DialogRequest::open_audio_files(Some("/tmp"), false).with_parent(0x2a),
        );
        check(
            started && t.elapsed() < Duration::from_millis(100),
            "show_dialog returns at once",
        );
        let call = mock.chooser_no(1);
        let ok = call.as_ref().is_some_and(|m| {
            let o = &m.body[2];
            m.member == "OpenFile"
                && m.arg_str(0) == "x11:2a"
                && m.arg_str(1) == "Open music files"
                && o.get("multiple").and_then(Value::as_bool) == Some(true)
                && o.get("filters").is_some_and(|f| f.items().len() == 2)
                && o.get("current_folder").map(Value::unwrap_variant)
                    == Some(&Value::Bytes(b"/tmp\0".to_vec()))
        });
        check(
            ok,
            "OpenFile: parent window, title, multiple, filters, folder",
        );
        check(
            !d.show_dialog(2, DialogRequest::pick_folder(None, false)),
            "a second dialog is refused meanwhile",
        );
        if let Some(c) = &call {
            mock.respond(
                c,
                0,
                &[
                    "file:///m/a%20b.mp3",
                    "file:///m/%E6%AD%8C.flac",
                    "https://x/y",
                ],
            );
        }
        check(
            dialog_result(ev, 1)
                == Some(DialogResult::Picked(vec![
                    "/m/a b.mp3".into(),
                    "/m/歌.flac".into(),
                ])),
            "the chosen files come back as paths",
        );

        d.show_dialog(
            3,
            DialogRequest::save_playlist_file(None, "Road: mix", false),
        );
        let call = mock.chooser_no(2);
        check(
            call.as_ref().is_some_and(|m| {
                m.member == "SaveFile"
                    && m.body[2].get("current_name").and_then(Value::as_str)
                        == Some("Road_ mix.m3u8")
            }),
            "SaveFile suggests a safe file name",
        );
        if let Some(c) = &call {
            mock.respond(c, 0, &["file:///home/u/Road"]);
        }
        check(
            dialog_result(ev, 3) == Some(DialogResult::Picked(vec!["/home/u/Road.m3u8".into()])),
            "a saved name without extension gets .m3u8",
        );

        d.show_dialog(4, DialogRequest::pick_folder(None, true));
        let call = mock.chooser_no(3);
        check(
            call.as_ref().is_some_and(|m| {
                m.body[2].get("directory").and_then(Value::as_bool) == Some(true)
                    && m.arg_str(1) == "添加音乐文件夹"
            }),
            "folder dialog asks for a directory",
        );
        if let Some(c) = &call {
            mock.respond(c, 1, &[]);
        }
        check(
            dialog_result(ev, 4) == Some(DialogResult::Cancelled),
            "cancel is Cancelled, without a fallback",
        );

        mock.world.update(|w| w.chooser = Chooser::Missing);
        d.show_dialog(5, DialogRequest::open_playlist_files(None, false));
        check(
            dialog_result(ev, 5) == Some(DialogResult::Picked(vec!["/fake/tool pick.mp3".into()])),
            "portal without a file chooser: zenity / kdialog",
        );

        mock.world.update(|w| w.chooser = Chooser::Hang);
        let t = Instant::now();
        d.show_dialog(6, DialogRequest::open_playlist_files(None, false));
        let r = dialog_result(ev, 6);
        let took = t.elapsed();
        check(
            r == Some(DialogResult::Picked(vec!["/fake/tool pick.mp3".into()]))
                && took >= CALL_TIMEOUT
                && took < CALL_TIMEOUT + Duration::from_secs(1),
            "portal that never answers: fallback after the timeout",
        );
        let closed = mock
            .world
            .wait(WAIT, |w| w.closed_requests.first().cloned());
        check(
            closed.is_some_and(|p| p.ends_with("/winplayer5")),
            "and the abandoned request is closed",
        );

        mock.world.update(|w| w.chooser = Chooser::Manual);
        d.show_dialog(7, DialogRequest::pick_folder(None, false));
        let n = mock.world.update(|w| w.chooser_calls.len());
        check(mock.chooser_no(n.max(5)).is_some(), "a dialog is open");
        mock.disown(PORTAL);
        check(
            dialog_result(ev, 7) == Some(DialogResult::Cancelled),
            "the portal dies under an open dialog: Cancelled",
        );
        mock.own(PORTAL);
        check(
            matches!(next_event(ev), Some(Event::ColorScheme(_))),
            "a new portal is read again",
        );
        mock.disown(PORTAL);
        mock.world.update(|w| w.animations = Some(false));
        mock.own(PORTAL);
        check(
            matches!(next_event(ev), Some(Event::LessMotion(true))),
            "GNOME's animations are off: less motion",
        );
        mock.world.update(|w| w.animations = None);
    }

    fn file_manager(d: &Desktop, mock: &Mock) {
        section("show in folder");
        let fell_back = Arc::new(AtomicBool::new(false));
        let f = Arc::clone(&fell_back);
        d.show_in_folder("/music/a b.mp3", move || f.store(true, Ordering::SeqCst));
        std::thread::sleep(Duration::from_millis(300));
        check(
            fell_back.load(Ordering::SeqCst),
            "no file manager service: the fallback runs",
        );
        mock.own(FILES);
        let f = Arc::clone(&fell_back);
        fell_back.store(false, Ordering::SeqCst);
        d.show_in_folder("/music/a b.mp3", move || f.store(true, Ordering::SeqCst));
        let shown = mock.world.wait(WAIT, |w| w.shown.first().cloned());
        check(
            shown.as_deref() == Some("file:///music/a%20b.mp3"),
            "ShowItems gets the file's URI",
        );
        std::thread::sleep(Duration::from_millis(100));
        check(
            !fell_back.load(Ordering::SeqCst),
            "and the fallback does not run",
        );
    }

    fn mpris(d: &Desktop, ev: &Events, mock: &Mock) {
        section("MPRIS, driven by external tools");
        let changes = |m: &Mock| m.count(PROPERTIES, "PropertiesChanged");
        d.set_now_playing(&NowPlaying::default());
        std::thread::sleep(Duration::from_millis(150));
        let before = changes(mock);
        d.set_now_playing(&song(PlayState::Playing));
        check(
            mock.wait_count(PROPERTIES, "PropertiesChanged", before + 1),
            "a new track is announced",
        );
        d.set_now_playing(&song(PlayState::Playing));
        let mut later = song(PlayState::Playing);
        later.position = 20.3;
        d.set_now_playing(&later);
        std::thread::sleep(Duration::from_millis(200));
        check(
            changes(mock) == before + 1,
            "PropertiesChanged once per change (repeats and position ticks: none)",
        );
        d.set_now_playing(&song(PlayState::Paused));
        mock.wait_count(PROPERTIES, "PropertiesChanged", before + 2);
        let last = mock.world.update(|w| {
            w.signals
                .iter()
                .rev()
                .find(|m| m.member == "PropertiesChanged")
                .cloned()
        });
        let only_status = last.is_some_and(|m| {
            m.arg_str(0) == PLAYER
                && matches!(&m.body[1], Value::Dict(_, _, e) if e.len() == 1)
                && m.body[1].get("PlaybackStatus").and_then(Value::as_str) == Some("Paused")
        });
        check(
            only_status && changes(mock) == before + 2,
            "pausing signals PlaybackStatus alone",
        );
        d.set_now_playing(&song(PlayState::Playing));
        mock.wait_count(PROPERTIES, "PropertiesChanged", before + 3);

        let mut ran = 0;
        let mut run = |program: &str, args: &[&str]| -> Option<String> {
            match tool(program, args) {
                Some((true, out)) => {
                    ran += 1;
                    Some(out)
                }
                Some((false, out)) => {
                    check(
                        false,
                        &format!("{program} {} failed: {out}", args.join(" ")),
                    );
                    None
                }
                None => {
                    println!("  skip  {program} is not installed");
                    None
                }
            }
        };

        if run(
            "busctl",
            &["--user", "call", MPRIS, MPRIS_PATH, PLAYER, "PlayPause"],
        )
        .is_some()
        {
            expect_events(
                ev,
                &[Event::Command(Command::PlayPause)],
                "busctl call PlayPause -> PlayPause",
            );
        }
        let dest = format!("--dest={MPRIS}");
        if run(
            "dbus-send",
            &[
                "--session",
                "--print-reply",
                &dest,
                MPRIS_PATH,
                &format!("{PLAYER}.Next"),
            ],
        )
        .is_some()
        {
            expect_events(
                ev,
                &[Event::Command(Command::Next)],
                "dbus-send Next -> Next",
            );
        }
        let gdbus = |method: &str, args: &[&str]| {
            let mut a = vec![
                "call",
                "--session",
                "--dest",
                MPRIS,
                "--object-path",
                MPRIS_PATH,
                "--method",
                method,
            ];
            a.extend_from_slice(args);
            a.into_iter().map(str::to_owned).collect::<Vec<_>>()
        };
        let a = gdbus(&format!("{PLAYER}.Previous"), &[]);
        if run("gdbus", &as_refs(&a)).is_some() {
            expect_events(
                ev,
                &[Event::Command(Command::Prev)],
                "gdbus call Previous -> Prev",
            );
        }
        let a = gdbus("org.freedesktop.DBus.Properties.Get", &[PLAYER, "Metadata"]);
        if let Some(out) = run("gdbus", &as_refs(&a)) {
            check(
                out.contains("'xesam:title': <'Paper Boats'>")
                    && out.contains("'xesam:artist': <['The Invented']>")
                    && out.contains("'xesam:album': <'Harbour'>")
                    && out.contains("'mpris:length': <int64 200000000>")
                    && out.contains("'mpris:artUrl': <'file:///cache/thumb%201.jpg'>")
                    && out.contains("'xesam:url': <'file:///music/Paper%20Boats%20%231.flac'>")
                    && out.contains("'mpris:trackid': <objectpath '/org/winplayer/track/"),
                "gdbus reads Metadata: title, artist, album, length, art, url, track id",
            );
        }
        let a = gdbus("org.freedesktop.DBus.Properties.Get", &[PLAYER, "Position"]);
        if let Some(out) = run("gdbus", &as_refs(&a)) {
            let micros: i64 = out
                .trim_matches(|c: char| !c.is_ascii_digit())
                .rsplit(' ')
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(-1);
            check(
                (20_000_000..23_000_000).contains(&micros),
                &format!("Position is computed on demand ({micros} us)"),
            );
        }
        if let Some(out) = run(
            "busctl",
            &[
                "--user",
                "get-property",
                MPRIS,
                MPRIS_PATH,
                PLAYER,
                "PlaybackStatus",
                "Volume",
                "CanGoNext",
                "CanGoPrevious",
                "CanSeek",
            ],
        ) {
            let lines: Vec<&str> = out.lines().collect();
            check(
                lines.len() == 5
                    && lines[0] == "s \"Playing\""
                    && lines[1].starts_with("d 0.8")
                    && lines[2..] == ["b true", "b false", "b true"],
                "busctl reads PlaybackStatus, Volume, CanGoNext, CanGoPrevious, CanSeek",
            );
        }
        for path in ["/StatusNotifierItem", "/MenuBar", MPRIS_PATH] {
            if let Some(out) = run("busctl", &["--user", "introspect", MPRIS, path]) {
                let member = match path {
                    "/StatusNotifierItem" => "IconPixmap",
                    "/MenuBar" => "GetLayout",
                    _ => "PlaybackStatus",
                };
                check(
                    out.contains(member),
                    &format!("busctl introspect {path} (XML and every property decode)"),
                );
            }
        }
        if let Some(out) = run(
            "busctl",
            &[
                "--user",
                "call",
                MPRIS,
                MPRIS_PATH,
                PLAYER,
                "OpenUri",
                "s",
                "file:///m/new%20song.mp3",
            ],
        ) {
            let _ = out;
            expect_events(
                ev,
                &[Event::Open(vec!["/m/new song.mp3".into()])],
                "OpenUri -> Open",
            );
        }
        if run(
            "busctl",
            &[
                "--user",
                "call",
                MPRIS,
                MPRIS_PATH,
                "org.mpris.MediaPlayer2",
                "Raise",
            ],
        )
        .is_some()
        {
            expect_events(
                ev,
                &[Event::Command(Command::ShowWindow)],
                "Raise -> ShowWindow",
            );
        }

        let pc = |args: &[&str]| {
            let mut a = vec!["-p", "winplayer"];
            a.extend_from_slice(args);
            a.into_iter().map(str::to_owned).collect::<Vec<_>>()
        };
        if let Some(out) = run("playerctl", &as_refs(&pc(&["status"]))) {
            check(out == "Playing", "playerctl status");
            let fmt = "{{title}}|{{artist}}|{{album}}|{{mpris:length}}|{{mpris:artUrl}}";
            let out = run("playerctl", &as_refs(&pc(&["metadata", "--format", fmt])));
            check(
                out.as_deref()
                    == Some(
                        "Paper Boats|The Invented|Harbour|200000000|file:///cache/thumb%201.jpg",
                    ),
                "playerctl metadata",
            );
            for (verb, cmd) in [
                ("play-pause", Command::PlayPause),
                ("play", Command::Play),
                ("pause", Command::Pause),
                ("stop", Command::Stop),
                ("next", Command::Next),
            ] {
                run("playerctl", &as_refs(&pc(&[verb])));
                expect_events(
                    ev,
                    &[Event::Command(cmd)],
                    &format!("playerctl {verb} -> {cmd:?}"),
                );
            }
            run("playerctl", &as_refs(&pc(&["volume", "0.3"])));
            let got = next_event(ev);
            check(
                matches!(got, Some(Event::SetVolume(v)) if (v - 0.3).abs() < 1e-6),
                "playerctl volume 0.3 -> SetVolume",
            );
            run("playerctl", &as_refs(&pc(&["position", "30"])));
            expect_events(
                ev,
                &[Event::SeekTo(30.0)],
                "playerctl position 30 (SetPosition) -> SeekTo",
            );
            run("playerctl", &as_refs(&pc(&["position", "5+"])));
            let got = next_event(ev);
            check(
                matches!(got, Some(Event::SeekTo(s)) if (25.0..29.0).contains(&s)),
                "playerctl position 5+ (Seek) -> SeekTo from the current position",
            );
        }
        let seeks = mock.count(PLAYER, "Seeked");
        d.seeked(90.0);
        check(
            mock.wait_count(PLAYER, "Seeked", seeks + 1),
            "a seek is announced with Seeked",
        );
        check(ran > 0, "at least one external tool was available");
    }

    fn idle(ev: &Events) {
        section("idle");
        while ev
            .wait(Duration::from_millis(300), VecDeque::pop_front)
            .is_some()
        {}
        let before = switches("wp-dbus");
        std::thread::sleep(Duration::from_secs(3));
        let after = switches("wp-dbus");
        match (before, after) {
            (Some(b), Some(a)) => check(
                a == b,
                &format!(
                    "the wp-dbus thread did not wake once in 3 s (context switches {b:?} -> {a:?})"
                ),
            ),
            _ => check(false, "the wp-dbus thread was not found"),
        }
    }

    fn with_bus() {
        section("empty bus: no watcher, no notification service, no portal");
        let mock = Mock::start();
        let t = Instant::now();
        let (mut d, ev) = start_desktop();
        check(
            t.elapsed() < Duration::from_millis(100),
            "start returns at once",
        );
        let mpris_up = mock.world.wait(WAIT, |w| {
            w.signals
                .iter()
                .any(|m| m.member == "NameOwnerChanged" && m.arg_str(0) == MPRIS)
                .then_some(())
        });
        check(mpris_up.is_some(), "the MPRIS name is taken");
        expect_quiet(&ev, "no event (no tray, no colour scheme)");
        check(!d.has_tray(), "has_tray is false");

        let sender = tray(&d, &ev, &mock);
        notifications(&d, &ev, &mock);
        portal(&d, &ev, &mock);
        file_manager(&d, &mock);
        mpris(&d, &ev, &mock);
        idle(&ev);

        section("shutdown");
        let t = Instant::now();
        d.shutdown();
        check(
            t.elapsed() < Duration::from_millis(500),
            "shutdown is quick",
        );
        let gone = mock.world.wait(WAIT, |w| {
            w.signals
                .iter()
                .any(|m| {
                    m.member == "NameOwnerChanged"
                        && m.arg_str(0) == sender
                        && m.arg_str(2).is_empty()
                })
                .then_some(())
        });
        check(
            gone.is_some(),
            "the connection (tray item, MPRIS name) is gone from the bus",
        );
        check(
            mock.world.update(|w| w.closed_notes.clone()) == [77],
            "the notification on screen was closed",
        );
        expect_quiet(&ev, "no event after shutdown");
    }

    pub fn main() {
        let dir = install_fake_dialog_tools();
        std::env::remove_var("XDG_CURRENT_DESKTOP");
        if std::env::args().any(|a| a == "--no-bus") {
            no_bus();
        } else {
            with_bus();
        }
        let _ = std::fs::remove_dir_all(dir);
        let (passed, failed) = (
            PASSED.load(Ordering::Relaxed),
            FAILED.load(Ordering::Relaxed),
        );
        println!("\n{passed} checks passed, {failed} failed");
        if failed != 0 {
            std::process::exit(1);
        }
    }
}
