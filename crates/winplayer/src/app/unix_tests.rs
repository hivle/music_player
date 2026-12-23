//! The sink on a [`HeadlessLoop`]: the tests of `app::win`, plus what only
//! this host has. No session bus is needed and nothing appears on one.

use super::*;
use crate::app::testutil::{write_wav, TempDir};
use crate::app::{AppConfig, ListRef, POSITION_TICK_MS, VOLUME_STEP};
use wp_audio::engine::EngineOptions;

/// Stands in for the UI: keeps what the host asked for, for the test to
/// look at and answer.
#[derive(Default, Clone)]
struct FakeUi(Rc<RefCell<Vec<UiRequest>>>);

impl FakeUi {
    fn install(sink: &Sink) -> FakeUi {
        let ui = FakeUi::default();
        let list = Rc::clone(&ui.0);
        sink.set_ui(move |r| list.borrow_mut().push(r));
        ui
    }

    /// The one question or message on screen.
    fn confirm(&self) -> Confirm {
        match self.0.borrow_mut().pop() {
            Some(UiRequest::Confirm(c)) => c,
            other => panic!("{other:?}"),
        }
    }

    fn is_empty(&self) -> bool {
        self.0.borrow().is_empty()
    }
}

struct Fx {
    lp: Arc<HeadlessLoop>,
    sink: Sink,
    app: Rc<RefCell<App>>,
    ui: FakeUi,
    /// Every batch the subscriber got.
    batches: Rc<RefCell<Vec<Vec<AppEvent>>>>,
    /// The App could be borrowed each time the subscriber ran.
    free: Rc<Cell<bool>>,
}

fn fixture(data: &str, music: Option<&str>) -> Fx {
    let lp = HeadlessLoop::new();
    let sink = Sink::with_loop(Arc::clone(&lp) as Arc<dyn EventLoop>);
    let mut cfg = AppConfig::new(data, EngineOptions::offline(8000));
    cfg.default_music_folder = music.map(str::to_owned);
    let app = Rc::new(RefCell::new(App::new(cfg, sink.host())));
    sink.attach(&app);
    let batches = Rc::new(RefCell::new(Vec::new()));
    let free = Rc::new(Cell::new(true));
    {
        let (b, f, a) = (Rc::clone(&batches), Rc::clone(&free), Rc::downgrade(&app));
        sink.subscribe(move |ev| {
            if a.upgrade().is_some_and(|a| a.try_borrow_mut().is_err()) {
                f.set(false);
            }
            b.borrow_mut().push(ev.to_vec());
        });
    }
    let ui = FakeUi::install(&sink);
    Fx {
        lp,
        sink,
        app,
        ui,
        batches,
        free,
    }
}

impl Fx {
    fn pump_until(&self, what: &str, mut done: impl FnMut(&Fx) -> bool) {
        let end = Instant::now() + Duration::from_secs(15);
        while !done(self) {
            assert!(
                Instant::now() < end,
                "timed out waiting for {what}: {:?}",
                self.batches.borrow()
            );
            self.lp.run_for(Some(Duration::from_millis(5)));
        }
    }

    /// Runs the loop for `ms`; its code if it ended.
    fn pump_for(&self, ms: u64) -> Option<i32> {
        self.lp.run_for(Some(Duration::from_millis(ms)))
    }

    fn events(&self) -> Vec<AppEvent> {
        self.batches.borrow().iter().flatten().cloned().collect()
    }

    fn saw(&self, e: &AppEvent) -> bool {
        self.events().contains(e)
    }

    fn render(&self, seconds: f64) {
        let app = self.app.borrow();
        let e = app.engine.as_ref().unwrap();
        let mut buf = vec![0f32; 2 * 512];
        for _ in 0..(seconds * 8000.0 / 512.0).ceil() as usize {
            e.render_offline(&mut buf);
        }
        e.render_offline(&mut []);
    }

    /// As if the desktop had sent it (from its thread).
    fn desktop(&self, e: platform::Event) {
        self.sink.inner.remote.send(Msg::Desktop(e));
    }

