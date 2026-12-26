//! Tests for `paths`, ported from `winplayer/tests/test_paths_settings.cpp`
//! plus cases for both path syntaxes (exercised on every platform through the
//! internal `Style`) and the Rust API.

use super::*;

const W: Style = Style::WINDOWS;
const P: Style = Style::POSIX;

/// A fresh, empty directory for one test, removed when dropped.
struct TempDir(String);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let base = std::env::temp_dir().into_os_string().into_string().unwrap();
        let dir = join(
            &absolute(&base),
            &format!("wp_core_test_{}_{name}", std::process::id()),
        );
        let _ = fs::remove_dir_all(&dir);
        create_dirs(&dir).unwrap();
        TempDir(dir)
    }

    fn path(&self, rel: &str) -> String {
        join(&self.0, rel)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn put(path: &str, data: &[u8]) {
    write_file_atomic(path, data).unwrap();
}

fn slurp(path: &str) -> Vec<u8> {
    read_file(path, DEFAULT_READ_LIMIT).unwrap()
}

/// `rel` with `/` replaced by the native separator.
fn native(rel: &str) -> String {
    rel.replace('/', &SEPARATOR.to_string())
}

// ---------------------------------------------------------------------------
// Lexical helpers
// ---------------------------------------------------------------------------

#[test]
fn path_utf8_roundtrip() {
    let s = "/音乐/林雨/晴天 (Live).mp3";
    assert_eq!(Path::new(s).to_str(), Some(s));
    assert_eq!(Path::new("").to_str(), Some(""));
}

#[test]
fn path_components() {
    assert_eq!(filename("a/b/c.mp3"), "c.mp3");
    assert_eq!(stem("a/b/c.mp3"), "c");
    assert_eq!(extension_lower("a/b/c.MP3"), ".mp3");
    assert_eq!(extension_lower("a/b.tar.GZ"), ".gz");
    assert_eq!(extension_lower("noext"), "");
    assert_eq!(extension_lower(".hidden"), "");
    assert_eq!(stem(".hidden"), ".hidden");
    assert_eq!(parent("a/b/c.mp3"), "a/b");
    assert_eq!(parent("c.mp3"), "");
    assert_eq!(filename("/音乐/晴天.FLAC"), "晴天.FLAC");
    assert_eq!(extension_lower("/音乐/晴天.FLAC"), ".flac");
    assert_eq!(stem("/音乐/林雨 - 晴天.mp3"), "林雨 - 晴天");
}

#[test]
fn path_components_accept_both_separators() {
    for style in [W, P] {
        assert_eq!(filename_in("C:\\Music\\夜曲.flac", style), "夜曲.flac");
        assert_eq!(filename_in("a\\b/c.mp3", style), "c.mp3");
        assert_eq!(parent_in("a\\b/c.mp3", style), "a\\b");
        assert_eq!(parent_in("a//b", style), "a");
        assert_eq!(parent_in("/c.mp3", style), "/");
        assert_eq!(parent_in("/", style), "/");
        assert_eq!(filename_in("a/b/", style), "");
        assert_eq!(parent_in("a/b/", style), "a/b");
        assert_eq!(stem_in("x/..", style), "..");
        assert_eq!(stem_in("x/a.b.c", style), "a.b");
        assert_eq!(stem_in("", style), "");
        assert_eq!(parent_in("", style), "");
        assert_eq!(filename_in("", style), "");
        // Repeated root separators collapse in the parent.
        assert_eq!(parent_in("///b", style), "/");
        assert_eq!(parent_in("///", style), "/");
    }
    assert_eq!(parent_in("C:\\\\x.mp3", W), "C:\\");
}

#[test]
fn extension_lower_matches_stem() {
    for (path, stem_want, ext_want) in [
        ("a/b/c.MP3", "c", ".mp3"),
        ("a.", "a", "."),
        (".hidden", ".hidden", ""),
        ("x/..", "..", ""),
        ("..", "..", ""),
        ("a/b.c/", "", ""),
        ("歌.Flac", "歌", ".flac"),
    ] {
        assert_eq!(stem(path), stem_want, "{path}");
        assert_eq!(extension_lower(path), ext_want, "{path}");
    }
}

#[test]
fn path_components_windows_roots() {
    assert_eq!(parent_in("C:\\x.mp3", W), "C:\\");
    assert_eq!(parent_in("C:\\", W), "C:\\");
    assert_eq!(parent_in("C:x.mp3", W), "C:");
    assert_eq!(filename_in("C:x.mp3", W), "x.mp3");
    assert_eq!(filename_in("C:", W), "");
    assert_eq!(
        parent_in("\\\\srv\\share\\a\\b.mp3", W),
        "\\\\srv\\share\\a"
    );
    assert_eq!(parent_in("\\\\srv\\share\\b.mp3", W), "\\\\srv\\share\\");
    assert_eq!(filename_in("\\\\srv\\share", W), "");
    assert_eq!(parent_in("\\\\?\\C:\\m\\a.mp3", W), "\\\\?\\C:\\m");
    assert_eq!(parent_in("\\\\?\\C:\\a.mp3", W), "\\\\?\\C:\\");
    assert_eq!(
        parent_in("\\\\?\\UNC\\srv\\share\\a.mp3", W),
        "\\\\?\\UNC\\srv\\share\\"
    );
    // POSIX has no drive letters.
    assert_eq!(parent_in("C:x.mp3", P), "");
    assert_eq!(filename_in("C:", P), "C:");
}

#[test]
fn path_join() {
    assert_eq!(join("a", "b.mp3"), native("a/b.mp3"));
    assert_eq!(join("a/", "b.mp3"), "a/b.mp3");
    assert_eq!(join("a\\", "b.mp3"), "a\\b.mp3");
    assert_eq!(join("", "b.mp3"), "b.mp3");
    assert_eq!(join("a", ""), "a");
    assert_eq!(
        join("/m/音乐", "晴天.mp3"),
        format!("/m/音乐{SEPARATOR}晴天.mp3")
    );
    assert_eq!(join("a", "/abs/x"), "/abs/x");
}

#[test]
fn path_join_styles() {
    assert_eq!(join_in("a", "b", P), "a/b");
    assert_eq!(join_in("a", "b", W), "a\\b");
    assert_eq!(join_in("C:", "b", W), "C:b");
    assert_eq!(join_in("C:\\", "b", W), "C:\\b");
    assert_eq!(join_in("C:\\m", "D:\\x", W), "D:\\x");
    assert_eq!(join_in("C:\\m", "\\x", W), "\\x");
    assert_eq!(join_in("C:\\m", "x/y", W), "C:\\m\\x/y");
    assert_eq!(join_in("/m", "C:x", P), "/m/C:x");
}

#[test]
fn path_absolute_normalises() {
    let cwd = current_dir_utf8().unwrap();
    let cwd = normalize(&cwd);
    assert_eq!(absolute(""), "");
    assert_eq!(absolute("x/../y.mp3"), join(&cwd, "y.mp3"));
    assert_eq!(absolute("."), cwd);
    assert_eq!(absolute("a/b/"), join(&join(&cwd, "a"), "b"));
    // Absolute already: only normalised.
    let root = &cwd[..split_root(&cwd, Style::NATIVE).1];
    assert_eq!(
        absolute(&format!("{root}a/./b/../c/")),
        format!("{root}a{SEPARATOR}c")
    );
    assert_eq!(absolute(root), root);
}

#[test]
fn path_absolute_posix() {
    let cwd = Some("/home/u");
    assert_eq!(absolute_in("/a/./b/../c/", cwd, P), "/a/c");
    assert_eq!(absolute_in("/a//b", cwd, P), "/a/b");
    assert_eq!(absolute_in("/", cwd, P), "/");
    assert_eq!(absolute_in("//", cwd, P), "/");
    assert_eq!(absolute_in("/..", cwd, P), "/");
    assert_eq!(absolute_in("/a/../../b", cwd, P), "/b");
    assert_eq!(absolute_in("", cwd, P), "");
    assert_eq!(absolute_in("x/../y.mp3", cwd, P), "/home/u/y.mp3");
    assert_eq!(absolute_in(".", cwd, P), "/home/u");
    assert_eq!(absolute_in("../../../x", cwd, P), "/x");
    assert_eq!(absolute_in("a\\b", cwd, P), "/home/u/a/b");
    // Without a current directory the path is only normalised.
    assert_eq!(absolute_in("x/../../y", None, P), "../y");
    assert_eq!(absolute_in("a/..", None, P), ".");
}

#[test]
fn path_absolute_windows() {
    let cwd = Some("D:\\Music\\Pop");
    assert_eq!(absolute_in("C:\\a\\.\\b\\..\\c\\", cwd, W), "C:\\a\\c");
    assert_eq!(absolute_in("c:/a//b", cwd, W), "c:\\a\\b");
    assert_eq!(absolute_in("C:\\", cwd, W), "C:\\");
    assert_eq!(absolute_in("C:/..", cwd, W), "C:\\");
    assert_eq!(absolute_in("x\\..\\y.mp3", cwd, W), "D:\\Music\\Pop\\y.mp3");
    assert_eq!(absolute_in("\\x.mp3", cwd, W), "D:\\x.mp3");
    assert_eq!(absolute_in("/x.mp3", cwd, W), "D:\\x.mp3");
    assert_eq!(absolute_in("d:x.mp3", cwd, W), "D:\\Music\\Pop\\x.mp3");
    assert_eq!(absolute_in("C:x.mp3", cwd, W), "C:\\x.mp3");
    assert_eq!(
        absolute_in("\\\\srv\\share\\a\\..\\b", cwd, W),
        "\\\\srv\\share\\b"
    );
    assert_eq!(absolute_in("//srv/share/../b", cwd, W), "\\\\srv\\share\\b");
    assert_eq!(absolute_in("\\\\srv\\share", cwd, W), "\\\\srv\\share\\");
    assert_eq!(absolute_in("\\\\?\\C:\\a\\..\\b", cwd, W), "\\\\?\\C:\\b");
    assert_eq!(
        absolute_in("\\\\?\\UNC\\srv\\share\\x", cwd, W),
        "\\\\?\\UNC\\srv\\share\\x"
    );
    assert_eq!(
        absolute_in("x", Some("\\\\srv\\share\\m"), W),
        "\\\\srv\\share\\m\\x"
    );
    assert_eq!(
        absolute_in("\\x", Some("\\\\srv\\share\\m"), W),
        "\\\\srv\\share\\x"
    );
    assert_eq!(
        absolute_in("音乐\\晴天.mp3", cwd, W),
        "D:\\Music\\Pop\\音乐\\晴天.mp3"
    );
}

#[test]
fn path_relative_to() {
    let cwd = Some("/home/u");
    let rel = |p, b| relative_to_in(p, b, cwd, P);
    assert_eq!(rel("/m/a/b.mp3", "/m").as_deref(), Some("a/b.mp3"));
    assert_eq!(rel("/m/a/b.mp3", "/m/").as_deref(), Some("a/b.mp3"));
    assert_eq!(rel("/m/a/../b.mp3", "/m/./").as_deref(), Some("b.mp3"));
    assert_eq!(
        rel("/m/音乐/晴天.mp3", "/m").as_deref(),
        Some("音乐/晴天.mp3")
    );
    assert_eq!(rel("/mm/b.mp3", "/m"), None); // prefix of a name is not "inside"
    assert_eq!(rel("/x/y.mp3", "/m"), None);
    assert_eq!(rel("/m", "/m"), None);
    assert_eq!(rel("/m/../x.mp3", "/m"), None);
    assert_eq!(rel("/m/A.mp3", "/M"), None); // case-sensitive outside Windows
    assert_eq!(rel("/x.mp3", "/").as_deref(), Some("x.mp3"));
    assert_eq!(rel("", "/m"), None);
    assert_eq!(rel("/m/x", ""), None);
    assert_eq!(rel("a/b.mp3", "/home/u").as_deref(), Some("a/b.mp3"));
}

#[test]
fn path_relative_to_windows() {
    let cwd = Some("C:\\Users\\u");
    let rel = |p, b| relative_to_in(p, b, cwd, W);
    assert_eq!(rel("C:\\m\\a\\b.mp3", "C:\\m").as_deref(), Some("a\\b.mp3"));
    assert_eq!(rel("c:/M/a/b.mp3", "C:\\m\\").as_deref(), Some("a\\b.mp3"));
    assert_eq!(rel("C:\\Ärger\\x", "c:\\ärger").as_deref(), Some("x"));
    assert_eq!(rel("D:\\m\\a.mp3", "C:\\m"), None); // another drive
    assert_eq!(rel("C:\\mm\\a.mp3", "C:\\m"), None);
    assert_eq!(
        rel("\\\\srv\\share\\a\\b", "\\\\SRV\\Share").as_deref(),
        Some("a\\b")
    );
    assert_eq!(rel("\\\\srv\\other\\a", "\\\\srv\\share"), None);
}

#[test]
fn path_relative_to_native() {
    let cwd = normalize(&current_dir_utf8().unwrap());
    let inside = join(&join(&cwd, "音乐"), "晴天.mp3");
    assert_eq!(relative_to(&inside, &cwd), Some(native("音乐/晴天.mp3")));
    assert_eq!(
        relative_to("音乐/晴天.mp3", "."),
        Some(native("音乐/晴天.mp3"))
    );
    assert_eq!(relative_to(&cwd, &cwd), None);
}

#[test]
fn path_same_path() {
    let cwd = Some("/home/u");
    let same = |a, b| same_path_in(a, b, cwd, P);
    assert!(same("/a/b", "/a/./b/"));
    assert!(same("/a/x/../b", "/a/b"));
    assert!(!same("/a/b", "/a/B"));
    assert!(!same("/a/b", "/a/c"));
    assert!(same("", ""));
    assert!(!same("", "/a"));
    assert!(same("x", "/home/u/x"));

    let cwd = Some("C:\\m");
    let same = |a, b| same_path_in(a, b, cwd, W);
    assert!(same("C:\\a\\b", "c:/A/./B/"));
    assert!(same("C:\\Ärger", "c:\\äRGER"));
    assert!(same("x.mp3", "C:\\M\\X.MP3"));
    assert!(!same("C:\\a", "D:\\a"));

    // Native.
    assert!(same_path("", ""));
    assert!(!same_path("", "a"));
    assert!(same_path("a/b", "a/./b/"));
    assert!(same_path("x", &absolute("x")));
}

#[test]
fn case_insensitive_names() {
    assert!(names_equal("ABC", "abc", W));
    assert!(names_equal("ÄÖÜ ΣΑ ДА", "äöü σα да", W));
    assert!(names_equal("晴天", "晴天", W));
    assert!(!names_equal("ß", "SS", W)); // not a simple mapping
    assert!(!names_equal("a", "ab", W));
    assert!(!names_equal("ABC", "abc", P));
}

// ---------------------------------------------------------------------------
// Locations
// ---------------------------------------------------------------------------

fn fake_env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
    move |name| {
        vars.iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| OsString::from(*v))
    }
}

