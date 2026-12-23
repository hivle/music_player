//! The parts of the winit backend that need no window, and one test with
//! real windows (it says SKIPPED where there is no display; run it under
//! Xvfb). There is only one because winit allows one loop per process.

use std::sync::mpsc;

use winit::keyboard::SmolStr;

use super::*;

const MS: Duration = Duration::from_millis(1);

fn timer(due: Instant, tolerance: u32) -> Timer {
    Timer {
        id: 100,
        due,
        period: 50 * MS,
        tolerance: tolerance * MS,
    }
}

#[test]
fn one_wake_up_serves_timers_that_are_due_close_together() {
    let t = Instant::now();
    let wake = |v: &[Timer]| next_wake(v.iter().copied());
    assert_eq!(wake(&[]), None);
    // Alone: on time, whatever its tolerance.
    assert_eq!(wake(&[timer(t + 40 * MS, 20)]), Some(t + 40 * MS));
    // The first may wait for the second, but not for the third.
    let v = [
        timer(t + 60 * MS, 0),
        timer(t + 40 * MS, 20),
        timer(t + 90 * MS, 500),
    ];
    assert_eq!(wake(&v), Some(t + 60 * MS));
    let v = [timer(t + 61 * MS, 0), timer(t + 40 * MS, 20)];
    assert_eq!(wake(&v), Some(t + 40 * MS));
}

#[test]
fn a_late_timer_skips_what_it_missed() {
    let t = Instant::now();
    let mut a = timer(t, 0);
    a.again(t + 3 * MS);
    assert_eq!(a.due, t + 50 * MS);
    a.again(t + 400 * MS);
    assert_eq!(a.due, t + 450 * MS);
}

#[test]
fn dirty_parts_are_painted_apart_only_when_that_saves_half() {
    let mut d = Dirty::default();
    assert!(d.is_empty());
    d.add(Some(px(5, 5, 0, 10)));
    assert!(d.is_empty(), "an empty area is nothing to paint");
    d.add(Some(px(0, 0, 10, 10)));
    d.add(Some(px(2, 2, 3, 3)));
    d.add(Some(px(90, 190, 30, 30)));
    // Clipped to the client area, the inner one absorbed.
    assert_eq!(
        d.take(100, 200),
        Some(vec![px(0, 0, 10, 10), px(90, 190, 10, 10)])
    );
    assert!(d.is_empty());
    d.add(Some(px(0, 0, 10, 10)));
    d.add(Some(px(10, 0, 10, 10)));
    assert_eq!(d.take(100, 200), Some(vec![px(0, 0, 20, 10)]));
    // Everything: said so, or one part that covers it.
    d.add(Some(px(1, 1, 2, 2)));
    d.add(None);
    d.add(Some(px(1, 1, 2, 2)));
    assert_eq!(d.take(100, 200), None);
    d.add(Some(px(-5, -5, 500, 500)));
    assert_eq!(d.take(100, 200), None);
    // Outside: nothing left to paint.
    d.add(Some(px(300, 0, 5, 5)));
    assert_eq!(d.take(100, 200), Some(vec![]));
}

#[test]
fn many_dirty_parts_stay_few_and_cover_all() {
    let mut d = Dirty::default();
    let all: Vec<PxRect> = (0..20).map(|i| px(i * 47 % 300, i * 31, 5, 5)).collect();
    for r in &all {
        d.add(Some(*r));
    }
    let parts = d.take(10_000, 10_000).expect("not everything");
    assert!(parts.len() <= MAX_PARTS);
    for r in &all {
        assert!(parts.iter().any(|p| union(p, r) == *p), "{r:?} is covered");
    }
}

#[test]
fn a_double_click_is_two_presses_and_the_third_starts_again() {
    let t = Instant::now();
    let mut c = Clicks::default();
    assert!(!c.press(t, 1, (10.0, 10.0)));
    assert!(c.press(t + 200 * MS, 1, (11.0, 9.0)));
    assert!(!c.press(t + 300 * MS, 1, (11.0, 9.0)));
    assert!(c.press(t + 400 * MS, 1, (11.0, 9.0)));
    // Too late, too far, another window.
    assert!(!c.press(t + 1000 * MS, 1, (10.0, 10.0)));
    assert!(!c.press(t + 1501 * MS, 1, (10.0, 10.0)));
    assert!(!c.press(t + 1600 * MS, 1, (13.0, 10.0)));
    assert!(!c.press(t + 1700 * MS, 2, (13.0, 10.0)));
}

