//! What uninstalling can do about the program itself: a decision from
//! [`Facts`] about where it is.

use std::path::{Path, PathBuf};

/// What can be done about the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Program {
    /// `install.sh` put it there: what it installed is deleted, the same
    /// list as in `packaging/linux/uninstall.sh`.
    Installed {
        /// The program.
        bin: PathBuf,
        /// Everything, the program included.
        files: Vec<PathBuf>,
    },
    /// It goes to the trash (Recycle Bin), where the user can get it back.
    Trash(PathBuf),
    /// There is no trash for it: the user is shown where it is.
    Show(PathBuf),
    /// It stays.
    Keep(PathBuf, Keep),
}

/// Why the program stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    /// Built with cargo and run from its `target` folder.
    Development,
    /// The user may not delete it (another user's, the system's).
    Permission,
    /// macOS runs a copy of a downloaded app from a place of its own; it
    /// does not tell where the app is.
    Copy,
    /// It is not there any more.
    Gone,
}

impl Default for Program {
    fn default() -> Program {
        Program::Keep(PathBuf::new(), Keep::Gone)
    }
}

impl Program {
    /// The program's file (macOS: the app).
    pub fn path(&self) -> Option<&Path> {
        let p = match self {
            Program::Installed { bin: p, .. }
            | Program::Trash(p)
            | Program::Show(p)
            | Program::Keep(p, _) => p,
        };
        (!p.as_os_str().is_empty()).then_some(p)
    }

    /// The user can choose it.
    pub fn can_go(&self) -> bool {
        !matches!(self, Program::Keep(..))
    }
}

/// What is known about the running program.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    /// The file that runs (`current_exe`).
    pub exe: PathBuf,
    /// The AppImage it runs from, and where that is mounted (`$APPIMAGE`,
    /// `$APPDIR`; inherited ones belong to another program).
    pub appimage: Option<(PathBuf, PathBuf)>,
    /// Where `install.sh` puts it and the menu entries: the home folder and
    /// `$XDG_DATA_HOME`. Linux only.
    pub install: Option<(PathBuf, PathBuf)>,
}

impl Facts {
    /// The file (macOS: the app folder) that the user knows as the program.
    pub fn target(&self) -> PathBuf {
        if let Some((image, mount)) = &self.appimage {
            if self.exe.starts_with(mount) && image.is_absolute() {
                return image.clone();
            }
        }
        // X.app/Contents/MacOS/WinPlayer
        let mut up = self.exe.ancestors().skip(1);
        let inside = [up.next(), up.next()].map(|d| d.and_then(Path::file_name));
        if let (true, Some(app)) = (
            inside == [Some("MacOS".as_ref()), Some("Contents".as_ref())],
            up.next(),
        ) {
            if app.extension().is_some_and(|e| e == "app") {
                return app.to_owned();
            }
        }
        // A new version was installed over the running one (Linux).
        if let Some(p) = self.exe.to_str().and_then(|e| e.strip_suffix(" (deleted)")) {
            if !self.exe.exists() {
                return p.into();
            }
        }
        self.exe.clone()
    }

    /// `install.sh` put `program` where it is: the folder of the menu entry
    /// and the icons.
    pub(crate) fn installed(&self, program: &Path) -> Option<&Path> {
        let (home, share) = self.install.as_ref()?;
        let bin = home.join(".local/bin/winplayer");
        // (A link there is the user's own way of installing.)
        let plain = std::fs::symlink_metadata(&bin).is_ok_and(|m| m.is_file());
        (plain && super::real(&bin) == super::real(program)).then_some(share)
    }

    /// The decision. `may_delete`: the user has the right to delete this
    /// path; `has_trash`: the trash takes it.
    pub fn decide(
        &self,
        may_delete: impl FnOnce(&Path) -> bool,
        has_trash: impl FnOnce(&Path) -> bool,
    ) -> Program {
        let target = self.target();
        if !target.exists() {
            return Program::Keep(target, Keep::Gone);
        }
        if is_development(&target) {
            return Program::Keep(target, Keep::Development);
        }
        if target.iter().any(|c| c == "AppTranslocation") {
            return Program::Keep(target, Keep::Copy);
        }
        if !may_delete(&target) {
            return Program::Keep(target, Keep::Permission);
        }
        if let Some(share) = self.installed(&target) {
            let files = installed_files(&target, share);
            return Program::Installed { bin: target, files };
        }
        if has_trash(&target) {
            Program::Trash(target)
        } else {
            Program::Show(target)
        }
    }
}

/// Built by cargo: in a folder called `target`, or in one that cargo marked
/// as its own.
pub(crate) fn is_development(path: &Path) -> bool {
    path.ancestors().skip(1).any(|d| {
        d.file_name().is_some_and(|n| n == "target") || d.join(".rustc_info.json").exists()
    })
}

/// What `install.sh` installed and is still there (`uninstall.sh` has the
/// same list).
fn installed_files(bin: &Path, share: &Path) -> Vec<PathBuf> {
    let mut files = vec![bin.to_owned(), share.join("applications/winplayer.desktop")];
    let sizes = std::fs::read_dir(share.join("icons/hicolor"));
    let mut icons: Vec<PathBuf> = sizes
        .into_iter()
        .flatten()
        .flatten()
        .map(|size| size.path().join("apps/winplayer.png"))
        .collect();
    icons.sort();
    files.extend(icons);
    files.retain(|f| super::exists(f));
    files
}
