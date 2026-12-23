//! UTF-8 path helpers and the few file-system operations the app needs.
//!
//! Paths in WinPlayer's data model are UTF-8 `String`s (see
//! `docs/ARCHITECTURE.md`); they become a `&Path` only at the file-system
//! call (`Path::new(s)`, which is Unicode-correct on Windows too). Names that
//! are not valid Unicode are skipped, never stored lossily.
//!
//! # Lexical helpers
//!
//! [`parent`], [`filename`], [`stem`], [`extension_lower`], [`join`],
//! [`normalize`], [`absolute`], [`relative_to`] and [`same_path`] work on the
//! text alone (no file-system access, except [`absolute`] reading the current
//! directory). They accept both `/` and `\` as separators on every platform,
//! because playlists and settings may hold paths written on either, and they
//! write [`SEPARATOR`] (the native one) where they produce a separator.
//!
//! On Windows they also understand drive letters (`C:\`, drive-relative
//! `C:x`), root-relative paths (`\x`), UNC shares (`\\server\share\`) and
//! verbatim / device prefixes (`\\?\C:\`, `\\?\UNC\server\share\`, `\\.\`),
//! and compare case-insensitively the way NTFS does. Elsewhere the only root
//! is `/` and comparisons are exact. (A `\` inside a Linux file name is
//! therefore read as a separator; Linux is a development platform only.)
//!
//! # File system
//!
//! [`read_file`] (with a size cap), [`write_file_atomic`] (temporary file,
//! then rename over the target), [`file_stat`], [`create_dirs`],
//! [`list_files`], [`exists`] / [`is_file`] / [`is_dir`], and the two
//! locations [`app_data_dir`] and [`exe_dir`]. [`seal`] ends all writing in
//! a directory (uninstalling).

use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::RwLock;
use std::time::UNIX_EPOCH;

#[cfg(test)]
#[path = "paths_tests.rs"]
mod tests;

/// The native path separator: `\` on Windows, `/` elsewhere.
pub const SEPARATOR: char = if cfg!(windows) { '\\' } else { '/' };

/// Default size cap for [`read_file`]: 64 MiB.
pub const DEFAULT_READ_LIMIT: u64 = 64 << 20;

// ---------------------------------------------------------------------------
// Path syntax: Windows or POSIX
// ---------------------------------------------------------------------------

/// Which path syntax the lexical helpers follow. The public functions use
/// [`Style::NATIVE`]; tests exercise both styles on every platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Style {
    windows: bool,
}

impl Style {
    const NATIVE: Style = Style {
        windows: cfg!(windows),
    };
    #[cfg(test)]
    const WINDOWS: Style = Style { windows: true };
    #[cfg(test)]
    const POSIX: Style = Style { windows: false };

    fn sep(self) -> char {
        if self.windows {
            '\\'
        } else {
            '/'
        }
    }
}

fn is_sep(c: char) -> bool {
    c == '/' || c == '\\'
}

fn is_sep_byte(b: u8) -> bool {
    b == b'/' || b == b'\\'
}

/// Index of the first separator at or after `from`, or `s.len()`.
fn next_sep(s: &[u8], from: usize) -> usize {
    s[from..]
        .iter()
        .position(|&b| is_sep_byte(b))
        .map_or(s.len(), |i| from + i)
}

/// Index after the run of separators starting at `from`.
fn skip_seps(s: &[u8], from: usize) -> usize {
    s[from..]
        .iter()
        .position(|&b| !is_sep_byte(b))
        .map_or(s.len(), |i| from + i)
}

/// The kind of root a path starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RootKind {
    /// No root: a relative path.
    None,
    /// `/` on POSIX; `\` alone (relative to the current drive) on Windows.
    Dir,
    /// `C:` with nothing after it (relative to that drive's current directory).
    Drive,
    /// `C:\`
    DriveDir,
    /// `\\server\share\`, `\\?\...`, `\\.\...`
    Share,
}

