//! Tests for `playlist_io`, ported from `winplayer/tests/test_playlist_io.cpp`
//! (same case names) plus cases for the Rust API. Names, titles and artists
//! are invented.

use super::*;
use crate::track::TrackInfo;

/// A fresh, empty directory for one test, removed when dropped.
struct TempDir(String);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let base = std::env::temp_dir().into_os_string().into_string().unwrap();
        let dir = paths::join(
            &paths::absolute(&base),
            &format!("wp_test_playlist_io_{}_{name}", std::process::id()),
        );
        let _ = std::fs::remove_dir_all(&dir);
        paths::create_dirs(&dir).unwrap();
        TempDir(dir)
    }

    fn path(&self) -> &str {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[allow(non_snake_case)]
fn J(a: &str, b: &str) -> String {
    paths::join(a, b)
}

/// Expected absolute path, written POSIX-style (`/m/a.mp3` → `Z:\m\a.mp3`
/// on Windows).
#[allow(non_snake_case)]
fn A(posix: &str) -> String {
    paths::absolute(posix)
}

fn put(path: &str, data: &[u8]) {
    paths::create_dirs(paths::parent(path)).unwrap();
    paths::write_file_atomic(path, data).unwrap();
}

fn touch_file(path: &str) {
    put(path, b"x");
}

fn read_all(path: &str) -> String {
    String::from_utf8(paths::read_file(path, paths::DEFAULT_READ_LIMIT).unwrap()).unwrap()
}

fn gbk(s: &str) -> Vec<u8> {
    let (bytes, _, bad) = encoding_rs::GBK.encode(s);
    assert!(!bad, "not encodable in GBK: {s}");
    bytes.into_owned()
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9
}

fn dur(e: &PlaylistEntry) -> f64 {
    e.duration.unwrap_or(-1.0)
}

const SEP_S: &str = if cfg!(windows) { "\\" } else { "/" };

// Invented names used across the tests.
const LIN: &str = "林雨"; // artist
const YEHANG: &str = "夜航"; // song / album
const XINGHE: &str = "星河"; // song
const YINYUE: &str = "音乐"; // folder

#[test]
fn is_playlist_file_by_extension() {
    assert!(is_playlist_file("a.m3u"));
    assert!(is_playlist_file("B.M3U8"));
    assert!(is_playlist_file("/x/y/list.pls"));
    assert!(is_playlist_file("C:\\Music\\Album.CUE"));
    assert!(is_playlist_file("dir.with.dots/list.m3u"));
    assert!(!is_playlist_file("a.mp3"));
    assert!(!is_playlist_file("m3u"));
    assert!(!is_playlist_file("dir.m3u/song.flac"));
    assert!(!is_playlist_file(".m3u")); // a hidden file named ".m3u" has no extension
    assert!(!is_playlist_file(""));
    assert!(is_playlist_file("歌单/我的.m3u8"));
}

#[test]
fn m3u_extinf_hints_bom_crlf() {
    let text = "\u{FEFF}#EXTM3U\r\n\
                #EXTINF:215,Mira Vale - Paper Lanterns\r\n\
                #EXTALB:Harbour Lights\r\n\
                a.mp3\r\n\
                \r\n\
                # just a comment\r\n\
                #EXTINF:-1,Just A Title\r\n\
                sub/b.flac\r\n  c.ogg  \r\n\
                #EXTINF:12.5,A - B - C\n\
                /abs/d.wav\n\
                #EXTINF:30,\n\
                #EXTGRP:ignored\n\
                e.mp3";
    let v = parse_m3u(text, "/music/lists");
    assert_eq!(v.len(), 5);
    assert_eq!(v[0].path, A("/music/lists/a.mp3"));
    assert_eq!(v[0].artist, "Mira Vale");
    assert_eq!(v[0].title, "Paper Lanterns");
    assert_eq!(v[0].album, "Harbour Lights");
    assert_eq!(v[0].duration, Some(215.0));
    assert!(!v[0].cue);

    assert_eq!(v[1].path, A("/music/lists/sub/b.flac"));
    assert_eq!(v[1].title, "Just A Title"); // no " - ": no artist
    assert_eq!(v[1].artist, "");
    assert_eq!(v[1].album, "");
    assert_eq!(v[1].duration, None);

    assert_eq!(v[2].path, A("/music/lists/c.ogg")); // hints don't leak
    assert_eq!(v[2].title, "");
    assert_eq!(v[2].duration, None);

    assert_eq!(v[3].path, A("/abs/d.wav"));
    assert_eq!(v[3].artist, "A");
    assert_eq!(v[3].title, "B - C"); // split at the first " - "
    assert_eq!(v[3].duration, Some(12.5));

    assert_eq!(v[4].path, A("/music/lists/e.mp3"));
    assert_eq!(v[4].title, "");
    assert_eq!(v[4].duration, Some(30.0));
}

#[test]
fn m3u_extinf_variants() {
    let text = "#EXTINF:-1 tvg-id=\"x,y\" group-title=\"G\",Station - Name\n\
                s.mp3\n\
                #EXTINF:0,Zero Length\n\
                z.mp3\n\
                #EXTINF:abc,Bad Duration\n\
                b.mp3\n\
                #extinf:7,lower case tag\n\
                l.mp3\n\
                #EXTINF:9\n\
                n.mp3\n\
                #EXTINF:5,\u{3000}林雨 - 夜航\u{3000}\n\
                cjk.mp3\n";
    let v = parse_m3u(text, "/b");
    assert_eq!(v.len(), 6);
    assert_eq!(v[0].artist, "Station");
    assert_eq!(v[0].title, "Name");
    assert_eq!(v[0].duration, None);
    assert_eq!(v[1].duration, None); // 0 = unknown
    assert_eq!(v[1].title, "Zero Length");
    assert_eq!(v[2].duration, None);
    assert_eq!(v[2].title, "Bad Duration");
    assert_eq!(v[3].title, "lower case tag");
    assert_eq!(v[3].duration, Some(7.0));
    assert_eq!(v[4].title, "");
    assert_eq!(v[4].duration, Some(9.0));
    // Ideographic spaces around the display text are trimmed.
    assert_eq!(v[5].artist, LIN);
    assert_eq!(v[5].title, YEHANG);
}

#[test]
fn m3u_windows_paths_and_urls() {
    let text = "..\\Music\\a.mp3\n\
                .\\x\\..\\b.mp3\n\
                file:///home/u/%E6%9E%97%E9%9B%A8/%E5%A4%9C%E8%88%AA.mp3\n\
                file://localhost/tmp/a%20b%2x.mp3\n\
                #EXTINF:100,Some Radio\n\
                http://example.com/stream.mp3\n\
                f.mp3\n\
                https://example.com/a.mp3\n\
                rtsp://example.com/live\n\
                mms://example.com/live\n\
                \"quoted name.mp3\"\n\
                file:///tmp/nul%00byte.mp3\n\
                /abs/./dir//g.flac\n";
    let v = parse_m3u(text, "/home/u/lists");
    assert_eq!(v.len(), 7);
    assert_eq!(v[0].path, A("/home/u/Music/a.mp3"));
    assert_eq!(v[1].path, A("/home/u/lists/b.mp3"));
    assert_eq!(v[2].path, A("/home/u/林雨/夜航.mp3"));
    assert_eq!(v[3].path, A("/tmp/a b%2x.mp3")); // invalid escape kept literally
    assert_eq!(v[4].path, A("/home/u/lists/f.mp3"));
    assert_eq!(v[4].title, ""); // the skipped URL consumed the #EXTINF
    assert_eq!(v[5].path, A("/home/u/lists/quoted name.mp3"));
    assert_eq!(v[6].path, A("/abs/dir/g.flac"));

    #[cfg(not(windows))]
    {
        // Windows absolute paths cannot be resolved on Linux: kept as written
        // (with '/' separators) instead of being glued under the list's folder.
        let w = parse_m3u(
            "C:\\Music\\c.mp3\nfile:///C:/Music/e.mp3\n",
            "/home/u/lists",
        );
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].path, "C:/Music/c.mp3");
        assert_eq!(w[1].path, "/C:/Music/e.mp3");
    }
    #[cfg(windows)]
    {
        let w = parse_m3u(
            "C:/Music/c.mp3\nfile:///C:/Music/%E6%98%9F.mp3\nfile:///D|/x.mp3\n\
             file://server/share/y.mp3\n\\Music\\root.mp3\n",
            "E:\\lists",
        );
        assert_eq!(w.len(), 5);
        assert_eq!(w[0].path, "C:\\Music\\c.mp3");
        assert_eq!(w[1].path, "C:\\Music\\星.mp3");
        assert_eq!(w[2].path, "D:\\x.mp3");
        assert_eq!(w[3].path, "\\\\server\\share\\y.mp3");
        assert_eq!(w[4].path, "E:\\Music\\root.mp3"); // root-relative: the list's drive

        // UNC paths survive.
        let u = parse_m3u(
            "\\\\nas\\music\\a\\..\\b.mp3\nsub\\c.mp3\n..\\..\\..\\x.mp3\n//nas/music/./d.mp3\n\\top.mp3\n",
            "\\\\nas\\music\\lists",
        );
        assert_eq!(u.len(), 5);
        assert_eq!(u[0].path, "\\\\nas\\music\\b.mp3");
        assert_eq!(u[1].path, "\\\\nas\\music\\lists\\sub\\c.mp3");
        assert_eq!(u[2].path, "\\\\nas\\music\\x.mp3"); // never above the share
        assert_eq!(u[3].path, "\\\\nas\\music\\d.mp3");
        assert_eq!(u[4].path, "\\\\nas\\music\\top.mp3"); // root-relative: the share
    }
}

