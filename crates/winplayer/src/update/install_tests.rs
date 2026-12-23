//! Real files in throw-away folders. The network is a fake, and so is asking
//! the "new version" for its version, except in the tests of that.

use std::sync::Arc;

use super::*;
use crate::app::testutil::TempDir;
use crate::update::package::head;

const SITE: &str = "https://updates.invalid/version.txt";
const KIND: Kind = if cfg!(windows) {
    Kind::Windows
} else {
    Kind::Linux
};
const NAME: &str = if cfg!(windows) {
    "WinPlayer.exe"
} else {
    "winplayer"
};

fn hex(h: [u8; 32]) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha(data: &[u8]) -> String {
    let mut h = Sha256::default();
    h.update(data);
    hex(h.finish())
}

/// A program of this kind with `tail` in it. Like a real one it does not
/// get much smaller when it is packed.
fn program(tail: &str) -> Vec<u8> {
    let mut p = head(KIND);
    p.extend_from_slice(tail.as_bytes());
    let mut x = 1u32;
    p.resize_with(300_000, || {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (x >> 24) as u8
    });
    p
}

/// What is downloaded to get it.
fn package(program: &[u8]) -> Vec<u8> {
    #[cfg(target_os = "linux")]
    {
        use crate::update::unpack::tests::{entry, gz};
        gz(&[
            entry("w/winplayer", b'0', program),
            entry("w/icons/48.png", b'0', b"new icon"),
            entry(
                "w/winplayer.desktop",
                b'0',
                b"[Desktop Entry]\nName=New\nExec=x\n",
            ),
        ])
    }
    #[cfg(not(target_os = "linux"))]
    program.to_vec()
}

/// A server with a version file and one package.
struct Net {
    text: Option<String>,
    body: Vec<u8>,
    /// The connection is lost after so many bytes.
    lost_at: usize,
    /// Called with every piece.
    during: Box<dyn Fn() + Send + Sync>,
}

impl Net {
    fn new(version: &str, body: Vec<u8>) -> Net {
        let k = KIND.name();
        Net {
            text: Some(format!(
                "version={version}\n{k}.url=https://updates.invalid/get\n{k}.sha256={}\n{k}.size={}\n",
                sha(&body),
                body.len(),
            )),
            body,
            lost_at: usize::MAX,
            during: Box::new(|| {}),
        }
    }
}

impl Fetcher for Net {
    fn fetch(&self, url: &str) -> Option<Vec<u8>> {
        assert_eq!(url, SITE);
        self.text.clone().map(String::into_bytes)
    }
    fn download(&self, url: &str, take: &mut dyn FnMut(&[u8]) -> bool) -> bool {
        assert_eq!(url, "https://updates.invalid/get");
        let mut sent = 0;
        for piece in self.body.chunks(5000) {
            (self.during)();
            if sent >= self.lost_at || !take(piece) {
                return false;
            }
            sent += piece.len();
        }
        true
    }
}

/// A folder with version 2.0 of the program in it, and a file of the user's.
struct Fx {
    _tmp: TempDir,
    dir: PathBuf,
    place: Place,
    old: Vec<u8>,
}

fn fixture(name: &str) -> Fx {
    let tmp = TempDir::new(name);
    let dir = Path::new(&tmp.0).join("程序 folder");
    fs::create_dir(&dir).unwrap();
    let old = program("old");
    fs::write(dir.join(NAME), &old).unwrap();
    fs::write(dir.join("WinPlayer.old.exe"), "mine").unwrap();
    let place = Place {
        kind: KIND,
        program: dir.join(NAME),
        menu: None,
    };
    Fx {
        _tmp: tmp,
        dir,
        place,
        old,
    }
}

impl Fx {
    fn run(&self, net: &Net, job: &Job) -> Result<Exchanged, Stop> {
        self.run_saying(net, job, Some("WinPlayer 2.1"))
    }

