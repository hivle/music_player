//! The time the sleep timer stops the music at: the hour and the minute on
//! the player's display, turned like dials (arrows, wheel, drag or keys).
//! [`ClockBody`] is a popup's content (`popup.rs` owns the window); it only
//! draws and answers with a [`Turned`].

use wp_ui::geom::Rect;
use wp_ui::gfx::TextStyle;
use wp_ui::icons::{self, Icon};
use wp_ui::keys::{VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP};
use wp_ui::paint::Painter;
use wp_ui::seg7;
use wp_ui::skin::{self, State};
use wp_ui::theme::{Font, C, G};
use wp_ui::widget::Key;

use super::text::{self, tr};
use crate::app::Sleep;

const W: f32 = 208.0;
const PAD: f32 = 3.0;
const HEAD_B: f32 = PAD + 22.0;
const LEFT: f32 = PAD + 8.0;
/// The display, with an arrow above and below each number.
const LCD_T: f32 = HEAD_B + 8.0;
const LCD_H: f32 = 86.0;
const DIGIT_H: f32 = 34.0;
const ARROW_H: f32 = 20.0;
const LINE_T: f32 = LCD_T + LCD_H + 5.0;
const BUTTONS_T: f32 = LINE_T + 18.0 + 6.0;
const H: f32 = BUTTONS_T + 24.0 + 8.0 + PAD;

/// Minutes of a day; and how far a notch turns the minutes.
const DAY: i32 = 24 * 60;
const STEP: i32 = 5;
/// The way of the pointer for a notch.
const NOTCH: f32 = 9.0;

/// What takes the keyboard, in Tab order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    Hour,
    Minute,
    Ok,
    Cancel,
}

/// What the pointer can be on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Spot {
    /// The arrow above a number, or below it.
    Arrow(Part, bool),
    /// A number.
    Dial(Part),
    /// "OK" or "Cancel".
    Button(Part),
}

/// What a click or key means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Turned {
    /// The key is not for this.
    Unused,
    /// Draw again.
    Stay,
    Cancel,
    /// This time (Unix seconds).
    Set(i64),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ClockBody {
    /// The minute of the day.
    minute: i32,
    /// When that is next (Unix seconds), seen from when it was chosen: it
    /// may come while the box is open.
    time: i64,
    focus: Part,
    /// A key moved the focus: show it on the buttons too.
    keys: bool,
    hover: Option<Spot>,
    down: Option<Spot>,
    /// A number is dragged: from here, and the minute it had.
    drag: Option<(f32, i32)>,
    /// Part of a notch that the wheel still owes.
    wheel: f32,
    /// The minutes left when last looked at.
    shown: u64,
}

impl ClockBody {
    /// Shows the time that is set, or offers one.
    pub fn new(now: Option<Sleep>) -> ClockBody {
        let set = now.and_then(|t| t.minute_of_day());
        let minute = set.unwrap_or_else(Sleep::offered_minute);
        ClockBody {
            minute: minute as i32,
            time: Sleep::next_clock(minute),
            focus: Part::Hour,
            keys: false,
            hover: None,
            down: None,
            drag: None,
            wheel: 0.0,
            shown: 0,
        }
    }

    pub fn size(&self) -> (f32, f32) {
        (W, H)
    }

    /// The time as the display shows it.
    fn text(&self) -> String {
        format!("{:02}:{:02}", self.minute / 60, self.minute % 60)
    }

    /// A dial with its arrows: the left or right half of the display.
    fn column(part: Part) -> Rect {
        let half = 54.0;
        let l = if part == Part::Hour {
            W / 2.0 - half
        } else {
            W / 2.0
        };
        Rect::xywh(l, LCD_T, half, LCD_H)
    }

    fn arrow(part: Part, up: bool) -> Rect {
        let c = Self::column(part);
        let t = if up { c.t + 3.0 } else { c.b - 3.0 - ARROW_H };
        Rect::new(c.l + 6.0, t, c.r - 6.0, t + ARROW_H)
    }

    fn button(part: Part) -> Rect {
        let cancel = Rect::xywh(W - LEFT - 72.0, BUTTONS_T, 72.0, 24.0);
        if part == Part::Cancel {
            cancel
        } else {
            cancel.offset(-78.0, 0.0)
        }
    }

