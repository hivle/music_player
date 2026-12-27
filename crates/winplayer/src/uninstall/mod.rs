//! Uninstalling (Settings ▾ → Options → "Uninstall WinPlayer…").
//!
//! There is no installer, so the app takes itself away. What goes is decided
//! first and changes nothing: [`Plan::new`] looks at the data folder and
//! sorts what is in it into WinPlayer's own files, which it knows by name,
//! and everything else, which stays. The dialog shows that plan. Once the
//! user confirmed, the app stops all its work and seals the folder
//! ([`App::retire`](crate::app::App::retire)), so that nothing is saved again
//! on the way out; the plan is made anew, by the same rules, because the
//! workers may have written a cover since; and [`perform`] deletes exactly
//! what it lists.
//!
//! The rules:
//!
//! * Only names WinPlayer writes ([`is_own_file`]), and only as what
//!   WinPlayer makes them: plain files, in the data folder, its `playlists`
//!   and its `covers`. Anything else stays and is mentioned.
//! * A symbolic link or junction is never followed and never deleted. (The
//!   data folder itself may be reached through one; then the link stays, and
//!   so does the empty folder it leads to.)
//! * A folder goes only if it is empty then; nothing is deleted recursively.
//! * With the program goes what an update left beside it, by the exact names
//!   the updater gives ([`crate::update::package::Beside`]). A copy the user
//!   made under another name stays.
//! * A "data folder" that is or holds something else of the user's (the home
//!   folder, a music folder, a disk) is left alone altogether.
//!
//! What the system decides (where the program is, the trash, a second
//! instance) comes through [`System`]; [`system`] has the real one.

pub mod program;
pub mod system;

#[cfg(test)]
pub(crate) mod tests;

use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::update::install::leftovers;

pub use program::{Keep, Program};

/// Files in the data folder itself. The last two are the caches of the C++
/// version, which shared the folder and most of these files.
const OWN_FILES: [&str; 9] = [
    wp_core::settings::FILE_NAME,
    wp_core::history::FILE_NAME,
    crate::app::TIMES_FILE_NAME,
    crate::app::QUEUE_FILE_NAME,
    wp_core::library::INDEX_FILE_NAME,
    wp_core::tags::CACHE_FILE_NAME,
    crate::app::LOUDNESS_FILE_NAME,
    "library.idx",
    "tagcache.txt",
];

/// Lists up to this number are taken for WinPlayer's without a name in the
/// settings; a year is not.
const UNNAMED_IDS: u64 = 1000;

const PLAYLISTS: &str = "playlists";
const COVERS: &str = "covers";

/// Whether WinPlayer writes a file of this name in the folder `sub` of its
/// data folder (`""` = the data folder itself). A `.tmp` is what an
/// interrupted save leaves (`paths::write_file_atomic`). `playlists`: the
/// ids of the playlists the settings have a name for.
pub fn is_own_file(sub: &str, name: &str, playlists: &[String]) -> bool {
    let name = name.strip_suffix(".tmp").unwrap_or(name);
    match sub {
        "" => OWN_FILES.contains(&name),
        // WinPlayer calls its lists 1, 2, 3 … The app also shows any other
        // list it finds there ("Summer.m3u8", "2019.m3u8"), but that is a
        // file the user put there. A small number is ours even if the
        // settings do not name it (any more).
        PLAYLISTS => name.strip_suffix(".m3u8").is_some_and(|id| {
            id.parse::<u64>().is_ok_and(|n| {
                n.to_string() == id && (n < UNNAMED_IDS || playlists.iter().any(|p| p == id))
            })
        }),
        // `covers::thumb_name`: 16 hexadecimal digits, `_`, the size.
        COVERS => name
            .strip_suffix(".jpg")
            .and_then(|n| n.split_once('_'))
            .is_some_and(|(hash, px)| {
                hash.len() == 16
                    && hash
                        .bytes()
                        .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
                    && !px.is_empty()
                    && px.bytes().all(|b| b.is_ascii_digit())
            }),
        _ => false,
    }
}

