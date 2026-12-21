//! MPRIS 2 (`org.mpris.MediaPlayer2.winplayer`): what the desktop's media
//! keys, lock screen, sound menu and tools like `playerctl` talk to. The
//! Linux counterpart of the Windows media flyout (`shell::smtc`).
//!
//! `PropertiesChanged` is emitted only for properties whose value really
//! changed. `Position` is never signalled or polled: it is computed when a
//! client reads it, from the position of the last [`Player::update`] and
//! the time since (`Seeked` tells clients when it jumps).
//!
//! Left out on purpose (optional in the specification): the track list,
//! playlists, `LoopStatus`, `Shuffle` and rates other than 1.

use std::time::Instant;

use wp_audio::engine::PlayState;
use wp_core::track::TrackInfo;

use super::wire::{Msg, Value};
use super::{file_uri, path_from_uri, Event, Fail, Out};
use crate::app::Command;

/// The bus name.
pub const NAME: &str = "org.mpris.MediaPlayer2.winplayer";
/// The player object.
pub const PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
/// A position this far (seconds) from where playback should be by now is a
/// seek.
const SEEK_JUMP: f64 = 2.0;

/// The track shown to the desktop.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TrackMeta {
    /// Title (never empty for a real track: the file name stands in).
    pub title: String,
    /// Artist; may be empty.
    pub artist: String,
    /// Album; may be empty.
    pub album: String,
    /// Length in seconds; 0 = unknown.
    pub length: f64,
    /// Absolute path of the audio file.
    pub path: String,
    /// Absolute path of a cover image file (a cached thumbnail), if any.
    pub art: Option<String>,
}

impl TrackMeta {
    /// The fields as the tray tooltip and the Windows media flyout show
    /// them (title tag or file name; track artist or album artist).
    pub fn from_track(t: &TrackInfo, art: Option<String>) -> TrackMeta {
        TrackMeta {
            title: crate::shell::display_title(t),
            artist: crate::shell::display_artist(t).trim().to_owned(),
            album: t.album.trim().to_owned(),
            length: t.duration.max(0.0),
            path: t.path.clone(),
            art,
        }
    }

    /// "Title – Artist", the tray tooltip.
    pub fn tooltip(&self) -> String {
        if self.artist.is_empty() {
            self.title.clone()
        } else {
            format!("{} \u{2013} {}", self.title, self.artist)
        }
    }

    /// Everything but the cover: a change means another track.
    fn same_track(&self, o: &TrackMeta) -> bool {
        (&self.path, &self.title, &self.artist, &self.album)
            == (&o.path, &o.title, &o.artist, &o.album)
            && self.length == o.length
    }
}

/// What is playing, as the host knows it now.
#[derive(Debug, Clone, PartialEq)]
pub struct NowPlaying {
    /// The loaded track; `None` = nothing loaded.
    pub track: Option<TrackMeta>,
    /// Playing, paused or stopped.
    pub state: PlayState,
    /// The position in the track now, seconds.
    pub position: f64,
    /// The volume, 0 … 1.
    pub volume: f32,
    /// "Next" would do something.
    pub can_next: bool,
    /// "Previous" would do something.
    pub can_prev: bool,
}

impl Default for NowPlaying {
    fn default() -> Self {
        NowPlaying {
            track: None,
            state: PlayState::Stopped,
            position: 0.0,
            volume: 1.0,
            can_next: false,
            can_prev: false,
        }
    }
}

/// The MPRIS player object's state.
#[derive(Debug)]
pub struct Player {
    now: NowPlaying,
    /// When `now.position` was true.
    anchor: Instant,
    /// Part of the track id; bumped for every new track.
    track_no: u64,
}

fn micros(seconds: f64) -> i64 {
    (seconds * 1e6).round() as i64
}

impl Player {
    /// Nothing loaded.
    pub fn new() -> Player {
        Player {
            now: NowPlaying::default(),
            anchor: Instant::now(),
            track_no: 0,
        }
    }