/// Splits `path` into its root (kind and byte length, including the
/// separators that follow it) and the rest.
fn split_root(path: &str, style: Style) -> (RootKind, usize) {
    let s = path.as_bytes();
    if !style.windows {
        let n = skip_seps(s, 0);
        return (if n > 0 { RootKind::Dir } else { RootKind::None }, n);
    }
    if s.len() >= 2 && s[0].is_ascii_alphabetic() && s[1] == b':' {
        let n = skip_seps(s, 2);
        return (
            if n > 2 {
                RootKind::DriveDir
            } else {
                RootKind::Drive
            },
            n,
        );
    }
    if s.len() >= 2 && is_sep_byte(s[0]) && is_sep_byte(s[1]) {
        // `\\?\` and `\\.\`: verbatim / device paths.
        if s.len() >= 4 && (s[2] == b'?' || s[2] == b'.') && is_sep_byte(s[3]) {
            // Extra separators after the prefix are skipped (and dropped by
            // `canonical_root`), so the root always has a first component.
            let first = skip_seps(s, 4);
            let rest = &s[first..];
            let end = if rest.len() >= 4
                && rest[..3].eq_ignore_ascii_case(b"UNC")
                && is_sep_byte(rest[3])
            {
                // \\?\UNC\server\share\
                let server_end = next_sep(s, skip_seps(s, first + 4));
                next_sep(s, skip_seps(s, server_end))
            } else {
                // \\?\C:\  or  \\?\Volume{...}\  or  \\.\COM1
                next_sep(s, first)
            };
            return (RootKind::Share, skip_seps(s, end));
        }
        if s.len() > 2 && !is_sep_byte(s[2]) {
            // \\server\share\
            let server_end = next_sep(s, 2);
            let share_end = next_sep(s, skip_seps(s, server_end));
            return (RootKind::Share, skip_seps(s, share_end));
        }
    }
    let n = skip_seps(s, 0);
    (if n > 0 { RootKind::Dir } else { RootKind::None }, n)
}

/// True if `kind` is a root that does not depend on the current directory.
fn is_absolute_root(kind: RootKind, style: Style) -> bool {
    match kind {
        RootKind::None | RootKind::Drive => false,
        RootKind::Dir => !style.windows,
        RootKind::DriveDir | RootKind::Share => true,
    }
}

/// The root in canonical form: one native separator for a root directory,
/// separators of a share turned native (verbatim paths kept as they are).
fn canonical_root(root: &str, kind: RootKind, style: Style) -> String {
    let sep = style.sep();
    match kind {
        RootKind::None => String::new(),
        RootKind::Dir => sep.to_string(),
        RootKind::Drive => root.to_owned(),
        RootKind::DriveDir => format!("{}{}", &root[..2], sep),
        RootKind::Share => {
            let b = root.as_bytes();
            let verbatim = b.len() >= 3 && b[2] == b'?';
            let mut out = String::with_capacity(root.len());
            let mut last_sep = false;
            for (i, c) in root.char_indices() {
                if is_sep(c) {
                    // The leading `\\` stays doubled; later runs collapse.
                    if i >= 2 && last_sep {
                        continue;
                    }
                    out.push(if verbatim { c } else { sep });
                    last_sep = true;
                } else {
                    out.push(c);
                    last_sep = false;
                }
            }
            if !last_sep {
                out.push(sep);
            }
            out
        }
    }
}

/// True if the root has a root directory, so `..` cannot climb above it.
fn root_has_dir(kind: RootKind) -> bool {
    matches!(kind, RootKind::Dir | RootKind::DriveDir | RootKind::Share)
}

// ---------------------------------------------------------------------------
// Lexical helpers
// ---------------------------------------------------------------------------

fn filename_in(path: &str, style: Style) -> &str {
    let (_, root) = split_root(path, style);
    let rest = &path[root..];
    match rest.rfind(is_sep) {
        Some(i) => &rest[i + 1..],
        None => rest,
    }
}

