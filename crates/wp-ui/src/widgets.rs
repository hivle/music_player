//! The design's widgets: push / toggle buttons, round transport buttons,
//! the caption group, slider, seek bar (with time tooltip), tabs, label,
//! marquee, scroll bar, the LCD, the slim lyric line, the search field,
//! the playlist picker and a virtual list view that paints only the rows
//! in view.
//!
//! Every widget reports through [`EventKind`]s; none holds callbacks into
//! app state.

use std::any::Any;

use crate::bars::{self, Bars};
use crate::geom::Rect;
use crate::gfx::{self, TextStyle};
use crate::icons::{self, Icon, Transport};
use crate::layout::{self, groove_rect, knob_x, value_at};
use crate::paint::Painter;
use crate::seg7;
use crate::skin::{self, CapKind, RowState, SbPart, State};
use crate::theme::{Font, Rgba, C};
use crate::window::{Cx, EventKind, Key, TipPlace, Widget, WidgetBase};

use crate::keys::{
    VK_DOWN, VK_END, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SPACE, VK_UP,
};

macro_rules! widget_any {
    () => {
        fn base(&self) -> &WidgetBase {
            &self.base
        }
        fn base_mut(&mut self) -> &mut WidgetBase {
            &mut self.base
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }
    };
}

/// How a control of this state is drawn.
pub fn state_of(b: &WidgetBase) -> State {
    State::of(b.enabled, b.hovered, b.pressed)
}

fn activate_key(k: Key) -> bool {
    !k.ctrl && !k.alt && (k.vk == VK_SPACE || k.vk == VK_RETURN)
}

// ---------------------------------------------------------------------------
// Button / toggle
// ---------------------------------------------------------------------------

/// Push button look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonStyle {
    /// Framed (the design's `.btn`).
    Push,
    /// No frame at rest; framed on hover (status strip).
    Flat,
    /// A slim tab at the left edge of what it is over, with the icon only:
    /// the handle of a drawer. It takes the mouse a little beside it too.
    Handle,
}

/// How much of a [`ButtonStyle::Handle`] is drawn.
const HANDLE_W: f32 = 8.0;

/// A push button or toggle with an optional icon and label.
pub struct Button {
    /// Shared widget state.
    pub base: WidgetBase,
    /// Icon (`None` = text only).
    pub icon: Option<Icon>,
    /// Icon box drawn (DIPs).
    pub icon_box: (f32, f32),
    /// Horizontal space the icon takes in the row (repeat overhangs 2).
    pub icon_advance: f32,
    /// Label ("" = icon only).
    pub label: String,
    /// Label font.
    pub font: TextStyle,
    /// A click flips `checked` and emits `Toggled`.
    pub toggle: bool,
    /// Latched (pressed look, accent text).
    pub checked: bool,
    /// Framed or flat.
    pub style: ButtonStyle,
    /// The default button of a view (blue border).
    pub default: bool,
    /// Padding left / right inside the border.
    pub pad: (f32, f32),
    /// Gap between icon and label.
    pub gap: f32,
    /// Label colour override (flat status button: `statusStrong`).
    pub text_role: Option<C>,
}

impl Button {
    /// A framed button.
    pub fn new(rect: Rect, icon: Option<Icon>, label: &str) -> Button {
        Button {
            base: WidgetBase::new(rect),
            icon,
            icon_box: (16.0, 16.0),
            icon_advance: 16.0,
            label: label.to_string(),
            font: TextStyle::role(Font::Button).no_ellipsis(),
            toggle: false,
            checked: false,
            style: ButtonStyle::Push,
            default: false,
            pad: (5.0, 7.0),
            gap: 4.0,
            text_role: None,
        }
    }

    /// A toggle (Shuffle / Repeat / Lyrics).
    pub fn toggle(rect: Rect, icon: Icon, label: &str) -> Button {
        Button {
            toggle: true,
            pad: (5.0, 6.0),
            ..Button::new(rect, Some(icon), label)
        }
    }

    /// Width this button wants (border box).
    pub fn preferred_width(&self) -> f32 {
        let mut w = 2.0 + self.pad.0 + self.pad.1;
        if self.icon.is_some() {
            w += self.icon_advance;
        }
        if !self.label.is_empty() {
            if self.icon.is_some() {
                w += self.gap;
            }
            w += gfx::measure(&self.label, &self.font).0.ceil();
        }
        w
    }

    fn activate(&mut self, cx: &mut Cx) {
        if self.toggle {
            self.checked = !self.checked;
            cx.emit(EventKind::Toggled(self.checked));
        } else {
            cx.emit(EventKind::Clicked);
        }
        cx.invalidate();
    }
}

impl Widget for Button {
    widget_any!();

    fn paint(&self, p: &mut Painter) {
        let t = p.theme;
        let r = self.base.rect;
        let st = state_of(&self.base);
        if self.style == ButtonStyle::Handle {
            // (Its left end is under the edge.)
            p.push_clip(r);
            let body = Rect::new(r.l - 4.0, r.t, r.l + HANDLE_W, r.b - 1.0);
            skin::push_button(p, body, st, false, false, false);
            if let Some(icon) = self.icon {
                let (w, h) = icon.size();
                let at = Rect::new(r.l, r.t, r.l + HANDLE_W - 1.0, r.b - 1.0);
                let down = st == State::Pressed;
                let role = if down { C::BtnCheckedText } else { C::BtnGlyph };
                icons::draw(p, icon, at.centered(w, h), t.c(role));
            }
            p.pop_clip();
            if self.base.focused && self.base.show_focus {
                skin::focus_ring(p, Rect::new(r.l, r.t, r.l + HANDLE_W, r.b), 1.0, false);
            }
            return;
        }
        let (mut text, dy) = skin::push_button(
            p,
            r,
            st,
            self.checked,
            self.style == ButtonStyle::Flat,
            self.default,
        );
        if let Some(role) = self.text_role {
            if !(self.checked || st == State::Pressed) && st != State::Disabled {
                text = t.c(role);
            }
        }
        let content_w = self.preferred_width() - 2.0 - self.pad.0 - self.pad.1;
        let mut x = if self.label.is_empty() {
            (r.cx() - content_w / 2.0).round()
        } else {
            r.l + 1.0 + self.pad.0
        };
        let cy = r.cy() + dy;
        let down = self.checked || st == State::Pressed;
        if let Some(icon) = self.icon {
            let icon = match icon {
                Icon::Lyrics if self.checked => Icon::LyricsOn,
                other => other,
            };
            let glyph = if st == State::Disabled {
                t.c(C::Text3)
            } else if down {
                t.c(C::BtnCheckedText)
            } else {
                t.c(C::BtnGlyph)
            };
            let (iw, ih) = self.icon_box;
            icons::draw(
                p,
                icon,
                Rect::xywh(x, (cy - ih / 2.0).round(), iw, ih),
                glyph,
            );
            x += self.icon_advance + self.gap;
        }
        if !self.label.is_empty() {
            let drop = if down {
                Rgba::TRANSPARENT
            } else {
                t.c(C::TextDrop)
            };
            p.text_drop(
                &self.label,
                Rect::new(x, cy - 10.0, r.r, cy + 10.0),
                &self.font,
                text,
                drop,
            );
        }
        if self.base.focused && self.base.show_focus {
            skin::focus_ring(p, r, 2.0, false);
        }
    }

    fn mouse_up(&mut self, cx: &mut Cx, _x: f32, _y: f32, inside: bool) {
        if inside {
            self.activate(cx);
        }
    }

    fn key(&mut self, cx: &mut Cx, k: Key) -> bool {
        if activate_key(k) {
            self.activate(cx);
            return true;
        }
        false
    }

    fn focusable(&self) -> bool {
        true
    }
}

// ---------------------------------------------------------------------------
// Round transport button
// ---------------------------------------------------------------------------

/// A round transport button (Prev / Play-Pause / Next). `gel` = the blue
/// Play button.
pub struct RoundButton {
    /// Shared widget state.
    pub base: WidgetBase,
    /// The glyph.
    pub glyph: Transport,
    /// Blue gel face (Play).
    pub gel: bool,
    /// Glyph box edge in DIPs.
    pub glyph_size: f32,
}

impl RoundButton {
    /// A round button of diameter `rect.w()`.
    pub fn new(rect: Rect, glyph: Transport, gel: bool, glyph_size: f32) -> RoundButton {
        RoundButton {
            base: WidgetBase::new(rect),
            glyph,
            gel,
            glyph_size,
        }
    }
}

impl Widget for RoundButton {
    widget_any!();

    fn paint(&self, p: &mut Painter) {
        let st = state_of(&self.base);
        skin::round_button(p, self.base.rect, st, self.gel, self.glyph, self.glyph_size);
        if self.base.focused && self.base.show_focus {
            skin::focus_ring(p, self.base.rect, 3.0, false);
        }
    }

