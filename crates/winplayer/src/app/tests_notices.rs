//! Tray notifications and the update reminder (see `notices.rs`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::notices::UPDATE_NOTE_MS;
use super::testutil::{write_wav_tagged, Harness, TempDir};
use super::*;
use crate::update::{self, Fetcher};

fn music(tmp: &TempDir) -> (String, Vec<String>) {
    let m = tmp.path("Music");
    let files = [
        (
            "Lanterns/01.wav",
            "Paper Lanterns",
            "The Invented",
            "Lanterns",
        ),
        ("Lanterns/02.wav", "纸飞机", "The Invented", "Lanterns"),
        ("Lanterns/03.wav", "Third Light", "", ""),
    ];
    let mut paths_out = Vec::new();
    for (f, title, artist, album) in files {
        let p = paths::join(&m, f);
        write_wav_tagged(&p, 0.6, 8000, title, artist, album);
        paths_out.push(p);
    }
    (m, paths_out)
}

fn wait_scan(h: &mut Harness) {
    h.pump_until("scan", |a, _| {
        !a.library().scanning() && a.library().progress().finished
    });
    h.pump();
}

fn armed(h: &Harness, t: Timer) -> Option<u32> {
    h.host.timers.borrow().get(&t).copied()
}

fn notices(h: &Harness) -> Vec<(String, String)> {
    h.host
        .notices
        .borrow()
        .iter()
        .map(|n| (n.title.clone(), n.text.clone()))
        .collect()
}

/// Plays the three files as a queue, from `row`, and lets the engine
/// start it.
fn play_from(h: &mut Harness, files: &[String], row: usize) {
    h.app.open_paths(files);
    for _ in 0..row {
        h.app.next();
    }
    h.render(0.05);
}

#[test]
fn a_track_that_starts_while_hidden_is_announced_once() {
    let tmp = TempDir::new("notice_track");
    let (m, files) = music(&tmp);
    let mut h = Harness::new(&tmp.path("data"), Some(&m));
    h.app.start(&[]);
    wait_scan(&mut h);
    // Off until the user asks for it.
    assert!(!h.app.notify_on_track_change());
    h.host.hidden.set(true);
    play_from(&mut h, &files, 0);
    assert_eq!(h.app.state(), PlayState::Playing);
    assert_eq!(armed(&h, Timer::TrackNotice), None);
    assert!(notices(&h).is_empty());
    h.host.hidden.set(false);
    h.app.set_notify_on_track_change(true);

    // A window is on screen: nothing is armed, nothing is shown.
    play_from(&mut h, &files, 0);
    assert_eq!(h.app.state(), PlayState::Playing);
    assert_eq!(armed(&h, Timer::TrackNotice), None);
    assert!(notices(&h).is_empty());

    // Hidden (tray or minimised): armed by the start, shown a second later.
    h.host.hidden.set(true);
    h.app.next();
    assert_eq!(armed(&h, Timer::TrackNotice), None, "not before it plays");
    h.render(0.05);
    assert_eq!(
        armed(&h, Timer::TrackNotice),
        Some(TRACK_NOTICE_DELAY_MS),
        "a one-shot, not a poll"
    );
    assert!(notices(&h).is_empty());
    h.app.on_timer(Timer::TrackNotice);
    assert_eq!(armed(&h, Timer::TrackNotice), None, "stopped after firing");
    assert_eq!(
        notices(&h),
        [("纸飞机".to_owned(), "The Invented · Lanterns".to_owned())]
    );
    // A stray timer message shows nothing more.
    h.app.on_timer(Timer::TrackNotice);
    assert_eq!(notices(&h).len(), 1);

    // Quick skips: only the track still current when the timer fires.
    h.app.prev();
    h.render(0.05);
    h.app.next();
    h.render(0.05);
    h.app.next();
    h.render(0.05);
    assert_eq!(armed(&h, Timer::TrackNotice), Some(TRACK_NOTICE_DELAY_MS));
    assert_eq!(notices(&h).len(), 1);
    h.app.on_timer(Timer::TrackNotice);
    let n = notices(&h);
    assert_eq!(n.len(), 2, "{n:?}");
    // No artist, no album tag: the album the window shows (its folder).
    assert_eq!(n[1], ("Third Light".to_owned(), "Lanterns".to_owned()));

    // Paused before the second is up, or shown again: nothing.
    h.app.prev();
    h.render(0.05);
    h.app.play_pause();
    assert_eq!(h.app.state(), PlayState::Paused);
    h.app.on_timer(Timer::TrackNotice);
    assert_eq!(notices(&h).len(), 2);
    h.app.play_pause();
    h.app.next();
    h.render(0.05);
    h.host.hidden.set(false);
    h.app.on_timer(Timer::TrackNotice);
    assert_eq!(notices(&h).len(), 2);

    // Turned off in Options: saved, the pending one is cancelled.
    h.host.hidden.set(true);
    h.app.prev();
    h.render(0.05);
    assert!(armed(&h, Timer::TrackNotice).is_some());
    h.take();
    h.app.set_notify_on_track_change(false);
    assert_eq!(armed(&h, Timer::TrackNotice), None);
    assert!(h.take().contains(&AppEvent::SettingsChanged));
    h.app.next();
    h.render(0.05);
    assert_eq!(armed(&h, Timer::TrackNotice), None);
    assert_eq!(notices(&h).len(), 2);
    let ini = std::fs::read_to_string(tmp.path("data/settings.ini")).unwrap();
    assert!(ini.contains("tray.notify=0"), "{ini}");
    h.app.set_notify_on_track_change(true);

    // Quitting cancels a pending notification.
    h.app.prev();
    h.render(0.05);
    assert!(armed(&h, Timer::TrackNotice).is_some());
    h.app.quit();
    assert_eq!(armed(&h, Timer::TrackNotice), None);
    h.app.on_timer(Timer::TrackNotice);
    assert_eq!(notices(&h).len(), 2);
}

