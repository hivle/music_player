//! The approved design's Playlist screen, drawn with wp-ui: static content
//! from `docs/design/mockup/data.js` (invented albums and songs), live
//! hover / press / toggle states, the skin button and theme switching.
//!
//!     ui-demo [--theme light|dark|system] [--mini | --parts] [--pos x,y]
//!             [--sung f] [--sweep | --sweep-to f] [--both] [--log]
//!
//! No player logic: nothing plays. The search box takes text (Ctrl+F
//! focuses it), a right click opens a small menu, files can be dropped.
//! `--both` lets the window be resized in width too; `--log` writes what
//! the window is told (activation, menus, drops, text) to standard
//! output. `--parts` shows the sheet of every skin
//! part instead (the scene `ui-shot` renders off Windows). For efficiency checks, `--sweep` runs
//! the lyric line's karaoke sweep at the frame rate for ever (as a playing
//! app does), `--sweep-to f` sweeps from 0 to `f` and stops, and `--sung f`
//! starts with that fraction sung (compare the two in screenshots).

fn main() {
    app::main();
}

#[path = "shared/scene.rs"]
mod scene;

mod app {
    use std::cell::RefCell;

    use wp_ui::geom::Rect;
    use wp_ui::gfx;
    use wp_ui::icons::{Icon, Transport};
    use wp_ui::keys::VK_ESCAPE;
    use wp_ui::paint::Painter;
    use wp_ui::seg7;
    use wp_ui::skin;
    #[cfg(not(windows))]
    use wp_ui::textfield::{FieldEvent, TextField};
    use wp_ui::theme::{self, Mode};
    use wp_ui::widgets::*;
    use wp_ui::window::{
        self, Event, EventKind, Handler, Hit, MouseButton, MouseEvent, Resize, Ui, WidgetId, WinId,
        Window, WindowOptions,
    };

    use crate::scene::{self, c, MainWidgets, MiniWidgets, DURATION, LYRIC, LYRIC_TR, POSITION};

    // ---- the main window ----

    #[derive(Default)]
    struct Ids {
        caption: Option<WidgetId>,
        lcd: Option<WidgetId>,
        lyric: Option<WidgetId>,
        seek: Option<WidgetId>,
        speaker: Option<WidgetId>,
        volume: Option<WidgetId>,
        prev: Option<WidgetId>,
        play: Option<WidgetId>,
        next: Option<WidgetId>,
        shuffle: Option<WidgetId>,
        repeat: Option<WidgetId>,
        lyrics: Option<WidgetId>,
        tabs: Option<WidgetId>,
        picker: Option<WidgetId>,
        search: Option<WidgetId>,
        list: Option<WidgetId>,
        add: Option<WidgetId>,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Repeat {
        Off,
        All,
        One,
    }

    struct Main {
        ids: Ids,
        playing: bool,
        repeat: Repeat,
        muted: bool,
        volume: f32,
        built: bool,
        #[cfg(windows)]
        edit: Option<wp_ui::edit::NativeEdit>,
        log: bool,
        /// Fraction sung at start.
        sung: f32,
        /// Karaoke sweep: (steps of 1/200 done, stop after this many).
        sweep: Option<(u32, Option<u32>)>,
    }

    thread_local! {
        static WINDOWS: RefCell<(Option<Window>, Option<Window>)> = const { RefCell::new((None, None)) };
        static MENU: RefCell<Option<Window>> = const { RefCell::new(None) };
    }