/// A place outside the data folder where the system keeps something on
/// WinPlayer's behalf (macOS).
#[derive(Debug, Clone)]
pub struct Extra {
    /// The folder.
    pub dir: PathBuf,
    /// Which files in it are WinPlayer's.
    pub own: fn(&str) -> bool,
    /// The folder is WinPlayer's too: it goes when it is empty, and what
    /// else is in it is mentioned.
    pub whole: bool,
}

/// Where to look, and what must not be touched.
#[derive(Debug, Clone, Default)]
pub struct Places {
    /// The data folder.
    pub data: PathBuf,
    /// The ids of the playlists the settings have a name for.
    pub playlists: Vec<String>,
    /// Folders with things of the user's: the home folder, those in it,
    /// the music folders. A data folder that is one of them or holds one is
    /// left alone.
    pub users: Vec<PathBuf>,
    /// More places to clean.
    pub extra: Vec<Extra>,
}

/// Something in the data folder that stays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stay {
    /// The file or folder.
    pub path: PathBuf,
    /// It is a link (else: nothing WinPlayer writes).
    pub link: bool,
}

/// Something that could not be deleted (or looked at).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// The file or folder.
    pub path: PathBuf,
    /// Why.
    pub reason: Reason,
}

/// Why something could not be deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    /// The user may not.
    Permission,
    /// The disk is read-only.
    ReadOnlyDisk,
    /// Another program has it open.
    InUse,
    /// It is not what it was when the plan was made.
    Changed,
    /// What the system says.
    Other(String),
}

impl From<&std::io::Error> for Reason {
    fn from(e: &std::io::Error) -> Reason {
        // ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION
        if cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)) {
            return Reason::InUse;
        }
        match e.kind() {
            ErrorKind::PermissionDenied => Reason::Permission,
            ErrorKind::ReadOnlyFilesystem => Reason::ReadOnlyDisk,
            ErrorKind::ResourceBusy => Reason::InUse,
            _ => Reason::Other(e.to_string()),
        }
    }
}

/// What will be deleted and what stays, decided before anything is touched.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    /// The data folder.
    pub data: PathBuf,
    /// The data folder is also, or holds, something else of the user's:
    /// nothing in it is deleted.
    pub refused: bool,
    /// The files to delete.
    pub files: Vec<PathBuf>,
    /// The folders to remove if they are empty then, inner ones first.
    pub folders: Vec<PathBuf>,
    /// What else is there.
    pub stays: Vec<Stay>,
    /// What could not be looked at.
    pub unread: Vec<Failure>,
    /// What can be done about the program itself.
    pub program: Program,
    /// What an update that was cut off left beside it: goes with it.
    pub leftovers: Vec<PathBuf>,
    /// Which folders were looked in: only in these very ones is anything
    /// deleted.
    pub(crate) looked: Vec<(PathBuf, FolderId)>,
}

/// Tells a folder from another one that took its place: where it really is
/// and (Unix) which one it is on the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FolderId(PathBuf, Option<(u64, u64)>);

impl FolderId {
    fn of(dir: &Path) -> Option<FolderId> {
        let real = std::fs::canonicalize(dir).ok()?;
        let id = disk_id(&real);
        Some(FolderId(real, id))
    }
}