    fn hit_test(&self, x: f32, y: f32) -> bool {
        let r = self.base.rect;
        let (dx, dy) = (x - r.cx(), y - r.cy());
        dx * dx + dy * dy <= (r.w() * 0.5 + 1.0).powi(2)
    }

    fn mouse_up(&mut self, cx: &mut Cx, _x: f32, _y: f32, inside: bool) {
        if inside {
            cx.emit(EventKind::Clicked);
        }
    }

    fn key(&mut self, cx: &mut Cx, k: Key) -> bool {
        if activate_key(k) {
            cx.emit(EventKind::Clicked);
            return true;
        }
        false
    }

    fn focusable(&self) -> bool {
        true
    }
}

// ---------------------------------------------------------------------------
// Caption group
// ---------------------------------------------------------------------------

/// One button of the caption group.
#[derive(Clone, Debug)]
pub struct CapItem {
    /// What it is.
    pub kind: CapKind,
    /// Width including its right divider.
    pub w: f32,
    /// Tooltip.
    pub tooltip: String,
}

/// The caption group hanging from the top edge: skin | settings ▾ | mini |
/// minimise | close. Emits `Custom(index)` on click.
pub struct CaptionBar {
    /// Shared widget state.
    pub base: WidgetBase,
    /// Buttons left to right.
    pub items: Vec<CapItem>,
    /// Index kept pressed (settings while its menu is open).
    pub latched: Option<usize>,
    hover: Option<usize>,
}

impl CaptionBar {
    /// A group whose right edge is at `right`, top at `top`, 20 tall.
    pub fn new(right: f32, top: f32, items: Vec<CapItem>) -> CaptionBar {
        let w: f32 = items.iter().map(|i| i.w).sum::<f32>() + 2.0;
        CaptionBar {
            base: WidgetBase::new(Rect::new(right - w, top, right, top + 20.0)),
            items,
            latched: None,
            hover: None,
        }
    }

    fn index_at(&self, x: f32) -> Option<usize> {
        let mut l = self.base.rect.l + 1.0;
        for (i, it) in self.items.iter().enumerate() {
            if x >= l && x < l + it.w {
                return Some(i);
            }
            l += it.w;
        }
        None
    }
}

impl Widget for CaptionBar {
    widget_any!();

    fn paint(&self, p: &mut Painter) {
        let r = self.base.rect;
        let mut l = r.l + 1.0;
        let n = self.items.len();
        for (i, it) in self.items.iter().enumerate() {
            let seg = Rect::new(l, r.t, l + it.w, r.b - 1.0);
            let st = if self.hover == Some(i) {
                if self.base.pressed {
                    State::Pressed
                } else {
                    State::Hover
                }
            } else {
                State::Normal
            };
            skin::caption_segment(
                p,
                seg,
                it.kind,
                st,
                self.latched == Some(i),
                i + 1 == n,
                (i == 0, i + 1 == n),
            );
            l += it.w;
        }
        skin::caption_frame(p, r);
    }

    fn mouse_move(&mut self, cx: &mut Cx, x: f32, y: f32) {
        let h = if self.base.rect.contains(x, y) {
            self.index_at(x)
        } else {
            None
        };
        if h != self.hover && !self.base.pressed {
            self.hover = h;
            cx.invalidate();
            cx.tooltip_changed();
        }
    }

    fn mouse_leave(&mut self, cx: &mut Cx) {
        if self.hover.take().is_some() {
            cx.invalidate();
        }
    }

    fn mouse_up(&mut self, cx: &mut Cx, x: f32, y: f32, inside: bool) {
        if inside && self.base.rect.contains(x, y) {
            if let Some(i) = self.index_at(x) {
                if Some(i) == self.hover {
                    cx.emit(EventKind::Custom(i as u32));
                }
            }
        }
        cx.invalidate();
    }

    fn tooltip(&self) -> Option<String> {
        self.hover
            .map(|i| self.items[i].tooltip.clone())
            .filter(|t| !t.is_empty())
    }
}

// ---------------------------------------------------------------------------
// Slider and seek bar
// ---------------------------------------------------------------------------

/// A horizontal slider (volume): groove, fill and knob. Emits
/// `Changed { value, dragging }`.
pub struct Slider {
    /// Shared widget state.
    pub base: WidgetBase,
    /// Value 0..=1.
    pub value: f32,
    /// Knob diameter (11 for volume, 13 for seek).
    pub knob: f32,
    /// Grey fill (muted).
    pub muted: bool,
    /// Wheel step.
    pub step: f32,
    dragging: bool,
}

impl Slider {
    /// A slider; `rect` is the hit area, the groove is centred in it.
    pub fn new(rect: Rect, value: f32, knob: f32) -> Slider {
        Slider {
            base: WidgetBase::new(rect),
            value,
            knob,
            muted: false,
            step: 0.05,
            dragging: false,
        }
    }

    /// Sets the value without an event (ignored while dragging).
    pub fn set_value(&mut self, v: f32) {
        if !self.dragging {
            self.value = v.clamp(0.0, 1.0);
        }
    }

    fn change(&mut self, cx: &mut Cx, v: f32, dragging: bool) {
        self.value = v.clamp(0.0, 1.0);
        cx.emit(EventKind::Changed {
            value: self.value,
            dragging,
        });
        cx.invalidate();
    }
}

impl Widget for Slider {
    widget_any!();

    fn paint(&self, p: &mut Painter) {
        let r = self.base.rect;
        let g = groove_rect(r);
        skin::groove(p, g);
        let kx = knob_x(r, self.value);
        skin::groove_fill(p, g, kx, self.muted);
        let st = if self.dragging {
            State::Pressed
        } else if self.base.hovered {
            State::Hover
        } else {
            State::Normal
        };
        skin::knob(
            p,
            kx,
            g.t + 3.5,
            self.knob,
            if st == State::Hover {
                State::Normal
            } else {
                st
            },
        );
    }

    fn paint_bounds(&self) -> Rect {
        self.base.rect.inflate(8.0, 4.0)
    }

    fn mouse_down(&mut self, cx: &mut Cx, x: f32, _y: f32) {
        self.dragging = true;
        self.change(cx, value_at(self.base.rect, x), true);
    }

    fn mouse_move(&mut self, cx: &mut Cx, x: f32, _y: f32) {
        if self.dragging {
            self.change(cx, value_at(self.base.rect, x), true);
        }
    }

    fn mouse_up(&mut self, cx: &mut Cx, x: f32, _y: f32, _inside: bool) {
        if self.dragging {
            self.dragging = false;
            self.change(cx, value_at(self.base.rect, x), false);
        }
    }

    fn capture_lost(&mut self, cx: &mut Cx) {
        if self.dragging {
            self.dragging = false;
            let v = self.value;
            self.change(cx, v, false);
        }
    }

    fn wheel(&mut self, cx: &mut Cx, notches: f32) -> bool {
        let v = self.value + notches * self.step;
        self.change(cx, v, false);
        true
    }

    fn key(&mut self, cx: &mut Cx, k: Key) -> bool {
        let d = if k.vk == VK_LEFT || k.vk == VK_DOWN {
            -self.step
        } else if k.vk == VK_RIGHT || k.vk == VK_UP {
            self.step
        } else {
            return false;
        };
        let v = self.value + d;
        self.change(cx, v, false);
        true
    }

    fn focusable(&self) -> bool {
        true
    }
}

/// The seek bar: groove, fill and knob, a 1px tick and a time tooltip at
/// the pointer, the full row height as hit area. Emits
/// `Changed { value, dragging }` (dragging = preview, release = seek).
pub struct SeekBar {
    /// Shared widget state.
    pub base: WidgetBase,
    /// Position 0..=1.
    pub value: f32,
    /// Track length in seconds (tooltip text).
    pub duration: u32,
    /// Nothing loaded: no fill, no knob, no tooltip.
    pub idle: bool,
    hover: Option<f32>,
    dragging: bool,
}

impl SeekBar {
    /// A seek bar; `rect` is the hit area.
    pub fn new(rect: Rect) -> SeekBar {
        SeekBar {
            base: WidgetBase::new(rect),
            value: 0.0,
            duration: 0,
            idle: false,
            hover: None,
            dragging: false,
        }
    }

    /// Sets the position (ignored while dragging).
    pub fn set_value(&mut self, v: f32) {
        if !self.dragging {
            self.value = v.clamp(0.0, 1.0);
        }
    }

    /// The pointer position 0..=1 while hovering.
    pub fn hover_pos(&self) -> Option<f32> {
        self.hover
    }

    /// True while the knob is dragged.
    pub fn dragging(&self) -> bool {
        self.dragging
    }

