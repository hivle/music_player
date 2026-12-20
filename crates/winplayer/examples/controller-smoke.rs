//! controller-smoke: the controller end to end on Windows, without the UI.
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

#[cfg(not(windows))]
fn main() {
    eprintln!("controller-smoke drives the Windows shell and runs on Windows only");
    std::process::exit(2);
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
            "smtc active: {}, tray: {}",
            sink.smtc_active(),
            sink.host().has_tray()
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