#[test]
fn m3u_wp_cue_and_extart() {
    let text = "#EXTM3U\n\
                #EXTINF:120,Artist - Song\n\
                #WP-CUE:33.44,153.44,2\n\
                image.flac\n\
                #EXTART:Someone\n\
                #EXTINF:5,Plain\n\
                g.mp3\n\
                #WP-CUE:bad\n\
                h.mp3\n\
                #WP-CUE:400.5,0,7\n\
                image.flac\n";
    let v = parse_m3u(text, "/m");
    assert_eq!(v.len(), 4);
    assert!(v[0].cue);
    assert!(near(v[0].start, 33.44));
    assert!(near(v[0].end, 153.44));
    assert_eq!(v[0].track_no, 2);
    assert_eq!(v[0].duration, Some(120.0));
    assert_eq!(v[0].artist, "Artist");
    assert_eq!(v[1].artist, "Someone");
    assert_eq!(v[1].title, "Plain");
    assert!(!v[1].cue);
    assert!(!v[2].cue);
    assert!(v[3].cue);
    assert!(near(v[3].start, 400.5));
    assert_eq!(v[3].end, 0.0);
    assert_eq!(v[3].track_no, 7);
}

#[test]
fn m3u_wp_cue_rejects_bad_ranges() {
    let text = "#WP-CUE:-1,10,1\na.flac\n\
                #WP-CUE:5,3,-4\nb.flac\n\
                #WP-CUE:1,2,3.5\nc.flac\n\
                #WP-CUE:1,2,3,4\nd.flac\n\
                #EXTART:Only Artist\n#EXTINF:3,Given - Name\ne.mp3\n";
    let v = parse_m3u(text, "/m");
    assert_eq!(v.len(), 5);
    assert!(!v[0].cue); // negative start
    assert!(v[1].cue);
    assert_eq!(v[1].end, 0.0); // end before start: to the end of the file
    assert_eq!(v[1].track_no, 0); // negative number: unknown
    assert!(!v[2].cue); // fractional track number
    assert!(!v[3].cue); // trailing junk
    assert_eq!(v[4].artist, "Given"); // #EXTINF artist wins over #EXTART
}

#[test]
fn pls_keys_in_any_order() {
    let text = "[playlist]\r\n\
                NumberOfEntries=4\r\n\
                Title2=Second Artist - Second\r\n\
                File2=..\\b.mp3\r\n\
                File1=a.mp3\r\n\
                Length1=61\r\n\
                Length2=-1\r\n\
                file10=c.mp3\r\n\
                TITLE10=Ten\r\n\
                File3=http://radio.example.com/stream\r\n\
                Title4=orphan title without file\r\n\
                Version=2\r\n";
    let v = parse_pls(text, "/p/lists");
    assert_eq!(v.len(), 3);
    assert_eq!(v[0].path, A("/p/lists/a.mp3"));
    assert_eq!(v[0].duration, Some(61.0));
    assert_eq!(v[0].title, "");
    assert_eq!(v[1].path, A("/p/b.mp3"));
    assert_eq!(v[1].artist, "Second Artist");
    assert_eq!(v[1].title, "Second");
    assert_eq!(v[1].duration, None);
    assert_eq!(v[2].path, A("/p/lists/c.mp3")); // N order: 1, 2, 10
    assert_eq!(v[2].title, "Ten");
}

#[test]
fn pls_rejects_bad_numbers() {
    let text = "[playlist]\nFile=a.mp3\nFile1234567890=b.mp3\nFileX=c.mp3\nFile+1=d.mp3\n\
                File999999999=e.mp3\n; comment=x.mp3\nFile5 = spaced.mp3 \n";
    let v = parse_pls(text, "/p");
    assert_eq!(v.len(), 2);
    assert_eq!(v[0].path, A("/p/spaced.mp3"));
    assert_eq!(v[1].path, A("/p/e.mp3"));
}

#[test]
fn cue_single_file_tracks() {
    let text = "REM GENRE Pop\n\
                REM COMMENT \"ExactAudioCopy\"\n\
                PERFORMER \"Disc Artist\"\n\
                TITLE \"The Album\"\n\
                FILE \"image.wav\" WAVE\n\
                \x20 TRACK 01 AUDIO\n\
                \x20   TITLE \"One\"\n\
                \x20   INDEX 01 00:00:00\n\
                \x20 TRACK 02 AUDIO\n\
                \x20   TITLE \"Two\"\n\
                \x20   PERFORMER \"Guest\"\n\
                \x20   FLAGS DCP\n\
                \x20   INDEX 00 03:58:00\n\
                \x20   INDEX 01 04:00:37\n\
                \x20 TRACK 03 AUDIO\n\
                \x20   TITLE Three Unquoted\n\
                \x20   INDEX 01 07:30:74\n";
    let v = parse_cue(text, "/nonexistent_wp_dir/cues/album.cue");
    assert_eq!(v.len(), 3);
    let t2 = 240.0 + 37.0 / 75.0;
    let t3 = 450.0 + 74.0 / 75.0;
    for e in &v {
        assert!(e.cue);
        assert_eq!(e.path, A("/nonexistent_wp_dir/cues/image.wav")); // missing: kept
        assert_eq!(e.album, "The Album");
    }
    assert_eq!(v[0].title, "One");
    assert_eq!(v[0].artist, "Disc Artist");
    assert_eq!(v[0].track_no, 1);
    assert_eq!(v[0].start, 0.0);
    assert!(near(v[0].end, t2));
    assert!(near(dur(&v[0]), t2));
    assert_eq!(v[1].title, "Two");
    assert_eq!(v[1].artist, "Guest"); // track PERFORMER overrides disc
    assert!(near(v[1].start, t2)); // INDEX 01, not INDEX 00
    assert!(near(v[1].end, t3));
    assert!(near(dur(&v[1]), t3 - t2));
    assert_eq!(v[2].title, "Three Unquoted");
    assert_eq!(v[2].track_no, 3);
    assert!(near(v[2].start, t3));
    assert_eq!(v[2].end, 0.0); // last track: to the end of the file
    assert_eq!(v[2].duration, None); // unknown until tags are read
}