    fn run_saying(&self, net: &Net, job: &Job, says: Option<&str>) -> Result<Exchanged, Stop> {
        let version_of = |p: &Path| {
            assert_eq!(p, Beside::New.path(&self.place.program));
            // Only what was checked is ever run, and before anything else
            // is touched.
            assert!(is_program(KIND, &fs::read(p).unwrap()));
            assert_eq!(fs::read(&self.place.program).unwrap(), self.old);
            says.map(str::to_owned)
        };
        let order = Order {
            place: &self.place,
            url: SITE,
            current: "2.0",
            fetcher: net,
            version_of: &version_of,
        };
        run(&order, job)
    }

    fn files(&self) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(&self.dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    fn assert_untouched(&self, why: &str) {
        let mut names = vec!["WinPlayer.old.exe".to_owned(), NAME.to_owned()];
        names.sort();
        assert_eq!(self.files(), names, "{why}");
        assert!(
            fs::read(&self.place.program).unwrap() == self.old,
            "{why}: the program is another"
        );
    }
}

fn quiet() -> Job {
    Job::new(|| {})
}

#[test]
fn the_new_version_takes_the_place_and_the_old_one_waits() {
    let f = fixture("upd_ok");
    let new = program("new");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::Permissions::from_mode(0o750);
        fs::set_permissions(&f.place.program, mode).unwrap();
    }
    // An update that was cut off left these.
    fs::write(Beside::Part.path(&f.place.program), "half").unwrap();
    fs::write(Beside::Old.path(&f.place.program), "older").unwrap();
    let job = Arc::new(quiet());
    assert_eq!(job.step(), Step::Downloading(0));
    let done = f.run(&Net::new("2.1", package(&new)), &job).unwrap();
    assert_eq!(job.step(), Step::Restarting);
    assert!(fs::read(&f.place.program).unwrap() == new);
    let old = Beside::Old.path(&f.place.program);
    assert!(fs::read(&old).unwrap() == f.old);
    assert_eq!(leftovers(&f.place.program), [old]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&f.place.program).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o750);
    }
    // Too late to cancel: nothing is deleted.
    assert!(!job.cancel());
    assert!(fs::read(&f.place.program).unwrap() == new);

    // It does not start: back. Twice does no harm.
    assert_eq!(done.undo(), f.place.program);
    f.assert_untouched("undone");
    assert_eq!(done.undo(), f.place.program);
    f.assert_untouched("undone twice");

    // Again, and it runs: the old one goes.
    let done = f.run(&Net::new("2.1", package(&new)), &quiet()).unwrap();
    done.finish(None);
    clean_up(&f.place.program);
    assert!(fs::read(&f.place.program).unwrap() == new);
    assert!(leftovers(&f.place.program).is_empty());
    assert_eq!(fs::read(f.dir.join("WinPlayer.old.exe")).unwrap(), b"mine");
}

#[test]
fn whatever_goes_wrong_nothing_changes() {
    let f = fixture("upd_bad");
    let good = || Net::new("2.1", package(&program("new")));
    let failed = |net: &Net, want: Failure, why: &str| {
        let r = f.run(net, &quiet()).unwrap_err();
        assert_eq!(r, Stop::Failed(want), "{why}");
        f.assert_untouched(why);
    };
    use Failure::*;

    // No answer; not a version file (a login page, an error page).
    let mut n = good();
    n.text = None;
    failed(&n, Connection, "no version file");
    n.text = Some("<html>".into());
    failed(&n, Connection, "a page");
    // The same version, an older one, none for this kind, another host.
    for v in ["2.0", "1.9.9", "2"] {
        failed(&Net::new(v, package(&program("x"))), NotReady, v);
    }
    let mut n = good();
    n.text = Some("version=2.1\nurl=https://updates.invalid/\n".into());
    failed(&n, NotReady, "no package");
    let mut n = good();
    let text = n.text.take().unwrap();
    n.text = Some(text.replace("updates.invalid", "evil.invalid"));
    failed(&n, NotReady, "another host");
    // Lost at the start and in the middle (also: 404).
    let mut n = good();
    for at in [0, 5000] {
        n.lost_at = at;
        failed(&n, Connection, "lost");
    }
    // Shorter, longer, one bit another.
    let mut n = good();
    n.body.pop();
    failed(&n, Damaged, "short");
    let mut n = good();
    n.body.push(0);
    failed(&n, Damaged, "long");
    let mut n = good();
    n.body[99] ^= 1;
    failed(&n, Damaged, "another bit");
    // What was announced, but no program for this computer.
    for body in [b"#!/bin/sh\n".to_vec(), vec![0; 5000]] {
        failed(&Net::new("2.1", body), Damaged, "no program");
    }
    failed(
        &Net::new("2.1", package(b"#!/bin/sh\nexit 0\n")),
        Damaged,
        "a script",
    );
    // It does not run here, or is another version than was said.
    for says in [None, Some(""), Some("WinPlayer 2.0"), Some("WinPlayer 2.2")] {
        let r = f.run_saying(&good(), &quiet(), says).unwrap_err();
        assert_eq!(r, Stop::Failed(WontStart), "{says:?}");
        f.assert_untouched("does not run");
    }
}

