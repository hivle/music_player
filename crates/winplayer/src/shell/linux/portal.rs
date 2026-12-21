//! File dialogs and the dark / light preference.
//!
//! **Dialogs** go through the desktop portal
//! (`org.freedesktop.portal.FileChooser`), which shows the desktop's own
//! file chooser. Without a portal (or when it fails before showing
//! anything) a `zenity` or `kdialog` process is used instead; with neither
//! the result is [`DialogResult::Unavailable`]. A dialog runs on its own
//! short-lived thread ([`run`]); the caller never waits.
//!
//! **Colour scheme**: the portal's `org.freedesktop.appearance`
//! `color-scheme` setting ([`scheme_of`]), read once and then followed
//! through `SettingChanged`.

use std::process::{Command as Process, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use wp_core::formats::AUDIO_EXTENSIONS;

use super::conn::{CallError, Conn};
use super::wire::{Msg, Value};
use super::{file_uri, path_from_uri};

/// The portal's bus name.
pub const NAME: &str = "org.freedesktop.portal.Desktop";
/// The portal's object.
pub const PATH: &str = "/org/freedesktop/portal/desktop";
/// The settings interface.
pub const SETTINGS: &str = "org.freedesktop.portal.Settings";
/// The namespace of the colour-scheme setting.
pub const APPEARANCE: &str = "org.freedesktop.appearance";
/// The interface of a pending request (its `Response` signal).
pub const REQUEST: &str = "org.freedesktop.portal.Request";
const FILE_CHOOSER: &str = "org.freedesktop.portal.FileChooser";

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

impl ColorScheme {
    pub(super) fn code(self) -> u8 {
        self as u8
    }

    pub(super) fn from_code(c: u8) -> ColorScheme {
        match c {
            1 => ColorScheme::Dark,
            2 => ColorScheme::Light,
            _ => ColorScheme::NoPreference,
        }
    }
}

/// The preference in a `color-scheme` value (`u`, possibly inside
/// variants: `Read` wraps it twice, `ReadOne` and the signal once).
pub fn scheme_of(v: &Value) -> ColorScheme {
    match v.as_u32() {
        Some(1) => ColorScheme::Dark,
        Some(2) => ColorScheme::Light,
        _ => ColorScheme::NoPreference,
    }
}

/// The call that reads the colour scheme: `ReadOne`, or the older `Read`
/// (`legacy`) for portals that lack it.
pub fn read_scheme(legacy: bool) -> Msg {
    Msg::call(
        NAME,
        PATH,
        SETTINGS,
        if legacy { "Read" } else { "ReadOne" },
    )
    .args(vec![Value::str(APPEARANCE), Value::str("color-scheme")])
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

    fn start(&self) -> Option<&str> {
        self.start_dir
            .as_deref()
            .filter(|d| d.starts_with('/') && std::path::Path::new(d).is_dir())
    }

    /// The chosen paths as the caller gets them: the default extension is
    /// added to a saved name without one.
    fn finish(&self, mut paths: Vec<String>) -> DialogResult {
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

/// Both cases of a glob (`*.mp3` → `*.mp3`, `*.MP3`).
fn cased(globs: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(globs.len() * 2);
    for g in globs {
        out.push(g.clone());
        let up = g.to_ascii_uppercase();
        if up != *g {
            out.push(up);
        }
    }
    out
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

/// The portal request for `req`. `token` names the request object.
pub fn portal_call(req: &DialogRequest, token: &str) -> Msg {
    let mut opts = vec![
        ("handle_token", Value::str(token)),
        ("modal", Value::Bool(true)),
    ];
    match req.kind {
        DialogKind::OpenFiles => opts.push(("multiple", Value::Bool(true))),
        DialogKind::Folder => opts.push(("directory", Value::Bool(true))),
        DialogKind::SaveFile if !req.file_name.is_empty() => {
            opts.push(("current_name", Value::str(&req.file_name)));
        }
        _ => {}
    }
    let filter = |f: &Filter| {
        Value::Struct(vec![
            Value::str(&f.name),
            Value::Array(
                "(us)".into(),
                cased(&f.globs)
                    .into_iter()
                    .map(|g| Value::Struct(vec![Value::U32(0), Value::Str(g)]))
                    .collect(),
            ),
        ])
    };
    if let Some(first) = req.filters.first() {
        opts.push((
            "filters",
            Value::Array("(sa(us))".into(), req.filters.iter().map(filter).collect()),
        ));
        opts.push(("current_filter", filter(first)));
    }
    if let Some(dir) = req.start() {
        let mut bytes = dir.as_bytes().to_vec();
        bytes.push(0);
        opts.push(("current_folder", Value::Bytes(bytes)));
    }
    let method = if req.kind == DialogKind::SaveFile {
        "SaveFile"
    } else {
        "OpenFile"
    };
    let parent = req
        .parent_xid
        .map_or(String::new(), |x| format!("x11:{x:x}"));
    Msg::call(NAME, PATH, FILE_CHOOSER, method).args(vec![
        Value::Str(parent),
        Value::str(&req.title),
        Value::vardict(opts),
    ])
}

/// The request object the portal will use for `token` on the connection
/// named `unique_name` (so its `Response` can be recognised even if it
/// arrives before the call's reply).
pub fn request_path(unique_name: &str, token: &str) -> String {
    let sender = unique_name.trim_start_matches(':').replace('.', "_");
    format!("{PATH}/request/{sender}/{token}")
}

/// Where the `Response` of the dialog on screen is delivered.
#[derive(Debug)]
pub struct Waiter {
    /// The request's token (the last element of its object path).
    pub token: String,
    /// The reader thread sends the `Response` here.
    pub tx: mpsc::Sender<Msg>,
}

impl Waiter {
    /// `m` is the `Response` of this dialog.
    pub fn wants(&self, m: &Msg) -> bool {
        m.path
            .strip_suffix(&self.token)
            .is_some_and(|p| p.ends_with('/'))
    }
}

/// Shows `req` through the portal. `None` = the portal could not show it
/// (absent, failed, or silent for `timeout`): use the fallback. `register`
/// installs (`Some`) and removes (`None`) the [`Waiter`].
pub fn via_portal(
    conn: &Conn,
    req: &DialogRequest,
    serial: u32,
    timeout: Duration,
    register: &dyn Fn(Option<Waiter>),
) -> Option<DialogResult> {
    let token = format!("winplayer{serial}");
    let (tx, rx) = mpsc::channel();
    register(Some(Waiter {
        token: token.clone(),
        tx: tx.clone(),
    }));
    let reply = conn.call_blocking(portal_call(req, &token), timeout);
    if let Some(handle) = reply.as_ref().ok().map(|m| m.arg_str(0)) {
        // Portals before 0.9 choose the request's path themselves.
        let last = handle.rsplit('/').next().unwrap_or("");
        if last != token && !last.is_empty() {
            register(Some(Waiter {
                token: last.to_owned(),
                tx: tx.clone(),
            }));
        }
    }
    drop(tx);
    let result = match reply {
        // The user is choosing: wait as long as it takes. The sender is
        // dropped if the portal goes away.
        Ok(_) => Some(match rx.recv() {
            Ok(m) if m.arg(0).and_then(Value::as_u32) == Some(0) => {
                let uris = m.arg(1).and_then(|r| r.get("uris"));
                let paths = uris
                    .map(Value::str_items)
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(path_from_uri)
                    .collect();
                req.finish(paths)
            }
            _ => DialogResult::Cancelled,
        }),
        Err(e) => {
            if e.name == CallError::TIMEOUT {
                // It may still come up later: take the request back.
                conn.send(Msg::call(
                    NAME,
                    &request_path(conn.name(), &token),
                    REQUEST,
                    "Close",
                ));
            }
            None
        }
    };
    register(None);
    result
}

/// A helper program that shows file dialogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    /// GTK's `zenity`.
    Zenity,
    /// KDE's `kdialog`.
    Kdialog,
}

/// The arguments that make `tool` show `req`.
pub fn tool_args(tool: Tool, req: &DialogRequest) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    let mut push = |s: &str| a.push(s.to_owned());
    let start = req.start().map(|d| format!("{}/", d.trim_end_matches('/')));
    let seed = match (&start, req.kind) {
        (Some(d), DialogKind::SaveFile) => Some(format!("{d}{}", req.file_name)),
        (Some(d), _) => Some(d.clone()),
        (None, DialogKind::SaveFile) if !req.file_name.is_empty() => Some(req.file_name.clone()),
        _ => None,
    };
    match tool {
        Tool::Zenity => {
            push("--file-selection");
            push("--title");
            push(&req.title);
            match req.kind {
                DialogKind::OpenFiles => {
                    push("--multiple");
                    push("--separator");
                    push("\n");
                }
                DialogKind::OpenFile => {}
                DialogKind::Folder => push("--directory"),
                DialogKind::SaveFile => {
                    push("--save");
                    push("--confirm-overwrite");
                }
            }
            if let Some(s) = &seed {
                push("--filename");
                push(s);
            }
            for f in &req.filters {
                push("--file-filter");
                push(&format!("{} | {}", f.name, cased(&f.globs).join(" ")));
            }
        }
        Tool::Kdialog => {
            push("--title");
            push(&req.title);
            if let Some(x) = req.parent_xid {
                push("--attach");
                push(&x.to_string());
            }
            push(match req.kind {
                DialogKind::OpenFiles | DialogKind::OpenFile => "--getopenfilename",
                DialogKind::Folder => "--getexistingdirectory",
                DialogKind::SaveFile => "--getsavefilename",
            });
            push(seed.as_deref().unwrap_or("."));
            if req.kind != DialogKind::Folder && !req.filters.is_empty() {
                let filters: Vec<String> = req
                    .filters
                    .iter()
                    .map(|f| {
                        format!(
                            "{} ({})",
                            f.name.replace(['(', ')'], ""),
                            cased(&f.globs).join(" ")
                        )
                    })
                    .collect();
                push(&filters.join("\n"));
            }
            if req.kind == DialogKind::OpenFiles {
                push("--multiple");
                push("--separate-output");
            }
        }
    }
    a
}

/// Shows `req` with the first of `tools` (program, kind) that can be
/// started. Blocks until the dialog closes.
pub fn via_tool(req: &DialogRequest, tools: &[(&str, Tool)]) -> DialogResult {
    for (program, tool) in tools {
        let out = Process::new(program)
            .args(tool_args(*tool, req))
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let Ok(out) = out else {
            continue; // Not installed
        };
        if !out.status.success() {
            return DialogResult::Cancelled;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        return req.finish(
            text.lines()
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect(),
        );
    }
    DialogResult::Unavailable
}

/// The helper programs to try, the desktop's own first.
pub fn tools(qt_desktop: bool) -> [(&'static str, Tool); 2] {
    if qt_desktop {
        [("kdialog", Tool::Kdialog), ("zenity", Tool::Zenity)]
    } else {
        [("zenity", Tool::Zenity), ("kdialog", Tool::Kdialog)]
    }
}

/// The call that makes the file manager open a folder with `path`
/// selected (`org.freedesktop.FileManager1`).
pub fn show_items(path: &str) -> Msg {
    Msg::call(
        "org.freedesktop.FileManager1",
        "/org/freedesktop/FileManager1",
        "org.freedesktop.FileManager1",
        "ShowItems",
    )
    .args(vec![Value::strs(&[file_uri(path)]), Value::str("")])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_scheme_values() {
        let u = |n: u32| Value::U32(n);
        assert_eq!(scheme_of(&u(1)), ColorScheme::Dark);
        assert_eq!(scheme_of(&Value::variant(u(2))), ColorScheme::Light);
        assert_eq!(
            scheme_of(&Value::variant(Value::variant(u(1)))),
            ColorScheme::Dark
        );
        assert_eq!(scheme_of(&u(0)), ColorScheme::NoPreference);
        assert_eq!(scheme_of(&u(7)), ColorScheme::NoPreference);
        assert_eq!(scheme_of(&Value::str("dark")), ColorScheme::NoPreference);
        for s in [
            ColorScheme::NoPreference,
            ColorScheme::Dark,
            ColorScheme::Light,
        ] {
            assert_eq!(ColorScheme::from_code(s.code()), s);
        }
        assert_eq!(read_scheme(false).member, "ReadOne");
        assert_eq!(read_scheme(true).member, "Read");
    }

    #[test]
    fn portal_requests() {
        let tmp = std::env::temp_dir();
        let dir = tmp.to_str().unwrap();
        let m = portal_call(
            &DialogRequest::open_audio_files(Some(dir), false).with_parent(0x1c0_0007),
            "tok1",
        );
        assert_eq!(m.member, "OpenFile");
        assert_eq!(m.arg_str(0), "x11:1c00007");
        assert_eq!(m.arg_str(1), "Open music files");
        let o = &m.body[2];
        assert_eq!(o.get("handle_token").and_then(Value::as_str), Some("tok1"));
        assert_eq!(o.get("multiple").and_then(Value::as_bool), Some(true));
        assert_eq!(o.get("directory"), None);
        let filters = o.get("filters").unwrap();
        assert_eq!(filters.unwrap_variant().sig(), "a(sa(us))");
        assert_eq!(filters.items().len(), 2);
        let globs: Vec<&str> = filters.items()[0].items()[1]
            .items()
            .iter()
            .map(|g| g.items()[1].as_str().unwrap())
            .collect();
        assert!(globs.contains(&"*.flac") && globs.contains(&"*.FLAC"));
        assert!(globs.contains(&"*.cue") && globs.contains(&"*.M3U8"));
        assert_eq!(
            filters.items()[1].items()[1].items().len(),
            1,
            "* has one case"
        );
        let mut folder = dir.as_bytes().to_vec();
        folder.push(0);
        assert_eq!(
            o.get("current_folder").unwrap().unwrap_variant(),
            &Value::Bytes(folder)
        );

        let m = portal_call(&DialogRequest::pick_folder(Some("/no/such/dir"), true), "t");
        assert_eq!(m.arg_str(0), "");
        assert_eq!(m.arg_str(1), "添加音乐文件夹");
        assert_eq!(
            m.body[2].get("directory").and_then(Value::as_bool),
            Some(true)
        );
        assert_eq!(m.body[2].get("current_folder"), None);
        assert_eq!(m.body[2].get("filters"), None);

        let m = portal_call(
            &DialogRequest::save_playlist_file(None, "A/B: mix.", false),
            "t",
        );
        assert_eq!(m.member, "SaveFile");
        assert_eq!(
            m.body[2].get("current_name").and_then(Value::as_str),
            Some("A_B_ mix.m3u8")
        );
        assert_eq!(
            request_path(":1.42", "tok1"),
            "/org/freedesktop/portal/desktop/request/1_42/tok1"
        );
    }

    #[test]
    fn results_are_fitted_to_the_request() {
        let open = DialogRequest::open_audio_files(None, false);
        assert_eq!(
            open.finish(vec!["/a.mp3".into(), "rel.mp3".into(), "/b.mp3".into()]),
            DialogResult::Picked(vec!["/a.mp3".into(), "/b.mp3".into()])
        );
        assert_eq!(open.finish(vec![]), DialogResult::Cancelled);
        let one = DialogRequest::open_playlist_file(None, false);
        assert_eq!(
            one.finish(vec!["/a.m3u".into(), "/b.m3u".into()]),
            DialogResult::Picked(vec!["/a.m3u".into()])
        );
        let save = DialogRequest::save_playlist_file(None, "", true);
        assert_eq!(save.file_name, "歌单.m3u8");
        assert_eq!(
            save.finish(vec!["/d/My list".into()]),
            DialogResult::Picked(vec!["/d/My list.m3u8".into()])
        );
        assert_eq!(
            save.finish(vec!["/d.d/list.m3u".into()]),
            DialogResult::Picked(vec!["/d.d/list.m3u".into()])
        );
        assert_eq!(safe_file_name("a<b>|c?. ", "x"), "a_b__c_");
        assert_eq!(safe_file_name(" .", "x"), "x");
    }

    #[test]
    fn helper_program_arguments() {
        let tmp = std::env::temp_dir();
        let dir = tmp.to_str().unwrap().trim_end_matches('/').to_owned();
        let a = tool_args(
            Tool::Zenity,
            &DialogRequest::open_audio_files(Some(&dir), false),
        );
        assert_eq!(a[..3], ["--file-selection", "--title", "Open music files"]);
        assert!(a
            .windows(3)
            .any(|w| w == ["--multiple", "--separator", "\n"]));
        assert!(a
            .windows(2)
            .any(|w| w[0] == "--filename" && w[1] == format!("{dir}/")));
        assert!(a
            .windows(2)
            .any(|w| w[0] == "--file-filter"
                && w[1].starts_with("Music and playlists | *.aac *.AAC ")));
        assert!(a
            .windows(2)
            .any(|w| w == ["--file-filter", "All files | *"]));
        let a = tool_args(
            Tool::Zenity,
            &DialogRequest::save_playlist_file(Some(&dir), "Mix", false),
        );
        assert!(a.contains(&"--save".to_owned()) && a.contains(&"--confirm-overwrite".to_owned()));
        assert!(a.contains(&format!("{dir}/Mix.m3u8")));
        let a = tool_args(Tool::Zenity, &DialogRequest::pick_folder(None, false));
        assert!(a.contains(&"--directory".to_owned()) && !a.contains(&"--filename".to_owned()));

        let a = tool_args(
            Tool::Kdialog,
            &DialogRequest::open_audio_files(Some(&dir), false).with_parent(77),
        );
        assert_eq!(
            a[..5],
            [
                "--title",
                "Open music files",
                "--attach",
                "77",
                "--getopenfilename"
            ]
        );
        assert_eq!(a[5], format!("{dir}/"));
        assert!(a[6].starts_with("Music and playlists (*.aac *.AAC "));
        assert!(a[6].ends_with("\nAll files (*)"));
        assert_eq!(a[7..], ["--multiple", "--separate-output"]);
        let a = tool_args(Tool::Kdialog, &DialogRequest::pick_folder(None, false));
        assert_eq!(a[2..], ["--getexistingdirectory", "."]);
        let a = tool_args(
            Tool::Kdialog,
            &DialogRequest::open_playlist_file(None, false),
        );
        assert!(a[4].starts_with("Playlists *.m3u, *.m3u8 (*.m3u *.M3U "));
    }

    fn script(name: &str, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("wp-portal-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("tool");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.to_str().unwrap().to_owned()
    }

    fn cleanup(program: &str) {
        let _ = std::fs::remove_dir_all(std::path::Path::new(program).parent().unwrap());
    }

    #[test]
    fn helper_programs_are_run_and_their_output_parsed() {
        let _one = crate::shell::linux::conn::lock(&crate::shell::linux::SCRIPT_LOCK);
        let req = DialogRequest::open_audio_files(None, false);
        // Nothing installed.
        assert_eq!(
            via_tool(&req, &[("/no/such/zenity", Tool::Zenity)]),
            DialogResult::Unavailable
        );
        // The first tool is missing, the second answers.
        let ok = script("ok", "printf '/m/a b.mp3\\n/m/c.flac\\n'");
        assert_eq!(
            via_tool(
                &req,
                &[("/no/such/kdialog", Tool::Kdialog), (&ok, Tool::Zenity)]
            ),
            DialogResult::Picked(vec!["/m/a b.mp3".into(), "/m/c.flac".into()])
        );
        cleanup(&ok);
        // Cancel = exit status 1; the next tool is not asked.
        let cancel = script("cancel", "exit 1");
        assert_eq!(
            via_tool(
                &req,
                &[(&cancel, Tool::Zenity), ("/no/such", Tool::Kdialog)]
            ),
            DialogResult::Cancelled
        );
        cleanup(&cancel);
        // The arguments arrive intact (title with spaces, newline separator).
        let echo = script(
            "echo",
            "[ \"$2\" = --title ] && [ \"$3\" = 'Open music files' ] && echo \"/got/$1\"",
        );
        assert_eq!(
            via_tool(
                &DialogRequest::open_playlist_file(None, false),
                &[(&echo, Tool::Zenity)]
            ),
            DialogResult::Cancelled
        );
        assert_eq!(
            via_tool(&req, &[(&echo, Tool::Zenity)]),
            DialogResult::Picked(vec!["/got/--file-selection".into()])
        );
        cleanup(&echo);
    }

    #[test]
    fn show_items_call() {
        let m = show_items("/m/a b/Song #1.flac");
        assert_eq!(m.member, "ShowItems");
        assert_eq!(m.body[0].str_items(), ["file:///m/a%20b/Song%20%231.flac"]);
        assert_eq!(m.arg_str(1), "");
    }

    #[test]
    fn a_waiter_takes_only_its_own_response() {
        let (tx, _rx) = mpsc::channel();
        let w = Waiter {
            token: "winplayer3".into(),
            tx,
        };
        let at = |p: &str| Msg::signal(p, REQUEST, "Response");
        assert!(w.wants(&at(
            "/org/freedesktop/portal/desktop/request/1_42/winplayer3"
        )));
        assert!(!w.wants(&at(
            "/org/freedesktop/portal/desktop/request/1_42/winplayer33"
        )));
        assert!(!w.wants(&at(
            "/org/freedesktop/portal/desktop/request/1_42/xwinplayer3"
        )));
    }
}