#[test]
fn dragging_an_edge_keeps_the_opposite_one_and_the_minimum() {
    let r = px(100, 200, 300, 400);
    let min = (120, 50);
    let to = |a, by| dragged(a, r, by, min);
    assert_eq!(to(HitArea::Caption, (-5, 7)), px(95, 207, 300, 400));
    assert_eq!(to(HitArea::Bottom, (50, 10)), px(100, 200, 300, 410));
    assert_eq!(to(HitArea::Top, (50, 10)), px(100, 210, 300, 390));
    assert_eq!(to(HitArea::BottomRight, (10, -20)), px(100, 200, 310, 380));
    assert_eq!(to(HitArea::TopLeft, (1000, 1000)), px(280, 550, 120, 50));
    assert_eq!(to(HitArea::Right, (-1000, 9)), px(100, 200, 120, 400));
}

#[test]
fn the_work_area_of_a_monitor_is_its_part_of_what_is_free() {
    let left = px(0, 0, 1920, 1080);
    let right = px(1920, 0, 1280, 1024);
    // One box around both monitors, a panel of 30 at the top.
    let one = [0, 30, 3200, 1050];
    assert_eq!(best_work_area(left, &one), px(0, 30, 1920, 1050));
    assert_eq!(best_work_area(right, &one), px(1920, 30, 1280, 994));
    // One per monitor.
    let two = [0, 30, 1920, 1050, 1920, 0, 1280, 1024];
    assert_eq!(best_work_area(right, &two), right);
    assert_eq!(best_work_area(left, &two), px(0, 30, 1920, 1050));
    // Nothing known.
    assert_eq!(best_work_area(left, &[]), left);
    assert_eq!(best_work_area(right, &[0, 0, 100, 100]), right);
}

#[test]
fn round_corners_are_symmetric_and_inside_the_box() {
    let rows = round_rows(40, 22, 6);
    let at = |x: i32, y: i32| rows.iter().any(|r| r.contains(x, y));
    assert!(!at(0, 0) && !at(39, 21) && at(20, 0) && at(0, 11) && at(39, 11));
    for y in 0..22 {
        for x in 0..40 {
            assert_eq!(at(x, y), at(39 - x, 21 - y));
            assert_eq!(at(x, y), at(39 - x, y));
        }
    }
    assert_eq!(round_rows(40, 22, 0), [px(0, 0, 40, 22)]);
}

#[test]
fn keys_have_the_codes_windows_gives_them() {
    let ch = |s: &str| WinitKey::Character(SmolStr::new(s));
    let vk = |l: WinitKey, p: WinitKey, c: KeyCode| {
        vk_of(&l, &p, PhysicalKey::Code(c), KeyLocation::Standard)
    };
    let a = b'A' as u16;
    assert_eq!(vk(ch("a"), ch("a"), KeyCode::KeyA), a);
    assert_eq!(vk(ch("A"), ch("a"), KeyCode::KeyA), a);
    // A French keyboard: the letter counts, not the place …
    assert_eq!(vk(ch("a"), ch("a"), KeyCode::KeyQ), a);
    // … a Russian one: the place, as there is no Latin letter.
    assert_eq!(vk(ch("ф"), ch("ф"), KeyCode::KeyA), a);
    assert_eq!(vk(ch("!"), ch("1"), KeyCode::Digit1), b'1' as u16);
    assert_eq!(vk(ch(","), ch(","), KeyCode::Comma), 0xBC);
    let named = |n, c| vk(WinitKey::Named(n), WinitKey::Named(n), c);
    assert_eq!(named(NamedKey::ArrowDown, KeyCode::ArrowDown), VK_DOWN);
    assert_eq!(named(NamedKey::Space, KeyCode::Space), VK_SPACE);
    assert_eq!(named(NamedKey::F10, KeyCode::F10), 0x79);
    // The number pad: digits, or arrows without Num Lock.
    let pad = |l: WinitKey, c| vk_of(&l, &l, PhysicalKey::Code(c), KeyLocation::Numpad);
    assert_eq!(pad(ch("4"), KeyCode::Numpad4), 0x64);
    assert_eq!(
        pad(WinitKey::Named(NamedKey::ArrowLeft), KeyCode::Numpad4),
        VK_LEFT
    );
}

#[test]
fn wheel_deltas_are_notches() {
    assert_eq!(notches(MouseScrollDelta::LineDelta(3.0, -0.5), 2.0), -0.5);
    let p = MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 120.0));
    assert_eq!(notches(p, 1.5), 2.0);
}

/// What a handler was told, in order.
#[derive(Clone, Default)]
struct Log(Rc<RefCell<Vec<String>>>);

