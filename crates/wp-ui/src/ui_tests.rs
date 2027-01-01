//! The portable window logic, driven the way a backend drives it, on the
//! window-less `PlatformWin` (so: everything but what needs a real window).

use std::any::Any;

use crate::geom::Rect;
use crate::keys::VK_TAB;
use crate::paint::Painter;
use crate::ui::{Handler, Hit, HitArea, MouseEvent, PxRect, Resize, Ui};
use crate::widget::{Cx, Event, EventKind, Key, Widget, WidgetBase, WidgetId};

/// A button-like widget that records what it is told.
struct Probe {
    base: WidgetBase,
    log: Vec<String>,
}

impl Probe {
    fn at(x: f32) -> Probe {
        Probe {
            base: WidgetBase::new(Rect::xywh(x, 10.0, 20.0, 20.0)),
            log: Vec::new(),
        }
    }
}

impl Widget for Probe {
    fn base(&self) -> &WidgetBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut WidgetBase {
        &mut self.base
    }
    fn paint(&self, _p: &mut Painter) {}
    fn mouse_down(&mut self, _cx: &mut Cx, _x: f32, _y: f32) {
        self.log.push("down".into());
    }
    fn mouse_up(&mut self, cx: &mut Cx, _x: f32, _y: f32, inside: bool) {
        self.log.push(format!("up {inside}"));
        if inside {
            cx.emit(EventKind::Clicked);
        }
    }
    fn mouse_move(&mut self, _cx: &mut Cx, _x: f32, _y: f32) {
        if self.log.last().is_some_and(|l| l == "wheel") {
            self.log.push("move".into());
        }
    }
    fn wheel(&mut self, _cx: &mut Cx, notches: f32) -> bool {
        self.log.push("wheel".into());
        notches < 0.0
    }
    fn capture_lost(&mut self, _cx: &mut Cx) {
        self.log.push("capture lost".into());
    }
    fn focusable(&self) -> bool {
        true
    }
    fn focus_changed(&mut self, _cx: &mut Cx, focused: bool) {
        self.log.push(format!("focus {focused}"));
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// A context-menu request: screen point, client point, widget.
type Menu = ((i32, i32), Option<(f32, f32)>, Option<WidgetId>);

#[derive(Default)]
struct Rec {
    events: Vec<Event>,
    mouse: Vec<MouseEvent>,
    keys: Vec<u16>,
    /// A key taken before the widgets (an open menu's).
    first: Option<u16>,
    menus: Vec<Menu>,
    capture: bool,
    hit: Option<Hit>,
    /// What [`Handler::animation`] said.
    ticks: Vec<bool>,
}

impl Handler for Rec {
    fn event(&mut self, _ui: &mut Ui, e: Event) {
        self.events.push(e);
    }
    fn mouse(&mut self, _ui: &mut Ui, m: MouseEvent) -> bool {
        self.mouse.push(m);
        self.capture
    }
    fn key_first(&mut self, _ui: &mut Ui, k: Key) -> bool {
        self.first == Some(k.vk)
    }
    fn key(&mut self, _ui: &mut Ui, k: Key) -> bool {
        self.keys.push(k.vk);
        true
    }
    fn animation(&mut self, _ui: &mut Ui, running: bool) {
        self.ticks.push(running);
    }
    fn hit_test(&mut self, _ui: &Ui, _x: f32, _y: f32) -> Option<Hit> {
        self.hit
    }
    fn context_menu(
        &mut self,
        _ui: &mut Ui,
        screen: (i32, i32),
        at: Option<(f32, f32)>,
        widget: Option<WidgetId>,
    ) -> bool {
        self.menus.push((screen, at, widget));
        true
    }
}

fn ui_with_two() -> (Ui, WidgetId, WidgetId) {
    let mut ui = Ui::new();
    let a = ui.add(Probe::at(10.0));
    let b = ui.add(Probe::at(50.0));
    (ui, a, b)
}

fn log(ui: &Ui, id: WidgetId) -> Vec<String> {
    ui.get::<Probe>(id)
        .map(|p| p.log.clone())
        .unwrap_or_default()
}

#[test]
fn a_click_on_a_widget_reaches_the_handler_as_its_event() {
    let (mut ui, a, _) = ui_with_two();
    let mut h = Rec::default();
    ui.pointer_moved(&mut h, 15.0, 15.0);
    assert_eq!(ui.hovered(), Some(a));
    ui.left_down(&mut h, 15.0, 15.0, false);
    assert!(ui.get::<Probe>(a).is_some_and(|p| p.base.pressed));
    ui.left_up(&mut h, 15.0, 15.0);
    ui.dispatch_events(&mut h);
    assert_eq!(log(&ui, a), ["down", "up true"]);
    assert_eq!(
        h.events,
        [Event {
            id: a,
            kind: EventKind::Clicked
        }]
    );
    // The widget took the press: the handler's own area saw none of it.
    assert!(h.mouse.iter().all(|m| *m == MouseEvent::Leave));
}

#[test]
fn a_press_outside_widgets_goes_to_the_handler_and_can_capture() {
    let (mut ui, _, _) = ui_with_two();
    let mut h = Rec {
        capture: true,
        ..Rec::default()
    };
    ui.left_down(&mut h, 200.0, 200.0, false);
    // Captured: a move over a widget still goes to the handler.
    ui.pointer_moved(&mut h, 15.0, 15.0);
    assert_eq!(ui.hovered(), None);
    ui.left_up(&mut h, 15.0, 15.0);
    assert_eq!(
        h.mouse,
        [
            MouseEvent::Down(200.0, 200.0),
            MouseEvent::Move(15.0, 15.0),
            MouseEvent::Up(15.0, 15.0)
        ]
    );
    // Lost while captured: the handler is told the pointer is gone.
    ui.left_down(&mut h, 200.0, 200.0, true);
    ui.capture_lost(&mut h);
    assert_eq!(
        h.mouse[3..],
        [MouseEvent::Double(200.0, 200.0), MouseEvent::Leave]
    );
}

#[test]
fn losing_the_capture_cancels_a_widget_press() {
    let (mut ui, a, _) = ui_with_two();
    let mut h = Rec::default();
    ui.left_down(&mut h, 15.0, 15.0, false);
    ui.capture_lost(&mut h);
    ui.dispatch_events(&mut h);
    assert_eq!(log(&ui, a), ["down", "capture lost"]);
    assert!(h.events.is_empty());
    assert!(ui.get::<Probe>(a).is_some_and(|p| !p.base.pressed));
}

#[test]
fn tab_moves_the_focus_and_tells_both_widgets() {
    let (mut ui, a, b) = ui_with_two();
    let mut h = Rec::default();
    let tab = |shift| Key {
        vk: VK_TAB,
        ctrl: false,
        shift,
        alt: false,
        repeat: false,
    };
    assert!(ui.key_down(&mut h, tab(false)));
    assert!(ui.key_down(&mut h, tab(false)));
    assert!(ui.key_down(&mut h, tab(true)));
    assert_eq!(log(&ui, a), ["focus true", "focus false", "focus true"]);
    assert_eq!(log(&ui, b), ["focus true", "focus false"]);
    assert!(ui
        .get::<Probe>(a)
        .is_some_and(|p| p.base.focused && p.base.show_focus));
    // Tab never reaches the handler; another key does (no widget uses it).
    assert!(ui.key_down(
        &mut h,
        Key {
            vk: 0x41,
            ..tab(false)
        }
    ));
    assert_eq!(h.keys, [0x41]);
    // Unless something is open over the window: then Tab is its own.
    h.first = Some(VK_TAB);
    assert!(ui.key_down(&mut h, tab(false)));
    assert_eq!(log(&ui, b).len(), 2);
    ui.set_focus(None);
    assert_eq!(log(&ui, a).last().map(String::as_str), Some("focus false"));
}

#[test]
fn a_context_menu_request_carries_the_point_and_the_widget() {
    let (mut ui, _, b) = ui_with_two();
    let mut h = Rec::default();
    assert!(ui.context_menu_at(&mut h, Some((55, 15))));
    assert!(ui.context_menu_at(&mut h, Some((300, 300))));
    // From the keyboard: a fixed place near the window's top-left corner.
    assert!(ui.context_menu_at(&mut h, None));
    assert_eq!(
        h.menus,
        [
            ((55, 15), Some((55.0, 15.0)), Some(b)),
            ((300, 300), Some((300.0, 300.0)), None),
            ((8, 24), None, None)
        ]
    );
}

#[test]
fn what_scrolls_is_told_again_where_the_pointer_is() {
    let (mut ui, a, _) = ui_with_two();
    let mut h = Rec::default();
    // (Not under the pointer: another window may be over it.)
    assert!(ui.wheel(&mut h, 15.0, 15.0, -1.0));
    assert_eq!(log(&ui, a), ["wheel"]);
    ui.mouse_move(15.0, 15.0);
    let before = log(&ui, a).len();
    assert!(!ui.wheel(&mut h, 15.0, 15.0, 1.0));
    assert!(ui.wheel(&mut h, 15.0, 15.0, -1.0));
    assert_eq!(log(&ui, a)[before..], ["wheel", "wheel", "move"]);
}

#[test]
fn hit_areas_edges_first_then_widgets_then_the_handler() {
    let (ui, _, _) = ui_with_two();
    let mut h = Rec::default();
    let wr = PxRect {
        left: 0,
        top: 0,
        right: 340,
        bottom: 640,
    };
    let at = |h: &mut Rec, resize, x, y| ui.hit_area(h, resize, false, (x, y), wr);
    assert_eq!(at(&mut h, Resize::Both, 2, 2), HitArea::TopLeft);
    assert_eq!(at(&mut h, Resize::Both, 338, 300), HitArea::Right);
    assert_eq!(at(&mut h, Resize::Both, 170, 638), HitArea::Bottom);
    assert_eq!(at(&mut h, Resize::Both, 335, 630), HitArea::BottomRight);
    assert_eq!(at(&mut h, Resize::Vertical, 338, 300), HitArea::Caption);
    assert_eq!(at(&mut h, Resize::Vertical, 170, 1), HitArea::Top);
    assert_eq!(at(&mut h, Resize::None, 2, 2), HitArea::Caption);
    assert_eq!(at(&mut h, Resize::Both, 15, 15), HitArea::Client);
    assert_eq!(at(&mut h, Resize::Both, 200, 200), HitArea::Caption);
    h.hit = Some(Hit::Grip);
    assert_eq!(at(&mut h, Resize::Both, 200, 200), HitArea::BottomRight);
    assert_eq!(at(&mut h, Resize::Vertical, 200, 200), HitArea::Bottom);
    assert_eq!(at(&mut h, Resize::None, 200, 200), HitArea::Client);
    h.hit = Some(Hit::Client);
    assert_eq!(at(&mut h, Resize::Both, 200, 200), HitArea::Client);
    // Maximised: no resize edges.
    assert_eq!(
        ui.hit_area(&mut h, Resize::Both, true, (2, 2), wr),
        HitArea::Client
    );
}

#[test]
fn a_window_flush_with_the_top_is_not_resized_there() {
    let (mut ui, a, _) = ui_with_two();
    let mut h = Rec::default();
    let wr = PxRect {
        left: 0,
        top: 0,
        right: 340,
        bottom: 640,
    };
    // (Below the window's border, as the title bar's buttons are.)
    ui.set_rect(a, Rect::xywh(10.0, 1.0, 40.0, 20.0));
    let at = |ui: &Ui, h: &mut Rec, r, x, y| ui.hit_area(h, r, false, (x, y), wr);
    assert_eq!(at(&ui, &mut h, Resize::Vertical, 15, 0), HitArea::Top);
    ui.set_flush_top(true);
    // The outermost pixel is the button, or drags the window.
    assert_eq!(at(&ui, &mut h, Resize::Vertical, 15, 0), HitArea::Client);
    assert_eq!(at(&ui, &mut h, Resize::Vertical, 170, 0), HitArea::Caption);
    assert_eq!(at(&ui, &mut h, Resize::Both, 1, 5), HitArea::Left);
    assert_eq!(at(&ui, &mut h, Resize::Vertical, 170, 638), HitArea::Bottom);
    // And a click there reaches it.
    ui.left_down(&mut h, 15.0, 0.0, false);
    ui.left_up(&mut h, 15.0, 0.0);
    let clicked = log(&ui, a);
    assert!(clicked.iter().any(|l| l.contains("up")), "{clicked:?}");
    // All that is left of a concealed one is its strip.
    ui.set_concealed(true);
    assert_eq!(
        at(&ui, &mut h, Resize::Vertical, 170, 638),
        HitArea::Caption
    );
}

/// Shows a tooltip on a part of the window that drags it.
struct Sign(WidgetBase);

impl Widget for Sign {
    fn base(&self) -> &WidgetBase {
        &self.0
    }
    fn base_mut(&mut self) -> &mut WidgetBase {
        &mut self.0
    }
    fn paint(&self, _p: &mut Painter) {}
    fn hit_test(&self, _x: f32, _y: f32) -> bool {
        false
    }
    fn tip_only(&self, x: f32, y: f32) -> bool {
        self.0.rect.contains(x, y)
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[test]
fn a_tooltip_on_a_part_that_drags_the_window() {
    let (mut ui, a, _) = ui_with_two();
    let sign = ui.add(Sign(WidgetBase::new(Rect::xywh(100.0, 10.0, 50.0, 20.0))));
    let mut h = Rec::default();
    // It takes no clicks: the window is dragged there.
    assert_eq!(ui.widget_at(120.0, 15.0), None);
    let wr = PxRect {
        left: 0,
        top: 0,
        right: 300,
        bottom: 100,
    };
    let area = ui.hit_area(&mut h, Resize::None, false, (120, 15), wr);
    assert_eq!(area, HitArea::Caption);
    // But the pointer is over it, for the tooltip.
    assert!(ui.caption_moved(&mut h, 120.0, 15.0));
    assert_eq!(ui.hovered(), Some(sign));
    assert!(!ui.caption_moved(&mut h, 200.0, 15.0));
    assert_eq!(ui.hovered(), None);
    assert!(ui.caption_moved(&mut h, 120.0, 15.0));
    ui.pointer_moved(&mut h, 15.0, 15.0);
    assert_eq!(ui.hovered(), Some(a));
    // Not while something is held down.
    ui.left_down(&mut h, 15.0, 15.0, false);
    assert!(!ui.caption_moved(&mut h, 120.0, 15.0));
    assert_eq!(ui.hovered(), Some(a));
}

#[test]
fn the_handler_hears_when_its_ticks_begin_and_end() {
    let (mut ui, _, _) = ui_with_two();
    let mut h = Rec::default();
    ui.dispatch_events(&mut h);
    assert!(h.ticks.is_empty());
    // (What `update_animation` finds out about a real window.)
    for on in [true, true, false, false, true] {
        ui.timer_on = on;
        ui.dispatch_events(&mut h);
    }
    assert_eq!(h.ticks, [true, false, true]);
}
