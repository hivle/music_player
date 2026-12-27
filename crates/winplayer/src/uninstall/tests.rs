//! Real files in throw-away folders; the system is a fake, except for the
//! Linux trash, which gets a folder of its own.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fs;
use std::rc::Rc;

use super::program::Facts;
use super::*;
use crate::app::testutil::TempDir;

/// A [`System`] that touches nothing outside the test's folder: its trash is
/// a folder there (`None` = it takes nothing).
#[derive(Default, Clone)]
pub(crate) struct Fake {
    pub another: bool,
    pub users: Vec<PathBuf>,
    pub extra: Vec<Extra>,
    pub program: Program,
    pub trash: Option<PathBuf>,
    /// `finish(installed)` calls.
    pub finished: Rc<RefCell<Vec<bool>>>,
}

thread_local! {
    static CURRENT: RefCell<Fake> = RefCell::default();
}

/// What the bridge's tests on this thread get.
pub(crate) fn current() -> Fake {
    CURRENT.with(|c| c.borrow().clone())
}

pub(crate) fn set_current(f: Fake) {
    CURRENT.with(|c| *c.borrow_mut() = f);
}

impl System for Fake {
    fn another_instance(&self) -> bool {
        self.another
    }
    fn places(&self) -> (Vec<PathBuf>, Vec<Extra>) {
        (self.users.clone(), self.extra.clone())
    }
    fn program(&self) -> Program {
        self.program.clone()
    }
    fn trash(&self, path: &Path) -> bool {
        self.trash
            .as_ref()
            .is_some_and(|t| fs::rename(path, t.join(file_name(path))).is_ok())
    }
    fn finish(&self, installed: bool) {
        self.finished.borrow_mut().push(installed);
    }
}

fn put(root: &Path, files: &[&str]) {
    for f in files {
        let p = root.join(f);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, "x").unwrap();
    }
}