#[cfg(unix)]
fn disk_id(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

#[cfg(not(unix))]
fn disk_id(_: &Path) -> Option<(u64, u64)> {
    None
}

/// `path` without links, for comparing (itself if it does not exist).
fn real(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// The data folder is a disk, or is or holds one of the user's folders.
fn is_shared(data: &Path, users: &[PathBuf]) -> bool {
    let data = real(data);
    // (Not by name alone: a disk may not care about capitals, or show a
    // folder in two places.)
    let id = disk_id(&data);
    let same = |d: &Path| d == data || (id.is_some() && disk_id(d) == id);
    data.parent().is_none()
        || users
            .iter()
            .filter(|u| !u.as_os_str().is_empty())
            .any(|u| real(u).ancestors().any(same))
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

impl Plan {
    /// Looks at `places`. Changes nothing.
    pub fn new(places: &Places, program: Program) -> Plan {
        let mut plan = Plan {
            data: places.data.clone(),
            refused: is_shared(&places.data, &places.users),
            program,
            ..Plan::default()
        };
        if !plan.refused {
            let own = |sub: &str, name: &str| is_own_file(sub, name, &places.playlists);
            let subs = plan.look_in(
                &places.data,
                &|name| own("", name),
                &[PLAYLISTS, COVERS],
                true,
            );
            for sub in subs {
                let dir = places.data.join(sub);
                // Is it really there? (However the system calls what leads
                // elsewhere: a junction, a mounted disk.)
                if real(&dir) != real(&places.data).join(sub) {
                    plan.stays.push(Stay {
                        path: dir,
                        link: true,
                    });
                    continue;
                }
                plan.look_in(&dir, &|name| own(sub, name), &[], true);
                plan.folders.push(dir);
            }
            if places.data.is_dir() && !is_link(&places.data) {
                plan.folders.push(places.data.clone());
            }
        }
        for e in &places.extra {
            if is_link(&e.dir) {
                continue;
            }
            plan.look_in(&e.dir, &e.own, &[], e.whole);
            if e.whole && e.dir.is_dir() {
                plan.folders.push(e.dir.clone());
            }
        }
        // (A program kept in its own data folder is not a stranger there.)
        if let Some(p) = plan.program.path().map(Path::to_owned) {
            let left = leftovers(&p);
            plan.stays
                .retain(|s| s.path != p && !left.contains(&s.path));
            if plan.program.can_go() {
                plan.leftovers = left;
            }
        }
        // What matters most first; the covers last.
        plan.files.sort_by_cached_key(|f| {
            (
                f.components().count(),
                f.parent() != Some(&places.data.join(PLAYLISTS)),
                f.clone(),
            )
        });
        plan.stays.sort_by(|a, b| a.path.cmp(&b.path));
        plan
    }

    /// Sorts the entries of `dir` into the plan; returns those of `subs`
    /// that are folders there. `mention`: what is not ours is said to stay.
    fn look_in(
        &mut self,
        dir: &Path,
        own: &dyn Fn(&str) -> bool,
        subs: &[&'static str],
        mention: bool,
    ) -> Vec<&'static str> {
        let mut found = Vec::new();
        if let Some(id) = FolderId::of(dir) {
            self.looked.push((dir.to_owned(), id));
        }
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) => {
                if e.kind() != ErrorKind::NotFound {
                    self.unread.push(Failure {
                        path: dir.to_owned(),
                        reason: (&e).into(),
                    });
                }
                return found;
            }
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_str().unwrap_or("");
            // (Not of what a link leads to.)
            let kind = entry.file_type().ok();
            let is = |f: fn(&std::fs::FileType) -> bool| kind.as_ref().is_some_and(f);
            let sub = subs.iter().find(|s| **s == name);
            if is(std::fs::FileType::is_file) && own(name) {
                self.files.push(entry.path());
            } else if let (true, Some(sub)) = (is(std::fs::FileType::is_dir), sub) {
                found.push(*sub);
            } else if mention {
                self.stays.push(Stay {
                    path: entry.path(),
                    link: is(std::fs::FileType::is_symlink),
                });
            }
        }
        found
    }

    /// Whether `dir` is still the folder that was looked in, and not a link
    /// or another one in its place.
    fn unchanged(&self, dir: &Path) -> bool {
        let then = self.looked.iter().find(|(d, _)| d == dir).map(|(_, id)| id);
        then.is_some() && then == FolderId::of(dir).as_ref()
    }

    /// Whether something in `dir` was to stay.
    fn has_guests(&self, dir: &Path) -> bool {
        self.stays.iter().any(|s| s.path.starts_with(dir))
            || self.program.path().is_some_and(|p| p.starts_with(dir))
    }
}

/// What the system has to say and to do.
pub trait System {
    /// Another WinPlayer runs, which would write the data again.
    fn another_instance(&self) -> bool;
    /// The user's folders and the places outside the data folder
    /// ([`Places::users`], [`Places::extra`]).
    fn places(&self) -> (Vec<PathBuf>, Vec<Extra>);
    /// Where the program is and what can be done about it.
    fn program(&self) -> Program;
    /// Moves a file (macOS: the app) to the trash. True if it is there.
    fn trash(&self, path: &Path) -> bool;
    /// Before anything is deleted.
    fn begin(&self) {}
    /// Everything is deleted; `installed`: also what `install.sh` put into
    /// the menu.
    fn finish(&self, _installed: bool) {}
}

/// How it went.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    /// Nothing was done: another WinPlayer runs (or this one is busy).
    pub busy: bool,
    /// What is still there although it should not be.
    pub failed: Vec<Failure>,
    /// The program, which the user has to delete.
    pub by_hand: Option<PathBuf>,
}