    /// The desktop integration without anything visible.
    fn quiet_shell(&self) {
        self.sink.init_shell_with(
            WinId::from_raw(0),
            platform::Config {
                tray: false,
                #[cfg(target_os = "linux")]
                mpris: false,
                #[cfg(target_os = "macos")]
                media: false,
                ..platform::Config::default()
            },
        );
    }

    fn title(&self) -> Option<String> {
        let a = self.app.borrow();
        a.now_playing()
            .map(|t| crate::app::track_title(t).to_owned())
    }

    fn start(&self, args: &[String]) {
        self.sink.with_app(|a| a.start(args)).unwrap();
    }
}

fn songs(tmp: &TempDir) -> String {
    let m = tmp.path("Music");
    for f in ["Alpha/01 Dawn.wav", "Alpha/02 Noon.wav", "Beta/01 Dusk.wav"] {
        write_wav(&paths::join(&m, f), 0.4, 8000);
    }
    m
}

fn alpha(m: &str) -> Vec<String> {
    vec![
        paths::join(m, "Alpha/01 Dawn.wav"),
        paths::join(m, "Alpha/02 Noon.wav"),
    ]
}

#[test]
fn workers_wake_the_app_through_the_loop() {
    let tmp = TempDir::new("usink_wakes");
    let m = songs(&tmp);
    let f = fixture(&tmp.path("data"), Some(&m));
    f.start(&[]);
    f.pump_until("scan", |f| {
        let a = f.app.borrow();
        a.library().tracks().len() == 3 && !a.scan_status().scanning
    });
    assert!(f.saw(&AppEvent::LibraryChanged));
    f.sink.with_app(|a| a.open_paths(&alpha(&m)[..1])).unwrap();
    assert!(f.saw(&AppEvent::TrackChanged));
    f.render(0.1);
    f.pump_until("history", |f| f.app.borrow().history().list().len() == 1);
    assert!(f.saw(&AppEvent::PlaylistContent(ListRef::History)));
    f.pump_until("lyrics", |f| !f.app.borrow().lyrics_loading());
    assert!(f.free.get(), "a subscriber ran while the App was borrowed");
    // The history is saved 2 s later by a one-shot; then nothing runs.
    f.pump_until("the save", |f| {
        lock(&f.sink.inner.timers.shared.0).armed.is_empty()
    });
    f.pump_for(50);
    let jobs = f.lp.jobs_run();
    f.pump_for(300);
    assert_eq!(f.lp.jobs_run(), jobs, "an idle app wakes");
}

#[test]
fn the_position_timer_ticks_only_while_visible() {
    let tmp = TempDir::new("usink_timer");
    let m = songs(&tmp);
    let f = fixture(&tmp.path("data"), None);
    f.start(&[]);
    f.sink.with_app(|a| a.open_paths(&alpha(&m))).unwrap();
    let ticks = |f: &Fx| {
        f.events()
            .iter()
            .filter(|e| matches!(e, AppEvent::Position { .. }))
            .count()
    };
    f.pump_for(50);
    let hidden = ticks(&f);
    f.pump_for(2 * u64::from(POSITION_TICK_MS) + 100);
    assert_eq!(ticks(&f), hidden, "no ticks while hidden");
    f.sink.with_app(|a| a.set_ui_visible(true)).unwrap();
    let shown = ticks(&f);
    f.pump_until("two ticks", |f| ticks(f) >= shown + 2);
    f.sink.with_app(|a| a.set_ui_visible(false)).unwrap();
    f.pump_for(30);
    let after = ticks(&f);
    f.pump_for(2 * u64::from(POSITION_TICK_MS) + 100);
    assert_eq!(ticks(&f), after, "the timer was stopped");
}

