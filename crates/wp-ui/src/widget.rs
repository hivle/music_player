//! The widget base: what a widget is, the state every widget has, the
//! events it reports and the context its callbacks get. Shared by every
//! window backend ([`crate::window`] re-exports all of it).

use std::any::Any;

use crate::geom::Rect;
use crate::paint::Painter;

/// Identifies a widget inside its window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WidgetId(pub u32);

/// What a widget reports to the window's handler.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EventKind {
    /// A button was clicked (released over it).
    Clicked,
    /// A toggle changed; the new checked state.
    Toggled(bool),
    /// A slider / seek bar value (0..=1); `dragging` while the knob is held.
    Changed {
        /// New value 0..=1.
        value: f32,
        /// Still being dragged.
        dragging: bool,
    },
    /// A tab was selected (index).
    Selected(usize),
    /// A scroll position changed (in the scroll bar's units).
    Scrolled(f64),
    /// A list row was clicked (row index).
    RowClicked(usize),
    /// A list row was double-clicked or Enter was pressed on it.
    RowActivated(usize),
    /// Widget-specific notification.
    Custom(u32),
}

/// A widget event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    /// The widget that sent it.
    pub id: WidgetId,
    /// What happened.
    pub kind: EventKind,
}

/// State every widget has. The window maintains `hovered`, `pressed` and
/// `focused`.
#[derive(Clone, Debug, Default)]
pub struct WidgetBase {
    /// Position in client DIPs.
    pub rect: Rect,
    /// Painted and hit-tested.
    pub visible: bool,
    /// Takes input.
    pub enabled: bool,
    /// The pointer is over it (or over it while pressed).
    pub hovered: bool,
    /// The left button went down on it and is still held.
    pub pressed: bool,
    /// Has keyboard focus.
    pub focused: bool,
    /// Keyboard cues are on (focus rings are drawn only after keyboard use).
    pub show_focus: bool,
    /// Static tooltip text ("" = none).
    pub tooltip: String,
    /// Its id (set when added to a window).
    pub id: Option<WidgetId>,
}

impl WidgetBase {
    /// A visible, enabled widget at `rect`.
    pub fn new(rect: Rect) -> WidgetBase {
        WidgetBase {
            rect,
            visible: true,
            enabled: true,
            ..WidgetBase::default()
        }
    }
}

/// Where a tooltip appears.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipPlace {
    /// Below-right of the pointer (after 400 ms).
    Pointer,
    /// Centred on the pointer, 3 DIPs above the widget, following the
    /// pointer (seek time).
    AboveWidget,
}

/// The context a widget callback gets: emit events, request a repaint.
pub struct Cx<'a> {
    pub(crate) id: WidgetId,
    pub(crate) events: &'a mut Vec<Event>,
    pub(crate) dirty: bool,
    pub(crate) tip_dirty: bool,
}

impl Cx<'_> {
    /// Sends an event to the window's handler.
    pub fn emit(&mut self, kind: EventKind) {
        self.events.push(Event { id: self.id, kind });
    }

    /// Repaint the widget (its `paint_bounds`, before and after).
    pub fn invalidate(&mut self) {
        self.dirty = true;
    }

    /// The tooltip text changed (dynamic tips are re-placed).
    pub fn tooltip_changed(&mut self) {
        self.tip_dirty = true;
    }

    /// This widget's id.
    pub fn id(&self) -> WidgetId {
        self.id
    }
}

#[cfg(test)]
impl<'a> Cx<'a> {
    /// A context for calling a widget's handlers outside a window.
    pub(crate) fn for_test(events: &'a mut Vec<Event>) -> Cx<'a> {
        Cx {
            id: WidgetId(0),
            events,
            dirty: false,
            tip_dirty: false,
        }
    }

    /// Whether the widget asked for a repaint.
    pub(crate) fn repaint_requested(&self) -> bool {
        self.dirty
    }
}

/// A key press delivered to the focused widget or the handler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    /// Virtual-key code (`VK_*`).
    pub vk: u16,
    /// Ctrl held.
    pub ctrl: bool,
    /// Shift held.
    pub shift: bool,
    /// Alt held.
    pub alt: bool,
    /// Auto-repeat.
    pub repeat: bool,
}