    impl Main {
        fn build(&mut self, ui: &mut Ui) {
            let w = MainWidgets::new(self.sung, self.volume);
            let ids = &mut self.ids;
            ids.caption = Some(ui.add(w.caption));
            ids.lcd = Some(ui.add(w.lcd));
            ids.lyric = Some(ui.add(w.lyric));
            ids.seek = Some(ui.add(w.seek));
            ids.speaker = Some(ui.add(w.speaker));
            ids.volume = Some(ui.add(w.volume));
            ids.prev = Some(ui.add(w.prev));
            ids.play = Some(ui.add(w.play));
            ids.next = Some(ui.add(w.next));
            ids.shuffle = Some(ui.add(w.shuffle));
            ids.repeat = Some(ui.add(w.repeat));
            ids.lyrics = Some(ui.add(w.lyrics));
            ids.tabs = Some(ui.add(w.tabs));
            ids.picker = Some(ui.add(w.picker));
            #[cfg(windows)]
            {
                ids.search = Some(ui.add(w.search));
            }
            // Off Windows the field is a widget itself, drawn the same.
            #[cfg(not(windows))]
            {
                let mut f = TextField::search(w.search.base.rect, &w.search.placeholder);
                f.set_clipboard(Box::new(window::SystemClipboard));
                ids.search = Some(ui.add(f));
            }
            ids.list = Some(ui.add(w.list));
            ids.add = Some(ui.add(w.add));
            self.built = true;
        }

        fn refresh_caption_tooltips(&self, ui: &mut Ui) {
            if let Some(id) = self.ids.caption {
                ui.update::<CaptionBar, _>(id, |cb| cb.items[0].tooltip = theme::skin_tooltip());
                ui.refresh_tooltip();
            }
        }
    }

    impl Handler for Main {
        fn layout(&mut self, ui: &mut Ui, _w: f32, h: f32) {
            if !self.built {
                self.build(ui);
            }
            // Height-only resize: the list and the bottom strip follow the
            // bottom edge.
            let list_h = (h - 1.0 - 246.0 - 24.0 - 1.0).max(0.0);
            if let Some(id) = self.ids.list {
                ui.set_rect(id, c(0.0, 246.0, 338.0, list_h));
                ui.update::<ListView, _>(id, |l| {
                    l.set_scroll(l.scroll());
                    l.set_scroll_extent(368.0 * 336.0 / 150.0);
                });
            }
            if let Some(id) = self.ids.add {
                let r = ui
                    .get::<Button>(id)
                    .map(|b| b.base.rect)
                    .unwrap_or_default();
                ui.set_rect(id, Rect::xywh(r.l, h - 1.0 - 22.0, r.w(), 20.0));
            }
        }

        fn paint(&mut self, ui: &Ui, p: &mut Painter) {
            let (_, h) = ui.size();
            scene::paint_main(p, h);
        }

        fn paint_over(&mut self, ui: &Ui, p: &mut Painter) {
            let (w, h) = ui.size();
            skin::window_border(p, w, h);
        }

        fn hit_test(&mut self, ui: &Ui, x: f32, y: f32) -> Option<Hit> {
            let (w, h) = ui.size();
            if x >= w - 16.0 && y >= h - 16.0 {
                return Some(Hit::Grip);
            }
            None
        }