#[test]
fn cue_multi_file_and_gap_layout() {
    let text = "TITLE \"Live\"\n\
                PERFORMER \"Band\"\n\
                FILE \"cd1.flac\" WAVE\n\
                \x20 TRACK 01 AUDIO\n\
                \x20   TITLE \"A\"\n\
                \x20   INDEX 01 00:00:00\n\
                \x20 TRACK 02 AUDIO\n\
                \x20   TITLE \"B\"\n\
                \x20   INDEX 01 05:00:00\n\
                FILE \"cd2.flac\" WAVE\n\
                \x20 TRACK 03 AUDIO\n\
                \x20   TITLE \"C\"\n\
                \x20   INDEX 01 00:00:00\n\
                \x20 TRACK 04 AUDIO\n\
                \x20   INDEX 01 02:00:00\n\
                FILE data.bin BINARY\n\
                \x20 TRACK 05 MODE1/2352\n\
                \x20   INDEX 01 00:00:00\n";
    let v = parse_cue(text, "/nonexistent_wp_dir/live.cue");
    assert_eq!(v.len(), 4); // the data track is skipped
    assert_eq!(v[0].path, A("/nonexistent_wp_dir/cd1.flac"));
    assert!(near(v[0].end, 300.0));
    assert_eq!(v[1].path, A("/nonexistent_wp_dir/cd1.flac"));
    assert!(near(v[1].start, 300.0));
    assert_eq!(v[1].end, 0.0); // next track is in another FILE
    assert_eq!(v[2].path, A("/nonexistent_wp_dir/cd2.flac"));
    assert_eq!(v[2].start, 0.0);
    assert!(near(v[2].end, 120.0));
    assert_eq!(v[3].path, A("/nonexistent_wp_dir/cd2.flac"));
    assert_eq!(v[3].end, 0.0);
    assert_eq!(v[3].title, "Track 04"); // no TITLE
    assert_eq!(v[3].artist, "Band");
    assert_eq!(v[3].track_no, 4);

    // EAC "gaps appended to previous track" layout: TRACK 02 starts (INDEX 00)
    // in the first file but its INDEX 01 is in the second.
    let gap = "FILE \"01.wav\" WAVE\n\
               \x20 TRACK 01 AUDIO\n\
               \x20   TITLE \"First\"\n\
               \x20   INDEX 01 00:00:00\n\
               \x20 TRACK 02 AUDIO\n\
               \x20   TITLE \"Second\"\n\
               \x20   INDEX 00 04:10:20\n\
               FILE \"02.wav\" WAVE\n\
               \x20   INDEX 01 00:00:00\n";
    let g = parse_cue(gap, "/nonexistent_wp_dir/x.cue");
    assert_eq!(g.len(), 2);
    assert_eq!(g[0].path, A("/nonexistent_wp_dir/01.wav"));
    assert_eq!(g[0].end, 0.0);
    assert_eq!(g[1].path, A("/nonexistent_wp_dir/02.wav"));
    assert_eq!(g[1].title, "Second");
    assert_eq!(g[1].start, 0.0);

    // Garbage and edge cases never panic and yield nothing usable.
    assert!(parse_cue("", "/x/y.cue").is_empty());
    assert!(parse_cue("TRACK 01 AUDIO\nINDEX 01 00:00:00\n", "/x/y.cue").is_empty()); // no FILE
    assert!(parse_cue(
        "FILE \"a.wav\" WAVE\nTRACK 01 AUDIO\nINDEX 01 xx:00:00\n",
        "/x/y.cue"
    )
    .is_empty());
    assert!(parse_cue(
        "FILE \"a.wav\" WAVE\nTRACK 01 AUDIO\nINDEX 01 99999999999:00:00\n",
        "/x/y.cue"
    )
    .is_empty());
}

#[test]
fn cue_edge_cases() {
    // Only INDEX 00: the track starts there.
    let v = parse_cue(
        "FILE a.wav WAVE\nTRACK 01 AUDIO\nINDEX 00 00:01:00\n",
        "/nonexistent_wp_dir/s.cue",
    );
    assert_eq!(v.len(), 1);
    assert!(near(v[0].start, 1.0));
    assert_eq!(v[0].path, A("/nonexistent_wp_dir/a.wav")); // unquoted FILE, type dropped
    assert_eq!(v[0].title, "Track 01");
    // Lower-case commands, tabs, stray quote inside a title, missing number.
    let v = parse_cue(
        "file\t\"x y.flac\"\twave\ntrack\tAA\taudio\ntitle \"He said \"hi\"\"\nindex 01 1:2:3\n",
        "/nonexistent_wp_dir/s.cue",
    );
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].path, A("/nonexistent_wp_dir/x y.flac"));
    assert_eq!(v[0].title, "He said \"hi\"");
    assert_eq!(v[0].track_no, 0);
    assert!(near(v[0].start, 62.0 + 3.0 / 75.0));
    // Truncated and odd lines.
    for junk in [
        "FILE",
        "FILE \"",
        "TRACK",
        "INDEX 01",
        "FILE \"a.wav\"\nTRACK 01\nINDEX",
        "FILE \"a.wav\"\nTRACK 01\nINDEX 01 00:00",
        "FILE \"a.wav\"\nTRACK 01\nINDEX 01 00:00:00:00",
        "FILE \"a.wav\"\nTRACK 01\nINDEX 1.5 00:00:00",
        "\u{FEFF}\u{3000}\0\u{FFFD}",
    ] {
        let v = parse_cue(junk, "/nonexistent_wp_dir/j.cue");
        assert!(v.len() <= 1, "{junk:?}");
    }
    // No sheet path: names stay relative to the current directory.
    let v = parse_cue(
        "FILE \"q.wav\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n",
        "",
    );
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].path, A("q.wav"));
}

/// The same file, in any case on Windows and macOS.
#[track_caller]
fn assert_same_file(found: &str, expected: &str) {
    if cfg!(target_os = "macos") {
        // The disk takes no notice of case there: any spelling opens it.
        let real = |p: &str| std::fs::canonicalize(p).unwrap();
        assert_eq!(real(found), real(expected));
    } else {
        assert!(paths::same_path(found, expected), "{found} vs {expected}");
    }
}

