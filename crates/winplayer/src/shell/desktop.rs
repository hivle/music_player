//! What the desktop integrations of Linux ([`super::linux`], D-Bus) and
//! macOS ([`super::macos`], AppKit) have in common: the events they send,
//! what they are told about the player, the file dialogs they can show, and
//! `file://` URIs. The host (`crate::app::unix`) is written against these.

use wp_audio::engine::PlayState;
use wp_core::formats::AUDIO_EXTENSIONS;
use wp_core::track::TrackInfo;

use crate::app::Command;

/// Something the desktop asked for or told us. Delivered to the callback
/// of `Desktop::start`, on a worker thread on Linux and on the UI thread or a
/// worker thread on macOS.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A tray click ([`Command::ShowWindow`]), a tray menu item, one wheel
    /// notch over the tray icon ([`Command::VolumeUp`] /
    /// [`Command::VolumeDown`]), a media key or MPRIS method, or a click on
    /// the notification ([`Command::ShowWindow`]).
    Command(Command),
    /// MPRIS: seek to this position (seconds, inside the track).
    SeekTo(f64),
    /// MPRIS: set the volume (0 … 1).
    SetVolume(f32),
    /// MPRIS `OpenUri`: play these files (absolute paths).
    Open(Vec<String>),
    /// `Desktop::has_tray` changed to this.
    TrayChanged(bool),
    /// The tray host has no menu support of its own and wants the tray
    /// menu shown at this screen position.
    TrayMenu {
        /// Screen x.
        x: i32,
        /// Screen y.
        y: i32,
    },
    /// The system's dark / light preference is now this.
    ColorScheme(ColorScheme),
    /// Whether the desktop wants less motion (its animations are switched
    /// off), once it has answered. Linux only.
    LessMotion(bool),
    /// The dialog started with `Desktop::show_dialog(token, ..)` ended.
    Dialog {
        /// The caller's token.
        token: u32,
        /// What the user chose.
        result: DialogResult,
    },
}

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
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(in crate::shell) fn same_track(&self, o: &TrackMeta) -> bool {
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
    /// "Play" would do something, also with nothing loaded.
    pub can_play: bool,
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
            can_play: false,
        }
    }
}

/// The system-wide dark / light preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorScheme {
    /// No preference (or no portal): the app's own default applies.
    #[default]
    NoPreference,
    /// Prefer dark.
    Dark,
    /// Prefer light.
    Light,
}

// (macOS tells it to the window backend, not to us.)
#[cfg_attr(target_os = "macos", allow(dead_code))]
impl ColorScheme {
    pub(in crate::shell) fn code(self) -> u8 {
        self as u8
    }

    pub(in crate::shell) fn from_code(c: u8) -> ColorScheme {
        match c {
            1 => ColorScheme::Dark,
            2 => ColorScheme::Light,
            _ => ColorScheme::NoPreference,
        }
    }
}

/// What a dialog picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogKind {
    /// Existing files, any number.
    OpenFiles,
    /// One existing file.
    OpenFile,
    /// One folder.
    Folder,
    /// A file to write (asks before overwriting).
    SaveFile,
}

/// One entry of a dialog's file-type list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    /// The label ("Music and playlists").
    pub name: String,
    /// Lower-case glob patterns (`*.mp3`); the upper-case forms are added
    /// when the dialog is built (Linux globs are case-sensitive). `*` =
    /// everything.
    pub globs: Vec<String>,
}

/// A file dialog to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogRequest {
    /// What to pick.
    pub kind: DialogKind,
    /// The window title.
    pub title: String,
    /// The folder to start in (ignored unless it exists).
    pub start_dir: Option<String>,
    /// [`DialogKind::SaveFile`]: the suggested file name.
    pub file_name: String,
    /// [`DialogKind::SaveFile`]: appended (`.m3u8`) when the chosen name has
    /// no extension.
    pub default_ext: String,
    /// File types; the first is preselected. Empty = no filter.
    pub filters: Vec<Filter>,
    /// The X11 window the dialog belongs to (it is kept above it).
    pub parent_xid: Option<u32>,
}

fn tr(zh: bool, en: &str, cn: &str) -> String {
    (if zh { cn } else { en }).to_owned()
}

