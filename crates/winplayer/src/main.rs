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
//! seconds later, and once a day while it runs, on a worker thread; see
//! `winplayer::update`. A build without one makes no network request.)
//!
//! Shut-down (`AppEvent::Quit`, from Exit, the close button or the tray):
//! the App saves the session, playlists, history, caches and settings and
//! stops the engine and its worker threads; the window placement is saved,
//! the windows are destroyed and the sink removes the tray icon and SMTC
//! and ends the message loop. The App itself is dropped last.
//!
//! After an update (`winplayer::update::restart`) the old version then starts
//! the new one, and waits until it runs. `WinPlayer --version` says the
//! version and ends; the updater asks a new program that before it uses it.
//!
//! On Linux and macOS (`unix` below) the same steps with the same parts: the
//! sink is `winplayer::app::unix`, D-Bus or AppKit stands in for the tray
//! and SMTC, a socket for the instance window, and SIGTERM and its like quit.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn main() {
    eprintln!("WinPlayer runs on Windows, Linux and macOS");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn main() {
    if !said_version() {
        std::process::exit(unix::run());
    }
}

#[cfg(windows)]
fn main() {
    if !said_version() {
        std::process::exit(win::run());
    }
}

/// `--version`, as the only argument.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn said_version() -> bool {
    use std::io::Write;
    use winplayer::update::install::{version_line, VERSION_ARG};
    let mut args = std::env::args_os().skip(1);
    let asked = args.next().is_some_and(|a| a == VERSION_ARG) && args.next().is_none();
    if asked {
        // (Not `println`, which panics when nobody listens.)
        let line = version_line(env!("CARGO_PKG_VERSION"));
        let _ = writeln!(std::io::stdout(), "{line}");
    }
    asked
}

