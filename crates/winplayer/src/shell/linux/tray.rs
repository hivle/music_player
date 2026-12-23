//! The tray icon: a StatusNotifierItem (`org.kde.StatusNotifierItem` at
//! `/StatusNotifierItem`) with its menu as `com.canonical.dbusmenu` at
//! `/MenuBar`, registered with `org.kde.StatusNotifierWatcher`.
//!
//! The icon counts as present ([`Tray::has_tray`]) only while the watcher
//! accepted the registration *and* says a host (a panel that draws the
//! icons) is registered. The watcher appearing, disappearing or changing
//! owner re-registers; a host coming or going re-reads the watcher's
//! `IsStatusNotifierHostRegistered`.
//!
//! This is plain state: it turns incoming messages into replies, outgoing
//! messages and [`Event`]s through [`Out`], and never touches the socket.

use super::conn::{CallResult, PROPERTIES};
use super::icon::IconImage;
use super::wire::{Msg, Value};
use super::{Event, Fail, Out, Tag};
use crate::app::Command;

/// The watcher's bus name (also its interface).
pub const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
/// The item's object.
pub const ITEM_PATH: &str = "/StatusNotifierItem";
/// The menu's object.
pub const MENU_PATH: &str = "/MenuBar";
const ITEM: &str = "org.kde.StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";

/// One wheel notch in a Qt host's `Scroll` delta (`QWheelEvent::angleDelta`).
const QT_NOTCH: i32 = 120;
/// A delta at least this large can only be in Qt units.
const QT_MIN: u32 = 30;
/// Most notches one `Scroll` call may apply (a free-spinning wheel).
const MAX_NOTCHES: i32 = 20;

const PLAY_PAUSE: i32 = 1;
const PREV: i32 = 2;
const NEXT: i32 = 3;
const SHOW: i32 = 5;
const EXIT: i32 = 7;
/// The menu, top to bottom: Play/Pause, Previous, Next | Show | Exit (the
/// Windows tray menu). `None` = separator.
const MENU_ITEMS: [(i32, Option<Command>); 7] = [
    (PLAY_PAUSE, Some(Command::PlayPause)),
    (PREV, Some(Command::Prev)),
    (NEXT, Some(Command::Next)),
    (4, None),
    (SHOW, Some(Command::ShowWindow)),
    (6, None),
    (EXIT, Some(Command::Exit)),
];

/// The desktop's panel is Qt-based: its `Scroll` deltas are wheel angles
/// (120 per notch, positive = away from the user) even when they are small
/// (touchpads). GTK-style hosts send whole steps, negative = up.
pub fn qt_desktop(xdg_current_desktop: &str) -> bool {
    xdg_current_desktop
        .split(':')
        .any(|d| matches!(d.to_ascii_uppercase().as_str(), "KDE" | "LXQT" | "DDE"))
}

/// The tray item's state.
#[derive(Debug)]
pub struct Tray {
    enabled: bool,
    pixmaps: Value,
    icon_name: String,
    tip: String,
    playing: bool,
    zh: bool,
    /// Bumped whenever the watcher changes: older replies are ignored.
    gen: u32,
    registered: bool,
    host: bool,
    revision: u32,
    scroll: i32,
    qt: bool,
}

impl Tray {
    /// A tray item that is not registered yet. `icon_name` (a themed icon)
    /// is preferred by hosts over the pixels when it is not empty.
    pub fn new(enabled: bool, icons: &[IconImage], icon_name: &str, zh: bool, qt: bool) -> Tray {
        let pixmaps = icons
            .iter()
            .map(|i| {
                Value::Struct(vec![
                    Value::I32(i.width as i32),
                    Value::I32(i.height as i32),
                    Value::Bytes(i.argb_be()),
                ])
            })
            .collect();
        Tray {
            enabled,
            pixmaps: Value::Array("(iiay)".into(), pixmaps),
            icon_name: icon_name.to_owned(),
            tip: "WinPlayer".to_owned(),
            playing: false,
            zh,
            gen: 0,
            registered: false,
            host: false,
            revision: 1,
            scroll: 0,
            qt,
        }
    }

