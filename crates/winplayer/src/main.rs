//! WinPlayer.exe: the controller ([`winplayer::app::App`]) and the screens
//! of the approved design ([`winplayer::ui::Screens`]) joined by the view
//! model ([`winplayer::bridge::Bridge`]).
//!
//! Start-up: DPI awareness and COM → single instance (a second launch hands
//! its files over and exits) → the sink window → settings, text encoding,
//! library index, playlists, history and the audio engine (`App::new`) →
//! language and theme → the main window → tray, SMTC / media keys →
//! session resume and command-line files (`App::start`) → message loop.
//! (A build with an update address asks it for the newest version a few
//! seconds later, at most once a day, on a worker thread; see
//! `winplayer::update`. A build without one makes no network request.)
//!
//! Shut-down (`AppEvent::Quit`, from Exit, the close button or the tray):
//! the App saves the session, playlists, history, caches and settings and
//! stops the engine and its worker threads; the window placement is saved,
//! the windows are destroyed and the sink removes the tray icon and SMTC
//! and ends the message loop. The App itself is dropped last.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("WinPlayer runs on Windows (cross-build with --target x86_64-pc-windows-gnu)");
}

#[cfg(windows)]
fn main() {
    std::process::exit(win::run());
}

#[cfg(windows)]
mod win {
    use std::cell::{Cell, RefCell};
    use std::collections::HashSet;
    use std::rc::{Rc, Weak};

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONULL};
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        PostMessageW, WM_APP, WM_APPCOMMAND, WM_DPICHANGED, WM_NCDESTROY, WM_QUERYENDSESSION,
        WM_SHOWWINDOW,
    };

    use winplayer::app::win::Sink;
    use winplayer::app::{App, AppConfig, AppEvent};
    use winplayer::bridge::{Bridge, Dialog, Shell};
    use winplayer::shell;
    use winplayer::ui::model::ViewModel;
    use winplayer::ui::{metrics, text, Screens, StartOptions};
    use wp_ui::window;

    /// Posted to a subclassed window to look for a new mini window.
    const WM_VISIBILITY: u32 = WM_APP + 0x60;
    const SUBCLASS_ID: usize = 0x5750;

    // Settings keys of the main window's placement (the C++ app's).
    const KEY_X: &str = "window.main.x";
    const KEY_Y: &str = "window.main.y";
    const KEY_H: &str = "window.main.h";
    // New with the Rust app (the C++ window had a fixed width); the C++ app
    // keeps keys it does not know, and a file without it starts at 340.
    const KEY_W: &str = "window.main.w";

    /// What the window subclass and the event subscriber share.
    struct Ctx {
        sink: Rc<Sink>,
        app: Weak<RefCell<App>>,
        screens: RefCell<Option<Screens>>,
        subclassed: RefCell<HashSet<isize>>,
        visibility_posted: Cell<bool>,
    }

    thread_local! {
        static CTX: RefCell<Option<Rc<Ctx>>> = const { RefCell::new(None) };
    }

    fn ctx() -> Option<Rc<Ctx>> {
        CTX.with(|c| c.borrow().clone())
    }

    impl Ctx {
        fn screens(&self) -> Option<Screens> {
            self.screens.borrow().clone()
        }

        fn owner(&self) -> HWND {
            self.screens().map(|s| s.top_hwnd()).unwrap_or_default()
        }

        /// Subclasses a mini window that appeared (a window was shown or
        /// hidden).
        ///
        /// The App is never told that the UI is visible
        /// (`App::set_ui_visible`): that only starts its 250 ms position
        /// ticks, and the screens do not use them — they read the position
        /// themselves, exactly when the clock, the seek bar or a lyric line
        /// is due to change, and only while a window is on screen.
        fn update_visibility(&self) {
            self.visibility_posted.set(false);
            let Some(s) = self.screens() else { return };
            if let Some(m) = s.mini_hwnd() {
                subclass(self, m);
            }
        }

        fn post_visibility(&self, h: HWND) {
            if !self.visibility_posted.replace(true) {
                // SAFETY: posts to our own window.
                unsafe {
                    let _ = PostMessageW(Some(h), WM_VISIBILITY, WPARAM(0), LPARAM(0));
                }
            }
        }

        fn save_placement(&self) {
            let Some(((x, y), (w, h))) = self.screens().and_then(|s| s.placement()) else {
                return;
            };
            let Some(app) = self.app.upgrade() else {
                return;
            };
            let Ok(mut a) = app.try_borrow_mut() else {
                return;
            };
            let st = a.settings_mut();
            st.set_int(KEY_X, x);
            st.set_int(KEY_Y, y);
            st.set_double(KEY_W, f64::from(w));
            st.set_double(KEY_H, f64::from(h));
            let _ = st.save();
        }
    }

    /// Hooks a window of the screens: media keys, DPI icons, visibility.
    fn subclass(c: &Ctx, h: HWND) {
        if h.is_invalid() || !c.subclassed.borrow_mut().insert(h.0 as isize) {
            return;
        }
        shell::icon::apply_window_icons(h, 0);
        // SAFETY: subclasses our own window on its thread; removed in
        // WM_NCDESTROY.
        unsafe {
            let _ = SetWindowSubclass(h, Some(subclass_proc), SUBCLASS_ID, 0);
        }
    }

    extern "system" fn subclass_proc(
        h: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        if let Some(c) = ctx() {
            match msg {
                WM_APPCOMMAND => {
                    if let Some(r) = c.sink.handle_main_message(h, msg, wp, lp) {
                        return r;
                    }
                }
                WM_DPICHANGED => {
                    let _ = c.sink.handle_main_message(h, msg, wp, lp);
                }
                WM_SHOWWINDOW => c.post_visibility(h),
                // Windows is ending the session: the process may be ended
                // without a Quit (the sink saves the App's state), so save
                // the placement now, as the C++ app did.
                WM_QUERYENDSESSION => c.save_placement(),
                WM_VISIBILITY => {
                    c.update_visibility();
                    return LRESULT(0);
                }
                WM_NCDESTROY => {
                    c.subclassed.borrow_mut().remove(&(h.0 as isize));
                    shell::icon::release_window_icons(h);
                    // SAFETY: removes the subclass installed by `subclass`.
                    unsafe {
                        let _ = RemoveWindowSubclass(h, Some(subclass_proc), SUBCLASS_ID);
                    }
                }
                _ => {}
            }
        }
        // SAFETY: the next procedure in the chain.
        unsafe { DefSubclassProc(h, msg, wp, lp) }
    }

    /// The platform's part of the bridge.
    struct WinShell {
        ctx: Weak<Ctx>,
    }

    impl Shell for WinShell {
        fn app(&self, f: &mut dyn FnMut(&mut App)) {
            if let Some(c) = self.ctx.upgrade() {
                c.sink.with_app(|a| f(a));
            }
        }

        fn dialog(&self, d: Dialog) {
            let Some(c) = self.ctx.upgrade() else { return };
            let owner = c.owner();
            let sink = &c.sink;
            match d {
                Dialog::AddMusicFolder => sink.add_music_folder_dialog(owner),
                Dialog::ImportPlaylist => sink.import_playlist_dialog(owner),
                Dialog::ExportPlaylist(id) => sink.export_playlist_dialog(owner, id),
                Dialog::DeletePlaylist(id) => sink.delete_playlist_confirmed(owner, id),
                Dialog::ClearHistory => sink.clear_history_confirmed(owner),
                Dialog::LanguageNotice => sink.language_notice(owner),
            }
        }

        fn show_in_folder(&self, path: &str) {
            shell::dialogs::show_in_explorer(path);
        }

        fn hide_window(&self) {
            let Some(c) = self.ctx.upgrade() else { return };
            if let Some(s) = c.screens() {
                s.hide();
            }
            c.update_visibility();
        }

        fn open_url(&self, url: &str) {
            shell::dialogs::open_url(url);
        }
    }

    /// The saved main window position (if its title bar lands on a monitor)
    /// and size.
    fn start_options(a: &App) -> StartOptions {
        let st = a.settings();
        let pos = (st.has(KEY_X) && st.has(KEY_Y))
            .then(|| (st.get_int(KEY_X, 0), st.get_int(KEY_Y, 0)))
            .filter(|&(x, y)| {
                // SAFETY: plain query.
                let m = unsafe {
                    MonitorFromPoint(
                        POINT {
                            x: x + 60,
                            y: y + 10,
                        },
                        MONITOR_DEFAULTTONULL,
                    )
                };
                !m.is_invalid()
            });
        let saved = |key| st.has(key).then(|| st.get_double(key, 0.0));
        let width = Some(metrics::start_width(saved(KEY_W)));
        let height = metrics::start_height(saved(KEY_H));
        StartOptions {
            pos,
            width,
            height,
            show: true,
        }
    }

    pub fn run() -> i32 {
        // `env::args` panics on an argument that is not valid Unicode (a
        // file name with an unpaired surrogate): skip such a path instead.
        let args: Vec<String> = std::env::args_os()
            .skip(1)
            .filter_map(|a| a.into_string().ok())
            .filter(|a| !a.is_empty())
            .collect();
        // Per-monitor DPI awareness and COM (STA) before any window.
        window::init();
        if shell::instance::forward_to_existing_instance(&args) {
            return 0;
        }
        if let Ok(f) = std::env::var("WP_LOG") {
            text::set_debug_log(Some(f));
        }

        let sink = match Sink::new() {
            Ok(s) => Rc::new(s),
            Err(e) => {
                eprintln!("WinPlayer: could not create its window: {e}");
                return 1;
            }
        };
        // Settings, system code page, library index, playlists, history and
        // the audio engine.
        let cfg = match AppConfig::windows() {
            Ok(c) => c,
            Err(e) => {
                shell::dialogs::warn(
                    HWND::default(),
                    &format!("WinPlayer could not open its data folder:\n{e}"),
                );
                return 1;
            }
        };
        let app = Rc::new(RefCell::new(App::new(cfg, sink.host())));
        sink.attach(&app);

        let c = Rc::new(Ctx {
            sink: Rc::clone(&sink),
            app: Rc::downgrade(&app),
            screens: RefCell::new(None),
            subclassed: RefCell::new(HashSet::new()),
            visibility_posted: Cell::new(false),
        });
        CTX.with(|x| *x.borrow_mut() = Some(Rc::clone(&c)));

        // Language (fixed for the session) and the theme (the screens apply
        // the saved choice).
        let opts = {
            let a = app.borrow();
            text::set_chinese(a.is_chinese());
            window::set_theme_mode(a.theme_mode());
            start_options(&a)
        };

        let bridge = Bridge::new(
            &app,
            Box::new(WinShell {
                ctx: Rc::downgrade(&c),
            }),
        );
        let gen = bridge.generation();
        let model: Rc<RefCell<dyn ViewModel>> = Rc::new(RefCell::new(bridge));
        let Some(screens) = Screens::new(model, opts) else {
            eprintln!("WinPlayer: could not create the main window");
            return 1;
        };
        *c.screens.borrow_mut() = Some(screens.clone());
        let main_hwnd = screens.main_hwnd();
        subclass(&c, main_hwnd);
        if let Some(m) = screens.mini_hwnd() {
            subclass(&c, m);
        }

        // App events → the screens (UI thread, no App borrow held).
        {
            let cw = Rc::downgrade(&c);
            sink.subscribe(move |events: &[AppEvent]| {
                let Some(c) = cw.upgrade() else { return };
                let refresh = Bridge::note_events(&gen, events);
                for e in events {
                    match e {
                        AppEvent::ShowWindow => {
                            if let Some(s) = c.screens() {
                                s.show();
                            }
                            c.update_visibility();
                        }
                        AppEvent::TrackFailed { path, message } => {
                            text::debug_log(&format!("track failed: {path}: {message}"));
                        }
                        AppEvent::DeviceError(m) => {
                            text::debug_log(&format!("audio device error: {m}"));
                        }
                        AppEvent::Quit => {
                            c.save_placement();
                            if let Some(s) = c.screens.borrow_mut().take() {
                                s.destroy();
                            }
                            return;
                        }
                        _ => {}
                    }
                }
                if refresh {
                    if let Some(s) = c.screens() {
                        s.refresh();
                    }
                }
            });
        }

        // Tray notifications are for when no window is on screen (hidden in
        // the tray or minimised). Called from inside App calls: it only
        // looks at the windows.
        {
            let cw = Rc::downgrade(&c);
            sink.set_ui_hidden_probe(move || {
                cw.upgrade()
                    .and_then(|c| c.screens.try_borrow().ok()?.clone())
                    .is_some_and(|s| !s.is_on_screen())
            });
        }
        // Tray, SMTC (or media-key hotkeys), the second-instance window.
        sink.init_shell(main_hwnd, true);
        // Session resume (paused), the library scan, command-line files.
        sink.with_app(|a| a.start(&args));
        c.update_visibility();

        let code = window::run();

        // The message loop ended without Quit (WM_QUIT from elsewhere):
        // save and stop now.
        sink.with_app(App::quit);
        if let Some(s) = c.screens.borrow_mut().take() {
            s.destroy();
        }
        sink.shutdown_shell();
        CTX.with(|x| x.borrow_mut().take());
        // Worker threads are stopped (App::quit); drop the App before the
        // sink it posts to.
        drop(app);
        drop(c);
        drop(sink);
        wp_ui::gfx::shutdown();
        code
    }
}
