//! Tests for `library`. Ported from the C++ `tests/test_library.cpp` (album
//! keys, scanning with CUE sheets, album grouping, compilations, multi-disc
//! albums, untagged folders, CJK, sorting, search, incremental rescans with
//! the tag cache, cancellation, the index file, the speed of a 20 000-track
//! library), plus cases for what the Rust version adds or does differently
//! (`REM DATE` years, the thread-init hook, overlapping folders, Windows path
//! case, the new index format).
//!
//! Media trees are built at run time in temporary directories: MP3s are
//! `tests/data/tags/base.mp3` with an ID3v2.4 tag written here, FLACs come
//! from `tests/data/library/` (made by `gen.py` there). Every title, name and
//! album is invented.

use super::*;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant, UNIX_EPOCH};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Base of the fixture mtimes (seconds since the epoch), as in the C++ tests.
const T0: i64 = 1_000_000_000;

fn data(rel: &str) -> String {
    paths::join(&paths::join(env!("CARGO_MANIFEST_DIR"), "tests/data"), rel)
}

fn base_mp3() -> &'static [u8] {
    static BASE: OnceLock<Vec<u8>> = OnceLock::new();
    BASE.get_or_init(|| fs::read(data("tags/base.mp3")).expect("tags/base.mp3"))
}

/// A fresh directory under the system temp dir, removed on drop.
struct TempDir(String);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let dir =
            std::env::temp_dir().join(format!("wp_test_library_{}_{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let dir = dir.to_str().expect("UTF-8 temp dir").to_owned();
        TempDir(paths::absolute(&dir))
    }

    fn path(&self, rel: &str) -> String {
        paths::normalize(&paths::join(&self.0, rel))
    }

    fn write(&self, rel: &str, bytes: &[u8]) -> String {
        let p = self.path(rel);
        fs::create_dir_all(Path::new(paths::parent(&p))).expect("mkdir");
        fs::write(&p, bytes).expect("write");
        p
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn set_mtime(path: &str, secs: i64) {
    let t = if secs >= 0 {
        UNIX_EPOCH + Duration::from_secs(secs as u64)
    } else {
        UNIX_EPOCH - Duration::from_secs(secs.unsigned_abs())
    };
    let f = fs::File::options()
        .write(true)
        .open(path)
        .expect("open for mtime");
    f.set_modified(t).expect("set mtime");
}

fn mtime_of(path: &str) -> i64 {
    paths::file_stat(path).expect("stat").mtime
}

/// An ID3v2.4 tag of UTF-8 text frames.
fn id3v24(frames: &[(&str, &str)]) -> Vec<u8> {
    fn syncsafe(n: usize) -> [u8; 4] {
        [
            (n >> 21 & 0x7F) as u8,
            (n >> 14 & 0x7F) as u8,
            (n >> 7 & 0x7F) as u8,
            (n & 0x7F) as u8,
        ]
    }
    let mut body = Vec::new();
    for (id, text) in frames {
        body.extend_from_slice(id.as_bytes());
        body.extend_from_slice(&syncsafe(text.len() + 1));
        body.extend_from_slice(&[0, 0, 3]); // flags, UTF-8
        body.extend_from_slice(text.as_bytes());
    }
    let mut tag = b"ID3\x04\x00\x00".to_vec();
    tag.extend_from_slice(&syncsafe(body.len()));
    tag.extend_from_slice(&body);
    tag
}

#[derive(Default, Clone, Copy)]
struct Tag<'a> {
    title: &'a str,
    artist: &'a str,
    album: &'a str,
    album_artist: &'a str,
    year: i32,
    disc: i32,
    track: i32,
}

/// base.mp3 at `rel` with `tag` (none when all empty) and mtime `T0 + mtime`.
fn mp3(dir: &TempDir, rel: &str, mtime: i64, tag: Tag<'_>) -> String {
    let mut frames: Vec<(&str, String)> = Vec::new();
    for (id, v) in [
        ("TIT2", tag.title),
        ("TPE1", tag.artist),
        ("TALB", tag.album),
        ("TPE2", tag.album_artist),
    ] {
        if !v.is_empty() {
            frames.push((id, v.to_owned()));
        }
    }
    for (id, v) in [("TDRC", tag.year), ("TPOS", tag.disc), ("TRCK", tag.track)] {
        if v > 0 {
            frames.push((id, v.to_string()));
        }
    }
    let mut bytes = Vec::new();
    if !frames.is_empty() {
        let f: Vec<(&str, &str)> = frames.iter().map(|(i, v)| (*i, v.as_str())).collect();
        bytes = id3v24(&f);
    }
    bytes.extend_from_slice(base_mp3());
    let p = dir.write(rel, &bytes);
    set_mtime(&p, T0 + mtime);
    p
}

fn copy_fixture(dir: &TempDir, fixture: &str, rel: &str, mtime: i64) -> String {
    let p = dir.write(rel, &fs::read(data(fixture)).expect("fixture"));
    set_mtime(&p, T0 + mtime);
    p
}

fn gbk(s: &str) -> Vec<u8> {
    let (bytes, _, errors) = encoding_rs::GBK.encode(s);
    assert!(!errors);
    bytes.into_owned()
}

fn t<'a>(title: &'a str, artist: &'a str, album: &'a str) -> Tag<'a> {
    Tag {
        title,
        artist,
        album,
        ..Tag::default()
    }
}

/// The library tree of the C++ tests, with invented names, plus Korean.
fn make_lib(d: &TempDir) -> String {
    let lib = d.path("lib");
    // Album with an album artist; one track with a guest; files out of track order.
    let star = |title, artist, track| Tag {
        album_artist: "林小舟",
        year: 2001,
        track,
        ..t(title, artist, "星河集")
    };
    mp3(
        d,
        "lib/Lin/星河集/03 夜航.mp3",
        100,
        star("夜航", "林小舟", 3),
    );
    mp3(
        d,
        "lib/Lin/星河集/01 晨光.mp3",
        100,
        star("晨光", "林小舟", 1),
    );
    mp3(
        d,
        "lib/Lin/星河集/02 微风.mp3",
        100,
        star("微风", "林小舟 & 陈墨言", 2),
    );
    d.write("lib/Lin/星河集/cover.jpg", b"\xff\xd8\xff not really");
    // Compilation without an album artist: one album per folder.
    let hits = |title, artist, year, track| Tag {
        year,
        track,
        ..t(title, artist, "Now Hits 2010")
    };
    mp3(
        d,
        "lib/Comp/Hits/a.mp3",
        700,
        hits("Song A", "Artist A", 2010, 1),
    );
    mp3(
        d,
        "lib/Comp/Hits/b.mp3",
        700,
        hits("Song B", "Artist B", 2009, 2),
    );
    mp3(
        d,
        "lib/Comp/Hits/c.mp3",
        700,
        hits("Song C", "Artist C", 2010, 3),
    );
    mp3(
        d,
        "lib/Other/Hits/a.mp3",
        200,
        hits("Other A", "Artist A", 2008, 1),
    );
    // Untagged folder.
    for n in ["song 10.mp3", "song 2.mp3", "song 1.mp3"] {
        mp3(
            d,
            &format!("lib/Untagged/Loose Songs/{n}"),
            300,
            Tag::default(),
        );
    }
    // CUE sheet (GBK, like old Chinese rips) + FLAC image tagged DATE=1998.
    copy_fixture(d, "library/image3s.flac", "lib/CueAlbum/album.flac", 800);
    let cue = "PERFORMER \"苏晚晴\"\r\nTITLE \"雨后集\"\r\nFILE \"album.flac\" WAVE\r\n\
               \x20 TRACK 01 AUDIO\r\n    TITLE \"初雨\"\r\n    INDEX 01 00:00:00\r\n\
               \x20 TRACK 02 AUDIO\r\n    TITLE \"长街\"\r\n    INDEX 01 00:01:00\r\n\
               \x20 TRACK 03 AUDIO\r\n    TITLE \"归途\"\r\n    PERFORMER \"苏晚晴 & 陈墨言\"\r\n\
               \x20   INDEX 01 00:02:00\r\n";
    let c = d.write("lib/CueAlbum/album.cue", &gbk(cue));
    set_mtime(&c, T0 + 790);
    // Multi-disc album with an album artist, discs in sub-folders.
    copy_fixture(d, "library/box_d1_t1.flac", "lib/Box/CD1/01.flac", 400);
    copy_fixture(d, "library/box_d1_t2.flac", "lib/Box/CD1/02.flac", 400);
    copy_fixture(d, "library/box_d2_t1.flac", "lib/Box/CD2/01.flac", 900);
    // Multi-disc without an album artist ("Disc N" folders).
    let live = |title, disc| Tag {
        year: 2005,
        disc,
        track: 1,
        ..t(title, "Band", "Live 2005")
    };
    mp3(d, "lib/Live/Disc 2/y.mp3", 500, live("Encore", 2));
    mp3(d, "lib/Live/Disc 1/x.mp3", 500, live("Opener", 1));
    // Japanese and Korean.
    let one = |title, artist, album, year| Tag {
        year,
        track: 1,
        ..t(title, artist, album)
    };
    mp3(
        d,
        "lib/日本語/さくら.mp3",
        600,
        one("サクラ", "はるかぜ楽団", "桜道", 2006),
    );
    mp3(
        d,
        "lib/한국어/노래.mp3",
        650,
        one("봄날의 노래", "하늘빛", "봄", 2012),
    );
    d.write("lib/notes.txt", b"not audio");
    lib
}

fn wait_until(mut cond: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(60);
    while !cond() {
        if Instant::now() > end {
            return false;
        }
        thread::sleep(Duration::from_millis(1));
    }
    true
}

fn ms_since(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

/// Runs a full scan and merges it. Returns the number of notify calls.
fn scan_and_apply(lib: &mut Library, cache: Option<&Arc<TagCache>>) -> usize {
    let notifies = Arc::new(AtomicUsize::new(0));
    let n = Arc::clone(&notifies);
    lib.start_scan(
        cache.cloned(),
        Some(Box::new(move || {
            n.fetch_add(1, AtomicOrdering::SeqCst);
        })),
    );
    assert!(wait_until(|| !lib.scanning()));
    lib.apply_scan_results();
    assert!(lib.progress().finished);
    notifies.load(AtomicOrdering::SeqCst)
}

fn album_titled<'a>(lib: &'a Library, title: &str, artist: Option<&str>) -> &'a Album {
    lib.albums()
        .iter()
        .find(|a| a.title == title && artist.is_none_or(|ar| a.artist == ar))
        .unwrap_or_else(|| panic!("no album {title:?} / {artist:?}"))
}