#[test]
fn cue_file_resolution_on_disk() {
    let tmp = TempDir::new("cue_resolve");
    let d = J(tmp.path(), "a");
    // Sheet made for a .wav that was later compressed to .flac.
    touch_file(&J(&d, "CDImage.flac"));
    let cue1 = "FILE \"CDImage.wav\" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n";
    let v = parse_cue(cue1, &J(&d, "a.cue"));
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].path, J(&d, "CDImage.flac"));

    // Different letter case on a case-sensitive file system.
    let cue2 = "FILE \"cdimage.WAV\" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n";
    let v = parse_cue(cue2, &J(&d, "b.cue"));
    assert_eq!(v.len(), 1);
    assert_same_file(&v[0].path, &J(&d, "CDImage.flac"));

    // FILE names something else entirely; the audio is named like the sheet.
    // (The C++ test used "Album.ape"; .ape is not a supported format here.)
    let d2 = J(tmp.path(), "b");
    touch_file(&J(&d2, "Album.m4a"));
    touch_file(&J(&d2, "Other.flac"));
    let cue3 = "FILE \"Range.wav\" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    INDEX 01 01:00:00\n";
    let v = parse_cue(cue3, &J(&d2, "Album.cue"));
    assert_eq!(v.len(), 2);
    for e in &v {
        assert_eq!(e.path, J(&d2, "Album.m4a"));
    }

    // FILE with a folder that no longer applies: found next to the sheet.
    let d3 = J(tmp.path(), "c");
    touch_file(&J(&d3, "image.flac"));
    touch_file(&J(&d3, "Disc.wav"));
    let v = parse_cue(
        "FILE \"C:\\CD\\image.wav\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n\
         FILE \"..\\rip\\Disc.wav\" WAVE\nTRACK 02 AUDIO\nINDEX 01 00:00:00\n",
        &J(&d3, "x.cue"),
    );
    assert_eq!(v.len(), 2);
    assert_eq!(v[0].path, J(&d3, "image.flac"));
    assert_eq!(v[1].path, J(&d3, "Disc.wav"));

    // Existing files are used as written; nothing matches → kept as missing.
    touch_file(&J(&d2, "Range.wav"));
    let v = parse_cue(cue3, &J(&d2, "Album.cue"));
    assert_eq!(v[0].path, J(&d2, "Range.wav"));
    let v = parse_cue(
        "FILE \"Nope.wav\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n\
         FILE \"Nope2.wav\" WAVE\nTRACK 02 AUDIO\nINDEX 01 00:00:00\n",
        &J(&d2, "Multi.cue"),
    );
    assert_eq!(v.len(), 2);
    assert_eq!(v[0].path, J(&d2, "Nope.wav")); // multi-FILE: no sheet-name fallback
    assert_eq!(v[1].path, J(&d2, "Nope2.wav"));

    // CJK names, case-insensitive stem match keeps the written extension.
    let d4 = J(tmp.path(), "d");
    touch_file(&J(&d4, "林雨 - 夜航.FLAC"));
    let v = parse_cue(
        "FILE \"林雨 - 夜航.flac\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n",
        &J(&d4, "s.cue"),
    );
    assert_same_file(&v[0].path, &J(&d4, "林雨 - 夜航.FLAC"));
}

#[test]
fn load_gbk_m3u_and_cue() {
    let tmp = TempDir::new("gbk");
    let d = tmp.path();
    let gbk_m3u = gbk(&format!(
        "#EXTM3U\r\n#EXTINF:269,{LIN} - {YEHANG}\r\n{YEHANG}.mp3\r\n#EXTINF:-1,{XINGHE}\r\n{YINYUE}\\{XINGHE}.flac\r\n"
    ));
    put(&J(d, "old.m3u"), &gbk_m3u);
    let v = load_playlist_file(&J(d, "old.m3u")).unwrap();
    assert_eq!(v.len(), 2);
    assert_eq!(v[0].artist, LIN);
    assert_eq!(v[0].title, YEHANG);
    assert_eq!(v[0].duration, Some(269.0));
    assert_eq!(v[0].path, J(d, &format!("{YEHANG}.mp3")));
    assert_eq!(v[1].title, XINGHE);
    assert_eq!(v[1].path, J(&J(d, YINYUE), &format!("{XINGHE}.flac"))); // "音乐\星河.flac"

    // Same GBK bytes in a .m3u8 (invalid UTF-8) fall back to detection.
    put(&J(d, "mislabelled.m3u8"), &gbk_m3u);
    let v = load_playlist_file(&J(d, "mislabelled.m3u8")).unwrap();
    assert_eq!(v.len(), 2);
    assert_eq!(v[0].title, YEHANG);

    // GBK cue whose FILE says .wav while only the .flac exists.
    let gbk_cue = gbk(&format!(
        "REM GENRE Pop\r\nREM DATE 2004\r\nPERFORMER \"{LIN}\"\r\nTITLE \"{YEHANG}\"\r\n\
         FILE \"{LIN} - {YEHANG}.wav\" WAVE\r\n  TRACK 01 AUDIO\r\n    TITLE \"灯塔的光\"\r\n    INDEX 01 00:00:00\r\n\
         \x20 TRACK 02 AUDIO\r\n    TITLE \"{YEHANG}\"\r\n    PERFORMER \"{LIN} & 合唱团\"\r\n\
         \x20   INDEX 00 03:40:10\r\n    INDEX 01 03:42:00\r\n"
    ));
    touch_file(&J(d, &format!("{LIN} - {YEHANG}.flac")));
    put(&J(d, "album.cue"), &gbk_cue);
    let v = load_playlist_file(&J(d, "album.cue")).unwrap();
    assert_eq!(v.len(), 2);
    assert_eq!(v[0].path, J(d, &format!("{LIN} - {YEHANG}.flac")));
    assert_eq!(v[0].album, YEHANG);
    assert_eq!(v[0].artist, LIN);
    assert_eq!(v[0].title, "灯塔的光");
    assert!(near(v[0].end, 222.0));
    assert_eq!(v[1].title, YEHANG);
    assert_eq!(v[1].artist, format!("{LIN} & 合唱团"));
    assert!(near(v[1].start, 222.0));
    assert_eq!(v[1].track_no, 2);
}

#[test]
fn load_utf8_bom_utf16_and_sniffing() {
    let tmp = TempDir::new("enc");
    let d = tmp.path();
    put(
        &J(d, "u.m3u8"),
        format!("\u{FEFF}#EXTM3U\n#EXTINF:3,{LIN} - {XINGHE}\n{XINGHE}.mp3\n").as_bytes(),
    );
    let v = load_playlist_file(&J(d, "u.m3u8")).unwrap();
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].artist, LIN);
    assert_eq!(v[0].path, J(d, &format!("{XINGHE}.mp3")));

    // Notepad "Unicode" (UTF-16LE with BOM).
    let mut utf16 = vec![0xFF, 0xFE];
    for u in format!("#EXTM3U\r\n#EXTINF:10,{LIN} - {XINGHE}\r\n{XINGHE}.mp3\r\n").encode_utf16() {
        utf16.extend_from_slice(&u.to_le_bytes());
    }
    put(&J(d, "w.m3u"), &utf16);
    let v = load_playlist_file(&J(d, "w.m3u")).unwrap();
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].title, XINGHE);
    assert_eq!(v[0].duration, Some(10.0));
    assert_eq!(v[0].path, J(d, &format!("{XINGHE}.mp3")));

    // UTF-16 mislabelled as .m3u8 (NUL bytes): detection still applies.
    put(&J(d, "w16.m3u8"), &utf16);
    let v = load_playlist_file(&J(d, "w16.m3u8")).unwrap();
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].title, XINGHE);

    // Unknown extension: content decides.
    put(&J(d, "list.txt"), b"[playlist]\nFile1=x.mp3\n");
    let v = load_playlist_file(&J(d, "list.txt")).unwrap();
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].path, J(d, "x.mp3"));
    put(
        &J(d, "sheet.txt"),
        b"FILE \"y.flac\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n",
    );
    let v = load_playlist_file(&J(d, "sheet.txt")).unwrap();
    assert_eq!(v.len(), 1);
    assert!(v[0].cue);
    put(&J(d, "plain.txt"), b"z.mp3\n");
    assert_eq!(load_playlist_file(&J(d, "plain.txt")).unwrap().len(), 1);

    // Uppercase extensions.
    put(&J(d, "UP.PLS"), b"[playlist]\nFile1=u.mp3\n");
    assert_eq!(load_playlist_file(&J(d, "UP.PLS")).unwrap().len(), 1);
}

