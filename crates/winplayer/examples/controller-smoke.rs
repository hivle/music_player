//! controller-smoke: the controller end to end, without the UI. On Linux
//! it is another program with the same purpose: see `mod linux` below.
//!
//! On Windows:
//!
//! Generates a small library (two 1.5 s WAV tones and a BMP cover in one
//! album folder) under `%TEMP%`, creates the sink window and the [`App`]
//! on a fresh data directory, scans, plays the album through the real
//! engine (WASAPI), asks the cover cache for the cover, and prints every
//! [`AppEvent`]. Quits when both tracks have played (or after 30 s), then
//! checks what was saved.
//!
//! Then it checks single-instance forwarding: it launches itself with
//! `--forward <file>` (a "second instance", which hands the file to this
//! one through `WM_COPYDATA` and exits) and waits for that file to play as
//! a Files queue.
//!
//! Exit code 0 when two tracks started, the history holds both, the cover
//! decoded, the forwarded file played and the session was saved; 1
//! otherwise.

#[cfg(not(any(windows, target_os = "linux")))]
fn main() {
    eprintln!("controller-smoke runs on Windows and Linux only");
    std::process::exit(2);
}

#[cfg(target_os = "linux")]
fn main() {
    std::process::exit(linux::run());
}

#[cfg(windows)]
fn main() {
    std::process::exit(smoke::run());
}