#[test]
fn cancelling_deletes_what_came() {
    let f = fixture("upd_cancel");
    let job = Arc::new(quiet());
    let mut n = Net::new("2.1", package(&program("new")));
    let (j, part) = (Arc::clone(&job), Beside::Part.path(&f.place.program));
    n.during = Box::new(move || {
        assert!(part.exists());
        assert!(j.cancel());
        // At once, not when the download notices. (Windows may wait until
        // that closes the file.)
        assert!(cfg!(windows) || !part.exists());
    });
    assert_eq!(f.run(&n, &job).unwrap_err(), Stop::Cancelled);
    f.assert_untouched("cancelled");
    // Before it began.
    let job = quiet();
    job.cancel();
    let n = Net::new("2.1", package(&program("new")));
    assert_eq!(f.run(&n, &job).unwrap_err(), Stop::Cancelled);
    f.assert_untouched("cancelled at once");
}

#[test]
fn the_progress_is_told_but_not_too_often() {
    let f = fixture("upd_progress");
    let told = Arc::new(AtomicU8::new(0));
    let t = Arc::clone(&told);
    let job = Arc::new(Job::new(move || {
        t.fetch_add(1, Ordering::SeqCst);
    }));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut n = Net::new("2.1", package(&program("new")));
    let (j, s) = (Arc::clone(&job), Arc::clone(&seen));
    n.during = Box::new(move || {
        s.lock().unwrap().push(j.step());
        std::thread::sleep(Duration::from_millis(10));
    });
    f.run(&n, &job).unwrap();
    let seen = seen.lock().unwrap();
    let percent = |s: &Step| match s {
        Step::Downloading(n) => *n,
        s => panic!("{s:?}"),
    };
    assert!(seen.windows(2).all(|w| percent(&w[0]) <= percent(&w[1])));
    assert!(percent(seen.last().unwrap()) > 50, "{seen:?}");
    let told = told.load(Ordering::SeqCst);
    assert!((2..=30).contains(&told), "{told}");
}

/// A disk that is full from the first byte.
#[test]
fn a_full_disk_is_told_from_a_bad_file() {
    struct Full;
    impl Write for Full {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::from_raw_os_error(if cfg!(windows) {
                112
            } else {
                28
            }))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let n = Net::new("2.1", package(&program("new")));
    let text = parse_manifest(n.text.as_ref().unwrap().as_bytes()).unwrap();
    let p = text.package(KIND, SITE).unwrap();
    let r = download(&n, p, &mut Full, &quiet());
    assert_eq!(r, Err(Stop::Failed(Failure::DiskFull)));
}

/// What has one of our names but is no plain file is not touched.
#[test]
fn a_folder_in_the_way_stays() {
    let f = fixture("upd_way");
    for b in Beside::ALL {
        let way = b.path(&f.place.program);
        fs::create_dir(&way).unwrap();
        let n = Net::new("2.1", package(&program("new")));
        let r = f.run(&n, &quiet()).unwrap_err();
        assert_eq!(r, Stop::Failed(Failure::NoAccess), "{b:?}");
        assert!(way.is_dir());
        assert!(leftovers(&f.place.program).is_empty(), "{b:?}");
        fs::remove_dir(&way).unwrap();
        f.assert_untouched("a folder in the way");
    }
}