fn title_or_name(t: &TrackInfo) -> String {
    if t.title.is_empty() {
        name_of(&t.path).to_owned()
    } else {
        t.title.clone()
    }
}

fn track_titles(lib: &Library, a: &Album) -> Vec<String> {
    a.tracks
        .iter()
        .map(|&i| title_or_name(&lib.tracks()[i]))
        .collect()
}

fn album_titles(lib: &Library, idx: &[usize]) -> String {
    idx.iter()
        .map(|&i| {
            let a = &lib.albums()[i];
            if a.title == "Now Hits 2010" {
                format!("{}/{}", a.title, a.artist)
            } else {
                a.title.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

fn tr(path: &str, album: &str, artist: &str, album_artist: &str) -> TrackInfo {
    TrackInfo {
        path: path.into(),
        album: album.into(),
        artist: artist.into(),
        album_artist: album_artist.into(),
        ..TrackInfo::default()
    }
}

fn key(path: &str, album: &str, artist: &str, album_artist: &str) -> String {
    Library::album_key(&tr(path, album, artist, album_artist))
}

/// Snapshot invariants: album / track cross references and the stable order.
fn check_consistent(lib: &Library) {
    let tracks = lib.tracks();
    let albums = lib.albums();
    let mut next = 0;
    for (a, al) in albums.iter().enumerate() {
        assert!(!al.tracks.is_empty());
        assert_eq!(lib.find_album(&al.key), Some(a));
        let mut dur = 0.0;
        for &i in &al.tracks {
            assert_eq!(i, next, "tracks laid out album by album");
            next += 1;
            assert_eq!(lib.album_of_track(i), Some(a));
            assert_eq!(lib.find_album(&Library::album_key(&tracks[i])), Some(a));
            assert_eq!(lib.find_track(&tracks[i].path, tracks[i].start), Some(i));
            dur += tracks[i].duration;
        }
        assert!((al.duration - dur).abs() < 1e-6);
        if a > 0 {
            assert!(text::natural_compare(&albums[a - 1].artist, &al.artist).is_le());
        }
    }
    assert_eq!(next, tracks.len());
    assert_eq!(lib.album_of_track(tracks.len()), None);
    assert_eq!(lib.album_of_track(usize::MAX), None);
}

// ---------------------------------------------------------------------------
// album_key
// ---------------------------------------------------------------------------

#[test]
fn album_key_rules() {
    // Album artist: track artists and folders do not matter.
    assert_eq!(key("/m/A/x.mp3", "Fantasy", "Lin", "LIN"), "lin\x1ffantasy");
    assert_eq!(
        key("/other/y.mp3", "FANTASY ", "Someone", "Lin"),
        key("/m/A/x.mp3", "Fantasy", "Lin", "LIN")
    );
    // No album artist: album title + folder, whatever the track artists.
    assert_eq!(
        key("/m/Hits/a.mp3", "Hits", "A", ""),
        key("/m/Hits/b.mp3", "hits", "B", "")
    );
    assert_ne!(
        key("/m/Hits/a.mp3", "Hits", "A", ""),
        key("/m/Hits2/a.mp3", "Hits", "A", "")
    );
    assert_ne!(
        key("/m/Hits/a.mp3", "Hits", "A", ""),
        key("/m/Hits/a.mp3", "Hits 2", "A", "")
    );
    assert_ne!(
        key("/m/Hits/a.mp3", "Hits", "A", ""),
        key("/m/Hits/a.mp3", "Hits", "A", "A")
    );
    // Untagged album: the folder, compared like paths (exact on Linux, case-
    // insensitive with either separator on Windows).
    let (loose, boxed) = if cfg!(windows) {
        ("folder:\\m\\loose", "folder:\\m\\box")
    } else {
        ("folder:/m/Loose", "folder:/m/Box")
    };
    if cfg!(windows) {
        assert_eq!(key("/M/LOOSE/a.mp3", "", "", ""), loose);
    } else {
        assert_ne!(key("/M/LOOSE/a.mp3", "", "", ""), loose);
    }
    assert_eq!(key("/m/Loose/a.mp3", "", "", ""), loose);
    assert_eq!(key("/m/Loose/b.mp3", "  ", "X", ""), loose);
    // Disc sub-folders count as their parent.
    for d in [
        "CD1",
        "cd 2",
        "Disc 1",
        "DISK-03",
        "disc_2",
        "CD2 - Bonus",
        "Disc 1 (Live)",
    ] {
        assert_eq!(
            key(&format!("/m/Box/{d}/x.mp3"), "Box", "A", ""),
            key("/m/Box/y.mp3", "Box", "B", ""),
            "{d}"
        );
    }
    for d in ["Discography", "CD 2010", "CDs", "Disco 1", "cd1a"] {
        assert_ne!(
            key(&format!("/m/Box/{d}/x.mp3"), "Box", "A", ""),
            key("/m/Box/y.mp3", "Box", "B", ""),
            "{d}"
        );
    }
    assert_eq!(key("/m/Box/CD1/x.mp3", "", "", ""), boxed);
    // CJK and case folding.
    assert_eq!(
        key("/m/x.mp3", "サクラ", "", "ＡＢＣ"),
        key("/n/y.mp3", "さくら", "", "abc")
    );
}

#[test]
fn album_key_edge_cases() {
    // An album artist of spaces (also no-break / ideographic) is none.
    assert_eq!(
        key("/m/Hits/a.mp3", "Hits", "A", " \u{3000}\u{A0}"),
        key("/m/Hits/a.mp3", "Hits", "A", "")
    );
    // Backslash paths (Windows-written) group by folder on every platform.
    assert_eq!(
        key("C:\\M\\Hits\\a.mp3", "Hits", "", ""),
        key("C:\\M\\Hits\\b.mp3", "hits", "", "")
    );
    assert_eq!(
        key("C:\\M\\Box\\CD2\\a.mp3", "", "", ""),
        key("C:\\M\\Box\\b.mp3", "", "", "")
    );
    // A disc folder at the root has no parent to move to.
    assert_eq!(album_folder("/CD1/a.mp3"), "/");
    assert_eq!(album_folder("CD1/a.mp3"), "CD1");
    assert_eq!(album_folder("a.mp3"), "");
    // Non-ASCII letter case: one folder on Windows only.
    let upper = key("/m/ÉTÉ Ω/a.mp3", "", "", "");
    let lower = key("/m/été ω/b.mp3", "", "", "");
    assert_eq!(upper == lower, cfg!(windows));
    // Keys the C++ app stored (`session.source.album`) still match: it
    // lower-cased ASCII and turned `/` into `\` on Windows.
    if cfg!(windows) {
        assert_eq!(
            key("C:/Music/Björk Été/a.mp3", "", "", ""),
            "folder:c:\\music\\björk été"
        );
        assert_eq!(
            key("D:\\音乐\\春の歌\\CD1\\a.mp3", "Spring", "", ""),
            "dir:d:\\音乐\\春の歌\x1fspring"
        );
    }
    // Hangul and kana albums fold, Han characters stay distinct.
    assert_ne!(
        key("/m/x.mp3", "春", "", "A"),
        key("/m/x.mp3", "夏", "", "A")
    );
    assert_eq!(
        key("/m/x.mp3", "봄", "", "하늘빛"),
        key("/n/x.mp3", " 봄 ", "", "하늘빛")
    );
}

#[test]
fn guests_do_not_split_an_album() {
    let own = key("/m/x.mp3", "Loud", "", "Rihanna");
    for aa in [
        "Rihanna feat. Drake",
        "RIHANNA Feat Drake",
        "Rihanna ft. Drake & Jay-Z",
        "Rihanna Ft Drake",
        "Rihanna featuring Drake",
        "Rihanna (feat. Drake)",
        "Rihanna [Ft. Drake]",
        "Rihanna, feat. Drake",
        " Rihanna\u{3000}（ｆｅａｔ．Drake）",
    ] {
        assert_eq!(key("/m/y.mp3", "Loud", "", aa), own, "{aa}");
    }
    for aa in [
        "Rihanna & Drake",
        "Rihanna with Drake",
        "Rihanna Feather",
        "Rihanna Ftx",
        "Rihannafeat. Drake",
        "Rihanna feat",
    ] {
        assert_ne!(key("/m/y.mp3", "Loud", "", aa), own, "{aa}");
    }
    // Another album, or nothing but a guest.
    assert_ne!(key("/m/y.mp3", "Anti", "", "Rihanna feat. Drake"), own);
    assert_eq!(without_guests("feat. Drake"), "feat. Drake");
    assert_eq!(without_guests("(feat. Drake)"), "(feat. Drake)");
    assert_eq!(without_guests(" 周杰伦 (feat. 林) "), "周杰伦");
    assert_eq!(without_guests("Lil' F feat. é"), "Lil' F");
    assert_eq!(without_guests(""), "");
    // In what fullwidth forms the tag has it.
    assert_eq!(without_guests("林俊杰（feat. 蔡依林）"), "林俊杰");
    assert_eq!(without_guests("林俊杰\u{3000}ｆｔ．蔡依林"), "林俊杰");
    assert_eq!(main_name(&["林俊杰（feat. 蔡依林）", "林俊杰"]), "林俊杰");
    // A band's own name.
    assert_eq!(without_guests("Little Feat"), "Little Feat");
    assert_eq!(without_guests("Little Feat feat. Bob"), "Little Feat");
    assert_eq!(without_guests("Little Feat (ft. Bob)"), "Little Feat");
    // Keys from before.
    let stored = Library::stored_album_key;
    assert_eq!(stored("rihanna feat. drake\x1floud"), own);
    for same in [
        own.as_str(),
        "dir:/m/a feat. b\x1fx",
        "folder:/m/a feat. b",
        "",
    ] {
        assert_eq!(stored(same), same);
    }

    assert_eq!(main_name(&["A feat. B", "A ", "A ft. C"]), "A");
    assert_eq!(main_name(&["A feat. B", "A feat. B "]), "A feat. B");
    assert_eq!(main_name(&["A feat. B", "A feat. C"]), "A");
    assert_eq!(main_name(&[]), "");
}

#[test]
fn an_album_with_guests_is_one_album_of_the_artist() {
    let d = TempDir::new("guests");
    let song = |file: &str, artist, aa, track| {
        let tag = Tag {
            track,
            album_artist: aa,
            ..t(file, artist, "Alb")
        };
        mp3(&d, &format!("m/{file}.mp3"), 0, tag);
    };
    song("D1/1", "Ann feat. Bo", "Ann feat. Bo", 1);
    song("D2/2", "Ann", "Ann", 2);
    song("D3/3", "Ann ft. Cy", "Ann ft. Cy", 3);
    // By the artists of the songs: more than half are Dee's.
    song("E/1", "Dee feat. Bo", "", 1);
    song("E/2", "Dee (ft. Cy)", "", 2);
    song("E/3", "Eve", "", 3);
    let mut lib = Library::new();
    lib.set_folders(vec![d.path("m")]);
    scan_and_apply(&mut lib, None);
    check_consistent(&lib);
    let albums = lib.albums().iter();
    let got: Vec<_> = albums
        .map(|a| (a.artist.as_str(), a.tracks.len()))
        .collect();
    assert_eq!(got, [("Ann", 3), ("Dee", 3)]);
    // The songs keep their artists.
    assert_eq!(lib.tracks()[0].artist, "Ann feat. Bo");
    // An album is found by its guests too.
    assert_eq!(lib.search_albums("alb cy"), [0]);
    let off = tr("/x/1.mp3", "Alb", "Bo", "Ann feat. Bo");
    assert_eq!(Library::album_artist(&off), "Ann");
    assert_eq!(
        Library::album_artist(&tr("/x/1.mp3", "Alb", "Bo", " ")),
        "Bo"
    );
}

/// "A, B" is two artists where there is an A, and one name elsewhere.
#[test]
fn several_artists_do_not_split_an_album() {
    let d = TempDir::new("several");
    let song = |file: &str, artist, aa, album, track| {
        let tag = Tag {
            track,
            album_artist: aa,
            ..t(file, artist, album)
        };
        mp3(&d, &format!("m/{file}.mp3"), 0, tag);
    };
    song("D1/1", "Ann, Bo", "Ann, Bo", "Alb", 1);
    song("D2/2", "Ann", "Ann", "Alb", 2);
    song("D3/3", "Ann; Cy", "ANN; Cy", "alb", 3);
    song("D4/4", "Ann", "Ann feat. Dee", "Alb", 4);
    // All of it by both; and with different ones.
    song("E/1", "Ann, Bo", "Ann, Bo", "Both", 1);
    song("E/2", "Ann, Bo", "Ann, Bo", "Both", 2);
    song("F/1", "Ann，Bo", "Ann，Bo", "Duets", 1);
    song("F/2", "Ann、Cy", "Ann、Cy", "Duets", 2);
    song("V/1", "Ann Vs. Bo", "Ann Vs. Bo", "Versus", 1);
    song("V2/2", "Ann vs Cy", "Ann vs Cy", "Versus", 2);
    // One name, though there is another band that begins like it.
    song("G/1", "Earth, Wind & Fire", "Earth, Wind & Fire", "Gold", 1);
    song("G/2", "Earth, Wind", "Earth, Wind and Fire", "Gold", 2);
    // By the artists of the songs.
    song("H/1", "Ann, Bo", "", "Mix", 1);
    song("H/2", "Ann, Cy", "", "Mix", 2);
    song("H/3", "Ann", "", "Mix", 3);
    song("H/4", "Eve", "", "Mix", 4);
    let mut lib = Library::new();
    lib.set_folders(vec![d.path("m")]);
    scan_and_apply(&mut lib, None);
    check_consistent(&lib);
    let got: Vec<_> = (lib.albums().iter())
        .map(|a| (a.artist.as_str(), a.title.as_str(), a.tracks.len()))
        .collect();
    assert_eq!(
        got,
        [
            ("Ann", "Alb", 4),
            ("Ann", "Duets", 2),
            ("Ann", "Mix", 4),
            ("Ann", "Versus", 2),
            ("Ann, Bo", "Both", 2),
            ("Earth, Wind & Fire", "Gold", 1),
            ("Earth, Wind and Fire", "Gold", 1),
        ]
    );
    assert_eq!(lib.albums()[0].key, "ann\x1falb");
    assert_eq!(lib.albums()[1].key, "ann\x1fduets");
    // In order, with their own artists, and found by all of them.
    let album = &lib.albums()[0];
    let artists: Vec<_> = (album.tracks.iter())
        .map(|&i| lib.tracks()[i].artist.as_str())
        .collect();
    assert_eq!(artists, ["Ann, Bo", "Ann", "Ann; Cy", "Ann"]);
    assert_eq!(lib.search_albums("alb cy"), [0]);
    // Every song's own key finds the album it is in.
    for (i, t) in lib.tracks().iter().enumerate() {
        let found = lib.find_album(&Library::album_key(t));
        assert_eq!(found, lib.album_of_track(i), "{}", t.path);
    }
    // Two songs, in the library or not.
    let of = |aa, album| tr("/x/1.mp3", album, "", aa);
    let same = |a, b| lib.same_album(&of(a, "Alb"), &of(b, "alb"));
    assert!(same("Ann", "ann, Bo") && same("Ann, Bo", "Ann; Cy") && same("Ann", "Ann"));
    assert!(same("Eve, Bo", "Eve, Bo") && !same("Eve, Bo", "Eve"));
    assert!(!same("Bo", "Ann, Bo") && !same("Ann", "Anna, Bo"));
    assert!(!lib.same_album(&of("Ann", "Alb"), &of("Ann, Bo", "Both")));
    assert_eq!(lib.album_for(&of("Ann, Bo", "Alb")), Some(0));
}

/// Two recordings of one title are two albums; and nobody is lost from what
/// an album is shown and found as.
#[test]
fn several_artists_with_the_same_titles() {
    let d = TempDir::new("several_same");
    let song = |file: &str, artist, aa, album, track| {
        let tag = Tag {
            track,
            album_artist: aa,
            ..t(file, artist, album)
        };
        mp3(&d, &format!("m/{file}.mp3"), 0, tag);
    };
    song("A/1", "Bach", "Bach; Gould", "Goldberg", 1);
    song("A/2", "Bach", "Bach; Gould", "Goldberg", 2);
    song("B/1", "Bach", "Bach; Schiff", "Goldberg", 1);
    song("B/2", "Bach", "Bach; Schiff", "Goldberg", 2);
    // One song without the other; and one with a guest.
    song("C/1", "Ann, Bo", "", "Duo", 1);
    song("C/2", "Ann, Bo", "", "Duo", 2);
    song("C/3", "Ann", "", "Duo", 3);
    // Two discs that only their folders number; and an album that is
    // written with its guest.
    song("Z/CD1/1", "Ann", "Ann", "Zoo", 1);
    song("Z/CD1/2", "Ann", "Ann, Bo", "Zoo", 2);
    song("Z/CD2/1", "Ann", "Ann, Bo", "Zoo", 1);
    song("Z/CD2/2", "Ann", "Ann", "Zoo", 2);
    song("Y/1", "Ann feat. Cy", "", "Yes", 1);
    song("Y/2", "Ann, Bo", "", "Yes", 2);
    song("D/1", "Ann, Bo", "", "Both", 1);
    song("D/2", "Ann, Bo feat. Cy", "", "Both", 2);
    let mut lib = Library::new();
    lib.set_folders(vec![d.path("m")]);
    scan_and_apply(&mut lib, None);
    check_consistent(&lib);
    let got: Vec<_> = (lib.albums().iter())
        .map(|a| (a.artist.as_str(), a.title.as_str(), a.tracks.len()))
        .collect();
    assert_eq!(
        got,
        [
            ("Ann", "Duo", 3),
            ("Ann", "Zoo", 4),
            ("Ann feat. Cy", "Yes", 2),
            ("Ann, Bo", "Both", 2),
            ("Bach; Gould", "Goldberg", 2),
            ("Bach; Schiff", "Goldberg", 2),
        ]
    );
    assert_eq!(lib.search_albums("duo bo"), [0]);
    assert_eq!(lib.search_albums("yes bo"), [2]);
    assert_eq!(lib.search_albums("goldberg schiff"), [5]);
}

#[test]
fn disc_folder_names() {
    for n in [
        "CD1",
        "cd 2",
        "Disc 01",
        "DISK-3",
        "CD2 - Bonus",
        "disc.4",
        "Cd_12",
        "disc 1 (live)",
    ] {
        assert!(is_disc_folder(n), "{n}");
    }
    for n in [
        "",
        "CD",
        "Disc",
        "CD 123",
        "CDs",
        "Disco 1",
        "cd1a",
        "Discography",
        "XCD1",
        "CD１",
    ] {
        assert!(!is_disc_folder(n), "{n}");
    }
}

#[test]
fn lexical_parent_and_name() {
    assert_eq!(parent_of("/a/b/c.mp3"), "/a/b");
    assert_eq!(parent_of("C:\\a\\c.mp3"), "C:\\a");
    assert_eq!(parent_of("/c.mp3"), "/");
    assert_eq!(parent_of("c.mp3"), "");
    assert_eq!(parent_of("/a/b//"), "/a");
    assert_eq!(name_of("/a/b/c.mp3"), "c.mp3");
    assert_eq!(name_of("C:\\a\\夜曲.flac"), "夜曲.flac");
    assert_eq!(name_of("/a/b/"), "b");
    assert!(is_cue_file("/m/A.CUE"));
    assert!(!is_cue_file("/m/.cue"));
    assert!(!is_cue_file("/m/a.cue.mp3"));
}

#[test]
fn natural_keys_order_like_natural_compare() {
    let mut v = vec![
        "Track 10",
        "track 2",
        "Track 02",
        "Track 1",
        "a",
        "B",
        "b10",
        "b9",
        "",
        "x0",
        "x00",
        "x",
        "第2集",
        "第10集",
        "Ｔrack 3",
        "あ",
        "ア",
        "林晓雨",
        "Lily",
        "Lion",
        "Lin",
        "西安",
        "先生",
        "李2",
        "李10",
        "1",
        "01",
        "001a",
        "z 1 2",
        "z 1 10",
    ];
    v.sort_by(|a, b| text::natural_compare(a, b));
    for w in v.windows(2) {
        let (ka, kb) = (text::natural_key(w[0]), text::natural_key(w[1]));
        let nat = text::natural_compare(w[0], w[1]);
        assert!(
            ka.cmp(&kb) == nat || (nat.is_eq() && ka <= kb) || nat.is_lt() && ka < kb,
            "{w:?}"
        );
        if nat.is_lt() {
            assert!(ka < kb, "{w:?}");
        }
    }
}

#[test]
fn path_hash_and_equality() {
    assert_eq!(track_hash("/m/a.mp3", 0.0), track_hash("/m/a.mp3", 0.0004));
    assert_ne!(track_hash("/m/a.mp3", 0.0), track_hash("/m/a.mp3", 1.0));
    assert_ne!(track_hash("/m/a.mp3", 0.0), track_hash("/m/b.mp3", 0.0));
    // Every length around the 8-byte word boundary.
    let long = "/音乐/abcdefghijklmnopqrstuvwxyz0123456789";
    let mut hashes = BTreeSet::new();
    for end in (1..=long.len()).filter(|&e| long.is_char_boundary(e)) {
        assert!(hashes.insert(path_hash(&long[..end])));
    }
    assert_eq!(str_hash("abcdefgh12"), str_hash("abcdefgh12"));
    assert_ne!(str_hash("abcdefgh"), str_hash("abcdefgh\0"));
    let windows = cfg!(windows);
    assert_eq!(
        path_equal("C:\\Music\\Été.mp3", "c:/music/ÉTÉ.MP3"),
        windows
    );
    assert_eq!(
        track_hash("C:\\Music\\Été.mp3", 0.0) == track_hash("c:/music/ÉTÉ.MP3", 0.0),
        windows
    );
    assert!(path_equal("/m/a", "/m/a"));
    assert!(!path_equal("/m/a", "/m/b"));
    assert_eq!(to_ms(f64::NAN), 0);
    assert_eq!(to_ms(-1.0), 0);
    assert_eq!(to_ms(1e12), 0);
    assert_eq!(to_ms(1.0005), 1001);
}

// ---------------------------------------------------------------------------
// Empty library
// ---------------------------------------------------------------------------

#[test]
fn empty_library() {
    let d = TempDir::new("empty");
    let mut lib = Library::new();
    assert!(lib.tracks().is_empty());
    assert!(lib.albums().is_empty());
    assert!(!lib.apply_scan_results());
    assert!(!lib.scanning());
    assert_eq!(lib.find_track("/nope.mp3", 0.0), None);
    assert_eq!(lib.find_track("", 0.0), None);
    assert_eq!(lib.find_album("x"), None);
    assert_eq!(lib.album_of_track(0), None);
    assert!(lib.search_tracks("x").is_empty());
    assert!(lib.search_albums("").is_empty());
    assert!(lib.sorted_albums(AlbumSort::Year).is_empty());
    assert_eq!(lib.progress(), Progress::default());
    lib.cancel_scan(); // no scan: no-op
                       // Scanning no folders / a missing folder finishes with nothing.
    lib.set_folders(vec![d.path("does-not-exist"), String::new()]);
    scan_and_apply(&mut lib, None);
    assert!(lib.tracks().is_empty());
    assert_eq!(lib.progress().files_found, 0);
    lib.set_folders(Vec::new());
    scan_and_apply(&mut lib, None);
    assert!(lib.tracks().is_empty());
    assert!(format!("{lib:?}").contains("Library"));
}

// ---------------------------------------------------------------------------
// Scanning
// ---------------------------------------------------------------------------

#[test]
fn scan_groups_albums() {
    let d = TempDir::new("groups");
    let root = make_lib(&d);
    let mut lib = Library::default();
    lib.set_folders(vec![root.clone()]);
    assert_eq!(lib.folders().len(), 1);
    let v0 = lib.version();
    assert!(scan_and_apply(&mut lib, None) >= 1);
    assert!(lib.version() > v0);
    // The .flac image counts once; .txt / .jpg are ignored.
    assert_eq!(lib.progress().files_found, 18);
    assert_eq!(lib.progress().files_done, 18);
    assert_eq!(lib.tracks().len(), 20);
    assert_eq!(lib.albums().len(), 9);
    check_consistent(&lib);
    for t in lib.tracks() {
        assert_eq!(t.state, TrackState::Loaded);
        assert_eq!(t.id, 0);
        assert!(t.duration > 0.5, "{}", t.path);
    }

    let star = album_titled(&lib, "星河集", None);
    assert_eq!(star.artist, "林小舟");
    assert_eq!(star.year, 2001);
    assert_eq!(track_titles(&lib, star), ["晨光", "微风", "夜航"]);
    assert_eq!(star.cover_path, d.path("lib/Lin/星河集/01 晨光.mp3"));
    assert_eq!(star.added, T0 + 100);
    assert!((star.duration - 3.0).abs() < 0.3);

    let comp = album_titled(&lib, "Now Hits 2010", Some(VARIOUS_ARTISTS));
    assert_eq!(comp.tracks.len(), 3);
    assert_eq!(comp.year, 2010); // max
    assert_eq!(track_titles(&lib, comp), ["Song A", "Song B", "Song C"]);
    let other = album_titled(&lib, "Now Hits 2010", Some("Artist A")); // same title, other folder
    assert_eq!(other.tracks.len(), 1);

    let loose = album_titled(&lib, "Loose Songs", None);
    assert_eq!(loose.artist, "");
    assert_eq!(loose.year, 0);
    assert_eq!(
        track_titles(&lib, loose),
        ["song 1.mp3", "song 2.mp3", "song 10.mp3"]
    );
    for &i in &loose.tracks {
        assert!(lib.tracks()[i].title.is_empty());
        assert!(lib.tracks()[i].display_name().starts_with("song"));
    }
    assert!(loose.key.starts_with("folder:"));

    let cue = album_titled(&lib, "雨后集", None);
    assert_eq!(cue.artist, "苏晚晴"); // 2 of 3 tracks
    assert_eq!(cue.year, 1998); // from the FLAC's tags
    assert_eq!(track_titles(&lib, cue), ["初雨", "长街", "归途"]);
    assert!((cue.duration - 3.0).abs() < 0.05);
    let t3 = &lib.tracks()[cue.tracks[2]];
    assert!(t3.cue);
    assert_eq!(t3.artist, "苏晚晴 & 陈墨言");
    assert_eq!(t3.album, "雨后集");
    assert_eq!(t3.track_no, 3);
    assert!((t3.start - 2.0).abs() < 1e-9);
    assert_eq!(t3.end, 0.0);
    assert!((t3.duration - 1.0).abs() < 0.05);
    assert_eq!(t3.sample_rate, 8000);
    assert_eq!(t3.year, 1998);
    let t1 = &lib.tracks()[cue.tracks[0]];
    assert!((t1.end - 1.0).abs() < 1e-9);
    assert_eq!(cue.added, T0 + 800);
    // The FLAC image itself is hidden by its sheet.
    let image = d.path("lib/CueAlbum/album.flac");
    assert_eq!(lib.find_track(&image, 0.0), Some(cue.tracks[0]));
    assert_eq!(lib.find_track(&image, 1.0), Some(cue.tracks[1]));
    assert_eq!(lib.find_track(&image, 0.5), None);

    let boxed = album_titled(&lib, "Lantern Box", None);
    assert_eq!(boxed.artist, "Iris Vale");
    assert_eq!(
        track_titles(&lib, boxed),
        ["Box One", "Box Two", "Box Three"]
    );
    assert_eq!(lib.tracks()[boxed.tracks[2]].disc_no, 2);
    assert_eq!(boxed.year, 2015);
    assert_eq!(boxed.added, T0 + 900); // newest file

    let live = album_titled(&lib, "Live 2005", None);
    assert_eq!(live.artist, "Band");
    assert_eq!(track_titles(&lib, live), ["Opener", "Encore"]); // disc order

    assert_eq!(album_titled(&lib, "桜道", None).artist, "はるかぜ楽団");
    assert_eq!(album_titled(&lib, "봄", None).artist, "하늘빛");

    // Lookups.
    let i = lib
        .find_track(&d.path("lib/Lin/星河集/02 微风.mp3"), 0.0)
        .expect("track");
    assert_eq!(lib.tracks()[i].title, "微风");
    let other_spelling = format!("{root}/Lin/./星河集/../星河集/02 微风.mp3");
    assert_eq!(lib.find_track(&other_spelling, 0.0), Some(i));
    assert_eq!(
        lib.find_track(&d.path("lib/Lin/星河集/cover.jpg"), 0.0),
        None
    );
    assert_eq!(lib.find_album("no such key"), None);
    if cfg!(windows) {
        // Letter case does not matter on Windows.
        assert_eq!(lib.find_track(&other_spelling.to_uppercase(), 0.0), Some(i));
    }
}

#[test]
fn sorts_and_search() {
    let d = TempDir::new("sorts");
    let mut lib = Library::new();
    lib.set_folders(vec![make_lib(&d)]);
    scan_and_apply(&mut lib, None);
    let titles = |s| album_titles(&lib, &lib.sorted_albums(s));
    assert_eq!(
        titles(AlbumSort::Artist),
        "Loose Songs | Now Hits 2010/Artist A | Live 2005 | Lantern Box | \
         星河集 | 雨后集 | Now Hits 2010/Various Artists | 桜道 | 봄"
    );
    assert_eq!(
        titles(AlbumSort::Year),
        "Lantern Box | 봄 | Now Hits 2010/Various Artists | Now Hits 2010/Artist A | 桜道 | \
         Live 2005 | 星河集 | 雨后集 | Loose Songs"
    );
    assert_eq!(
        titles(AlbumSort::RecentlyAdded),
        "Lantern Box | 雨后集 | Now Hits 2010/Various Artists | 봄 | 桜道 | Live 2005 | \
         Loose Songs | Now Hits 2010/Artist A | 星河集"
    );
    let by_title = lib.sorted_albums(AlbumSort::Title);
    assert_eq!(
        album_titles(&lib, &by_title[..5]),
        "Lantern Box | Live 2005 | Loose Songs | Now Hits 2010/Artist A | \
         Now Hits 2010/Various Artists"
    );
    assert_eq!(by_title.len(), 9);

    let titles_of = |idx: Vec<usize>| -> BTreeSet<String> {
        idx.into_iter()
            .map(|i| title_or_name(&lib.tracks()[i]))
            .collect()
    };
    let set = |v: &[&str]| -> BTreeSet<String> { v.iter().map(|s| s.to_string()).collect() };
    assert_eq!(lib.search_tracks("").len(), lib.tracks().len());
    assert_eq!(lib.search_tracks("   ").len(), lib.tracks().len());
    assert_eq!(lib.search_tracks("\u{3000}\t").len(), lib.tracks().len());
    assert_eq!(
        titles_of(lib.search_tracks("林小舟")),
        set(&["晨光", "微风", "夜航"])
    );
    assert_eq!(titles_of(lib.search_tracks("林小舟 微风")), set(&["微风"]));
    assert_eq!(
        titles_of(lib.search_tracks("林小舟\u{3000}微风")),
        set(&["微风"])
    ); // ideographic space
    assert_eq!(titles_of(lib.search_tracks("さくら")), set(&["サクラ"])); // kana folding
    assert_eq!(titles_of(lib.search_tracks("ｻｸﾗ")), set(&["サクラ"])); // halfwidth
    assert_eq!(
        titles_of(lib.search_tracks("SONG 1.MP3")),
        set(&["song 1.mp3"])
    ); // file name
    assert_eq!(titles_of(lib.search_tracks("song c")), set(&["Song C"]));
    assert_eq!(titles_of(lib.search_tracks("other")), set(&["Other A"]));
    assert_eq!(
        titles_of(lib.search_tracks("vale box")),
        set(&["Box One", "Box Two", "Box Three"])
    );
    assert_eq!(titles_of(lib.search_tracks("ＶＡＬＥ ｂｏｘ")).len(), 3); // fullwidth
    assert_eq!(
        titles_of(lib.search_tracks("陈墨言")),
        set(&["微风", "归途"])
    );
    assert_eq!(titles_of(lib.search_tracks("노래")), set(&["봄날의 노래"]));
    assert!(lib.search_tracks("zzz").is_empty());
    assert!(lib.search_tracks("林小舟 zzz").is_empty());
    // Results come in snapshot order.
    let all = lib.search_tracks("mp3");
    assert!(all.windows(2).all(|w| w[0] < w[1]));

    let albums_of = |idx: Vec<usize>| -> BTreeSet<String> {
        idx.into_iter()
            .map(|i| format!("{}/{}", lib.albums()[i].title, lib.albums()[i].artist))
            .collect()
    };
    assert_eq!(lib.search_albums("").len(), lib.albums().len());
    assert_eq!(
        albums_of(lib.search_albums("hits")),
        set(&["Now Hits 2010/Artist A", "Now Hits 2010/Various Artists"])
    );
    assert_eq!(
        albums_of(lib.search_albums("初雨")),
        set(&["雨后集/苏晚晴"])
    ); // track title
    assert_eq!(
        albums_of(lib.search_albums("various")),
        set(&["Now Hits 2010/Various Artists"])
    );
    assert_eq!(
        albums_of(lib.search_albums("苏晚晴 长街")),
        set(&["雨后集/苏晚晴"])
    );
    assert_eq!(
        albums_of(lib.search_albums("loose")),
        set(&["Loose Songs/"])
    );
    assert_eq!(albums_of(lib.search_albums("봄날")), set(&["봄/하늘빛"]));
    assert!(lib.search_albums("nothing here").is_empty());
}

#[test]
fn search_follows_snapshot_changes() {
    let d = TempDir::new("search_change");
    mp3(&d, "a/x.mp3", 1, t("Alpha", "Ann", "First"));
    let mut lib = Library::new();
    lib.set_folders(vec![d.path("a")]);
    scan_and_apply(&mut lib, None);
    assert_eq!(lib.search_tracks("alpha").len(), 1);
    assert_eq!(lib.search_albums("first").len(), 1);
    assert!(lib.search_tracks("beta").is_empty());
    mp3(&d, "a/y.mp3", 2, t("Beta", "Ann", "Second"));
    scan_and_apply(&mut lib, None);
    assert_eq!(lib.search_tracks("beta").len(), 1);
    assert_eq!(lib.search_albums("second").len(), 1);
    assert_eq!(lib.search_tracks("ann").len(), 2);
}

#[test]
fn incremental_rescan() {
    let d = TempDir::new("inc");
    let dir = d.path("inc");
    let old_p = mp3(&d, "inc/old.mp3", 0, t("Old Title", "", "Inc"));
    let src_p = mp3(&d, "inc/new_src.mp3", 0, t("New Title", "", "Inc"));
    let (s1, s2) = (
        paths::file_stat(&old_p).unwrap(),
        paths::file_stat(&src_p).unwrap(),
    );
    assert_eq!(s1, s2); // the cache-hit check below relies on equal size and mtime

    let cache = Arc::new(TagCache::new());
    let mut lib = Library::new();
    lib.set_folders(vec![dir.clone()]);
    scan_and_apply(&mut lib, Some(&cache));
    assert_eq!(lib.tracks().len(), 2);
    assert_eq!(cache.len(), 2);
    let i = lib.find_track(&old_p, 0.0).expect("old");
    assert_eq!(lib.tracks()[i].title, "Old Title");

    // Nothing changed: no snapshot change.
    let v = lib.version();
    scan_and_apply(&mut lib, Some(&cache));
    assert_eq!(lib.version(), v);

    // Same size + mtime but other content: the cache answers, the file is not
    // read again (the title stays).
    fs::copy(&src_p, &old_p).unwrap();
    set_mtime(&old_p, mtime_of(&src_p));
    assert_eq!(mtime_of(&old_p), T0);
    scan_and_apply(&mut lib, Some(&cache));
    let i = lib.find_track(&old_p, 0.0).expect("old");
    assert_eq!(lib.tracks()[i].title, "Old Title");
    assert_eq!(lib.version(), v);

    // A newer mtime: read again.
    set_mtime(&old_p, T0 + 10);
    scan_and_apply(&mut lib, Some(&cache));
    let i = lib.find_track(&old_p, 0.0).expect("old");
    assert_eq!(lib.tracks()[i].title, "New Title");
    assert!(lib.version() > v);
    let a = &lib.albums()[lib.album_of_track(i).unwrap()];
    assert_eq!(a.added, T0 + 10);

    // Removal and addition between scans.
    let added = paths::join(&dir, "added.mp3");
    fs::copy(&src_p, &added).unwrap();
    fs::remove_file(&src_p).unwrap();
    let v = lib.version();
    scan_and_apply(&mut lib, Some(&cache));
    assert!(lib.version() > v);
    assert_eq!(lib.tracks().len(), 2);
    assert_eq!(lib.find_track(&src_p, 0.0), None);
    assert!(lib.find_track(&added, 0.0).is_some());
    check_consistent(&lib);

    // Folders changed: tracks outside them go at the end of the next scan.
    lib.set_folders(vec![d.path("empty-dir-that-does-not-exist")]);
    scan_and_apply(&mut lib, Some(&cache));
    assert!(lib.tracks().is_empty());
    assert!(lib.albums().is_empty());
}

#[test]
fn cue_sheet_edit_rescan() {
    let d = TempDir::new("cue_edit");
    let flac = copy_fixture(&d, "library/image3s.flac", "album.flac", 0);
    let cue_path = d.path("album.cue");
    let write_cue = |second_title: &str, mtime: i64| {
        let c = format!(
            "TITLE \"Edit\"\nFILE \"album.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"One\"\n    \
             INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"{second_title}\"\n    INDEX 01 00:01:00\n"
        );
        paths::write_file_atomic(&cue_path, c.as_bytes()).unwrap();
        set_mtime(&cue_path, mtime_of(&flac) + mtime);
    };
    write_cue("Two", 1);
    let cache = Arc::new(TagCache::new());
    let mut lib = Library::new();
    lib.set_folders(vec![d.0.clone()]);
    scan_and_apply(&mut lib, Some(&cache));
    assert_eq!(lib.tracks().len(), 2);
    let i = lib.find_track(&flac, 1.0).expect("track 2");
    assert_eq!(lib.tracks()[i].title, "Two");
    // Unchanged: nothing published, nothing changes.
    let v = lib.version();
    scan_and_apply(&mut lib, Some(&cache));
    assert_eq!(lib.version(), v);
    // Edited sheet (newer mtime): its tracks are published again.
    write_cue("Zwei", 5);
    scan_and_apply(&mut lib, Some(&cache));
    assert!(lib.version() > v);
    let i = lib.find_track(&flac, 1.0).expect("track 2");
    assert_eq!(lib.tracks()[i].title, "Zwei");
    assert_eq!(lib.albums()[0].added, mtime_of(&flac) + 5);
    // A sheet older than its audio: the tracks carry the audio file's mtime.
    write_cue("Zwei", -5);
    scan_and_apply(&mut lib, Some(&cache));
    assert_eq!(lib.tracks().len(), 2);
    assert_eq!(lib.albums()[0].added, mtime_of(&flac));
    // Sheet deleted: the audio file becomes a plain track again (same path,
    // start 0 and mtime as the first sub-track, which must not count as
    // unchanged).
    fs::remove_file(&cue_path).unwrap();
    scan_and_apply(&mut lib, Some(&cache));
    assert_eq!(lib.tracks().len(), 1);
    let i = lib.find_track(&flac, 0.0).expect("plain");
    assert!(!lib.tracks()[i].cue);
    assert_eq!(lib.find_track(&flac, 1.0), None);
    check_consistent(&lib);
}

#[test]
fn cue_rem_date_fills_year() {
    let d = TempDir::new("cue_year");
    // The image is tagged DATE=1998; the sheet's REM DATE wins, a track's
    // own REM DATE wins over the disc's.
    copy_fixture(&d, "library/image3s.flac", "a/album.flac", 0);
    d.write(
        "a/album.cue",
        b"REM GENRE Folk\nREM DATE \"2003-04-05\"\nTITLE \"Dated\"\nFILE \"album.flac\" WAVE\n\
          TRACK 01 AUDIO\n TITLE \"One\"\n INDEX 01 00:00:00\n\
          TRACK 02 AUDIO\n TITLE \"Two\"\n REM DATE 2004\n INDEX 01 00:01:00\n",
    );
    // A sheet without a usable REM DATE falls back to the image's tag.
    copy_fixture(&d, "library/image3s.flac", "b/album.flac", 0);
    d.write(
        "b/album.cue",
        b"REM DATE 98\nTITLE \"Undated\"\nFILE \"album.flac\" WAVE\nTRACK 01 AUDIO\n INDEX 01 00:00:00\n",
    );
    let mut lib = Library::new();
    lib.set_folders(vec![d.0.clone()]);
    scan_and_apply(&mut lib, None);
    let dated = album_titled(&lib, "Dated", None);
    let years: Vec<i32> = dated.tracks.iter().map(|&i| lib.tracks()[i].year).collect();
    assert_eq!(years, [2003, 2004]);
    assert_eq!(dated.year, 2004);
    let undated = album_titled(&lib, "Undated", None);
    assert_eq!(undated.year, 1998);
    assert_eq!(lib.tracks()[undated.tracks[0]].title, "Track 01");

    // The parser itself.
    let v = playlist_io::parse_cue(
        "REM DATE 1999/12\nFILE a.wav WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\nTRACK 02 AUDIO\n\
         REM DATE 0000\nINDEX 01 00:01:00\n",
        "/nonexistent_wp_dir/s.cue",
    );
    assert_eq!(v.iter().map(|e| e.year).collect::<Vec<_>>(), [1999, 1999]);
    assert_eq!(v[0].to_track().year, 1999);
}

#[test]
fn cue_sheet_rules() {
    let d = TempDir::new("cue_rules");
    let s1 = copy_fixture(&d, "library/box_d1_t1.flac", "x/one.flac", 0);
    copy_fixture(&d, "library/box_d1_t2.flac", "x/two.flac", 0);
    let cue = |file: &str, title: &str| {
        format!("TITLE \"{title}\"\nFILE \"{file}\" WAVE\nTRACK 01 AUDIO\nTITLE \"{title} 1\"\nINDEX 01 00:00:00\n")
    };
    // Two sheets over the same file: the first (natural order) wins.
    d.write("x/a.cue", cue("one.flac", "Sheet A").as_bytes());
    d.write("x/b.cue", cue("one.flac", "Sheet B").as_bytes());
    // A sheet whose audio is missing is ignored.
    d.write("x/c.cue", cue("missing.flac", "Sheet C").as_bytes());
    // A sheet in another folder hides the audio it references there.
    d.write("y/remote.cue", cue("../x/two.flac", "Remote").as_bytes());
    // Garbage sheet.
    d.write("x/z.cue", b"\x00\xFF\xFE garbage");
    let mut lib = Library::new();
    lib.set_folders(vec![d.0.clone()]);
    scan_and_apply(&mut lib, None);
    let titles: BTreeSet<String> = lib.tracks().iter().map(title_or_name).collect();
    assert_eq!(
        titles,
        ["Sheet A 1", "Remote 1"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    );
    assert_eq!(lib.progress().files_found, 2);
    assert!(lib.tracks()[lib.find_track(&s1, 0.0).unwrap()].cue);
    check_consistent(&lib);
}

#[test]
fn overlapping_folders_are_listed_once() {
    let d = TempDir::new("overlap");
    let root = make_lib(&d);
    let mut lib = Library::new();
    lib.set_folders(vec![
        format!("{root}/Lin"),
        root.clone(),
        format!("{root}/Box/"),
        format!("{root}/Box/CD1"),
    ]);
    scan_and_apply(&mut lib, None);
    assert_eq!(lib.progress().files_found, 18);
    assert_eq!(lib.tracks().len(), 20);
    assert_eq!(lib.albums().len(), 9);
    check_consistent(&lib);
}

#[test]
fn unreadable_audio_is_listed_and_cached() {
    let d = TempDir::new("unreadable");
    let junk = d.write("a/junk.mp3", b"this is not audio at all");
    set_mtime(&junk, T0);
    mp3(&d, "a/ok.mp3", 0, t("Fine", "Ann", "Album"));
    let cache = Arc::new(TagCache::new());
    let mut lib = Library::new();
    lib.set_folders(vec![d.path("a")]);
    scan_and_apply(&mut lib, Some(&cache));
    assert_eq!(lib.tracks().len(), 2);
    let i = lib.find_track(&junk, 0.0).expect("junk listed");
    assert_eq!(lib.tracks()[i].display_name(), "junk");
    assert_eq!(lib.tracks()[i].duration, 0.0);
    assert_eq!(
        cache.lookup(&junk, paths::file_stat(&junk).unwrap()),
        Some(None)
    );
    let v = lib.version();
    scan_and_apply(&mut lib, Some(&cache));
    assert_eq!(lib.version(), v); // cached as unreadable: unchanged
}

#[test]
fn album_artist_majority_and_various() {
    let d = TempDir::new("majority");
    // 2 of 3 with an artist share it (spellings that fold alike merge; the
    // first spelling wins).
    mp3(
        &d,
        "m/A/1.mp3",
        0,
        Tag {
            track: 1,
            ..t("1", "Ann Lee", "Alb")
        },
    );
    mp3(
        &d,
        "m/A/2.mp3",
        0,
        Tag {
            track: 2,
            ..t("2", "ANN LEE ", "Alb")
        },
    );
    mp3(
        &d,
        "m/A/3.mp3",
        0,
        Tag {
            track: 3,
            ..t("3", "Bo", "Alb")
        },
    );
    mp3(
        &d,
        "m/A/4.mp3",
        0,
        Tag {
            track: 4,
            ..t("4", "", "Alb")
        },
    );
    // Exactly half: various.
    mp3(&d, "m/B/1.mp3", 0, t("1", "Ann", "Half"));
    mp3(&d, "m/B/2.mp3", 0, t("2", "Bo", "Half"));
    // No artist at all: "".
    mp3(&d, "m/C/1.mp3", 0, t("1", "", "Nobody"));
    // An album artist anywhere in the album wins; the first one in album order.
    mp3(
        &d,
        "m/D/1.mp3",
        0,
        Tag {
            track: 1,
            album_artist: " Duo ",
            ..t("1", "X", "Dual")
        },
    );
    mp3(
        &d,
        "m/D/2.mp3",
        0,
        Tag {
            track: 2,
            album_artist: "DUO",
            ..t("2", "Y", "Dual")
        },
    );
    let mut lib = Library::new();
    lib.set_folders(vec![d.path("m")]);
    scan_and_apply(&mut lib, None);
    assert_eq!(album_titled(&lib, "Alb", None).artist, "Ann Lee");
    assert_eq!(album_titled(&lib, "Half", None).artist, VARIOUS_ARTISTS);
    assert_eq!(album_titled(&lib, "Nobody", None).artist, "");
    let dual = album_titled(&lib, "Dual", None);
    assert_eq!(dual.artist, "Duo");
    assert_eq!(dual.tracks.len(), 2); // album artists that fold alike: one album
    check_consistent(&lib);
}

#[test]
fn progressive_batches_and_cancel() {
    let d = TempDir::new("many");
    for i in 0..300 {
        d.write(&format!("many/sub/f{i:03}.mp3"), base_mp3());
    }
    let mut lib = Library::new();
    lib.set_folders(vec![d.path("many")]);
    // Full scan: more than one batch, notify coalesced (at most once per
    // apply_scan_results() call).
    {
        let notifies = Arc::new(AtomicUsize::new(0));
        let n = Arc::clone(&notifies);
        lib.start_scan(
            None,
            Some(Box::new(move || {
                n.fetch_add(1, AtomicOrdering::SeqCst);
            })),
        );
        assert!(wait_until(|| !lib.scanning()));
        assert_eq!(notifies.load(AtomicOrdering::SeqCst), 1); // nothing applied meanwhile
        assert!(lib.pending.lock().unwrap().len() >= 3); // 250 + 50 + finish
        assert!(lib.apply_scan_results());
        assert!(!lib.apply_scan_results()); // nothing pending
        assert_eq!(lib.tracks().len(), 300);
    }

    // Cancel mid-scan: the notify of the first batch holds the worker while
    // the test cancels; the scan stops before the next file.
    let gone = d.path("many/sub/f150.mp3");
    fs::remove_file(&gone).unwrap();
    let first = Arc::new(AtomicBool::new(false));
    let f = Arc::clone(&first);
    lib.start_scan(
        None,
        Some(Box::new(move || {
            if !f.swap(true, AtomicOrdering::SeqCst) {
                thread::sleep(Duration::from_millis(200));
            }
        })),
    );
    assert!(wait_until(|| first.load(AtomicOrdering::SeqCst)));
    assert!(lib.scanning());
    let t0 = Instant::now();
    lib.cancel_scan();
    let cancel_ms = ms_since(t0);
    assert!(cancel_ms < 1000.0, "{cancel_ms} ms");
    assert!(!lib.scanning());
    let p = lib.progress();
    assert!(!p.finished);
    assert_eq!(p.files_found, 299);
    assert!(p.files_done < p.files_found);
    lib.apply_scan_results();
    assert_eq!(lib.tracks().len(), 300); // cancelled: nothing removed
    assert!(lib.find_track(&gone, 0.0).is_some());

    // Restart twice in a row; the second scan completes and removes the file.
    lib.start_scan(None, None);
    lib.start_scan(None, None);
    assert!(wait_until(|| !lib.scanning()));
    lib.apply_scan_results();
    assert!(lib.progress().finished);
    assert_eq!(lib.tracks().len(), 299);
    assert_eq!(lib.find_track(&gone, 0.0), None);
    check_consistent(&lib);

    // Dropping a library while it scans cancels and joins promptly.
    {
        let mut l2 = Library::new();
        l2.set_folders(vec![d.path("many")]);
        l2.start_scan(None, None);
        let t1 = Instant::now();
        drop(l2);
        assert!(ms_since(t1) < 1000.0);
    }
}

#[test]
fn thread_init_runs_on_every_scan_thread_and_panics_are_contained() {
    let d = TempDir::new("init");
    mp3(&d, "a/x.mp3", 0, t("X", "Ann", "Alb"));
    let inits = Arc::new(Mutex::new(Vec::new()));
    let i2 = Arc::clone(&inits);
    let mut lib = Library::with_thread_init(move || {
        i2.lock()
            .unwrap()
            .push(thread::current().name().map(str::to_owned));
        panic!("a failing init must not stop the scan");
    });
    lib.set_folders(vec![d.path("a")]);
    lib.start_scan(None, Some(Box::new(|| panic!("a failing notify neither"))));
    assert!(wait_until(|| !lib.scanning()));
    assert!(lib.apply_scan_results());
    assert!(lib.progress().finished);
    assert_eq!(lib.tracks().len(), 1);
    scan_and_apply(&mut lib, None);
    let inits = inits.lock().unwrap();
    assert_eq!(inits.len(), 2);
    assert!(inits
        .iter()
        .all(|n| n.as_deref() == Some("wp-library-scan")));
}

#[cfg(unix)]
#[test]
fn walk_skips_links_to_folders_and_non_unicode_names() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let d = TempDir::new("links");
    mp3(&d, "m/a/x.mp3", 0, t("X", "Ann", "Alb"));
    std::os::unix::fs::symlink(d.path("m"), d.path("m/a/loop")).unwrap();
    std::os::unix::fs::symlink(d.path("m/a/x.mp3"), d.path("m/a/link.mp3")).unwrap();
    std::os::unix::fs::symlink(d.path("m/nowhere.mp3"), d.path("m/a/dangling.mp3")).unwrap();
    let bad = Path::new(&d.path("m/a")).join(OsStr::from_bytes(b"bad\xFF.mp3"));
    let wrote = fs::write(bad, base_mp3());
    // (A Mac's disk refuses such a name.)
    assert!(wrote.is_ok() || cfg!(target_os = "macos"));
    let mut lib = Library::new();
    lib.set_folders(vec![d.path("m")]);
    scan_and_apply(&mut lib, None);
    let names: BTreeSet<&str> = lib.tracks().iter().map(|t| name_of(&t.path)).collect();
    assert_eq!(names, ["link.mp3", "x.mp3"].into_iter().collect());
}

#[test]
fn walk_matches_list_files() {
    let d = TempDir::new("walk");
    let root = make_lib(&d);
    d.write("lib/Lin/星河集/Sub 10/z.mp3", base_mp3());
    d.write("lib/Lin/星河集/Sub 9/z.MP3", base_mp3());
    let expected = paths::list_files(&root, true, |p| is_cue_file(p) || is_supported_audio(p));
    let mut got = Vec::new();
    let state = ScanState::default();
    walk(&root, &state, &mut HashSet::new(), |files| {
        got.extend(files);
        Ok(())
    })
    .ok()
    .unwrap();
    assert_eq!(got, expected);
    // Cancelled: stops at once.
    state.cancel.store(true, AtomicOrdering::SeqCst);
    assert!(walk(&root, &state, &mut HashSet::new(), |_| Ok(())).is_err());
}

// ---------------------------------------------------------------------------
// Index
// ---------------------------------------------------------------------------

#[test]
fn index_round_trip() {
    let d = TempDir::new("index");
    let root = make_lib(&d);
    let file = d.path(INDEX_FILE_NAME);
    let mut lib = Library::new();
    lib.set_folders(vec![root.clone()]);
    scan_and_apply(&mut lib, None);
    lib.save_index(&file).unwrap();
    assert!(!paths::exists(&format!("{file}.tmp")));

    let mut b = Library::new();
    b.load_index(&file).unwrap();
    assert!(b.version() > 0);
    assert_eq!(b.tracks().len(), lib.tracks().len());
    assert_eq!(b.albums().len(), lib.albums().len());
    for (x, y) in lib.tracks().iter().zip(b.tracks()) {
        assert_eq!(x.path, y.path);
        assert_eq!(x.title, y.title);
        assert_eq!(x.artist, y.artist);
        assert_eq!(x.album, y.album);
        assert_eq!(x.album_artist, y.album_artist);
        assert_eq!(x.year, y.year);
        assert_eq!(x.disc_no, y.disc_no);
        assert_eq!(x.track_no, y.track_no);
        assert!((x.duration - y.duration).abs() < 0.001);
        assert_eq!(x.cue, y.cue);
        assert!((x.start - y.start).abs() < 0.001);
        assert!((x.end - y.end).abs() < 0.001);
        assert_eq!(x.bitrate, y.bitrate);
        assert_eq!(x.sample_rate, y.sample_rate);
        assert_eq!(x.channels, y.channels);
        assert_eq!(y.state, TrackState::Loaded);
    }
    for (x, y) in lib.albums().iter().zip(b.albums()) {
        assert_eq!(x.key, y.key);
        assert_eq!(x.title, y.title);
        assert_eq!(x.artist, y.artist);
        assert_eq!(x.year, y.year);
        assert_eq!(x.added, y.added);
        assert_eq!(x.tracks, y.tracks);
        assert_eq!(x.cover_path, y.cover_path);
    }
    check_consistent(&b);

    // A scan over a loaded index changes nothing.
    b.set_folders(vec![root]);
    let v = b.version();
    scan_and_apply(&mut b, None);
    assert_eq!(b.version(), v);

    // Text that needs escaping survives.
    let mut c = Library::new();
    c.tracks.push(TrackInfo {
        path: "/m/tab\there\\back\nline\r.mp3".into(),
        title: "a\tb\\c\nd\re".into(),
        state: TrackState::Loaded,
        ..TrackInfo::default()
    });
    c.meta.push(Meta::new(
        &c.tracks[0],
        -5,
        track_hash(&c.tracks[0].path, 0.0),
    ));
    c.rebuild_albums();
    c.save_index(&file).unwrap();
    let mut e = Library::new();
    e.load_index(&file).unwrap();
    assert_eq!(e.tracks(), c.tracks());
    assert_eq!(e.albums()[0].added, -5);
}

#[test]
fn index_tolerates_corruption() {
    let d = TempDir::new("index_bad");
    let file = d.path("library.rs.idx");
    let mut lib = Library::new();
    assert!(lib.load_index(&file).is_err()); // missing
    for bad in [
        &b"WPLIBINDEX 1\n"[..], // the C++ app's format
        b"WPLIBINDEX-RS 0\n",
        b"WPLIBINDEX-RS 10\n",
        b"\x89PNG\r\n\x1A\n\0\0",
        b"",
    ] {
        paths::write_file_atomic(&file, bad).unwrap();
        assert_eq!(
            lib.load_index(&file).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
    assert_eq!(lib.version(), 0);

    let good = "\t1000\t0\t0\t0\t标题\t歌手\t专辑\t群星\t2004\t1\t2\t180500\t320\t44100\t2\n";
    let mut s: Vec<u8> = b"WPLIBINDEX-RS 1\r\n".to_vec();
    let mut add = |line: &str| s.extend_from_slice(line.as_bytes());
    add(&format!("/m/a\\tb.mp3{good}"));
    add("/m/few.mp3\t1\t0\n");
    add(&format!("/m/many.mp3{}\textra\n", &good[..good.len() - 1]));
    add("/m/badnum.mp3\t1x\t0\t0\t0\tt\ta\tal\taa\t1\t1\t1\t1\t1\t1\t1\n");
    add("/m/plus.mp3\t+1\t0\t0\t0\tt\ta\tal\taa\t1\t1\t1\t1\t1\t1\t1\n");
    add("/m/badcue.mp3\t1\t2\t0\t0\tt\ta\tal\taa\t1\t1\t1\t1\t1\t1\t1\n");
    add("/m/neg.mp3\t1\t0\t0\t0\tt\ta\tal\taa\t-1\t1\t1\t1\t1\t1\t1\n");
    add("/m/huge.mp3\t1\t0\t0\t0\tt\ta\tal\taa\t1\t1\t1\t9999999999999\t1\t1\t1\n");
    add("/m/badesc.mp3\t1\t0\t0\t0\tt\\q\ta\tal\taa\t1\t1\t1\t1\t1\t1\t1\n");
    s.extend_from_slice(b"/m/badutf8.mp3\t1\t0\t0\t0\tt\xFF\ta\tal\taa\t1\t1\t1\t1\t1\t1\t1\n");
    let mut add = |line: &str| s.extend_from_slice(line.as_bytes());
    add("\t1\t0\t0\t0\tt\ta\tal\taa\t1\t1\t1\t1\t1\t1\t1\n"); // empty path
    add(&format!("/m/a\\tb.mp3{good}")); // duplicate
    add("/m/img.flac\t5\t1\t60000\t120000\tCue\tP\tAl\t\t0\t0\t2\t60000\t900\t44100\t2\r\n");
    add("\n");
    add("/m/truncated.mp3\t1\t0\t0");
    paths::write_file_atomic(&file, &s).unwrap();
    lib.load_index(&file).unwrap();
    assert_eq!(lib.tracks().len(), 2);
    let a = lib.find_track("/m/a\tb.mp3", 0.0).expect("a");
    let t = &lib.tracks()[a];
    assert_eq!(t.title, "标题");
    assert_eq!(t.album_artist, "群星");
    assert_eq!(t.year, 2004);
    assert_eq!(t.disc_no, 1);
    assert_eq!(t.track_no, 2);
    assert!((t.duration - 180.5).abs() < 1e-9);
    assert_eq!(lib.albums()[lib.album_of_track(a).unwrap()].added, 1000);
    let c = lib.find_track("/m/img.flac", 60.0).expect("cue");
    assert!(lib.tracks()[c].cue);
    assert!((lib.tracks()[c].end - 120.0).abs() < 1e-9);
    assert_eq!(lib.find_track("/m/truncated.mp3", 0.0), None);
    check_consistent(&lib);
    // A failed load keeps the snapshot.
    assert!(lib.load_index(&d.path("missing.idx")).is_err());
    assert_eq!(lib.tracks().len(), 2);
    // Saving into a missing folder fails and leaves nothing behind.
    let nowhere = d.path("no/such/dir/library.rs.idx");
    assert!(lib.save_index(&nowhere).is_err());
    assert!(!paths::exists(&nowhere));
}

// ---------------------------------------------------------------------------
// 20k tracks: empty files + a pre-filled tag cache (no media needed)
// ---------------------------------------------------------------------------

#[test]
fn perf_20k_tracks() {
    // 5k plain files (500 albums) + 1500 CUE sheets of 10 tracks each over
    // empty .flac files (1500 albums): 20k tracks from 8k files. Tags come
    // from a pre-filled cache keyed by the files' real size and mtime.
    let d = TempDir::new("perf");
    let root = d.path("perf");
    let cache = Arc::new(TagCache::new());
    let t0 = Instant::now();
    let cache_it =
        |p: &str, r: &TagFields| cache.store(p, paths::file_stat(p).expect("stat"), Some(r));
    let base = TagFields {
        disc_no: 1,
        bitrate: 320,
        sample_rate: 44100,
        channels: 2,
        ..TagFields::default()
    };
    for dn in 0..100 {
        let dir = paths::join(&root, &format!("Artist {dn}"));
        let cdir = paths::join(&root, &format!("CUE {dn}"));
        paths::create_dirs(&dir).unwrap();
        paths::create_dirs(&cdir).unwrap();
        for j in 0..5 {
            let a = dn * 5 + j;
            for k in 0..10 {
                let p = paths::join(&dir, &format!("专辑 {a} - {}.mp3", k + 1));
                fs::write(&p, b"").unwrap();
                let r = TagFields {
                    title: format!("歌曲 {a}-{k}"),
                    artist: format!("Artist {dn}{}", if k == 3 { " feat. Guest" } else { "" }),
                    album: format!("专辑 {a}"),
                    album_artist: if a % 2 == 1 {
                        format!("Artist {dn}")
                    } else {
                        String::new()
                    },
                    year: 1980 + a % 40,
                    track_no: k + 1,
                    duration: f64::from(200 + k),
                    ..base.clone()
                };
                cache_it(&p, &r);
            }
        }
        for j in 0..15 {
            let a = 500 + dn * 15 + j;
            let img = paths::join(&cdir, &format!("img {a}.flac"));
            fs::write(&img, b"").unwrap();
            let mut cue = format!(
                "PERFORMER \"Cue Artist {dn}\"\nTITLE \"Cue Album {a}\"\nFILE \"img {a}.flac\" WAVE\n"
            );
            for k in 0..10 {
                let _ = write!(
                    cue,
                    "  TRACK {:02} AUDIO\n    TITLE \"Part {}\"\n    INDEX 01 {:02}:00:00\n",
                    k + 1,
                    k + 1,
                    k * 3
                );
            }
            fs::write(paths::join(&cdir, &format!("img {a}.cue")), cue).unwrap();
            let r = TagFields {
                album_artist: if a % 2 == 1 {
                    format!("Cue Artist {dn}")
                } else {
                    String::new()
                },
                year: 2000 + a % 20,
                duration: 1800.0,
                ..base.clone()
            };
            cache_it(&img, &r);
        }
    }
    const ALBUMS: usize = 2000;
    const PER_ALBUM: usize = 10;
    let gen_ms = ms_since(t0);

    let mut lib = Library::new();
    lib.set_folders(vec![root]);
    let t0 = Instant::now();
    lib.start_scan(Some(Arc::clone(&cache)), None);
    assert!(wait_until(|| !lib.scanning()));
    let scan_ms = ms_since(t0);
    let t0 = Instant::now();
    assert!(lib.apply_scan_results());
    let merge_ms = ms_since(t0);
    assert_eq!(lib.tracks().len(), ALBUMS * PER_ALBUM);
    assert_eq!(lib.albums().len(), ALBUMS);
    check_consistent(&lib);

    // Rescan with nothing changed: merge without rebuild.
    lib.start_scan(Some(Arc::clone(&cache)), None);
    assert!(wait_until(|| !lib.scanning()));
    let v = lib.version();
    let t0 = Instant::now();
    assert!(!lib.apply_scan_results());
    let nochange_ms = ms_since(t0);
    assert_eq!(lib.version(), v);

    let t0 = Instant::now();
    let found = lib.search_tracks("feat 专辑 1");
    let search1_ms = ms_since(t0);
    let t0 = Instant::now();
    let found2 = lib.search_tracks("guest");
    let search2_ms = ms_since(t0);
    assert!(!found.is_empty());
    assert_eq!(found2.len(), 500);
    let t0 = Instant::now();
    for s in [
        AlbumSort::Artist,
        AlbumSort::Title,
        AlbumSort::Year,
        AlbumSort::RecentlyAdded,
    ] {
        assert_eq!(lib.sorted_albums(s).len(), ALBUMS);
    }
    let sort_ms = ms_since(t0);

    let idx = d.path(INDEX_FILE_NAME);
    let t0 = Instant::now();
    lib.save_index(&idx).unwrap();
    let save_ms = ms_since(t0);
    let mut b = Library::new();
    let t0 = Instant::now();
    b.load_index(&idx).unwrap();
    let load_ms = ms_since(t0);
    assert_eq!(b.tracks().len(), lib.tracks().len());
    assert_eq!(b.albums().len(), lib.albums().len());

    // The merge + rebuild alone, on 20k tracks already in memory.
    let mut c = Library::new();
    let chunk = Chunk {
        tracks: b
            .tracks()
            .iter()
            .zip(&b.meta)
            .map(|(t, m)| Scanned {
                track: t.clone(),
                mtime: m.mtime,
                hash: m.hash,
            })
            .collect(),
        finish: None,
    };
    c.pending.lock().unwrap().push(chunk);
    let t0 = Instant::now();
    assert!(c.apply_scan_results());
    let pure_merge_ms = ms_since(t0);
    assert_eq!(c.tracks().len(), ALBUMS * PER_ALBUM);

    println!(
        "20k: files {gen_ms:.0} ms, scan (cache hits) {scan_ms:.0} ms, merge+rebuild {merge_ms:.1} ms \
         (in memory {pure_merge_ms:.1} ms), unchanged merge {nochange_ms:.1} ms, search {search1_ms:.1} / \
         {search2_ms:.1} ms, 4 album sorts {sort_ms:.1} ms, index save {save_ms:.1} / load {load_ms:.1} ms"
    );
    // Targets for a release build: merge 50 ms, load 100 ms. Debug builds and
    // Wine are several times slower, so only catch gross regressions there.
    let slack = if cfg!(debug_assertions) { 20.0 } else { 1.0 };
    assert!(merge_ms < 50.0 * slack, "merge {merge_ms} ms");
    assert!(load_ms < 100.0 * slack, "load {load_ms} ms");
}

#[test]
fn index_of_the_version_before() {
    // Without the bits per sample. It shows at once, and the next scan
    // completes it, whether the tag cache knows the files by then or not.
    let d = TempDir::new("index_v1");
    let music = d.path("music");
    copy_fixture(&d, "library/box_d1_t1.flac", "music/a.flac", 10);
    mp3(&d, "music/b.mp3", 10, t("B", "X", "Y"));
    let folders = vec![music];
    let mut lib = Library::new();
    lib.set_folders(folders.clone());
    scan_and_apply(&mut lib, None);
    let bits = |lib: &Library| {
        let mut v: Vec<_> = lib.tracks().iter().map(|t| (t.bits, t.state)).collect();
        v.sort_by_key(|x| x.0);
        v
    };
    let whole = [(0, TrackState::Loaded), (16, TrackState::Loaded)];
    assert_eq!(bits(&lib), whole);
    let index = d.path("library.rs.idx");
    lib.save_index(&index).unwrap();
    let now = fs::read_to_string(&index).unwrap();
    assert!(now.starts_with("WPLIBINDEX-RS 2\n"));
    let mut before = String::from("WPLIBINDEX-RS 1\n");
    for line in now.lines().skip(1) {
        before.push_str(line.rsplit_once('\t').unwrap().0);
        before.push('\n');
    }
    for known in [false, true] {
        fs::write(&index, &before).unwrap();
        let mut lib = Library::new();
        lib.set_folders(folders.clone());
        lib.load_index(&index).unwrap();
        assert_eq!(lib.tracks().len(), 2);
        assert!(bits(&lib).contains(&(0, TrackState::Unloaded)));
        assert!(bits(&lib).contains(&(0, TrackState::Loaded)));
        // Closed before the scan: it is still known that they are missing.
        lib.save_index(&index).unwrap();
        lib.load_index(&index).unwrap();
        assert!(bits(&lib).contains(&(0, TrackState::Unloaded)));
        let cache = Arc::new(TagCache::new());
        if known {
            for t in lib.tracks() {
                let stat = paths::file_stat(&t.path).unwrap();
                cache.store(&t.path, stat, tags::read(&t.path).as_ref());
            }
        }
        scan_and_apply(&mut lib, Some(&cache));
        assert_eq!(bits(&lib), whole, "{known}");
        check_consistent(&lib);
        // And from then on nothing changes.
        let version = lib.version();
        scan_and_apply(&mut lib, Some(&cache));
        assert_eq!(lib.version(), version);
    }
}

#[test]
fn index_records_fuzz() {
    // Mutated index records never panic; whatever parses writes back to the
    // same record.
    let good = TrackInfo {
        path: "/m/夜曲\\tx/01 歌.flac".into(),
        title: "T\\1\t".into(),
        artist: "林 雨".into(),
        album: "季节".into(),
        album_artist: "VA".into(),
        year: 1999,
        disc_no: 1,
        track_no: 3,
        duration: 245.5,
        cue: true,
        start: 190.0 + 37.0 / 75.0,
        end: 400.0,
        bitrate: 900,
        sample_rate: 44100,
        channels: 2,
        bits: 24,
        state: TrackState::Loaded,
        ..TrackInfo::default()
    };
    let mut line = String::new();
    push_index_record(&mut line, &good, 1_700_000_000);
    let line = line.trim_end_matches('\n').to_owned();
    assert!(parse_index_record(&line, false).is_some());
    let pieces: &[&[u8]] = &[
        b"\t",
        b"\\",
        b"\\t",
        b"\\x",
        b"-",
        b"0",
        b"9",
        b"\xE6\x9B",
        b" ",
        b"1e3",
    ];
    let mut seed = 0x0123_4567_89AB_CDEF_u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..5000 {
        let mut b = line.as_bytes().to_vec();
        for _ in 0..1 + next() % 4 {
            let at = (next() % (b.len() as u64 + 1)) as usize;
            match next() % 3 {
                0 if at < b.len() => {
                    b.remove(at);
                }
                1 => {
                    let p = pieces[(next() % pieces.len() as u64) as usize];
                    b.splice(at..at, p.iter().copied());
                }
                _ if at < b.len() => b[at] = next() as u8,
                _ => {}
            }
        }
        let Ok(s) = std::str::from_utf8(&b) else {
            continue;
        };
        if let Some((t, mtime)) = parse_index_record(s, false) {
            let mut again = String::new();
            push_index_record(&mut again, &t, mtime);
            assert_eq!(
                parse_index_record(again.trim_end_matches('\n'), false),
                Some((t, mtime))
            );
        }
    }
}