#[test]
fn timers_coalesce_restart_and_stop() {
    let tmp = TempDir::new("usink_timers");
    let f = fixture(&tmp.path("data"), None);
    let t = &f.sink.inner.timers;
    let key = TimerKey::App(Timer::Position);
    let period = Duration::from_millis(10);
    // A busy UI thread finds one tick waiting, not many.
    t.set(key, Some(period));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(lock(&f.lp.q).jobs.len(), 1);
    // Restarted while its tick waits: the old tick does not count.
    t.set(key, Some(Duration::from_secs(60)));
    f.pump_for(20);
    assert!(lock(&t.shared.0).armed[0].due.is_some());
    // Stopped while its tick waits: not delivered, and it stays stopped.
    t.set(key, Some(period));
    std::thread::sleep(Duration::from_millis(50));
    t.set(key, None);
    f.pump_for(50);
    assert!(lock(&t.shared.0).armed.is_empty());
    // It repeats until then.
    t.set(key, Some(period));
    let jobs = f.lp.jobs_run();
    f.pump_until("ticks", |f| f.lp.jobs_run() >= jobs + 4);
}

#[test]
fn events_are_never_delivered_reentrantly() {
    let tmp = TempDir::new("usink_reentrant");
    let f = fixture(&tmp.path("data"), None);
    let depth = Rc::new(Cell::new((0u32, 0u32)));
    let order = Rc::new(RefCell::new(Vec::<String>::new()));
    let reacted = Rc::new(Cell::new(false));
    {
        let (d, o, r) = (Rc::clone(&depth), Rc::clone(&order), Rc::clone(&reacted));
        let inner = Rc::downgrade(&f.sink.inner);
        f.sink.subscribe(move |ev| {
            let now = d.get().0 + 1;
            d.set((now, d.get().1.max(now)));
            o.borrow_mut().push(format!("begin {ev:?}"));
            if ev.contains(&AppEvent::VolumeChanged) && !r.replace(true) {
                let i = inner.upgrade().unwrap();
                i.with_app(|a| a.set_muted(false)).unwrap();
                i.with_app(|a| a.set_shuffle(true)).unwrap();
            }
            o.borrow_mut().push(format!("end {ev:?}"));
            d.set((d.get().0 - 1, d.get().1));
        });
    }
    f.sink.with_app(|a| a.set_volume(0.5)).unwrap();
    assert_eq!(depth.get(), (0, 1), "{:?}", order.borrow());
    let order = order.borrow();
    for pair in order.chunks(2) {
        assert!(pair[0].starts_with("begin") && pair[1].starts_with("end"));
    }
    assert!(
        order.iter().any(|l| l.contains("ModesChanged")),
        "{order:?}"
    );
    assert!(f.app.borrow().modes().shuffle);
    assert!(f.free.get());
}

#[test]
fn a_message_while_the_app_is_busy_is_retried() {
    let tmp = TempDir::new("usink_busy");
    let f = fixture(&tmp.path("data"), None);
    let v0 = f.app.borrow().volume();
    {
        let _busy = f.app.borrow_mut();
        f.sink.command(Command::VolumeDown);
        f.desktop(platform::Event::Command(Command::Mute));
        assert!(f.sink.with_app(|a| a.volume()).is_none());
        f.pump_for(60);
        assert!(f.batches.borrow().is_empty());
    }
    f.pump_until("retry", |f| f.saw(&AppEvent::VolumeChanged));
    f.pump_for(60);
    let a = f.app.borrow();
    assert!(
        (a.volume() - (v0 - VOLUME_STEP)).abs() < 1e-6,
        "applied once"
    );
    assert!(a.muted());
    assert!(f.free.get());
}

#[test]
fn desktop_events_reach_the_app() {
    use platform::Event;
    let tmp = TempDir::new("usink_desktop");
    let m = songs(&tmp);
    let f = fixture(&tmp.path("data"), None);
    f.start(&[]);
    f.quiet_shell();
    f.desktop(Event::Open(alpha(&m)));
    f.pump_until("open", |f| f.title().as_deref() == Some("01 Dawn"));
    assert!(!f.saw(&AppEvent::ShowWindow), "OpenUri does not raise");
    f.desktop(Event::Command(Command::Next));
    f.pump_until("next", |f| f.title().as_deref() == Some("02 Noon"));
    f.desktop(Event::Command(Command::Pause));
    f.pump_until("pause", |f| f.app.borrow().state() != PlayState::Playing);
    f.desktop(Event::SeekTo(0.25));
    f.desktop(Event::SetVolume(0.3));
    f.pump_until("volume", |f| (f.app.borrow().volume() - 0.3).abs() < 1e-6);
    assert!((f.app.borrow().position() - 0.25).abs() < 0.05);

    // The UI hears about the colour scheme and the fallback menu.
    f.desktop(Event::ColorScheme(ColorScheme::Dark));
    f.desktop(Event::TrayMenu { x: 3, y: 4 });
    f.pump_until("requests", |f| f.ui.0.borrow().len() == 2);
    let got = std::mem::take(&mut *f.ui.0.borrow_mut());
    assert!(matches!(
        got[..],
        [
            UiRequest::ColorScheme(ColorScheme::Dark),
            UiRequest::TrayMenu { x: 3, y: 4 }
        ]
    ));
}