/// Everything under `root`, relative, folders with a slash; links are not
/// followed.
pub(crate) fn tree(root: &Path) -> BTreeSet<String> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeSet<String>) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let rel = e.path().strip_prefix(root).unwrap().to_owned();
            let rel = rel.to_string_lossy().replace('\\', "/");
            if e.file_type().unwrap().is_dir() {
                out.insert(format!("{rel}/"));
                walk(root, &e.path(), out);
            } else {
                out.insert(rel);
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(root, root, &mut out);
    out
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

fn places(data: PathBuf) -> Places {
    Places {
        data,
        playlists: vec!["1".into(), "2019".into(), "Renamed here".into()],
        ..Places::default()
    }
}

fn stays(plan: &Plan) -> Vec<(String, bool)> {
    let rel = |p: &Path| p.strip_prefix(&plan.data).unwrap().to_owned();
    plan.stays
        .iter()
        .map(|s| (rel(&s.path).to_string_lossy().replace('\\', "/"), s.link))
        .collect()
}

const OURS: [&str; 18] = [
    "settings.ini",
    "settings.ini.tmp",
    "history.m3u8",
    "history.times.txt",
    "queue.m3u8",
    "library.rs.idx",
    "library.rs.idx.tmp",
    "tagcache.rs.txt",
    "loudness.txt",
    "loudness.txt.tmp",
    "library.idx",
    "tagcache.txt",
    "playlists/1.m3u8",
    "playlists/1.m3u8.tmp",
    "playlists/27.m3u8",
    "playlists/2019.m3u8",
    "covers/0123456789abcdef_128.jpg",
    "covers/0123456789abcdef_128.jpg.tmp",
];

#[test]
fn everything_of_ours_goes_and_the_folder_with_it() {
    let tmp = TempDir::new("uninst_all");
    // A CJK path with a space.
    let data = Path::new(&tmp.0).join("用户 数据/WinPlayer");
    put(&data, &OURS);
    let before = tree(Path::new(&tmp.0));
    let sys = Fake::default();
    let plan = Plan::new(&places(data.clone()), Program::default());
    // Looking changes nothing, twice gives the same.
    assert_eq!(tree(Path::new(&tmp.0)), before);
    assert_eq!(plan, Plan::new(&places(data.clone()), Program::default()));
    assert_eq!(plan.files.len(), OURS.len());
    assert!(!plan.refused && plan.stays.is_empty() && plan.unread.is_empty());
    let r = perform(&plan, true, &sys);
    assert!(r.is_clean(), "{r:?}");
    assert_eq!(tree(Path::new(&tmp.0)), set(&["用户 数据/"]));
    // Again: nothing there, nothing to complain about.
    let plan = Plan::new(&places(data), Program::default());
    assert!(plan.files.is_empty() && plan.folders.is_empty());
    assert!(perform(&plan, true, &sys).is_clean());
}

#[test]
fn what_winplayer_does_not_write_stays() {
    let tmp = TempDir::new("uninst_unknown");
    let data = Path::new(&tmp.0).join("data");
    let theirs = [
        "notes.txt",
        "Settings.ini.bak",
        "song.mp3",
        "history.m3u8.old",
        "sub/settings.ini",
        "playlists/My export.m3u8",
        "playlists/Renamed here.m3u8",
        "playlists/2020.m3u8",
        "playlists/01.m3u8",
        "playlists/+1.m3u8",
        "playlists/1.txt",
        "playlists/deep/2.m3u8",
        "covers/holiday.jpg",
        "covers/FEDCBA9876543210_128.jpg",
        "covers/0123456789abcdef_.jpg",
    ];
    put(&data, &OURS);
    put(&data, &theirs);
    // A folder where a file of ours would be.
    fs::remove_file(data.join("queue.m3u8")).unwrap();
    put(&data, &["queue.m3u8/inside.txt"]);
    let plan = Plan::new(&places(data.clone()), Program::default());
    let names: Vec<String> = stays(&plan).into_iter().map(|s| s.0).collect();
    assert_eq!(
        names,
        [
            "Settings.ini.bak",
            "covers/0123456789abcdef_.jpg",
            "covers/FEDCBA9876543210_128.jpg",
            "covers/holiday.jpg",
            "history.m3u8.old",
            "notes.txt",
            "playlists/+1.m3u8",
            "playlists/01.m3u8",
            "playlists/1.txt",
            "playlists/2020.m3u8",
            "playlists/My export.m3u8",
            "playlists/Renamed here.m3u8",
            "playlists/deep",
            "queue.m3u8",
            "song.mp3",
            "sub"
        ]
    );
    // It was said before: no complaint after.
    assert!(perform(&plan, true, &Fake::default()).is_clean());
    let mut left = set(&theirs);
    left.extend(set(&[
        "sub/",
        "playlists/",
        "playlists/deep/",
        "covers/",
        "queue.m3u8/",
        "queue.m3u8/inside.txt",
    ]));
    assert_eq!(tree(&data), left);
}

#[test]
fn folders_that_are_not_ours_alone_are_refused() {
    let tmp = TempDir::new("uninst_refused");
    let root = Path::new(&tmp.0);
    put(root, &["home/Music/a.mp3", "home/settings.ini", "home/d/x"]);
    let home = root.join("home");
    let users = vec![home.clone(), home.join("Music"), PathBuf::new()];
    let refused = |data: PathBuf| {
        let mut p = places(data);
        p.users = users.clone();
        Plan::new(&p, Program::default()).refused
    };
    assert!(refused(home.clone()));
    assert!(refused(root.to_owned()), "holds the home folder");
    assert!(refused(home.join("Music")));
    assert!(refused(home.join("d/../Music")));
    assert!(!refused(home.join("d")));
    assert!(!refused(home.join("not yet there")));
    let disk = root.ancestors().last().unwrap().to_owned();
    let p = Plan::new(&places(disk), Program::default());
    assert!(p.refused && p.files.is_empty() && p.folders.is_empty());

    // The home folder by another name.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root, root.join("again")).unwrap();
        assert!(refused(root.join("again/home")));
        let mut p = places(home.clone());
        p.users = vec![root.join("again/home/Music")];
        assert!(Plan::new(&p, Program::default()).refused);
    }
    // A folder of the user's that is not there (an unplugged disk) or that
    // holds the data folder is no reason.
    let mut p = places(home.join("d"));
    p.users = vec![root.join("unplugged/Music"), home.clone()];
    assert!(!Plan::new(&p, Program::default()).refused);

    // Nothing in it is deleted.
    let before = tree(root);
    let mut p = places(home);
    p.users = users;
    let plan = Plan::new(&p, Program::default());
    assert!(perform(&plan, true, &Fake::default()).is_clean());
    assert_eq!(tree(root), before);
}

