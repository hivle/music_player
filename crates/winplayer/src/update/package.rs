//! The packages an update can install, and which one this copy of the
//! program takes: decisions only, the same on every platform.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use super::{sha256, split_https_url};
use crate::uninstall::program::{is_development, Facts};

/// The largest package that is downloaded (bytes).
pub const MAX_PACKAGE: u64 = 64 << 20;

/// What there are packages for. The name of a kind starts its lines in the
/// version file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// `WinPlayer.exe`.
    Windows,
    /// The `.tar.gz` with the program for Linux, its icons and menu entry.
    Linux,
    /// The AppImage.
    AppImage,
}

impl Kind {
    /// Every kind.
    pub const ALL: [Kind; 3] = [Kind::Windows, Kind::Linux, Kind::AppImage];

    /// The name in the version file and in `settings.ini`.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Windows => "windows",
            Kind::Linux => "linux",
            Kind::AppImage => "appimage",
        }
    }

    /// The kind called `name`.
    pub fn from_name(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.name() == name)
    }
}

/// One package, as the version file describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    /// Where it is (`https://…`).
    pub url: String,
    /// The SHA-256 of the file.
    pub sha256: [u8; 32],
    /// Its size in bytes (1 to [`MAX_PACKAGE`]).
    pub size: u64,
}

/// The lines of one kind while the version file is read. The first of a
/// repeated key counts, good or bad.
#[derive(Debug, Default)]
pub(super) struct Lines {
    url: Option<Option<String>>,
    sha256: Option<Option<[u8; 32]>>,
    size: Option<Option<u64>>,
}

impl Lines {
    pub fn add(&mut self, key: &str, value: &str) {
        match key {
            "url" => {
                let url = split_https_url(value).map(|_| value.to_owned());
                self.url.get_or_insert(url);
            }
            "sha256" => {
                self.sha256.get_or_insert(sha256::parse_hex(value));
            }
            "size" => {
                let digits = !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
                let size = value.parse().ok().filter(|_| digits);
                self.size
                    .get_or_insert(size.filter(|n| (1..=MAX_PACKAGE).contains(n)));
            }
            _ => {}
        }
    }

    /// The package, if all of it is there and good.
    pub fn package(self) -> Option<Package> {
        Some(Package {
            url: self.url??,
            sha256: self.sha256??,
            size: self.size??,
        })
    }
}

/// Both are `https://` addresses on the same host and port.
pub fn same_host(a: &str, b: &str) -> bool {
    let parts = |u| split_https_url(u).map(|(host, port, _)| (host.to_ascii_lowercase(), port));
    parts(a).is_some_and(|a| Some(a) == parts(b))
}

/// `head` starts a program for 64-bit x86 of this kind (what is in the
/// `.tar.gz`, for [`Kind::Linux`]).
pub fn is_program(kind: Kind, head: &[u8]) -> bool {
    let at = |i: usize, want: &[u8]| head.get(i..i + want.len()) == Some(want);
    let elf = || {
        // 64 bit, little-endian; an executable, position-independent or
        // not; x86-64.
        at(0, b"\x7fELF\x02\x01") && (at(16, &[2, 0]) || at(16, &[3, 0])) && at(18, &[62, 0])
    };
    match kind {
        Kind::Windows => {
            let pe = head.get(60..64).map(|b| {
                let b = [b[0], b[1], b[2], b[3]];
                u32::from_le_bytes(b) as usize
            });
            let Some(pe) = pe.filter(|&p| p < 4096) else {
                return false;
            };
            let flags = head.get(pe + 22..pe + 24).map_or(0, |b| b[0] as u16);
            // An executable image (2), x86-64, PE32+.
            at(0, b"MZ")
                && at(pe, b"PE\0\0\x64\x86")
                && flags & 2 != 0
                && at(pe + 24, &[0x0b, 0x02])
        }
        Kind::Linux => elf(),
        Kind::AppImage => elf() && at(8, b"AI\x02"),
    }
}

/// Files beside the program that belong to an update. They are gone when
/// the new version has run for a moment; one that was interrupted leaves
/// them until the next start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Beside {
    /// What has been downloaded so far.
    Part,
    /// The new version, complete and checked.
    New,
    /// The version from before, until the new one has started.
    Old,
}

impl Beside {
    /// Every one.
    pub const ALL: [Beside; 3] = [Beside::Part, Beside::New, Beside::Old];