/// A window hidden in the tray comes back when the tray goes away; one the
/// user can still reach is left alone.
#[test]
fn a_lost_tray_brings_the_window_back() {
    use platform::Event;
    let tmp = TempDir::new("usink_tray");
    let f = fixture(&tmp.path("data"), None);
    f.start(&[]);
    f.quiet_shell();
    assert!(!f.sink.inner.has_tray());
    assert!(!f.sink.host().tray_icon(), "the window needs its button");
    f.desktop(Event::TrayChanged(false));
    f.pump_for(30);
    assert!(!f.saw(&AppEvent::ShowWindow));
    f.sink.inner.hidden_to_tray.set(true);
    f.desktop(Event::TrayChanged(true));
    f.pump_for(30);
    assert!(!f.saw(&AppEvent::ShowWindow));
    f.desktop(Event::TrayChanged(false));
    f.pump_until("show", |f| f.saw(&AppEvent::ShowWindow));
    // Shown now: the next change does nothing.
    f.batches.borrow_mut().clear();
    f.desktop(Event::TrayChanged(false));
    f.pump_for(30);
    assert!(!f.saw(&AppEvent::ShowWindow));
    // The tray went away while the window was being hidden.
    f.sink.note_hidden_to_tray();
    assert!(!f.saw(&AppEvent::ShowWindow), "not inside the call");
    f.pump_until("show", |f| f.saw(&AppEvent::ShowWindow));
}

/// Notifications depend on the windows, not on a tray icon.
#[test]
fn notifications_only_while_no_window_is_on_screen() {
    let tmp = TempDir::new("usink_notice");
    let m = songs(&tmp);
    let f = fixture(&tmp.path("data"), None);
    let hidden = Rc::new(Cell::new(true));
    {
        let h = Rc::clone(&hidden);
        f.sink.set_ui_hidden_probe(move || h.get());
    }
    assert!(!f.sink.host().ui_hidden(), "no desktop yet");
    f.start(&[]);
    f.quiet_shell();
    assert!(f.sink.host().ui_hidden());
    f.app.borrow_mut().set_notify_on_track_change(true);
    f.sink.with_app(|a| a.open_paths(&alpha(&m))).unwrap();
    f.render(0.05);
    f.pump_until("armed", |f| f.app.borrow().track_notice);
    // (Checked before the desktop drops it: there is no such service.)
    f.pump_until("the notice timer", |f| !f.app.borrow().track_notice);
    hidden.set(false);
    f.sink.with_app(App::stop).unwrap();
    f.sink.with_app(App::play_pause).unwrap();
    f.render(0.05);
    f.pump_for(50);
    assert!(!f.app.borrow().track_notice);
}