/// A retained widget drawn inside a window. Coordinates are client DIPs.
pub trait Widget: Any {
    /// Shared state.
    fn base(&self) -> &WidgetBase;
    /// Shared state, mutable.
    fn base_mut(&mut self) -> &mut WidgetBase;
    /// Draws the widget.
    fn paint(&self, p: &mut Painter);
    /// Points where the widget takes the mouse (else the window treats the
    /// point as caption = draggable).
    fn hit_test(&self, x: f32, y: f32) -> bool {
        self.base().rect.contains(x, y)
    }
    /// It is dragged sideways: the pointer shows that.
    fn slides(&self) -> bool {
        false
    }
    /// The area to repaint when the widget changes.
    fn paint_bounds(&self) -> Rect {
        self.base().rect.inflate(2.0, 2.0)
    }
    /// Called by `Ui::update` after every change: the part of
    /// `paint_bounds` the change made stale, when the widget can tell that
    /// it is smaller (one step of a karaoke sweep); `None` = all of it.
    /// The window uses the answer only while the widget's bounds,
    /// visibility and enabled state stay as they were. A widget that
    /// answers must compare against what it showed at the previous call.
    fn changed_area(&mut self) -> Option<Rect> {
        None
    }
    /// Left button down.
    fn mouse_down(&mut self, _cx: &mut Cx, _x: f32, _y: f32) {}
    /// Left button up; `inside` = released over the widget.
    fn mouse_up(&mut self, _cx: &mut Cx, _x: f32, _y: f32, _inside: bool) {}
    /// Pointer moved over (or, while pressed, anywhere).
    fn mouse_move(&mut self, _cx: &mut Cx, _x: f32, _y: f32) {}
    /// Double click (default: another press).
    fn double_click(&mut self, cx: &mut Cx, x: f32, y: f32) {
        self.mouse_down(cx, x, y)
    }
    /// Wheel notches (+1 = away from the user). Return true if used.
    fn wheel(&mut self, _cx: &mut Cx, _notches: f32) -> bool {
        false
    }
    /// The pointer left.
    fn mouse_leave(&mut self, _cx: &mut Cx) {}
    /// The press was cancelled (capture taken away).
    fn capture_lost(&mut self, _cx: &mut Cx) {}
    /// A key while focused. Return true if used.
    fn key(&mut self, _cx: &mut Cx, _key: Key) -> bool {
        false
    }
    /// Takes keyboard focus with Tab.
    fn focusable(&self) -> bool {
        false
    }
    /// The widget got or lost the keyboard focus inside its window
    /// (`base().focused` is already set).
    fn focus_changed(&mut self, _cx: &mut Cx, _focused: bool) {}
    /// Whether the widget only shows its tooltip at this point (outside
    /// [`hit_test`](Widget::hit_test)), and the window can still be dragged
    /// there.
    fn tip_only(&self, _x: f32, _y: f32) -> bool {
        false
    }
    /// Tooltip text now (`None` = no tooltip).
    fn tooltip(&self) -> Option<String> {
        let t = &self.base().tooltip;
        (!t.is_empty()).then(|| t.clone())
    }
    /// Where the tooltip goes.
    fn tip_place(&self) -> TipPlace {
        TipPlace::Pointer
    }
    /// Wants animation ticks now.
    fn wants_tick(&self) -> bool {
        false
    }
    /// How often it wants them, in milliseconds (the window ticks at the
    /// shortest period any widget asks for): longer for what moves slowly.
    fn tick_ms(&self) -> u32 {
        33
    }
    /// Animation tick (seconds since the last one).
    fn tick(&mut self, _cx: &mut Cx, _dt: f32) {}
    /// For downcasting.
    fn as_any(&self) -> &dyn Any;
    /// For downcasting.
    fn as_any_mut(&mut self) -> &mut dyn Any;
}