    fn tag(self) -> &'static str {
        match self {
            Beside::Part => ".update-part",
            Beside::New => ".update",
            Beside::Old => ".before-update",
        }
    }

    /// Its path beside `program`: `winplayer.before-update`,
    /// `WinPlayer.before-update.exe`. (Windows starts only what is called
    /// `.exe`, and the two programs must be of use by themselves.)
    pub fn path(self, program: &Path) -> PathBuf {
        let name = program.file_name().unwrap_or_default();
        let exe = extension_exe(program).filter(|_| self != Beside::Part);
        let mut out = OsString::from(exe.map_or(name, |_| program.file_stem().unwrap_or(name)));
        out.push(self.tag());
        if let Some(e) = exe {
            out.push(".");
            out.push(e);
        }
        program.with_file_name(out)
    }
}

fn extension_exe(p: &Path) -> Option<&OsStr> {
    p.extension().filter(|e| e.eq_ignore_ascii_case("exe"))
}

/// The program that `path` stands beside, if it is called as
/// [`Beside::New`] or [`Beside::Old`] are.
pub fn program_beside(path: &Path) -> Option<PathBuf> {
    let exe = extension_exe(path);
    let name = exe
        .map_or(path.file_name(), |_| path.file_stem())?
        .to_str()?;
    let stem = [Beside::New, Beside::Old]
        .iter()
        .find_map(|b| name.strip_suffix(b.tag()))
        .filter(|s| !s.is_empty())?;
    let mut out = OsString::from(stem);
    if let Some(e) = exe {
        out.push(".");
        out.push(e);
    }
    Some(path.with_file_name(out))
}

/// A copy of the program that can replace itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// The package for it.
    pub kind: Kind,
    /// The program's file.
    pub program: PathBuf,
    /// `install.sh` put it there: the folder with the menu entry and the
    /// icons (`~/.local/share`).
    pub menu: Option<PathBuf>,
}

/// What an update would replace, if it can: `None` for a development build,
/// where the user may not write (`may_replace`), and for a Mac's app.
pub fn place(facts: &Facts, may_replace: impl FnOnce(&Path) -> bool) -> Option<Place> {
    if cfg!(target_os = "macos") || !cfg!(target_arch = "x86_64") {
        return None;
    }
    let mut program = facts.target();
    let kind = if cfg!(windows) {
        Kind::Windows
    } else if program != facts.exe && facts.appimage.as_ref().is_some_and(|a| a.0 == program) {
        // (`$APPIMAGE` may be a link to the file.)
        program = std::fs::canonicalize(&program).ok()?;
        Kind::AppImage
    } else {
        Kind::Linux
    };
    let plain = std::fs::symlink_metadata(&program).is_ok_and(|m| m.is_file());
    if !plain
        || is_development(&program)
        || program_beside(&program).is_some()
        || !may_replace(&program)
    {
        return None;
    }
    let menu = facts.installed(&program).map(Path::to_owned);
    Some(Place {
        kind,
        program,
        menu,
    })
}