#[test]
fn questions_wait_for_the_answer() {
    let tmp = TempDir::new("usink_confirm");
    let m = songs(&tmp);
    let f = fixture(&tmp.path("data"), None);
    f.start(&[]);
    let list = f.app.borrow_mut().create_playlist("Rainy Days");
    let tracks: Vec<TrackInfo> = alpha(&m)
        .into_iter()
        .map(|path| TrackInfo {
            path,
            ..TrackInfo::default()
        })
        .collect();
    f.app.borrow_mut().add_to_playlist(list, &tracks);
    let owner = WinId::from_raw(7);
    let there = |f: &Fx| f.app.borrow().playlist(list).is_some();

    f.sink.delete_playlist_confirmed(owner, list);
    let c = f.ui.confirm();
    assert_eq!((c.kind, c.owner), (ConfirmKind::Question, owner));
    assert!(c.text.contains("Rainy Days"), "{}", c.text);
    assert!(there(&f), "nothing happens before the answer");
    c.answer(false);
    f.sink.delete_playlist_confirmed(owner, list);
    drop(f.ui.confirm()); // the popup was closed
    assert!(there(&f));
    // Yes, while the App happens to be borrowed: done a moment later.
    f.sink.delete_playlist_confirmed(owner, list);
    let c = f.ui.confirm();
    {
        let _busy = f.app.borrow_mut();
        c.answer(true);
    }
    f.pump_until("the deletion", |f| !there(f));
    assert!(f.saw(&AppEvent::PlaylistsChanged));
    // Gone meanwhile, or empty: nothing to ask.
    f.sink.delete_playlist_confirmed(owner, list);
    let empty = f.app.borrow_mut().create_playlist("Empty");
    f.sink.delete_playlist_confirmed(owner, empty);
    assert!(f.ui.is_empty());
    assert!(f.app.borrow().playlist(empty).is_none());

    f.sink.with_app(|a| a.open_paths(&alpha(&m))).unwrap();
    f.render(0.1);
    f.pump_until("history", |f| f.app.borrow().history().list().len() == 1);
    f.sink.clear_history_confirmed(owner);
    f.ui.confirm().answer(true);
    assert!(f.app.borrow().history().list().is_empty());

    f.sink.language_notice(owner);
    let c = f.ui.confirm();
    assert_eq!(c.kind, ConfirmKind::Info);
    assert_eq!(c.text.lines().count(), 2);
    c.answer(true);
    // The answer may come after everything else is gone.
    f.sink.clear_history_confirmed(owner);
    let late = f.ui.confirm();
    drop(f);
    late.answer(true);
}

/// The answers of file dialogs (the dialogs themselves are tested in
/// `shell::linux::portal`).
#[test]
fn file_dialog_answers_are_applied() {
    use platform::Event;
    let tmp = TempDir::new("usink_files");
    let m = songs(&tmp);
    let f = fixture(&tmp.path("data"), None);
    f.start(&[]);
    let token = Cell::new(100);
    let answer = |job: FileJob, result: DialogResult| {
        token.set(token.get() + 1);
        let owner = WinId::from_raw(0);
        f.sink.inner.dialog.set(Some((token.get(), job, owner)));
        f.desktop(Event::Dialog {
            token: token.get(),
            result,
        });
        f.pump_for(20);
        assert!(f.sink.inner.dialog.get().is_none());
        // The window hears that it is gone, before any problem is told.
        let first = f.ui.0.borrow_mut().remove(0);
        assert!(matches!(first, UiRequest::DialogClosed));
    };
    let picked = |p: &str| DialogResult::Picked(vec![p.to_owned()]);
    answer(FileJob::Open, DialogResult::Picked(alpha(&m)));
    assert_eq!(f.app.borrow().queue().len(), 2);
    assert_eq!(
        f.app.borrow().dialog_dir(DialogKind::Audio),
        Some(paths::join(&m, "Alpha"))
    );
    answer(FileJob::AddFolder, picked(&m));
    assert!(f.app.borrow().folders().contains(&m));
    answer(FileJob::Open, DialogResult::Cancelled);
    assert!(f.ui.is_empty());

    let id = f.app.borrow_mut().create_playlist("Rainy Days");
    let out = tmp.path("out.m3u8");
    answer(FileJob::Export(id), picked(&out));
    assert!(paths::is_file(&out));
    let lists = f.app.borrow().playlists().len();
    answer(FileJob::Import, picked(&out));
    assert_eq!(f.app.borrow().playlists().len(), lists + 1);
    assert!(f.ui.is_empty());
    // Problems are told.
    answer(FileJob::Import, picked(&tmp.path("missing.m3u8")));
    assert_eq!(f.ui.confirm().kind, ConfirmKind::Warning);
    answer(FileJob::Export(id), picked(&tmp.path("no/such/dir/x.m3u8")));
    assert_eq!(f.ui.confirm().kind, ConfirmKind::Warning);
    answer(FileJob::Open, DialogResult::Unavailable);
    assert!(f.ui.confirm().text.contains("zenity"));
    // An answer nobody waits for.
    f.desktop(Event::Dialog {
        token: 1,
        result: DialogResult::Picked(alpha(&m)),
    });
    f.pump_for(20);
    assert_eq!(f.app.borrow().queue().len(), 2);
    assert!(f.ui.is_empty());
}

