//! Notifications through `org.freedesktop.Notifications`: the Linux
//! counterpart of the Windows tray balloons. The controller decides *when*
//! (a track started while no window is on screen, the one-time "still
//! running" hint, the update notice; see `app::notices`); this only shows
//! what it is given.
//!
//! * One notification at a time: each `Notify` passes the id of the last
//!   one as `replaces_id`, so quick skips replace instead of stacking. A
//!   notice that arrives while a `Notify` is still unanswered waits for the
//!   id (only the newest waits).
//! * Transient (not kept in the notification history), silent, with the
//!   app icon. Urgency is *normal*: GNOME Shell shows no banner at all for
//!   low urgency.
//! * The default action (a click on the notification) is
//!   [`Command::ShowWindow`].
//! * No notification service: the call fails and the notice is dropped.

use std::time::{Duration, Instant};

use super::conn::CallResult;
use super::icon::IconImage;
use super::wire::{Msg, Value};
use super::{Event, Out, Tag};
use crate::app::Command;

/// The service's bus name, interface and object.
pub const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// An unanswered request older than this no longer holds back new notices.
const STALE: Duration = Duration::from_secs(5);
/// Longest summary / body sent (characters), like the Windows balloon's
/// fixed fields.
const SUMMARY_MAX: usize = 63;
const BODY_MAX: usize = 255;
/// Urgency level "normal" (0 = low would hide the banner on GNOME).
const URGENCY: u8 = 1;

/// What the notification service can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Caps {
    /// The body is markup: `&`, `<`, `>` must be escaped.
    markup: bool,
    actions: bool,
}

/// The notification state.
#[derive(Debug)]
pub struct Notes {
    online: bool,
    caps: Option<Caps>,
    /// The notification on screen (0 = none): replaced by the next one.
    last_id: u32,
    /// When the unanswered request was sent.
    in_flight: Option<Instant>,
    /// The newest notice not sent yet (summary, body).
    queued: Option<(String, String)>,
    /// Bumped when the service changes: older replies are ignored.
    gen: u32,
    image: Option<Value>,
    icon_name: String,
    zh: bool,
}

/// `s` trimmed and cut to `max` characters, ending in "…" when cut.
pub(super) fn cut(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max - 1).collect();
    out.push('\u{2026}');
    out
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

impl Notes {
    /// `icon` is sent as the notification's image; `icon_name` (a themed
    /// icon or a file path; may be empty) as its app icon.
    pub fn new(icon: Option<&IconImage>, icon_name: &str, zh: bool) -> Notes {
        let image = icon.map(|i| {
            Value::Struct(vec![
                Value::I32(i.width as i32),
                Value::I32(i.height as i32),
                Value::I32(i.width as i32 * 4),
                Value::Bool(true),
                Value::I32(8),
                Value::I32(4),
                Value::Bytes(i.rgba.clone()),
            ])
        });
        Notes {
            online: false,
            caps: None,
            last_id: 0,
            in_flight: None,
            queued: None,
            gen: 0,
            image,
            icon_name: icon_name.to_owned(),
            zh,
        }
    }

    /// The bus connection is up: a notice asked for earlier is sent now.
    pub fn set_online(&mut self, out: &mut Out) {
        self.online = true;
        self.pump(out);
    }

    /// The UI language (the label of the default action).
    pub fn set_language(&mut self, zh: bool) {
        self.zh = zh;
    }

    /// Shows a notice: `title` over `text` (either may be empty, not both),
    /// replacing the one on screen.
    pub fn notify(&mut self, title: &str, text: &str, out: &mut Out) {
        let (title, text) = (title.trim(), text.trim());
        let (summary, body) = match (title.is_empty(), text.is_empty()) {
            (true, true) => return,
            (true, false) => (text, ""),
            _ => (title, text),
        };
        self.queued = Some((cut(summary, SUMMARY_MAX), cut(body, BODY_MAX)));
        self.pump(out);
    }

    fn pump(&mut self, out: &mut Out) {
        if !self.online || self.queued.is_none() {
            return;
        }
        if self.in_flight.is_some_and(|t| t.elapsed() < STALE) {
            return;
        }
        let Some(caps) = self.caps else {
            self.in_flight = Some(Instant::now());
            out.call(
                Msg::call(NAME, PATH, NAME, "GetCapabilities"),
                Tag::NoteCaps(self.gen),
            );
            return;
        };
        let Some((summary, body)) = self.queued.take() else {
            return;
        };
        let mut hints = vec![
            ("urgency", Value::U8(URGENCY)),
            ("transient", Value::Bool(true)),
            ("suppress-sound", Value::Bool(true)),
            ("desktop-entry", Value::str("winplayer")),
        ];
        if let Some(img) = &self.image {
            hints.push(("image-data", img.clone()));
        }
        let actions: &[&str] = match (caps.actions, self.zh) {
            (false, _) => &[],
            (true, false) => &["default", "Show WinPlayer"],
            (true, true) => &["default", "显示 WinPlayer"],
        };
        self.in_flight = Some(Instant::now());
        out.call(
            Msg::call(NAME, PATH, NAME, "Notify").args(vec![
                Value::str("WinPlayer"),
                Value::U32(self.last_id),
                Value::str(&self.icon_name),
                Value::Str(summary),
                Value::Str(if caps.markup { escape(&body) } else { body }),
                Value::strs(actions),
                Value::vardict(hints),
                Value::I32(-1),
            ]),
            Tag::Notified(self.gen),
        );
    }