/// The first bytes of a program of this kind.
#[cfg(test)]
pub(crate) fn head(kind: Kind) -> Vec<u8> {
    let mut h = vec![0u8; 512];
    if kind == Kind::Windows {
        h[..2].copy_from_slice(b"MZ");
        h[60] = 0x80;
        h[0x80..0x86].copy_from_slice(b"PE\0\0\x64\x86");
        h[0x80 + 22] = 0x22;
        h[0x80 + 24..0x80 + 26].copy_from_slice(&[0x0b, 0x02]);
    } else {
        h[..6].copy_from_slice(b"\x7fELF\x02\x01");
        h[16] = 3;
        h[18] = 62;
        if kind == Kind::AppImage {
            h[8..11].copy_from_slice(b"AI\x02");
        }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        let site = "https://Updates.example.org/v.txt";
        assert!(same_host(site, "https://updates.example.org/dl/x.exe"));
        assert!(same_host(site, "https://updates.example.org:443/x"));
        for other in [
            "https://example.org/x",
            "https://updates.example.org.evil.net/x",
            "https://updates.example.org:8443/x",
            "http://updates.example.org/x",
            "https://updates.example.org@evil.net/x",
            "",
        ] {
            assert!(!same_host(site, other), "{other}");
        }
        assert!(!same_host("", ""));
    }

    #[test]
    fn only_programs_for_this_kind_of_computer() {
        for k in Kind::ALL {
            let good = head(k);
            assert!(is_program(k, &good), "{k:?}");
            for n in [0, 1, 40, 63, 100] {
                assert!(!is_program(k, &good[..n.min(19)]), "{k:?} cut at {n}");
            }
            assert!(!is_program(k, b"<!DOCTYPE html>"));
            assert!(!is_program(k, b"#!/bin/sh\nexit 0\n"));
        }
        assert!(!is_program(Kind::Windows, &head(Kind::Linux)));
        assert!(!is_program(Kind::Linux, &head(Kind::Windows)));
        assert!(!is_program(Kind::AppImage, &head(Kind::Linux)));
        // 32 bit, ARM, a DLL-like image that is no program, a wild offset.
        let with = |k, i: usize, b: u8| {
            let mut h = head(k);
            h[i] = b;
            h
        };
        assert!(!is_program(Kind::Linux, &with(Kind::Linux, 4, 1)));
        assert!(!is_program(Kind::Linux, &with(Kind::Linux, 18, 183)));
        assert!(!is_program(Kind::Linux, &with(Kind::Linux, 16, 1)));
        let win = |i, b| is_program(Kind::Windows, &with(Kind::Windows, i, b));
        assert!(!win(0x84, 0x4c));
        assert!(!win(0x80 + 22, 0));
        assert!(!win(0x80 + 25, 1));
        assert!(!win(63, 0xff));
        // The program these tests are, where there is a kind for it.
        if cfg!(all(target_arch = "x86_64", not(target_os = "macos"))) {
            let me = std::fs::read(std::env::current_exe().unwrap()).unwrap();
            let k = if cfg!(windows) {
                Kind::Windows
            } else {
                Kind::Linux
            };
            assert!(is_program(k, &me[..4096]));
        }
    }

    #[test]
    fn names_beside_the_program() {
        let name = |b: Beside, p: &str| {
            let p = Path::new("dir.x").join(p);
            let q = b.path(&p);
            assert_eq!(q.parent(), p.parent());
            q.file_name().unwrap().to_str().unwrap().to_owned()
        };
        use Beside::*;
        assert_eq!(name(Old, "WinPlayer.exe"), "WinPlayer.before-update.exe");
        assert_eq!(name(New, "WinPlayer (1).EXE"), "WinPlayer (1).update.EXE");
        assert_eq!(name(Part, "WinPlayer.exe"), "WinPlayer.exe.update-part");
        assert_eq!(name(Old, "winplayer"), "winplayer.before-update");
        assert_eq!(name(New, "音乐 2.1.AppImage"), "音乐 2.1.AppImage.update");
        // And back.
        for p in ["d/WinPlayer.exe", "d/winplayer", "d/WinPlayer-2.1.AppImage"] {
            let p = Path::new(p);
            assert_eq!(program_beside(&New.path(p)).as_deref(), Some(p));
            assert_eq!(program_beside(&Old.path(p)).as_deref(), Some(p));
            assert_eq!(program_beside(&Part.path(p)), None);
        }
        // Names a user may give a copy.
        for p in [
            "WinPlayer.exe",
            "WinPlayer.old.exe",
            "WinPlayer-before-update.exe",
            "WinPlayer.before-update.bak",
            "WinPlayer before-update.exe",
            ".before-update.exe",
            "winplayer.updated",
        ] {
            assert_eq!(program_beside(Path::new(p)), None, "{p}");
        }
    }

    #[test]
    fn a_package_needs_all_three_lines() {
        let hash = "ab".repeat(32);
        let read = |lines: &[(&str, &str)]| {
            let mut l = Lines::default();
            lines.iter().for_each(|(k, v)| l.add(k, v));
            l.package()
        };
        let (u, h) = (("url", "https://e.org/x"), ("sha256", hash.as_str()));
        let p = read(&[u, h, ("size", "7"), ("file", "x"), ("url", "https://z")]).unwrap();
        assert_eq!((p.url.as_str(), p.size), ("https://e.org/x", 7));
        assert_eq!(p.sha256, [0xab; 32]);
        assert_eq!(read(&[u, h]), None);
        assert_eq!(read(&[u, ("size", "7")]), None);
        assert_eq!(read(&[h, ("size", "7"), ("file", "x")]), None);
        assert_eq!(read(&[("url", "http://e.org/x"), h, ("size", "7")]), None);
        assert_eq!(read(&[u, ("sha256", "abc"), h, ("size", "7")]), None);
        for bad in [
            "",
            "0",
            "-1",
            "+7",
            "7k",
            "67108865",
            "99999999999999999999",
        ] {
            assert_eq!(read(&[u, h, ("size", bad)]), None, "{bad}");
        }
        assert!(read(&[u, h, ("size", "67108864")]).is_some());
    }
}