#[test]
fn load_errors() {
    let tmp = TempDir::new("errors");
    let d = tmp.path();
    let e = load_playlist_file(&J(d, "missing.m3u")).unwrap_err();
    assert!(matches!(e, PlaylistError::NotFound));
    assert!(!e.to_string().is_empty());
    assert!(matches!(
        load_playlist_file(d),
        Err(PlaylistError::NotFound)
    )); // a directory
    assert!(matches!(
        load_playlist_file(""),
        Err(PlaylistError::NotFound)
    ));

    let mut big = vec![b'#'; (16 << 20) + 1];
    put(&J(d, "big.m3u"), &big);
    let e = load_playlist_file(&J(d, "big.m3u")).unwrap_err();
    assert!(matches!(e, PlaylistError::TooLarge));
    assert!(e.to_string().contains("16 MB"));
    big.truncate(16 << 20); // exactly at the limit: accepted
    *big.last_mut().unwrap() = b'\n';
    big.extend_from_slice(b"a.mp3");
    big.drain(..6);
    assert_eq!(big.len() as u64, MAX_PLAYLIST_BYTES - 1);
    put(&J(d, "limit.m3u"), &big);
    assert_eq!(load_playlist_file(&J(d, "limit.m3u")).unwrap().len(), 1);

    put(&J(d, "empty.m3u8"), b"");
    assert!(load_playlist_file(&J(d, "empty.m3u8")).unwrap().is_empty()); // empty but valid
}

#[test]
fn save_load_round_trip() {
    let tmp = TempDir::new("roundtrip");
    let d = tmp.path();
    let mut tracks = vec![TrackInfo::default(); 6];
    tracks[0].path = J(&J(d, LIN), &format!("{YEHANG}.mp3"));
    tracks[0].title = YEHANG.into();
    tracks[0].artist = LIN.into();
    tracks[0].album = YEHANG.into();
    tracks[0].duration = 299.6;
    tracks[1].path = J(&J(d, "live"), "image.flac");
    tracks[1].title = "Two".into();
    tracks[1].artist = "Band".into();
    tracks[1].album = "Live".into();
    tracks[1].cue = true;
    tracks[1].start = 240.0 + 37.0 / 75.0;
    tracks[1].end = 450.0 + 74.0 / 75.0;
    tracks[1].track_no = 2;
    tracks[1].duration = tracks[1].end - tracks[1].start;
    tracks[2].path = A("/elsewhere_wp/x.mp3");
    tracks[3].path = J(d, "#1 hit.mp3");
    tracks[3].title = "Hit".into();
    tracks[3].duration = 0.2;
    tracks[4].path = J(&J(d, "live"), "image.flac");
    tracks[4].cue = true;
    tracks[4].start = 450.0 + 74.0 / 75.0;
    tracks[4].end = 0.0;
    tracks[4].track_no = 3;
    tracks[4].title = "Multi\nLine".into();
    tracks[5].path = J(d, "only artist.mp3");
    tracks[5].artist = "Nobody".into();

    let list = J(d, "list.m3u8");
    save_m3u8(&list, &tracks, true).unwrap();
    let text = read_all(&list);
    let nl = NEWLINE;
    if !cfg!(windows) {
        assert!(!text.contains('\r'));
    }
    assert!(text.starts_with(&format!("#EXTM3U{nl}")));
    assert!(!text.contains('\u{FEFF}'));
    assert!(text.contains(&format!(
        "#EXTINF:300,{LIN} - {YEHANG}{nl}#EXTALB:{YEHANG}{nl}{LIN}{SEP_S}{YEHANG}.mp3{nl}"
    )));
    assert!(text.contains(&format!(
        "#EXTINF:210,Band - Two{nl}#EXTALB:Live{nl}#WP-CUE:240.493333,450.986667,2{nl}live{SEP_S}image.flac{nl}"
    )));
    assert!(text.contains(&format!("#EXTINF:-1,x{nl}{}{nl}", tracks[2].path)));
    assert!(text.contains(&format!("#EXTINF:0,Hit{nl}.{SEP_S}#1 hit.mp3{nl}")));
    assert!(text.contains(&format!(
        "#EXTINF:-1,Multi Line{nl}#WP-CUE:450.986667,0,3{nl}"
    )));
    assert!(text.contains(&format!("#EXTINF:-1,only artist{nl}")));

    let v = load_playlist_file(&list).unwrap();
    assert_eq!(v.len(), tracks.len());
    for (e, t) in v.iter().zip(&tracks) {
        assert_eq!(e.path, t.path);
        assert_eq!(e.cue, t.cue);
        assert!((e.start - t.start).abs() < 1e-5);
        assert!((e.end - t.end).abs() < 1e-5);
        assert_eq!(e.album, t.album);
    }
    assert_eq!(v[0].title, YEHANG);
    assert_eq!(v[0].artist, LIN);
    assert_eq!(v[0].duration, Some(300.0));
    assert_eq!(v[1].title, "Two");
    assert_eq!(v[1].artist, "Band");
    assert_eq!(v[1].track_no, 2);
    assert_eq!(v[1].duration, Some(210.0));
    assert_eq!(v[2].duration, None);
    assert_eq!(v[3].title, "Hit");
    assert_eq!(v[4].track_no, 3);
    assert_eq!(v[4].title, "Multi Line");

    // Absolute paths when asked.
    save_m3u8(&list, &tracks, false).unwrap();
    let abs_text = read_all(&list);
    assert!(abs_text.contains(&format!("{nl}{}{nl}", tracks[0].path)));
    assert!(abs_text.contains(&format!("{nl}{}{nl}", tracks[3].path)));
    let w = load_playlist_file(&list).unwrap();
    assert_eq!(w.len(), tracks.len());
    assert_eq!(w[0].path, tracks[0].path);

    // Empty list and an unwritable target.
    save_m3u8(&J(d, "empty.m3u8"), &[], true).unwrap();
    assert_eq!(read_all(&J(d, "empty.m3u8")), format!("#EXTM3U{nl}"));
    assert!(load_playlist_file(&J(d, "empty.m3u8")).unwrap().is_empty());
    let e = save_m3u8(&J(&J(d, "no_such_dir"), "x.m3u8"), &tracks, true).unwrap_err();
    assert!(matches!(e, PlaylistError::Write(_)));
    assert!(std::error::Error::source(&e).is_some());
    assert!(matches!(
        save_m3u8("", &tracks, true),
        Err(PlaylistError::InvalidPath)
    ));
}

/// The exact bytes the C++ writer produced for a list in `/lists` (LF
/// version; the Windows build writes CRLF and `\` separators).
#[test]
fn save_is_byte_compatible_with_cpp() {
    let t = |path: &str, title: &str, artist: &str, album: &str, duration: f64| TrackInfo {
        path: path.into(),
        title: title.into(),
        artist: artist.into(),
        album: album.into(),
        duration,
        ..TrackInfo::default()
    };
    let mut cue = t("/lists/disc/image.flac", "", "", "", 0.0);
    cue.cue = true;
    cue.start = 1.0 / 75.0;
    cue.end = 1e12;
    cue.track_no = 12;
    let tracks = vec![
        t("/lists/a.mp3", "Title", "  ", "", 61.5),
        t("/lists/sub/../b.mp3", "B", "Art", "Alb\rum", 59.5),
        t("/other/c.mp3", "", "", "", f64::NAN),
        t("/lists/ space.mp3", " Lead", "", "", -3.0),
        t("", "skipped", "", "", 0.0),
        t("/lists/bad\nname.mp3", "skipped", "", "", 0.0),
        cue,
        t("/lists", "the folder itself", "", "", 0.0),
    ];
    let text = render_m3u8("/lists", &tracks, true)
        .replace("\r\n", "\n")
        .replace('\\', "/");
    let want = "#EXTM3U\n\
                #EXTINF:62,Title\n\
                a.mp3\n\
                #EXTINF:60,Art - B\n\
                #EXTALB:Alb um\n\
                b.mp3\n\
                #EXTINF:-1,c\n\
                /other/c.mp3\n\
                #EXTINF:-1, Lead\n\
                ./ space.mp3\n\
                #EXTINF:-1,image\n\
                #WP-CUE:0.013333,1000000000,12\n\
                disc/image.flac\n\
                #EXTINF:-1,the folder itself\n\
                /lists\n";
    // On Windows the same lines come out with CRLF and `\` (undone above).
    assert_eq!(text, want);
    // The root folder: no doubled separator.
    let (root_dir, in_root) = if cfg!(windows) {
        ("C:\\", "C:\\lists\\a.mp3")
    } else {
        ("/", "/lists/a.mp3")
    };
    let root = render_m3u8(root_dir, &[t(in_root, "", "", "", 0.0)], true);
    assert!(
        root.ends_with(&format!("{NEWLINE}lists{SEP_S}a.mp3{NEWLINE}")),
        "{root}"
    );
}

