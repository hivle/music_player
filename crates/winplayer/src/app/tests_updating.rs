//! "Update" in the banner, from the click to the restart (see
//! `updating.rs`): the App with a fake network and real files. The files
//! themselves are tested in `update/install_tests.rs`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use super::testutil::{write_wav_tagged, Harness, TempDir};
use super::updating::SETTLE_DELAY_MS;
use super::*;
use crate::update::package::{head, Beside};
use crate::update::restart::Session;
use crate::update::{Failure, Fetcher, Kind, Place, Step};

const URL: &str = "https://updates.invalid/winplayer.txt";

/// The exe's package is the program itself, on every platform.
struct Net {
    body: Vec<u8>,
    text: std::sync::Mutex<String>,
    /// The download waits until this is set.
    go: AtomicBool,
}

impl Net {
    fn new() -> Arc<Net> {
        let mut body = head(Kind::Windows);
        body.extend_from_slice(b"new");
        let mut h = crate::update::sha256::Sha256::default();
        h.update(&body);
        let hash: String = h.finish().iter().map(|b| format!("{b:02x}")).collect();
        let text = format!(
            "version=2.1.0\nurl=https://example.org/get\n\
             windows.url=https://updates.invalid/WinPlayer.exe\n\
             windows.sha256={hash}\nwindows.size={}\n",
            body.len()
        );
        Arc::new(Net {
            body,
            text: std::sync::Mutex::new(text),
            go: AtomicBool::new(true),
        })
    }
}

impl Fetcher for Net {
    fn fetch(&self, _: &str) -> Option<Vec<u8>> {
        Some(self.text.lock().unwrap().clone().into_bytes())
    }
    fn download(&self, _: &str, take: &mut dyn FnMut(&[u8]) -> bool) -> bool {
        let (a, b) = self.body.split_at(100);
        if !take(a) {
            return false;
        }
        while !self.go.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
        take(b)
    }
}

struct Fx {
    tmp: TempDir,
    net: Arc<Net>,
    program: PathBuf,
}

fn fixture(name: &str) -> Fx {
    let tmp = TempDir::new(name);
    let program = Path::new(&tmp.0).join("WinPlayer.exe");
    std::fs::write(&program, "old").unwrap();
    Fx {
        net: Net::new(),
        program,
        tmp,
    }
}

impl Fx {
    /// A start of the app; `after`: by an update.
    fn start(&self, after: Option<Session>) -> Harness {
        let mut h = Harness::with_config(&self.tmp.path("data"), None, |c| {
            c.update = Some(UpdateConfig {
                url: URL.to_owned(),
                current: "2.0.0".to_owned(),
                fetcher: Arc::clone(&self.net) as Arc<dyn Fetcher>,
                place: Some(Place {
                    kind: Kind::Windows,
                    program: self.program.clone(),
                    menu: None,
                }),
                version_of: Arc::new(|_| Some("WinPlayer 2.1.0".into())),
            });
        });
        if let Some(s) = after {
            h.app.after_update(s);
        }
        h.app.start(&[]);
        h.pump();
        h.take();
        h
    }

    fn found(&self) -> Harness {
        let mut h = self.start(None);
        check(&mut h);
        h
    }

    fn files(&self) -> usize {
        std::fs::read_dir(&self.tmp.0)
            .unwrap()
            .filter(|e| e.as_ref().unwrap().path().is_file())
            .count()
    }

    fn untouched(&self) -> bool {
        self.files() == 1 && std::fs::read(&self.program).unwrap() == b"old"
    }
}

fn check(h: &mut Harness) {
    h.app.update_asked = false;
    h.app.on_timer(Timer::UpdateCheck);
    h.pump_until("the update check", |a, _| !a.update_running);
}

fn step(h: &Harness) -> Step {
    h.app.update_notice().expect("a notice").step
}

fn armed(h: &Harness, t: Timer) -> Option<u32> {
    h.host.timers.borrow().get(&t).copied()
}

#[test]
fn update_is_offered_only_with_a_package_for_this_program() {
    let f = fixture("updating_offer");
    let mut h = f.found();
    let n = h.app.update_notice().unwrap();
    assert!(n.install && n.step == Step::Offer);
    // Known again after a restart, before the next check.
    h.app.quit();
    let mut h = f.start(None);
    assert!(h.app.update_notice().unwrap().install);
    // Nothing for this kind (any more): the page, and a click does nothing.
    let text = f.net.text.lock().unwrap().replace("windows.", "linux.");
    *f.net.text.lock().unwrap() = text;
    check(&mut h);
    let n = h.app.update_notice().unwrap();
    assert!(!n.install && n.url.is_some());
    h.app.install_update();
    assert_eq!(step(&h), Step::Offer);
    assert!(f.untouched());
}