    fn playing(&self) -> bool {
        self.now.track.is_some() && self.now.state == PlayState::Playing
    }

    fn length(&self) -> f64 {
        self.now.track.as_ref().map_or(0.0, |t| t.length)
    }

    fn can_seek(&self) -> bool {
        self.length() > 0.0
    }

    /// Where playback is now, seconds.
    fn position(&self) -> f64 {
        let mut p = self.now.position.max(0.0);
        if self.playing() {
            p += self.anchor.elapsed().as_secs_f64();
        }
        if self.can_seek() {
            p = p.min(self.length());
        }
        p
    }

    fn track_id(&self) -> String {
        format!("/org/winplayer/track/{}", self.track_no)
    }

    fn metadata(&self) -> Value {
        let Some(t) = &self.now.track else {
            return Value::vardict(Vec::new());
        };
        let mut m = vec![
            ("mpris:trackid", Value::Path(self.track_id())),
            ("xesam:title", Value::str(&t.title)),
            ("xesam:url", Value::Str(file_uri(&t.path))),
        ];
        if t.length > 0.0 {
            m.push(("mpris:length", Value::I64(micros(t.length))));
        }
        if !t.artist.is_empty() {
            m.push(("xesam:artist", Value::strs(&[&t.artist])));
        }
        if !t.album.is_empty() {
            m.push(("xesam:album", Value::str(&t.album)));
        }
        if let Some(art) = &t.art {
            m.push(("mpris:artUrl", Value::Str(file_uri(art))));
        }
        Value::vardict(m)
    }

    /// The properties that change while the app runs (the ones compared
    /// and signalled).
    fn live_props(&self) -> Vec<(&'static str, Value)> {
        let loaded = self.now.track.is_some();
        vec![
            (
                "PlaybackStatus",
                Value::str(match (loaded, self.now.state) {
                    (true, PlayState::Playing) => "Playing",
                    (true, PlayState::Paused) => "Paused",
                    _ => "Stopped",
                }),
            ),
            ("Metadata", self.metadata()),
            (
                "Volume",
                Value::F64(f64::from(self.now.volume.clamp(0.0, 1.0))),
            ),
            ("CanGoNext", Value::Bool(self.now.can_next)),
            ("CanGoPrevious", Value::Bool(self.now.can_prev)),
            ("CanPlay", Value::Bool(loaded || self.now.can_next)),
            ("CanPause", Value::Bool(loaded)),
            ("CanSeek", Value::Bool(self.can_seek())),
        ]
    }

    /// Takes the host's state. Signals what changed; nothing if nothing
    /// did. Cheap when only the position moved.
    pub fn update(&mut self, new: &NowPlaying, out: &mut Out) {
        let same_track = match (&self.now.track, &new.track) {
            (Some(a), Some(b)) => a.same_track(b),
            (None, None) => true,
            _ => false,
        };
        let jumped =
            same_track && new.track.is_some() && (new.position - self.position()).abs() > SEEK_JUMP;
        let rest_same = self.now.track == new.track
            && self.now.state == new.state
            && self.now.volume == new.volume
            && self.now.can_next == new.can_next
            && self.now.can_prev == new.can_prev;
        if rest_same {
            self.now.position = new.position;
            self.anchor = Instant::now();
        } else {
            let before = self.live_props();
            if !same_track {
                self.track_no += 1;
            }
            self.now = new.clone();
            self.anchor = Instant::now();
            let changed: Vec<(&str, Value)> = self
                .live_props()
                .into_iter()
                .zip(before)
                .filter(|(a, b)| a != b)
                .map(|(a, _)| a)
                .collect();
            if !changed.is_empty() {
                out.send(
                    Msg::signal(PATH, super::conn::PROPERTIES, "PropertiesChanged").args(vec![
                        Value::str(PLAYER),
                        Value::vardict(changed),
                        Value::strs::<&str>(&[]),
                    ]),
                );
            }
        }
        if jumped {
            self.seeked(new.position, out);
        }
    }