    /// Shows a hover position without a pointer (screenshots, tests).
    pub fn set_hover(&mut self, v: Option<f32>) {
        self.hover = v;
    }
}

impl Widget for SeekBar {
    widget_any!();

    fn paint(&self, p: &mut Painter) {
        let r = self.base.rect;
        let g = groove_rect(r);
        skin::groove(p, g);
        if self.idle {
            return;
        }
        let kx = knob_x(r, self.value);
        skin::groove_fill(p, g, kx, false);
        if let Some(h) = self.hover.filter(|_| !self.dragging) {
            skin::seek_hover_tick(p, knob_x(r, h).round(), g);
        }
        let st = if self.dragging {
            State::Pressed
        } else if self.hover.is_some() {
            State::Hover
        } else {
            State::Normal
        };
        skin::knob(p, kx, g.t + 3.5, 13.0, st);
    }

    fn paint_bounds(&self) -> Rect {
        self.base.rect.inflate(9.0, 4.0)
    }

    fn mouse_move(&mut self, cx: &mut Cx, x: f32, _y: f32) {
        if self.idle {
            return;
        }
        let v = value_at(self.base.rect, x);
        self.hover = Some(v);
        if self.dragging {
            self.value = v;
            cx.emit(EventKind::Changed {
                value: v,
                dragging: true,
            });
        }
        cx.invalidate();
        cx.tooltip_changed();
    }

    fn mouse_leave(&mut self, cx: &mut Cx) {
        if self.hover.take().is_some() {
            cx.invalidate();
        }
    }

    fn mouse_down(&mut self, cx: &mut Cx, x: f32, _y: f32) {
        if self.idle {
            return;
        }
        self.dragging = true;
        self.value = value_at(self.base.rect, x);
        cx.emit(EventKind::Changed {
            value: self.value,
            dragging: true,
        });
        cx.invalidate();
    }

    fn mouse_up(&mut self, cx: &mut Cx, x: f32, _y: f32, _inside: bool) {
        if self.dragging {
            self.dragging = false;
            self.value = value_at(self.base.rect, x);
            cx.emit(EventKind::Changed {
                value: self.value,
                dragging: false,
            });
            cx.invalidate();
        }
    }

    fn capture_lost(&mut self, cx: &mut Cx) {
        if self.dragging {
            self.dragging = false;
            cx.emit(EventKind::Changed {
                value: self.value,
                dragging: false,
            });
            cx.invalidate();
        }
    }

    fn tooltip(&self) -> Option<String> {
        if self.idle || self.duration == 0 {
            return None;
        }
        let v = if self.dragging {
            Some(self.value)
        } else {
            self.hover
        };
        v.map(|v| seg7::duration((v * self.duration as f32).round() as u32))
    }

    fn tip_place(&self) -> TipPlace {
        TipPlace::AboveWidget
    }

    fn key(&mut self, cx: &mut Cx, k: Key) -> bool {
        if self.idle || self.duration == 0 {
            return false;
        }
        let step = 5.0 / self.duration as f32;
        let d = if k.vk == VK_LEFT {
            -step
        } else if k.vk == VK_RIGHT {
            step
        } else {
            return false;
        };
        self.value = (self.value + d).clamp(0.0, 1.0);
        cx.emit(EventKind::Changed {
            value: self.value,
            dragging: false,
        });
        cx.invalidate();
        true
    }

    fn focusable(&self) -> bool {
        true
    }
}

// ---------------------------------------------------------------------------
// Tabs
// ---------------------------------------------------------------------------

/// The tab strip with equal-width tabs, or, where a label would not fit
/// that way, as wide as they need. Where even that is too much there are no
/// icons. Emits `Selected(index)`.
pub struct Tabs {
    /// Shared widget state.
    pub base: WidgetBase,
    /// Icon and label of each tab.
    pub items: Vec<(Icon, String)>,
    /// The selected tab.
    pub selected: usize,
    hover: Option<usize>,
}

impl Tabs {
    /// A strip filling `rect` (24 tall incl. its bottom line).
    pub fn new(rect: Rect, items: Vec<(Icon, String)>, selected: usize) -> Tabs {
        Tabs {
            base: WidgetBase::new(rect),
            items,
            selected,
            hover: None,
        }
    }

    /// Border box of tab `i`.
    pub fn tab_rect(&self, i: usize) -> Rect {
        self.place().0[i]
    }

    /// The tabs, and whether there is room for their icons.
    fn place(&self) -> (Vec<Rect>, bool) {
        let (r, n) = (self.base.rect, self.items.len());
        let equal = |i| layout::tab_rect(r, n, i, self.selected);
        // (Bold as the selected one is: they do not move when it changes.)
        let bold = TextStyle::role(Font::Tab).weight(Font::Tab.spec().alt_weight);
        let width = |l: &(Icon, String)| 18.0 + 6.0 + gfx::measure(&l.1, &bold.no_ellipsis()).0;
        let need: Vec<f32> = self.items.iter().map(width).collect();
        let most = need.iter().copied().fold(0.0, f32::max);
        let room = r.w() - 16.0 - 2.0 * (n.max(1) - 1) as f32;
        let sum: f32 = need.iter().sum();
        let even = most <= room / n.max(1) as f32;
        if even || sum > room {
            return ((0..n).map(equal).collect(), even);
        }
        let more = (room - sum) / n as f32;
        let mut x = r.l + 8.0;
        let tabs = need.iter().enumerate().map(|(i, w)| {
            let l = x;
            x += w + more + 2.0;
            let own = equal(i);
            Rect::new(l.round(), own.t, (l + w + more).round(), own.b)
        });
        (tabs.collect(), true)
    }

    fn index_at(&self, x: f32, y: f32) -> Option<usize> {
        self.place().0.iter().position(|r| r.contains(x, y))
    }
}

impl Widget for Tabs {
    widget_any!();

    fn paint(&self, p: &mut Painter) {
        skin::tab_strip(p, self.base.rect);
        let t = p.theme;
        let (tabs, icons) = self.place();
        let icon_w = if icons { 18.0 } else { 0.0 };
        for (i, (icon, label)) in self.items.iter().enumerate() {
            let sel = i == self.selected;
            let r = tabs[i];
            let text = skin::tab(p, r, sel, self.hover == Some(i) && !sel);
            let font = if sel {
                TextStyle::role(Font::Tab).weight(Font::Tab.spec().alt_weight)
            } else {
                TextStyle::role(Font::Tab)
            }
            .no_ellipsis();
            let (tw, _) = gfx::measure(label, &font);
            let content = icon_w + tw;
            let x = (r.cx() - content / 2.0).round();
            let (top, bottom) = if sel {
                (r.t + 1.0, r.b - 2.0)
            } else {
                (r.t + 1.0, r.b)
            };
            let cy = (top + bottom) / 2.0;
            if icons {
                let at = Rect::xywh(x, (cy - 7.0).round(), 14.0, 14.0);
                icons::draw(p, *icon, at, text);
            }
            p.text_drop(
                label,
                Rect::new(x + icon_w, cy - 10.0, r.r, cy + 10.0),
                &font,
                text,
                t.c(C::TextDrop),
            );
        }
    }

    fn mouse_move(&mut self, cx: &mut Cx, x: f32, y: f32) {
        let h = self.index_at(x, y);
        if h != self.hover {
            self.hover = h;
            cx.invalidate();
        }
    }

    fn mouse_leave(&mut self, cx: &mut Cx) {
        if self.hover.take().is_some() {
            cx.invalidate();
        }
    }

    fn mouse_down(&mut self, cx: &mut Cx, x: f32, y: f32) {
        if let Some(i) = self.index_at(x, y) {
            if i != self.selected {
                self.selected = i;
                cx.emit(EventKind::Selected(i));
                cx.invalidate();
            }
        }
    }

    fn key(&mut self, cx: &mut Cx, k: Key) -> bool {
        let n = self.items.len();
        if n == 0 {
            return false;
        }
        let i = if k.vk == VK_LEFT {
            (self.selected + n - 1) % n
        } else if k.vk == VK_RIGHT {
            (self.selected + 1) % n
        } else {
            return false;
        };
        self.selected = i;
        cx.emit(EventKind::Selected(i));
        cx.invalidate();
        true
    }

    fn focusable(&self) -> bool {
        true
    }
}

// ---------------------------------------------------------------------------
// Label and marquee
// ---------------------------------------------------------------------------

/// Static text in a theme colour, optionally with the chrome text drop.
pub struct Label {
    /// Shared widget state.
    pub base: WidgetBase,
    /// The text.
    pub text: String,
    /// Font and alignment.
    pub style: TextStyle,
    /// Colour role.
    pub color: C,
    /// Draw the 1px text drop.
    pub drop: bool,
    /// Emits `Clicked` (and takes the mouse) when true.
    pub clickable: bool,
}

