//! The real [`System`]: Windows, Linux and macOS.

use std::path::{Path, PathBuf};

use super::program::{Facts, Program};
use super::Extra;
pub use super::System;

/// This computer.
pub fn system() -> Box<dyn System> {
    Box::new(Native)
}

#[derive(Debug, Clone, Copy)]
struct Native;

fn var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Where this program is.
pub(crate) fn facts() -> Facts {
    let exe = std::env::current_exe().unwrap_or_default();
    #[cfg(target_os = "linux")]
    {
        let home = var("HOME").filter(|h| h.is_absolute());
        let share = home.as_deref().map(os::data_home);
        Facts {
            exe,
            appimage: var("APPIMAGE").zip(var("APPDIR")),
            install: home.zip(share),
        }
    }
    #[cfg(not(target_os = "linux"))]
    Facts {
        exe,
        ..Facts::default()
    }
}

/// The home folder, the usual ones in it and those applications share.
fn users_folders() -> Vec<PathBuf> {
    let home = var(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let mut v: Vec<PathBuf> = crate::shell::music_folder()
        .map(PathBuf::from)
        .into_iter()
        .collect();
    let shared = [
        "APPDATA",
        "LOCALAPPDATA",
        "OneDrive",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
    ];
    v.extend(shared.into_iter().filter_map(var));
    if let Some(h) = home {
        let inside = [
            "Desktop",
            "Documents",
            "Downloads",
            "Movies",
            "Music",
            "Pictures",
            "Public",
            "Videos",
            ".config",
            ".local/share",
            "Library/Application Support",
        ];
        v.extend(inside.iter().map(|d| h.join(d)));
        v.push(h);
    }
    v
}

#[cfg(windows)]
mod os {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;

    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumePathNameW};
    use windows::Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI,
        FOF_NO_CONNECTED_ELEMENTS, FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW,
    };

    use super::*;

    const DELETE: u32 = 0x0001_0000;
    const SHARE_ALL: u32 = 7;
    const DRIVE_FIXED: u32 = 3;

    /// Asks the file system for the right, and does nothing with it.
    fn may_delete(path: &Path) -> bool {
        std::fs::OpenOptions::new()
            .access_mode(DELETE)
            .share_mode(SHARE_ALL)
            .open(path)
            .is_ok()
    }

    /// The program can be renamed, and new files made beside it. Asks the
    /// file system for the rights and does nothing with them. (There is no
    /// asking for an administrator: elsewhere the user downloads by hand.)
    pub(crate) fn may_replace(program: &Path) -> bool {
        const FILE_ADD_FILE: u32 = 2;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000; // for folders
        let folder = program.parent().is_some_and(|d| {
            std::fs::OpenOptions::new()
                .access_mode(FILE_ADD_FILE)
                .share_mode(SHARE_ALL)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(d)
                .is_ok()
        });
        folder && may_delete(program)
    }

    /// Only fixed disks have a Recycle Bin; anywhere else the shell would
    /// delete for good.
    fn has_trash(path: &Path) -> bool {
        let mut root = [0u16; 260];
        // SAFETY: the buffer is a live local; the strings outlive the calls.
        unsafe {
            GetVolumePathNameW(&HSTRING::from(path), &mut root).is_ok()
                && GetDriveTypeW(PCWSTR(root.as_ptr())) == DRIVE_FIXED
        }
    }

    impl System for Native {
        fn another_instance(&self) -> bool {
            crate::shell::instance::another()
        }

        fn places(&self) -> (Vec<PathBuf>, Vec<Extra>) {
            (users_folders(), Vec::new())
        }

        fn program(&self) -> Program {
            facts().decide(may_delete, has_trash)
        }

        /// The Recycle Bin, through the shell. A program that runs can be
        /// moved on its disk but not deleted, so nothing is lost when the
        /// shell will not do it: the file is still there then.
        fn trash(&self, path: &Path) -> bool {
            // A list of names, each ended by a NUL, ended by another.
            let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
            let mut op = SHFILEOPSTRUCTW {
                wFunc: FO_DELETE,
                pFrom: PCWSTR(from.as_ptr()),
                fFlags: (FOF_ALLOWUNDO
                    | FOF_NOCONFIRMATION
                    | FOF_NOERRORUI
                    | FOF_SILENT
                    | FOF_NO_CONNECTED_ELEMENTS)
                    .0 as u16,
                ..Default::default()
            };
            // SAFETY: `op` and the list it points to outlive the call.
            let code = unsafe { SHFileOperationW(&mut op) };
            code == 0 && !{ op.fAnyOperationsAborted }.as_bool()
        }

        fn begin(&self) {
            // A folder some process works in cannot be removed.
            if let Some(home) = var("USERPROFILE") {
                let _ = std::env::set_current_dir(home);
            }
        }
    }
}