#[test]
fn app_data_dir_candidates() {
    let no_exe = || None;
    let exe = || Some("C:\\Apps\\WinPlayer".to_owned());
    let env = fake_env(&[
        ("WP_DATA_DIR", "/d/数据"),
        ("APPDATA", "C:\\R"),
        ("HOME", "/h"),
    ]);
    assert_eq!(
        data_dir_candidate(&env, P, false, no_exe).as_deref(),
        Some("/d/数据")
    );
    assert_eq!(
        data_dir_candidate(&env, W, false, no_exe).as_deref(),
        Some("/d/数据")
    );

    let env = fake_env(&[
        ("WP_DATA_DIR", ""),
        ("APPDATA", "C:\\Users\\u\\AppData\\Roaming"),
    ]);
    assert_eq!(
        data_dir_candidate(&env, W, false, no_exe).as_deref(),
        Some("C:\\Users\\u\\AppData\\Roaming\\WinPlayer")
    );
    let env = fake_env(&[]);
    assert_eq!(
        data_dir_candidate(&env, W, false, exe).as_deref(),
        Some("C:\\Apps\\WinPlayer\\WinPlayerData")
    );
    assert_eq!(data_dir_candidate(&env, W, false, no_exe), None);

    let env = fake_env(&[("XDG_CONFIG_HOME", "/x/cfg"), ("HOME", "/h")]);
    assert_eq!(
        data_dir_candidate(&env, P, false, no_exe).as_deref(),
        Some("/x/cfg/winplayer")
    );
    // A relative XDG_CONFIG_HOME is ignored, as the spec says.
    let env = fake_env(&[("XDG_CONFIG_HOME", "cfg"), ("HOME", "/h")]);
    assert_eq!(
        data_dir_candidate(&env, P, false, no_exe).as_deref(),
        Some("/h/.config/winplayer")
    );
    let env = fake_env(&[]);
    assert!(data_dir_candidate(&env, P, false, no_exe)
        .unwrap()
        .ends_with("winplayer"));
}