fn parent_in(path: &str, style: Style) -> &str {
    let (kind, root) = split_root(path, style);
    let rest = &path[root..];
    match rest.rfind(is_sep) {
        Some(i) => {
            let dir = rest[..i].trim_end_matches(is_sep);
            &path[..root + dir.len()]
        }
        // A bare file name has no parent; a bare root is its own parent.
        // Either way the root loses repeated separators (`"///x"` → `"/"`).
        None => {
            let root_len = match kind {
                RootKind::Dir => 1,
                RootKind::DriveDir => 3,
                RootKind::None | RootKind::Drive | RootKind::Share => root,
            };
            &path[..root_len]
        }
    }
}

fn stem_in(path: &str, style: Style) -> &str {
    let name = filename_in(path, style);
    match name.rfind('.') {
        Some(dot) if dot > 0 && name != ".." => &name[..dot],
        _ => name,
    }
}

/// The directory part of `path`: `"a/b/c.mp3"` → `"a/b"`, `"c.mp3"` → `""`,
/// `"/c.mp3"` → `"/"`. A bare root is its own parent; trailing separators
/// of the result are dropped.
pub fn parent(path: &str) -> &str {
    parent_in(path, Style::NATIVE)
}

/// The last component: `"a/b/c.mp3"` → `"c.mp3"`. Empty if `path` ends with
/// a separator or is a bare root.
pub fn filename(path: &str) -> &str {
    filename_in(path, Style::NATIVE)
}

/// The file name without its extension: `"a/b/c.mp3"` → `"c"`. Dot-files
/// are kept whole (`".hidden"` → `".hidden"`).
pub fn stem(path: &str) -> &str {
    stem_in(path, Style::NATIVE)
}

/// The extension of `path` (text after the last dot of the file name),
/// lower-cased ASCII with the leading dot; empty if there is none:
/// `"a/b/c.MP3"` → `".mp3"`, `"a."` → `"."`, `".hidden"` and `".."` → `""`.
/// Accepts both separators. Consistent with [`stem`]: the stem followed by
/// the extension (in its original case) is the file name.
pub fn extension_lower(path: &str) -> String {
    extension_lower_in(path, Style::NATIVE)
}

/// Taken from the file name, so a bare root (`\\srv\share.x`) has none.
fn extension_lower_in(path: &str, style: Style) -> String {
    let name = filename_in(path, style);
    if name == ".." {
        return String::new();
    }
    crate::formats::extension_lower(name)
}

fn join_in(dir: &str, name: &str, style: Style) -> String {
    if dir.is_empty() {
        return name.to_owned();
    }
    if name.is_empty() {
        return dir.to_owned();
    }
    let (name_root, _) = split_root(name, style);
    if name_root != RootKind::None {
        return name.to_owned();
    }
    let mut out = String::with_capacity(dir.len() + 1 + name.len());
    out.push_str(dir);
    let (dir_root, dir_root_len) = split_root(dir, style);
    let bare_drive = dir_root == RootKind::Drive && dir_root_len == dir.len();
    if !dir.ends_with(is_sep) && !bare_drive {
        out.push(style.sep());
    }
    out.push_str(name);
    out
}

/// `dir` + separator + `name`: `join("a", "b.mp3")` → `"a/b.mp3"` (`a\b.mp3`
/// on Windows). No separator is added if `dir` already ends with one. An
/// empty side gives the other; a `name` with a root (`"/x"`, `"C:\x"`)
/// replaces `dir`.
pub fn join(dir: &str, name: &str) -> String {
    join_in(dir, name, Style::NATIVE)
}

fn normalize_in(path: &str, style: Style) -> String {
    if path.is_empty() {
        return String::new();
    }
    let (kind, root_len) = split_root(path, style);
    let mut parts: Vec<&str> = Vec::new();
    for part in path[root_len..].split(is_sep) {
        match part {
            "" | "." => {}
            ".." => match parts.last() {
                Some(&last) if last != ".." => {
                    parts.pop();
                }
                _ if root_has_dir(kind) => {} // nothing above the root
                _ => parts.push(".."),
            },
            _ => parts.push(part),
        }
    }
    let mut out = canonical_root(&path[..root_len], kind, style);
    let sep = style.sep();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            out.push(sep);
        }
        out.push_str(part);
    }
    if out.is_empty() {
        out.push('.');
    }
    out
}