    fn at(x: f32, y: f32) -> Option<Spot> {
        for part in [Part::Hour, Part::Minute] {
            for up in [true, false] {
                if Self::arrow(part, up).contains(x, y) {
                    return Some(Spot::Arrow(part, up));
                }
            }
            if Self::column(part).contains(x, y) {
                return Some(Spot::Dial(part));
            }
        }
        [Part::Ok, Part::Cancel]
            .into_iter()
            .find(|&p| Self::button(p).contains(x, y))
            .map(Spot::Button)
    }

    /// Turns a dial; the minutes take the hour with them.
    fn turn(&mut self, part: Part, notches: i32) {
        self.show(turned(self.minute, part, notches));
    }

    /// Shows another minute. True if it was another.
    fn show(&mut self, minute: i32) -> bool {
        let other = self.minute != minute;
        if other {
            self.minute = minute;
            self.time = Sleep::next_clock(minute as u32);
        }
        other
    }

    /// The minutes until then.
    fn wait(&self) -> u64 {
        Sleep::Clock(self.time).minutes_left().unwrap_or(0)
    }

    /// Time went by. True if it shows.
    pub fn passed(&mut self) -> bool {
        let now = self.wait();
        std::mem::replace(&mut self.shown, now) != now
    }

    pub fn moved(&mut self, x: f32, y: f32) -> bool {
        if let (Some((from, minute)), Some(Spot::Dial(part))) = (self.drag, self.down) {
            let to = turned(minute, part, ((from - y) / NOTCH) as i32);
            return self.show(to);
        }
        let at = Self::at(x, y);
        std::mem::replace(&mut self.hover, at) != at
    }

    pub fn left(&mut self) {
        self.hover = None;
    }

    pub fn press_at(&mut self, x: f32, y: f32) {
        self.down = Self::at(x, y);
        self.keys = false;
        match self.down {
            Some(Spot::Arrow(part, up)) => {
                self.focus = part;
                self.turn(part, if up { 1 } else { -1 });
            }
            Some(Spot::Dial(part)) => {
                self.focus = part;
                self.drag = Some((y, self.minute));
            }
            _ => {}
        }
    }

    pub fn release_at(&mut self, x: f32, y: f32) -> Turned {
        self.drag = None;
        let at = Self::at(x, y);
        self.hover = at;
        match self.down.take() {
            Some(Spot::Button(part)) if at == Some(Spot::Button(part)) => self.press(part),
            _ => Turned::Stay,
        }
    }

    /// The wheel turned over a number (+1 = away from the user): later.
    pub fn wheel(&mut self, x: f32, notches: f32) {
        let part = if x < W / 2.0 {
            Part::Hour
        } else {
            Part::Minute
        };
        let all = self.wheel + notches;
        self.wheel = all.fract();
        self.focus = part;
        self.turn(part, all.trunc() as i32);
    }

    fn press(&self, part: Part) -> Turned {
        match part {
            Part::Cancel => Turned::Cancel,
            _ => Turned::Set(self.time),
        }
    }

    pub fn key(&mut self, k: Key) -> Turned {
        use Part::*;
        if k.alt || k.ctrl {
            return Turned::Unused;
        }
        let dial = matches!(self.focus, Hour | Minute);
        let all = [Hour, Minute, Ok, Cancel];
        let step = |by: usize| {
            let i = all.iter().position(|&p| p == self.focus).unwrap_or(0);
            all[(i + by) % all.len()]
        };
        match k.vk {
            VK_ESCAPE => return Turned::Cancel,
            VK_TAB | VK_RIGHT if k.vk == VK_RIGHT || !k.shift => self.focus = step(1),
            VK_TAB | VK_LEFT => self.focus = step(all.len() - 1),
            VK_UP if dial => self.turn(self.focus, 1),
            VK_DOWN if dial => self.turn(self.focus, -1),
            VK_RETURN | VK_SPACE if k.repeat => {}
            VK_RETURN => return self.press(self.focus),
            VK_SPACE if !dial => return self.press(self.focus),
            _ => return Turned::Unused,
        }
        self.keys = true;
        Turned::Stay
    }