impl Label {
    /// A label.
    pub fn new(rect: Rect, text: &str, style: TextStyle, color: C) -> Label {
        Label {
            base: WidgetBase::new(rect),
            text: text.to_string(),
            style,
            color,
            drop: false,
            clickable: false,
        }
    }
}

impl Widget for Label {
    widget_any!();

    fn paint(&self, p: &mut Painter) {
        let t = p.theme;
        let drop = if self.drop {
            t.c(C::TextDrop)
        } else {
            Rgba::TRANSPARENT
        };
        p.text_drop(
            &self.text,
            self.base.rect,
            &self.style,
            t.c(self.color),
            drop,
        );
    }

    fn hit_test(&self, x: f32, y: f32) -> bool {
        self.clickable && self.base.rect.contains(x, y)
    }

    fn mouse_up(&mut self, cx: &mut Cx, _x: f32, _y: f32, inside: bool) {
        if inside && self.clickable {
            cx.emit(EventKind::Clicked);
        }
    }
}

/// Text that scrolls (ping-pong) only when wider than its box, pausing at
/// each end; it asks for animation ticks only then and only while active.
pub struct Marquee {
    /// Shared widget state.
    pub base: WidgetBase,
    /// Font (ellipsis is never used).
    pub style: TextStyle,
    /// Colour role.
    pub color: C,
    /// Scroll speed, DIPs per second.
    pub speed: f32,
    /// Pause at each end, seconds.
    pub pause: f32,
    /// Scroll only while true (e.g. while playing).
    pub active: bool,
    text: String,
    text_w: f32,
    offset: f32,
    wait: f32,
    dir: f32,
}

impl Marquee {
    /// A marquee.
    pub fn new(rect: Rect, style: TextStyle, color: C) -> Marquee {
        Marquee {
            base: WidgetBase::new(rect),
            style: style.no_ellipsis(),
            color,
            speed: 28.0,
            pause: 1.5,
            active: true,
            text: String::new(),
            text_w: 0.0,
            offset: 0.0,
            wait: 1.5,
            dir: 1.0,
        }
    }

    /// Sets the text (restarts scrolling).
    pub fn set_text(&mut self, t: &str) {
        if self.text != t {
            self.text = t.to_string();
            self.text_w = gfx::measure(t, &self.style).0;
            self.offset = 0.0;
            self.wait = self.pause;
            self.dir = 1.0;
        }
    }

    /// The text.
    pub fn text(&self) -> &str {
        &self.text
    }

    fn overflow(&self) -> f32 {
        (self.text_w - self.base.rect.w()).max(0.0)
    }
}

impl Widget for Marquee {
    widget_any!();

    fn paint(&self, p: &mut Painter) {
        let t = p.theme;
        let r = self.base.rect;
        p.push_clip(r);
        let tr = Rect::new(
            r.l - self.offset,
            r.t,
            r.l - self.offset + self.text_w + 4.0,
            r.b,
        );
        p.text(&self.text, tr, &self.style, t.c(self.color));
        p.pop_clip();
    }

    fn hit_test(&self, _x: f32, _y: f32) -> bool {
        false
    }

    fn wants_tick(&self) -> bool {
        self.active && self.overflow() > 0.0
    }

    fn tick(&mut self, cx: &mut Cx, dt: f32) {
        let max = self.overflow();
        if self.wait > 0.0 {
            self.wait -= dt;
            return;
        }
        self.offset += self.dir * self.speed * dt;
        if self.offset >= max {
            self.offset = max;
            self.dir = -1.0;
            self.wait = self.pause;
        } else if self.offset <= 0.0 {
            self.offset = 0.0;
            self.dir = 1.0;
            self.wait = self.pause;
        }
        cx.invalidate();
    }
}

// ---------------------------------------------------------------------------
// Scroll bar
// ---------------------------------------------------------------------------

/// Scroll-bar state shared by [`ScrollBar`] and [`ListView`].
#[derive(Clone, Copy, Debug, Default)]
struct SbState {
    total: f32,
    page: f32,
    pos: f32,
    hover: Option<SbPart>,
    pressed: Option<SbPart>,
    grab: f32,
}

impl SbState {
    fn max(&self) -> f32 {
        (self.total - self.page).max(0.0)
    }

    fn part_at(&self, r: Rect, y: f32) -> Option<SbPart> {
        layout::sb_part_at(r, self.total, self.page, self.pos, y)
    }

    fn paint(&self, p: &mut Painter, r: Rect) {
        skin::scrollbar(
            p,
            r,
            skin::scroll_thumb(r, self.total, self.page, self.pos),
            self.hover,
            self.pressed,
        );
    }

    /// Returns the new position after a press at `y`.
    fn press(&mut self, r: Rect, y: f32, line: f32) -> f32 {
        let part = self.part_at(r, y);
        self.pressed = part;
        match part {
            Some(SbPart::Up) => self.pos - line,
            Some(SbPart::Down) => self.pos + line,
            Some(SbPart::Thumb) => {
                if let Some(th) = skin::scroll_thumb(r, self.total, self.page, self.pos) {
                    self.grab = y - th.t;
                }
                self.pos
            }
            Some(SbPart::Track) => {
                let th = skin::scroll_thumb(r, self.total, self.page, self.pos);
                if th.is_some_and(|th| y < th.t) {
                    self.pos - self.page
                } else {
                    self.pos + self.page
                }
            }
            None => self.pos,
        }
    }

    fn drag(&self, r: Rect, y: f32) -> f32 {
        layout::sb_drag(r, self.total, self.page, self.pos, self.grab, y)
    }
}

/// A vertical scroll bar. Emits `Scrolled(pos)` after user interaction.
pub struct ScrollBar {
    /// Shared widget state.
    pub base: WidgetBase,
    /// Distance per arrow click / wheel notch.
    pub line: f32,
    sb: SbState,
}

impl ScrollBar {
    /// A scroll bar in `rect` (15 wide).
    pub fn new(rect: Rect) -> ScrollBar {
        ScrollBar {
            base: WidgetBase::new(rect),
            line: 22.0,
            sb: SbState::default(),
        }
    }

    /// Content size, visible size and position (no event).
    pub fn set(&mut self, total: f32, page: f32, pos: f32) {
        self.sb.total = total;
        self.sb.page = page;
        self.sb.pos = pos.clamp(0.0, (total - page).max(0.0));
    }

    /// Current position.
    pub fn pos(&self) -> f32 {
        self.sb.pos
    }

    fn scroll_to(&mut self, cx: &mut Cx, p: f32) {
        let p = p.clamp(0.0, self.sb.max());
        if p != self.sb.pos {
            self.sb.pos = p;
            cx.emit(EventKind::Scrolled(p as f64));
        }
        cx.invalidate();
    }
}

impl Widget for ScrollBar {
    widget_any!();

    fn paint(&self, p: &mut Painter) {
        self.sb.paint(p, self.base.rect);
    }

    fn mouse_move(&mut self, cx: &mut Cx, _x: f32, y: f32) {
        if self.sb.pressed == Some(SbPart::Thumb) {
            let p = self.sb.drag(self.base.rect, y);
            self.scroll_to(cx, p);
            return;
        }
        let h = self.sb.part_at(self.base.rect, y);
        if h != self.sb.hover {
            self.sb.hover = h;
            cx.invalidate();
        }
    }

    fn mouse_leave(&mut self, cx: &mut Cx) {
        self.sb.hover = None;
        cx.invalidate();
    }

    fn mouse_down(&mut self, cx: &mut Cx, _x: f32, y: f32) {
        let p = self.sb.press(self.base.rect, y, self.line);
        self.scroll_to(cx, p);
    }

    fn mouse_up(&mut self, cx: &mut Cx, _x: f32, _y: f32, _inside: bool) {
        self.sb.pressed = None;
        cx.invalidate();
    }

    fn capture_lost(&mut self, cx: &mut Cx) {
        self.sb.pressed = None;
        cx.invalidate();
    }

    fn wheel(&mut self, cx: &mut Cx, notches: f32) -> bool {
        let p = self.sb.pos - notches * self.line * 3.0;
        self.scroll_to(cx, p);
        true
    }
}

// ---------------------------------------------------------------------------
// Virtual list view
// ---------------------------------------------------------------------------