#[test]
fn app_data_dir_on_macos() {
    let no_exe = || None;
    let mac = |vars: &[(&str, &str)]| data_dir_candidate(fake_env(vars), P, true, no_exe);
    assert_eq!(
        mac(&[("HOME", "/Users/u")]).as_deref(),
        Some("/Users/u/Library/Application Support/WinPlayer")
    );
    assert_eq!(
        mac(&[("HOME", "/Users/名字/")]).as_deref(),
        Some("/Users/名字/Library/Application Support/WinPlayer")
    );
    // XDG_CONFIG_HOME and APPDATA are not Mac things.
    assert_eq!(
        mac(&[
            ("XDG_CONFIG_HOME", "/x/cfg"),
            ("APPDATA", "C:\\R"),
            ("HOME", "/Users/u")
        ])
        .as_deref(),
        Some("/Users/u/Library/Application Support/WinPlayer")
    );
    // WP_DATA_DIR still overrides everything; an empty one does not.
    assert_eq!(
        mac(&[("WP_DATA_DIR", "/d/数据"), ("HOME", "/Users/u")]).as_deref(),
        Some("/d/数据")
    );
    assert_eq!(
        mac(&[("WP_DATA_DIR", ""), ("HOME", "/Users/u")]).as_deref(),
        Some("/Users/u/Library/Application Support/WinPlayer")
    );
    // No home (a bare launchd job): the temporary directory, never
    // `.config` and never the XDG directory.
    for vars in [&[][..], &[("HOME", "")], &[("XDG_CONFIG_HOME", "/x/cfg")]] {
        let d = mac(vars).unwrap();
        assert!(d.ends_with("winplayer"), "{d}");
        assert!(!d.contains(".config") && !d.starts_with("/x/cfg"), "{d}");
    }
    // Linux is unchanged by the same variables.
    assert_eq!(
        data_dir_candidate(fake_env(&[("HOME", "/Users/u")]), P, false, no_exe).as_deref(),
        Some("/Users/u/.config/winplayer")
    );
}