#[cfg(windows)]
mod win {
    use std::cell::{Cell, RefCell};
    use std::collections::HashSet;
    use std::rc::{Rc, Weak};

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        PostMessageW, WM_APP, WM_APPCOMMAND, WM_DPICHANGED, WM_NCDESTROY, WM_QUERYENDSESSION,
        WM_SHOWWINDOW,
    };

    use winplayer::app::win::Sink;
    use winplayer::app::{App, AppConfig, AppEvent, Background};
    use winplayer::bridge::{Bridge, Dialog, Shell};
    use winplayer::shell;
    use winplayer::ui::model::ViewModel;
    use winplayer::ui::{metrics, text, Left, Screens, StartOptions};
    use winplayer::uninstall::system::{system, System};
    use winplayer::update::install;
    use winplayer::update::restart::Session;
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
        /// How the windows were when the app quit.
        left: Cell<Left>,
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
            self.screens()
                .and_then(|s| s.top_id())
                .map(|id| id.hwnd())
                .unwrap_or_default()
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
            if let Some(m) = s.mini_id() {
                subclass(self, m.hwnd());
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

        fn note_windows(&self) {
            if let Some(s) = self.screens() {
                self.left.set(s.left());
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

        fn to_background(&self, how: Background) {
            let Some(c) = self.ctx.upgrade() else { return };
            if let Some(s) = c.screens() {
                s.to_background(how);
            }
            if how == Background::Tray {
                c.sink.note_hidden_to_tray();
            }
            c.update_visibility();
        }

        fn open_url(&self, url: &str) {
            shell::dialogs::open_url(url);
        }

        fn system(&self) -> Box<dyn System> {
            system()
        }
    }

    /// The saved main window position (if its title bar lands on a monitor)
    /// and size.
    fn start_options(a: &App, again: &Session) -> StartOptions {
        let st = a.settings();
        let pos = (st.has(KEY_X) && st.has(KEY_Y))
            .then(|| (st.get_int(KEY_X, 0), st.get_int(KEY_Y, 0)))
            .filter(|&(x, y)| window::on_screen(x + 60, y + 10));
        let saved = |key| st.has(key).then(|| st.get_double(key, 0.0));
        let width = Some(metrics::start_width(saved(KEY_W)));
        let height = metrics::start_height(saved(KEY_H));
        StartOptions {
            pos,
            width,
            height,
            show: again.away.is_none(),
            mini_pos: again.mini_pos,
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
        let after = Session::take();
        // Started under one of the names an update gives, with nothing under
        // the usual one: the power failed at the wrong moment.
        let repaired = std::env::current_exe()
            .ok()
            .and_then(|p| install::repair(&p));
        if let Some(program) = repaired {
            let _ = std::process::Command::new(program).args(&args).spawn();
            return 0;
        }
        // Per-monitor DPI awareness and COM (STA) before any window.
        window::init();
        if shell::instance::forward_to_existing_instance(&args) {
            if let Some(s) = after {
                s.confirm();
            }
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
        if let Some(s) = after {
            app.borrow_mut().after_update(s);
        }
        let again = after.unwrap_or_default();

        let c = Rc::new(Ctx {
            sink: Rc::clone(&sink),
            app: Rc::downgrade(&app),
            screens: RefCell::new(None),
            subclassed: RefCell::new(HashSet::new()),
            visibility_posted: Cell::new(false),
            left: Cell::default(),
        });
        CTX.with(|x| *x.borrow_mut() = Some(Rc::clone(&c)));

        // Language (fixed for the session) and the theme (the screens apply
        // the saved choice).
        let opts = {
            let a = app.borrow();
            text::set_chinese(a.is_chinese());
            window::set_theme_mode(a.theme_mode());
            start_options(&a, &again)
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
        let main_hwnd = screens.main_id().map(|id| id.hwnd()).unwrap_or_default();
        subclass(&c, main_hwnd);
        if let Some(m) = screens.mini_id() {
            subclass(&c, m.hwnd());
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
                            c.note_windows();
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
        if let Some(how) = again.away {
            screens.to_background(how);
            if how == Background::Tray {
                sink.note_hidden_to_tray();
            }
        }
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
        let restart = app.borrow_mut().take_restart();
        let left = c.left.get();
        // Worker threads are stopped (App::quit); drop the App before the
        // sink it posts to.
        drop(app);
        drop(c);
        drop(sink);
        wp_ui::gfx::shutdown();
        shell::instance::release();
        if let Some(mut r) = restart {
            (r.session.away, r.session.mini_pos) = (left.away, left.mini_pos);
            r.run();
        }
        code
    }
}

/// The app on Linux and macOS.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix {
    use std::cell::RefCell;
    use std::rc::Rc;

    use winplayer::app::unix::Sink;
    use winplayer::app::{App, AppConfig};
    use winplayer::shell::{diag, instance_unix};
    use winplayer::update::restart::Session;
    use wp_ui::window;

    use screens::Windows;

    pub fn run() -> i32 {
        let after = Session::take();
        diag::start();
        // Not `env::args`, which panics on an argument that is not valid
        // Unicode: skip such a path instead.
        let args: Vec<String> = std::env::args_os()
            .skip(1)
            .filter_map(|a| a.into_string().ok())
            .collect();
        let args = instance_unix::file_args(&args);
        if instance_unix::forward_to_existing_instance(&args) {
            diag::step("a running instance took over");
            if let Some(s) = after {
                s.confirm();
            }
            return 0;
        }
        wp_ui::gfx::preload();
        diag::step("connecting to the display");
        window::init();
        diag::step("connected");
        // For taskbars that do not find the menu entry's icon. (On macOS
        // the app's bundle has it.)
        #[cfg(target_os = "linux")]
        if let Some(i) = winplayer::shell::linux::icon::app_icons().pop() {
            window::set_app_icon(i.rgba, i.width, i.height);
        }

        let sink = Rc::new(Sink::new());
        // From here on a signal waits for the event loop and then exits
        // properly.
        let _ = sink.watch_signals();
        let cfg = match AppConfig::unix() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("WinPlayer could not open its data folder: {e}");
                return 1;
            }
        };
        diag::step(format_args!("data folder {:?}", cfg.data_dir));
        let app = Rc::new(RefCell::new(App::new(cfg, sink.host())));
        sink.attach(&app);
        sink.save_on_exit();
        if let Some(s) = after {
            diag::step(format_args!("after an update: {s:?}"));
            app.borrow_mut().after_update(s);
        }
        let again = after.unwrap_or_default();

        diag::step("data loaded; creating the main window");
        let Some(windows) = Windows::create(&sink, &app, &again) else {
            eprintln!("WinPlayer: could not create the main window");
            return 1;
        };
        diag::step("main window created; starting the desktop integration");
        // Tray, media keys, notifications, files from later launches.
        sink.init_shell(windows.main_id(), true);
        diag::step("desktop integration started");
        windows.go_away(&sink, again.away);
        // Session resume (paused), the library scan, command-line files.
        sink.with_app(|a| a.start(&args));
        diag::step(format_args!("app started with {args:?}"));
        diag::watch_windows();

        let code = window::run();
        diag::step(format_args!("the event loop ended with {code}"));

        // The loop ended without Quit (the display is gone): save now.
        sink.with_app(App::quit);
        windows.destroy();
        sink.shutdown_shell();
        let restart = app.borrow_mut().take_restart();
        let left = windows.left();
        // Worker threads are stopped (App::quit); drop the App before the
        // sink it posts to.
        drop(app);
        drop(sink);
        wp_ui::gfx::shutdown();
        diag::step("done");
        if let Some(mut r) = restart {
            (r.session.away, r.session.mini_pos) = (left.away, left.mini_pos);
            r.run();
        }
        code
    }

    mod screens {
        use std::cell::{Cell, RefCell};
        use std::rc::{Rc, Weak};

        use winplayer::app::unix::{ColorScheme, Confirm, ConfirmKind, Sink, UiRequest};
        use winplayer::app::{App, AppEvent, Background, Command};
        use winplayer::bridge::{Bridge, Dialog, Shell};
        use winplayer::shell::{self, diag};
        use winplayer::ui::model::ViewModel;
        use winplayer::ui::{
            metrics, text, Left, Message, MessageKind, Screens, StartOptions, TrayAct,
        };
        use winplayer::uninstall::system::{system, System};
        use winplayer::update::restart::Session;
        use wp_ui::window::{self, WinId};

        // The main window's placement: the keys of the Windows app.
        const KEY_X: &str = "window.main.x";
        const KEY_Y: &str = "window.main.y";
        const KEY_W: &str = "window.main.w";
        const KEY_H: &str = "window.main.h";
        /// The desktop's preference as last heard: D-Bus tells it a moment
        /// after the first frame, which would flash in the other colours.
        const KEY_DARK: &str = "desktop.dark";

        /// What the bridge, the event subscriber and the sink's hooks share.
        struct Ctx {
            sink: Weak<Sink>,
            app: Weak<RefCell<App>>,
            screens: RefCell<Option<Screens>>,
            /// How the windows were when the app quit.
            left: Cell<Left>,
        }

        impl Ctx {
            fn screens(&self) -> Option<Screens> {
                self.screens.borrow().clone()
            }

            fn owner(&self) -> WinId {
                self.screens()
                    .and_then(|s| s.top_id())
                    .unwrap_or(WinId::from_raw(0))
            }

            fn note_windows(&self) {
                if let Some(s) = self.screens() {
                    self.left.set(s.left());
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

        /// The platform's part of the bridge.
        struct UnixShell {
            ctx: Weak<Ctx>,
        }

        impl UnixShell {
            fn sink(&self) -> Option<Rc<Sink>> {
                self.ctx.upgrade()?.sink.upgrade()
            }
        }

        impl Shell for UnixShell {
            fn app(&self, f: &mut dyn FnMut(&mut App)) {
                if let Some(s) = self.sink() {
                    s.with_app(|a| f(a));
                }
            }

            fn dialog(&self, d: Dialog) {
                let (Some(c), Some(sink)) = (self.ctx.upgrade(), self.sink()) else {
                    return;
                };
                let owner = c.owner();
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
                if let Some(s) = self.sink() {
                    s.show_in_folder(path);
                }
            }

            fn to_background(&self, how: Background) {
                if let Some(s) = self.ctx.upgrade().and_then(|c| c.screens()) {
                    s.to_background(how);
                }
                if let (Background::Tray, Some(s)) = (how, self.sink()) {
                    s.note_hidden_to_tray();
                }
            }

            fn open_url(&self, url: &str) {
                shell::unix::open_url(url);
            }

            fn system(&self) -> Box<dyn System> {
                system()
            }
        }

        /// The saved main window position (if its title bar lands on a
        /// monitor) and size.
        fn start_options(a: &App, again: &Session) -> StartOptions {
            let st = a.settings();
            let pos = (st.has(KEY_X) && st.has(KEY_Y))
                .then(|| (st.get_int(KEY_X, 0), st.get_int(KEY_Y, 0)))
                .filter(|&(x, y)| window::on_screen(x + 60, y + 10));
            let saved = |key| st.has(key).then(|| st.get_double(key, 0.0));
            StartOptions {
                pos,
                width: Some(metrics::start_width(saved(KEY_W))),
                height: metrics::start_height(saved(KEY_H)),
                show: again.away.is_none(),
                mini_pos: again.mini_pos,
            }
        }

        fn follow_color_scheme(sink: &Sink, s: ColorScheme) {
            let dark = s == ColorScheme::Dark;
            window::set_system_dark(dark);
            sink.with_app(|a| {
                if a.settings().get_bool(KEY_DARK, false) != dark {
                    a.settings_mut().set_bool(KEY_DARK, dark);
                }
            });
        }

        /// Shows a question or message of the sink.
        fn show_confirm(screens: &Screens, c: Confirm) {
            let kind = match c.kind {
                ConfirmKind::Question => MessageKind::Question,
                ConfirmKind::Info => MessageKind::Info,
                ConfirmKind::Warning => MessageKind::Warning,
            };
            let text = c.text.clone();
            screens.message(Message { kind, text }, move |yes| c.answer(yes));
        }

        fn show_tray_menu(screens: &Screens, sink: &Weak<Sink>, x: i32, y: i32) {
            let sink = sink.clone();
            screens.tray_menu(x, y, move |act| {
                if let Some(s) = sink.upgrade() {
                    s.command(match act {
                        TrayAct::PlayPause => Command::PlayPause,
                        TrayAct::Prev => Command::Prev,
                        TrayAct::Next => Command::Next,
                        TrayAct::Show => Command::ShowWindow,
                        TrayAct::Exit => Command::Exit,
                    });
                }
            });
        }

        /// The app's windows, connected to the App and the sink.
        pub struct Windows {
            ctx: Rc<Ctx>,
            main: WinId,
        }

        impl Windows {
            pub fn create(
                sink: &Rc<Sink>,
                app: &Rc<RefCell<App>>,
                again: &Session,
            ) -> Option<Windows> {
                let ctx = Rc::new(Ctx {
                    sink: Rc::downgrade(sink),
                    app: Rc::downgrade(app),
                    screens: RefCell::new(None),
                    left: Cell::default(),
                });
                // Language (fixed for the session) and the theme.
                let opts = {
                    let a = app.borrow();
                    text::set_chinese(a.is_chinese());
                    window::set_system_dark(a.settings().get_bool(KEY_DARK, false));
                    window::set_theme_mode(a.theme_mode());
                    start_options(&a, again)
                };
                let bridge = Bridge::new(
                    app,
                    Box::new(UnixShell {
                        ctx: Rc::downgrade(&ctx),
                    }),
                );
                let gen = bridge.generation();
                let model: Rc<RefCell<dyn ViewModel>> = Rc::new(RefCell::new(bridge));
                let screens = Screens::new(model, opts)?;
                let main = screens.main_id()?;
                *ctx.screens.borrow_mut() = Some(screens);

                // App events → the screens (no App borrow held).
                let c = Rc::clone(&ctx);
                sink.subscribe(move |events: &[AppEvent]| {
                    let refresh = Bridge::note_events(&gen, events);
                    if diag::on() {
                        for e in events {
                            if !matches!(e, AppEvent::Position { .. }) {
                                diag::step(format_args!("event {e:?}"));
                            }
                        }
                    }
                    for e in events {
                        match e {
                            AppEvent::ShowWindow => {
                                if let Some(s) = c.screens() {
                                    s.show();
                                }
                            }
                            AppEvent::Quit => {
                                c.note_windows();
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

                let c = Rc::downgrade(&ctx);
                sink.set_ui(move |r| {
                    let Some((c, screens)) = c.upgrade().and_then(|c| c.screens().map(|s| (c, s)))
                    else {
                        return;
                    };
                    match r {
                        UiRequest::Confirm(q) => show_confirm(&screens, q),
                        UiRequest::TrayMenu { x, y } => show_tray_menu(&screens, &c.sink, x, y),
                        UiRequest::DialogClosed => screens.dialog_closed(),
                        UiRequest::ColorScheme(s) => {
                            if let Some(sink) = c.sink.upgrade() {
                                follow_color_scheme(&sink, s);
                            }
                        }
                    }
                });

                // Notifications are for when no window is on screen. Called
                // from inside App calls: it only looks at the windows.
                let c = Rc::downgrade(&ctx);
                sink.set_ui_hidden_probe(move || {
                    c.upgrade()
                        .and_then(|c| c.screens.try_borrow().ok()?.clone())
                        .is_some_and(|s| !s.is_on_screen())
                });
                Some(Windows { ctx, main })
            }

            pub fn main_id(&self) -> WinId {
                self.main
            }

            /// After an update: as the window was.
            pub fn go_away(&self, sink: &Sink, how: Option<Background>) {
                if let (Some(how), Some(s)) = (how, self.ctx.screens()) {
                    s.to_background(how);
                    if how == Background::Tray {
                        sink.started_in_tray();
                    }
                }
            }

            /// How the windows were when the app quit, and where the strip
            /// was.
            pub fn left(&self) -> Left {
                self.ctx.left.get()
            }

            pub fn destroy(&self) {
                let screens = self.ctx.screens.borrow_mut().take();
                if let Some(s) = screens {
                    s.destroy();
                }
            }
        }
    }
}