/// Rows for a [`ListView`]. Only rows in view are painted.
pub trait ListModel: Any {
    /// Number of rows (group headers count as rows).
    fn len(&self) -> usize;
    /// True when there are no rows.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Height of row `i` in DIPs.
    fn height(&self, i: usize) -> f32;
    /// Paints row `i` into `r` (full row width, scroll bar excluded).
    fn paint_row(&self, p: &mut Painter, i: usize, r: Rect, s: RowState);
    /// Whether row `i` can be selected / hovered (group headers: false).
    fn selectable(&self, _i: usize) -> bool {
        true
    }
    /// For downcasting.
    fn as_any(&self) -> &dyn Any;
    /// For downcasting.
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

/// A virtual list with its own scroll bar. Emits `RowClicked(i)`,
/// `RowActivated(i)` (double click / Enter) and `Scrolled(px)`.
pub struct ListView {
    /// Shared widget state.
    pub base: WidgetBase,
    /// The selected row.
    pub selected: Option<usize>,
    /// The playing row (passed to the model as `RowState::playing`).
    pub playing: Option<usize>,
    /// Row under the pointer.
    pub hover: Option<usize>,
    model: Box<dyn ListModel>,
    tops: Vec<f32>,
    scroll: f32,
    sb: SbState,
    sb_captured: bool,
    focus_row: Option<usize>,
}

impl ListView {
    /// A list in `rect` (scroll bar included at the right).
    pub fn new(rect: Rect, model: impl ListModel) -> ListView {
        let mut lv = ListView {
            base: WidgetBase::new(rect),
            selected: None,
            playing: None,
            hover: None,
            model: Box::new(model),
            tops: Vec::new(),
            scroll: 0.0,
            sb: SbState::default(),
            sb_captured: false,
            focus_row: None,
        };
        lv.model_changed();
        lv
    }

    /// The model, downcast.
    pub fn model<M: ListModel>(&self) -> Option<&M> {
        self.model.as_any().downcast_ref()
    }

    /// The model, downcast, mutable. Call [`ListView::model_changed`] after
    /// changing row counts or heights.
    pub fn model_mut<M: ListModel>(&mut self) -> Option<&mut M> {
        self.model.as_any_mut().downcast_mut()
    }

    /// Recomputes row positions after the model changed.
    pub fn model_changed(&mut self) {
        let model = &self.model;
        layout::row_tops((0..model.len()).map(|i| model.height(i)), &mut self.tops);
        self.update_sb();
    }

    fn content_h(&self) -> f32 {
        self.tops.last().copied().unwrap_or(0.0)
    }

    fn list_rect(&self) -> Rect {
        let r = self.base.rect;
        Rect::new(r.l, r.t, r.r - skin::SB_WIDTH, r.b)
    }

    fn sb_rect(&self) -> Rect {
        let r = self.base.rect;
        Rect::new(r.r - skin::SB_WIDTH, r.t, r.r, r.b)
    }

    fn update_sb(&mut self) {
        let page = self.base.rect.h();
        self.sb.total = self.content_h();
        self.sb.page = page;
        self.scroll = layout::clamp_scroll(self.scroll, self.content_h(), page);
        self.sb.pos = self.scroll;
    }

    /// Scroll offset in DIPs.
    pub fn scroll(&self) -> f32 {
        self.scroll
    }

    /// Scrolls to an offset (no event).
    pub fn set_scroll(&mut self, y: f32) {
        self.scroll = y;
        self.update_sb();
    }

    /// The scroll-bar thumb is drawn at the position the design shows even
    /// when the content is shorter (mockup screenshots): override total.
    pub fn set_scroll_extent(&mut self, total: f32) {
        self.sb.total = total.max(self.base.rect.h());
    }

    /// The row at a client y, if any.
    pub fn row_at(&self, y: f32) -> Option<usize> {
        let cy = y - self.base.rect.t + self.scroll;
        layout::row_at(&self.tops, self.model.len(), cy)
    }

    /// Makes row `i` fully visible.
    pub fn ensure_visible(&mut self, i: usize) {
        let h = self.base.rect.h();
        if let Some(y) = layout::scroll_to_show(&self.tops, i, self.scroll, h) {
            self.set_scroll(y);
        }
    }

    fn scroll_by(&mut self, cx: &mut Cx, d: f32) {
        let before = self.scroll;
        self.set_scroll(self.scroll + d);
        if self.scroll != before {
            cx.emit(EventKind::Scrolled(self.scroll as f64));
            cx.invalidate();
        }
    }

    /// Next selectable row from `i` in direction `dir` (±1), if any.
    fn step(&self, i: usize, dir: i32) -> Option<usize> {
        let mut j = i as i64;
        loop {
            j += dir as i64;
            if j < 0 || j as usize >= self.model.len() {
                return None;
            }
            if self.model.selectable(j as usize) {
                return Some(j as usize);
            }
        }
    }
}

impl Widget for ListView {
    widget_any!();

    fn paint(&self, p: &mut Painter) {
        let lr = self.list_rect();
        p.push_clip(lr);
        let clip = p.clip().intersect(&lr);
        if !self.model.is_empty() {
            let first_y = clip.t - lr.t + self.scroll;
            let mut i = self
                .tops
                .partition_point(|&t| t <= first_y)
                .saturating_sub(1);
            while i < self.model.len() {
                let top = lr.t + self.tops[i] - self.scroll;
                if top >= clip.b {
                    break;
                }
                let r = Rect::new(lr.l, top, lr.r, top + self.model.height(i));
                let s = RowState {
                    alt: false,
                    hover: self.hover == Some(i),
                    selected: self.selected == Some(i),
                    focused: self.base.focused && self.base.show_focus && self.focus_row == Some(i),
                    playing: self.playing == Some(i),
                };
                self.model.paint_row(p, i, r, s);
                i += 1;
            }
        }
        p.pop_clip();
        self.sb.paint(p, self.sb_rect());
    }

    fn mouse_move(&mut self, cx: &mut Cx, x: f32, y: f32) {
        if self.sb_captured {
            if self.sb.pressed == Some(SbPart::Thumb) {
                let pos = self.sb.drag(self.sb_rect(), y);
                let d = pos - self.scroll;
                self.scroll_by(cx, d);
            }
            return;
        }
        let in_sb = self.sb_rect().contains(x, y);
        let sbh = if in_sb {
            self.sb.part_at(self.sb_rect(), y)
        } else {
            None
        };
        let h = if in_sb {
            None
        } else {
            self.row_at(y).filter(|&i| self.model.selectable(i))
        };
        if h != self.hover || sbh != self.sb.hover {
            self.hover = h;
            self.sb.hover = sbh;
            cx.invalidate();
        }
    }

    fn mouse_leave(&mut self, cx: &mut Cx) {
        if self.hover.take().is_some() || self.sb.hover.take().is_some() {
            cx.invalidate();
        }
    }

    fn mouse_down(&mut self, cx: &mut Cx, x: f32, y: f32) {
        if self.sb_rect().contains(x, y) {
            self.sb_captured = true;
            let pos = self.sb.press(self.sb_rect(), y, 22.0);
            let d = pos - self.scroll;
            self.scroll_by(cx, d);
            cx.invalidate();
            return;
        }
        if let Some(i) = self.row_at(y).filter(|&i| self.model.selectable(i)) {
            self.selected = Some(i);
            self.focus_row = Some(i);
            cx.emit(EventKind::RowClicked(i));
            cx.invalidate();
        }
    }

    fn double_click(&mut self, cx: &mut Cx, x: f32, y: f32) {
        if self.sb_rect().contains(x, y) {
            return self.mouse_down(cx, x, y);
        }
        if let Some(i) = self.row_at(y).filter(|&i| self.model.selectable(i)) {
            self.selected = Some(i);
            cx.emit(EventKind::RowActivated(i));
            cx.invalidate();
        }
    }

    fn mouse_up(&mut self, cx: &mut Cx, _x: f32, _y: f32, _inside: bool) {
        if self.sb_captured {
            self.sb_captured = false;
            self.sb.pressed = None;
            cx.invalidate();
        }
    }

    fn capture_lost(&mut self, cx: &mut Cx) {
        self.sb_captured = false;
        self.sb.pressed = None;
        cx.invalidate();
    }

    fn wheel(&mut self, cx: &mut Cx, notches: f32) -> bool {
        self.scroll_by(cx, -notches * 3.0 * 22.0);
        true
    }

    fn key(&mut self, cx: &mut Cx, k: Key) -> bool {
        let n = self.model.len();
        if n == 0 {
            return false;
        }
        let cur = self.focus_row.or(self.selected);
        let page_rows = (self.base.rect.h() / 22.0).floor().max(1.0) as i32;
        let next = if k.vk == VK_DOWN {
            // Nothing current: the first row that can be selected.
            cur.map_or_else(
                || (0..n).find(|&i| self.model.selectable(i)),
                |c| self.step(c, 1),
            )
        } else if k.vk == VK_UP {
            cur.and_then(|c| self.step(c, -1))
        } else if k.vk == VK_HOME {
            (0..n).find(|&i| self.model.selectable(i))
        } else if k.vk == VK_END {
            (0..n).rev().find(|&i| self.model.selectable(i))
        } else if k.vk == VK_NEXT || k.vk == VK_PRIOR {
            let dir = if k.vk == VK_NEXT { 1 } else { -1 };
            let mut c = cur.unwrap_or(0);
            for _ in 0..page_rows {
                match self.step(c, dir) {
                    Some(j) => c = j,
                    None => break,
                }
            }
            // (Nothing current and nothing selectable: row 0 is not it.)
            Some(c).filter(|&c| self.model.selectable(c))
        } else if k.vk == VK_RETURN {
            if let Some(c) = cur {
                cx.emit(EventKind::RowActivated(c));
            }
            return true;
        } else {
            return false;
        };
        if let Some(i) = next {
            self.selected = Some(i);
            self.focus_row = Some(i);
            self.ensure_visible(i);
            cx.emit(EventKind::RowClicked(i));
            cx.invalidate();
        }
        true
    }