#[cfg(unix)]
#[test]
fn app_data_dir_ignores_non_unicode_variables() {
    use std::os::unix::ffi::OsStringExt;
    let env = |name: &str| match name {
        "WP_DATA_DIR" => Some(OsString::from_vec(b"/bad\xFF".to_vec())),
        "HOME" => Some(OsString::from("/h")),
        _ => None,
    };
    assert_eq!(
        data_dir_candidate(env, P, false, || None).as_deref(),
        Some("/h/.config/winplayer")
    );
}

#[test]
fn app_data_dir_overrides() {
    // The only test that touches WP_DATA_DIR.
    let tmp = TempDir::new("appdata");
    let d = tmp.path(&native("数据/dir"));
    let old = std::env::var_os("WP_DATA_DIR");
    std::env::set_var("WP_DATA_DIR", &d);
    let got = app_data_dir();
    std::env::set_var("WP_DATA_DIR", format!("{d}{SEPARATOR}"));
    let got_trailing = app_data_dir();
    match old {
        Some(v) => std::env::set_var("WP_DATA_DIR", v),
        None => std::env::remove_var("WP_DATA_DIR"),
    }
    assert_eq!(got.unwrap(), d);
    assert!(is_dir(&d));
    assert_eq!(got_trailing.unwrap(), d);
}