    /// A host shows the icon.
    pub fn has_tray(&self) -> bool {
        self.enabled && self.registered && self.host
    }

    /// (Re-)registers with the watcher as `own_name` (our unique bus name).
    pub fn register(&mut self, own_name: &str, out: &mut Out) {
        self.gen = self.gen.wrapping_add(1);
        self.registered = false;
        self.host = false;
        if self.enabled {
            out.call(
                Msg::call(WATCHER, WATCHER_PATH, WATCHER, "RegisterStatusNotifierItem")
                    .args(vec![Value::str(own_name)]),
                Tag::TrayRegistered(self.gen),
            );
        }
    }

    /// The watcher's bus name changed hands (`new_owner` empty = gone).
    pub fn watcher_changed(&mut self, new_owner: &str, own_name: &str, out: &mut Out) {
        if new_owner.is_empty() {
            self.gen = self.gen.wrapping_add(1);
            self.registered = false;
            self.host = false;
        } else {
            self.register(own_name, out);
        }
    }

    fn query_host(&mut self, out: &mut Out) {
        out.call(
            Msg::call(WATCHER, WATCHER_PATH, PROPERTIES, "Get").args(vec![
                Value::str(WATCHER),
                Value::str("IsStatusNotifierHostRegistered"),
            ]),
            Tag::TrayHost(self.gen),
        );
    }

    /// The answer to the registration.
    pub fn on_registered(&mut self, gen: u32, res: &CallResult, out: &mut Out) {
        if gen == self.gen && res.is_ok() {
            self.registered = true;
            self.query_host(out);
        }
    }

    /// The answer to "is a host registered".
    pub fn on_host(&mut self, gen: u32, res: &CallResult) {
        if gen == self.gen {
            self.host = res
                .as_ref()
                .ok()
                .and_then(|m| m.arg(0))
                .and_then(Value::as_bool)
                .unwrap_or(false);
        }
    }

    /// A watcher signal (a host registered or unregistered).
    pub fn watcher_signal(&mut self, out: &mut Out) {
        if self.registered {
            self.query_host(out);
        }
    }

    /// Sets the tooltip ("Title – Artist"); unchanged text is not re-sent.
    pub fn set_tip(&mut self, tip: &str, out: &mut Out) {
        if tip != self.tip {
            tip.clone_into(&mut self.tip);
            out.send(Msg::signal(ITEM_PATH, ITEM, "NewToolTip"));
        }
    }

    /// Sets what the menu depends on: the play state (Play / Pause) and the
    /// UI language.
    pub fn set_menu(&mut self, playing: bool, zh: bool, out: &mut Out) {
        if (playing, zh) != (self.playing, self.zh) {
            self.playing = playing;
            self.zh = zh;
            self.revision = self.revision.wrapping_add(1);
            out.send(
                Msg::signal(MENU_PATH, MENU, "LayoutUpdated")
                    .args(vec![Value::U32(self.revision), Value::I32(0)]),
            );
        }
    }