    fn focusable(&self) -> bool {
        true
    }
}

// ---------------------------------------------------------------------------
// LCD
// ---------------------------------------------------------------------------

/// The LCD: 7-segment elapsed time · `NEXT <title> ▾` · the jumping bars
/// (if they are on) · `/ total`. Clicking NEXT emits `Clicked` (opens Up
/// next).
pub struct Lcd {
    /// Shared widget state.
    pub base: WidgetBase,
    /// Elapsed time text (`01:23`, `--:--`).
    pub elapsed: String,
    /// Up-next title (`—` when idle).
    pub next: String,
    /// Total, plain text (`/ 3:47`).
    pub total: String,
    /// The Up next popup is open (NEXT stays pressed).
    pub open: bool,
    /// Tooltip over NEXT ("Up next · N songs").
    pub next_tooltip: String,
    /// Widest the up-next title is drawn (102 in the 250-wide design; a
    /// wider LCD raises it by what it gained).
    pub next_room_max: f32,
    over_next: bool,
    /// The jumping bars and what their place was worked out for; `None` =
    /// off, and nothing of them is laid out or drawn.
    bars: Option<Bars>,
}

const LCD_PAD: f32 = 7.0;
const LCD_GAP: f32 = 7.0;
const LCD_DIGIT_H: f32 = 15.0;
const NEXT_ROOM_MAX: f32 = 102.0;
const LCD_BARS_H: f32 = 20.0;
const LCD_BARS_ROWS: usize = 7;
/// Beside the long times of a song of an hour or more, bars are left out
/// until NEXT's title has this much room, down to so many.
const NEXT_ROOM_MIN: f32 = 36.0;
const LCD_BARS_MIN: usize = 5;
/// In NEXT's box beside its label and title: borders and the gap, and ▾.
const NEXT_FRAME: f32 = 2.0 + 4.0;
const NEXT_ARROW: f32 = 4.0 + 8.0;

impl Lcd {
    /// An LCD in `rect` (26 tall).
    pub fn new(rect: Rect) -> Lcd {
        Lcd {
            base: WidgetBase::new(rect),
            elapsed: "--:--".into(),
            next: "—".into(),
            total: "/ -:--".into(),
            open: false,
            next_tooltip: String::new(),
            next_room_max: NEXT_ROOM_MAX,
            over_next: false,
            bars: None,
        }
    }

    /// Shows this many jumping bars (0 = none, and the LCD is as it was
    /// without them); fewer in a narrow LCD for a song of an hour or more,
    /// so that NEXT stays readable. Call it again after changing
    /// `base.rect` or `total`: it puts them in their place, which they keep
    /// whether or not anything plays.
    pub fn set_bars(&mut self, n: usize) {
        if n == 0 {
            self.bars = None;
            return;
        }
        let r = self.base.rect;
        // A total of up to 9:59 takes the same room as none at all, so the
        // bars stand still from song to song.
        let total = gfx::measure(&self.total, &Self::total_style()).0;
        let least = gfx::measure("/ 0:00", &Self::total_style()).0;
        let right = r.r - 1.0 - LCD_PAD - total.max(least) - LCD_GAP;
        // Not by the elapsed time as it is now, but by the longest it gets:
        // the bars stay as they are for all of the song.
        let longest = self.total.trim_start_matches("/ ");
        let n = if longest.matches(':').count() > 1 {
            let (x0, label_w) = Self::next_left(r, longest);
            let next_w = label_w + NEXT_FRAME + NEXT_ROOM_MIN + NEXT_ARROW + LCD_GAP;
            bars::fitting(right - x0 - next_w, n).max(LCD_BARS_MIN.min(n))
        } else {
            n
        };
        let top = r.cy() - LCD_BARS_H / 2.0;
        let place = Rect::new(right - bars::width(n), top, right, top + LCD_BARS_H);
        match &mut self.bars {
            Some(b) => b.place(place, n),
            None => self.bars = Some(Bars::new(place, n, LCD_BARS_ROWS)),
        }
    }

    /// The jumping bars, if they are on.
    pub fn bars(&self) -> Option<&Bars> {
        self.bars.as_ref()
    }

    /// The jumping bars, to set their levels. What has to be repainted then
    /// is what [`Bars::set`] returns, not the whole LCD: use
    /// `Ui::update_quiet`.
    pub fn bars_mut(&mut self) -> Option<&mut Bars> {
        self.bars.as_mut()
    }

    fn label_style() -> TextStyle {
        TextStyle::role(Font::LcdLabel).no_ellipsis()
    }

    fn title_style() -> TextStyle {
        TextStyle::role(Font::LcdNext)
    }

    fn total_style() -> TextStyle {
        TextStyle::role(Font::LcdTotal).no_ellipsis().right()
    }

    /// Where NEXT begins after `elapsed`, and the width of its label.
    fn next_left(r: Rect, elapsed: &str) -> (f32, f32) {
        let x0 = r.l + 1.0 + LCD_PAD + seg7::width_for_height(elapsed, LCD_DIGIT_H) + LCD_GAP;
        (x0, gfx::measure("NEXT", &Self::label_style()).0)
    }

    /// (NEXT box, title width) for the current texts.
    fn next_box(&self) -> (Rect, f32) {
        let r = self.base.rect;
        let (x0, label_w) = Self::next_left(r, &self.elapsed);
        let total_w = gfx::measure(&self.total, &Self::total_style()).0;
        let total_l = match &self.bars {
            Some(b) => b.rect().l,
            None => r.r - 1.0 - LCD_PAD - total_w,
        };
        let title_w = gfx::measure(&self.next, &Self::title_style()).0;
        // CSS: margin 0 -4px, 1px border, padding 0 4px, so the content
        // starts 1 right of the flex position and the box takes content + 2.
        // content: label · 4 · title · 4 · ▾(7, margin 1); a disabled LCD
        // (nothing loaded) has no ▾.
        let arrow = if self.base.enabled { NEXT_ARROW } else { 0.0 };
        let room = (total_l - LCD_GAP - x0 - label_w - NEXT_FRAME - arrow).max(0.0);
        let title = title_w.min(room).min(self.next_room_max);
        let content = label_w + 4.0 + title + arrow;
        let cy = r.cy();
        (
            Rect::new(
                x0 - 4.0,
                (cy - 10.0).round(),
                x0 + content + 6.0,
                (cy - 10.0).round() + 20.0,
            ),
            title,
        )
    }
}

impl Widget for Lcd {
    widget_any!();

    fn paint(&self, p: &mut Painter) {
        let t = p.theme;
        let r = self.base.rect;
        skin::lcd_panel(p, r);
        if let Some(b) = &self.bars {
            b.paint(p);
            // Between a step of the bars and the texts beside them is more
            // than a pixel's margin: nothing else to lay out for it.
            let (c, a) = (p.clip(), b.rect().inflate(2.5, 6.0));
            if c.l >= a.l && c.r <= a.r && c.t >= a.t && c.b <= a.b {
                return;
            }
        }
        let inner_t = r.t + 1.0;
        let inner_h = r.h() - 2.0;
        let sy = inner_t + (inner_h - LCD_DIGIT_H) / 2.0;
        skin::seven_seg(
            p,
            r.l + 1.0 + LCD_PAD,
            sy.round(),
            LCD_DIGIT_H,
            &self.elapsed,
            t.c(C::LcdSegOn),
            t.c(C::LcdSegOff),
        );
        let (nb, title_w) = self.next_box();
        if self.open {
            skin::lcd_next_frame(p, nb, true);
        } else if self.over_next && self.base.hovered {
            skin::lcd_next_frame(p, nb, false);
        }
        let dy = if self.open { 1.0 } else { 0.0 };
        let mut x = nb.l + 5.0;
        let cy = nb.cy() + dy;
        let label = Self::label_style();
        let lw = gfx::measure("NEXT", &label).0;
        p.text(
            "NEXT",
            Rect::new(x, cy - 6.0 + 0.5, x + lw + 2.0, cy + 6.0 + 0.5),
            &label,
            t.c(C::LcdLabel),
        );
        x += lw + 4.0;
        p.text(
            &self.next,
            Rect::new(x, cy - 8.0, x + title_w, cy + 8.0),
            &Self::title_style(),
            t.c(C::LcdText),
        );
        x += title_w + 4.0 + 1.0;
        if self.base.enabled {
            icons::draw(
                p,
                Icon::DropDown,
                Rect::xywh(x, (cy - 2.0).round(), 7.0, 4.0),
                t.c(C::LcdLabel),
            );
        }
        let ts = Self::total_style();
        p.text(
            &self.total,
            Rect::new(nb.r, r.cy() - 8.0, r.r - 1.0 - LCD_PAD, r.cy() + 8.0),
            &ts,
            t.c(C::LcdTotal),
        );
    }