    pub fn paint(&self, p: &mut Painter) {
        let t = p.theme;
        skin::menu_body(p, Rect::new(0.0, 0.0, W, H), true, false);
        let head = Rect::new(PAD, PAD, W - PAD, HEAD_B);
        p.fill_rect(head, t.g(G::MenuHead));
        p.hline(head.l, head.r, head.b - 1.0, t.c(C::MenuGutterDark));
        p.text_drop(
            tr("Stop the music at", "停止播放的时间"),
            Rect::new(head.l + 8.0, head.t, head.r - 6.0, head.b - 1.0),
            &TextStyle::role(Font::MenuHeader),
            t.c(C::MenuHeadText),
            t.c(C::TextDrop),
        );
        skin::lcd_panel(p, Rect::new(LEFT, LCD_T, W - LEFT, LCD_T + LCD_H));
        for part in [Part::Hour, Part::Minute] {
            for up in [true, false] {
                let r = Self::arrow(part, up);
                let spot = Some(Spot::Arrow(part, up));
                if self.hover == spot {
                    skin::lcd_next_frame(p, r, self.down == spot);
                }
                let icon = if up { Icon::ScrollUp } else { Icon::ScrollDown };
                let lit = self.hover == spot || self.focus == part;
                let color = t.c(if lit { C::LcdText } else { C::LcdLabel });
                icons::draw(p, icon, r.centered(9.0, 9.0), color);
            }
        }
        let time = self.text();
        let w = seg7::width_for_height(&time, DIGIT_H);
        skin::seven_seg(
            p,
            ((W - w) / 2.0).round(),
            LCD_T + (LCD_H - DIGIT_H) / 2.0,
            DIGIT_H,
            &time,
            t.c(C::LcdSegOn),
            t.c(C::LcdSegOff),
        );
        // How long that is: 7:00 is in the morning.
        p.text(
            &wait_text(self.wait()),
            Rect::new(LEFT, LINE_T, W - LEFT, LINE_T + 18.0),
            &TextStyle::role(Font::MenuItem).center(),
            t.c(C::MenuText),
        );
        for (part, label) in [
            (Part::Ok, tr("OK", "确定")),
            (Part::Cancel, tr("Cancel", "取消")),
        ] {
            let r = Self::button(part);
            let spot = Some(Spot::Button(part));
            let st = match (self.hover == spot, self.down) {
                (true, down) if down == spot => State::Pressed,
                (true, None) => State::Hover,
                _ => State::Normal,
            };
            let (fg, dy) = skin::push_button(p, r, st, false, false, part == Part::Ok);
            p.text_drop(
                label,
                r.offset(0.0, dy),
                &TextStyle::role(Font::Button).center(),
                fg,
                t.c(C::TextDrop),
            );
            if self.keys && self.focus == part {
                skin::focus_ring(p, r, 3.0, false);
            }
        }
    }
}

/// `minute` of the day after the dial of `part` was turned.
fn turned(minute: i32, part: Part, notches: i32) -> i32 {
    let by = if part == Part::Minute { STEP } else { 60 };
    (minute + notches * by).rem_euclid(DAY)
}