        fn event(&mut self, ui: &mut Ui, e: Event) {
            let ids = &self.ids;
            match e.kind {
                EventKind::Custom(i) if Some(e.id) == ids.caption => match i {
                    0 => {
                        window::flip_theme();
                        self.refresh_caption_tooltips(ui);
                    }
                    1 => {
                        let id = e.id;
                        ui.update::<CaptionBar, _>(id, |cb| {
                            cb.latched = if cb.latched.is_some() { None } else { Some(1) }
                        });
                    }
                    2 => open_mini(ui),
                    3 => ui.minimize(),
                    _ => ui.close(),
                },
                EventKind::Clicked if Some(e.id) == ids.play => {
                    self.playing = !self.playing;
                    let playing = self.playing;
                    ui.update::<RoundButton, _>(e.id, |b| {
                        b.glyph = if playing {
                            Transport::Pause
                        } else {
                            Transport::Play
                        };
                        b.base.tooltip = if playing {
                            "Pause".into()
                        } else {
                            "Play".into()
                        };
                    });
                }
                EventKind::Toggled(on) if Some(e.id) == ids.shuffle => {
                    ui.update::<Button, _>(e.id, |b| {
                        b.base.tooltip = if on {
                            "Shuffle: on".into()
                        } else {
                            "Shuffle: off".into()
                        }
                    });
                }
                EventKind::Clicked if Some(e.id) == ids.repeat => {
                    self.repeat = match self.repeat {
                        Repeat::Off => Repeat::All,
                        Repeat::All => Repeat::One,
                        Repeat::One => Repeat::Off,
                    };
                    let r = self.repeat;
                    ui.update::<Button, _>(e.id, |b| {
                        b.checked = r != Repeat::Off;
                        b.icon = Some(if r == Repeat::One {
                            Icon::RepeatOne
                        } else {
                            Icon::Repeat
                        });
                        b.base.tooltip = match r {
                            Repeat::Off => "Repeat: off (click: all)",
                            Repeat::All => "Repeat: all (click: one song)",
                            Repeat::One => "Repeat: one song (click: off)",
                        }
                        .into();
                    });
                    ui.refresh_tooltip();
                }
                EventKind::Clicked if Some(e.id) == ids.speaker => {
                    self.muted = !self.muted;
                    let m = self.muted;
                    ui.update::<IconButton, _>(e.id, |b| {
                        b.icon = if m { Icon::SpeakerMuted } else { Icon::Speaker };
                        b.base.tooltip = if m { "Unmute".into() } else { "Mute".into() };
                    });
                    if let Some(v) = ids.volume {
                        ui.update::<Slider, _>(v, |s| s.muted = m);
                    }
                }
                EventKind::Changed { value, .. } if Some(e.id) == ids.volume => {
                    self.volume = value;
                    ui.update::<Slider, _>(e.id, |s| {
                        s.base.tooltip = format!("Volume {}%", (value * 100.0).round())
                    });
                    ui.refresh_tooltip();
                }
                EventKind::Changed { value, dragging } if Some(e.id) == ids.seek => {
                    let secs = if dragging {
                        (value * DURATION as f32).round() as u32
                    } else {
                        POSITION
                    };
                    if let Some(l) = ids.lcd {
                        ui.update::<Lcd, _>(l, |l| l.elapsed = seg7::lcd_time(secs));
                    }
                }
                #[cfg(not(windows))]
                kind if Some(e.id) == ids.search => {
                    let f = FieldEvent::from_kind(kind);
                    if self.log {
                        let text = ui.get::<TextField>(e.id).map(|t| t.text().to_string());
                        println!("search {f:?} {:?}", text.unwrap_or_default());
                    }
                    if f == Some(FieldEvent::Cancel) {
                        ui.set_focus(None);
                    }
                }
                #[cfg(windows)]
                EventKind::Clicked if Some(e.id) == ids.search => {
                    // A native EDIT over the field for typing (IME, caret,
                    // clipboard); removed again when it loses focus empty.
                    if self.edit.is_none() {
                        let r = ui
                            .get::<SearchBox>(e.id)
                            .map(|s| s.edit_rect())
                            .unwrap_or_default();
                        self.edit = wp_ui::edit::NativeEdit::create(
                            ui.id().hwnd(),
                            1001,
                            r,
                            ui.dpi(),
                            12.0,
                        );
                        ui.update::<SearchBox, _>(e.id, |s| s.focused_edit = true);
                    }
                    if let Some(ed) = &self.edit {
                        // SAFETY: focuses our own child window.
                        unsafe {
                            let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(
                                ed.hwnd(),
                            ));
                        }
                    }
                }
                EventKind::Clicked if Some(e.id) == ids.lcd => {
                    ui.update::<Lcd, _>(e.id, |l| l.open = !l.open);
                }
                EventKind::RowActivated(i) if Some(e.id) == ids.list => {
                    ui.update::<ListView, _>(e.id, |l| l.playing = Some(i));
                }
                _ => {}
            }
        }

        fn context_menu(
            &mut self,
            ui: &mut Ui,
            screen: (i32, i32),
            at: Option<(f32, f32)>,
            w: Option<WidgetId>,
        ) -> bool {
            if self.log {
                println!("menu {screen:?} {at:?} {w:?}");
            }
            open_menu(ui.id(), screen);
            true
        }