    /// The position jumped (a seek): tells the clients.
    pub fn seeked(&mut self, position: f64, out: &mut Out) {
        self.now.position = position;
        self.anchor = Instant::now();
        if self.now.track.is_some() {
            out.send(
                Msg::signal(PATH, PLAYER, "Seeked").args(vec![Value::I64(micros(self.position()))]),
            );
        }
    }

    /// The properties of `interface`.
    pub fn props(&self, interface: &str) -> Option<Vec<(&'static str, Value)>> {
        match interface {
            ROOT => Some(vec![
                ("CanQuit", Value::Bool(true)),
                ("CanRaise", Value::Bool(true)),
                ("CanSetFullscreen", Value::Bool(false)),
                ("Fullscreen", Value::Bool(false)),
                ("HasTrackList", Value::Bool(false)),
                ("Identity", Value::str("WinPlayer")),
                ("DesktopEntry", Value::str("winplayer")),
                ("SupportedUriSchemes", Value::strs(&["file"])),
                (
                    "SupportedMimeTypes",
                    Value::strs(&[
                        "audio/mpeg",
                        "audio/flac",
                        "audio/ogg",
                        "audio/mp4",
                        "audio/x-wav",
                        "audio/x-mpegurl",
                    ]),
                ),
            ]),
            PLAYER => {
                let mut p = self.live_props();
                p.extend([
                    ("Position", Value::I64(micros(self.position()))),
                    ("Rate", Value::F64(1.0)),
                    ("MinimumRate", Value::F64(1.0)),
                    ("MaximumRate", Value::F64(1.0)),
                    ("CanControl", Value::Bool(true)),
                ]);
                Some(p)
            }
            _ => None,
        }
    }

    /// `Properties.Set`.
    pub fn set(
        &mut self,
        interface: &str,
        name: &str,
        v: &Value,
        out: &mut Out,
    ) -> Result<(), Fail> {
        match (interface, name) {
            (PLAYER, "Volume") => {
                let vol = v.as_f64().ok_or_else(Fail::args)?;
                if vol.is_finite() {
                    out.event(Event::SetVolume(vol.clamp(0.0, 1.0) as f32));
                }
                Ok(())
            }
            (PLAYER, "Rate") | (ROOT, "Fullscreen") => Ok(()),
            _ => Err(Fail::read_only()),
        }
    }

    fn seek_to(&self, target: f64, out: &mut Out) {
        if self.can_seek() && target.is_finite() {
            out.event(Event::SeekTo(target.clamp(0.0, self.length())));
        }
    }

    /// A method call on the player object.
    pub fn call(&mut self, m: &Msg, out: &mut Out) -> Result<Vec<Value>, Fail> {
        let cmd = match m.member.as_str() {
            "Raise" => Command::ShowWindow,
            "Quit" => Command::Exit,
            "Next" => Command::Next,
            "Previous" => Command::Prev,
            "Pause" => Command::Pause,
            "PlayPause" => Command::PlayPause,
            "Stop" => Command::Stop,
            "Play" => Command::Play,
            "Seek" => {
                let offset = m.arg(0).and_then(Value::as_i64).ok_or_else(Fail::args)?;
                let target = self.position() + offset as f64 / 1e6;
                if self.can_seek() && target >= self.length() {
                    // "Beyond the end of the track acts like Next."
                    out.event(Event::Command(Command::Next));
                } else {
                    self.seek_to(target, out);
                }
                return Ok(Vec::new());
            }
            "SetPosition" => {
                let pos = m.arg(1).and_then(Value::as_i64).ok_or_else(Fail::args)?;
                let secs = pos as f64 / 1e6;
                // A stale track id or a position outside the track is ignored.
                if self.now.track.is_some()
                    && m.arg_str(0) == self.track_id()
                    && (0.0..=self.length()).contains(&secs)
                {
                    self.seek_to(secs, out);
                }
                return Ok(Vec::new());
            }
            "OpenUri" => {
                if let Some(p) = path_from_uri(m.arg_str(0)) {
                    out.event(Event::Open(vec![p]));
                    return Ok(Vec::new());
                }
                return Err(Fail::args());
            }
            _ => return Err(Fail::unknown_method()),
        };
        out.event(Event::Command(cmd));
        Ok(Vec::new())
    }
}