#[cfg(windows)]
mod smoke {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::time::Instant;

    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, KillTimer, PostQuitMessage, SetTimer, TranslateMessage, MSG,
        WM_TIMER,
    };

    use winplayer::app::win::Sink;
    use winplayer::app::{App, AppConfig, AppEvent, EnginePlayState, ListRef, QueueSource, Repeat};
    use winplayer::covers::Cover;
    use wp_core::paths;

    fn write_wav(path: &str, seconds: f64, freq: f64) {
        let rate = 44_100u32;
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
            let s = ((f64::from(i) * freq * std::f64::consts::TAU / f64::from(rate)).sin() * 4000.0)
                as i16;
            v.extend_from_slice(&s.to_le_bytes());
            v.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(path, v).expect("write wav");
    }

    /// A 200×200 24-bit BMP in one colour.
    fn write_bmp(path: &str, rgb: (u8, u8, u8)) {
        let (w, h) = (200u32, 200u32);
        let row = (w * 3).div_ceil(4) * 4;
        let size = row * h;
        let mut v = Vec::new();
        v.extend_from_slice(b"BM");
        v.extend_from_slice(&(54 + size).to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&54u32.to_le_bytes());
        v.extend_from_slice(&40u32.to_le_bytes());
        v.extend_from_slice(&(w as i32).to_le_bytes());
        v.extend_from_slice(&(h as i32).to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&24u16.to_le_bytes());
        v.extend_from_slice(&[0u8; 24]);
        for _ in 0..h {
            for _ in 0..w {
                v.extend_from_slice(&[rgb.2, rgb.1, rgb.0]);
            }
            v.resize(v.len() + (row - w * 3) as usize, 0);
        }
        std::fs::write(path, v).expect("write bmp");
    }

    pub fn run() -> i32 {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.first().map(String::as_str) == Some("--forward") {
            // The "second instance".
            let forwarded = winplayer::shell::instance::forward_to_existing_instance(&args[1..]);
            println!("second instance: forwarded {}", forwarded);
            return if forwarded { 0 } else { 3 };
        }
        // SAFETY: COM for the UI thread, as the app's main does.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if winplayer::shell::instance::forward_to_existing_instance(&[]) {
            eprintln!("another WinPlayer runs: it got the focus");
            return 1;
        }
        let base = paths::join(
            &std::env::temp_dir().to_string_lossy(),
            &format!("wp-smoke-{}", std::process::id()),
        );
        let _ = std::fs::remove_dir_all(&base);
        let album = paths::join(&base, "Music\\Paper Lanterns");
        paths::create_dirs(&album).expect("dirs");
        write_wav(&paths::join(&album, "01 First Light.wav"), 1.5, 440.0);
        write_wav(&paths::join(&album, "02 Second Wind.wav"), 1.5, 660.0);
        write_bmp(&paths::join(&album, "cover.bmp"), (0x33, 0x66, 0x99));
        std::fs::write(
            paths::join(&album, "01 First Light.lrc"),
            "[00:00.00]第一行\n[00:00.00]First line\n[00:00.80]Second line\n",
        )
        .expect("lrc");
        let data = paths::join(&base, "data");
        std::env::set_var("WP_DATA_DIR", &data);

        let mut cfg = match AppConfig::windows() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("config: {e}");
                return 1;
            }
        };
        cfg.default_music_folder = Some(paths::join(&base, "Music"));
        let sink = match Sink::new() {
            Ok(s) => s,
            Err(e) => {
                eprintln!("sink window: {e}");
                return 1;
            }
        };
        let app = Rc::new(RefCell::new(App::new(cfg, sink.host())));
        sink.attach(&app);
        if let Some(e) = app.borrow().engine_error() {
            println!("engine error: {e}");
        }

        let t0 = Instant::now();
        let started = Rc::new(Cell::new(0usize));
        let cover_ok = Rc::new(Cell::new(false));
        let played = Rc::new(Cell::new(false));
        let forward = Rc::new(Cell::new(0u8)); // 0 not yet, 1 launched, 2 playing
        let first = paths::join(&album, "01 First Light.wav");
        {
            let app = Rc::downgrade(&app);
            let (started, cover_ok, played) = (
                Rc::clone(&started),
                Rc::clone(&cover_ok),
                Rc::clone(&played),
            );
            let forward = Rc::clone(&forward);
            sink.subscribe(move |events| {
                let Some(app) = app.upgrade() else {
                    return;
                };
                for e in events {
                    match e {
                        AppEvent::Position { .. } => {} // printed every 250 ms: too chatty
                        _ => println!("[{:6.3}] {e:?}", t0.elapsed().as_secs_f64()),
                    }
                    match e {
                        AppEvent::ScanProgress(s) if !s.scanning && !played.get() => {
                            let mut a = app.borrow_mut();
                            let key = a.library().albums().first().map(|al| al.key.clone());
                            println!(
                                "  library: {} tracks, {} albums",
                                a.library().tracks().len(),
                                a.library().albums().len()
                            );
                            if let Some(k) = key {
                                played.set(true);
                                a.set_repeat(Repeat::Off);
                                a.play_album(&k, false);
                            }
                        }
                        AppEvent::TrackChanged => {
                            let a = app.borrow();
                            if let Some(t) = a.now_playing() {
                                if forward.get() == 0 {
                                    started.set(
                                        started.get().max(a.now_playing_row().map_or(0, |r| r + 1)),
                                    );
                                }
                                println!(
                                    "  now playing: {} (from {:?})",
                                    winplayer::app::track_title(t),
                                    a.queue_source()
                                );
                                if forward.get() == 1 && *a.queue_source() == QueueSource::Files {
                                    println!("  the forwarded file plays: quitting");
                                    forward.set(2);
                                    drop(a);
                                    app.borrow_mut().quit();
                                    continue;
                                }
                                if let Cover::Ready { bitmap, .. } = a.covers().get(&t.path, 128) {
                                    println!("  cover ready at once: {}x{}", bitmap.w, bitmap.h);
                                    cover_ok.set(true);
                                }
                            }
                        }
                        AppEvent::CoverReady => {
                            let a = app.borrow();
                            if let Some(t) = a.now_playing() {
                                if let Cover::Ready { bitmap, .. } = a.covers().get(&t.path, 128) {
                                    println!(
                                        "  cover {}x{}, average #{:06x}",
                                        bitmap.w,
                                        bitmap.h,
                                        a.covers().average_color(&t.path).unwrap_or(0)
                                    );
                                    cover_ok.set(true);
                                }
                            }
                        }
                        AppEvent::LyricsChanged => {
                            let a = app.borrow();
                            if let Some(l) = a.lyrics() {
                                println!("  lyrics: {} lines from {}", l.lines.len(), l.source);
                            }
                        }
                        AppEvent::PlayState(s) => {
                            let done = *s == EnginePlayState::Stopped
                                && played.get()
                                && started.get() >= 2;
                            if done && forward.get() == 0 {
                                println!("  both tracks played: launching a second instance");
                                forward.set(1);
                                let exe = std::env::current_exe().expect("exe");
                                match std::process::Command::new(exe)
                                    .arg("--forward")
                                    .arg(&first)
                                    .spawn()
                                {
                                    Ok(_) => {}
                                    Err(e) => {
                                        println!("  cannot launch: {e}");
                                        app.borrow_mut().quit();
                                    }
                                }
                            }
                        }
                        AppEvent::Quit => println!("  quit"),
                        _ => {}
                    }
                }
            });
        }
        sink.init_shell(HWND::default(), true);
        println!(
            "smtc active: {}, closing: {:?}",
            sink.smtc_active(),
            sink.host().background()
        );
        {
            let mut a = app.borrow_mut();
            a.set_ui_visible(true);
            a.start(&[]);
        }

        // Safety net: quit after 30 s.
        // SAFETY: a thread timer, handled in the loop below.
        let guard = unsafe { SetTimer(None, 0, 30_000, None) };
        let mut msg = MSG::default();
        // SAFETY: the standard message loop.
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                if msg.message == WM_TIMER && msg.hwnd.is_invalid() && msg.wParam.0 == guard {
                    let _ = KillTimer(None, guard);
                    println!("timeout");
                    let quitting = app.borrow().is_quitting();
                    if quitting {
                        PostQuitMessage(1);
                    } else {
                        app.borrow_mut().quit(); // Quit event → the sink posts WM_QUIT
                    }
                    continue;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        let a = app.borrow();
        let history = a.list(ListRef::History).map_or(0, |h| h.len());
        let session = paths::is_file(&paths::join(&data, winplayer::app::QUEUE_FILE_NAME));
        let thumbs = std::fs::read_dir(paths::join(&data, "covers")).map_or(0, |d| d.count());
        println!(
            "result: tracks started {}, history {history}, cover {}, session saved {session}, thumbnails {thumbs}, {:.1} s",
            started.get(),
            cover_ok.get(),
            t0.elapsed().as_secs_f64()
        );
        println!("forwarded file played: {}", forward.get() == 2);
        let ok =
            started.get() >= 2 && history == 2 && cover_ok.get() && session && forward.get() == 2;
        drop(a);
        drop(sink);
        let _ = std::fs::remove_dir_all(&base);
        if ok {
            0
        } else {
            1
        }
    }
}