        fn button_down(&mut self, _ui: &mut Ui, button: MouseButton) {
            if self.log {
                println!("button {button:?}");
            }
            close_menu();
        }

        fn activation(&mut self, _ui: &mut Ui, active: bool, other: Option<WinId>) {
            if self.log {
                println!("active {active} other {}", other.is_some());
            }
            if !active {
                close_menu();
            }
        }

        fn files_dropped(&mut self, _ui: &mut Ui, paths: Vec<String>) {
            if self.log {
                println!("dropped {paths:?}");
            }
        }

        fn tick(&mut self, ui: &mut Ui, _dt: f32) {
            let Some((step, stop)) = self.sweep else {
                return ui.stop_animation();
            };
            let step = if stop.is_none() && step >= 200 {
                0
            } else {
                step + 1
            };
            self.sweep = (stop != Some(step)).then_some((step, stop));
            // As the app does it: a new mode with the next 1/200 sung.
            let mode = LyricLineMode::Lyric {
                line: LYRIC.into(),
                translation: LYRIC_TR.into(),
                sung: step as f32 / 200.0,
            };
            if let Some(id) = self.ids.lyric {
                ui.update::<LyricLine, _>(id, |ll| ll.mode = mode);
            }
        }

        fn timer(&mut self, ui: &mut Ui, id: usize) {
            if id == window::USER_TIMER_BASE + 1 {
                ui.kill_timer(id);
                #[cfg(windows)]
                if self.edit.as_ref().is_some_and(|e| e.text().is_empty()) {
                    self.edit = None;
                    if let Some(s) = self.ids.search {
                        ui.update::<SearchBox, _>(s, |s| s.focused_edit = false);
                    }
                }
            }
        }

        #[cfg(windows)]
        fn message(
            &mut self,
            ui: &mut Ui,
            msg: u32,
            wp: windows::Win32::Foundation::WPARAM,
            lp: windows::Win32::Foundation::LPARAM,
        ) -> Option<windows::Win32::Foundation::LRESULT> {
            use windows::Win32::UI::WindowsAndMessaging::{WM_COMMAND, WM_CTLCOLOREDIT};
            const EN_CHANGE: usize = 0x0300;
            const EN_KILLFOCUS: usize = 0x0200;
            let theme = ui.theme();
            let ed = self.edit.as_mut()?;
            match msg {
                WM_CTLCOLOREDIT => ed.ctl_color(wp, lp, &theme),
                WM_COMMAND if wp.0 & 0xFFFF == 1001 => {
                    let text = ed.text();
                    let code = wp.0 >> 16;
                    if code == EN_CHANGE {
                        if let Some(id) = self.ids.search {
                            ui.update::<SearchBox, _>(id, |s| s.text = text);
                        }
                    } else if code == EN_KILLFOCUS && text.is_empty() {
                        // Not from inside the EDIT's own notification.
                        ui.set_timer(window::USER_TIMER_BASE + 1, 1);
                    }
                    Some(windows::Win32::Foundation::LRESULT(0))
                }
                _ => None,
            }
        }

        fn key(&mut self, ui: &mut Ui, key: window::Key) -> bool {
            if self.log {
                println!("key {key:?}");
            }
            if key.vk == VK_ESCAPE {
                close_menu();
                return true;
            }
            #[cfg(not(windows))]
            if key.vk == b'F' as u16 && key.ctrl {
                ui.set_focus(self.ids.search);
                return true;
            }
            if key.vk == b'T' as u16 && key.ctrl {
                window::flip_theme();
                self.refresh_caption_tooltips(ui);
                return true;
            }
            false
        }
    }

    // ---- the menu ----

    const MENU_ROWS: [&str; 3] = ["Light / dark", "Minimise", "Nothing"];
    const MENU_ROW: f32 = 22.0;

    /// A popup as the app's menus are: owned, on top, never active.
    struct Menu {
        hot: Option<usize>,
    }

    impl Menu {
        fn row(y: f32) -> Option<usize> {
            let i = ((y - 2.0) / MENU_ROW).floor();
            (i >= 0.0 && i < MENU_ROWS.len() as f32).then_some(i as usize)
        }
    }