#[cfg(unix)]
#[test]
fn links_are_neither_followed_nor_deleted() {
    use std::os::unix::fs::symlink;
    let tmp = TempDir::new("uninst_links");
    let root = Path::new(&tmp.0);
    let data = root.join("data");
    put(
        root,
        &["else/1.m3u8", "else/history.m3u8", "data/settings.ini"],
    );
    symlink(root.join("else"), data.join("playlists")).unwrap();
    symlink(root.join("else/history.m3u8"), data.join("history.m3u8")).unwrap();
    symlink("/nowhere", data.join("queue.m3u8")).unwrap();
    let plan = Plan::new(&places(data.clone()), Program::default());
    assert_eq!(
        stays(&plan),
        ["history.m3u8", "playlists", "queue.m3u8"].map(|n| (n.to_owned(), true))
    );
    assert_eq!(plan.files, [data.join("settings.ini")]);
    assert!(perform(&plan, true, &Fake::default()).is_clean());
    assert_eq!(
        tree(root),
        set(&[
            "else/",
            "else/1.m3u8",
            "else/history.m3u8",
            "data/",
            "data/history.m3u8",
            "data/playlists",
            "data/queue.m3u8",
        ])
    );

    // The data folder itself through a link: its files go, link and folder
    // stay. Through a link to the home folder it is refused.
    put(
        root,
        &["far/settings.ini", "far/covers/0123456789abcdef_64.jpg"],
    );
    symlink(root.join("far"), root.join("link")).unwrap();
    let plan = Plan::new(&places(root.join("link")), Program::default());
    assert!(perform(&plan, true, &Fake::default()).is_clean());
    assert!(tree(&root.join("far")).is_empty() && root.join("link").is_dir());
    let mut p = places(root.join("link"));
    p.users = vec![root.join("far")];
    assert!(Plan::new(&p, Program::default()).refused);
}

/// Something swapped between the plan and its execution.
#[cfg(unix)]
#[test]
fn a_file_that_became_a_link_is_left() {
    let tmp = TempDir::new("uninst_swap");
    let data = Path::new(&tmp.0).join("data");
    put(&data, &["settings.ini", "history.m3u8"]);
    put(Path::new(&tmp.0), &["precious"]);
    let plan = Plan::new(&places(data.clone()), Program::default());
    fs::remove_file(data.join("settings.ini")).unwrap();
    std::os::unix::fs::symlink("../precious", data.join("settings.ini")).unwrap();
    // One that is gone is what was wanted.
    fs::remove_file(data.join("history.m3u8")).unwrap();
    let r = perform(&plan, true, &Fake::default());
    assert_eq!(r.failed.len(), 1, "{r:?}");
    assert_eq!(r.failed[0].reason, Reason::Changed);
    assert!(exists(&data.join("settings.ini")) && Path::new(&tmp.0).join("precious").exists());
}

/// A whole folder swapped: neither what a link leads to nor what is in
/// another folder in its place is touched, although the names are right.
#[test]
fn a_folder_that_became_another_is_left() {
    let tmp = TempDir::new("uninst_swap_dir");
    let root = Path::new(&tmp.0);
    let data = root.join("data");
    put(&data, &["settings.ini", "playlists/1.m3u8", "covers/x.jpg"]);
    put(root, &["else/1.m3u8", "else/settings.ini"]);
    let plan = Plan::new(&places(data.clone()), Program::default());
    fs::rename(data.join("playlists"), root.join("moved")).unwrap();
    if !link_dir(&root.join("else"), &data.join("playlists")) {
        eprintln!("SKIPPED: no links here");
        return;
    }
    let r = perform(&plan, true, &Fake::default());
    assert_eq!(r.failed.len(), 1, "{r:?}");
    assert_eq!(r.failed[0].path, data.join("playlists/1.m3u8"));
    assert_eq!(r.failed[0].reason, Reason::Changed);
    assert!(root.join("else/1.m3u8").exists() && exists(&data.join("playlists")));
    assert!(!data.join("settings.ini").exists());

    // The link was there but empty of files of ours: it stays too.
    let _ = fs::remove_dir(data.join("playlists"));
    let _ = fs::remove_file(data.join("playlists"));
    fs::create_dir(data.join("playlists")).unwrap();
    let plan = Plan::new(&places(data.clone()), Program::default());
    fs::remove_dir(data.join("playlists")).unwrap();
    assert!(link_dir(&root.join("else"), &data.join("playlists")));
    let r = perform(&plan, true, &Fake::default());
    assert_eq!(r.failed.len(), 1, "{r:?}");
    assert!(exists(&data.join("playlists")) && root.join("else/1.m3u8").exists());

    // The data folder itself.
    put(root, &["data3/settings.ini"]);
    let plan = Plan::new(&places(root.join("data3")), Program::default());
    fs::rename(root.join("data3"), root.join("data4")).unwrap();
    assert!(link_dir(&root.join("else"), &root.join("data3")));
    let r = perform(&plan, true, &Fake::default());
    assert_eq!(r.failed.len(), 1, "{r:?}");
    assert!(root.join("else/settings.ini").exists() && root.join("data3").exists());
}