    fn label(&self, id: i32) -> &'static str {
        let (en, zh) = match id {
            PLAY_PAUSE if self.playing => ("Pause", "暂停"),
            PLAY_PAUSE => ("Play", "播放"),
            PREV => ("Previous", "上一首"),
            NEXT => ("Next", "下一首"),
            SHOW => ("Show WinPlayer", "显示 WinPlayer"),
            _ => ("Exit", "退出"),
        };
        if self.zh {
            zh
        } else {
            en
        }
    }

    fn menu_props(&self, id: i32, wanted: &[&str]) -> Option<Value> {
        let want = |n: &str| wanted.is_empty() || wanted.contains(&n);
        let mut p = Vec::new();
        if id == 0 {
            if want("children-display") {
                p.push(("children-display", Value::str("submenu")));
            }
        } else {
            let (_, cmd) = MENU_ITEMS.iter().find(|(i, _)| *i == id)?;
            match cmd {
                Some(_) if want("label") => p.push(("label", Value::str(self.label(id)))),
                None if want("type") => p.push(("type", Value::str("separator"))),
                _ => {}
            }
        }
        Some(Value::vardict(p))
    }

    fn layout(&self, parent: i32, depth: i32, wanted: &[&str]) -> Option<Value> {
        let node = |id: i32, children: Vec<Value>| {
            Some(Value::Struct(vec![
                Value::I32(id),
                self.menu_props(id, wanted)?,
                Value::Array("v".into(), children),
            ]))
        };
        if parent != 0 || depth == 0 {
            return node(parent, Vec::new());
        }
        let children = MENU_ITEMS
            .iter()
            .filter_map(|(id, _)| node(*id, Vec::new()))
            .map(Value::variant)
            .collect();
        node(0, children)
    }

    fn clicked(&self, id: i32, event: &str, out: &mut Out) {
        if event != "clicked" {
            return;
        }
        if let Some((_, Some(c))) = MENU_ITEMS.iter().find(|(i, _)| *i == id) {
            out.event(Event::Command(*c));
        }
    }

    fn on_scroll(&mut self, delta: i32, orientation: &str, out: &mut Out) {
        if !orientation.eq_ignore_ascii_case("vertical") || delta == 0 {
            return;
        }
        let notches = if self.qt || delta.unsigned_abs() >= QT_MIN {
            if (self.scroll > 0) != (delta > 0) {
                self.scroll = 0; // The wheel turned back: drop the remainder
            }
            self.scroll = self.scroll.saturating_add(delta);
            let n = self.scroll / QT_NOTCH;
            self.scroll -= n * QT_NOTCH;
            n
        } else {
            delta.saturating_neg()
        };
        let cmd = if notches > 0 {
            Command::VolumeUp
        } else {
            Command::VolumeDown
        };
        for _ in 0..notches.abs().min(MAX_NOTCHES) {
            out.event(Event::Command(cmd));
        }
    }

    /// The properties of `interface` (the item's or the menu's).
    pub fn props(&self, interface: &str) -> Option<Vec<(&'static str, Value)>> {
        let s = Value::str;
        let no_pixmap = || Value::Array("(iiay)".into(), Vec::new());
        match interface {
            ITEM => Some(vec![
                ("Category", s("ApplicationStatus")),
                ("Id", s("winplayer")),
                ("Title", s("WinPlayer")),
                ("Status", s("Active")),
                ("WindowId", Value::U32(0)),
                ("IconName", s(&self.icon_name)),
                ("IconPixmap", self.pixmaps.clone()),
                ("OverlayIconName", s("")),
                ("OverlayIconPixmap", no_pixmap()),
                ("AttentionIconName", s("")),
                ("AttentionIconPixmap", no_pixmap()),
                ("AttentionMovieName", s("")),
                (
                    "ToolTip",
                    Value::Struct(vec![s(""), no_pixmap(), s(&self.tip), s("")]),
                ),
                ("IconThemePath", s("")),
                ("ItemIsMenu", Value::Bool(false)),
                ("Menu", Value::Path(MENU_PATH.into())),
            ]),
            MENU => Some(vec![
                ("Version", Value::U32(3)),
                ("TextDirection", s("ltr")),
                ("Status", s("normal")),
                ("IconThemePath", Value::strs::<&str>(&[])),
            ]),
            _ => None,
        }
    }

    /// A method call on the item or the menu object.
    pub fn call(&mut self, m: &Msg, out: &mut Out) -> Result<Vec<Value>, Fail> {
        let int = |i: usize| m.arg(i).and_then(Value::as_i32).ok_or_else(Fail::args);
        if m.path == ITEM_PATH {
            return match m.member.as_str() {
                "Activate" => {
                    out.event(Event::Command(Command::ShowWindow));
                    Ok(Vec::new())
                }
                "ContextMenu" => {
                    out.event(Event::TrayMenu {
                        x: int(0)?,
                        y: int(1)?,
                    });
                    Ok(Vec::new())
                }
                // A middle click.
                "SecondaryActivate" => {
                    out.event(Event::Command(Command::PlayPause));
                    Ok(Vec::new())
                }
                "ProvideXdgActivationToken" => Ok(Vec::new()),
                "Scroll" => {
                    self.on_scroll(int(0)?, m.arg_str(1), out);
                    Ok(Vec::new())
                }
                _ => Err(Fail::unknown_method()),
            };
        }
        let names = |i: usize| m.arg(i).map(Value::str_items).unwrap_or_default();
        let ids = |i: usize| -> Vec<i32> {
            m.arg(i)
                .map(|v| v.items().iter().filter_map(Value::as_i32).collect())
                .unwrap_or_default()
        };
        let no_ids = || Value::Array("i".into(), Vec::new());
        match m.member.as_str() {
            "GetLayout" => {
                let layout = self
                    .layout(int(0)?, int(1)?, &names(2))
                    .ok_or_else(Fail::args)?;
                Ok(vec![Value::U32(self.revision), layout])
            }
            "GetGroupProperties" => {
                let mut wanted = ids(0);
                if wanted.is_empty() {
                    wanted = std::iter::once(0)
                        .chain(MENU_ITEMS.iter().map(|(i, _)| *i))
                        .collect();
                }
                let names = names(1);
                let items = wanted
                    .into_iter()
                    .filter_map(|id| {
                        Some(Value::Struct(vec![
                            Value::I32(id),
                            self.menu_props(id, &names)?,
                        ]))
                    })
                    .collect();
                Ok(vec![Value::Array("(ia{sv})".into(), items)])
            }
            "GetProperty" => {
                let all = self.menu_props(int(0)?, &[]).ok_or_else(Fail::args)?;
                let v = all.get(m.arg_str(1)).ok_or_else(Fail::args)?;
                Ok(vec![v.clone()])
            }
            "Event" => {
                self.clicked(int(0)?, m.arg_str(1), out);
                Ok(Vec::new())
            }
            "EventGroup" => {
                for e in m.arg(0).map(Value::items).unwrap_or_default() {
                    if let [id, name, ..] = e.items() {
                        self.clicked(id.as_i32().unwrap_or(-1), name.as_str().unwrap_or(""), out);
                    }
                }
                Ok(vec![no_ids()])
            }
            "AboutToShow" => Ok(vec![Value::Bool(false)]),
            "AboutToShowGroup" => Ok(vec![no_ids(), no_ids()]),
            _ => Err(Fail::unknown_method()),
        }
    }
}