    fn hit_test(&self, x: f32, y: f32) -> bool {
        self.base.rect.contains(x, y) && self.next_box().0.contains(x, y)
    }

    fn mouse_move(&mut self, cx: &mut Cx, x: f32, y: f32) {
        let over = self.next_box().0.contains(x, y);
        if over != self.over_next {
            self.over_next = over;
            cx.invalidate();
        }
    }

    fn mouse_leave(&mut self, cx: &mut Cx) {
        self.over_next = false;
        cx.invalidate();
    }

    fn mouse_up(&mut self, cx: &mut Cx, x: f32, y: f32, inside: bool) {
        if inside && self.next_box().0.contains(x, y) {
            cx.emit(EventKind::Clicked);
        }
    }

    fn tooltip(&self) -> Option<String> {
        (self.over_next && !self.next_tooltip.is_empty()).then(|| self.next_tooltip.clone())
    }
}

// ---------------------------------------------------------------------------
// Slim lyric line
// ---------------------------------------------------------------------------

/// What the slim lyric line shows.
#[derive(Clone, Debug, PartialEq)]
pub enum LyricLineMode {
    /// The current lyric line (karaoke) and its translation.
    Lyric {
        /// Original line.
        line: String,
        /// Translation ("" = none).
        translation: String,
        /// Sung fraction 0..=1.
        sung: f32,
    },
    /// While the Lyrics view is open: "Playing from <b>playlist</b> · n of N".
    From {
        /// "Playing from ".
        pre: String,
        /// Playlist name (bold).
        playlist: String,
        /// The rest, e.g. " · 2 of 13".
        rest: String,
    },
    /// No .lrc file for this song.
    NoLyrics(String),
    /// Something is wrong with the sound: says so, not clickable.
    NoSound(String),
    /// Nothing playing: hidden.
    Hidden,
}

/// The slim karaoke lyric line under the cover. Emits `Clicked`.
pub struct LyricLine {
    /// Shared widget state.
    pub base: WidgetBase,
    /// What to show.
    pub mode: LyricLineMode,
    /// What the last [`Widget::changed_area`] call saw, to tell a sweep
    /// step (only `sung` differs) from any other change.
    shown: Option<ShownLyric>,
}

struct ShownLyric {
    rect: Rect,
    line: String,
    translation: String,
    sung: f32,
}

impl LyricLine {
    /// A lyric line in `rect` (22 tall).
    pub fn new(rect: Rect) -> LyricLine {
        let mut base = WidgetBase::new(rect);
        base.tooltip = "Show full lyrics".into();
        LyricLine {
            base,
            mode: LyricLineMode::Hidden,
            shown: None,
        }
    }

    fn karaoke_style() -> TextStyle {
        TextStyle::role(Font::LyricLine).no_ellipsis()
    }

    /// Left edge of the lyric text.
    fn text_left(&self) -> f32 {
        self.base.rect.l + 1.0 + 9.0
    }
}

impl Widget for LyricLine {
    widget_any!();

    fn paint(&self, p: &mut Painter) {
        let t = p.theme;
        let r = self.base.rect;
        let clickable = !matches!(
            self.mode,
            LyricLineMode::From { .. } | LyricLineMode::NoSound(_) | LyricLineMode::Hidden
        );
        let bar_on = matches!(self.mode, LyricLineMode::Lyric { .. });
        if self.mode == LyricLineMode::Hidden {
            return;
        }
        skin::lyric_line_frame(p, r, self.base.hovered && clickable, bar_on);
        let text_l = self.text_left();
        let text_r = r.r - 1.0 - 6.0;
        let (top, bottom) = (r.t + 1.0, r.b - 1.0);
        let drop = t.c(C::TextDrop);
        p.push_clip(Rect::new(r.l + 3.0, top, r.r - 1.0, bottom));
        match &self.mode {
            LyricLineMode::Lyric {
                line,
                translation,
                sung,
            } => {
                let st = Self::karaoke_style();
                let w = skin::karaoke(
                    p,
                    line,
                    Rect::new(text_l, top, text_r, bottom),
                    &st,
                    t.c(C::LyricLineText),
                    t.c(C::KaraokeSung),
                    *sung,
                    drop,
                );
                if !translation.is_empty() {
                    let tl = text_l + w.ceil() + 8.0;
                    p.text_drop(
                        translation,
                        Rect::new(tl, top, text_r, bottom),
                        &TextStyle::role(Font::LyricLineTranslation),
                        t.c(C::LyricLineTr),
                        drop,
                    );
                }
            }
            LyricLineMode::From {
                pre,
                playlist,
                rest,
            } => {
                let st = TextStyle::new(12.0).no_ellipsis();
                let w1 = gfx::measure(pre, &st).0;
                p.text_drop(
                    pre,
                    Rect::new(text_l, top, text_r, bottom),
                    &st,
                    t.c(C::LyricLineTr),
                    drop,
                );
                let bold = st.bold();
                let w2 = gfx::measure(playlist, &bold).0;
                p.text_drop(
                    playlist,
                    Rect::new(text_l + w1, top, text_r, bottom),
                    &bold,
                    t.c(C::LyricLineText),
                    drop,
                );
                p.text_drop(
                    rest,
                    Rect::new(text_l + w1 + w2, top, text_r, bottom),
                    &TextStyle::new(12.0),
                    t.c(C::LyricLineTr),
                    drop,
                );
            }
            LyricLineMode::NoLyrics(msg) | LyricLineMode::NoSound(msg) => {
                let (icon, colour) = match &self.mode {
                    LyricLineMode::NoSound(_) => (Icon::SpeakerMuted, t.c(C::Speaker)),
                    _ => (Icon::LyricsDim, Rgba::WHITE),
                };
                icons::draw(
                    p,
                    icon,
                    Rect::xywh(text_l, r.cy() - 8.0, 16.0, 16.0),
                    colour,
                );
                p.text_drop(
                    msg,
                    Rect::new(text_l + 22.0, top, text_r, bottom),
                    &TextStyle::new(12.0),
                    t.c(C::LyricLineTr),
                    drop,
                );
            }
            LyricLineMode::Hidden => {}
        }
        p.pop_clip();
    }

    fn hit_test(&self, x: f32, y: f32) -> bool {
        !matches!(
            self.mode,
            LyricLineMode::From { .. } | LyricLineMode::NoSound(_) | LyricLineMode::Hidden
        ) && self.base.rect.contains(x, y)
    }

    /// A sweep step repaints only the strip the sung edge crossed (the
    /// sweep runs at the frame rate; the whole line is 30 times the work).
    fn changed_area(&mut self) -> Option<Rect> {
        let LyricLineMode::Lyric {
            line,
            translation,
            sung,
        } = &self.mode
        else {
            self.shown = None;
            return None;
        };
        let r = self.base.rect;
        match &mut self.shown {
            Some(s) if s.rect == r && s.line == *line && s.translation == *translation => {
                let before = std::mem::replace(&mut s.sung, *sung);
                // Between where `skin::karaoke` cut the sung colour and
                // where it cuts it now.
                let w = gfx::measure(line, &Self::karaoke_style()).0;
                let l = self.text_left();
                Some(layout::sweep_strip(r, l, w, before, *sung))
            }
            shown => {
                let s = shown.get_or_insert_with(|| ShownLyric {
                    rect: r,
                    line: String::new(),
                    translation: String::new(),
                    sung: 0.0,
                });
                s.rect = r;
                s.line.clone_from(line);
                s.translation.clone_from(translation);
                s.sung = *sung;
                None
            }
        }
    }