#[test]
fn seconds_and_numbers() {
    let s = |v: f64| {
        let mut o = String::new();
        push_seconds(&mut o, v);
        o
    };
    assert_eq!(s(12.0), "12");
    assert_eq!(s(33.44), "33.44");
    assert_eq!(s(1.0 / 75.0), "0.013333");
    assert_eq!(s(0.0000004), "0");
    assert_eq!(s(0.0000005), "0.000001");
    assert_eq!(s(59.9999996), "60");
    assert_eq!(s(-1.0), "0");
    assert_eq!(s(f64::NAN), "0");
    assert_eq!(s(f64::INFINITY), "0");
    assert_eq!(s(5e9), "1000000000");

    assert_eq!(parse_number(" 12.5 "), Some(12.5));
    assert_eq!(parse_number("-.5"), Some(-0.5));
    assert_eq!(parse_number("+3."), Some(3.0));
    assert_eq!(parse_number("1e3"), None);
    assert_eq!(parse_number("."), None);
    assert_eq!(parse_number(""), None);
    assert_eq!(parse_number("-"), None);
    assert_eq!(parse_number("1,5"), None);
    assert_eq!(parse_number("０"), None); // fullwidth digits are not numbers here
    assert_eq!(parse_number(&"9".repeat(400)), None); // overflows to infinity
    assert_eq!(
        parse_number("0.1234567890123456789999"),
        Some(0.123_456_789_012_345_68)
    );
    assert_eq!(parse_int("7"), Some(7));
    assert_eq!(parse_int("-2147483647"), Some(-2147483647));
    assert_eq!(parse_int("2147483648"), None);
    assert_eq!(parse_int("3.0"), Some(3));
    assert_eq!(parse_int("3.5"), None);
    assert_eq!(parse_msf("01:02:03"), Some(62.0 + 3.0 / 75.0));
    assert_eq!(parse_msf("100:00:00"), Some(6000.0));
    assert_eq!(parse_msf("1:2"), None);
    assert_eq!(parse_msf("1::2"), None);
    assert_eq!(parse_msf(":1:2"), None);
}

#[test]
fn file_urls_and_schemes() {
    assert!(has_url_scheme("http://x"));
    assert!(has_url_scheme("svn+ssh://x"));
    assert!(!has_url_scheme("C://x"));
    assert!(!has_url_scheme("1a://x"));
    assert!(!has_url_scheme("ab:/x"));
    assert!(!has_url_scheme("林://x"));
    // Legacy code-page escapes (GBK bytes) are decoded too.
    let gbk_escaped: String = gbk(XINGHE).iter().map(|b| format!("%{b:02X}")).collect();
    let p = file_url_to_path(&format!("file:///m/{gbk_escaped}.mp3")).unwrap();
    assert_eq!(p, format!("/m/{XINGHE}.mp3"));
    assert_eq!(file_url_to_path("file:"), None);
    assert_eq!(file_url_to_path("file://"), None);
    assert_eq!(file_url_to_path("file:///a%00"), None);
    assert_eq!(file_url_to_path("file:/x/%41"), Some("/x/A".into()));
    assert_eq!(file_url_to_path("file:/x/%4"), Some("/x/%4".into())); // incomplete escape kept
    assert_eq!(
        file_url_to_path("file:/x/%zz%e6%98%9f"),
        Some("/x/%zz星".into())
    );
    assert_eq!(file_url_to_path("FILE://LOCALHOST/y"), Some("/y".into()));
    // Upper-case scheme and quoted lines in a playlist.
    let v = parse_m3u("FILE:///m/a.mp3\n\"\"\n\"\n", "/b");
    assert_eq!(v.len(), 2);
    assert_eq!(v[0].path, A("/m/a.mp3"));
    assert_eq!(v[1].path, A("/b/\""));
}

#[test]
fn entry_to_track() {
    let mut e = PlaylistEntry::new("/m/img.flac");
    e.title = "T".into();
    e.track_no = -3;
    e.cue = true;
    e.start = 60.0;
    e.end = 180.0;
    let t = e.to_track();
    assert_eq!(t.id, 0);
    assert_eq!(t.path, "/m/img.flac");
    assert_eq!(t.title, "T");
    assert_eq!(t.track_no, 0);
    assert_eq!(t.duration, 120.0); // from the range
    assert_eq!(t.state, crate::track::TrackState::Unloaded);
    e.start = f64::NAN;
    e.end = -1.0;
    e.duration = Some(f64::INFINITY);
    let t = e.to_track();
    assert_eq!((t.start, t.end, t.duration), (0.0, 0.0, 0.0));
    let mut plain = PlaylistEntry::new("/m/a.mp3");
    plain.start = 5.0; // ignored without `cue`
    plain.duration = Some(42.0);
    let t = plain.to_track();
    assert_eq!((t.start, t.duration, t.cue), (0.0, 42.0, false));
}

#[test]
fn windows_case_key_folds() {
    assert_eq!(windows_case_key("C:/Music/Ab.mp3"), "C:\\MUSIC\\AB.MP3");
    assert_eq!(windows_case_key("/m/é/ß"), "\\M\\É\\ß"); // ß has no single upper case
    assert_eq!(windows_case_key("林雨"), "林雨");
}

#[test]
fn expand_paths_tree() {
    let tmp = TempDir::new("tree");
    let root = tmp.path();
    touch_file(&J(root, "a.mp3"));
    touch_file(&J(root, "B.flac"));
    touch_file(&J(root, "notes.txt"));
    put(&J(root, "list.m3u"), b"a.mp3\nB.flac\n");
    touch_file(&J(root, "Album.flac"));
    let sheet = "TITLE \"Alb\"\nFILE \"Album.wav\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"T1\"\n    INDEX 01 00:00:00\n\
                 \x20 TRACK 02 AUDIO\n    TITLE \"T2\"\n    INDEX 01 03:00:00\n";
    put(&J(root, "Album.cue"), sheet.as_bytes());
    put(&J(root, "Album (copy).cue"), sheet.as_bytes()); // same sheet twice: tracks appear once
    put(
        &J(root, "broken.cue"),
        b"FILE \"gone.wav\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n",
    ); // audio missing
    touch_file(&J(&J(root, "sub"), "10.mp3"));
    touch_file(&J(&J(root, "sub"), "2.mp3"));
    touch_file(&J(&J(root, "sub"), "cover.jpg"));
    put(&J(&J(root, "sub"), "inner.m3u8"), b"10.mp3\n");
    touch_file(&J(&J(root, "sub2"), "x.ogg"));

    let names = |v: &[PlaylistEntry]| {
        v.iter()
            .map(|e| {
                let mut s = paths::filename(&e.path).to_owned();
                if e.cue {
                    s += &format!("#{}", e.track_no);
                }
                s
            })
            .collect::<Vec<_>>()
            .join("|")
    };

    let scan = expand_paths(&[root]);
    assert_eq!(
        names(&scan),
        "a.mp3|Album.flac#1|Album.flac#2|B.flac|2.mp3|10.mp3|x.ogg"
    );
    for e in scan.iter().filter(|e| e.cue) {
        assert_eq!(e.path, J(root, "Album.flac"));
        assert_eq!(e.album, "Alb");
    }

    // Top-level order is the user's; playlists and sheets expand; other files
    // are skipped; an audio path that does not exist is kept (shown missing).
    let mixed = expand_paths(&[
        J(&J(root, "sub2"), "x.ogg"),
        J(root, "sub"),
        J(root, "list.m3u"),
        J(root, "Album.cue"),
        J(root, "notes.txt"),
        J(root, "missing.mp3"),
        String::new(),
        J(root, "Album.flac"),
    ]);
    assert_eq!(
        names(&mixed),
        "x.ogg|2.mp3|10.mp3|a.mp3|B.flac|Album.flac#1|Album.flac#2|missing.mp3|Album.flac"
    );
    assert!(expand_paths::<&str>(&[]).is_empty());
    assert!(expand_paths(&[J(root, "does_not_exist_dir")]).is_empty());
    assert!(expand_paths(&[J(root, "missing.m3u")]).is_empty());
}