#[test]
fn repeat_one_announces_the_track_once() {
    let tmp = TempDir::new("notice_repeat");
    let (m, files) = music(&tmp);
    let mut h = Harness::new(&tmp.path("data"), Some(&m));
    h.app.start(&[]);
    wait_scan(&mut h);
    h.host.hidden.set(true);
    h.app.set_notify_on_track_change(true);
    h.app.set_repeat(Repeat::One);
    play_from(&mut h, &files, 0);
    h.app.on_timer(Timer::TrackNotice);
    assert_eq!(notices(&h).len(), 1);
    // The 0.6 s track comes round again.
    h.render(0.9);
    assert_eq!(h.app.state(), PlayState::Playing);
    if armed(&h, Timer::TrackNotice).is_some() {
        h.app.on_timer(Timer::TrackNotice);
    }
    assert_eq!(notices(&h).len(), 1, "{:?}", notices(&h));
}

#[test]
fn the_paused_session_restore_is_not_announced() {
    let tmp = TempDir::new("notice_resume");
    let (m, files) = music(&tmp);
    let data = tmp.path("data");
    {
        let mut h = Harness::new(&data, Some(&m));
        h.app.start(&[]);
        wait_scan(&mut h);
        h.app.set_notify_on_track_change(true);
        play_from(&mut h, &files, 1);
        h.app.quit();
    }
    let mut h = Harness::new(&data, Some(&m));
    h.host.hidden.set(true); // started minimised, say
    h.app.start(&[]);
    wait_scan(&mut h);
    assert_eq!(h.app.state(), PlayState::Paused, "resumed paused");
    assert!(h.app.now_playing().is_some());
    assert_eq!(armed(&h, Timer::TrackNotice), None);
    h.app.on_timer(Timer::TrackNotice);
    assert!(notices(&h).is_empty());
    // Pressing Play (the tray menu) starts it: that is announced.
    h.app.play_pause();
    h.render(0.05);
    assert_eq!(armed(&h, Timer::TrackNotice), Some(TRACK_NOTICE_DELAY_MS));
    h.app.on_timer(Timer::TrackNotice);
    assert_eq!(notices(&h).len(), 1);
}