#[test]
fn exe_dir_is_a_directory() {
    let d = exe_dir().unwrap();
    assert!(!d.is_empty());
    assert!(is_dir(&d));
}

// ---------------------------------------------------------------------------
// File system
// ---------------------------------------------------------------------------

#[test]
fn fs_queries_with_cjk_names() {
    let tmp = TempDir::new("query");
    let sub = tmp.path(&native("音乐/林雨"));
    create_dirs(&sub).unwrap();
    create_dirs(&sub).unwrap(); // already exists
    let files = [
        join(&sub, "晴天.mp3"),
        join(&sub, "サクラ.flac"),
        join(&sub, "사랑.ogg"),
        join(&sub, "Ærøskøbing \u{1F600}.wav"),
    ];
    for f in &files {
        put(f, b"x");
        assert!(exists(f));
        assert!(is_file(f));
        assert!(!is_dir(f));
        // The name really is the Unicode name on disk.
        assert!(Path::new(f).exists());
        assert_eq!(
            filename(f),
            Path::new(f).file_name().unwrap().to_str().unwrap()
        );
    }
    assert!(is_dir(&sub));
    assert!(!is_file(&sub));
    assert!(exists(&sub));
    let missing = join(&sub, "不存在.mp3");
    assert!(!exists(&missing));
    assert!(!is_file(&missing));
    assert!(!is_dir(&missing));
    assert!(!exists(""));
    assert!(!is_file(""));
    assert!(!is_dir(""));
    // create_dirs: a trailing separator is fine; a file in the way fails.
    create_dirs(&format!("{}/", tmp.path("x/y/z"))).unwrap();
    assert!(is_dir(&tmp.path("x/y/z")));
    assert!(create_dirs(&join(&files[0], "sub")).is_err());
    assert!(create_dirs(&files[0]).is_err());
    assert!(create_dirs("").is_err());
}