    impl Handler for Menu {
        fn hit_test(&mut self, _ui: &Ui, _x: f32, _y: f32) -> Option<Hit> {
            Some(Hit::Client)
        }

        fn paint(&mut self, ui: &Ui, p: &mut Painter) {
            let t = ui.theme();
            let (w, _) = ui.size();
            for (i, name) in MENU_ROWS.iter().enumerate() {
                let r = Rect::xywh(2.0, 2.0 + i as f32 * MENU_ROW, w - 4.0, MENU_ROW);
                let hot = self.hot == Some(i);
                if hot {
                    p.fill_rect(r, t.g(theme::G::RowSel));
                }
                let ink = if hot {
                    theme::C::RowSelText
                } else {
                    theme::C::Text
                };
                let text = Rect::new(r.l + 10.0, r.t, r.r, r.b);
                p.text(name, text, &gfx::TextStyle::new(12.0), t.c(ink));
            }
        }

        fn paint_over(&mut self, ui: &Ui, p: &mut Painter) {
            let (w, h) = ui.size();
            skin::window_border(p, w, h);
        }

        fn mouse(&mut self, ui: &mut Ui, m: MouseEvent) -> bool {
            let hot = match m {
                MouseEvent::Leave => None,
                MouseEvent::Move(_, y)
                | MouseEvent::Down(_, y)
                | MouseEvent::Double(_, y)
                | MouseEvent::Up(_, y) => Menu::row(y),
            };
            if hot != self.hot {
                self.hot = hot;
                ui.invalidate();
            }
            if let (MouseEvent::Up(..), Some(i)) = (m, hot) {
                window::defer(move || {
                    close_menu();
                    match i {
                        0 => {
                            window::flip_theme();
                        }
                        1 => {
                            let main = WINDOWS.with(|ws| ws.borrow().0.clone());
                            if let Some(w) = main {
                                w.with::<Main, _>(|_, ui| ui.minimize());
                            }
                        }
                        _ => {}
                    }
                });
            }
            false
        }
    }

    fn open_menu(owner: WinId, at: (i32, i32)) {
        close_menu();
        let opts = WindowOptions {
            size: (150.0, 4.0 + MENU_ROWS.len() as f32 * MENU_ROW),
            pos: Some(at),
            owner: Some(owner),
            topmost: true,
            tool: true,
            no_activate: true,
            ..WindowOptions::default()
        };
        if let Some(w) = Window::create(opts, Menu { hot: None }) {
            w.show(false);
            MENU.with(|m| *m.borrow_mut() = Some(w));
        }
    }

    fn close_menu() {
        if let Some(m) = MENU.with(|m| m.borrow_mut().take()) {
            m.destroy();
        }
    }

    // ---- the mini window ----

    struct Mini {
        built: bool,
    }

    impl Handler for Mini {
        fn layout(&mut self, ui: &mut Ui, _w: f32, _h: f32) {
            if self.built {
                return;
            }
            self.built = true;
            let w = MiniWidgets::new();
            ui.add(w.caption);
            ui.add(w.prev);
            ui.add(w.play);
            ui.add(w.next);
            ui.add(w.speaker);
            ui.add(w.volume);
        }

        fn paint(&mut self, ui: &Ui, p: &mut Painter) {
            let (w, h) = ui.size();
            scene::paint_mini(p, w, h);
        }

        fn paint_over(&mut self, ui: &Ui, p: &mut Painter) {
            let (w, h) = ui.size();
            skin::window_border(p, w, h);
        }

        fn destroyed(&mut self, _ui: &mut Ui) {
            // Closing the mini window quits unless it hands back to the full one.
            let main_visible = WINDOWS.with(|ws| {
                ws.borrow()
                    .0
                    .as_ref()
                    .is_some_and(|m| m.alive() && m.visible())
            });
            if !main_visible {
                window::quit(0);
            }
        }