/// Lexically normalised `path`: separators made native and collapsed, `.`
/// removed, `..` resolved against the preceding component (and dropped
/// directly under a root), trailing separators removed except on a bare
/// root. `""` stays empty and a path that cancels out gives `"."`. Does not
/// touch the file system.
pub fn normalize(path: &str) -> String {
    normalize_in(path, Style::NATIVE)
}

fn absolute_in(path: &str, cwd: Option<&str>, style: Style) -> String {
    if path.is_empty() {
        return String::new();
    }
    let (kind, root_len) = split_root(path, style);
    if is_absolute_root(kind, style) {
        return normalize_in(path, style);
    }
    let Some(cwd) = cwd.filter(|c| !c.is_empty()) else {
        return normalize_in(path, style);
    };
    let full = match kind {
        RootKind::None => join_in(cwd, path, style),
        // `\x`: on the current directory's drive or share.
        RootKind::Dir => {
            let (_, cwd_root) = split_root(cwd, style);
            let drive = cwd[..cwd_root].trim_end_matches(is_sep);
            format!("{drive}{path}")
        }
        // `C:x`: relative to the current directory if it is on that drive,
        // else to the drive's root.
        RootKind::Drive => {
            let rest = &path[root_len..];
            let same_drive =
                cwd.len() >= 2 && cwd.as_bytes()[..2].eq_ignore_ascii_case(&path.as_bytes()[..2]);
            if same_drive {
                // Not join_in: `rest` is relative even if it looks rooted
                // ("C:D:x" is "D:x" inside the current directory).
                let mut full = String::with_capacity(cwd.len() + 1 + rest.len());
                full.push_str(cwd);
                if !cwd.ends_with(is_sep) {
                    full.push(style.sep());
                }
                full.push_str(rest);
                full
            } else {
                format!("{}{}{}", &path[..2], style.sep(), rest)
            }
        }
        RootKind::DriveDir | RootKind::Share => unreachable!("absolute roots return above"),
    };
    normalize_in(&full, style)
}

fn current_dir_utf8() -> Option<String> {
    std::env::current_dir()
        .ok()?
        .into_os_string()
        .into_string()
        .ok()
}

/// `path` made absolute against the current directory and [`normalize`]d.
/// Does not resolve symbolic links and never fails: if the current directory
/// is unavailable the result is only normalised. `""` stays empty.
pub fn absolute(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let (kind, _) = split_root(path, Style::NATIVE);
    if is_absolute_root(kind, Style::NATIVE) {
        return normalize_in(path, Style::NATIVE);
    }
    absolute_in(path, current_dir_utf8().as_deref(), Style::NATIVE)
}

/// One character's case-insensitive form: its simple (single character)
/// upper-case mapping, as NTFS and `CompareStringOrdinal` use.
fn upper(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_uppercase();
    }
    let mut up = c.to_uppercase();
    match (up.next(), up.next()) {
        (Some(u), None) => u,
        _ => c,
    }
}

fn names_equal(a: &str, b: &str, style: Style) -> bool {
    if style.windows {
        a == b || a.chars().map(upper).eq(b.chars().map(upper))
    } else {
        a == b
    }
}

/// Root and components of an absolute, normalised path.
fn components(path: &str, style: Style) -> (&str, impl Iterator<Item = &str>) {
    let (_, root) = split_root(path, style);
    (
        &path[..root],
        path[root..].split(is_sep).filter(|p| !p.is_empty()),
    )
}

fn relative_to_in(path: &str, base: &str, cwd: Option<&str>, style: Style) -> Option<String> {
    let path = absolute_in(path, cwd, style);
    let base = absolute_in(base, cwd, style);
    if path.is_empty() || base.is_empty() {
        return None;
    }
    let (path_root, mut path_parts) = components(&path, style);
    let (base_root, base_parts) = components(&base, style);
    if !names_equal(path_root, base_root, style) {
        return None;
    }
    for b in base_parts {
        match path_parts.next() {
            Some(p) if names_equal(p, b, style) => {}
            _ => return None,
        }
    }
    let first = path_parts.next()?; // `path == base` is not "inside"
    let mut out = first.to_owned();
    for p in path_parts {
        out.push(style.sep());
        out.push_str(p);
    }
    Some(out)
}