#[test]
fn the_tray_hint_is_shown_once_ever() {
    let tmp = TempDir::new("notice_hint");
    let (m, files) = music(&tmp);
    let data = tmp.path("data");
    {
        let mut h = Harness::new(&data, Some(&m));
        h.app.start(&[]);
        wait_scan(&mut h);
        play_from(&mut h, &files, 0);
        h.app.note_closed_to_tray();
        assert_eq!(
            notices(&h),
            [(
                "WinPlayer".to_owned(),
                "WinPlayer is still playing. Click the icon to open it.".to_owned()
            )]
        );
        h.app.note_closed_to_tray();
        assert_eq!(notices(&h).len(), 1);
        // Saved at once (not only on exit).
        let ini = std::fs::read_to_string(paths::join(&data, "settings.ini")).unwrap();
        assert!(ini.contains("tray.hint_shown=1"), "{ini}");
    }
    let mut h = Harness::new(&data, Some(&m));
    h.app.start(&[]);
    h.app.note_closed_to_tray();
    assert!(notices(&h).is_empty(), "never again");

    // Chinese, nothing playing.
    let mut h = Harness::with_config(&tmp.path("data-zh"), None, |c| c.system_chinese = true);
    h.app.start(&[]);
    h.app.note_closed_to_tray();
    assert_eq!(
        notices(&h),
        [(
            "WinPlayer".to_owned(),
            "WinPlayer 仍在运行。点击图标可打开窗口。".to_owned()
        )]
    );
}

#[test]
fn notice_text_for_a_track() {
    let mut t = TrackInfo {
        path: "C:/Music/Untitled Demo.flac".into(),
        ..TrackInfo::default()
    };
    let n = track_notice(&t);
    assert_eq!((n.title.as_str(), n.text.as_str()), ("Untitled Demo", ""));
    t.title = "Paper Lanterns".into();
    t.album = "Lanterns".into();
    assert_eq!(track_notice(&t).text, "Lanterns");
    t.album_artist = "Various Invented".into();
    assert_eq!(track_notice(&t).text, "Various Invented · Lanterns");
    t.artist = "The Invented".into();
    t.album = "  ".into();
    let n = track_notice(&t);
    assert_eq!(
        (n.title.as_str(), n.text.as_str()),
        ("Paper Lanterns", "The Invented")
    );
}

// ---- update reminder -------------------------------------------------------

/// Serves a fixed body and counts the requests.
struct FakeFetcher {
    body: Mutex<Option<Vec<u8>>>,
    calls: AtomicUsize,
    urls: Mutex<Vec<String>>,
}

impl FakeFetcher {
    fn new(body: Option<&str>) -> Arc<FakeFetcher> {
        Arc::new(FakeFetcher {
            body: Mutex::new(body.map(|b| b.as_bytes().to_vec())),
            calls: AtomicUsize::new(0),
            urls: Mutex::new(Vec::new()),
        })
    }