/// "in 1 h 20 min"
fn wait_text(minutes: u64) -> String {
    let (h, m) = (minutes / 60, minutes % 60);
    let zh = text::is_chinese();
    let (hour, min) = if zh {
        ("小时", "分钟")
    } else {
        (" h", " min")
    };
    let parts: Vec<String> = [(h, hour), (m, min)]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, unit)| format!("{n}{unit}"))
        .collect();
    if zh {
        format!("{}后", parts.concat())
    } else {
        format!("in {}", parts.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minute: i32) -> ClockBody {
        let mut b = ClockBody::new(None);
        b.show(minute);
        b
    }

    fn middle(r: Rect) -> (f32, f32) {
        ((r.l + r.r) / 2.0, (r.t + r.b) / 2.0)
    }

    fn plain(vk: u16) -> Key {
        Key {
            vk,
            ctrl: false,
            shift: false,
            alt: false,
            repeat: false,
        }
    }

    fn key(b: &mut ClockBody, vk: u16) -> Turned {
        b.key(plain(vk))
    }

    #[test]
    fn the_dials_turn_with_arrows_wheel_and_drag() {
        let mut b = at(23 * 60 + 50);
        let click = |b: &mut ClockBody, r: Rect| {
            let (x, y) = middle(r);
            b.press_at(x, y);
            b.release_at(x, y)
        };
        // The minutes take the hour along, around midnight too.
        for want in ["23:55", "00:00", "00:05"] {
            assert_eq!(
                click(&mut b, ClockBody::arrow(Part::Minute, true)),
                Turned::Stay
            );
            assert_eq!(b.text(), want);
        }
        click(&mut b, ClockBody::arrow(Part::Hour, false));
        assert_eq!(b.text(), "23:05");
        // The wheel: the dial under the pointer; parts of a notch add up.
        b.wheel(10.0, 1.0);
        assert_eq!(b.text(), "00:05");
        b.wheel(W - 10.0, -0.5);
        assert_eq!(b.text(), "00:05");
        b.wheel(W - 10.0, -0.5);
        assert_eq!(b.text(), "00:00");
        // Dragged up: later; back again: as it was.
        let (x, y) = middle(ClockBody::column(Part::Hour));
        b.press_at(x, y);
        assert!(b.moved(x, y - 2.0 * NOTCH));
        assert_eq!(b.text(), "02:00");
        assert!(!b.moved(x, y - 2.0 * NOTCH - 1.0));
        b.moved(x, y + NOTCH);
        assert_eq!(b.text(), "23:00");
        b.moved(x, y);
        assert_eq!(b.release_at(x, y), Turned::Stay);
        assert_eq!(b.text(), "00:00");
        b.moved(x, y - 50.0);
        assert_eq!(b.text(), "00:00", "let go");
        // The buttons: where the press began.
        let ok = ClockBody::button(Part::Ok);
        assert_eq!(click(&mut b, ok), Turned::Set(Sleep::next_clock(0)));
        let cancel = ClockBody::button(Part::Cancel);
        assert_eq!(click(&mut b, cancel), Turned::Cancel);
        b.press_at(middle(ok).0, middle(ok).1);
        let (x, y) = middle(cancel);
        assert_eq!(b.release_at(x, y), Turned::Stay);
    }

    #[test]
    fn the_dials_turn_with_keys() {
        let mut b = at(7 * 60 + 58);
        assert_eq!(key(&mut b, VK_UP), Turned::Stay);
        key(&mut b, VK_RIGHT);
        key(&mut b, VK_DOWN);
        assert_eq!(b.text(), "08:53");
        assert_eq!(
            key(&mut b, VK_RETURN),
            Turned::Set(Sleep::next_clock(8 * 60 + 53))
        );
        key(&mut b, VK_TAB);
        assert_eq!((b.focus, key(&mut b, VK_UP)), (Part::Ok, Turned::Unused));
        assert_eq!(
            key(&mut b, VK_SPACE),
            Turned::Set(Sleep::next_clock(8 * 60 + 53))
        );
        key(&mut b, VK_TAB);
        assert_eq!(key(&mut b, VK_RETURN), Turned::Cancel);
        key(&mut b, VK_TAB);
        assert_eq!(b.focus, Part::Hour);
        let back = Key {
            shift: true,
            ..plain(VK_TAB)
        };
        b.key(back);
        assert_eq!(b.focus, Part::Cancel);
        assert_eq!(key(&mut b, VK_ESCAPE), Turned::Cancel);
    }

    #[test]
    fn everything_is_inside_and_apart() {
        let mut all: Vec<Rect> = [Part::Ok, Part::Cancel].map(ClockBody::button).into();
        for part in [Part::Hour, Part::Minute] {
            all.extend([true, false].map(|up| ClockBody::arrow(part, up)));
        }
        for (i, a) in all.iter().enumerate() {
            assert!(a.l >= PAD && a.t >= HEAD_B && a.r <= W - PAD && a.b <= H - PAD);
            for b in &all[..i] {
                assert!(a.l >= b.r || b.l >= a.r || a.t >= b.b || b.t >= a.b);
            }
        }
    }

    /// The time comes while the box is open: OK is for now, not tomorrow.
    #[test]
    fn a_time_that_has_come() {
        let mut b = at(600);
        b.passed();
        assert!(!b.passed());
        b.time -= 86_400;
        assert!(b.passed());
        assert_eq!((b.wait(), key(&mut b, VK_RETURN)), (1, Turned::Set(b.time)));
    }

    #[test]
    fn how_long_it_is() {
        for (minutes, text) in [
            (1, "in 1 min"),
            (60, "in 1 h"),
            (80, "in 1 h 20 min"),
            (1440, "in 24 h"),
        ] {
            assert_eq!(wait_text(minutes), text);
        }
    }
}