impl Log {
    fn add(&self, s: impl Into<String>) {
        self.0.borrow_mut().push(s.into());
    }
    fn take(&self) -> Vec<String> {
        self.0.take()
    }
}

#[test]
fn a_window_going_over_an_edge_is_cut_there() {
    let size = (340, 640);
    assert_eq!(cut_by(size, (0, 0)), None);
    // Over the top it stands at: its upper rows stay.
    assert_eq!(cut_by(size, (0, -636)), Some(px(0, 0, 340, 4)));
    assert_eq!(cut_by(size, (-100, 0)), Some(px(0, 0, 240, 640)));
    // Over the right one: its left columns, moved along.
    assert_eq!(cut_by(size, (336, 0)), Some(px(336, 0, 4, 640)));
}

struct Rec {
    log: Log,
    /// Destroys this window from inside its own handler.
    victim: Option<Window>,
}

impl Handler for Rec {
    fn hit_test(&mut self, _ui: &Ui, _x: f32, _y: f32) -> Option<Hit> {
        Some(Hit::Client)
    }
    fn layout(&mut self, _ui: &mut Ui, w: f32, h: f32) {
        self.log.add(format!("layout {w}x{h}"));
    }
    fn button_down(&mut self, _ui: &mut Ui, b: MouseButton) {
        self.log.add(format!("button {b:?}"));
    }
    fn mouse(&mut self, _ui: &mut Ui, m: MouseEvent) -> bool {
        self.log.add(format!("{m:?}"));
        matches!(m, MouseEvent::Down(..))
    }
    fn files_dropped(&mut self, _ui: &mut Ui, p: Vec<String>) {
        self.log.add(format!("drop {p:?}"));
    }
    fn timer(&mut self, ui: &mut Ui, id: usize) {
        self.log.add(format!("timer {id}"));
        ui.kill_timer(id);
        if let Some(w) = self.victim.take() {
            assert!(w.with::<Rec, _>(|_, _| ()).is_none(), "busy");
            w.destroy();
            assert!(w.alive(), "destroyed once its handler returns");
        }
    }
    fn place(&mut self, _ui: &mut Ui, e: PlaceEvent) -> bool {
        self.log.add(format!("{e:?}"));
        false
    }
    fn close(&mut self, _ui: &mut Ui, by: CloseBy) -> bool {
        assert_eq!(by, CloseBy::Program, "nobody is there");
        self.log.add("close");
        true
    }
    fn destroyed(&mut self, _ui: &mut Ui) {
        self.log.add("destroyed");
    }
}

/// Asks for another frame while it paints, twice; its button gives the
/// focus to its text field.
#[derive(Default)]
struct Asks {
    paints: u32,
    ids: Option<(WidgetId, WidgetId)>,
    told: Vec<(bool, bool)>,
}

impl Handler for Asks {
    fn layout(&mut self, ui: &mut Ui, _w: f32, _h: f32) {
        self.ids.get_or_insert_with(|| {
            let r = Rect::xywh(0.0, 0.0, 50.0, 20.0);
            let f = crate::textfield::TextField::search(r.offset(60.0, 0.0), "");
            let b = crate::widgets::Button::new(r, None, "Search");
            (ui.add(b), ui.add(f))
        });
    }
    fn paint(&mut self, ui: &Ui, _p: &mut Painter) {
        self.paints += 1;
        if self.paints < 3 {
            ui.invalidate();
        }
    }
    fn event(&mut self, ui: &mut Ui, e: Event) {
        if let Some((_, f)) = self.ids.filter(|i| i.0 == e.id) {
            ui.set_focus(Some(f));
        }
    }
    fn activation(&mut self, _ui: &mut Ui, on: bool, other: Option<WinId>) {
        self.told.push((on, other.is_some()));
    }
}

fn window(opts: WindowOptions) -> Option<(Window, Log)> {
    let log = Log::default();
    let rec = Rec {
        log: log.clone(),
        victim: None,
    };
    Window::create(opts, rec).map(|w| (w, log))
}

fn send(w: &Window, e: WindowEvent) {
    on_event(&w.shared, e);
}

fn button(state: ElementState) -> WindowEvent {
    WindowEvent::MouseInput {
        device_id: winit::event::DeviceId::dummy(),
        state,
        button: WinitButton::Left,
    }
}

fn moved(x: f64, y: f64) -> WindowEvent {
    WindowEvent::CursorMoved {
        device_id: winit::event::DeviceId::dummy(),
        position: PhysicalPosition::new(x, y),
    }
}