    /// The answer to `GetCapabilities`.
    pub fn on_caps(&mut self, gen: u32, res: &CallResult, out: &mut Out) {
        if gen != self.gen {
            return;
        }
        self.in_flight = None;
        match res {
            Ok(m) => {
                let caps = m.arg(0).map(Value::str_items).unwrap_or_default();
                self.caps = Some(Caps {
                    markup: caps.contains(&"body-markup"),
                    actions: caps.contains(&"actions"),
                });
                self.pump(out);
            }
            // No service (or a broken one): nothing can be shown now.
            Err(_) => self.queued = None,
        }
    }

    /// The answer to `Notify`.
    pub fn on_notified(&mut self, gen: u32, res: &CallResult, out: &mut Out) {
        if gen != self.gen {
            return;
        }
        self.in_flight = None;
        match res {
            Ok(m) => self.last_id = m.arg(0).and_then(Value::as_u32).unwrap_or(0),
            Err(_) => {
                self.last_id = 0;
                self.caps = None;
            }
        }
        self.pump(out);
    }

    /// The notification service appeared, went away or was replaced.
    pub fn service_changed(&mut self, out: &mut Out) {
        self.gen = self.gen.wrapping_add(1);
        self.caps = None;
        self.last_id = 0;
        self.in_flight = None;
        self.pump(out);
    }

    /// A signal of the notification service.
    pub fn signal(&mut self, m: &Msg, out: &mut Out) {
        let id = m.arg(0).and_then(Value::as_u32);
        if self.last_id == 0 || id != Some(self.last_id) {
            return; // Somebody else's notification
        }
        match m.member.as_str() {
            "ActionInvoked" if m.arg_str(1) == "default" => {
                out.event(Event::Command(Command::ShowWindow));
            }
            "NotificationClosed" => self.last_id = 0,
            _ => {}
        }
    }