/// `path` relative to `base_dir`, if it lies strictly inside it, with native
/// separators: `relative_to("/m/a/b.mp3", "/m")` → `Some("a/b.mp3")`. Both are
/// made [`absolute`] first. `None` if `path` is outside `base_dir` (another
/// drive included), equal to it, or either is empty. Components compare
/// case-insensitively on Windows and exactly elsewhere.
pub fn relative_to(path: &str, base_dir: &str) -> Option<String> {
    let cwd = current_dir_utf8();
    relative_to_in(path, base_dir, cwd.as_deref(), Style::NATIVE)
}

fn same_path_in(a: &str, b: &str, cwd: Option<&str>, style: Style) -> bool {
    if a.is_empty() || b.is_empty() {
        return a.is_empty() && b.is_empty();
    }
    names_equal(
        &absolute_in(a, cwd, style),
        &absolute_in(b, cwd, style),
        style,
    )
}

/// True if `a` and `b` name the same location after [`absolute`]:
/// case-insensitively on Windows (like NTFS), exactly elsewhere. Symbolic
/// links are not resolved. Two empty strings are equal; an empty and a
/// non-empty one are not.
pub fn same_path(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let cwd = current_dir_utf8();
    same_path_in(a, b, cwd.as_deref(), Style::NATIVE)
}

// ---------------------------------------------------------------------------
// Locations
// ---------------------------------------------------------------------------

/// Where the data directory comes from, given an environment lookup.
fn data_dir_candidate(
    env: impl Fn(&str) -> Option<OsString>,
    style: Style,
    macos: bool,
    exe_dir: impl FnOnce() -> Option<String>,
) -> Option<String> {
    // Unset, empty and non-Unicode values are all ignored.
    let var = |name: &str| {
        env(name)
            .and_then(|v| v.into_string().ok())
            .filter(|v| !v.is_empty())
    };
    if let Some(dir) = var("WP_DATA_DIR") {
        return Some(dir);
    }
    if style.windows {
        if let Some(appdata) = var("APPDATA") {
            return Some(join_in(&appdata, "WinPlayer", style));
        }
        return exe_dir().map(|exe| join_in(&exe, "WinPlayerData", style));
    }
    if macos {
        // The Mac convention; XDG variables mean nothing there.
        if let Some(home) = var("HOME") {
            return Some(join_in(
                &home,
                "Library/Application Support/WinPlayer",
                style,
            ));
        }
    } else if let Some(xdg) = var("XDG_CONFIG_HOME").filter(|x| x.starts_with('/')) {
        return Some(join_in(&xdg, "winplayer", style));
    }
    if let Some(home) = var("HOME").filter(|_| !macos) {
        return Some(join_in(&home, ".config/winplayer", style));
    }
    let tmp = std::env::temp_dir().into_os_string().into_string().ok()?;
    Some(join_in(&tmp, "winplayer", style))
}

/// The per-user data directory, created if missing.
///
/// `WP_DATA_DIR` overrides everything (tests, portable mode). Otherwise
/// `%APPDATA%\WinPlayer` on Windows (falling back to `WinPlayerData` next to
/// the executable if `APPDATA` is unset), `~/Library/Application
/// Support/WinPlayer` on macOS, and `$XDG_CONFIG_HOME/winplayer` or
/// `~/.config/winplayer` elsewhere. The result is absolute and normalised.
///
/// Fails if no location can be determined (a variable that is not valid
/// Unicode is ignored) or the directory cannot be created.
pub fn app_data_dir() -> io::Result<String> {
    let dir = data_dir_candidate(
        |name| std::env::var_os(name),
        Style::NATIVE,
        cfg!(target_os = "macos"),
        exe_dir,
    )
    .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no data directory location"))?;
    let dir = absolute(&dir);
    create_dirs(&dir)?;
    Ok(dir)
}