#[test]
fn a_click_downloads_exchanges_saves_and_quits() {
    let f = fixture("updating_click");
    let songs: Vec<String> = (1..=3)
        .map(|i| {
            let p = paths::join(&f.tmp.path("Music"), &format!("{i}.wav"));
            write_wav_tagged(&p, 5.0, 8000, &format!("Song {i}"), "", "");
            p
        })
        .collect();
    let mut h = f.found();
    // "Resume" is off: after an update the song comes back all the same.
    h.app.set_resume_on_start(false);
    h.app.open_paths(&songs);
    h.app.next();
    h.render(1.0);
    h.app.set_mini(true);
    assert_eq!(h.app.state(), PlayState::Playing);
    h.take();

    h.app.install_update();
    assert!(matches!(step(&h), Step::Downloading(_)));
    assert!(h.take().contains(&AppEvent::UpdateChanged));
    h.app.install_update(); // a second click
    h.pump_until("the exchange", |a, _| a.is_quitting());
    assert!(h.take().contains(&AppEvent::Quit));
    let r = h.app.take_restart().expect("a restart");
    assert!(h.app.take_restart().is_none());
    assert_eq!(
        r.session,
        Session {
            playing: true,
            mini: true,
            ..Session::default()
        }
    );
    assert!(std::fs::read(&f.program).unwrap() == f.net.body);
    assert_eq!(std::fs::read(Beside::Old.path(&f.program)).unwrap(), b"old");
    let ini = std::fs::read_to_string(f.tmp.path("data/settings.ini")).unwrap();
    assert!(ini.contains("session.index=1"), "{ini}");
    drop(h);

    // The new version goes on where the old one was.
    let mut h = f.start(Some(r.session));
    assert_eq!(h.app.now_playing().unwrap().path, songs[1]);
    assert_eq!(h.app.state(), PlayState::Playing);
    h.render(0.05);
    assert!(h.app.position() > 0.8, "{}", h.app.position());
    assert!(h.app.nav().mini);
    // Once it has run for a moment, the old one goes.
    assert_eq!(armed(&h, Timer::Settled), Some(SETTLE_DELAY_MS));
    h.app.on_timer(Timer::Settled);
    assert_eq!(armed(&h, Timer::Settled), None);
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while f.files() > 1 && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(f.files(), 1);
    h.app.quit();
    // The next start is an ordinary one.
    let h = f.start(None);
    assert!(h.app.now_playing().is_none(), "Resume is off");
    assert_eq!(armed(&h, Timer::Settled), None);
}

#[test]
fn a_paused_song_stays_paused_and_a_hidden_window_is_not_lost() {
    let f = fixture("updating_paused");
    let song = paths::join(&f.tmp.path("Music"), "1.wav");
    write_wav_tagged(&song, 5.0, 8000, "Song", "", "");
    let mut h = f.start(None);
    h.app.open_paths(std::slice::from_ref(&song));
    h.render(1.0);
    h.app.play_pause();
    h.app.quit();
    let hidden = Session {
        away: Some(Background::Tray),
        ..Session::default()
    };
    let mut h = f.start(Some(hidden));
    assert_eq!(h.app.now_playing().unwrap().path, song);
    assert_ne!(h.app.state(), PlayState::Playing);
    h.app.on_timer(Timer::Settled);
    assert!(!h.take().contains(&AppEvent::ShowWindow), "in the tray");
    h.app.quit();
    // The tray has not come back.
    let mut h = f.start(Some(hidden));
    h.host.background.set(Some(Background::Minimise));
    h.app.on_timer(Timer::Settled);
    assert!(h.take().contains(&AppEvent::ShowWindow));
}

#[test]
fn a_failure_is_told_and_the_page_is_offered() {
    let f = fixture("updating_failure");
    let mut h = f.found();
    let good = f.net.text.lock().unwrap().clone();
    *f.net.text.lock().unwrap() = good.replace("windows.sha256=", "windows.sha256=0");
    h.app.install_update();
    h.pump_until("the failure", |a, _| {
        !matches!(a.updating.step(), Step::Downloading(_))
    });
    assert_eq!(step(&h), Step::Failed(Failure::NotReady));
    assert!(h.app.update_notice().unwrap().url.is_some());
    assert!(!h.app.is_quitting() && h.app.take_restart().is_none());
    assert!(f.untouched());
    // The next check offers it again.
    *f.net.text.lock().unwrap() = good;
    check(&mut h);
    assert_eq!(step(&h), Step::Offer);
    // × hides a failure like any other notice.
    h.app.dismiss_update();
    assert_eq!(h.app.update_notice(), None);
    h.app.quit();

    // The old version again, because the new one did not start: said, also
    // after the check that follows every start; until another version comes.
    let f = fixture("updating_back");
    let mut h = f.found();
    h.app.quit();
    let mut h = f.start(Some(Session {
        failed: true,
        ..Session::default()
    }));
    assert_eq!(step(&h), Step::Failed(Failure::WontStart));
    check(&mut h);
    assert_eq!(step(&h), Step::Failed(Failure::WontStart));
    let text = f.net.text.lock().unwrap().replace("2.1.0", "2.1.1");
    *f.net.text.lock().unwrap() = text;
    check(&mut h);
    assert_eq!(step(&h), Step::Offer);
}

/// The × while it downloads, "Check for updates" off, and the end of the
/// app: no file stays, and an answer that comes late is not listened to.
#[test]
fn a_download_can_be_cancelled_and_ends_with_the_app() {
    let f = fixture("updating_cancel");
    let mut h = f.found();
    let part = Beside::Part.path(&f.program);
    let begin = |h: &mut Harness| {
        f.net.go.store(false, Ordering::SeqCst);
        h.app.install_update();
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while !part.exists() {
            assert!(std::time::Instant::now() < end, "no download");
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    // (Windows may keep a deleted file until the download closes it.)
    let gone = || cfg!(windows) || f.untouched();
    let late = |h: &mut Harness| {
        f.net.go.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(200));
        h.pump();
        assert!(h.app.take_restart().is_none());
        assert!(f.untouched());
    };
    begin(&mut h);
    h.take();
    h.app.cancel_update();
    assert_eq!(h.take(), [AppEvent::UpdateChanged]);
    assert_eq!(step(&h), Step::Offer);
    assert!(gone());
    late(&mut h);
    assert_eq!(step(&h), Step::Offer);
    h.app.cancel_update();
    assert!(!h.take().contains(&AppEvent::UpdateChanged));

    begin(&mut h);
    h.app.set_update_check(false);
    assert!(gone());
    late(&mut h);
    h.app.set_update_check(true);
    assert_eq!(step(&h), Step::Offer);

    begin(&mut h);
    h.app.quit();
    assert!(gone());
    late(&mut h);
}