impl Report {
    /// Nothing done.
    pub fn busy() -> Report {
        Report {
            busy: true,
            ..Report::default()
        }
    }

    /// Done, and nothing to tell.
    pub fn is_clean(&self) -> bool {
        *self == Report::default()
    }
}

/// Deletes a plain file in the folder that was looked in; one that is gone
/// is fine.
fn delete_file(plan: &Plan, path: &Path, failed: &mut Vec<Failure>) {
    let result = match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && path.parent().is_some_and(|d| plan.unchanged(d)) => {
            std::fs::remove_file(path)
        }
        Ok(_) => {
            return failed.push(Failure {
                path: path.to_owned(),
                reason: Reason::Changed,
            })
        }
        Err(e) => Err(e),
    };
    note(path, result, failed);
}

fn note(path: &Path, result: std::io::Result<()>, failed: &mut Vec<Failure>) {
    match result {
        Err(e) if e.kind() != ErrorKind::NotFound => failed.push(Failure {
            path: path.to_owned(),
            reason: (&e).into(),
        }),
        _ => {}
    }
}

/// Carries out the plan: the files, then the program (if `program`), then
/// the folders. Goes on after a failure. The app must have stopped writing.
pub fn perform(plan: &Plan, program: bool, system: &dyn System) -> Report {
    let mut report = Report {
        failed: plan.unread.clone(),
        ..Report::default()
    };
    let failed = &mut report.failed;
    system.begin();
    for f in &plan.files {
        delete_file(plan, f, failed);
    }
    let mut installed = false;
    for f in plan.leftovers.iter().filter(|_| program) {
        note(f, std::fs::remove_file(f), failed);
    }
    match &plan.program {
        _ if !program => {}
        Program::Installed { files, .. } => {
            installed = true;
            for f in files {
                // (`rm -f`, as uninstall.sh does: a link goes itself.)
                note(f, std::fs::remove_file(f), failed);
            }
        }
        Program::Trash(p) => {
            if !system.trash(p) || exists(p) {
                report.by_hand = Some(p.clone());
            }
        }
        Program::Show(p) => report.by_hand = Some(p.clone()),
        Program::Keep(..) => {}
    }
    for d in &plan.folders {
        // (Windows would remove a junction as if it was a folder.)
        if exists(d) && !plan.unchanged(d) {
            if !failed.iter().any(|f| f.path.starts_with(d)) {
                failed.push(Failure {
                    path: d.clone(),
                    reason: Reason::Changed,
                });
            }
            continue;
        }
        match std::fs::remove_dir(d) {
            // What keeps it is known already.
            Err(_) if failed.iter().any(|f| f.path.starts_with(d)) => {}
            Err(e) if e.kind() == ErrorKind::DirectoryNotEmpty => {
                if !plan.has_guests(d) {
                    failed.push(Failure {
                        path: d.clone(),
                        reason: Reason::Changed,
                    });
                }
            }
            r => note(d, r, failed),
        }
    }
    system.finish(installed);
    report
}

/// Whether anything is at `path`, a dangling link too.
fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// The last part of a path, for people.
pub fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(OsStr::new(""))
        .to_string_lossy()
        .into_owned()
}