    fn mouse_up(&mut self, cx: &mut Cx, _x: f32, _y: f32, inside: bool) {
        if inside {
            cx.emit(EventKind::Clicked);
        }
    }
}

// ---------------------------------------------------------------------------
// Search field and playlist picker
// ---------------------------------------------------------------------------

/// The search field frame with the magnifier and its placeholder. Typing
/// goes to a native EDIT the app places over [`SearchBox::edit_rect`] (IME).
/// With text in it there is a × at its end: `Custom(`[`SEARCH_CLEAR`]`)`.
pub struct SearchBox {
    /// Shared widget state.
    pub base: WidgetBase,
    /// Placeholder ("Search in Chill 放松").
    pub placeholder: String,
    /// Current text ("" shows the placeholder).
    pub text: String,
    /// The EDIT has focus (blue border).
    pub focused_edit: bool,
    /// The tooltip of the ×.
    pub clear_tip: String,
    /// The pointer is on the ×.
    on_clear: bool,
}

/// Event of a search field's ×.
pub const SEARCH_CLEAR: u32 = 1;

/// Where the × of a search field is (its hover box).
pub(crate) fn clear_box(field: Rect) -> Rect {
    Rect::xywh(field.r - 19.0, (field.cy() - 8.0).round(), 16.0, 16.0)
}

/// Draws that ×.
pub(crate) fn draw_clear(p: &mut Painter, field: Rect, hover: bool) {
    let b = clear_box(field);
    let t = p.theme;
    if hover {
        p.fill_round(b, 2.0, t.c(C::Text).with_alpha(0.12));
    }
    let color = t.c(if hover { C::Text } else { C::Text2 });
    let cross = Rect::xywh(b.l + 4.0, b.t + 4.0, 8.0, 8.0);
    icons::draw(p, Icon::Remove, cross, color);
}

impl SearchBox {
    /// A search field in `rect` (22 tall).
    pub fn new(rect: Rect, placeholder: &str) -> SearchBox {
        SearchBox {
            base: WidgetBase::new(rect),
            placeholder: placeholder.into(),
            text: String::new(),
            focused_edit: false,
            clear_tip: String::new(),
            on_clear: false,
        }
    }

    fn at_clear(&self, x: f32, y: f32) -> bool {
        !self.text.is_empty() && self.base.enabled && clear_box(self.base.rect).contains(x, y)
    }

    /// Where the native EDIT goes (DIPs): it leaves the × free.
    pub fn edit_rect(&self) -> Rect {
        let r = self.base.rect;
        Rect::new(
            r.l + 1.0 + 6.0 + 14.0 + 5.0,
            r.t + 3.0,
            r.r - 21.0,
            r.b - 3.0,
        )
    }
}

impl Widget for SearchBox {
    widget_any!();

    fn paint(&self, p: &mut Painter) {
        let t = p.theme;
        let r = self.base.rect;
        skin::field(p, r, self.focused_edit, 2.0);
        let dis = !self.base.enabled;
        let x = r.l + 1.0 + 6.0;
        icons::draw(
            p,
            Icon::Search,
            Rect::xywh(x, (r.cy() - 7.0).round(), 14.0, 14.0),
            if dis { t.c(C::Text3) } else { t.c(C::Text2) },
        );
        let tr = Rect::new(x + 19.0, r.t + 1.0, r.r - 7.0, r.b - 1.0);
        let st = TextStyle::role(Font::SearchPlaceholder);
        if self.text.is_empty() {
            if self.focused_edit {
                // The EDIT lies over it, but ends before the ×: a long
                // placeholder would look out behind it.
                return;
            }
            p.text(
                &self.placeholder,
                tr,
                &st,
                if dis {
                    t.c(C::Text3)
                } else {
                    t.c(C::Placeholder)
                },
            );
        } else {
            let tr = Rect::new(tr.l, tr.t, clear_box(r).l - 2.0, tr.b);
            p.text(&self.text, tr, &st, t.c(C::Text));
            draw_clear(p, r, self.on_clear);
        }
    }

    fn mouse_move(&mut self, cx: &mut Cx, x: f32, y: f32) {
        let on = self.at_clear(x, y);
        if std::mem::replace(&mut self.on_clear, on) != on {
            cx.invalidate();
            cx.tooltip_changed();
        }
    }

    fn mouse_leave(&mut self, cx: &mut Cx) {
        if std::mem::take(&mut self.on_clear) {
            cx.invalidate();
        }
    }

    fn mouse_up(&mut self, cx: &mut Cx, x: f32, y: f32, inside: bool) {
        if inside {
            cx.emit(if self.at_clear(x, y) {
                EventKind::Custom(SEARCH_CLEAR)
            } else {
                EventKind::Clicked
            });
        }
    }

    fn tooltip(&self) -> Option<String> {
        Some(if self.on_clear && !self.text.is_empty() {
            self.clear_tip.clone()
        } else {
            self.base.tooltip.clone()
        })
        .filter(|t| !t.is_empty())
    }
}

/// The playlist picker: a combo with the playlist icon, the name, the note
/// mark when this playlist is playing and the ▾ box. Emits `Clicked`.
pub struct Combo {
    /// Shared widget state.
    pub base: WidgetBase,
    /// The icon before it.
    pub icon: Icon,
    /// Shown name.
    pub text: String,
    /// The shown playlist is the one playing (accent note mark).
    pub playing: bool,
    /// The drop-down is open (arrow box pressed).
    pub open: bool,
}

impl Combo {
    /// A picker in `rect` (22 tall).
    pub fn new(rect: Rect, text: &str) -> Combo {
        let mut base = WidgetBase::new(rect);
        base.tooltip = "Choose a playlist (or New playlist…)".into();
        Combo {
            base,
            icon: Icon::Playlist,
            text: text.into(),
            playing: false,
            open: false,
        }
    }
}

impl Widget for Combo {
    widget_any!();

    fn paint(&self, p: &mut Painter) {
        let t = p.theme;
        let r = self.base.rect;
        skin::field(p, r, false, 1.0);
        let arrow = Rect::new(r.r - 1.0 - 18.0, r.t + 1.0, r.r - 1.0, r.b - 1.0);
        skin::combo_arrow(p, arrow, self.open || self.base.pressed, self.base.hovered);
        let dis = !self.base.enabled;
        let mut x = r.l + 1.0 + 5.0;
        icons::draw(
            p,
            self.icon,
            Rect::xywh(x, (r.cy() - 7.0).round(), 14.0, 14.0),
            Rgba::WHITE,
        );
        x += 14.0 + 4.0;
        let mut right = arrow.l - 4.0;
        if self.playing {
            right -= 10.0 - 1.0;
            icons::draw(
                p,
                Icon::NoteMark,
                Rect::xywh(right, (r.cy() - 6.0).round(), 10.0, 12.0),
                t.c(C::PlayingText),
            );
            right -= 4.0;
        }
        if right - x < 16.0 {
            return;
        }
        p.text(
            &self.text,
            Rect::new(x, r.t + 1.0, right, r.b - 1.0),
            &TextStyle::new(12.0),
            if dis { t.c(C::Text3) } else { t.c(C::Text) },
        );
    }

    fn mouse_up(&mut self, cx: &mut Cx, _x: f32, _y: f32, inside: bool) {
        if inside {
            cx.emit(EventKind::Clicked);
        }
    }

    fn key(&mut self, cx: &mut Cx, k: Key) -> bool {
        if activate_key(k) || (k.alt && k.vk == VK_DOWN) {
            cx.emit(EventKind::Clicked);
            return true;
        }
        false
    }

    fn focusable(&self) -> bool {
        true
    }
}

/// A frameless icon button (the speaker: click = mute). Emits `Clicked`;
/// the wheel emits `Changed { value: ±notches, dragging: false }`.
pub struct IconButton {
    /// Shared widget state.
    pub base: WidgetBase,
    /// The icon.
    pub icon: Icon,
    /// Glyph colour role.
    pub color: C,
}

impl IconButton {
    /// An icon button.
    pub fn new(rect: Rect, icon: Icon, color: C) -> IconButton {
        IconButton {
            base: WidgetBase::new(rect),
            icon,
            color,
        }
    }
}

impl Widget for IconButton {
    widget_any!();

    fn paint(&self, p: &mut Painter) {
        let t = p.theme;
        let r = self.base.rect;
        let (w, h) = self.icon.size();
        let dy = if self.base.pressed && self.base.hovered {
            1.0
        } else {
            0.0
        };
        icons::draw(
            p,
            self.icon,
            Rect::xywh(
                (r.cx() - w / 2.0).round(),
                (r.cy() - h / 2.0).round() + dy,
                w,
                h,
            ),
            t.c(self.color),
        );
    }

    fn mouse_up(&mut self, cx: &mut Cx, _x: f32, _y: f32, inside: bool) {
        if inside {
            cx.emit(EventKind::Clicked);
        }
    }

    fn wheel(&mut self, cx: &mut Cx, notches: f32) -> bool {
        cx.emit(EventKind::Changed {
            value: notches,
            dragging: false,
        });
        true
    }
}

#[cfg(test)]
#[path = "widgets_tests.rs"]
mod tests;
