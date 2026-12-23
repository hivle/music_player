//! Test helpers: temporary directories, a channel-backed [`Host`], WAV
//! fixtures and an [`App`] driver that runs the offline engine.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wp_audio::engine::{EngineOptions, PlayState};
use wp_core::paths;
use wp_core::track::TrackInfo;

use super::{App, AppConfig, AppEvent, Background, Host, Notice, Timer, Wake, Waker};

/// A fresh, empty directory for one test, removed when dropped.
pub struct TempDir(pub String);

impl TempDir {
    pub fn new(name: &str) -> TempDir {
        let base = std::env::temp_dir().into_os_string().into_string().unwrap();
        let dir = paths::join(
            &paths::absolute(&base),
            &format!("wp_test_app_{}_{name}", std::process::id()),
        );
        let _ = std::fs::remove_dir_all(&dir);
        paths::create_dirs(&dir).unwrap();
        TempDir(dir)
    }

    pub fn path(&self, rel: &str) -> String {
        paths::join(&self.0, rel)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct ChannelWaker(Mutex<Sender<Wake>>);

impl Waker for ChannelWaker {
    fn wake(&self, w: Wake) {
        let _ = self.0.lock().unwrap().send(w);
    }
}

/// A [`Host`] that records timers and tray updates; wakes go to a channel.
pub struct FakeHost {
    waker: Arc<ChannelWaker>,
    pub timers: RefCell<HashMap<Timer, u32>>,
    pub shown: RefCell<Vec<(Option<String>, PlayState)>>,
    /// What "keep playing in the background" does.
    pub background: std::cell::Cell<Option<Background>>,
    /// There is a tray icon.
    pub tray_icon: std::cell::Cell<bool>,
    /// No window is on screen (tray notifications are shown).
    pub hidden: std::cell::Cell<bool>,
    /// The tray notifications shown.
    pub notices: RefCell<Vec<Notice>>,
}

impl Host for FakeHost {
    fn waker(&self) -> Arc<dyn Waker> {
        Arc::clone(&self.waker) as Arc<dyn Waker>
    }

    fn set_timer(&self, timer: Timer, period_ms: Option<u32>) {
        match period_ms {
            Some(p) => self.timers.borrow_mut().insert(timer, p),
            None => self.timers.borrow_mut().remove(&timer),
        };
    }

    fn now_playing(&self, track: Option<&TrackInfo>, state: PlayState) {
        let item = (track.map(|t| t.path.clone()), state);
        let mut s = self.shown.borrow_mut();
        if s.last() != Some(&item) {
            s.push(item);
        }
    }

    fn background(&self) -> Option<Background> {
        self.background.get()
    }

    fn tray_icon(&self) -> bool {
        self.tray_icon.get()
    }

    fn ui_hidden(&self) -> bool {
        self.hidden.get()
    }

    fn notify(&self, notice: &Notice) {
        self.notices.borrow_mut().push(notice.clone());
    }
}

/// Writes a 16-bit stereo PCM WAV of `seconds` of a quiet tone.
pub fn write_wav(path: &str, seconds: f64, rate: u32) {
    let frames = (seconds * f64::from(rate)) as u32;
    let data_len = frames * 4;
    let mut v = Vec::with_capacity(44 + data_len as usize);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&rate.to_le_bytes());
    v.extend_from_slice(&(rate * 4).to_le_bytes());
    v.extend_from_slice(&4u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        let s = ((f64::from(i) * 440.0 * std::f64::consts::TAU / f64::from(rate)).sin() * 3000.0)
            as i16;
        v.extend_from_slice(&s.to_le_bytes());
        v.extend_from_slice(&s.to_le_bytes());
    }
    if let Some(dir) = std::path::Path::new(path).parent() {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(path, v).unwrap();
}

/// Like [`write_wav`], with a RIFF `LIST`/`INFO` chunk carrying a title, an
/// artist and an album (so reading its tags changes a row).
pub fn write_wav_tagged(
    path: &str,
    seconds: f64,
    rate: u32,
    title: &str,
    artist: &str,
    album: &str,
) {
    write_wav(path, seconds, rate);
    let mut v = std::fs::read(path).unwrap();
    let mut info = b"INFO".to_vec();
    for (id, text) in [(b"INAM", title), (b"IART", artist), (b"IPRD", album)] {
        if text.is_empty() {
            continue;
        }
        let mut data = text.as_bytes().to_vec();
        data.push(0);
        info.extend_from_slice(id);
        info.extend_from_slice(&(data.len() as u32).to_le_bytes());
        if data.len() % 2 == 1 {
            data.push(0);
        }
        info.extend_from_slice(&data);
    }
    v.extend_from_slice(b"LIST");
    v.extend_from_slice(&(info.len() as u32).to_le_bytes());
    v.extend_from_slice(&info);
    let riff = (v.len() - 8) as u32;
    v[4..8].copy_from_slice(&riff.to_le_bytes());
    std::fs::write(path, v).unwrap();
}

/// An [`App`] on a temporary data directory with the offline engine, plus
/// its wake channel. `pump` plays the role of the message loop.
pub struct Harness {
    pub app: App,
    pub host: Rc<FakeHost>,
    rx: Receiver<Wake>,
    pub events: Vec<AppEvent>,
}

impl Harness {
    pub fn new(data_dir: &str, music: Option<&str>) -> Harness {
        Harness::with_config(data_dir, music, |_| {})
    }

    /// [`new`](Self::new), with the configuration adjusted by `tweak`
    /// (covers, the system language).
    pub fn with_config(
        data_dir: &str,
        music: Option<&str>,
        tweak: impl FnOnce(&mut AppConfig),
    ) -> Harness {
        let (tx, rx) = mpsc::channel();
        let host = Rc::new(FakeHost {
            waker: Arc::new(ChannelWaker(Mutex::new(tx))),
            timers: RefCell::new(HashMap::new()),
            shown: RefCell::new(Vec::new()),
            background: std::cell::Cell::new(Some(Background::Tray)),
            tray_icon: std::cell::Cell::new(true),
            hidden: std::cell::Cell::new(false),
            notices: RefCell::new(Vec::new()),
        });
        let mut cfg = AppConfig::new(data_dir, EngineOptions::offline(8000));
        cfg.default_music_folder = music.map(str::to_owned);
        tweak(&mut cfg);
        let app = App::new(cfg, Rc::clone(&host) as Rc<dyn Host>);
        Harness {
            app,
            host,
            rx,
            events: Vec::new(),
        }
    }

    /// The wakes posted and not handled yet, removed from the channel
    /// without handling them (to look at what workers and the App posted).
    pub fn drain_wakes(&mut self) -> Vec<Wake> {
        self.rx.try_iter().collect()
    }

    /// Handles every wake already posted; returns how many.
    pub fn pump(&mut self) -> usize {
        let mut n = 0;
        while let Ok(w) = self.rx.try_recv() {
            self.app.handle_wake(w);
            n += 1;
        }
        self.events.extend(self.app.take_events());
        n
    }

    /// Pumps until `done` is true for the app (or panics after 10 s).
    pub fn pump_until(&mut self, what: &str, mut done: impl FnMut(&App, &[AppEvent]) -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            self.pump();
            if done(&self.app, &self.events) {
                return;
            }
            if Instant::now() > end {
                panic!("timed out waiting for {what}; events: {:?}", self.events);
            }
            if let Ok(w) = self.rx.recv_timeout(Duration::from_millis(20)) {
                self.app.handle_wake(w);
            }
        }
    }

    /// Renders `seconds` of offline audio (drives the engine), then pumps.
    pub fn render(&mut self, seconds: f64) {
        let Some(rate) = self
            .app
            .engine
            .as_ref()
            .map(|e| f64::from(e.output_sample_rate()))
        else {
            return;
        };
        let mut left = (seconds * rate) as usize;
        let mut buf = vec![0f32; 2 * 512];
        while left > 0 {
            let n = left.min(512);
            if let Some(e) = self.app.engine.as_ref() {
                e.render_offline(&mut buf[..2 * n]);
            }
            left -= n;
            self.pump();
        }
        if let Some(e) = self.app.engine.as_ref() {
            e.render_offline(&mut []);
        }
        self.pump();
    }

    pub fn take(&mut self) -> Vec<AppEvent> {
        self.pump();
        std::mem::take(&mut self.events)
    }
}