/// Another process has the new or the old program open (a virus scanner).
#[cfg(windows)]
#[test]
fn a_file_in_use_is_waited_for() {
    use std::os::windows::fs::OpenOptionsExt;
    let f = fixture("upd_busy");
    let hold = |p: &Path| {
        OpenOptions::new()
            .read(true)
            .share_mode(1) // others may read, but not rename
            .open(p)
            .unwrap()
    };
    let n = Net::new("2.1", package(&program("new")));
    // For ever: nothing changes.
    let file = hold(&f.place.program);
    let r = f.run(&n, &quiet()).unwrap_err();
    assert_eq!(r, Stop::Failed(Failure::NoAccess));
    f.assert_untouched("in use");
    // For a moment: it goes on.
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        drop(file);
    });
    f.run(&n, &quiet()).unwrap();
    t.join().unwrap();
    assert!(fs::read(Beside::Old.path(&f.place.program)).unwrap() == f.old);
}

/// Neither rename back works (a scanner has the old program open): the place
/// still does not stay empty.
#[cfg(windows)]
#[test]
fn a_program_that_cannot_be_renamed_back_is_copied() {
    use std::os::windows::fs::OpenOptionsExt;
    let f = fixture("upd_back");
    let program = &f.place.program;
    let old = Beside::Old.path(program);
    fs::rename(program, &old).unwrap();
    let mut how = OpenOptions::new();
    let held = how.read(true).share_mode(1).open(&old).unwrap();
    assert!(fs::rename(&old, program).is_err());
    put_back(&old, program).unwrap();
    assert!(fs::read(program).unwrap() == f.old);
    drop(held);
    assert!(clean_up(program));
    f.assert_untouched("put back");
}

/// Cancelled while the new program is in use (it says its version, or a
/// scanner looks at it): it is deleted when that is over.
#[test]
fn what_is_in_use_is_deleted_later() {
    let f = fixture("upd_later");
    let job = Arc::new(quiet());
    let n = Net::new("2.1", package(&program("new")));
    let said = |p: &Path| {
        let mut how = OpenOptions::new();
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut how, 1);
        let held = how.read(true).open(p).unwrap();
        assert!(job.cancel());
        assert_eq!(p.exists(), cfg!(windows));
        // (Longer than the answer takes.)
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            drop(held);
        });
        Some("WinPlayer 2.1".to_owned())
    };
    let order = Order {
        place: &f.place,
        url: SITE,
        current: "2.0",
        fetcher: &n,
        version_of: &said,
    };
    assert_eq!(run(&order, &job).unwrap_err(), Stop::Cancelled);
    f.assert_untouched("cancelled at the last moment");
}

/// Another process put its own half a download under the same name after
/// ours was complete.
#[test]
fn what_is_on_the_disk_is_what_counts() {
    let f = fixture("upd_other");
    let whole = package(&program("new"));
    let part = Beside::Part.path(&f.place.program);
    struct Swapped(Net, PathBuf);
    impl Fetcher for Swapped {
        fn fetch(&self, url: &str) -> Option<Vec<u8>> {
            self.0.fetch(url)
        }
        fn download(&self, url: &str, take: &mut dyn FnMut(&[u8]) -> bool) -> bool {
            let done = self.0.download(url, take);
            fs::remove_file(&self.1).unwrap();
            fs::write(&self.1, &self.0.body[..self.0.body.len() - 1000]).unwrap();
            done
        }
    }
    let n = Swapped(Net::new("2.1", whole), part);
    let order = Order {
        place: &f.place,
        url: SITE,
        current: "2.0",
        fetcher: &n,
        version_of: &|_| panic!("it must not be run"),
    };
    let r = run(&order, &quiet()).unwrap_err();
    // (Windows notices already that the open file is gone.)
    let other = cfg!(windows) && r == Stop::Failed(Failure::NoAccess);
    assert!(other || r == Stop::Failed(Failure::Damaged), "{r:?}");
    f.assert_untouched("another file");
}