/// A link to a folder; on Windows a junction, which needs no rights.
fn link_dir(to: &Path, at: &Path) -> bool {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(to, at).is_ok();
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([at, to])
            .output();
        eprintln!("mklink: {made:?}");
        is_link(at) && at.is_dir()
    }
}

/// A junction (or link) where `playlists`, `covers` or the data folder is.
#[test]
fn junctions_are_not_followed() {
    let tmp = TempDir::new("uninst_junction");
    let root = Path::new(&tmp.0);
    let data = root.join("data");
    put(root, &["else/1.m3u8", "data/settings.ini"]);
    if !link_dir(&root.join("else"), &data.join("playlists")) {
        eprintln!("SKIPPED: no links here");
        return;
    }
    let plan = Plan::new(&places(data.clone()), Program::default());
    assert_eq!(stays(&plan), [("playlists".to_owned(), true)]);
    assert!(perform(&plan, true, &Fake::default()).is_clean());
    assert!(root.join("else/1.m3u8").exists() && exists(&data.join("playlists")));
}

#[test]
fn a_failure_is_told_and_the_rest_goes_on() {
    let tmp = TempDir::new("uninst_partial");
    let data = Path::new(&tmp.0).join("data");
    put(&data, &["settings.ini", "history.m3u8", "queue.m3u8"]);
    let plan = Plan::new(&places(data.clone()), Program::default());
    // (Works as root too: what was a file is a folder now.)
    fs::remove_file(data.join("history.m3u8")).unwrap();
    put(&data, &["history.m3u8/x"]);
    let sys = Fake::default();
    let r = perform(&plan, true, &sys);
    let failed: Vec<&Path> = r.failed.iter().map(|f| f.path.as_path()).collect();
    assert_eq!(failed, [data.join("history.m3u8")]);
    assert_eq!(tree(&data), set(&["history.m3u8/", "history.m3u8/x"]));
    assert_eq!(*sys.finished.borrow(), [false]);

    // A stranger that came after the plan keeps the folder, and is told.
    let data = Path::new(&tmp.0).join("data2");
    put(&data, &["settings.ini"]);
    let plan = Plan::new(&places(data.clone()), Program::default());
    put(&data, &["new"]);
    let r = perform(&plan, true, &sys);
    assert_eq!(r.failed.len(), 1);
    assert_eq!(
        (&r.failed[0].path, &r.failed[0].reason),
        (&data, &Reason::Changed)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn without_permission_nothing_goes_and_all_is_told() {
    use std::os::unix::fs::PermissionsExt;
    // SAFETY: a plain call.
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("SKIPPED: root may delete anything");
        return;
    }
    let tmp = TempDir::new("uninst_perm");
    let data = Path::new(&tmp.0).join("data");
    put(&data, &["settings.ini", "covers/0123456789abcdef_64.jpg"]);
    fs::set_permissions(&data, fs::Permissions::from_mode(0o500)).unwrap();
    let r = perform(
        &Plan::new(&places(data.clone()), Program::default()),
        true,
        &Fake::default(),
    );
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(r.failed.iter().any(|f| f.path == data.join("settings.ini")));
    assert!(r.failed.iter().all(|f| f.reason == Reason::Permission));
}

#[test]
fn places_outside_the_data_folder() {
    let tmp = TempDir::new("uninst_extra");
    let root = Path::new(&tmp.0);
    put(root, &["prefs/ours.plist", "prefs/other.plist"]);
    put(root, &["state/a", "state/b", "state2/a"]);
    let extra = |dir: &str, whole| Extra {
        dir: root.join(dir),
        own: |n| n == "ours.plist" || n == "a",
        whole,
    };
    let mut p = places(root.join("none"));
    p.extra = vec![
        extra("prefs", false),
        extra("state", true),
        extra("state2", true),
        extra("missing", true),
    ];
    let plan = Plan::new(&p, Program::default());
    // What is in a folder the system shares is nobody's business.
    assert_eq!(plan.stays.len(), 1);
    assert!(perform(&plan, true, &Fake::default()).is_clean());
    assert_eq!(
        tree(root),
        set(&["prefs/", "prefs/other.plist", "state/", "state/b"])
    );
}

fn decide(f: &Facts, may: bool, trash: bool) -> Program {
    f.decide(|_| may, |_| trash)
}

#[test]
fn where_the_program_is_decides() {
    let tmp = TempDir::new("uninst_program");
    let root = Path::new(&tmp.0);
    put(
        root,
        &[
            "apps/WinPlayer",
            "project/target/release/WinPlayer",
            "build/debug/WinPlayer",
            "build/.rustc_info.json",
            "Applications/WinPlayer.app/Contents/MacOS/WinPlayer",
            "AppTranslocation/1/d/WinPlayer.app/Contents/MacOS/WinPlayer",
            "WinPlayer.AppImage",
            "mount/usr/bin/winplayer",
        ],
    );
    let at = |p: &str| Facts {
        exe: root.join(p),
        ..Facts::default()
    };
    let loose = at("apps/WinPlayer");
    let path = loose.exe.clone();
    assert_eq!(decide(&loose, true, true), Program::Trash(path.clone()));
    assert_eq!(decide(&loose, true, false), Program::Show(path.clone()));
    assert_eq!(
        decide(&loose, false, true),
        Program::Keep(path, Keep::Permission)
    );
    for p in ["project/target/release/WinPlayer", "build/debug/WinPlayer"] {
        let f = at(p);
        let keep = Program::Keep(f.exe.clone(), Keep::Development);
        assert_eq!(decide(&f, true, true), keep);
    }
    let gone = decide(&at("apps/Other"), true, true);
    assert!(matches!(gone, Program::Keep(_, Keep::Gone)));

    // The Mac app is the folder, but not a copy the system made.
    let inside = "WinPlayer.app/Contents/MacOS/WinPlayer";
    let app = at(&format!("Applications/{inside}"));
    assert_eq!(
        decide(&app, true, true),
        Program::Trash(root.join("Applications/WinPlayer.app"))
    );
    let copy = decide(&at(&format!("AppTranslocation/1/d/{inside}")), true, true);
    assert!(matches!(copy, Program::Keep(_, Keep::Copy)), "{copy:?}");

    // The AppImage, not what is mounted; and only our own.
    let image = root.join("WinPlayer.AppImage");
    let mut f = at("mount/usr/bin/winplayer");
    f.appimage = Some((image.clone(), root.join("mount")));
    assert_eq!(f.target(), image);
    let mut f = loose.clone();
    f.appimage = Some((image, root.join("mount")));
    assert_eq!(f.target(), loose.exe);

    // A newer version was installed over the one that runs.
    let f = at("apps/WinPlayer (deleted)");
    assert_eq!(f.target(), loose.exe);
}

#[test]
fn an_installed_program_goes_as_uninstall_sh_does_it() {
    let tmp = TempDir::new("uninst_installed");
    let home = Path::new(&tmp.0).join("home");
    let share = home.join(".local/share");
    let ours = [
        ".local/bin/winplayer",
        ".local/share/applications/winplayer.desktop",
        ".local/share/icons/hicolor/48x48/apps/winplayer.png",
        ".local/share/icons/hicolor/256x256/apps/winplayer.png",
    ];
    let theirs = [
        ".local/bin/other",
        ".local/share/applications/other.desktop",
        ".local/share/icons/hicolor/48x48/apps/other.png",
        "WinPlayer",
    ];
    put(&home, &ours);
    put(&home, &theirs);
    let facts = |exe: &str| Facts {
        exe: home.join(exe),
        install: Some((home.clone(), share.clone())),
        appimage: None,
    };
    // A second copy elsewhere is not the installed one.
    assert!(matches!(
        decide(&facts("WinPlayer"), true, true),
        Program::Trash(_)
    ));
    let program = decide(&facts(ours[0]), true, true);
    let Program::Installed { files, .. } = &program else {
        panic!("{program:?}");
    };
    let mut want: Vec<PathBuf> = ours.iter().map(|f| home.join(f)).collect();
    want.sort();
    let mut files = files.clone();
    files.sort();
    assert_eq!(files, want);

    let sys = Fake::default();
    let plan = Plan::new(&places(home.join("no data")), program);
    let before = tree(&home);
    // The tick was taken away.
    assert!(perform(&plan, false, &sys).is_clean());
    assert_eq!(tree(&home), before);
    assert!(perform(&plan, true, &sys).is_clean());
    let left: BTreeSet<String> = tree(&home)
        .into_iter()
        .filter(|n| !n.ends_with('/'))
        .collect();
    assert_eq!(left, set(&theirs));
    assert_eq!(*sys.finished.borrow(), [false, true]);
}

/// What an update leaves when it is cut off goes with the program; a copy
/// the user made does not.
#[test]
fn leftovers_of_an_update_go_with_the_program() {
    let tmp = TempDir::new("uninst_update");
    let root = Path::new(&tmp.0);
    let left = [
        "app/WinPlayer.before-update.exe",
        "app/WinPlayer.update.exe",
        "app/WinPlayer.exe.update-part",
    ];
    let theirs = [
        "app/WinPlayer.old.exe",
        "app/WinPlayer 2.0.exe",
        "app/Other.before-update.exe",
    ];
    put(root, &["app/WinPlayer.exe"]);
    put(root, &left);
    put(root, &theirs);
    fs::create_dir(root.join("trash")).unwrap();
    let sys = Fake {
        trash: Some(root.join("trash")),
        ..Fake::default()
    };
    let exe = root.join("app/WinPlayer.exe");
    // The program is in its own data folder: none of them is a stranger.
    let plan = |p| Plan::new(&places(root.join("app")), p);
    let kept = plan(Program::Keep(exe.clone(), Keep::Permission));
    assert!(kept.leftovers.is_empty());
    let plan = plan(Program::Trash(exe));
    let names: Vec<String> = stays(&plan).into_iter().map(|s| s.0).collect();
    assert_eq!(
        names,
        [
            "Other.before-update.exe",
            "WinPlayer 2.0.exe",
            "WinPlayer.old.exe"
        ]
    );
    assert!(perform(&plan, false, &sys).is_clean());
    assert!(left.iter().all(|f| root.join(f).exists()));
    assert!(perform(&plan, true, &sys).is_clean());
    let mut want = set(&theirs);
    want.extend(set(&["app/", "trash/", "trash/WinPlayer.exe"]));
    assert_eq!(tree(root), want);
}

#[test]
fn the_program_goes_to_the_trash_or_is_shown() {
    let tmp = TempDir::new("uninst_trash");
    let root = Path::new(&tmp.0);
    // It is in its own data folder: no stranger there, and the folder goes.
    let exe = root.join("data/WinPlayer.exe");
    put(
        root,
        &["data/WinPlayer.exe", "data/settings.ini", "trash/t"],
    );
    let mut p = places(root.join("data"));
    p.playlists.clear();
    let plan = Plan::new(&p, Program::Trash(exe.clone()));
    assert!(plan.stays.is_empty());
    let stuck = perform(&plan, true, &Fake::default());
    assert_eq!(stuck.by_hand, Some(exe.clone()));
    assert!(stuck.failed.is_empty() && exe.exists());
    let sys = Fake {
        trash: Some(root.join("trash")),
        ..Fake::default()
    };
    assert!(perform(&plan, true, &sys).is_clean());
    assert_eq!(
        tree(root),
        set(&["trash/", "trash/t", "trash/WinPlayer.exe"])
    );

    let plan = Plan::new(&p, Program::Show(exe.clone()));
    assert_eq!(perform(&plan, true, &sys).by_hand, Some(exe));
    assert!(perform(&plan, false, &sys).is_clean());
}

#[cfg(target_os = "linux")]
#[test]
fn the_linux_trash_can_be_restored_from() {
    let tmp = TempDir::new("uninst_xdg");
    let root = Path::new(&tmp.0);
    put(root, &["应用 100%/WinPlayer"]);
    let trash = system::Trash(root.join("share/Trash"));
    let from = root.join("应用 100%/WinPlayer");
    trash.take(&from).unwrap();
    put(root, &["应用 100%/WinPlayer"]);
    trash.take(&from).unwrap();
    assert_eq!(
        tree(&trash.0),
        set(&[
            "files/",
            "files/WinPlayer",
            "files/WinPlayer.2",
            "info/",
            "info/WinPlayer.trashinfo",
            "info/WinPlayer.2.trashinfo",
        ])
    );
    let info = fs::read_to_string(trash.0.join("info/WinPlayer.trashinfo")).unwrap();
    let path = info.lines().find_map(|l| l.strip_prefix("Path=")).unwrap();
    assert!(path.ends_with("/%E5%BA%94%E7%94%A8%20100%25/WinPlayer"));
    assert!(info.starts_with("[Trash Info]\n") && info.contains("\nDeletionDate=20"));
    // Nothing to take: nothing is left behind.
    assert!(trash.take(&from).is_err());
    assert_eq!(tree(&trash.0).len(), 6);
}