#[test]
fn windows_live_through_a_loop() {
    // Waits for init(), from whatever thread.
    let (tx, rx) = mpsc::channel();
    for i in 0..3 {
        let tx = tx.clone();
        std::thread::spawn(move || post(move || tx.send(i).expect("sent")))
            .join()
            .expect("the posting thread");
    }
    init();
    let base = || WindowOptions {
        size: (200.0, 100.0),
        pos: Some((30, 40)),
        ..WindowOptions::default()
    };
    let Some((w, log)) = window(base()) else {
        eprintln!("SKIPPED: no display here");
        return;
    };
    // Laid out before it is shown; the size is the size at once.
    assert_eq!(log.take(), ["layout 200x100"]);
    assert_eq!(w.rect().map(|r| (r.left, r.top)), Some((30, 40)));
    w.with::<Rec, _>(|_, ui| {
        ui.set_size(150.0, 80.0);
        assert_eq!(ui.window_rect().width(), ui.to_px(150.0));
    });
    assert_eq!(log.take(), ["layout 150x80"]);
    assert!(on_screen(35, 45) && !on_screen(-30000, -30000));
    assert_eq!(work_area_at(35, 45), w.work_area());

    // Presses are announced first; a press the handler takes captures
    // the mouse.
    w.shared.shown.set(true);
    send(&w, moved(10.0, 20.0));
    send(&w, button(ElementState::Pressed));
    assert!(w.plat().has_capture());
    send(&w, moved(-5.0, 20.0));
    send(&w, button(ElementState::Released));
    assert!(!w.plat().has_capture());
    let s = w.scale();
    let (x, y) = (10.0 / s, 20.0 / s);
    assert_eq!(
        log.take(),
        [
            format!("Move({x:?}, {y:?})"),
            "button Left".into(),
            format!("Down({x:?}, {y:?})"),
            format!("Move({:?}, {y:?})", -5.0 / s),
            format!("Up({:?}, {y:?})", -5.0 / s),
            "Leave".into()
        ]
    );
    // Outside without the capture: Windows would send nothing.
    send(&w, moved(-5.0, 20.0));
    assert!(log.take().is_empty());

    // Another window taking the capture cancels this one's.
    let (menu, _) = window(WindowOptions {
        owner: Some(w.id()),
        no_activate: true,
        ..base()
    })
    .expect("a second window");
    send(&w, moved(50.0, 60.0));
    send(&w, button(ElementState::Pressed));
    log.take();
    menu.with::<Rec, _>(|_, ui| ui.plat.capture());
    assert_eq!(log.take(), ["Leave"]);
    menu.plat().release_capture();

    // Its place and the pointer on it are told to who asks for it.
    send(&w, WindowEvent::HoveredFileCancelled);
    screens_changed();
    assert!(log.take().is_empty());
    w.on_ui(|ui| ui.watch_place(true));
    send(&w, moved(50.0, 60.0));
    send(&w, moved(51.0, 60.0));
    screens_changed();
    let left = WindowEvent::CursorLeft {
        device_id: winit::event::DeviceId::dummy(),
    };
    send(&w, left.clone());
    send(&w, left);
    let told = log.take();
    let place: Vec<_> = told.iter().filter(|l| !l.starts_with("Move(")).collect();
    assert_eq!(place, ["PointerOn", "Screens", "PointerOff", "Leave"]);
    // What the app does itself is no news.
    w.put((60, 70), (0, 0));
    place_changed(&w.shared, false);
    assert!(w.shared.moving.get().is_none());
    // Over the edge it goes only in looks, and no one is asked to move it.
    w.put((60, 70), (0, -40));
    assert_eq!(w.rect().map(|r| (r.left, r.top)), Some((60, 70)));
    if native::CUTS {
        assert_eq!(w.put_rect().map(|r| (r.left, r.top)), Some((60, 30)));
    }
    w.put((60, 70), (0, 0));
    assert_eq!(w.put_rect(), w.rect());
    // What somebody else does is, a little later.
    native::place(&w.shared.win().expect("alive"), (90, 70), None);
    place_changed(&w.shared, false);
    assert!(w.shared.moving.get().is_some() && log.take().is_empty());
    check_place(&w.shared);
    assert_eq!(log.take(), ["Moved { by_user: false }"]);
    // Also when it comes back to where the app had put it.
    native::place(&w.shared.win().expect("alive"), (60, 70), None);
    place_changed(&w.shared, false);
    check_place(&w.shared);
    assert_eq!(log.take(), ["Moved { by_user: false }"]);
    w.on_ui(|ui| ui.watch_place(false));
    screens_changed();
    assert!(log.take().is_empty());
    w.shared.shown.set(false);

    // Without a taskbar button from the start, and as told while hidden.
    #[cfg(not(target_os = "macos"))]
    {
        let opts = WindowOptions {
            skip_taskbar: true,
            ..base()
        };
        let (b, _) = window(opts).expect("one more window");
        let skips = || native::skips_taskbar(&b.shared.win().expect("alive"));
        for on in [true, false, true] {
            b.set_skip_taskbar(on);
            b.show(false);
            assert_eq!(skips(), on);
            b.hide();
            b.show(false);
            assert_eq!(skips(), on, "also the next time");
            b.hide();
        }
        b.destroy();
    }

    // A drop is one call.
    w.with::<Rec, _>(|_, ui| ui.accept_files(true));
    send(&w, WindowEvent::DroppedFile("/music/One.flac".into()));
    send(&w, WindowEvent::DroppedFile("/music/第二.mp3".into()));
    log.take();

    // Space on a button that opens a field does not type into it; the next
    // one does.
    let asks = Window::create(base(), Asks::default()).expect("one more window");
    let space = Key {
        vk: VK_SPACE,
        ctrl: false,
        shift: false,
        alt: false,
        repeat: false,
    };
    let text = |w: &Window| {
        w.with::<Asks, _>(|h, ui| {
            let f = h
                .ids
                .and_then(|i| ui.get::<crate::textfield::TextField>(i.1));
            f.map(|f| f.text().to_string())
        })
        .flatten()
    };
    asks.with::<Asks, _>(|h, ui| ui.set_focus(h.ids.map(|i| i.0)));
    key_pressed(&asks.shared, space, Some(" "));
    assert_eq!(text(&asks).as_deref(), Some(""));
    key_pressed(&asks.shared, space, Some(" "));
    assert_eq!(text(&asks).as_deref(), Some(" "));

    // A press outside every window closes menus: their owner is told, if
    // one is open.
    let told = |w: &Window| w.with::<Asks, _>(|h, _| std::mem::take(&mut h.told));
    pressed_at(900, 900);
    assert_eq!(told(&asks), Some(vec![]));
    let (tip, _) = window(WindowOptions {
        owner: Some(asks.id()),
        no_activate: true,
        ..base()
    })
    .expect("a menu");
    tip.show(false);
    pressed_at(35, 45);
    assert_eq!(told(&asks), Some(vec![]));
    pressed_at(900, 900);
    assert_eq!(told(&asks), Some(vec![(false, false)]));
    tip.destroy();
    asks.show(false);

    // winit may say a window has the focus when it does not.
    send(&asks, WindowEvent::Focused(true));
    assert_eq!(told(&asks), Some(vec![]));
    assert_eq!(asks.shared.focus_ms.get(), FOCUS_FIRST_MS);

    // The loop: a timer whose handler destroys its own window, deferred
    // closures in order, a close request, and the end.
    let (v, vlog) = window(base()).expect("a third window");
    let victim = v.clone();
    v.with::<Rec, _>(move |h, ui| {
        h.victim = Some(victim);
        ui.set_timer(USER_TIMER_BASE, 10);
    });
    let order = Log::default();
    for i in 0..3 {
        let o = order.clone();
        defer(move || {
            o.add(i.to_string());
            if i == 0 {
                let o = o.clone();
                defer(move || o.add("later"));
            }
        });
    }
    let main = w.clone();
    let started = Instant::now();
    std::thread::spawn(move || {
        std::thread::sleep(100 * MS);
        post(|| quit(7));
    });
    defer(move || main.with::<Rec, _>(|_, ui| ui.close()).unwrap_or(()));
    assert_eq!(run(), 7);
    // What a paint asks for is painted, without another event.
    assert_eq!(asks.with::<Asks, _>(|h, _| h.paints), Some(3));
    asks.destroy();
    assert!(started.elapsed() >= 100 * MS);
    assert_eq!(rx.try_iter().collect::<Vec<_>>(), [0, 1, 2]);
    assert_eq!(order.take(), ["0", "1", "2", "later"]);
    assert_eq!(vlog.take(), ["layout 200x100", "timer 100", "destroyed"]);
    assert_eq!(
        log.take(),
        [
            "drop [\"/music/One.flac\", \"/music/第二.mp3\"]",
            "close",
            "destroyed"
        ]
    );
    // The windows it owned went with it.
    assert!(!w.alive() && !menu.alive() && !v.alive());
    assert_eq!(w.rect(), None);
}