#[test]
fn expand_paths_cue_sheet_for_two_files() {
    // A two-FILE sheet hides both audio files; the tracks go where the first
    // covered file was.
    let tmp = TempDir::new("tree2");
    let root = tmp.path();
    touch_file(&J(root, "0 intro.mp3"));
    touch_file(&J(root, "cd1.flac"));
    touch_file(&J(root, "cd2.flac"));
    touch_file(&J(root, "z.mp3"));
    put(
        &J(root, "zz.cue"),
        b"FILE \"cd1.flac\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n\
          FILE \"cd2.flac\" WAVE\nTRACK 02 AUDIO\nINDEX 01 00:00:00\n",
    );
    let v = expand_paths(&[root]);
    let names: Vec<_> = v.iter().map(|e| paths::filename(&e.path)).collect();
    assert_eq!(names, ["0 intro.mp3", "cd1.flac", "cd2.flac", "z.mp3"]);
    assert!(!v[0].cue && v[1].cue && v[2].cue && !v[3].cue);
}

// ---------------------------------------------------------------------------
// Files written by the C++ app
// ---------------------------------------------------------------------------
//
// The bytes below were produced by the C++ app's own `save_m3u8`
// (winplayer/core/playlist_io.cpp), called the way win/app.cpp calls it:
// `playlists/<id>.m3u8` with relative paths, built natively on Linux (LF,
// `/`) and with MinGW, run under Wine (CRLF, `\`, drive letters). The
// expected entries are what the C++ `load_playlist_file` read back from them
// on each platform.

/// `playlists/3.m3u8` as the Windows build wrote it (music under `D:\Music`).
pub(crate) const CPP_PLAYLIST_WIN: &str = "#EXTM3U\r\n\
#EXTINF:62,Ann - Inside\r\ninside.mp3\r\n\
#EXTINF:1,Lead\r\n.\\ lead.mp3\r\n\
#EXTINF:-1,#1 Hit\r\n#EXTALB:Alb\r\nsub\\#1 Hit.flac\r\n\
#EXTINF:245,林 雨 - 春の歌\r\n#EXTALB:季节\r\nD:\\Music\\Lib\\春の歌.flac\r\n\
#EXTINF:-1,Line  break\r\n#EXTALB:Al bum\r\nD:\\Music\\Lib/mixed.mp3\r\n\
#EXTINF:210,Disc Artist - Part 2\r\n#EXTALB:Live 1999\r\n#WP-CUE:190.493333,400.013333,2\r\nD:\\Music\\Lib\\image.flac\r\n\
#EXTINF:-1,Disc Artist - Part 3\r\n#EXTALB:Live 1999\r\n#WP-CUE:400.013333,0,3\r\nD:\\Music\\Lib\\image.flac\r\n\
#EXTINF:0,序\r\n#EXTALB:夜曲\r\nD:\\Music\\Lib\\夜曲\\CD1\\01 序.mp3\r\n";

/// The same list as the Linux build wrote it (music under `/srv/Music`).
pub(crate) const CPP_PLAYLIST_LINUX: &str = "#EXTM3U\n\
#EXTINF:62,Ann - Inside\ninside.mp3\n\
#EXTINF:1,Lead\n./ lead.mp3\n\
#EXTINF:-1,#1 Hit\n#EXTALB:Alb\nsub/#1 Hit.flac\n\
#EXTINF:245,林 雨 - 春の歌\n#EXTALB:季节\n/srv/Music/Lib/春の歌.flac\n\
#EXTINF:-1,Line  break\n#EXTALB:Al bum\n/srv/Music/Lib/mixed.mp3\n\
#EXTINF:210,Disc Artist - Part 2\n#EXTALB:Live 1999\n#WP-CUE:190.493333,400.013333,2\n/srv/Music/Lib/image.flac\n\
#EXTINF:-1,Disc Artist - Part 3\n#EXTALB:Live 1999\n#WP-CUE:400.013333,0,3\n/srv/Music/Lib/image.flac\n\
#EXTINF:0,序\n#EXTALB:夜曲\n/srv/Music/Lib/夜曲/CD1/01 序.mp3\n";

/// The hints the C++ reader found in both files, in order:
/// (title, artist, album, duration, track_no, cue, start, end).
#[allow(clippy::type_complexity)]
const CPP_PLAYLIST_HINTS: [(&str, &str, &str, f64, i32, bool, f64, f64); 8] = [
    ("Inside", "Ann", "", 62.0, 0, false, 0.0, 0.0),
    ("Lead", "", "", 1.0, 0, false, 0.0, 0.0),
    ("#1 Hit", "", "Alb", -1.0, 0, false, 0.0, 0.0),
    ("春の歌", "林 雨", "季节", 245.0, 0, false, 0.0, 0.0),
    ("Line  break", "", "Al bum", -1.0, 0, false, 0.0, 0.0),
    (
        "Part 2",
        "Disc Artist",
        "Live 1999",
        210.0,
        2,
        true,
        190.493333,
        400.013333,
    ),
    (
        "Part 3",
        "Disc Artist",
        "Live 1999",
        -1.0,
        3,
        true,
        400.013333,
        0.0,
    ),
    ("序", "", "夜曲", -1.0, 0, false, 0.0, 0.0),
];

fn check_cpp_hints(got: &[PlaylistEntry]) {
    assert_eq!(got.len(), CPP_PLAYLIST_HINTS.len());
    for (e, &(title, artist, album, d, no, cue, start, end)) in got.iter().zip(&CPP_PLAYLIST_HINTS)
    {
        assert_eq!(
            (e.title.as_str(), e.artist.as_str(), e.album.as_str()),
            (title, artist, album)
        );
        assert_eq!((dur(e), e.track_no, e.cue), (d, no, cue), "{title}");
        assert!(near(e.start, start) && near(e.end, end), "{title}");
    }
}