fn all_files(zh: bool) -> Filter {
    Filter {
        name: tr(zh, "All files", "所有文件"),
        globs: vec!["*".into()],
    }
}

/// A file-name-safe default name: `\ / : * ? " < > |` and control
/// characters become `_`, trailing dots and spaces go (the same rule as the
/// Windows dialog's `safe_file_name`, so an exported list has one name on
/// every system).
pub fn safe_file_name(name: &str, fallback: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| {
            if (c as u32) < 32 || "\\/:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    while s.ends_with(['.', ' ']) {
        s.pop();
    }
    if s.is_empty() {
        fallback.to_owned()
    } else {
        s
    }
}

impl DialogRequest {
    fn new(kind: DialogKind, title: String, start: Option<&str>) -> DialogRequest {
        DialogRequest {
            kind,
            title,
            start_dir: start.map(str::to_owned),
            file_name: String::new(),
            default_ext: String::new(),
            filters: Vec::new(),
            parent_xid: None,
        }
    }

    /// "Open music files": any number of audio files, playlists and CUE
    /// sheets.
    pub fn open_audio_files(start: Option<&str>, zh: bool) -> DialogRequest {
        let mut globs: Vec<String> = AUDIO_EXTENSIONS.iter().map(|e| format!("*{e}")).collect();
        globs.extend(["*.m3u", "*.m3u8", "*.cue"].map(String::from));
        DialogRequest {
            filters: vec![
                Filter {
                    name: tr(zh, "Music and playlists", "音乐和歌单"),
                    globs,
                },
                all_files(zh),
            ],
            ..DialogRequest::new(
                DialogKind::OpenFiles,
                tr(zh, "Open music files", "打开音乐文件"),
                start,
            )
        }
    }

    /// "Add a music folder".
    pub fn pick_folder(start: Option<&str>, zh: bool) -> DialogRequest {
        DialogRequest::new(
            DialogKind::Folder,
            tr(zh, "Add a music folder", "添加音乐文件夹"),
            start,
        )
    }

    /// "Import playlist": one `.m3u` / `.m3u8`.
    pub fn open_playlist_file(start: Option<&str>, zh: bool) -> DialogRequest {
        DialogRequest {
            filters: vec![
                Filter {
                    name: tr(zh, "Playlists (*.m3u, *.m3u8)", "歌单 (*.m3u, *.m3u8)"),
                    globs: vec!["*.m3u".into(), "*.m3u8".into()],
                },
                all_files(zh),
            ],
            ..DialogRequest::new(
                DialogKind::OpenFile,
                tr(zh, "Import playlist", "导入歌单"),
                start,
            )
        }
    }

    /// "Export playlist": a `.m3u8` to save, named after the playlist.
    pub fn save_playlist_file(start: Option<&str>, name: &str, zh: bool) -> DialogRequest {
        let mut file_name = safe_file_name(name, if zh { "歌单" } else { "Playlist" });
        file_name.push_str(".m3u8");
        DialogRequest {
            file_name,
            default_ext: ".m3u8".into(),
            filters: vec![Filter {
                name: tr(zh, "M3U8 playlist (*.m3u8)", "M3U8 歌单 (*.m3u8)"),
                globs: vec!["*.m3u8".into()],
            }],
            ..DialogRequest::new(
                DialogKind::SaveFile,
                tr(zh, "Export playlist", "导出歌单"),
                start,
            )
        }
    }

    /// Sets the X11 window the dialog belongs to.
    pub fn with_parent(mut self, xid: u32) -> DialogRequest {
        self.parent_xid = Some(xid);
        self
    }

    pub(in crate::shell) fn start(&self) -> Option<&str> {
        self.start_dir
            .as_deref()
            .filter(|d| d.starts_with('/') && std::path::Path::new(d).is_dir())
    }