/// Introspection data of the item object.
pub const ITEM_XML: &str = r#"<interface name="org.kde.StatusNotifierItem">
<property name="Category" type="s" access="read"/>
<property name="Id" type="s" access="read"/>
<property name="Title" type="s" access="read"/>
<property name="Status" type="s" access="read"/>
<property name="WindowId" type="u" access="read"/>
<property name="IconName" type="s" access="read"/>
<property name="IconPixmap" type="a(iiay)" access="read"/>
<property name="OverlayIconName" type="s" access="read"/>
<property name="OverlayIconPixmap" type="a(iiay)" access="read"/>
<property name="AttentionIconName" type="s" access="read"/>
<property name="AttentionIconPixmap" type="a(iiay)" access="read"/>
<property name="AttentionMovieName" type="s" access="read"/>
<property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
<property name="IconThemePath" type="s" access="read"/>
<property name="ItemIsMenu" type="b" access="read"/>
<property name="Menu" type="o" access="read"/>
<method name="ContextMenu"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
<method name="Activate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
<method name="SecondaryActivate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
<method name="Scroll"><arg type="i" direction="in"/><arg type="s" direction="in"/></method>
<signal name="NewTitle"/><signal name="NewIcon"/><signal name="NewToolTip"/>
<signal name="NewStatus"><arg type="s"/></signal>
</interface>
"#;