/// The app's host on Linux, driven from outside as a desktop does it.
///
/// ```text
/// dbus-run-session -- controller-smoke [program]
/// ```
///
/// needs `playerctl`, `pactl` and a sound server whose default sink may be
/// played to (a PulseAudio null sink will do). It generates a small library
/// in a temporary home directory and starts `program` there: `WinPlayer`,
/// or by default itself with `--player`, the App on the window-less event
/// loop. Then it checks, in order: files from the command line play, MPRIS
/// sees and steers them, a paused player sleeps, a second launch hands its
/// file over, SIGTERM saves the session, and the next start resumes it
/// paused. Exit code 0 if all of that worked.
#[cfg(target_os = "linux")]
mod linux {
    use std::cell::RefCell;
    use std::os::unix::fs::DirBuilderExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::rc::Rc;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use winplayer::app::unix::{EventLoop, HeadlessLoop, Sink};
    use winplayer::app::{App, AppConfig};
    use winplayer::shell::instance_unix;
    use wp_ui::window::WinId;

    type Check<T = ()> = Result<T, String>;

    pub fn run() -> i32 {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.first().map(String::as_str) == Some("--player") {
            return player(&args[1..]);
        }
        let mut program = vec![
            std::env::current_exe().expect("exe").into_os_string(),
            "--player".into(),
        ];
        if let Some(p) = args.first() {
            program = vec![p.into()];
        }
        let base = std::env::temp_dir().join(format!("wp-smoke-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let mut t = Test {
            base: base.clone(),
            program,
            player: None,
        };
        let result = t.run();
        if let Some(mut p) = t.player.take() {
            let _ = p.kill();
            let _ = p.wait();
        }
        let _ = std::fs::remove_dir_all(&base);
        match result {
            Ok(()) => {
                println!("ok");
                0
            }
            Err(e) => {
                println!("FAILED: {e}");
                1
            }
        }
    }

    /// The app without windows: what `main` does, on a [`HeadlessLoop`].
    fn player(args: &[String]) -> i32 {
        let args = instance_unix::file_args(args);
        if instance_unix::forward_to_existing_instance(&args) {
            return 0;
        }
        let lp = HeadlessLoop::new();
        let sink = Sink::with_loop(Arc::clone(&lp) as Arc<dyn EventLoop>);
        sink.watch_signals().expect("signals");
        let cfg = AppConfig::unix().expect("data folder");
        let app = Rc::new(RefCell::new(App::new(cfg, sink.host())));
        sink.attach(&app);
        sink.init_shell(WinId::from_raw(0), true);
        sink.with_app(|a| a.start(&args));
        lp.run()
    }

    struct Test {
        base: PathBuf,
        program: Vec<std::ffi::OsString>,
        player: Option<Child>,
    }

    impl Test {
        fn command(&self) -> Command {
            let mut c = Command::new(&self.program[0]);
            c.args(&self.program[1..])
                .stdin(Stdio::null())
                .env("HOME", &self.base)
                .env("XDG_RUNTIME_DIR", self.base.join("run"))
                .env("WP_DATA_DIR", self.data())
                .env_remove("XDG_CONFIG_HOME");
            c
        }

        fn data(&self) -> PathBuf {
            self.base.join("data")
        }

        fn pid(&self) -> u32 {
            self.player.as_ref().map_or(0, Child::id)
        }

        fn start(&mut self, files: &[&Path]) -> Check {
            let child = self.command().args(files).spawn();
            self.player = Some(child.map_err(|e| format!("cannot start the player: {e}"))?);
            Ok(())
        }

        /// SIGTERM, and a clean exit within 10 s.
        fn terminate(&mut self) -> Check {
            let mut p = self.player.take().ok_or("not running")?;
            let t = Instant::now();
            say(&["kill", "-TERM", &p.id().to_string()]);
            let status = wait("the exit after SIGTERM", || p.try_wait().ok().flatten())?;
            println!("  exited after {} ms: {status}", t.elapsed().as_millis());
            if !status.success() {
                return Err(format!("SIGTERM ended the player with {status}"));
            }
            Ok(())
        }

        fn run(&mut self) -> Check {
            let album = self.base.join("Music/Paper Lanterns");
            std::fs::create_dir_all(&album).map_err(|e| e.to_string())?;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(self.base.join("run"))
                .map_err(|e| e.to_string())?;
            let song = |name: &str| album.join(format!("{name}.wav"));
            let (one, two, three) = (
                song("01 First Light"),
                song("02 Second Wind"),
                song("03 Third Rail"),
            );
            for (f, hz) in [(&one, 440.0), (&two, 660.0), (&three, 880.0)] {
                write_wav(f, 60.0, hz);
            }

            println!("play files from the command line");
            self.start(&[&one, &two])?;
            shows("status", "Playing")?;
            shows("metadata title", "01 First Light")?;
            wait("sound", || (streams() == 1).then_some(()))?;

            println!("MPRIS");
            playerctl("next");
            shows("metadata title", "02 Second Wind")?;
            shows("status", "Playing")?;
            playerctl("previous");
            shows("metadata title", "01 First Light")?;
            playerctl("volume 0.5");
            wait("the volume", || {
                playerctl("volume").starts_with("0.5").then_some(())
            })?;
            playerctl("next");
            shows("metadata title", "02 Second Wind")?;
            playerctl("position 30");
            wait("the seek", || {
                playerctl("position")
                    .parse::<f64>()
                    .is_ok_and(|p| (30.0..32.0).contains(&p))
                    .then_some(())
            })?;
            playerctl("pause");
            shows("status", "Paused")?;
            wait("silence", || (streams() == 0).then_some(()))?;
            asleep(self.pid(), "paused")?;

            println!("a second launch");
            let t = Instant::now();
            let second = self.command().arg(&three).status();
            println!("  returned after {} ms", t.elapsed().as_millis());
            if !second.is_ok_and(|s| s.success()) {
                return Err("the second launch failed".into());
            }
            shows("metadata title", "03 Third Rail")?;
            shows("status", "Playing")?;

            println!("SIGTERM");
            playerctl("position 20");
            wait("the seek", || {
                playerctl("position").starts_with("2").then_some(())
            })?;
            self.terminate()?;
            let read = |name: &str| {
                std::fs::read(self.data().join(name))
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default()
            };
            for (file, text) in [
                ("queue.m3u8", "03 Third Rail.wav"),
                ("history.m3u8", "01 First Light.wav"),
                ("settings.ini", "playback.volume=0.5"),
                ("settings.ini", "session.index=0"),
                // The scan found what was never played, too.
                ("library.rs.idx", "Paper Lanterns"),
            ] {
                if !read(file).contains(text) {
                    return Err(format!("{file} lacks {text:?}: {}", read(file)));
                }
            }

            println!("the next start");
            self.start(&[])?;
            shows("status", "Paused")?;
            shows("metadata title", "03 Third Rail")?;
            let at = playerctl("position");
            println!("  resumed at {at}");
            if !at.parse::<f64>().is_ok_and(|p| (20.0..25.0).contains(&p)) {
                return Err(format!("resumed at {at:?}"));
            }
            if streams() != 0 {
                return Err("it plays".into());
            }
            asleep(self.pid(), "just started")?;
            playerctl("play");
            shows("status", "Playing")?;
            wait("sound", || (streams() == 1).then_some(()))?;
            self.terminate()
        }
    }

    /// Runs a tool; its output, trimmed.
    fn say(cmd: &[&str]) -> String {
        Command::new(cmd[0])
            .args(&cmd[1..])
            .stderr(Stdio::null())
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default()
    }

    fn playerctl(args: &str) -> String {
        let mut cmd = vec!["playerctl", "-p", "winplayer"];
        cmd.extend(args.split(' '));
        say(&cmd)
    }

    fn wait<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> Check<T> {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(v) = f() {
                return Ok(v);
            }
            if Instant::now() > end {
                return Err(format!("no sign of {what} after 10 s"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn shows(property: &str, want: &str) -> Check {
        let mut last = String::new();
        wait(want, || {
            last = playerctl(property);
            (last == want).then_some(())
        })
        .map_err(|e| format!("{e}: {property} is {last:?}"))?;
        println!("  {property}: {want}");
        Ok(())
    }

    /// Streams on the sound server.
    fn streams() -> usize {
        say(&["pactl", "list", "short", "sink-inputs"])
            .lines()
            .count()
    }

    /// How often any thread of the process was woken so far.
    fn wakeups(pid: u32) -> u64 {
        let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
            return 0;
        };
        tasks
            .flatten()
            .filter_map(|t| std::fs::read_to_string(t.path().join("status")).ok())
            .flat_map(|s| {
                s.lines()
                    .filter(|l| l.contains("ctxt_switches"))
                    .filter_map(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
                    .collect::<Vec<_>>()
            })
            .sum()
    }

    /// Once things have settled, no thread wakes for five seconds.
    fn asleep(pid: u32, when: &str) -> Check {
        // (The history is written 2 s after it changed.)
        wait("a quiet second", || {
            let n = wakeups(pid);
            std::thread::sleep(Duration::from_secs(1));
            (wakeups(pid) == n).then_some(())
        })?;
        std::thread::sleep(Duration::from_secs(2));
        let n = wakeups(pid);
        std::thread::sleep(Duration::from_secs(5));
        let woken = wakeups(pid) - n;
        println!("  {when}: {woken} wake-ups in 5 s (of {n} so far)");
        if n == 0 || woken != 0 {
            return Err(format!("{woken} wake-ups while idle"));
        }
        Ok(())
    }

    fn write_wav(path: &Path, seconds: f64, freq: f64) {
        let rate = 44_100u32;
        let frames = (seconds * f64::from(rate)) as u32;
        let len = frames * 4;
        let mut v = Vec::with_capacity(44 + len as usize);
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + len).to_le_bytes());
        v.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
        v.extend_from_slice(&rate.to_le_bytes());
        v.extend_from_slice(&(rate * 4).to_le_bytes());
        v.extend_from_slice(b"\x04\0\x10\0data");
        v.extend_from_slice(&len.to_le_bytes());
        for i in 0..frames {
            let t = f64::from(i) / f64::from(rate);
            let s = ((t * freq * std::f64::consts::TAU).sin() * 4000.0) as i16;
            v.extend_from_slice(&s.to_le_bytes());
            v.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(path, v).expect("write wav");
    }
}