#[test]
fn read_write_atomic() {
    let tmp = TempDir::new("rw");
    let f = tmp.path("数据.bin");
    let data = b"a\0b\r\n\xFF\xE5\x91\xA8";
    put(&f, data);
    assert_eq!(slurp(&f), data);
    assert!(!exists(&format!("{f}.tmp")));
    // Overwrite with shorter content, with a stale .tmp lying around.
    put(&format!("{f}.tmp"), b"stale junk that is longer");
    put(&f, b"new");
    assert_eq!(slurp(&f), b"new");
    assert!(!exists(&format!("{f}.tmp")));
    put(&f, b"");
    assert_eq!(slurp(&f), b"");
    // A larger file read in one go.
    let big: Vec<u8> = (0..300_000u32).map(|i| (i * 7) as u8).collect();
    put(&f, &big);
    assert_eq!(slurp(&f), big);
    // Size limit.
    assert!(read_file(&f, 1000).is_err());
    assert_eq!(read_file(&f, big.len() as u64).unwrap().len(), big.len());
    assert!(read_file(&f, big.len() as u64 - 1).is_err());
    // Failures.
    let missing = read_file(&tmp.path("missing"), DEFAULT_READ_LIMIT).unwrap_err();
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    assert!(read_file(&tmp.0, DEFAULT_READ_LIMIT).is_err()); // a directory
    assert!(read_file("", DEFAULT_READ_LIMIT).is_err());
    let nodir = tmp.path(&native("no/such/dir/f.txt"));
    assert!(write_file_atomic(&nodir, b"x").is_err());
    assert!(!exists(&format!("{nodir}.tmp")));
    assert!(write_file_atomic("", b"x").is_err());
    // Writing over a directory fails and leaves no temp file behind.
    let adir = tmp.path("adir");
    create_dirs(&adir).unwrap();
    assert!(write_file_atomic(&adir, b"x").is_err());
    assert!(!exists(&format!("{adir}.tmp")));
    assert!(is_dir(&adir));
}

#[test]
fn write_file_atomic_relative_path() {
    // A bare file name (no directory part) works too: written next to the
    // test's temp directory via an absolute path, then via a relative one
    // built from the current directory.
    let tmp = TempDir::new("rw_rel");
    let cwd = normalize(&current_dir_utf8().unwrap());
    if let Some(rel) = relative_to(&tmp.path("r.txt"), &cwd) {
        put(&rel, b"rel");
        assert_eq!(slurp(&tmp.path("r.txt")), b"rel");
    }
}

#[test]
fn file_stat_values() {
    let tmp = TempDir::new("stat");
    let f = tmp.path("歌.mp3");
    put(&f, b"12345");
    let st = file_stat(&f).unwrap();
    assert_eq!(st.size, 5);
    let modified = fs::metadata(&f).unwrap().modified().unwrap();
    let secs = modified.duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
    assert_eq!(st.mtime, secs);
    assert!(st.mtime > 1_500_000_000); // after 2017
    assert_eq!(file_stat(&tmp.0), None);
    assert_eq!(file_stat(&tmp.path("missing")), None);
    assert_eq!(file_stat(""), None);
}

#[test]
fn list_files_order_and_filters() {
    let tmp = TempDir::new("list");
    let root = tmp.0.clone();
    for n in [
        "track10.mp3",
        "Track2.mp3",
        "track1.mp3",
        "b.txt",
        "林雨 - 晴天.mp3",
        "a.MP3",
    ] {
        put(&join(&root, n), b"x");
    }
    for d in ["sub10", "sub2", "sub1/deep", "empty"] {
        create_dirs(&tmp.path(&native(d))).unwrap();
    }
    for f in ["sub10/y.mp3", "sub2/x.mp3", "sub1/w.mp3", "sub1/deep/z.mp3"] {
        put(&tmp.path(&native(f)), b"x");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&root, join(&root, "loop")).unwrap();
        symlink(join(&root, "track1.mp3"), join(&root, "link.mp3")).unwrap();
        symlink(join(&root, "nowhere.mp3"), join(&root, "dangling.mp3")).unwrap();
    }

    let mut seen = Vec::new();
    let mut mp3 = |p: &str| {
        seen.push(p.to_owned());
        extension_lower(p) == ".mp3"
    };
    let got = list_files(&format!("{root}{SEPARATOR}"), true, &mut mp3);
    let mut names = vec!["a.MP3", "林雨 - 晴天.mp3"]; // (lin)
    if cfg!(unix) {
        names.push("link.mp3");
    }
    names.extend([
        "track1.mp3",
        "Track2.mp3",
        "track10.mp3",
        "sub1/w.mp3",
        "sub1/deep/z.mp3",
        "sub2/x.mp3",
        "sub10/y.mp3",
    ]);
    let want: Vec<String> = names.iter().map(|n| tmp.path(&native(n))).collect();
    assert_eq!(got, want);
    // keep() sees every regular file (absolute), including the filtered .txt.
    assert!(seen.contains(&tmp.path("b.txt")));
    assert_eq!(seen.len(), want.len() + 1);

    let is_mp3 = |p: &str| extension_lower(p) == ".mp3";
    let flat = list_files(&root, false, is_mp3);
    let top = if cfg!(unix) { 6 } else { 5 };
    assert_eq!(flat, want[..top]);

    let all = list_files(&root, true, |_| true);
    assert_eq!(all.len(), want.len() + 1);

    assert!(list_files(&tmp.path("missing"), true, is_mp3).is_empty());
    assert!(list_files(&tmp.path("track1.mp3"), true, is_mp3).is_empty());
    assert!(list_files("", true, is_mp3).is_empty());
}