/// The directory that holds the running executable, or `None` if it cannot
/// be determined or is not valid Unicode.
pub fn exe_dir() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    dir.to_str().map(str::to_owned)
}

// ---------------------------------------------------------------------------
// File system
// ---------------------------------------------------------------------------

/// True if something exists at `path` (following symbolic links).
pub fn exists(path: &str) -> bool {
    !path.is_empty() && Path::new(path).exists()
}

/// True if `path` is a regular file (following symbolic links).
pub fn is_file(path: &str) -> bool {
    !path.is_empty() && Path::new(path).is_file()
}

/// True if `path` is a directory (following symbolic links).
pub fn is_dir(path: &str) -> bool {
    !path.is_empty() && Path::new(path).is_dir()
}

fn empty_path() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "empty path")
}

fn too_large(max_bytes: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("file is larger than {max_bytes} bytes"),
    )
}

/// Reads a whole file. Fails if `path` is empty, is a directory, cannot be
/// read, or holds more than `max_bytes` (use [`DEFAULT_READ_LIMIT`] when in
/// doubt). Reads to the end rather than trusting the reported size, so files
/// that change while being read are handled.
pub fn read_file(path: &str, max_bytes: u64) -> io::Result<Vec<u8>> {
    if path.is_empty() {
        return Err(empty_path());
    }
    let file = fs::File::open(path)?;
    let meta = file.metadata()?;
    if meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::IsADirectory,
            "is a directory",
        ));
    }
    if meta.len() > max_bytes {
        return Err(too_large(max_bytes));
    }
    // Room for the reported size plus one byte to see EOF without regrowing.
    let mut data = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0).saturating_add(1));
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut data)?;
    if data.len() as u64 > max_bytes {
        return Err(too_large(max_bytes));
    }
    Ok(data)
}

/// Directories nothing may be written to any more.
static SEALED: RwLock<Vec<String>> = RwLock::new(Vec::new());

/// From now on [`write_file_atomic`] and [`create_dirs`] fail for `dir` and
/// everything in it, for the rest of the process: its files were deleted for
/// good, and nothing that still wants to save on the way out may bring them
/// back.
pub fn seal(dir: &str) {
    let dir = absolute(dir);
    let mut sealed = SEALED.write().unwrap_or_else(|e| e.into_inner());
    if !sealed.contains(&dir) {
        sealed.push(dir);
    }
}

fn check_seal(path: &str) -> io::Result<()> {
    let sealed = SEALED.read().unwrap_or_else(|e| e.into_inner());
    if sealed.is_empty() {
        return Ok(());
    }
    let path = absolute(path);
    let inside = sealed.iter().any(|dir| {
        same_path(dir, &path)
            || path
                .strip_prefix(dir.as_str())
                .is_some_and(|rest| rest.starts_with(['/', '\\']))
    });
    if inside {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the folder was uninstalled",
        ));
    }
    Ok(())
}

/// Writes `data` to `<path>.tmp`, flushes it to disk, then renames it over
/// `path`, so readers see either the old or the new content, never a mix.
/// On failure the temporary file is removed and `path` is left untouched.
pub fn write_file_atomic(path: &str, data: &[u8]) -> io::Result<()> {
    if path.is_empty() {
        return Err(empty_path());
    }
    check_seal(path)?;
    let tmp = format!("{path}.tmp");
    let result = write_and_rename(Path::new(&tmp), Path::new(path), data);
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn write_and_rename(tmp: &Path, target: &Path, data: &[u8]) -> io::Result<()> {
    {
        let mut file = fs::File::create(tmp)?;
        file.write_all(data)?;
        file.sync_all()?;
    }
    fs::rename(tmp, target)?;
    // Make the rename itself durable; a failure here does not undo the write.
    #[cfg(unix)]
    {
        let dir = match target.parent() {
            Some(d) if !d.as_os_str().is_empty() => d,
            _ => Path::new("."),
        };
        if let Ok(d) = fs::File::open(dir) {
            let _ = d.sync_all();
        }
    }
    Ok(())
}

/// Size and modification time of a regular file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileStat {
    /// Bytes.
    pub size: u64,
    /// Last modification, whole seconds since the Unix epoch (floored; negative
    /// before 1970).
    pub mtime: i64,
}