#[cfg(unix)]
mod os {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    use super::*;

    /// Deleting is a change of the folder; in one like `/tmp` it takes the
    /// owner.
    pub(crate) fn may_delete(path: &Path) -> bool {
        let (Some(dir), Ok(own)) = (path.parent(), std::fs::symlink_metadata(path)) else {
            return false;
        };
        let Ok(name) = CString::new(dir.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: a plain query with a live string.
        let writable = unsafe { libc::access(name.as_ptr(), libc::W_OK | libc::X_OK) } == 0;
        // SAFETY: a plain call.
        let uid = unsafe { libc::geteuid() };
        let sticky = std::fs::metadata(dir).is_ok_and(|m| m.mode() & 0o1000 != 0 && m.uid() != uid);
        writable && (!sticky || own.uid() == uid)
    }

    #[cfg(target_os = "linux")]
    impl System for Native {
        /// Found by the program file, so also one that runs beside this one
        /// because it hung or has another lock.
        fn another_instance(&self) -> bool {
            let me = std::process::id();
            let id = |p: &Path| std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
            let Some(mine) = id(Path::new("/proc/self/exe")) else {
                return false;
            };
            let beside = std::fs::read_dir("/proc")
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| {
                    let pid = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok());
                    pid.is_some_and(|p| p != me)
                })
                .any(|e| id(&e.path().join("exe")) == Some(mine));
            beside || crate::shell::instance_unix::another()
        }

        fn places(&self) -> (Vec<PathBuf>, Vec<Extra>) {
            (users_folders(), Vec::new())
        }

        fn program(&self) -> Program {
            facts().decide(may_delete, |p| trash_of(p).is_some())
        }

        fn trash(&self, path: &Path) -> bool {
            trash_of(path).is_some_and(|t| t.take(path).is_ok())
        }