    fn set(&self, body: Option<&str>) {
        *self.body.lock().unwrap() = body.map(|b| b.as_bytes().to_vec());
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Fetcher for FakeFetcher {
    fn fetch(&self, url: &str) -> Option<Vec<u8>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.urls.lock().unwrap().push(url.to_owned());
        self.body.lock().unwrap().clone()
    }
}

const URL: &str = "https://updates.invalid/winplayer.txt";

fn update_app(data: &str, f: &Arc<FakeFetcher>) -> Harness {
    let fetcher = Arc::clone(f) as Arc<dyn Fetcher>;
    let mut h = Harness::with_config(data, None, |c| {
        c.update = Some(UpdateConfig::reminder(
            URL.to_owned(),
            "2.0.0".to_owned(),
            fetcher,
        ));
    });
    h.app.start(&[]);
    wait_scan(&mut h); // its events are not what these tests look at
    h.take();
    h
}

/// Fires the update timer and waits for the worker's answer, if a request
/// was made. Returns the events.
fn check(h: &mut Harness, f: &FakeFetcher) -> Vec<AppEvent> {
    let before = f.calls();
    h.app.on_timer(Timer::UpdateCheck);
    if h.app.update_running {
        h.pump_until("the update check", |a, _| !a.update_running);
        assert_eq!(f.calls(), before + 1);
    } else {
        assert_eq!(f.calls(), before, "no request");
    }
    h.take()
}

fn setting(h: &Harness, key: &str) -> Option<String> {
    h.app.settings().get(key).map(str::to_owned)
}

#[test]
fn a_newer_version_is_announced_and_remembered() {
    let tmp = TempDir::new("update_newer");
    let data = tmp.path("data");
    let f = FakeFetcher::new(Some(
        "version=2.1.0\nurl=https://example.org/winplayer\nnotes=Faster start-up\n",
    ));
    let mut h = update_app(&data, &f);
    assert!(h.app.update_supported() && h.app.update_check_enabled());
    // Nothing happens at start-up itself: a one-shot a few seconds later.
    assert_eq!(f.calls(), 0);
    assert_eq!(armed(&h, Timer::UpdateCheck), Some(UPDATE_START_DELAY_MS));
    assert_eq!(h.app.update_notice(), None);

    let before = unix_now();
    let ev = check(&mut h, &f);
    assert_eq!(*f.urls.lock().unwrap(), [URL]);
    assert_eq!(
        ev.iter().filter(|e| **e == AppEvent::UpdateChanged).count(),
        1,
        "{ev:?}"
    );
    assert_eq!(
        h.app.update_notice(),
        Some(UpdateNotice {
            version: "2.1.0".into(),
            url: Some("https://example.org/winplayer".into()),
            notes: Some("Faster start-up".into()),
            install: false,
            step: update::Step::Offer,
        })
    );
    // The window is on screen: no tray notification.
    assert!(notices(&h).is_empty());
    // Saved, with the time of the check; the next check is a day away.
    let last: i64 = setting(&h, keys::UPDATE_LAST).unwrap().parse().unwrap();
    assert!((before..=unix_now()).contains(&last));
    assert_eq!(setting(&h, keys::UPDATE_SEEN).as_deref(), Some("2.1.0"));
    let next = armed(&h, Timer::UpdateCheck).unwrap();
    assert!(
        (86_390_000..=86_400_000).contains(&next),
        "one timer for tomorrow, not a poll: {next}"
    );
    let ini = std::fs::read_to_string(paths::join(&data, "settings.ini")).unwrap();
    assert!(ini.contains("update.seen=2.1.0"), "{ini}");

    // Throttled: within 24 h the timer makes no other request.
    let ev = check(&mut h, &f);
    assert_eq!(f.calls(), 1);
    assert!(ev.is_empty(), "{ev:?}");

    // A restart within the day: the notice is back at once, and the new
    // run asks for itself.
    h.app.quit();
    assert_eq!(armed(&h, Timer::UpdateCheck), None, "stopped on exit");
    let mut h = update_app(&data, &f);
    assert_eq!(h.app.update_notice().unwrap().version, "2.1.0");
    assert_eq!(armed(&h, Timer::UpdateCheck), Some(UPDATE_START_DELAY_MS));
    let ev = check(&mut h, &f);
    assert_eq!(f.calls(), 2);
    assert!(ev.is_empty());

    // Dismissed: gone, also after a restart and after the next check.
    h.app.dismiss_update();
    assert_eq!(h.take(), [AppEvent::UpdateChanged]);
    assert_eq!(h.app.update_notice(), None);
    h.app.dismiss_update();
    assert!(h.take().is_empty());
    assert_eq!(
        setting(&h, keys::UPDATE_DISMISSED).as_deref(),
        Some("2.1.0")
    );
    h.app.quit();
    let mut h = update_app(&data, &f);
    assert_eq!(h.app.update_notice(), None);
    check(&mut h, &f);
    assert_eq!(f.calls(), 3);
    h.app.settings_mut().set(
        keys::UPDATE_LAST,
        &(unix_now() - update::CHECK_INTERVAL).to_string(),
    );
    let ev = check(&mut h, &f);
    assert_eq!(f.calls(), 4, "a day later it asks again");
    assert!(!ev.contains(&AppEvent::UpdateChanged), "{ev:?}");
    assert_eq!(h.app.update_notice(), None);

    // A later version is news again; hidden in the tray too, only the
    // banner says so.
    f.set(Some("version=v2.2\n"));
    h.host.hidden.set(true);
    h.app.settings_mut().set(
        keys::UPDATE_LAST,
        &(unix_now() - 3 * update::CHECK_INTERVAL).to_string(),
    );
    let ev = check(&mut h, &f);
    assert!(ev.contains(&AppEvent::UpdateChanged));
    let n = h.app.update_notice().unwrap();
    assert_eq!((n.version.as_str(), n.url, n.notes), ("2.2", None, None));
    assert!(notices(&h).is_empty());
    // The same answer the next day: no event.
    h.app.settings_mut().set(
        keys::UPDATE_LAST,
        &(unix_now() - update::CHECK_INTERVAL).to_string(),
    );
    let ev = check(&mut h, &f);
    assert_eq!(f.calls(), 6);
    assert!(!ev.contains(&AppEvent::UpdateChanged));
    assert!(notices(&h).is_empty());

    // The user installed it: a build that is 2.2 has nothing to say.
    h.app.quit();
    let fetcher = Arc::clone(&f) as Arc<dyn Fetcher>;
    let mut h = Harness::with_config(&data, None, |c| {
        c.update = Some(UpdateConfig::reminder(
            URL.to_owned(),
            "2.2.0".to_owned(),
            fetcher,
        ));
    });
    h.app.start(&[]);
    assert_eq!(h.app.update_notice(), None);
}

#[test]
fn the_same_or_an_older_version_says_nothing() {
    let tmp = TempDir::new("update_same");
    for (i, body) in [
        "version=2.0.0\n",
        "version=2\n",
        "version=1.9.9\nurl=https://example.org/\n",
    ]
    .iter()
    .enumerate()
    {
        let f = FakeFetcher::new(Some(body));
        let mut h = update_app(&tmp.path(&format!("data{i}")), &f);
        h.host.hidden.set(true);
        let ev = check(&mut h, &f);
        assert_eq!(f.calls(), 1);
        assert!(!ev.contains(&AppEvent::UpdateChanged), "{body}: {ev:?}");
        assert_eq!(h.app.update_notice(), None);
        assert_eq!(setting(&h, keys::UPDATE_SEEN), None);
        assert!(notices(&h).is_empty());
        // The check still counts for the day.
        assert!(setting(&h, keys::UPDATE_LAST).is_some());
    }
    // A withdrawn release: the notice goes away.
    let f = FakeFetcher::new(Some("version=2.1.0\n"));
    let mut h = update_app(&tmp.path("withdrawn"), &f);
    check(&mut h, &f);
    assert!(h.app.update_notice().is_some());
    f.set(Some("version=2.0.0\n"));
    h.app.settings_mut().set(
        keys::UPDATE_LAST,
        &(unix_now() - update::CHECK_INTERVAL).to_string(),
    );
    let ev = check(&mut h, &f);
    assert!(ev.contains(&AppEvent::UpdateChanged));
    assert_eq!(h.app.update_notice(), None);
}

#[test]
fn malformed_answers_and_failures_are_silent() {
    let tmp = TempDir::new("update_bad");
    let big = format!("version=9.9.9\n{}", "#".repeat(update::MAX_BYTES));
    for (i, body) in [
        None,
        Some(""),
        Some("<html><body>Not found</body></html>"),
        Some("version=latest\n"),
        Some("url=https://example.org/\n"),
        Some(big.as_str()),
    ]
    .into_iter()
    .enumerate()
    {
        let f = FakeFetcher::new(body);
        let mut h = update_app(&tmp.path(&format!("data{i}")), &f);
        h.host.hidden.set(true);
        let ev = check(&mut h, &f);
        assert_eq!(f.calls(), 1);
        assert!(ev.is_empty(), "{body:?}: {ev:?}");
        assert_eq!(h.app.update_notice(), None);
        assert!(notices(&h).is_empty());
        // Not asked again until tomorrow.
        check(&mut h, &f);
        assert_eq!(f.calls(), 1);
    }
    // A failure keeps what an earlier check found.
    let f = FakeFetcher::new(Some("version=2.1.0\n"));
    let mut h = update_app(&tmp.path("keeps"), &f);
    check(&mut h, &f);
    f.set(None);
    h.app.settings_mut().set(
        keys::UPDATE_LAST,
        &(unix_now() - update::CHECK_INTERVAL).to_string(),
    );
    let ev = check(&mut h, &f);
    assert_eq!(f.calls(), 2);
    assert!(ev.is_empty());
    assert_eq!(h.app.update_notice().unwrap().version, "2.1.0");
    // A page that is not https is never offered.
    f.set(Some("version=2.3\nurl=http://example.org/x.exe\n"));
    h.app.settings_mut().set(
        keys::UPDATE_LAST,
        &(unix_now() - update::CHECK_INTERVAL).to_string(),
    );
    check(&mut h, &f);
    let n = h.app.update_notice().unwrap();
    assert_eq!((n.version.as_str(), n.url), ("2.3", None));
    // Nor one somebody wrote into settings.ini.
    h.app
        .settings_mut()
        .set(keys::UPDATE_URL, "file:///C:/Windows/System32/calc.exe");
    assert_eq!(h.app.update_notice().unwrap().url, None);
}

#[test]
fn without_an_update_address_nothing_is_ever_fetched() {
    let tmp = TempDir::new("update_off");
    // The default configuration (and the exe built without WP_UPDATE_URL).
    let mut h = Harness::new(&tmp.path("data"), None);
    // Even with leftovers of a build that had one.
    h.app.settings_mut().set(keys::UPDATE_SEEN, "9.9.9");
    h.app.start(&[]);
    assert!(!h.app.update_supported());
    assert_eq!(armed(&h, Timer::UpdateCheck), None, "no timer at all");
    h.app.on_timer(Timer::UpdateCheck);
    assert!(!h.app.update_running);
    assert_eq!(h.app.update_notice(), None);
    h.app.set_update_check(true);
    assert_eq!(armed(&h, Timer::UpdateCheck), None);

    // Built with an address but switched off in Options.
    let f = FakeFetcher::new(Some("version=2.1.0\n"));
    let data = tmp.path("data-off");
    paths::create_dirs(&data).unwrap();
    std::fs::write(paths::join(&data, "settings.ini"), "update.check=0\n").unwrap();
    let mut h = update_app(&data, &f);
    assert!(h.app.update_supported() && !h.app.update_check_enabled());
    assert_eq!(armed(&h, Timer::UpdateCheck), None);
    let ev = check(&mut h, &f);
    assert_eq!(f.calls(), 0);
    assert!(ev.is_empty());
    // Switched on: a check soon; off again: the timer and the notice go.
    h.app.set_update_check(true);
    assert_eq!(armed(&h, Timer::UpdateCheck), Some(UPDATE_START_DELAY_MS));
    let ev = h.take();
    assert!(ev.contains(&AppEvent::SettingsChanged));
    check(&mut h, &f);
    assert_eq!(f.calls(), 1);
    assert!(h.app.update_notice().is_some());
    h.app.set_update_check(false);
    assert_eq!(armed(&h, Timer::UpdateCheck), None);
    assert_eq!(h.app.update_notice(), None);
    h.take();
    let ev = check(&mut h, &f);
    assert_eq!(f.calls(), 1);
    assert!(ev.is_empty());
    let ini = std::fs::read_to_string(paths::join(&data, "settings.ini")).unwrap();
    assert!(ini.contains("update.check=0"), "{ini}");
}

#[test]
fn every_start_asks_once_and_then_it_waits_a_day() {
    let tmp = TempDir::new("update_wait");
    let data = tmp.path("data");
    paths::create_dirs(&data).unwrap();
    let hour_ago = unix_now() - 3600;
    std::fs::write(
        paths::join(&data, "settings.ini"),
        format!("update.last={hour_ago}\n"),
    )
    .unwrap();
    let f = FakeFetcher::new(Some("version=2.1.0\n"));
    let mut h = update_app(&data, &f);
    // Asked an hour ago, by another run: asks all the same.
    assert_eq!(armed(&h, Timer::UpdateCheck), Some(UPDATE_START_DELAY_MS));
    check(&mut h, &f);
    assert_eq!(f.calls(), 1);
    // Switching it off and on does not ask again.
    h.app.set_update_check(false);
    h.app.set_update_check(true);
    let ms = armed(&h, Timer::UpdateCheck).unwrap();
    assert!((86_390_000..=86_400_000).contains(&ms), "a day: {ms}");
    check(&mut h, &f);
    assert_eq!(f.calls(), 1);
    // Garbage or a time in the future counts as "never checked".
    for bad in ["soon", "99999999999999"] {
        h.app.settings_mut().set(keys::UPDATE_LAST, bad);
        h.app.set_update_check(false);
        h.app.set_update_check(true);
        assert_eq!(
            armed(&h, Timer::UpdateCheck),
            Some(UPDATE_START_DELAY_MS),
            "{bad}"
        );
    }
}

#[test]
fn asked_for_a_check_the_banner_answers() {
    let tmp = TempDir::new("update_manual");
    let f = FakeFetcher::new(Some("version=2.0.0\n"));
    let mut h = update_app(&tmp.path("data"), &f);
    let ask = |h: &mut Harness, f: &FakeFetcher| {
        let before = f.calls();
        h.app.check_for_updates();
        let n = h.app.update_notice().unwrap();
        assert_eq!(
            (n.step, n.install, n.url),
            (update::Step::Checking, false, None)
        );
        h.app.check_for_updates(); // twice is once
        h.pump_until("the answer", |a, _| !a.update_running);
        assert_eq!(f.calls(), before + 1);
        assert!(h.take().contains(&AppEvent::UpdateChanged));
    };
    let step = |h: &Harness| h.app.update_notice().map(|n| (n.version, n.step));
    // Nothing new: said, and gone by itself or with the ×.
    ask(&mut h, &f);
    assert_eq!(step(&h), Some(("2.0.0".into(), update::Step::Latest)));
    assert_eq!(armed(&h, Timer::UpdateNote), Some(UPDATE_NOTE_MS));
    h.app.on_timer(Timer::UpdateNote);
    assert_eq!(step(&h), None);
    ask(&mut h, &f);
    h.app.dismiss_update();
    assert_eq!(
        (step(&h), setting(&h, keys::UPDATE_DISMISSED)),
        (None, None)
    );
    // Offline: said too.
    f.set(None);
    ask(&mut h, &f);
    assert_eq!(step(&h).unwrap().1, update::Step::NoAnswer);
    // A newer one, dismissed before, and with the automatic check off.
    f.set(Some("version=2.1.0\nurl=https://example.org/w\n"));
    ask(&mut h, &f);
    assert_eq!(step(&h), Some(("2.1.0".into(), update::Step::Offer)));
    h.app.dismiss_update();
    h.app.set_update_check(false);
    h.take();
    assert_eq!(step(&h), None);
    ask(&mut h, &f);
    assert_eq!(step(&h), Some(("2.1.0".into(), update::Step::Offer)));
    assert_eq!(armed(&h, Timer::UpdateCheck), None, "still not by itself");
    // Closed with the × while it asks: only what is new is shown.
    f.set(Some("version=2.0.0\n"));
    h.app.check_for_updates();
    h.app.dismiss_update();
    h.pump_until("the answer", |a, _| !a.update_running);
    assert_eq!(step(&h), None);
}