/// [`FileStat`] of the regular file at `path` (following symbolic links), or
/// `None` if it is missing, not a regular file, or cannot be queried.
pub fn file_stat(path: &str) -> Option<FileStat> {
    if path.is_empty() {
        return None;
    }
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let modified = meta.modified().ok()?;
    let mtime = match modified.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_secs()).unwrap_or(i64::MAX),
        Err(before) => {
            let d = before.duration();
            let secs = i64::try_from(d.as_secs()).unwrap_or(i64::MAX);
            // Floor: 0.5 s before the epoch is -1.
            -secs - i64::from(d.subsec_nanos() > 0)
        }
    };
    Some(FileStat {
        size: meta.len(),
        mtime,
    })
}

/// Creates `dir` and any missing parents. Succeeds if the directory exists
/// afterwards (also when it already did); fails for an empty path or when a
/// file is in the way.
pub fn create_dirs(dir: &str) -> io::Result<()> {
    if dir.is_empty() {
        return Err(empty_path());
    }
    check_seal(dir)?;
    let result = fs::create_dir_all(dir);
    // Check the outcome rather than trusting the error alone.
    if Path::new(dir).is_dir() {
        return Ok(());
    }
    result?;
    Err(io::Error::new(
        io::ErrorKind::NotADirectory,
        "not a directory",
    ))
}

/// Natural order for names within one directory; byte order breaks ties so
/// the result is deterministic (`"a.mp3"` / `"A.mp3"` on case-sensitive
/// file systems).
fn sort_names(names: &mut [String]) {
    names.sort_unstable_by(|a, b| crate::text::natural_compare(a, b).then_with(|| a.cmp(b)));
}

/// Lists one directory: regular files (symbolic links to files included) and,
/// if wanted, real sub-directories (symbolic links and junctions to
/// directories are skipped, so a link back up the tree cannot loop).
/// Unreadable directories and entries, and names that are not valid Unicode,
/// are skipped.
fn scan_dir(dir: &str, want_dirs: bool, files: &mut Vec<String>, dirs: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            // Follow it only to see whether it is a file; a dangling link or
            // a link to a directory is skipped.
            if fs::metadata(entry.path()).is_ok_and(|m| m.is_file()) {
                files.push(name);
            }
        } else if kind.is_file() {
            files.push(name);
        } else if kind.is_dir() && want_dirs {
            dirs.push(name);
        }
    }
}

/// Lists the regular files under `dir`, keeping those for which
/// `keep(path)` returns true (pass `|_| true` to keep all).
///
/// Results are absolute, normalised UTF-8 paths ([`join`]ed with the native
/// separator), naturally sorted per directory with a directory's files before
/// its sub-directories, which are visited depth-first in natural order. With
/// `recursive = false` only `dir` itself is read. Symbolic links to files are
/// listed; symbolic links and junctions to directories are not followed (no
/// loops); unreadable directories, entries and non-Unicode names are skipped.
/// `keep` sees every file, in the order of the result. A missing or empty
/// `dir`, or a file, gives an empty list.
pub fn list_files(dir: &str, recursive: bool, mut keep: impl FnMut(&str) -> bool) -> Vec<String> {
    let mut result = Vec::new();
    let root = absolute(dir);
    if root.is_empty() {
        return result;
    }
    let mut stack = vec![root];
    let (mut files, mut dirs) = (Vec::new(), Vec::new());
    while let Some(cur) = stack.pop() {
        files.clear();
        dirs.clear();
        scan_dir(&cur, recursive, &mut files, &mut dirs);
        sort_names(&mut files);
        for name in &files {
            let full = join(&cur, name);
            if keep(&full) {
                result.push(full);
            }
        }
        // Depth-first, sub-directories in natural order: push in reverse.
        sort_names(&mut dirs);
        stack.extend(dirs.iter().rev().map(|name| join(&cur, name)));
    }
    result
}