#[test]
fn list_files_ties_break_by_bytes() {
    let tmp = TempDir::new("list_ties");
    for n in ["x01.mp3", "x1.mp3", "第１０首.mp3", "第9首.mp3"] {
        put(&tmp.path(n), b"x");
    }
    let got: Vec<String> = list_files(&tmp.0, false, |_| true)
        .iter()
        .map(|p| filename(p).to_owned())
        .collect();
    assert_eq!(got, ["第9首.mp3", "第１０首.mp3", "x01.mp3", "x1.mp3"]);
}

#[cfg(unix)]
#[test]
fn list_files_skips_non_unicode_names() {
    use std::os::unix::ffi::OsStrExt;
    let tmp = TempDir::new("list_bad_name");
    put(&tmp.path("ok.mp3"), b"x");
    let bad = Path::new(&tmp.0).join(std::ffi::OsStr::from_bytes(b"bad\xFF.mp3"));
    let wrote = fs::write(bad, b"x");
    // (A Mac's disk refuses such a name.)
    assert!(wrote.is_ok() || cfg!(target_os = "macos"));
    assert_eq!(list_files(&tmp.0, true, |_| true), [tmp.path("ok.mp3")]);
}

#[cfg(unix)]
#[test]
fn list_files_skips_unreadable_dirs() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new("perm");
    put(&tmp.path("a.mp3"), b"x");
    let locked = tmp.path("locked");
    create_dirs(&locked).unwrap();
    put(&join(&locked, "b.mp3"), b"x");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    // Root ignores permissions: then the locked directory is readable.
    let readable = fs::read_dir(&locked).is_ok();
    let got = list_files(&tmp.0, true, |_| true);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(got.len(), if readable { 2 } else { 1 });
}

/// Windows: links to directories (symbolic links and junction-like reparse
/// points) are not followed; links to files are listed. Creating a symbolic
/// link needs a privilege (or developer mode) on Windows, so the test checks
/// only what it could set up.
#[cfg(windows)]
#[test]
fn list_files_does_not_follow_directory_links_windows() {
    use std::os::windows::fs::{symlink_dir, symlink_file};
    let tmp = TempDir::new("list_links_win");
    let root = tmp.0.clone();
    put(&tmp.path("a.mp3"), b"x");
    create_dirs(&tmp.path("sub")).unwrap();
    put(&tmp.path("sub\\b.mp3"), b"x");
    // Wine reports success for both calls but the links are not visible
    // afterwards, so check that each one really works.
    let dir_link =
        symlink_dir(&root, tmp.path("loop")).is_ok() && is_file(&tmp.path("loop\\a.mp3"));
    let file_link =
        symlink_file(tmp.path("a.mp3"), tmp.path("c.mp3")).is_ok() && is_file(&tmp.path("c.mp3"));
    let got = list_files(&root, true, |_| true);
    let mut want = vec![tmp.path("a.mp3")];
    if file_link {
        want.push(tmp.path("c.mp3"));
    }
    want.push(tmp.path("sub\\b.mp3"));
    assert_eq!(
        got, want,
        "dir link created: {dir_link}, file link: {file_link}"
    );
}

// ---------------------------------------------------------------------------
// Deterministic fuzzing of the lexical helpers (both syntaxes)
// ---------------------------------------------------------------------------

/// Pieces random paths are made of: separators, roots, dots, drive letters,
/// CJK, combining marks, surrogate-pair characters, case pairs.
const PATH_PIECES: &[&str] = &[
    "a", "B", "x.mp3", "歌.Flac", "/", "\\", "//", "\\\\", ".", "..", "...", ":", "C:", "c:", "C|",
    "\\\\?\\", "\\\\.\\", "UNC", "srv", "share", "?", " ", "e\u{301}", "😀", "𠀀", "ß", "İ", "ı",
    "\u{212A}", "Σ", "ς", "Ａ", "\u{3000}", ".hidden", "a.", "\0", "\u{FFFD}",
];

fn random_path(seed: &mut u64) -> String {
    let mut next = || {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed
    };
    let n = (next() % 7) as usize;
    (0..n)
        .map(|_| PATH_PIECES[(next() % PATH_PIECES.len() as u64) as usize])
        .collect()
}