/// Introspection data of the player object.
pub const XML: &str = r#"<interface name="org.mpris.MediaPlayer2">
<method name="Raise"/><method name="Quit"/>
<property name="CanQuit" type="b" access="read"/>
<property name="CanRaise" type="b" access="read"/>
<property name="CanSetFullscreen" type="b" access="read"/>
<property name="Fullscreen" type="b" access="readwrite"/>
<property name="HasTrackList" type="b" access="read"/>
<property name="Identity" type="s" access="read"/>
<property name="DesktopEntry" type="s" access="read"/>
<property name="SupportedUriSchemes" type="as" access="read"/>
<property name="SupportedMimeTypes" type="as" access="read"/>
</interface>
<interface name="org.mpris.MediaPlayer2.Player">
<method name="Next"/><method name="Previous"/><method name="Pause"/>
<method name="PlayPause"/><method name="Stop"/><method name="Play"/>
<method name="Seek"><arg name="Offset" type="x" direction="in"/></method>
<method name="SetPosition"><arg name="TrackId" type="o" direction="in"/><arg name="Position" type="x" direction="in"/></method>
<method name="OpenUri"><arg name="Uri" type="s" direction="in"/></method>
<signal name="Seeked"><arg name="Position" type="x"/></signal>
<property name="PlaybackStatus" type="s" access="read"/>
<property name="Rate" type="d" access="readwrite"/>
<property name="Metadata" type="a{sv}" access="read"/>
<property name="Volume" type="d" access="readwrite"/>
<property name="Position" type="x" access="read"><annotation name="org.freedesktop.DBus.Property.EmitsChangedSignal" value="false"/></property>
<property name="MinimumRate" type="d" access="read"/>
<property name="MaximumRate" type="d" access="read"/>
<property name="CanGoNext" type="b" access="read"/>
<property name="CanGoPrevious" type="b" access="read"/>
<property name="CanPlay" type="b" access="read"/>
<property name="CanPause" type="b" access="read"/>
<property name="CanSeek" type="b" access="read"/>
<property name="CanControl" type="b" access="read"><annotation name="org.freedesktop.DBus.Property.EmitsChangedSignal" value="false"/></property>
</interface>
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn song() -> NowPlaying {
        NowPlaying {
            track: Some(TrackMeta {
                title: "Paper Boats".into(),
                artist: "The Invented".into(),
                album: "Harbour".into(),
                length: 200.0,
                path: "/music/Paper Boats #1.flac".into(),
                art: None,
            }),
            state: PlayState::Playing,
            position: 0.0,
            volume: 0.8,
            can_next: true,
            can_prev: false,
        }
    }

    fn changed(out: &Out) -> Vec<String> {
        out.msgs
            .iter()
            .filter(|m| m.member == "PropertiesChanged")
            .flat_map(|m| match &m.body[1] {
                Value::Dict(_, _, e) => e
                    .iter()
                    .map(|(k, _)| k.as_str().unwrap().to_owned())
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .collect()
    }

    fn prop(p: &Player, name: &str) -> Value {
        let props = p.props(PLAYER).unwrap();
        props.into_iter().find(|(k, _)| *k == name).unwrap().1
    }

    #[test]
    fn only_real_changes_are_signalled() {
        let mut p = Player::new();
        let mut out = Out::default();
        p.update(&NowPlaying::default(), &mut out);
        assert!(out.msgs.is_empty());

        p.update(&song(), &mut out);
        assert_eq!(out.msgs.len(), 1);
        assert_eq!(
            changed(&out),
            [
                "PlaybackStatus",
                "Metadata",
                "Volume",
                "CanGoNext",
                "CanPlay",
                "CanPause",
                "CanSeek"
            ]
        );
        assert_eq!(out.msgs[0].body[0], Value::str(PLAYER));

        // The same state again, and position ticks: silence.
        let mut out = Out::default();
        let mut s = song();
        p.update(&s, &mut out);
        s.position = 0.4;
        p.update(&s, &mut out);
        assert!(out.msgs.is_empty());

        s.state = PlayState::Paused;
        p.update(&s, &mut out);
        assert_eq!(changed(&out), ["PlaybackStatus"]);
        assert_eq!(prop(&p, "PlaybackStatus").as_str(), Some("Paused"));

        // The cover arrives: same track id, Metadata changes.
        let id = prop(&p, "Metadata").get("mpris:trackid").cloned();
        let mut out = Out::default();
        s.track.as_mut().unwrap().art = Some("/cache/a b.jpg".into());
        p.update(&s, &mut out);
        assert_eq!(changed(&out), ["Metadata"]);
        let meta = prop(&p, "Metadata");
        assert_eq!(meta.get("mpris:trackid"), id.as_ref());
        assert_eq!(
            meta.get("mpris:artUrl").and_then(Value::as_str),
            Some("file:///cache/a%20b.jpg")
        );

        // Another track: a new id.
        let mut out = Out::default();
        s.track.as_mut().unwrap().title = "Second".into();
        p.update(&s, &mut out);
        assert_eq!(changed(&out), ["Metadata"]);
        assert_ne!(prop(&p, "Metadata").get("mpris:trackid"), id.as_ref());

        // Nothing loaded.
        let mut out = Out::default();
        p.update(&NowPlaying::default(), &mut out);
        assert!(changed(&out).contains(&"Metadata".to_owned()));
        assert_eq!(prop(&p, "PlaybackStatus").as_str(), Some("Stopped"));
        assert_eq!(prop(&p, "Metadata"), Value::vardict(Vec::new()));
    }

    #[test]
    fn metadata_fields() {
        let mut p = Player::new();
        p.update(&song(), &mut Out::default());
        let m = prop(&p, "Metadata");
        assert_eq!(m.sig(), "a{sv}");
        assert_eq!(
            m.get("xesam:title").and_then(Value::as_str),
            Some("Paper Boats")
        );
        assert_eq!(m.get("xesam:artist").unwrap().str_items(), ["The Invented"]);
        assert_eq!(
            m.get("xesam:album").and_then(Value::as_str),
            Some("Harbour")
        );
        assert_eq!(
            m.get("mpris:length").and_then(Value::as_i64),
            Some(200_000_000)
        );
        assert_eq!(
            m.get("xesam:url").and_then(Value::as_str),
            Some("file:///music/Paper%20Boats%20%231.flac")
        );
        assert_eq!(
            m.get("mpris:trackid").unwrap().unwrap_variant(),
            &Value::Path("/org/winplayer/track/1".into())
        );
        assert_eq!(prop(&p, "Volume").as_f64(), Some(f64::from(0.8f32)));
        assert_eq!(prop(&p, "CanSeek").as_bool(), Some(true));
        assert!(p.props(ROOT).is_some());
        assert!(p.props("org.example").is_none());
    }

    #[test]
    fn position_is_extrapolated_and_jumps_are_seeks() {
        let mut p = Player::new();
        let mut out = Out::default();
        let mut s = song();
        s.position = 10.0;
        p.update(&s, &mut out);
        let pos = prop(&p, "Position").as_i64().unwrap();
        assert!((10_000_000..10_500_000).contains(&pos), "{pos}");
        // Paused: it stands still.
        s.state = PlayState::Paused;
        s.position = 11.5;
        p.update(&s, &mut out);
        assert_eq!(prop(&p, "Position").as_i64(), Some(11_500_000));
        assert!(out.msgs.iter().all(|m| m.member != "Seeked"));
        // A jump is a seek, reported once.
        s.position = 90.0;
        p.update(&s, &mut out);
        let seeks: Vec<&Msg> = out.msgs.iter().filter(|m| m.member == "Seeked").collect();
        assert_eq!(seeks.len(), 1);
        assert_eq!(seeks[0].body, [Value::I64(90_000_000)]);
        p.seeked(5.0, &mut out);
        assert_eq!(out.msgs.last().unwrap().body, [Value::I64(5_000_000)]);
        // Never past the end.
        s.position = 500.0;
        p.update(&s, &mut out);
        assert_eq!(prop(&p, "Position").as_i64(), Some(200_000_000));
    }

    fn call(p: &mut Player, member: &str, args: Vec<Value>) -> Vec<Event> {
        let mut out = Out::default();
        p.call(&Msg::call("", PATH, PLAYER, member).args(args), &mut out)
            .unwrap();
        out.events
    }

    #[test]
    fn methods_become_events() {
        let mut p = Player::new();
        let mut s = song();
        s.state = PlayState::Paused;
        s.position = 50.0;
        p.update(&s, &mut Out::default());
        for (member, cmd) in [
            ("PlayPause", Command::PlayPause),
            ("Play", Command::Play),
            ("Pause", Command::Pause),
            ("Stop", Command::Stop),
            ("Next", Command::Next),
            ("Previous", Command::Prev),
            ("Raise", Command::ShowWindow),
            ("Quit", Command::Exit),
        ] {
            assert_eq!(
                call(&mut p, member, vec![]),
                [Event::Command(cmd)],
                "{member}"
            );
        }
        assert_eq!(
            call(&mut p, "Seek", vec![Value::I64(5_000_000)]),
            [Event::SeekTo(55.0)]
        );
        assert_eq!(
            call(&mut p, "Seek", vec![Value::I64(-90_000_000)]),
            [Event::SeekTo(0.0)]
        );
        assert_eq!(
            call(&mut p, "Seek", vec![Value::I64(900_000_000)]),
            [Event::Command(Command::Next)]
        );
        let id = Value::Path("/org/winplayer/track/1".into());
        assert_eq!(
            call(
                &mut p,
                "SetPosition",
                vec![id.clone(), Value::I64(120_000_000)]
            ),
            [Event::SeekTo(120.0)]
        );
        assert!(call(&mut p, "SetPosition", vec![id.clone(), Value::I64(-1)]).is_empty());
        assert!(call(&mut p, "SetPosition", vec![id, Value::I64(201_000_000)]).is_empty());
        let stale = Value::Path("/org/winplayer/track/0".into());
        assert!(call(&mut p, "SetPosition", vec![stale, Value::I64(1)]).is_empty());
        assert_eq!(
            call(&mut p, "OpenUri", vec![Value::str("file:///m/a%20b.mp3")]),
            [Event::Open(vec!["/m/a b.mp3".into()])]
        );
        let mut out = Out::default();
        let bad = Msg::call("", PATH, PLAYER, "OpenUri").args(vec![Value::str("https://x/y")]);
        assert!(p.call(&bad, &mut out).is_err());
        assert!(p
            .call(&Msg::call("", PATH, PLAYER, "Nope"), &mut out)
            .is_err());
        assert!(p
            .call(&Msg::call("", PATH, PLAYER, "Seek"), &mut out)
            .is_err());

        p.set(PLAYER, "Volume", &Value::variant(Value::F64(1.5)), &mut out)
            .unwrap();
        assert_eq!(out.events, [Event::SetVolume(1.0)]);
        assert!(p.set(PLAYER, "Metadata", &Value::U8(0), &mut out).is_err());
        assert!(p.set(PLAYER, "Volume", &Value::str("x"), &mut out).is_err());
    }
}