/// The program was marked read-only: its old copy still goes.
#[test]
fn a_read_only_program_can_be_replaced() {
    let f = fixture("upd_ro");
    let mut p = fs::metadata(&f.place.program).unwrap().permissions();
    p.set_readonly(true);
    fs::set_permissions(&f.place.program, p).unwrap();
    let new = program("new");
    let n = Net::new("2.1", package(&new));
    f.run(&n, &quiet()).unwrap();
    assert!(fs::read(&f.place.program).unwrap() == new);
    assert!(clean_up(&f.place.program));
    assert!(leftovers(&f.place.program).is_empty());
}

/// The two steps of Windows, each cut off after the first.
#[test]
fn whichever_program_is_left_takes_the_name() {
    for b in [Beside::Old, Beside::New] {
        let f = fixture("upd_repair");
        let program = &f.place.program;
        let left = b.path(program);
        fs::rename(program, &left).unwrap();
        assert_eq!(repair(&left).as_ref(), Some(program));
        f.assert_untouched("repaired");
        // There is one: this is only a copy with an odd name.
        fs::copy(program, &left).unwrap();
        assert_eq!(repair(&left), None);
        assert_eq!(repair(program), None);
        assert!(left.exists());
    }
}

#[cfg(unix)]
#[test]
fn a_program_is_asked_for_its_version() {
    use std::os::unix::fs::PermissionsExt;
    #[cfg(target_os = "linux")]
    let _one = crate::shell::linux::script_lock();
    let tmp = TempDir::new("upd_version");
    let p = Path::new(&tmp.0).join("p");
    let says = |body: &str| {
        fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        version_of(&p)
    };
    let line = "[ \"$*\" = --version ] && echo WinPlayer 2.1";
    assert_eq!(says(line).as_deref(), Some("WinPlayer 2.1"));
    assert_eq!(says(&format!("{line}\nexit 1")), None);
    assert_eq!(says("echo no such library >&2; exit 127"), None);
    assert_eq!(says("kill -9 $$"), None);
    assert_eq!(version_of(Path::new("/no/such/program")), None);
    fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(version_of(&p), None);
}

/// A scanner that looks at the new program is no reason to say that it does
/// not start.
#[cfg(windows)]
#[test]
fn a_program_in_use_is_started_a_moment_later() {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = TempDir::new("upd_spawn");
    let p = Path::new(&tmp.0).join("p.exe");
    fs::copy(std::env::current_exe().unwrap(), &p).unwrap();
    let mut how = OpenOptions::new();
    let held = how.read(true).share_mode(0).open(&p).unwrap();
    let start = || Command::new(&p).arg("--list").stdout(Stdio::null()).spawn();
    assert!(start().is_err());
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(700));
        drop(held);
    });
    let mut command = Command::new(&p);
    let child = spawn(command.arg("--list").stdout(Stdio::null()));
    assert!(child.unwrap().wait().unwrap().success());
}

