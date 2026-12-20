//! Tests for `settings`, ported from `winplayer/tests/test_paths_settings.cpp`
//! plus format-compatibility cases for files written by the C++ app.

use super::*;
use crate::paths::{join, read_file, write_file_atomic, DEFAULT_READ_LIMIT};

/// A fresh, empty directory for one test, removed when dropped.
struct TempDir(String);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let base = std::env::temp_dir().into_os_string().into_string().unwrap();
        let dir = join(
            &paths::absolute(&base),
            &format!("wp_core_settings_{}_{name}", std::process::id()),
        );
        let _ = std::fs::remove_dir_all(&dir);
        paths::create_dirs(&dir).unwrap();
        TempDir(dir)
    }

    fn path(&self, rel: &str) -> String {
        join(&self.0, rel)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn slurp(path: &str) -> String {
    String::from_utf8(read_file(path, DEFAULT_READ_LIMIT).unwrap()).unwrap()
}

fn loaded(file: &str) -> Settings {
    let mut s = Settings::new();
    s.load(file).unwrap();
    s
}

#[test]
fn settings_missing_file() {
    let tmp = TempDir::new("missing");
    let f = tmp.path("settings.ini");
    let mut s = Settings::new();
    s.load(&f).unwrap();
    assert_eq!(s.file(), f);
    assert!(!s.is_dirty());
    assert!(!s.has("a"));
    assert_eq!(s.get_or("a", "def"), "def");
    assert_eq!(s.get("a"), None);
    s.save().unwrap(); // not dirty: nothing written
    assert!(!paths::exists(&f));
    s.set("a", "1");
    assert!(s.is_dirty());
    s.save().unwrap();
    assert!(!s.is_dirty());
    assert!(paths::exists(&f));
    assert!(!paths::exists(&format!("{f}.tmp")));
    // A missing directory on the way is "missing" too.
    let (s, result) = Settings::open(&tmp.path("no/such/settings.ini"));
    assert!(result.is_ok());
    assert!(s.is_empty());
}

#[test]
fn settings_typed_values() {
    let mut s = Settings::new();
    s.set_int("i.pos", 42);
    s.set_int("i.neg", -7);
    s.set_int("i.min", i32::MIN);
    s.set_int("i.max", i32::MAX);
    s.set_bool("b.t", true);
    s.set_bool("b.f", false);
    assert_eq!(s.get("i.pos"), Some("42"));
    assert_eq!(s.get_int("i.pos", 0), 42);
    assert_eq!(s.get_int("i.neg", 0), -7);
    assert_eq!(s.get_int("i.min", 0), i32::MIN);
    assert_eq!(s.get_int("i.max", 0), i32::MAX);
    assert_eq!(s.get_int("missing", 5), 5);
    assert_eq!(s.get("b.t"), Some("1"));
    assert_eq!(s.get("b.f"), Some("0"));
    assert!(s.get_bool("b.t", false));
    assert!(!s.get_bool("b.f", true));
    assert!(s.get_bool("missing", true));

    for v in ["1", "true", "TRUE", "yes", "Yes", "on", " 1 "] {
        s.set("x", v);
        assert!(s.get_bool("x", false), "{v:?}");
    }
    for v in ["0", "false", "False", "no", "NO", "off"] {
        s.set("x", v);
        assert!(!s.get_bool("x", true), "{v:?}");
    }
    s.set("x", "maybe");
    assert!(s.get_bool("x", true));
    assert!(!s.get_bool("x", false));

    let ints = [
        (" 12 ", 12),
        ("+5", 5),
        ("-0", 0),
        ("abc", 99),
        ("12.5", 99),
        ("99999999999", 99),
        ("", 99),
        ("7x", 99),
        ("--1", 99),
        ("++1", 99),
        ("+-1", -1), // as C++: one '+' removed, then from_chars("-1")
        ("2147483648", 99),
        ("-2147483648", i32::MIN),
        ("99999999999999999999999", 99),
        ("\t3\t", 3),
        ("3\n", 99),
    ];
    for (text, want) in ints {
        s.set("x", text);
        assert_eq!(s.get_int("x", 99), want, "{text:?}");
    }
    let doubles = [
        ("1.5", 1.5),
        (" -2e3 ", -2000.0),
        ("+0.25", 0.25),
        ("1,5", 99.0),
        ("x", 99.0),
        ("", 99.0),
        ("1.", 1.0),
        (".5", 0.5),
        ("1e", 99.0),
        ("0x10", 99.0),
        ("++1", 99.0),
        ("1e400", 99.0),  // out of range
        ("1e-400", 99.0), // out of range
        ("1e-320", 1e-320),
        ("0e5", 0.0),
        ("1e+308", 1e308),
    ];
    for (text, want) in doubles {
        s.set("x", text);
        assert_eq!(s.get_double("x", 99.0), want, "{text:?}");
    }
    for (text, want) in [
        ("inf", f64::INFINITY),
        ("-inf", f64::NEG_INFINITY),
        ("INFINITY", f64::INFINITY),
    ] {
        s.set("x", text);
        assert_eq!(s.get_double("x", 99.0), want, "{text:?}");
    }
    s.set("x", "nan");
    assert!(s.get_double("x", 99.0).is_nan());
    // NaN with a payload description, as std::from_chars accepts it.
    for text in ["nan(123)", "-NaN(abc_9)", "nan()"] {
        s.set("x", text);
        assert!(s.get_double("x", 99.0).is_nan(), "{text:?}");
    }
    for text in ["nan(1-2)", "nan(", "nanx"] {
        s.set("x", text);
        assert_eq!(s.get_double("x", 99.0), 99.0, "{text:?}");
    }
    // Non-ASCII values never panic (byte 4 inside a character) and are not
    // numbers: fullwidth digits, CJK, a lone U+FFFD from invalid UTF-8.
    for text in [
        "12\u{FFFD}3",
        "0.7５",
        "nan(夜)",
        "音乐",
        "-nan(\u{FFFD})",
        "１.５",
    ] {
        s.set("x", text);
        assert_eq!(s.get_double("x", 99.0), 99.0, "{text:?}");
        assert_eq!(s.get_int("x", 99), 99, "{text:?}");
        assert!(!s.get_bool("x", false), "{text:?}");
    }
    assert_eq!(s.get_double("missing", 7.5), 7.5);
}

#[test]
fn settings_double_roundtrip() {
    let tmp = TempDir::new("double");
    let f = tmp.path("s.ini");
    let values = [
        0.1,
        1.0 / 3.0,
        -2.5e-300,
        1e308,
        5e-324,
        123_456_789.123_456_79,
        -0.0,
        0.0,
        f64::MAX,
        f64::MIN_POSITIVE,
        3.0,
        1e21,
        6.022_140_76e23,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut s = loaded(&f);
    for (i, v) in values.iter().enumerate() {
        s.set_double(&format!("d.{i}"), *v);
    }
    assert_eq!(s.get("d.0"), Some("0.1"));
    s.save().unwrap();
    let r = loaded(&f);
    for (i, v) in values.iter().enumerate() {
        let got = r.get_double(&format!("d.{i}"), 42.0);
        assert_eq!(got.to_bits(), v.to_bits(), "d.{i}: {got} != {v}");
    }
    s.set_double("nan", f64::NAN);
    assert_eq!(s.get("nan"), Some("nan"));
    assert!(s.get_double("nan", 0.0).is_nan());
}

/// The text matches what C++ `std::to_chars(double)` writes (captured from
/// libstdc++), so a settings file does not change just by switching apps.
#[test]
fn settings_double_text_matches_cpp() {
    let cases: &[(f64, &str)] = &[
        (0.1, "0.1"),
        (1.0 / 3.0, "0.3333333333333333"),
        (-2.5e-300, "-2.5e-300"),
        (1e308, "1e+308"),
        (5e-324, "5e-324"),
        (123_456_789.123_456_79, "123456789.12345679"),
        (-0.0, "-0"),
        (0.0, "0"),
        (f64::MAX, "1.7976931348623157e+308"),
        (f64::MIN_POSITIVE, "2.2250738585072014e-308"),
        (3.0, "3"),
        (1e21, "1e+21"),
        (6.022_140_76e23, "6.02214076e+23"),
        (1e5, "1e+05"),
        (1e4, "10000"),
        (123_456.0, "123456"),
        (1_234_567.0, "1234567"),
        (0.0001, "1e-04"),
        (0.00001, "1e-05"),
        (1.5e-5, "1.5e-05"),
        (100.0, "100"),
        (1e15, "1e+15"),
        (0.5, "0.5"),
        (-1e-7, "-1e-07"),
        (12_345_678_901_234_567_890.0, "12345678901234567168"),
        (2.5e-5, "2.5e-05"),
        (f64::INFINITY, "inf"),
        (f64::NEG_INFINITY, "-inf"),
        (1e-310, "1e-310"),
        (0.001234, "0.001234"),
        (0.75, "0.75"),
        (123.456, "123.456"),
        // Exactly halfway between two shortest candidates: the nearer one,
        // ties to even, as std::to_chars (Rust's `{:e}` rounds these up). The
        // sums are exact: these magnitudes have ulps of 1/32 to 1/4.
        (246_746_824_257_112.0 + 0.125, "246746824257112.12"),
        (-1_607_402_612_167_546.0 - 0.25, "-1607402612167546.2"),
        (966_490_243_105_406.0 + 0.25, "966490243105406.2"),
    ];
    for &(value, text) in cases {
        assert_eq!(format_double(value), text, "{value:e}");
    }
}

#[test]
fn settings_escapes_and_format() {
    let tmp = TempDir::new("format");
    let f = tmp.path("设置.ini");
    let mut s = loaded(&f);
    s.set("z.last", "end");
    s.set("a.first", "line1\nline2\r\nback\\slash");
    s.set("m.mid", "  spaces kept  ");
    s.set("m.eq", "a=b=c # not a comment");
    s.set("m.empty", "");
    s.set("m.cjk", "林雨 - 晴天 サクラ 사랑");
    s.set("m.literal", "\\n is not a newline");
    s.save().unwrap();
    assert_eq!(
        slurp(&f),
        "a.first=line1\\nline2\\r\\nback\\\\slash\n\
         m.cjk=林雨 - 晴天 サクラ 사랑\n\
         m.empty=\n\
         m.eq=a=b=c # not a comment\n\
         m.literal=\\\\n is not a newline\n\
         m.mid=  spaces kept  \n\
         z.last=end\n"
    );
    let r = loaded(&f);
    for k in [
        "z.last",
        "a.first",
        "m.mid",
        "m.eq",
        "m.empty",
        "m.cjk",
        "m.literal",
    ] {
        assert_eq!(r.get(k), s.get(k), "{k}");
    }
    assert!(r.has("m.empty"));
    assert!(!r.is_dirty());
}

#[test]
fn settings_tolerant_parsing() {
    let tmp = TempDir::new("parse");
    let f = tmp.path("hand_edited.ini");
    write_file_atomic(
        &f,
        b"\xEF\xBB\xBF# comment line\r\n\
          \r\n\
          \x20  # indented comment\r\n\
          \x20 key.one  =  value with spaces \r\n\
          key.two=2\r\n\
          no equals sign here\r\n\
          =orphan value\r\n\
          dup=first\n\
          dup=second\n\
          esc=tab\\tstays\\\n\
          \tkey.three\t=x\n\
          last=no newline at end",
    )
    .unwrap();
    let s = loaded(&f);
    assert_eq!(s.get("key.one"), Some("  value with spaces "));
    assert_eq!(s.get_int("key.two", 0), 2);
    assert_eq!(s.get("dup"), Some("second"));
    assert_eq!(s.get("esc"), Some("tab\\tstays\\"));
    assert_eq!(s.get("key.three"), Some("x"));
    assert_eq!(s.get("last"), Some("no newline at end"));
    assert!(!s.has("# comment line"));
    assert!(!s.has(""));
    assert_eq!(s.keys_with_prefix("").count(), 6);
    assert_eq!(s.len(), 6);
    assert!(!s.is_dirty());
}

#[test]
fn settings_parsing_edge_cases() {
    let mut values = BTreeMap::new();
    parse_into(
        "a=1\r\r\nb=x\ry\n\u{B}c\u{C}=3\n#d=4\nkey with space = v\n\0z=5\n",
        &mut values,
    );
    assert_eq!(values.get("a").map(String::as_str), Some("1\r")); // one CR stripped
    assert_eq!(values.get("b").map(String::as_str), Some("x\ry"));
    assert_eq!(values.get("c").map(String::as_str), Some("3"));
    assert_eq!(values.get("key with space").map(String::as_str), Some(" v"));
    assert!(!values.contains_key("#d"));
    assert!(!values.contains_key("\0z")); // NUL in a key: refused
    assert_eq!(values.len(), 4);

    assert_eq!(unescape("\\\\n"), "\\n");
    assert_eq!(unescape("a\\"), "a\\");
    assert_eq!(unescape("\\x\\n"), "\\x\n");
    assert_eq!(unescape("\\\\\\"), "\\\\");
    assert_eq!(unescape("晴\\r天"), "晴\r天");
}

#[test]
fn settings_invalid_utf8_is_replaced() {
    let tmp = TempDir::new("bad_utf8");
    let f = tmp.path("s.ini");
    write_file_atomic(&f, b"good=ok\nbad=a\xFFb\n").unwrap();
    let s = loaded(&f);
    assert_eq!(s.get("good"), Some("ok"));
    assert_eq!(s.get("bad"), Some("a\u{FFFD}b"));
}

/// A settings.ini as the C++ app writes it loads unchanged and saves back
/// byte for byte.
#[test]
fn settings_cpp_file_roundtrip() {
    let tmp = TempDir::new("cpp");
    let f = tmp.path("settings.ini");
    let cpp = "albums.sort=artist\n\
               general.close_to_tray=1\n\
               general.resume=0\n\
               library.folders=C:\\\\Users\\\\u\\\\Music\\nD:\\\\音乐\n\
               playback.mode=3\n\
               playback.muted=0\n\
               playback.volume=0.75\n\
               playlists.name.p1=夜空の歌\n\
               playlists.order=p1\n\
               session.index=12\n\
               session.position=123.456\n\
               ui.language=zh\n";
    write_file_atomic(&f, cpp.as_bytes()).unwrap();
    let mut s = loaded(&f);
    assert_eq!(
        s.get("library.folders"),
        Some("C:\\Users\\u\\Music\nD:\\音乐")
    );
    assert_eq!(s.get_double("playback.volume", 0.0), 0.75);
    assert_eq!(s.get_double("session.position", 0.0), 123.456);
    assert_eq!(s.get_int("playback.mode", 0), 3);
    // Setting the same values again changes nothing.
    s.set_double("playback.volume", 0.75);
    s.set_double("session.position", 123.456);
    s.set_int("session.index", 12);
    s.set_bool("general.close_to_tray", true);
    assert!(!s.is_dirty());
    s.save_as(&f).unwrap();
    assert_eq!(slurp(&f), cpp);
}

#[test]
fn settings_remove_and_prefixes() {
    let mut s = Settings::new();
    for i in 0..10 {
        s.set_double(&format!("eq.gain.{i}"), f64::from(i) * 0.5);
    }
    s.set("eq.gains", "not a band");
    s.set("eq.preamp", "1");
    s.set("eq", "on");
    s.set("window.main.x", "10");
    let bands: Vec<&str> = s.keys_with_prefix("eq.gain.").collect();
    assert_eq!(bands.len(), 10);
    assert!(bands.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(bands[0], "eq.gain.0");
    assert_eq!(s.keys_with_prefix("eq.").count(), 12);
    assert_eq!(s.keys_with_prefix("zzz").count(), 0);

    s.remove_prefix("eq.gain.");
    assert_eq!(s.keys_with_prefix("eq.gain.").count(), 0);
    assert!(s.has("eq.gains"));
    assert!(s.has("eq.preamp"));
    assert!(s.has("eq"));
    s.remove("eq");
    assert!(!s.has("eq"));
    assert_eq!(s.keys_with_prefix("").count(), 3);
    s.remove_prefix("");
    assert!(s.is_empty());
}

#[test]
fn settings_dirty_tracking_and_invalid_keys() {
    let tmp = TempDir::new("dirty");
    let f = tmp.path("s.ini");
    let mut s = loaded(&f);
    s.set("a", "1");
    s.save().unwrap();
    s.set("a", "1"); // unchanged value
    assert!(!s.is_dirty());
    s.set_int("a", 1);
    assert!(!s.is_dirty());
    s.remove("missing");
    assert!(!s.is_dirty());
    s.remove_prefix("nothing.");
    assert!(!s.is_dirty());
    s.remove("a");
    assert!(s.is_dirty());
    s.save().unwrap();

    // Keys that could not survive a save / load round trip are ignored.
    for k in [
        "", "a=b", "a\nb", "a\rb", " lead", "trail ", "\ttab", "#comment", "nul\0",
    ] {
        s.set(k, "v");
        assert!(!s.has(k), "{k:?}");
    }
    assert!(!s.is_dirty());
    s.set("with space.inside", "ok");
    assert!(s.has("with space.inside"));
    assert!(s.is_dirty());
}

#[test]
fn settings_save_as_and_errors() {
    let tmp = TempDir::new("saveas");
    let mut s = Settings::new();
    assert!(s.save_as("").is_err());
    s.set("k", "v");
    assert!(s.save().is_err()); // no file yet
    let f1 = tmp.path("one.ini");
    s.save_as(&f1).unwrap();
    assert_eq!(s.file(), f1);
    assert!(!s.is_dirty());
    s.set("k", "w");
    let f2 = tmp.path("two.ini");
    s.save_as(&f2).unwrap();
    assert_eq!(s.file(), f2);
    assert_eq!(slurp(&f1), "k=v\n");
    assert_eq!(slurp(&f2), "k=w\n");
    // Saving into a missing directory fails and keeps the old file name.
    s.set("k", "x");
    assert!(s.save_as(&tmp.path("missing/three.ini")).is_err());
    assert_eq!(s.file(), f2);
    assert!(s.is_dirty());
    // Loading something unreadable (a directory) fails.
    let mut bad = Settings::new();
    bad.set("k", "v");
    assert!(bad.load(&tmp.0).is_err());
    assert!(!bad.has("k"));
    assert_eq!(bad.file(), tmp.0);
}

#[test]
fn settings_many_keys_roundtrip() {
    let tmp = TempDir::new("many");
    let f = tmp.path("s.ini");
    let mut s = loaded(&f);
    for i in 0..2000 {
        s.set(&format!("lyrics.offset.{}", i * 7919), &format!("{i}\n值"));
    }
    s.save().unwrap();
    let r = loaded(&f);
    assert_eq!(r.keys_with_prefix("lyrics.offset.").count(), 2000);
    assert_eq!(r.get("lyrics.offset.7919"), Some("1\n值"));
}

/// `settings.ini` exactly as the C++ app's `Settings::save` wrote it on
/// Windows (MinGW build run under Wine), with every key win/app.cpp and
/// win/main_window.cpp use, set the way they set them. The C++ writer uses
/// `\n` line ends on every platform.
const CPP_SETTINGS_WIN: &str = "albums.sort=recent\n\
general.close_to_tray=1\n\
general.resume=1\n\
library.folders=D:\\\\Music\\\\Lib|D:\\\\Music\\\\音乐 Ω\n\
playback.mode=3\n\
playback.muted=0\n\
playback.volume=0.8\n\
playlists.name.3=夜の歌 = night\\nsecond line \\\\ backslash\n\
playlists.name.7=  Gym  \n\
playlists.order=3|7\n\
session.index=2\n\
session.position=123.5\n\
session.source.album=dir:D:\\\\Music\\\\Lib\x1fspring\n\
session.source.kind=2\n\
session.source.playlist=-1\n\
ui.language=zh\n\
window.main.h=720\n\
window.main.max=0\n\
window.main.w=1280.5\n\
window.main.x=-8\n\
window.main.y=30\n\
window.mini.x=100\n\
window.mini.y=200\n";

/// The app's writes, as win/app.cpp makes them (`set_double` of the
/// rounded position, `|`-joined folders, ...).
fn set_like_cpp_app(s: &mut Settings) {
    s.set("ui.language", "zh");
    s.set_bool("general.close_to_tray", true);
    s.set_bool("general.resume", true);
    s.set_bool("playback.muted", false);
    s.set_double("playback.volume", 0.8);
    s.set_int("playback.mode", 3);
    s.set("albums.sort", "recent");
    s.set("library.folders", "D:\\Music\\Lib|D:\\Music\\音乐 Ω");
    s.set("playlists.order", "3|7");
    s.set(
        "playlists.name.3",
        "夜の歌 = night\nsecond line \\ backslash",
    );
    s.set("playlists.name.7", "  Gym  ");
    s.set_int("session.index", 2);
    s.set_double("session.position", (123.456_f64 * 10.0).round() / 10.0);
    s.set_int("session.source.kind", 2);
    s.set("session.source.album", "dir:D:\\Music\\Lib\x1fspring");
    s.set_int("session.source.playlist", -1);
    s.set_int("window.main.x", -8);
    s.set_int("window.main.y", 30);
    s.set_double("window.main.w", 1280.5);
    s.set_double("window.main.h", 720.0);
    s.set_bool("window.main.max", false);
    s.set_int("window.mini.x", 100);
    s.set_int("window.mini.y", 200);
}

#[test]
fn settings_reads_and_writes_cpp_app_file() {
    let tmp = TempDir::new("cpp_app");
    let f = tmp.path("settings.ini");
    write_file_atomic(&f, CPP_SETTINGS_WIN.as_bytes()).unwrap();
    let mut s = loaded(&f);
    assert_eq!(s.len(), 23);
    // Read back the way the app reads them.
    assert_eq!(s.get("ui.language"), Some("zh"));
    assert!(s.get_bool("general.close_to_tray", false));
    assert!(!s.get_bool("playback.muted", true));
    assert_eq!(s.get_double("playback.volume", 1.0), 0.8);
    assert_eq!(s.get_int("playback.mode", 0), 3);
    let folders: Vec<&str> = s
        .get("library.folders")
        .unwrap()
        .split('|')
        .filter(|f| !f.is_empty())
        .collect();
    assert_eq!(folders, ["D:\\Music\\Lib", "D:\\Music\\音乐 Ω"]);
    assert_eq!(s.get("playlists.order"), Some("3|7"));
    assert_eq!(
        s.get("playlists.name.3"),
        Some("夜の歌 = night\nsecond line \\ backslash")
    );
    assert_eq!(s.get("playlists.name.7"), Some("  Gym  "));
    assert_eq!(s.keys_with_prefix("playlists.name.").count(), 2);
    assert_eq!(s.get_int("session.index", -1), 2);
    assert_eq!(s.get_double("session.position", 0.0), 123.5);
    assert_eq!(
        s.get("session.source.album"),
        Some("dir:D:\\Music\\Lib\x1fspring")
    );
    assert_eq!(s.get_int("session.source.playlist", 0), -1);
    assert_eq!(s.get_int("window.main.x", 0), -8);
    assert_eq!(s.get_double("window.main.w", 0.0), 1280.5);
    assert_eq!(s.get_double("window.main.h", 0.0), 720.0);
    assert!(!s.get_bool("window.main.max", true));

    // Writing the same values again is no change, and a save gives the C++
    // bytes back.
    set_like_cpp_app(&mut s);
    assert!(!s.is_dirty());
    s.save_as(&f).unwrap();
    assert_eq!(slurp(&f), CPP_SETTINGS_WIN);
    // A store filled from scratch the same way writes the same file.
    let mut fresh = Settings::new();
    set_like_cpp_app(&mut fresh);
    let g = tmp.path("fresh.ini");
    fresh.save_as(&g).unwrap();
    assert_eq!(slurp(&g), CPP_SETTINGS_WIN);
    // "Clear session" as the app does it, then save: only those keys go.
    s.remove_prefix("session.");
    assert!(s.is_dirty());
    s.save().unwrap();
    let left = slurp(&f);
    assert!(!left.contains("session."));
    assert_eq!(left.lines().count(), 23 - 5);
}

/// Deterministic xorshift for the fuzz tests.
fn next(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

#[test]
fn settings_fuzz_never_panics_and_round_trips() {
    // Random settings-like text: parsing, the typed getters and a save /
    // load round trip never panic and keep every value.
    const PIECES: &[&str] = &[
        "key",
        "a.b",
        "=",
        " ",
        "\t",
        "\n",
        "\r\n",
        "\r",
        "#",
        "\\",
        "\\n",
        "\\r",
        "\\\\",
        "\\t",
        "1",
        "-5",
        "+7",
        "12.5",
        "1e3",
        "true",
        "Off",
        "inf",
        "nan(x)",
        "nan(",
        "2147483648",
        "1e400",
        "周",
        "夜曲",
        "\u{FEFF}",
        "\0",
        "１",
        ".5",
        "\u{FFFD}",
        "😀",
        "e\u{301}",
        "\x1f",
    ];
    let tmp = TempDir::new("fuzz");
    let f = tmp.path("s.ini");
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    for round in 0..3000 {
        let n = (next(&mut seed) % 40) as usize;
        let text: String = (0..n)
            .map(|_| PIECES[(next(&mut seed) % PIECES.len() as u64) as usize])
            .collect();
        let mut values = BTreeMap::new();
        parse_into(&text, &mut values);
        let s = Settings {
            values,
            ..Settings::default()
        };
        for k in s.keys_with_prefix("") {
            assert!(valid_key(k), "{k:?}");
            let _ = (s.get_int(k, 0), s.get_double(k, 0.0), s.get_bool(k, false));
        }
        if round % 50 == 0 {
            let mut s = s;
            s.save_as(&f).unwrap();
            let t = loaded(&f);
            assert_eq!(s.values, t.values, "{text:?}");
        }
    }
}