/// A real second launch, against the real socket.
#[test]
fn files_of_later_launches_become_one_queue() {
    use crate::shell::instance_unix::Launch;
    let tmp = TempDir::new("usink_launch");
    let m = songs(&tmp);
    let dir = std::path::PathBuf::from(tmp.path("run"));
    std::fs::create_dir(&dir).unwrap();
    let f = fixture(&tmp.path("data"), None);
    f.start(&[]);
    let Launch::First(i) = Instance::acquire(&dir, &[]) else {
        panic!("not first");
    };
    f.sink.inner.serve(i);
    let launch = |args: Vec<String>| {
        let d = dir.clone();
        std::thread::spawn(move || matches!(Instance::acquire(&d, &args), Launch::Forwarded))
    };
    let files = alpha(&m);
    f.pump_for(50); // what `start` left behind
    let a = launch(files[..1].to_vec());
    let b = launch(files[1..].to_vec());
    // Both are waiting before either is taken (a slow machine may start
    // them further apart than the delay that merges them).
    let end = Instant::now() + Duration::from_secs(10);
    while lock(&f.lp.q).jobs.len() < 2 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(1));
    }
    f.pump_until("both files", |f| f.app.borrow().queue().len() == 2);
    assert!(a.join().unwrap() && b.join().unwrap());
    assert!(f.saw(&AppEvent::ShowWindow));
    assert_eq!(f.app.borrow().state(), PlayState::Playing);
    // Without files: only shows the window.
    let ids = |f: &Fx| -> Vec<u64> {
        let a = f.app.borrow();
        a.queue().items().iter().map(|t| t.id).collect()
    };
    let before = ids(&f);
    f.batches.borrow_mut().clear();
    let c = launch(Vec::new());
    f.pump_until("show", |f| f.saw(&AppEvent::ShowWindow));
    assert!(c.join().unwrap());
    assert_eq!(ids(&f), before, "the queue is left alone");
    // Quitting lets the next launch take over.
    f.sink.command(Command::Exit);
    assert!(matches!(Instance::acquire(&dir, &[]), Launch::First(_)));
}

/// A caught signal exits properly.
#[test]
fn a_termination_signal_saves_and_quits() {
    let tmp = TempDir::new("usink_signal");
    let m = songs(&tmp);
    let data = tmp.path("data");
    let f = fixture(&data, None);
    f.start(&[]);
    f.sink.with_app(|a| a.open_paths(&alpha(&m))).unwrap();
    f.sink.with_app(App::next).unwrap();
    // The engine may still report the start of the first track, which
    // moves the cursor back until it reports the second.
    f.render(0.05);
    f.pump_until("the second track", |f| {
        let a = f.app.borrow();
        a.history()
            .list()
            .get(0)
            .is_some_and(|t| t.path.ends_with("02 Noon.wav"))
    });
    f.sink.watch_signals().unwrap();
    assert!(f.sink.watch_signals().is_err(), "once per process");
    // SAFETY: the signal is caught (just installed), also if the test
    // process was started with it ignored (then nothing happens at all).
    unsafe {
        libc::raise(libc::SIGTERM);
    }
    assert_eq!(f.pump_for(10_000), Some(0));
    assert!(f.app.borrow().is_quitting());
    let ini = String::from_utf8(std::fs::read(paths::join(&data, "settings.ini")).unwrap());
    assert!(ini.unwrap().contains("session.index=1"));
    assert!(paths::is_file(&paths::join(
        &data,
        crate::app::QUEUE_FILE_NAME
    )));
}