        fn finish(&self, installed: bool) {
            crate::shell::instance_unix::forget();
            let home = var("HOME").filter(|h| h.is_absolute());
            if let (true, Some(home)) = (installed, home) {
                refresh_menu(&data_home(&home));
            }
        }
    }

    /// Tells the desktop that menu entries or icons in `share` changed, as
    /// `install.sh` and `uninstall.sh` do.
    #[cfg(target_os = "linux")]
    pub(crate) fn refresh_menu(share: &Path) {
        if let Ok(d) = std::fs::File::open(share.join("icons/hicolor")) {
            let _ = d.set_modified(std::time::SystemTime::now());
        }
        let _ = std::process::Command::new("update-desktop-database")
            .arg("-q")
            .arg(share.join("applications"))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }

    #[cfg(target_os = "linux")]
    pub(super) fn data_home(home: &Path) -> PathBuf {
        // (A relative one is to be ignored, says the XDG specification.)
        var("XDG_DATA_HOME")
            .filter(|d| d.is_absolute())
            .unwrap_or_else(|| home.join(".local/share"))
    }

    /// The user's trash, if it is on the disk `path` is on (moving is then
    /// only renaming, which also works for a program that runs).
    #[cfg(target_os = "linux")]
    fn trash_of(path: &Path) -> Option<super::Trash> {
        let home = var("HOME").filter(|h| h.is_absolute())?;
        let share = data_home(&home);
        let there = share.ancestors().find(|d| d.exists())?;
        let disk = |p: &Path| std::fs::metadata(p).ok().map(|m| m.dev());
        (disk(there)? == disk(path)?).then(|| super::Trash(share.join("Trash")))
    }

    #[cfg(target_os = "macos")]
    const BUNDLE_ID: &str = "local.winplayer.WinPlayer";

    #[cfg(target_os = "macos")]
    impl System for Native {
        fn another_instance(&self) -> bool {
            crate::shell::instance_unix::another()
        }

        /// The preferences AppKit keeps for the app (the folder an open
        /// panel showed last), and the state of its windows.
        fn places(&self) -> (Vec<PathBuf>, Vec<Extra>) {
            let library = var("HOME").map(|h| h.join("Library")).unwrap_or_default();
            let extra = vec![
                Extra {
                    dir: library.join("Preferences"),
                    own: |name| name.strip_suffix(".plist") == Some(BUNDLE_ID),
                    whole: false,
                },
                Extra {
                    dir: library.join(format!("Saved Application State/{BUNDLE_ID}.savedState")),
                    own: |name| {
                        matches!(name, "windows.plist" | "data.data")
                            || (name.starts_with("window_") && name.ends_with(".data"))
                    },
                    whole: true,
                },
            ];
            (users_folders(), extra)
        }

        fn program(&self) -> Program {
            facts().decide(may_delete, |_| true)
        }

        fn trash(&self, path: &Path) -> bool {
            use objc2_foundation::{NSFileManager, NSString, NSURL};
            let Some(path) = path.to_str() else {
                return false;
            };
            let url = NSURL::fileURLWithPath(&NSString::from_str(path));
            NSFileManager::defaultManager()
                .trashItemAtURL_resultingItemURL_error(&url, None)
                .is_ok()
        }

        fn begin(&self) {
            use objc2_foundation::{NSString, NSUserDefaults};
            // The file alone is not enough: a system process holds a copy
            // and writes it again.
            NSUserDefaults::standardUserDefaults()
                .removePersistentDomainForName(&NSString::from_str(BUNDLE_ID));
        }

        fn finish(&self, _installed: bool) {
            crate::shell::instance_unix::forget();
        }
    }
}

#[cfg(unix)]
pub(crate) use os::may_delete as may_replace;
#[cfg(windows)]
pub(crate) use os::may_replace;
#[cfg(target_os = "linux")]
pub(crate) use os::refresh_menu;

/// A trash folder as the freedesktop.org Trash specification has it, which
/// file managers show and restore from.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone)]
pub(super) struct Trash(pub PathBuf);

#[cfg(target_os = "linux")]
impl Trash {
    /// Moves `path` here.
    pub fn take(&self, path: &Path) -> std::io::Result<()> {
        use std::io::{ErrorKind, Write};
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let whole = path.to_str().ok_or(ErrorKind::InvalidInput)?;
        let (files, info) = (self.0.join("files"), self.0.join("info"));
        for d in [&files, &info] {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(d)?;
        }
        let name = super::file_name(path);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let t = crate::shell::local_time(now);
        let text = format!(
            "[Trash Info]\nPath={}\nDeletionDate={:04}-{:02}-{:02}T{:02}:{:02}:{:02}\n",
            &crate::shell::desktop::file_uri(whole)["file://".len()..],
            t.year,
            t.month,
            t.day,
            t.hour,
            t.minute,
            now.rem_euclid(60),
        );
        for n in 1..1000 {
            let name = if n == 1 {
                name.clone()
            } else {
                format!("{name}.{n}")
            };
            let note = info.join(format!("{name}.trashinfo"));
            // Whoever makes this file has the name.
            let made = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&note);
            let mut made = match made {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                r => r?,
            };
            let to = files.join(&name);
            if super::exists(&to) {
                let _ = std::fs::remove_file(&note);
                continue;
            }
            let done = made
                .write_all(text.as_bytes())
                .and_then(|()| std::fs::rename(path, &to));
            if done.is_err() {
                let _ = std::fs::remove_file(&note);
            }
            return done;
        }
        Err(ErrorKind::AlreadyExists.into())
    }
}