#[test]
fn lexical_helpers_fuzz_invariants() {
    let mut seed = 0x2545_F491_4F6C_DD1D_u64;
    for (style, cwd) in [
        (W, "C:\\Work\\dir"),
        (W, "\\\\srv\\share\\w"),
        (P, "/work/dir"),
    ] {
        for _ in 0..20_000 {
            let (a, b) = (random_path(&mut seed), random_path(&mut seed));
            let name = filename_in(&a, style);
            let (st, ext) = (stem_in(&a, style), extension_lower_in(&a, style));
            if name != ".." {
                assert_eq!(st.len() + ext.len(), name.len(), "stem + ext of {a:?}");
                assert!(name.starts_with(st), "stem of {a:?}");
            }
            let _ = parent_in(&a, style);
            let _ = join_in(&a, &b, style);
            let n = normalize_in(&a, style);
            assert_eq!(normalize_in(&n, style), n, "normalize of {a:?} -> {n:?}");
            let abs = absolute_in(&a, Some(cwd), style);
            assert_eq!(
                absolute_in(&abs, Some(cwd), style),
                abs,
                "absolute of {a:?}"
            );
            if !a.is_empty() {
                assert!(same_path_in(&a, &a, Some(cwd), style), "{a:?}");
            }
            assert_eq!(
                same_path_in(&a, &b, Some(cwd), style),
                same_path_in(&b, &a, Some(cwd), style),
                "{a:?} {b:?}"
            );
            if let Some(rel) = relative_to_in(&a, &b, Some(cwd), style) {
                // Plain concatenation: `rel` is relative even when its first
                // component looks like a drive ("C:x" inside the folder).
                let mut base = absolute_in(&b, Some(cwd), style);
                if !base.ends_with(is_sep) {
                    base.push(style.sep());
                }
                let back = absolute_in(&(base + &rel), Some(cwd), style);
                assert!(
                    same_path_in(&back, &a, Some(cwd), style),
                    "relative_to({a:?}, {b:?}) = {rel:?} -> {back:?}"
                );
            }
        }
    }
}

#[test]
fn long_paths_work() {
    // Deeper than MAX_PATH (260 UTF-16 units) on Windows: std adds the `\\?\`
    // prefix itself, so every helper keeps working.
    let tmp = TempDir::new("long");
    let mut dir = tmp.path("");
    for i in 0..8 {
        dir = join(
            &dir,
            &format!("{i}-长长的文件夹名称-a-rather-long-folder-name-{i}"),
        );
    }
    assert!(dir.encode_utf16().count() > 300, "{}", dir.len());
    create_dirs(&dir).unwrap();
    assert!(is_dir(&dir));
    let file = join(&dir, "夜曲 (Live).mp3");
    put(&file, b"abc");
    assert!(exists(&file) && is_file(&file));
    assert_eq!(slurp(&file), b"abc");
    assert_eq!(file_stat(&file).map(|s| s.size), Some(3));
    put(&file, b"abcd"); // atomic replace of an existing long path
    assert_eq!(slurp(&file), b"abcd");
    assert_eq!(
        list_files(&tmp.0, true, |_| true),
        std::slice::from_ref(&file)
    );
    let rel = relative_to(&file, &tmp.0).unwrap();
    assert_eq!(join(&tmp.0, &rel), file);
    assert!(same_path(
        &file,
        &format!("{dir}{SEPARATOR}.{SEPARATOR}夜曲 (Live).mp3")
    ));
}

#[test]
fn a_sealed_folder_takes_no_more_writes() {
    let base = std::env::temp_dir().into_os_string().into_string().unwrap();
    let root = join(&absolute(&base), &format!("wp_seal_{}", std::process::id()));
    let dir = join(&root, "数据");
    create_dirs(&dir).unwrap();
    let file = join(&dir, "settings.ini");
    write_file_atomic(&file, b"a").unwrap();
    seal(&dir);
    assert!(write_file_atomic(&file, b"b").is_err());
    assert_eq!(read_file(&file, 10).unwrap(), b"a");
    fs::remove_file(&file).unwrap();
    fs::remove_dir(&dir).unwrap();
    assert!(create_dirs(&dir).is_err() && create_dirs(&join(&dir, "covers")).is_err());
    assert!(write_file_atomic(&file, b"b").is_err() && !exists(&dir));
    // A neighbour with a longer name is another folder.
    create_dirs(&join(&root, "数据2")).unwrap();
    write_file_atomic(&join(&root, "数据2.ini"), b"b").unwrap();
    fs::remove_dir_all(&root).unwrap();
}