/// Xlib ends the process when the display server goes away. (In a process of
/// its own: this test again, told where its data is.)
#[test]
fn an_exit_from_inside_a_library_saves() {
    const DATA: &str = "WP_TEST_EXIT_DATA";
    if let Ok(data) = std::env::var(DATA) {
        let f = fixture(&data, None);
        f.start(&[]);
        let m = paths::join(paths::parent(&data), "Music");
        f.sink.with_app(|a| a.open_paths(&alpha(&m))).unwrap();
        f.sink.save_on_exit();
        // SAFETY: what Xlib does.
        unsafe { libc::exit(1) }
    }
    let tmp = TempDir::new("usink_exit");
    songs(&tmp);
    let data = tmp.path("data");
    let me = std::env::current_exe().unwrap();
    let out = std::process::Command::new(me)
        .args([
            "--exact",
            "app::unix::tests::an_exit_from_inside_a_library_saves",
        ])
        .env(DATA, &data)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let ini = std::fs::read_to_string(paths::join(&data, "settings.ini")).unwrap();
    assert!(ini.contains("session.index=0"), "{ini}");
    let queue = paths::join(&data, crate::app::QUEUE_FILE_NAME);
    let queue = std::fs::read_to_string(queue).unwrap();
    assert!(queue.contains("02 Noon.wav"), "{queue}");
}

#[test]
fn quit_reaches_the_subscribers_once_and_ends_the_loop() {
    let tmp = TempDir::new("usink_quit");
    let m = songs(&tmp);
    let f = fixture(&tmp.path("data"), Some(&m));
    f.start(&[]); // a scan is running
    f.quiet_shell();
    f.desktop(platform::Event::Command(Command::Exit));
    f.desktop(platform::Event::Command(Command::Exit));
    f.desktop(platform::Event::Command(Command::ShowWindow));
    assert_eq!(f.pump_for(10_000), Some(0));
    // Messages still on their way do nothing.
    lock(&f.lp.q).quit = None;
    f.sink.command(Command::PlayPause);
    f.sink.shutdown_shell();
    f.pump_for(80);
    let ev = f.events();
    assert_eq!(ev.iter().filter(|e| **e == AppEvent::Quit).count(), 1);
    assert_eq!(ev.last(), Some(&AppEvent::Quit), "nothing after the quit");
    assert!(f.free.get());
    // Dropping the sink first, or the App first: wakes go nowhere.
    let Fx { sink, app, lp, .. } = f;
    let waker = sink.host().waker();
    drop(sink);
    waker.wake(Wake::Engine);
    lp.run_for(Some(Duration::from_millis(20)));
    drop(app);
    let f = fixture(&tmp.path("data2"), Some(&m));
    f.start(&[]);
    let Fx { sink, app, .. } = f;
    drop(app);
    assert!(sink.with_app(|a| a.volume()).is_none());
    sink.command(Command::PlayPause);
}

/// What a subscriber does to the App while it handles Quit is not heard
/// of any more.
#[test]
fn nothing_follows_the_quit() {
    let tmp = TempDir::new("usink_after_quit");
    let f = fixture(&tmp.path("data"), None);
    f.start(&[]);
    let inner = Rc::downgrade(&f.sink.inner);
    f.sink.subscribe(move |ev| {
        if ev.contains(&AppEvent::Quit) {
            let i = inner.upgrade().unwrap();
            i.with_app(|a| a.set_muted(true)).unwrap();
        }
    });
    f.sink.command(Command::Exit);
    assert_eq!(f.pump_for(1000), Some(0));
    f.sink.with_app(|a| a.set_muted(false)).unwrap();
    assert_eq!(f.events().last(), Some(&AppEvent::Quit));
}

#[test]
fn a_jump_of_the_position_is_a_seek() {
    let at = |playing| Shown {
        path: "/m/a.flac".into(),
        position: 10.0,
        playing,
        at: Instant::now().checked_sub(Duration::from_secs(5)).unwrap(),
    };
    assert!(!at(true).jumped_to("/m/a.flac", 15.1));
    assert!(at(true).jumped_to("/m/a.flac", 10.0));
    assert!(!at(false).jumped_to("/m/a.flac", 10.0));
    assert!(at(false).jumped_to("/m/a.flac", 9.0));
    assert!(!at(true).jumped_to("/m/b.flac", 0.0));
}