/// The same menu entry as from the script that installs it.
#[cfg(target_os = "linux")]
#[test]
fn the_menu_entry_is_the_one_install_sh_writes() {
    let packaging = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/linux");
    let tmp = TempDir::new("upd_menu");
    let root = Path::new(&tmp.0);
    let from = root.join("package");
    fs::create_dir_all(from.join("icons")).unwrap();
    for f in ["install.sh", "winplayer.desktop"] {
        fs::copy(packaging.join(f), from.join(f)).unwrap();
    }
    fs::write(from.join("winplayer"), "p").unwrap();
    fs::write(from.join("icons/48.png"), "old icon").unwrap();
    let home = root.join("a \"b\" $c `d` \\e 50% é");
    fs::create_dir(&home).unwrap();
    let ran = Command::new("sh")
        .arg(from.join("install.sh"))
        .env("HOME", &home)
        .env_remove("XDG_DATA_HOME")
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(ran.success());
    let share = home.join(".local/share");
    let entry = share.join("applications/winplayer.desktop");
    let bin = home.join(".local/bin/winplayer");
    let template = fs::read_to_string(packaging.join("winplayer.desktop")).unwrap();
    let written = fs::read_to_string(&entry).unwrap();
    assert_eq!(menu_entry(&template, bin.to_str().unwrap()), written);

    // Nothing new: nothing is written.
    let extras = |desktop: &str, icon: &str| Extras {
        desktop: Some(desktop.into()),
        icons: vec![(48, icon.into()), (64, b"another size".to_vec())],
    };
    let time = |p: &Path| fs::metadata(p).unwrap().modified().unwrap();
    let before = time(&entry);
    let same = Extras {
        icons: vec![(48, b"old icon".to_vec())],
        ..extras(&template, "")
    };
    update_menu(&bin, &share, &same);
    assert_eq!(time(&entry), before);
    // A changed entry, a changed icon, a new size.
    let changed = template.replace("GenericName=Music Player", "GenericName=Player");
    update_menu(&bin, &share, &extras(&changed, "new icon"));
    let now = fs::read_to_string(&entry).unwrap();
    assert_eq!(now, written.replace("=Music Player", "=Player"));
    let icon = |px: &str| {
        let p = share.join(format!("icons/hicolor/{px}/apps/winplayer.png"));
        fs::read_to_string(p).unwrap()
    };
    assert_eq!(
        (icon("48x48"), icon("64x64")),
        ("new icon".into(), "another size".into())
    );
    assert!(!entry.with_file_name("winplayer.desktop.new").exists());
    // The user has deleted it: it stays away.
    fs::remove_file(&entry).unwrap();
    update_menu(&bin, &share, &extras(&template, "x"));
    assert!(!entry.exists() && icon("48x48") == "new icon");
}

#[cfg(target_os = "linux")]
#[test]
fn which_copies_can_be_replaced() {
    use super::super::package::place;
    use crate::uninstall::program::Facts;
    let f = fixture("upd_place");
    let home = f.dir.join("home");
    let bin = home.join(".local/bin/winplayer");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    fs::write(&bin, "p").unwrap();
    let facts = |exe: &Path| Facts {
        exe: exe.to_owned(),
        appimage: None,
        install: Some((home.clone(), home.join("share"))),
    };
    let at = |exe: &Path| place(&facts(exe), |_| true);
    if !cfg!(target_arch = "x86_64") {
        assert_eq!(at(&bin), None);
        return;
    }
    let p = at(&f.place.program).unwrap();
    assert_eq!(p, f.place);
    assert_eq!(at(&bin).unwrap().menu, Some(home.join("share")));
    // Not the user's; a development build; one of an update's other names;
    // a program that is gone.
    assert_eq!(place(&facts(&bin), |_| false), None);
    let dev = f.dir.join("target/release/WinPlayer");
    fs::create_dir_all(dev.parent().unwrap()).unwrap();
    fs::write(&dev, "p").unwrap();
    assert_eq!(at(&dev), None);
    let old = Beside::Old.path(&bin);
    fs::write(&old, "p").unwrap();
    assert_eq!(at(&old), None);
    assert_eq!(at(&f.dir.join("nothing")), None);

    // An AppImage, through a link; `$APPIMAGE` of another program around us.
    let image = f.dir.join("W.AppImage");
    fs::write(&image, "p").unwrap();
    std::os::unix::fs::symlink(&image, f.dir.join("link")).unwrap();
    let mut a = facts(Path::new("/tmp/.mount_W/usr/bin/winplayer"));
    a.appimage = Some((f.dir.join("link"), "/tmp/.mount_W".into()));
    let p = place(&a, |_| true).unwrap();
    assert_eq!((p.kind, p.menu), (Kind::AppImage, None));
    assert_eq!(p.program, fs::canonicalize(&image).unwrap());
    a.exe = bin.clone();
    assert_eq!(place(&a, |_| true).unwrap().kind, Kind::Linux);
}

/// The rights are asked for without leaving a trace.
#[test]
fn asking_whether_it_may_changes_nothing() {
    let f = fixture("upd_may");
    if !cfg!(target_os = "macos") {
        assert!(crate::uninstall::system::may_replace(&f.place.program));
    }
    f.assert_untouched("asked");
    assert!(!crate::uninstall::system::may_replace(
        &f.dir.join("no/such/program")
    ));
}