        fn event(&mut self, ui: &mut Ui, e: Event) {
            if let EventKind::Custom(i) = e.kind {
                if i == 0 {
                    back_to_full(ui);
                } else {
                    ui.close();
                }
            }
        }
    }

    // ---- the parts sheet ----

    struct Parts;

    impl Handler for Parts {
        fn paint(&mut self, _ui: &Ui, p: &mut Painter) {
            scene::paint_parts(p);
        }
    }

    fn open_mini(main_ui: &mut Ui) {
        let opts = WindowOptions {
            title: "WinPlayer".into(),
            size: (360.0, 64.0),
            topmost: true,
            ..WindowOptions::default()
        };
        if let Some(w) = Window::create(opts, Mini { built: false }) {
            w.show(true);
            main_ui.hide();
            WINDOWS.with(|ws| ws.borrow_mut().1 = Some(w));
        }
    }

    fn back_to_full(mini_ui: &mut Ui) {
        let main = WINDOWS.with(|ws| ws.borrow().0.clone());
        match main {
            Some(m) if m.alive() => {
                m.show(true);
                WINDOWS.with(|ws| ws.borrow_mut().1 = None);
                mini_ui.hide();
                mini_ui.close(); // posted: safe from inside our own handler
            }
            _ => {}
        }
    }

    fn arg_value(args: &[String], name: &str) -> Option<String> {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1).cloned())
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().collect();
        window::init();
        if let Some(t) = arg_value(&args, "--theme") {
            window::set_theme_mode(Mode::from_setting(&t));
        }
        let mini = args.iter().any(|a| a == "--mini");
        let pos = arg_value(&args, "--pos").and_then(|p| {
            let (x, y) = p.split_once(',')?;
            Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
        });
        let fraction = |name| {
            arg_value(&args, name)
                .and_then(|v| v.parse::<f32>().ok())
                .map(|v| v.clamp(0.0, 1.0))
        };
        let sung = fraction("--sung");
        let sweep = match fraction("--sweep-to") {
            Some(to) => Some((0, Some((to * 200.0).round() as u32))),
            None => args.iter().any(|a| a == "--sweep").then_some((0, None)),
        };
        if args.iter().any(|a| a == "--parts") {
            let opts = WindowOptions {
                title: "WinPlayer parts".into(),
                size: scene::PARTS_SIZE,
                pos,
                quit_on_close: true,
                ..WindowOptions::default()
            };
            let Some(w) = Window::create(opts, Parts) else {
                return;
            };
            w.show(true);
            WINDOWS.with(|ws| ws.borrow_mut().0 = Some(w));
        } else if mini {
            let opts = WindowOptions {
                title: "WinPlayer".into(),
                size: (360.0, 64.0),
                pos,
                topmost: true,
                ..WindowOptions::default()
            };
            let Some(w) = Window::create(opts, Mini { built: false }) else {
                return;
            };
            w.show(true);
            WINDOWS.with(|ws| ws.borrow_mut().1 = Some(w));
        } else {
            let opts = WindowOptions {
                title: "WinPlayer".into(),
                size: (340.0, 640.0),
                pos,
                resize: if args.iter().any(|a| a == "--both") {
                    Resize::Both
                } else {
                    Resize::Vertical
                },
                min_size: (340.0, 480.0),
                quit_on_close: true,
                ..WindowOptions::default()
            };
            let handler = Main {
                ids: Ids::default(),
                playing: true,
                repeat: Repeat::All,
                muted: false,
                volume: 0.7,
                built: false,
                #[cfg(windows)]
                edit: None,
                log: args.iter().any(|a| a == "--log"),
                sung: sung.unwrap_or(0.45),
                sweep,
            };
            let Some(w) = Window::create(opts, handler) else {
                return;
            };
            w.with::<Main, _>(|_, ui| ui.accept_files(true));
            w.show(true);
            if sweep.is_some() {
                w.with::<Main, _>(|_, ui| ui.start_animation());
            }
            WINDOWS.with(|ws| ws.borrow_mut().0 = Some(w));
        }
        let code = window::run();
        gfx::shutdown();
        std::process::exit(code);
    }
}