    /// The chosen paths as the caller gets them: the default extension is
    /// added to a saved name without one.
    pub(in crate::shell) fn finish(&self, mut paths: Vec<String>) -> DialogResult {
        paths.retain(|p| p.starts_with('/'));
        if self.kind != DialogKind::OpenFiles {
            paths.truncate(1);
        }
        if self.kind == DialogKind::SaveFile && !self.default_ext.is_empty() {
            for p in &mut paths {
                let name = p.rsplit('/').next().unwrap_or("");
                if !name.trim_start_matches('.').contains('.') {
                    p.push_str(&self.default_ext);
                }
            }
        }
        if paths.is_empty() {
            DialogResult::Cancelled
        } else {
            DialogResult::Picked(paths)
        }
    }
}

/// How a dialog ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogResult {
    /// The chosen absolute paths (one unless the dialog was
    /// [`DialogKind::OpenFiles`]; never empty).
    Picked(Vec<String>),
    /// The user closed the dialog without choosing.
    Cancelled,
    /// No dialog could be shown: no portal and neither `zenity` nor
    /// `kdialog`.
    Unavailable,
}

/// `file://` URI of an absolute path.
pub fn file_uri(path: &str) -> String {
    let mut s = String::with_capacity(path.len() + 8);
    s.push_str("file://");
    for &b in path.as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

/// The absolute path a local `file://` URI names. `None` for other
/// schemes, other hosts, bad escapes and paths that are not UTF-8.
pub fn path_from_uri(uri: &str) -> Option<String> {
    let rest = uri
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("file://"))
        .map(|_| &uri[7..])?;
    let slash = rest.find('/')?;
    let (host, path) = rest.split_at(slash);
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return None;
    }
    let b = path.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok().filter(|&c| c != 0)?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A position this far (seconds) from where playback should be by now is a
/// jump.
#[cfg(any(target_os = "macos", test))]
const JUMP: f64 = 0.5;

/// What a system that counts the playback position on by itself was told
/// last, to tell it only of changes.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Default)]
pub(in crate::shell) struct Told {
    last: Option<(NowPlaying, std::time::Instant)>,
}

#[cfg(any(target_os = "macos", test))]
impl Told {
    /// Whether `now`, at the time `at`, is not what follows from what was
    /// told last. If so it counts as told.
    pub(in crate::shell) fn is_news(&mut self, now: &NowPlaying, at: std::time::Instant) -> bool {
        let known = self.last.as_ref().is_some_and(|(n, since)| {
            let mut position = n.position;
            if n.state == PlayState::Playing {
                position += at.saturating_duration_since(*since).as_secs_f64();
            }
            n.track == now.track
                && (n.track.is_none()
                    || (n.state == now.state && (position - now.position).abs() <= JUMP))
        });
        if !known {
            self.last = Some((now.clone(), at));
        }
        !known
    }

    /// The next one is news.
    pub(in crate::shell) fn forget(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn only_what_cannot_be_foreseen_is_news() {
        let t0 = Instant::now();
        let after = |s: f64| t0 + Duration::from_secs_f64(s);
        let track = |title: &str| TrackMeta {
            title: title.into(),
            path: format!("/m/{title}.flac"),
            length: 200.0,
            ..TrackMeta::default()
        };
        let mut now = NowPlaying {
            track: Some(track("One")),
            state: PlayState::Playing,
            position: 10.0,
            ..NowPlaying::default()
        };
        let mut told = Told::default();
        assert!(told.is_news(&now, t0));
        assert!(!told.is_news(&now, t0));
        now.position = 40.2;
        now.volume = 0.5;
        assert!(!told.is_news(&now, after(30.0)), "as it plays on");
        now.position = 90.0;
        assert!(told.is_news(&now, after(31.0)), "a seek");
        now.state = PlayState::Paused;
        assert!(told.is_news(&now, after(31.1)));
        assert!(!told.is_news(&now, after(500.0)), "it stands still");
        if let Some(t) = &mut now.track {
            t.art = Some("/c/1.jpg".into());
        }
        assert!(told.is_news(&now, after(501.0)), "its cover came");
        now.track = Some(track("Two"));
        assert!(told.is_news(&now, after(502.0)));
        told.forget();
        assert!(told.is_news(&now, after(502.0)));
        now = NowPlaying::default();
        assert!(told.is_news(&now, after(503.0)), "nothing is loaded");
        now.position = 3.0;
        assert!(!told.is_news(&now, after(504.0)));
    }
}