/// Introspection data of the menu object.
pub const MENU_XML: &str = r#"<interface name="com.canonical.dbusmenu">
<property name="Version" type="u" access="read"/>
<property name="TextDirection" type="s" access="read"/>
<property name="Status" type="s" access="read"/>
<property name="IconThemePath" type="as" access="read"/>
<method name="GetLayout"><arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="as" direction="in"/><arg type="u" direction="out"/><arg type="(ia{sv}av)" direction="out"/></method>
<method name="GetGroupProperties"><arg type="ai" direction="in"/><arg type="as" direction="in"/><arg type="a(ia{sv})" direction="out"/></method>
<method name="GetProperty"><arg type="i" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="out"/></method>
<method name="Event"><arg type="i" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="in"/><arg type="u" direction="in"/></method>
<method name="EventGroup"><arg type="a(isvu)" direction="in"/><arg type="ai" direction="out"/></method>
<method name="AboutToShow"><arg type="i" direction="in"/><arg type="b" direction="out"/></method>
<method name="AboutToShowGroup"><arg type="ai" direction="in"/><arg type="ai" direction="out"/><arg type="ai" direction="out"/></method>
<signal name="ItemsPropertiesUpdated"><arg type="a(ia{sv})"/><arg type="a(ias)"/></signal>
<signal name="LayoutUpdated"><arg type="u"/><arg type="i"/></signal>
<signal name="ItemActivationRequested"><arg type="i"/><arg type="u"/></signal>
</interface>
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::linux::conn::CallError;
    use crate::shell::linux::icon;

    fn tray(qt: bool) -> Tray {
        Tray::new(true, &icon::app_icons(), "", false, qt)
    }

    fn commands(out: &Out) -> Vec<Command> {
        out.events
            .iter()
            .filter_map(|e| match e {
                Event::Command(c) => Some(*c),
                _ => None,
            })
            .collect()
    }

    fn scroll(t: &mut Tray, delta: i32, orientation: &str) -> Vec<Command> {
        let mut out = Out::default();
        let m = Msg::call("", ITEM_PATH, ITEM, "Scroll")
            .args(vec![Value::I32(delta), Value::str(orientation)]);
        t.call(&m, &mut out).unwrap();
        commands(&out)
    }

    #[test]
    fn scroll_in_qt_units_accumulates_to_whole_notches() {
        let mut t = tray(false);
        assert_eq!(scroll(&mut t, 120, "vertical"), [Command::VolumeUp]);
        assert_eq!(scroll(&mut t, -240, "Vertical"), [Command::VolumeDown; 2]);
        // A high-resolution wheel: three thirds make one notch.
        assert!(scroll(&mut t, 40, "vertical").is_empty());
        assert!(scroll(&mut t, 40, "vertical").is_empty());
        assert_eq!(scroll(&mut t, 40, "vertical"), [Command::VolumeUp]);
        // Turning back drops the remainder instead of cancelling against it.
        assert!(scroll(&mut t, 100, "vertical").is_empty());
        assert!(scroll(&mut t, -100, "vertical").is_empty());
        assert_eq!(scroll(&mut t, -30, "vertical"), [Command::VolumeDown]);
        // Sideways and empty scrolls do nothing; a spinning wheel is capped.
        assert!(scroll(&mut t, 120, "horizontal").is_empty());
        assert!(scroll(&mut t, 0, "vertical").is_empty());
        assert_eq!(scroll(&mut t, 120 * 500, "vertical").len(), 20);
        assert!(scroll(&mut t, i32::MIN, "vertical").len() <= 20);
    }

    #[test]
    fn scroll_in_gtk_steps_is_one_notch_each_and_up_is_negative() {
        let mut t = tray(false);
        assert_eq!(scroll(&mut t, -1, "vertical"), [Command::VolumeUp]);
        assert_eq!(scroll(&mut t, 1, "vertical"), [Command::VolumeDown]);
        assert_eq!(scroll(&mut t, 3, "vertical"), [Command::VolumeDown; 3]);
        // On a Qt desktop small deltas are fractions of a notch.
        let mut t = tray(true);
        for _ in 0..7 {
            assert!(scroll(&mut t, 15, "vertical").is_empty());
        }
        assert_eq!(scroll(&mut t, 15, "vertical"), [Command::VolumeUp]);
        assert!(qt_desktop("KDE"));
        assert!(qt_desktop("ubuntu:LXQt"));
        assert!(!qt_desktop("ubuntu:GNOME"));
        assert!(!qt_desktop(""));
    }

    #[test]
    fn clicks_and_menu_events_become_commands() {
        let mut t = tray(false);
        let mut out = Out::default();
        let pt = vec![Value::I32(10), Value::I32(20)];
        t.call(
            &Msg::call("", ITEM_PATH, ITEM, "Activate").args(pt.clone()),
            &mut out,
        )
        .unwrap();
        // The middle button.
        t.call(
            &Msg::call("", ITEM_PATH, ITEM, "SecondaryActivate").args(pt.clone()),
            &mut out,
        )
        .unwrap();
        t.call(
            &Msg::call("", ITEM_PATH, ITEM, "ContextMenu").args(pt),
            &mut out,
        )
        .unwrap();
        for id in [1, 2, 3, 4, 5, 7, 99] {
            let m = Msg::call("", MENU_PATH, MENU, "Event").args(vec![
                Value::I32(id),
                Value::str("clicked"),
                Value::variant(Value::I32(0)),
                Value::U32(0),
            ]);
            t.call(&m, &mut out).unwrap();
        }
        let hover = Msg::call("", MENU_PATH, MENU, "Event").args(vec![
            Value::I32(7),
            Value::str("hovered"),
            Value::variant(Value::I32(0)),
            Value::U32(0),
        ]);
        t.call(&hover, &mut out).unwrap();
        assert_eq!(
            out.events,
            [
                Event::Command(Command::ShowWindow),
                Event::Command(Command::PlayPause),
                Event::TrayMenu { x: 10, y: 20 },
                Event::Command(Command::PlayPause),
                Event::Command(Command::Prev),
                Event::Command(Command::Next),
                Event::Command(Command::ShowWindow),
                Event::Command(Command::Exit),
            ]
        );
        assert!(t
            .call(&Msg::call("", ITEM_PATH, ITEM, "Nope"), &mut out)
            .is_err());
        assert!(t
            .call(&Msg::call("", ITEM_PATH, ITEM, "Scroll"), &mut out)
            .is_err());
    }

    fn labels(t: &mut Tray) -> Vec<String> {
        let m = Msg::call("", MENU_PATH, MENU, "GetLayout").args(vec![
            Value::I32(0),
            Value::I32(-1),
            Value::strs::<&str>(&[]),
        ]);
        let r = t.call(&m, &mut Out::default()).unwrap();
        r[1].items()[2]
            .items()
            .iter()
            .map(|c| {
                let props = &c.items()[1];
                props
                    .get("label")
                    .or(props.get("type"))
                    .and_then(Value::as_str)
                    .unwrap()
                    .to_owned()
            })
            .collect()
    }

    #[test]
    fn the_menu_follows_play_state_and_language() {
        let mut t = tray(false);
        assert_eq!(
            labels(&mut t),
            [
                "Play",
                "Previous",
                "Next",
                "separator",
                "Show WinPlayer",
                "separator",
                "Exit"
            ]
        );
        let mut out = Out::default();
        t.set_menu(true, true, &mut out);
        t.set_menu(true, true, &mut out);
        assert_eq!(out.msgs.len(), 1, "one LayoutUpdated per change");
        assert_eq!(out.msgs[0].member, "LayoutUpdated");
        assert_eq!(out.msgs[0].body[0], Value::U32(2));
        assert_eq!(labels(&mut t)[0], "暂停");
        assert_eq!(labels(&mut t)[4], "显示 WinPlayer");
        let m = Msg::call("", MENU_PATH, MENU, "GetProperty")
            .args(vec![Value::I32(7), Value::str("label")]);
        let r = t.call(&m, &mut out).unwrap();
        assert_eq!(r[0].as_str(), Some("退出"));
        let m = Msg::call("", MENU_PATH, MENU, "GetGroupProperties").args(vec![
            Value::Array("i".into(), vec![]),
            Value::strs(&["type"]),
        ]);
        let r = t.call(&m, &mut out).unwrap();
        assert_eq!(r[0].items().len(), 8);
        assert_eq!(r[0].sig(), "a(ia{sv})");
    }

    #[test]
    fn the_tray_exists_only_with_a_watcher_and_a_host() {
        let mut t = tray(false);
        let mut out = Out::default();
        let ok = |v: bool| -> CallResult {
            Ok(Msg::default().args(vec![Value::variant(Value::Bool(v))]))
        };
        let gone: CallResult = Err(CallError {
            name: "org.freedesktop.DBus.Error.ServiceUnknown".into(),
            message: String::new(),
        });
        t.register(":1.5", &mut out);
        assert_eq!(out.calls.len(), 1);
        assert_eq!(out.calls[0].0.body, [Value::str(":1.5")]);
        // No watcher.
        t.on_registered(1, &gone, &mut out);
        assert!(!t.has_tray());
        // The watcher appears, without a host.
        t.watcher_changed(":1.9", ":1.5", &mut out);
        t.on_registered(1, &ok(true), &mut out); // a stale answer
        assert_eq!(out.calls.len(), 2);
        t.on_registered(2, &ok(true), &mut out);
        assert_eq!(out.calls.len(), 3, "asks for the host");
        t.on_host(2, &ok(false));
        assert!(!t.has_tray());
        // A host registers.
        t.watcher_signal(&mut out);
        t.on_host(2, &ok(true));
        assert!(t.has_tray());
        // The watcher goes away.
        t.watcher_changed("", ":1.5", &mut out);
        assert!(!t.has_tray());
        t.on_host(2, &ok(true));
        assert!(!t.has_tray());
        // A disabled tray never registers.
        let mut off = Tray::new(false, &[], "", false, false);
        let mut out = Out::default();
        off.register(":1.5", &mut out);
        assert!(out.calls.is_empty());
        assert!(!off.has_tray());
    }

    #[test]
    fn tooltip_and_properties() {
        let mut t = tray(false);
        let mut out = Out::default();
        t.set_tip("WinPlayer", &mut out);
        assert!(out.msgs.is_empty());
        t.set_tip("Song \u{2013} Artist", &mut out);
        assert_eq!(out.msgs.len(), 1);
        let props = t.props(ITEM).unwrap();
        let get = |n: &str| &props.iter().find(|(k, _)| *k == n).unwrap().1;
        assert_eq!(
            get("ToolTip").items()[2].as_str(),
            Some("Song \u{2013} Artist")
        );
        assert_eq!(get("ToolTip").sig(), "(sa(iiay)ss)");
        assert_eq!(get("IconPixmap").items().len(), 7);
        assert_eq!(get("IconPixmap").sig(), "a(iiay)");
        assert!(t.props(MENU).is_some());
        assert!(t.props("org.example").is_none());
    }
}
