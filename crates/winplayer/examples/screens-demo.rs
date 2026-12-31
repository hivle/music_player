// The real screens (crates/winplayer/src/ui) with the FakeModel: the
// invented content of docs/design/mockup/data.js, nothing plays.
//
//     screens-demo [--screen playlist|albums|artists|artist|songs|history|lyrics|nolyrics|
//                            menu|options|picker|upnext|empty|mini|minilist|
//                            ask|uninstall]
//                  [--pin]
//                  [--theme light|dark|system] [--mode light|dark|system]
//                  [--pos X,Y] [--width W] [--height H]
//                  [--closing tray|minimise|dock|exit] [--no-sound]
//                  [--no-bars] [--paused] [--live] [--zh] [--log FILE] [--update VERSION]
//                  [--step download|restarting|connection|notready|damaged|
//                          diskfull|noaccess|wontstart|0..100]
//                  [--data DIR]
//
// --screen puts the window in the state the matching mockup screen shows
// (selection, hover, open popup); --closing says what closing the window
// can do on this pretend desktop; the jumping bars stand still at the
// mockup's step 52 (--no-bars switches them off); --live lets the fake
// clock run, and the bars move; --update
// shows the update banner for that version under the title bar (and the
// Options toggle), --step another state of it (`download`: it can only be
// downloaded by hand; 60: so many percent have come); --data is the data folder the uninstall question names.
// Commands the screens send are printed on stderr.
//
// (Plain comments, not doc comments: a development shim include!s this
// file.)

fn main() {
    demo::main();
}

mod demo {
    use std::cell::RefCell;
    use std::rc::Rc;

    use winplayer::ui::fake::FakeModel;
    use winplayer::ui::model::*;
    use winplayer::ui::{text, Demo, Screens, StartOptions};
    use winplayer::uninstall::{Plan, Report};
    use wp_ui::theme::Mode;
    use wp_ui::window;

    /// The fake model, plus what the app itself would do on Close / Exit.
    struct DemoModel {
        fake: FakeModel,
    }

    impl SongSource for DemoModel {
        fn songs(&self) -> Songs {
            self.fake.songs()
        }
        fn song_rows(&self, first: usize, n: usize) -> Vec<SongRow> {
            self.fake.song_rows(first, n)
        }
        fn song_position(&self, key: SongKey) -> Option<usize> {
            self.fake.song_position(key)
        }
        fn song_starting(&self, text: &str, from: usize) -> Option<usize> {
            self.fake.song_starting(text, from)
        }
    }

    impl ViewModel for DemoModel {
        fn view(&self) -> ViewState {
            self.fake.view()
        }
        fn player(&self) -> Player {
            self.fake.player()
        }
        fn now_playing(&self) -> Option<NowPlaying> {
            self.fake.now_playing()
        }
        fn lyrics(&self) -> Option<Rc<Lyrics>> {
            self.fake.lyrics()
        }
        fn list(&self) -> Rc<ListData> {
            self.fake.list()
        }
        fn side(&self) -> Rc<ListData> {
            self.fake.side()
        }
        fn up_next(&self) -> UpNext {
            self.fake.up_next()
        }
        fn playlists(&self) -> Vec<PlaylistEntry> {
            self.fake.playlists()
        }
        fn settings(&self) -> SettingsState {
            self.fake.settings()
        }
        fn cover(&self, id: CoverId, px: u32) -> Option<Rc<CoverImage>> {
            self.fake.cover(id, px)
        }
        fn spectrum(&self, n: usize, dt: f32, show: &mut dyn FnMut(&[f32], &[f32])) -> bool {
            self.fake.spectrum(n, dt, show)
        }
        fn spectrum_off(&self) -> bool {
            self.fake.spectrum_off()
        }
        fn uninstall_plan(&self) -> Plan {
            let mut plan = self.fake.uninstall_plan();
            if let Some(dir) = arg(&std::env::args().collect::<Vec<_>>(), "--data") {
                plan.data = dir.into();
            }
            plan
        }
        fn uninstall(&mut self, program: bool) -> Report {
            eprintln!("uninstall: program {program}");
            self.fake.uninstall(program)
        }
        fn command(&mut self, cmd: Command) {
            text::debug_log(&format!("command: {cmd:?}"));
            eprintln!("command: {cmd:?}");
            match cmd {
                Command::Close | Command::Exit => window::quit(0),
                c => self.fake.command(c),
            }
        }
    }