#[test]
fn reads_playlists_written_by_cpp_app() {
    let tmp = TempDir::new("cpp_lists");
    let (win_dir, lin_dir) = (J(tmp.path(), "win"), J(tmp.path(), "lin"));
    let (win_file, lin_file) = (J(&win_dir, "3.m3u8"), J(&lin_dir, "3.m3u8"));
    put(&win_file, CPP_PLAYLIST_WIN.as_bytes());
    put(&lin_file, CPP_PLAYLIST_LINUX.as_bytes());

    let win = load_playlist_file(&win_file).unwrap();
    let lin = load_playlist_file(&lin_file).unwrap();
    check_cpp_hints(&win);
    check_cpp_hints(&lin);
    let paths_of = |v: &[PlaylistEntry]| v.iter().map(|e| e.path.clone()).collect::<Vec<_>>();
    let inside = |dir: &str| {
        vec![
            J(dir, "inside.mp3"),
            J(dir, " lead.mp3"),
            J(&J(dir, "sub"), "#1 Hit.flac"),
        ]
    };
    if cfg!(windows) {
        // As the C++ Windows build read them: separators normalised, the
        // POSIX root taken as the root of the list's drive.
        let mut want = inside(&win_dir);
        for p in [
            "D:\\Music\\Lib\\春の歌.flac",
            "D:\\Music\\Lib\\mixed.mp3",
            "D:\\Music\\Lib\\image.flac",
            "D:\\Music\\Lib\\image.flac",
            "D:\\Music\\Lib\\夜曲\\CD1\\01 序.mp3",
        ] {
            want.push(p.to_owned());
        }
        assert_eq!(paths_of(&win), want);
        let drive = &lin_dir[..2];
        let mut want = inside(&lin_dir);
        for p in [
            "\\srv\\Music\\Lib\\春の歌.flac",
            "\\srv\\Music\\Lib\\mixed.mp3",
            "\\srv\\Music\\Lib\\image.flac",
            "\\srv\\Music\\Lib\\image.flac",
            "\\srv\\Music\\Lib\\夜曲\\CD1\\01 序.mp3",
        ] {
            want.push(format!("{drive}{p}"));
        }
        assert_eq!(paths_of(&lin), want);
    } else {
        // As the C++ Linux build read them: drive paths kept as written
        // with `/` (they show as missing), relative ones resolved.
        let mut want = inside(&win_dir);
        for p in [
            "D:/Music/Lib/春の歌.flac",
            "D:/Music/Lib/mixed.mp3",
            "D:/Music/Lib/image.flac",
            "D:/Music/Lib/image.flac",
            "D:/Music/Lib/夜曲/CD1/01 序.mp3",
        ] {
            want.push(p.to_owned());
        }
        assert_eq!(paths_of(&win), want);
        let mut want = inside(&lin_dir);
        for p in [
            "/srv/Music/Lib/春の歌.flac",
            "/srv/Music/Lib/mixed.mp3",
            "/srv/Music/Lib/image.flac",
            "/srv/Music/Lib/image.flac",
            "/srv/Music/Lib/夜曲/CD1/01 序.mp3",
        ] {
            want.push(p.to_owned());
        }
        assert_eq!(paths_of(&lin), want);
    }
}

#[test]
fn writes_playlists_like_cpp_app() {
    // Read the native C++ file, turn it into tracks as the app does, write
    // it back: the same bytes, except what the C++ app also changes when it
    // reads and saves a list again: the hand-mixed separator is normalised,
    // and a duration written as 0 (under half a second) reads as unknown.
    let tmp = TempDir::new("cpp_write");
    let dir = J(tmp.path(), "playlists");
    let file = J(&dir, "3.m3u8");
    let (src, music) = if cfg!(windows) {
        (CPP_PLAYLIST_WIN, "D:\\Music\\Lib\\")
    } else {
        (CPP_PLAYLIST_LINUX, "/srv/Music/Lib/")
    };
    put(&file, src.as_bytes());
    let tracks: Vec<TrackInfo> = load_playlist_file(&file)
        .unwrap()
        .iter()
        .map(PlaylistEntry::to_track)
        .collect();
    save_m3u8(&file, &tracks, true).unwrap();
    let want = src
        .replace("D:\\Music\\Lib/mixed", "D:\\Music\\Lib\\mixed")
        .replace("#EXTINF:0,", "#EXTINF:-1,");
    assert_eq!(read_all(&file), want);
    assert!(want.contains(&format!("{music}image.flac")));
    // An empty list (a new playlist) is just the header.
    save_m3u8(&file, &[], true).unwrap();
    assert_eq!(read_all(&file), format!("#EXTM3U{NEWLINE}"));
}

/// Deterministic xorshift for the fuzz tests.
fn next(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

#[test]
fn parsers_fuzz_never_panic() {
    // Random playlist-like text through every parser (no file system: the
    // cue sheet has no path), and our own M3U8 read back.
    const PIECES: &[&str] = &[
        "#EXTM3U\n",
        "#EXTINF:",
        "123",
        "-1",
        "12.5",
        ",",
        " - ",
        "Art",
        "\n",
        "\r\n",
        "\r",
        "#EXTALB:",
        "#EXTART:",
        "#WP-CUE:",
        "0.5,",
        "10,",
        "3",
        "a.mp3",
        "sub/b.flac",
        "..\\c.mp3",
        "C:\\M\\d.mp3",
        "/abs/e.mp3",
        "file:///x/%E5%91%A8.mp3",
        "file://srv/s/z.mp3",
        "file:/q.mp3",
        "file://C|/s.mp3",
        "http://h/s.mp3",
        "\"q.mp3\"",
        " ",
        "\t",
        "#",
        "周.mp3",
        " tvg-id=\"x,y\"",
        "%00",
        "%",
        "%e4%b8",
        "\u{FEFF}",
        "[playlist]\n",
        "File",
        "Title",
        "Length",
        "1",
        "999999999",
        "=",
        "FILE ",
        "\"image.wav\" WAVE\n",
        "TRACK ",
        "01",
        " AUDIO\n",
        "INDEX ",
        "01 ",
        "00 ",
        "03:12:37",
        "100000000:00:00",
        "TITLE ",
        "PERFORMER ",
        "REM DATE ",
        "1999-05",
        "\"",
        "😀",
        "e\u{301}",
        "\\\\srv\\share\\x.mp3",
    ];
    let mut seed = 0x2545_F491_4F6C_DD1D_u64;
    for _ in 0..3000 {
        let n = (next(&mut seed) % 50) as usize;
        let text: String = (0..n)
            .map(|_| PIECES[(next(&mut seed) % PIECES.len() as u64) as usize])
            .collect();
        let m3u = parse_m3u(&text, "/base/dir");
        let _ = parse_pls(&text, "/base/dir");
        for e in parse_cue(&text, "") {
            assert!(e.cue && e.start >= 0.0 && (e.end == 0.0 || e.end > e.start));
        }
        assert!(m3u.iter().all(|e| e.duration.is_none_or(|d| d > 0.0)));
        // Our own output reads back to the same paths and CUE ranges.
        let tracks: Vec<TrackInfo> = m3u.iter().map(PlaylistEntry::to_track).collect();
        let back = parse_m3u(&render_m3u8("/base/dir", &tracks, true), "/base/dir");
        let kept: Vec<&TrackInfo> = tracks
            .iter()
            .filter(|t| !t.path.contains(['\r', '\n']) && trim_ws(&t.path) == t.path)
            .collect();
        assert_eq!(back.len(), kept.len(), "{text:?}");
        for (t, e) in kept.iter().zip(&back) {
            // Absolute paths come back as they were; a drive path read on
            // Linux was kept as written and stays so.
            assert!(
                e.path == t.path || e.path == paths::absolute(&t.path),
                "{text:?}: {:?} -> {:?}",
                t.path,
                e.path
            );
            assert_eq!(e.cue, t.cue);
            assert!((e.start - t.start).abs() < 1e-6);
        }
    }
}

#[test]
#[cfg(not(windows))]
fn windows_share_survives_a_save_elsewhere() {
    let dir = TempDir::new("share");
    let file = paths::join(dir.path(), "a.m3u8");
    let song = r"\\server\share\Amber Road.flac";
    std::fs::write(&file, format!("#EXTM3U\r\n{song}\r\n")).unwrap();
    for relative in [true, false] {
        let list = load_playlist_file(&file).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].path, song);
        let tracks: Vec<TrackInfo> = list.iter().map(PlaylistEntry::to_track).collect();
        save_m3u8(&file, &tracks, relative).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.lines().any(|l| l == song), "{text}");
    }
}