    /// The app is exiting: takes the notification off the screen.
    pub fn close(&mut self, out: &mut Out) {
        self.queued = None;
        if self.online && self.last_id != 0 {
            out.send(
                Msg::call(NAME, PATH, NAME, "CloseNotification")
                    .args(vec![Value::U32(self.last_id)]),
            );
            self.last_id = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::linux::conn::CallError;

    fn notes() -> Notes {
        let mut n = Notes::new(None, "", false);
        n.set_online(&mut Out::default());
        n
    }

    fn reply(v: Value) -> CallResult {
        Ok(Msg::default().args(vec![v]))
    }

    fn caps(n: &mut Notes, list: &[&str], out: &mut Out) {
        n.on_caps(0, &reply(Value::strs(list)), out);
    }

    fn last(out: &Out) -> &Msg {
        &out.calls.last().unwrap().0
    }

    #[test]
    fn quick_notices_replace_each_other() {
        let mut n = notes();
        let mut out = Out::default();
        n.notify("One", "a", &mut out);
        assert_eq!(last(&out).member, "GetCapabilities");
        n.notify("Two", "b", &mut out);
        assert_eq!(out.calls.len(), 1, "waits for the capabilities");
        caps(&mut n, &["body", "actions"], &mut out);
        assert_eq!(out.calls.len(), 2);
        let m = last(&out);
        assert_eq!(m.member, "Notify");
        assert_eq!(m.arg_str(0), "WinPlayer");
        assert_eq!(m.body[1], Value::U32(0));
        assert_eq!(m.arg_str(3), "Two", "only the newest is shown");
        assert_eq!(m.body[5].str_items(), ["default", "Show WinPlayer"]);
        assert_eq!(
            m.body[6].get("urgency").unwrap().unwrap_variant(),
            &Value::U8(1)
        );
        assert_eq!(
            m.body[6].get("transient").and_then(Value::as_bool),
            Some(true)
        );
        assert_eq!(
            m.body[6].get("suppress-sound").and_then(Value::as_bool),
            Some(true)
        );
        assert_eq!(m.body[7], Value::I32(-1));

        // Two more before the id is known: one request, with the id.
        n.notify("Three", "c", &mut out);
        n.notify("Four", "d", &mut out);
        assert_eq!(out.calls.len(), 2);
        n.on_notified(0, &reply(Value::U32(41)), &mut out);
        assert_eq!(out.calls.len(), 3);
        assert_eq!(last(&out).body[1], Value::U32(41));
        assert_eq!(last(&out).arg_str(3), "Four");
        n.on_notified(0, &reply(Value::U32(41)), &mut out);
        assert_eq!(out.calls.len(), 3);
    }

    #[test]
    fn a_click_shows_the_window_and_a_closed_notice_is_forgotten() {
        let mut n = notes();
        let mut out = Out::default();
        n.notify("T", "x", &mut out);
        caps(&mut n, &["actions"], &mut out);
        n.on_notified(0, &reply(Value::U32(7)), &mut out);
        let sig = |member: &str, id: u32, arg: Value| {
            Msg::signal(PATH, NAME, member).args(vec![Value::U32(id), arg])
        };
        n.signal(&sig("ActionInvoked", 8, Value::str("default")), &mut out);
        n.signal(&sig("ActionInvoked", 7, Value::str("other")), &mut out);
        assert!(out.events.is_empty());
        n.signal(&sig("ActionInvoked", 7, Value::str("default")), &mut out);
        assert_eq!(out.events, [Event::Command(Command::ShowWindow)]);
        n.signal(&sig("NotificationClosed", 7, Value::U32(2)), &mut out);
        n.notify("U", "y", &mut out);
        assert_eq!(last(&out).body[1], Value::U32(0));
        // Exit closes what is on screen.
        n.on_notified(0, &reply(Value::U32(9)), &mut out);
        n.close(&mut out);
        assert_eq!(out.msgs.len(), 1);
        assert_eq!(out.msgs[0].member, "CloseNotification");
        assert_eq!(out.msgs[0].body, [Value::U32(9)]);
        n.close(&mut out);
        assert_eq!(out.msgs.len(), 1);
    }

    #[test]
    fn text_is_fitted_and_escaped_only_for_markup_servers() {
        let mut n = notes();
        let mut out = Out::default();
        n.notify("", "   ", &mut out);
        assert!(out.calls.is_empty(), "nothing to show");
        n.notify("", "only text", &mut out);
        caps(&mut n, &["body-markup"], &mut out);
        assert_eq!(last(&out).arg_str(3), "only text");
        assert_eq!(last(&out).arg_str(4), "");
        assert!(last(&out).body[5].str_items().is_empty());
        n.on_notified(0, &reply(Value::U32(1)), &mut out);
        n.notify(&"长".repeat(100), "R&B <live> \u{b7} A", &mut out);
        let m = last(&out);
        assert_eq!(m.arg_str(3).chars().count(), 63);
        assert!(m.arg_str(3).ends_with('\u{2026}'));
        assert_eq!(m.arg_str(4), "R&amp;B &lt;live&gt; \u{b7} A");

        let mut plain = notes();
        let mut out = Out::default();
        plain.set_language(true);
        plain.notify("T", "R&B <live>", &mut out);
        caps(&mut plain, &["actions"], &mut out);
        assert_eq!(last(&out).arg_str(4), "R&B <live>");
        assert_eq!(last(&out).body[5].str_items()[1], "显示 WinPlayer");
    }

    #[test]
    fn no_service_drops_the_notice_and_a_new_service_starts_fresh() {
        let mut n = notes();
        let mut out = Out::default();
        let gone: CallResult = Err(CallError {
            name: "org.freedesktop.DBus.Error.ServiceUnknown".into(),
            message: String::new(),
        });
        n.notify("T", "x", &mut out);
        n.on_caps(0, &gone, &mut out);
        assert_eq!(out.calls.len(), 1);
        // Later, with a service: asked again, shown.
        n.notify("T2", "x", &mut out);
        assert_eq!(last(&out).member, "GetCapabilities");
        caps(&mut n, &[], &mut out);
        n.on_notified(0, &reply(Value::U32(5)), &mut out);
        // The service is replaced: its ids mean nothing to the new one.
        n.service_changed(&mut out);
        n.on_notified(0, &reply(Value::U32(6)), &mut out); // stale
        n.notify("T3", "x", &mut out);
        assert_eq!(last(&out).member, "GetCapabilities");
        n.on_caps(1, &reply(Value::strs(&["actions"])), &mut out);
        assert_eq!(last(&out).body[1], Value::U32(0));

        // Before the bus is up nothing is sent; the notice goes out after.
        let mut early = Notes::new(None, "", false);
        let mut out = Out::default();
        early.notify("T", "x", &mut out);
        assert!(out.calls.is_empty());
        early.set_online(&mut out);
        assert_eq!(out.calls.len(), 1);
    }

    #[test]
    fn the_icon_is_sent_as_image_data() {
        let icon = IconImage::new(2, 1, vec![1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        let mut n = Notes::new(Some(&icon), "winplayer", false);
        let mut out = Out::default();
        n.set_online(&mut out);
        n.notify("T", "x", &mut out);
        caps(&mut n, &[], &mut out);
        let m = last(&out);
        assert_eq!(m.arg_str(2), "winplayer");
        let img = m.body[6].get("image-data").unwrap();
        assert_eq!(img.sig(), "v");
        assert_eq!(img.unwrap_variant().sig(), "(iiibiiay)");
        assert_eq!(img.items()[2], Value::I32(8));
    }
}