    fn arg(args: &[String], name: &str) -> Option<String> {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1).cloned())
    }

    /// Runs queued messages for a moment, so the main window is on screen
    /// and painted before a popup is opened over it.
    #[cfg(windows)]
    fn settle() {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
        };
        let mut msg = MSG::default();
        for _ in 0..50 {
            // SAFETY: standard message dispatch with a local MSG.
            unsafe {
                for _ in 0..200 {
                    if !PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        break;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Runs `f` once the main window is on screen and painted, so a popup
    /// opens where it belongs.
    #[cfg(windows)]
    fn when_settled(f: impl FnOnce() + 'static) {
        settle();
        f();
    }

    /// The loop must run for that here: `f` comes from it a moment later.
    #[cfg(not(windows))]
    fn when_settled(f: impl FnOnce() + 'static) {
        thread_local! {
            static NEXT: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
        }
        NEXT.with(|n| *n.borrow_mut() = Some(Box::new(f)));
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(250));
            window::post(|| {
                if let Some(f) = NEXT.with(|n| n.borrow_mut().take()) {
                    f();
                }
            });
        });
    }

    /// The mockup's pointer, selection and popup for each screen.
    fn stage(screens: &Screens, screen: &str) {
        match screen {
            "playlist" | "menu" | "options" => {
                screens.demo(Demo::Select(vec![6]));
                screens.demo(Demo::HoverRow(8));
            }
            "picker" | "upnext" => screens.demo(Demo::Select(vec![6])),
            "albums" => screens.demo(Demo::HoverRow(2)),
            "songs" => {
                screens.demo(Demo::ScrollTo(17));
                screens.demo(Demo::FocusList);
            }
            "history" => screens.demo(Demo::HoverRow(1)),
            "lyrics" => screens.demo(Demo::HoverLyric(3)),
            _ => {}
        }
        match screen {
            "menu" => screens.demo(Demo::SettingsMenu),
            "options" => screens.demo(Demo::OptionsMenu),
            "skins" => screens.demo(Demo::Skins),
            "picker" => screens.demo(Demo::Picker),
            "uninstall" => screens.demo(Demo::Uninstall),
            "ask" => screens.demo(Demo::AskClose),
            "upnext" => screens.demo(Demo::UpNext),
            "minilist" => screens.demo(Demo::MiniList),
            "songs" => screens.demo(Demo::ContextMenu(31)),
            _ => {}
        }
        // The popup opens from the event loop (the screens' pump, deferred
        // by `demo` above); what is deferred here runs right after it:
        // the pointer goes over its item or, for "options", the submenu
        // is asked for (and opens one turn later).
        let s = screens.clone();
        window::defer(move || s.demo_settle());
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().collect();
        text::set_chinese(args.iter().any(|a| a == "--zh"));
        text::set_debug_log(arg(&args, "--log"));
        window::init();
        let screen = arg(&args, "--screen").unwrap_or_else(|| "playlist".into());
        // light / dark: Follow Windows with Windows in that mode (as the
        // mockup: "Skin: Light (Follow Windows)"); --mode forces a choice.
        let theme = match arg(&args, "--theme").as_deref() {
            Some("light") => {
                wp_ui::theme::set_system(false, None);
                Mode::FollowWindows
            }
            Some("dark") => {
                wp_ui::theme::set_system(true, None);
                Mode::FollowWindows
            }
            _ => Mode::FollowWindows,
        };
        let theme = arg(&args, "--mode").map_or(theme, |m| Mode::from_setting(&m));
        let pos = arg(&args, "--pos").and_then(|p| {
            let (x, y) = p.split_once(',')?;
            Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
        });
        let width = arg(&args, "--width").and_then(|w| w.parse().ok());
        let height = arg(&args, "--height").and_then(|h| h.parse().ok());

        let mut fake = if screen == "empty" {
            FakeModel::empty()
        } else if screen == "nolyrics" {
            FakeModel::new().without_lyrics()
        } else {
            FakeModel::new()
        };
        if let Some(v) = arg(&args, "--update") {
            fake = fake.with_update(&v);
        }
        if let Some(s) = arg(&args, "--step") {
            use UpdateFailure::*;
            let step = match s.as_str() {
                "restarting" => UpdateStep::Restarting,
                "checking" => UpdateStep::Checking,
                "latest" => UpdateStep::Latest,
                "noanswer" => UpdateStep::NoAnswer,
                "connection" => UpdateStep::Failed(Connection),
                "notready" => UpdateStep::Failed(NotReady),
                "damaged" => UpdateStep::Failed(Damaged),
                "diskfull" => UpdateStep::Failed(DiskFull),
                "noaccess" => UpdateStep::Failed(NoAccess),
                "wontstart" => UpdateStep::Failed(WontStart),
                n => n.parse().map_or(UpdateStep::Offer, UpdateStep::Downloading),
            };
            fake = fake.with_update_step(s != "download", step);
        }
        match arg(&args, "--closing").as_deref() {
            Some("minimise") => fake = fake.with_background(Some(Background::Minimise)),
            Some("dock") => fake = fake.with_background(Some(Background::Dock)),
            Some("exit") => fake = fake.with_background(None),
            _ => {}
        }
        if args.iter().any(|a| a == "--no-sound") {
            fake = fake.without_sound();
        }
        if args.iter().any(|a| a == "--no-albums") {
            fake.apply(Command::SetPlaylistView(1, PlaylistView::default()));
        }
        if args.iter().any(|a| a == "--plain-lyrics") {
            fake = fake.with_plain_lyrics();
        }
        if args.iter().any(|a| a == "--live") {
            fake.set_frozen(false);
        }
        fake.apply(Command::ThemeChanged(theme));
        fake.apply(Command::SetOnTop(args.iter().any(|a| a == "--pin")));
        fake.apply(Command::SetBars(!args.iter().any(|a| a == "--no-bars")));
        if args.iter().any(|a| a == "--paused") {
            fake.apply(Command::PlayPause);
        }
        if args.iter().any(|a| a == "--side") {
            fake.apply(Command::SetSideList(true));
        }
        match screen.as_str() {
            "albums" => fake.apply(Command::SetTab(Tab::Albums)),
            "songs" => fake.apply(Command::SetTab(Tab::Songs)),
            "artists" => {
                fake.apply(Command::SetArtistsTab(true));
                fake.apply(Command::SetTab(Tab::Artists));
            }
            "artist" => fake.apply(Command::OpenArtist("林晓雨".into())),
            "history" => fake.apply(Command::SetTab(Tab::History)),
            "lyrics" => fake.apply(Command::SetLyrics(true)),
            "nolyrics" => {
                fake.apply(Command::SetTab(Tab::Albums));
                fake.apply(Command::SetLyrics(true));
            }
            "mini" | "minilist" => fake.apply(Command::SetMini(true)),
            _ => {}
        }
        let model: Rc<RefCell<dyn ViewModel>> = Rc::new(RefCell::new(DemoModel { fake }));
        let opts = StartOptions {
            pos,
            width,
            height,
            show: true,
            ..StartOptions::default()
        };
        let Some(screens) = Screens::new(model, opts) else {
            eprintln!("screens-demo: could not create the window");
            return;
        };
        when_settled(move || stage(&screens, &screen));
        let code = window::run();
        wp_ui::gfx::shutdown();
        std::process::exit(code);
    }
}
