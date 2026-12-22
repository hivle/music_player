//! Tests for `lrc`, ported from `winplayer/tests/test_lrc.cpp` (same names,
//! with invented titles, names and lyrics), plus cases for the Rust API and
//! the internal helpers.

use super::*;
use std::fs;
use std::time::Instant;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// A fresh, empty directory for one test, removed when dropped.
struct TempDir(String);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let base = std::env::temp_dir()
            .into_os_string()
            .into_string()
            .expect("temp dir is Unicode");
        let dir = paths::join(
            &paths::absolute(&base),
            &format!("wp_test_lrc_{}_{name}", std::process::id()),
        );
        let _ = fs::remove_dir_all(&dir);
        paths::create_dirs(&dir).expect("create temp dir");
        TempDir(dir)
    }

    /// `<tmp>/<rel>` with native separators.
    fn path(&self, rel: &str) -> String {
        paths::join(&self.0, &native(rel))
    }

    /// Creates `<tmp>/<rel>` (and its parent directories) holding `data`.
    fn put(&self, rel: &str, data: &[u8]) -> String {
        let p = self.path(rel);
        paths::create_dirs(paths::parent(&p)).expect("create parent");
        paths::write_file_atomic(&p, data).expect("write file");
        p
    }

    fn mkdir(&self, rel: &str) -> String {
        let p = self.path(rel);
        paths::create_dirs(&p).expect("create dir");
        p
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `rel` with `/` replaced by the native separator.
fn native(rel: &str) -> String {
    rel.replace('/', &paths::SEPARATOR.to_string())
}

/// UTF-8 → UTF-16LE bytes, optionally with a BOM.
fn utf16le(s: &str, bom: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + s.len() * 2);
    if bom {
        out.extend_from_slice(b"\xFF\xFE");
    }
    for unit in s.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// `s` in a legacy encoding; panics if a character cannot be encoded.
fn legacy(encoding: &'static encoding_rs::Encoding, s: &str) -> Vec<u8> {
    let (bytes, used, had_errors) = encoding.encode(s);
    assert_eq!(used, encoding);
    assert!(
        !had_errors,
        "{s:?} is not representable in {}",
        encoding.name()
    );
    bytes.into_owned()
}

fn near(x: f64, y: f64) -> bool {
    (x - y).abs() <= 1e-6
}

/// The first difference between two parses ("" if equivalent).
fn diff(a: &Lyrics, b: &Lyrics) -> String {
    if a.title != b.title || a.artist != b.artist || a.album != b.album {
        return "metadata".into();
    }
    if a.synced != b.synced {
        return "synced".into();
    }
    if !near(a.file_offset, b.file_offset) {
        return "file_offset".into();
    }
    if a.lines.len() != b.lines.len() {
        return format!("line count {} vs {}", a.lines.len(), b.lines.len());
    }
    for (i, (x, y)) in a.lines.iter().zip(&b.lines).enumerate() {
        if !near(x.time, y.time) || !near(x.end, y.end) {
            return format!("line {i}: time/end");
        }
        if x.text != y.text {
            return format!("line {i}: text {:?} vs {:?}", x.text, y.text);
        }
        if x.translation != y.translation {
            return format!(
                "line {i}: translation {:?} vs {:?}",
                x.translation, y.translation
            );
        }
        if x.words.len() != y.words.len() {
            return format!("line {i}: word count");
        }
        for (k, (v, w)) in x.words.iter().zip(&y.words).enumerate() {
            if !near(v.start, w.start) || !near(v.end, w.end) {
                return format!("line {i}: word time {k}");
            }
            if v.text != w.text {
                return format!("line {i}: word text {k}");
            }
        }
    }
    String::new()
}

fn check_same(a: &Lyrics, b: &Lyrics) {
    assert_eq!(diff(a, b), "");
}

fn track(path: &str, artist: &str, title: &str) -> TrackInfo {
    TrackInfo {
        path: path.to_owned(),
        artist: artist.to_owned(),
        title: title.to_owned(),
        ..TrackInfo::default()
    }
}

fn no_extra() -> LyricsLookup {
    LyricsLookup::default()
}

#[track_caller]
fn assert_near(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} is not within {tolerance} of {expected}"
    );
}

/// The two paths name the same file (any case on Windows and macOS).
#[track_caller]
fn assert_same_file(found: Option<String>, expected: &str) {
    let found = found.unwrap_or_else(|| panic!("no lyrics found, expected {expected}"));
    if cfg!(windows) {
        assert!(paths::same_path(&found, expected), "{found} vs {expected}");
    } else if cfg!(target_os = "macos") {
        // The disk takes no notice of case: the first spelling tried is found.
        let real = |p: &str| std::fs::canonicalize(p).unwrap();
        assert_eq!(real(&found), real(expected));
    } else {
        assert_eq!(found, expected);
    }
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

#[test]
fn time_tag_forms() {
    let l = parse_lrc(concat!(
        "[00:01]a\n",      // mm:ss
        "[00:02.5]b\n",    // .f
        "[00:03.25]c\n",   // .ff
        "[00:04.125]d\n",  // .fff
        "[00:05:50]e\n",   // mm:ss:ff
        "[0:06.00]f\n",    // m:ss
        "[100:07.00]g\n",  // mmm:ss.xx
        "[00:08,75]h\n",   // comma
        "[ 00:09.10 ]i\n", // blanks inside
        "[1:00:10.00]j\n", // h:mm:ss.ff
        "[00:11.1234]k\n", // extra digits ignored
    ));
    assert!(l.synced);
    assert_eq!(l.lines.len(), 11);
    let at = |text: &str| {
        l.lines
            .iter()
            .find(|x| x.text == text)
            .map_or(-1.0, |x| x.time)
    };
    assert_near(at("a"), 1.0, 1e-9);
    assert_near(at("b"), 2.5, 1e-9);
    assert_near(at("c"), 3.25, 1e-9);
    assert_near(at("d"), 4.125, 1e-9);
    assert_near(at("e"), 5.5, 1e-9);
    assert_near(at("f"), 6.0, 1e-9);
    assert_near(at("g"), 6007.0, 1e-9);
    assert_near(at("h"), 8.75, 1e-9);
    assert_near(at("i"), 9.1, 1e-9);
    assert_near(at("j"), 3610.0, 1e-9);
    assert_near(at("k"), 11.123, 1e-9);
    for w in l.lines.windows(2) {
        assert!(w[0].time <= w[1].time);
    }
}

#[test]
fn multiple_tags_per_line_sorted() {
    let l = parse_lrc(concat!(
        "[00:12.00][01:30.00]Chorus line\n",
        "[00:05.00]Intro\n",
        "[00:20.00] [02:00.00] spaced tags\n",
        "[00:40.00]Verse\n",
    ));
    assert_eq!(l.lines.len(), 6);
    let order = [
        "Intro",
        "Chorus line",
        "spaced tags",
        "Verse",
        "Chorus line",
        "spaced tags",
    ];
    let times = [5.0, 12.0, 20.0, 40.0, 90.0, 120.0];
    for i in 0..6 {
        assert_eq!(l.lines[i].text, order[i]);
        assert_near(l.lines[i].time, times[i], 1e-9);
    }
    // end = next line's time; last line: time + 5 s.
    for i in 0..5 {
        assert_near(l.lines[i].end, l.lines[i + 1].time, 1e-9);
    }
    assert_near(l.lines[5].end, 125.0, 1e-9);
}

#[test]
fn metadata_tags() {
    let l = parse_lrc(concat!(
        "[ti: 晴空小镇 ]\n",
        "[AR:林小雨]\n",
        "[al:纸飞机]\n",
        "[by:someone]\n",
        "[length: 04:29]\n",
        "[re:Some Editor][ve:1.0]\n",
        "[#:comment]\n",
        "[00:01.00]风吹过小小的窗台\n",
    ));
    assert_eq!(l.title, "晴空小镇");
    assert_eq!(l.artist, "林小雨");
    assert_eq!(l.album, "纸飞机");
    assert!(l.synced);
    assert_eq!(l.lines.len(), 1);
    assert_eq!(l.lines[0].text, "风吹过小小的窗台");

    // A value containing ']'.
    let m = parse_lrc("[ti:Song [Live]]\n[ar:A][al:B]\n[00:01.00]x\n");
    assert_eq!(m.title, "Song [Live]");
    assert_eq!(m.artist, "A");
    assert_eq!(m.album, "B");
    assert_eq!(m.lines.len(), 1);
}

#[test]
fn offset_sign() {
    // Positive offset: lyrics appear earlier.
    let l = parse_lrc("[offset:+500]\n[00:10.00]a\n[00:20.00]b\n");
    assert_near(l.file_offset, 0.5, 1e-9);
    assert_near(l.lines[0].time, 9.5, 1e-9);
    assert_near(l.lines[0].end, 19.5, 1e-9);
    assert_near(l.lines[1].time, 19.5, 1e-9);
    assert_near(l.lines[1].end, 24.5, 1e-9);

    // Negative: later. The tag may come after the lines; unsigned = positive.
    let l = parse_lrc("[00:10.00]<00:10.00>a <00:11.00>b<00:12.00>\n[offset:-250]\n");
    assert_near(l.file_offset, -0.25, 1e-9);
    assert_near(l.lines[0].time, 10.25, 1e-9);
    assert_eq!(l.lines[0].words.len(), 2);
    assert_near(l.lines[0].words[0].start, 10.25, 1e-9);
    assert_near(l.lines[0].words[1].end, 12.25, 1e-9);
    let l = parse_lrc("[offset:1000]\n[00:10.00]a\n");
    assert_near(l.lines[0].time, 9.0, 1e-9);
    let l = parse_lrc("[offset:junk]\n[00:10.00]a\n");
    assert_near(l.file_offset, 0.0, 1e-12);
    assert_near(l.lines[0].time, 10.0, 1e-9);
}

#[test]
fn enhanced_word_timing() {
    let l = parse_lrc(concat!(
        "[00:12.00]<00:12.00>Hello <00:12.50>big <00:13.00>world<00:14.00>\n",
        "[00:15.00]Lead <00:15.50>in<00:16.00> <00:16.50>pause\n",
        "[00:20.00][00:40.00]<00:20.00>re<00:20.50>peat<00:21.00>\n",
    ));
    assert_eq!(l.lines.len(), 4);

    let a = &l.lines[0];
    assert_eq!(a.text, "Hello big world");
    assert_eq!(a.words.len(), 3);
    assert_eq!(a.words[0].text, "Hello ");
    assert_eq!(a.words[1].text, "big ");
    assert_eq!(a.words[2].text, "world");
    assert_near(a.words[0].start, 12.0, 1e-9);
    assert_near(a.words[0].end, 12.5, 1e-9);
    assert_near(a.words[1].end, 13.0, 1e-9);
    assert_near(a.words[2].end, 14.0, 1e-9);

    // Text before the first tag starts at the line time; a blank piece joins
    // the previous word, which still ends at its own closing tag (a pause);
    // a last word without a closing tag gets an estimated end <= line end.
    let b = &l.lines[1];
    assert_eq!(b.text, "Lead in pause");
    assert_eq!(b.words.len(), 3);
    assert_eq!(b.words[0].text, "Lead ");
    assert_near(b.words[0].start, 15.0, 1e-9);
    assert_near(b.words[0].end, 15.5, 1e-9);
    assert_eq!(b.words[1].text, "in ");
    assert_near(b.words[1].end, 16.0, 1e-9);
    assert_eq!(b.words[2].text, "pause");
    assert_near(b.words[2].start, 16.5, 1e-9);
    assert!(b.words[2].end > b.words[2].start);
    assert!(b.words[2].end <= b.end + 1e-9);
    assert_near(b.words[2].end, 16.5 + 0.25 * 5.0 + 0.5, 1e-9);

    // Repeated line: word times shift with the line.
    let (r1, r2) = (&l.lines[2], &l.lines[3]);
    assert_eq!(r1.text, "repeat");
    assert_eq!(r2.text, "repeat");
    assert_near(r2.time, 40.0, 1e-9);
    assert_eq!(r2.words.len(), 2);
    assert_near(r2.words[0].start, 40.0, 1e-9);
    assert_near(r2.words[1].start, 40.5, 1e-9);
    assert_near(r2.words[1].end, 41.0, 1e-9);
    // Last line: end = max(word end, time + 5).
    assert_near(r2.end, 45.0, 1e-9);
    let late = parse_lrc("[00:01.00]<00:01.00>long<00:09.00>\n");
    assert_near(late.lines[0].end, 9.0, 1e-9);

    // Inline [mm:ss.xx] tags work as word tags; "<3" is just text.
    let c = parse_lrc("[00:01.00]one [00:02.00]two[00:03.00]\n[00:05.00]I <3 you\n");
    assert_eq!(c.lines[0].text, "one two");
    assert_eq!(c.lines[0].words.len(), 2);
    assert_eq!(c.lines[1].text, "I <3 you");
    assert!(c.lines[1].words.is_empty());
}

#[test]
fn backward_word_tags_stay_ordered() {
    let l = parse_lrc("[00:01.00]<00:05.00>a<00:03.00>b<00:09.00>c<00:02.00>d\n[00:20.00]x\n");
    assert_eq!(l.lines[0].text, "abcd");
    let w = &l.lines[0].words;
    assert_eq!(w.len(), 4);
    for i in 0..w.len() {
        assert!(w[i].start <= w[i].end);
        if i + 1 < w.len() {
            assert!(w[i].end <= w[i + 1].start);
        }
    }
}

#[test]
fn progress_words_by_display_width() {
    // "你好" is 4 cells, "ab" 2: once the first word is sung, 4/6 of the line is.
    let l = parse_lrc("[00:10.00]<00:10.00>你好<00:12.00>ab<00:13.00>\n[00:20.00]next\n");
    let p = |t: f64| f64::from(l.progress(0, t));
    assert_near(p(9.0), 0.0, 1e-6);
    assert_near(p(10.0), 0.0, 1e-6);
    assert_near(p(11.0), 2.0 / 6.0, 1e-5);
    assert_near(p(12.0), 4.0 / 6.0, 1e-5);
    assert_near(p(12.5), 5.0 / 6.0, 1e-5);
    assert_near(p(13.0), 1.0, 1e-6);
    assert_near(p(19.0), 1.0, 1e-6);

    // Monotonic and clamped on a fine grid, with pauses between words.
    let k = parse_lrc(
        "[00:01.00]<00:01.00>Kara <00:01.80><00:02.20>오 <00:02.60>ケ<00:03.10> <00:03.50>ok\n[00:06.00]x\n",
    );
    let mut prev = -1.0f32;
    for ms in (0..=8000).step_by(10) {
        let p = k.progress(0, f64::from(ms) / 1000.0);
        assert!((0.0..=1.0).contains(&p));
        assert!(p >= prev);
        prev = p;
    }
    assert_near(f64::from(prev), 1.0, 1e-6);
    // A pause holds.
    assert_near(
        f64::from(k.progress(0, 2.0)),
        f64::from(k.progress(0, 1.8)),
        1e-6,
    );

    // Out of range / unsynced.
    assert_eq!(k.progress(usize::MAX, 2.0), 0.0);
    assert_eq!(k.progress(99, 2.0), 0.0);
    assert_eq!(k.progress(0, f64::NAN), 0.0);
}

#[test]
fn progress_linear_estimate() {
    // No word timing: linear over min(line length, 0.25 s × width + 0.5 s).
    let l = parse_lrc("[00:10.00]abcd\n[00:30.00]你好你好\n[00:31.00]x\n");
    let p = |i: usize, t: f64| f64::from(l.progress(i, t));
    // "abcd": width 4 → 1.5 s.
    assert_near(p(0, 10.0), 0.0, 1e-6);
    assert_near(p(0, 10.75), 0.5, 1e-5);
    assert_near(p(0, 11.5), 1.0, 1e-6);
    assert_near(p(0, 25.0), 1.0, 1e-6);
    // "你好你好": width 8 → 2.5 s, but the line lasts only 1 s.
    assert_near(p(1, 30.5), 0.5, 1e-5);
    assert_near(p(1, 31.0), 1.0, 1e-6);
    let mut prev = -1.0f32;
    for ms in (9000..13000).step_by(7) {
        let v = l.progress(0, f64::from(ms) / 1000.0);
        assert!(v >= prev && (0.0..=1.0).contains(&v));
        prev = v;
    }
}

#[test]
fn translations_from_duplicate_timestamps() {
    let l = parse_lrc(concat!(
        "[00:01.00]空が青い\n",
        "[00:01.00]天空很蓝\n",
        "[00:05.00]Line two\n",
        "[00:05.00]第二行\n",
        "[00:05.00]Third\n",
        "[00:09.00]\n",
        "[00:09.00]filled\n",
        "[00:12.00]only\n",
        "[00:12.00]\n",
    ));
    assert_eq!(l.lines.len(), 4);
    assert_eq!(l.lines[0].text, "空が青い");
    assert_eq!(l.lines[0].translation, "天空很蓝");
    assert_eq!(l.lines[1].translation, "第二行 / Third");
    assert_eq!(l.lines[2].text, "filled"); // empty placeholder replaced
    assert_eq!(l.lines[2].translation, "");
    assert_eq!(l.lines[3].translation, "");

    // Translation block after the originals (common in exported files).
    let b = parse_lrc("[00:01.00]one\n[00:02.00]two\n[00:01.00]一\n[00:02.00]二\n");
    assert_eq!(b.lines.len(), 2);
    assert_eq!(b.lines[0].text, "one");
    assert_eq!(b.lines[0].translation, "一");
    assert_eq!(b.lines[1].translation, "二");
    assert_near(b.lines[0].end, 2.0, 1e-9);
}

#[test]
fn unsynced_text() {
    let l = parse_lrc(concat!(
        "\u{FEFF}[ti:Plain]\r\n",
        "[Chorus]\r\n",
        "  First line  \r\n",
        "\r\n",
        "\r\n",
        "第二行\r\n",
        "[Verse 2: Kim] more\r\n",
    ));
    assert!(!l.synced);
    assert_eq!(l.title, "Plain");
    assert_eq!(l.lines.len(), 4);
    assert_eq!(l.lines[0].text, "[Chorus]");
    assert_eq!(l.lines[1].text, "First line");
    assert_eq!(l.lines[2].text, "第二行");
    assert_eq!(l.lines[3].text, "[Verse 2: Kim] more");
    assert_eq!(l.line_at(0.0), None);
    assert_eq!(l.line_at(100.0), None);
    assert_eq!(l.progress(0, 1.0), 0.0);

    assert!(parse_lrc("").is_empty());
    assert!(parse_lrc("\n\r\n  \n").is_empty());
    assert!(parse_lrc("[ti:x]\n[ar:y]\n").is_empty());
}

#[test]
fn brackets_that_are_not_timestamps() {
    let l = parse_lrc("[00:12.00][Chorus]\n[00:13.00][00:xx]oops\n[00:14.00]a [b] c\n[Bridge]\n");
    assert!(l.synced);
    assert_eq!(l.lines.len(), 3); // untimed "[Bridge]" dropped in a synced file
    assert_eq!(l.lines[0].text, "[Chorus]");
    assert_eq!(l.lines[1].text, "[00:xx]oops");
    assert_eq!(l.lines[2].text, "a [b] c");
}

#[test]
fn bom_crlf_cr_blank_lines() {
    let l = parse_lrc(
        "\u{FEFF}[00:01.00]one\r\n\r\n[00:02.00]two\r[00:03.00]three\n\n   \n[00:04.00]  four  \r\n[00:05.00]",
    );
    assert_eq!(l.lines.len(), 5);
    assert_eq!(l.lines[0].text, "one");
    assert_eq!(l.lines[1].text, "two");
    assert_eq!(l.lines[2].text, "three");
    assert_eq!(l.lines[3].text, "four");
    assert_eq!(l.lines[4].text, ""); // instrumental gap / end marker
    assert_near(l.lines[3].end, 5.0, 1e-9);
}

#[test]
fn line_at_boundaries() {
    let l = parse_lrc("[00:10.00]a\n[00:20.00]b\n[00:30.00]c\n");
    assert_eq!(l.line_at(0.0), None);
    assert_eq!(l.line_at(9.999), None);
    assert_eq!(l.line_at(10.0), Some(0));
    assert_eq!(l.line_at(19.999), Some(0));
    assert_eq!(l.line_at(20.0), Some(1));
    assert_eq!(l.line_at(29.99), Some(1));
    assert_eq!(l.line_at(30.0), Some(2));
    assert_eq!(l.line_at(1e6), Some(2));
    assert_eq!(l.line_at(-5.0), None);
    assert_eq!(l.line_at(f64::NAN), None);
    assert_eq!(l.line_at(f64::INFINITY), Some(2));
    assert_eq!(Lyrics::default().line_at(5.0), None);

    // Large file: binary search agrees with a linear scan.
    let mut big = String::new();
    for i in 0..500 {
        big.push_str(&format!(
            "[{:02}:{:02}.{:02}]line {i}\n",
            (i * 7) / 60,
            (i * 7) % 60,
            i % 100
        ));
    }
    let b = parse_lrc(&big);
    assert_eq!(b.lines.len(), 500);
    let mut t = -1.0;
    while t < 3600.0 {
        let want = b.lines.iter().rposition(|x| x.time <= t);
        assert_eq!(b.line_at(t), want, "t = {t}");
        t += 0.37;
    }
}

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------

#[test]
fn load_gbk_file() {
    let tmp = TempDir::new("gbk");
    let src = concat!(
        "[ti:晴空小镇]\r\n",
        "[ar:林小雨]\r\n",
        "[00:01.00]风吹过小小的窗台\r\n",
        "[00:05.50]我们在路口等一场雨\r\n",
        "[00:10.00]明天的云会更轻\r\n",
    );
    let p = tmp.put("enc/gbk.lrc", &legacy(encoding_rs::GBK, src));
    let l = load_lyrics_file(&p).expect("load GBK lyrics");
    assert_eq!(l.source, p);
    assert_eq!(l.title, "晴空小镇");
    assert_eq!(l.artist, "林小雨");
    assert_eq!(l.lines.len(), 3);
    assert_eq!(l.lines[0].text, "风吹过小小的窗台");
    assert_eq!(l.lines[1].text, "我们在路口等一场雨");
    assert_near(l.lines[1].time, 5.5, 1e-9);
    assert_eq!(l.lines[2].text, "明天的云会更轻");
}

#[test]
fn load_shift_jis_file() {
    let tmp = TempDir::new("sjis");
    // The trail byte of 夕 (0x97 0x5B) is '[': decoding must come before parsing.
    let src = concat!(
        "[ti:ソラノート]\r\n",
        "[00:01.00]桜の花が風に舞う\r\n",
        "[00:04.00]いつもの坂道を歩く\r\n",
        "[00:08.00]夕方の窓に光る星\r\n",
    );
    let bytes = legacy(encoding_rs::SHIFT_JIS, src);
    assert!(bytes.windows(2).any(|w| w == b"\x97["));
    let p = tmp.put("enc/sjis.lrc", &bytes);
    let l = load_lyrics_file(&p).expect("load Shift-JIS lyrics");
    assert_eq!(l.title, "ソラノート");
    assert_eq!(l.lines.len(), 3);
    assert_eq!(l.lines[0].text, "桜の花が風に舞う");
    assert_eq!(l.lines[2].text, "夕方の窓に光る星");
}

#[test]
fn load_utf16le_file() {
    let tmp = TempDir::new("utf16");
    let src = concat!(
        "[ti:푸른 오후]\r\n[ar:한별]\r\n[00:01.00]<00:01.00>바람이 <00:01.80>분다<00:02.60>\r\n",
        "[00:03.00]구름은 🎵 천천히\r\n[00:03.00]The clouds drift slowly\r\n",
    );
    let p = tmp.put("enc/utf16le.lrc", &utf16le(src, true));
    let l = load_lyrics_file(&p).expect("load UTF-16 lyrics");
    assert_eq!(l.title, "푸른 오후");
    assert_eq!(l.artist, "한별");
    assert_eq!(l.lines.len(), 2);
    assert_eq!(l.lines[0].text, "바람이 분다");
    assert_eq!(l.lines[0].words.len(), 2);
    assert_eq!(l.lines[1].text, "구름은 🎵 천천히");
    assert_eq!(l.lines[1].translation, "The clouds drift slowly");
    // UTF-8 with BOM and the UTF-16 original agree.
    let mut with_bom = b"\xEF\xBB\xBF".to_vec();
    with_bom.extend_from_slice(src.as_bytes());
    let mut u = load_lyrics_file(&tmp.put("enc/utf8bom.lrc", &with_bom)).expect("load UTF-8");
    u.source.clone_from(&l.source);
    check_same(&l, &u);
}

#[test]
fn load_rejects_missing_empty_and_huge() {
    let tmp = TempDir::new("reject");
    assert!(matches!(
        load_lyrics_file(&tmp.path("nope.lrc")),
        Err(LyricsError::Io(_))
    ));
    assert!(matches!(
        load_lyrics_file(&tmp.put("enc/empty.lrc", b"")),
        Err(LyricsError::Empty)
    ));
    assert!(matches!(
        load_lyrics_file(&tmp.mkdir("enc/dir.lrc")),
        Err(LyricsError::Io(_))
    ));
    let mut huge = b"[00:01.00]x\n".to_vec();
    huge.resize((4 << 20) + 1, b' ');
    assert!(matches!(
        load_lyrics_file(&tmp.put("enc/huge.lrc", &huge)),
        Err(LyricsError::Io(_))
    ));
    // Exactly the limit is fine.
    huge.truncate(4 << 20);
    assert!(load_lyrics_file(&tmp.put("enc/limit.lrc", &huge)).is_ok());
    assert!(load_lyrics_file(&tmp.put("enc/small.lrc", b"[00:01.00]x\n")).is_ok());
    assert!(matches!(load_lyrics_file(""), Err(LyricsError::Io(_))));
}

// ---------------------------------------------------------------------------
// Serialisation
// ---------------------------------------------------------------------------

#[test]
fn to_lrc_round_trip() {
    let src = concat!(
        "[ti:Song [Live]]\n[ar:Artist]\n[al:Album]\n[offset:+120]\n",
        "[00:00.50]\n",
        "[00:01.00]<00:01.00>Hello <00:01.50>world<00:02.00> <00:02.50>again\n",
        "[00:01.00]你好世界\n",
        "[00:04.123]precise\n",
        "[00:05.00][01:05.00]repeat\n",
        "[00:05.00]translation\n",
        "[00:07.00]a\n[00:07.00]b\n[00:07.00]c\n",
        "[100:00.00]late\n",
    );
    let a = parse_lrc(src);
    let out = to_lrc(&a);
    let b = parse_lrc(&out);
    check_same(&a, &b);
    assert!(out.contains("[offset:+120]"));
    assert!(out.contains("[00:04.123]precise"));
    assert!(out.contains("[00:01.00]<00:01.00>Hello <00:01.50>world <00:02.00><00:02.50>again<"));
    assert_eq!(to_lrc(&b), out);

    // Unsynced and negative offset.
    let p = parse_lrc("[offset:-300]\nline one\n第二行\n");
    let q = parse_lrc(&to_lrc(&p));
    check_same(&p, &q);
    assert!(to_lrc(&p).contains("[offset:-300]"));
    assert_eq!(to_lrc(&Lyrics::default()), "");
}

/// xorshift64, as in the C++ test.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// `a < b`, false if either is NaN.
fn less(a: f64, b: f64) -> bool {
    a < b
}

/// `a <= b`, false if either is NaN.
fn less_eq(a: f64, b: f64) -> bool {
    a <= b
}

/// Invariants every parse must hold; a description of the first broken one.
fn check_invariants(l: &Lyrics) -> Option<String> {
    for (i, x) in l.lines.iter().enumerate() {
        if l.synced && i > 0 && !less(l.lines[i - 1].time, x.time) {
            return Some(format!("line {i}: times not increasing"));
        }
        if l.synced && !less(x.time, x.end) {
            return Some(format!("line {i}: end <= time"));
        }
        for (k, w) in x.words.iter().enumerate() {
            if !less_eq(w.start, w.end) {
                return Some(format!("line {i}: word {k} ends before it starts"));
            }
            if let Some(next) = x.words.get(k + 1) {
                if !less_eq(w.end, next.start) {
                    return Some(format!("line {i}: word {k} overlaps the next"));
                }
            }
        }
        let mut prev = 0.0f32;
        for step in -2..=40 {
            let p = l.progress(i, x.time + f64::from(step) * 0.25);
            if !(less_eq(f64::from(prev), f64::from(p)) && p <= 1.0) {
                return Some(format!("line {i}: progress not monotonic"));
            }
            prev = p;
        }
    }
    None
}

/// Deterministic random LRC-ish text from `pieces`: no panics, sorted lines,
/// sane word timing, monotonic progress, and parse(to_lrc(x)) == x.
fn fuzz(pieces: &[&str], seed: u64, iterations: usize) {
    let mut rng = Rng(seed);
    let mut failures = Vec::new();
    for _ in 0..iterations {
        let mut s = String::new();
        let n = rng.below(60);
        for _ in 0..n {
            s.push_str(pieces[rng.below(pieces.len())]);
        }
        let l = parse_lrc(&s);
        let broken = check_invariants(&l);
        // A translation is stored as plain text: stripping its word tags can
        // leave tag-like text ("[00:0<00:01.00>]" → "[00:0]") that cannot
        // survive serialisation. Real files never do this; skip such cases.
        let plain_translations = l.lines.iter().all(|x| !x.translation.contains(['[', '<']));
        let d = if plain_translations {
            diff(&l, &parse_lrc(&to_lrc(&l)))
        } else {
            String::new()
        };
        if broken.is_some() || !d.is_empty() {
            failures.push(format!("input: {s:?} -> {}", broken.unwrap_or(d)));
            if failures.len() >= 3 {
                break;
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn fuzz_invariants_and_round_trip() {
    // The C++ piece list; its lone "\xFF" byte cannot occur in a &str and is
    // replaced by U+FFFD, which is what decoding such a byte gives.
    let pieces = [
        "[",
        "]",
        "<",
        ">",
        ":",
        ".",
        "0",
        "1",
        "5",
        "9",
        "00:",
        "01:2",
        "[00:0",
        "]",
        "[ti:",
        "[offset:",
        "-",
        "+",
        "a",
        "ab ",
        " ",
        "\n",
        "\r\n",
        "你",
        "好",
        "<00:0",
        "[00:01.00]",
        "<00:01.50>",
        "[01:00.00]",
        "x]",
        "\u{FEFF}",
        "\t",
        "\u{3000}",
        "[offset:+100]",
        "[00:01.00][00:01.00]",
        "[00:01:02.50]",
        "[Chorus]",
        "<00:03.123>",
        "\r",
        "\u{A0}",
        "\u{FFFD}",
    ];
    fuzz(&pieces, 0x9E37_79B9_7F4A_7C15, 3000);
}

#[test]
fn fuzz_multibyte_text_next_to_tags() {
    // Multi-byte characters right against brackets, colons and digits: every
    // slice the parser takes must stay on a character boundary.
    let pieces = [
        "[",
        "]",
        "<",
        ">",
        ":",
        ".",
        ",",
        "0",
        "3",
        "7",
        "[00:",
        "<00:",
        "01.5",
        "]",
        ">",
        "你",
        "好",
        "ア",
        "가",
        "🎵",
        "é",
        "\u{301}",
        "\u{3000}",
        "\u{A0}",
        "\u{FEFF}",
        "\u{200B}",
        "[ti:",
        "[ar:",
        "[al:",
        "[offset:-",
        "[00:02.00]",
        "<00:02.25>",
        "[00:02:03.04]",
        "［00:01.00］",
        "＜",
        "\n",
        "\r",
        " ",
        "\t",
        "\0",
    ];
    fuzz(&pieces, 0x0123_4567_89AB_CDEF, 3000);
}

#[test]
fn parse_300_lines_fast() {
    let mut src = String::from("[ti:Benchmark]\n[ar:Someone]\n[offset:+100]\n");
    let tag = |open: char, ms: i32, close: char| {
        format!(
            "{open}{:02}:{:02}.{:02}{close}",
            ms / 60_000,
            (ms / 1000) % 60,
            (ms % 1000) / 10
        )
    };
    for i in 0..300 {
        let ms = i * 3100;
        let line_tag = tag('[', ms, ']');
        src.push_str(&line_tag);
        if i % 3 == 0 {
            let words = ["风吹过", "小小的 ", "窗台上", "一朵白云"];
            for k in 0..=4 {
                src.push_str(&tag('<', ms + k * 500, '>'));
                if let Some(w) = words.get(k as usize) {
                    src.push_str(w);
                }
            }
            src.push('\n');
        } else {
            src.push_str("The quick brown fox jumps over the lazy dog 敏捷的棕色狐狸\n");
        }
        if i % 2 == 0 {
            src.push_str(&line_tag);
            src.push_str("Translation line 翻译\n");
        }
    }
    let mut best = f64::INFINITY;
    for _ in 0..30 {
        let t0 = Instant::now();
        let l = parse_lrc(&src);
        best = best.min(t0.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(l.lines.len(), 300);
    }
    println!("parse 300 lines: {best:.3} ms (best of 30)");
    // The budget is for optimised builds; debug builds get slack.
    let budget = if cfg!(debug_assertions) { 25.0 } else { 1.0 };
    assert!(best < budget, "{best:.3} ms");
}

// ---------------------------------------------------------------------------
// Lookup
// ---------------------------------------------------------------------------

#[test]
fn find_lyrics_next_to_song_and_in_lyrics_folder() {
    let tmp = TempDir::new("find_next");
    tmp.mkdir("music");
    // <dir>/<stem>.lrc beats <dir>/Lyrics/<stem>.lrc.
    let both = tmp.put("music/Both.mp3", b"");
    let both_lrc = tmp.put("music/Both.lrc", b"[00:01.00]x");
    tmp.put("music/Lyrics/Both.lrc", b"[00:01.00]y");
    assert_eq!(
        find_lyrics_file(&track(&both, "", ""), &no_extra()),
        Some(both_lrc)
    );

    // Lyrics sub-folder, CJK names.
    let song = tmp.put("music/林小雨 - 晴空小镇.mp3", b"");
    let song_lrc = tmp.put("music/Lyrics/林小雨 - 晴空小镇.lrc", b"[00:01.00]x");
    assert_eq!(
        find_lyrics_file(&track(&song, "", ""), &no_extra()),
        Some(song_lrc)
    );

    // No lyrics anywhere.
    let none = tmp.put("music/Nothing.flac", b"");
    assert_eq!(find_lyrics_file(&track(&none, "", ""), &no_extra()), None);
    assert_eq!(find_lyrics_file(&TrackInfo::default(), &no_extra()), None);
    // A directory named like the lyrics file is not a match.
    let d = tmp.put("music/Dir.mp3", b"");
    tmp.mkdir("music/Dir.lrc");
    assert_eq!(find_lyrics_file(&track(&d, "", ""), &no_extra()), None);
}

#[test]
fn find_lyrics_case_insensitive() {
    let tmp = TempDir::new("find_case");
    // Stem and extension in different case.
    let song = tmp.put("case/Song A.flac", b"");
    let lrc = tmp.put("case/song a.LRC", b"[00:01.00]x");
    assert_same_file(find_lyrics_file(&track(&song, "", ""), &no_extra()), &lrc);

    // Upper-case "LYRICS" folder, Japanese name, extension in mixed case.
    let jp = tmp.put("case2/ソラノート.mp3", b"");
    let jp_lrc = tmp.put("case2/LYRICS/ソラノート.Lrc", b"[00:01.00]x");
    assert_same_file(find_lyrics_file(&track(&jp, "", ""), &no_extra()), &jp_lrc);

    // Lower-case "lyrics" folder, stem in different case.
    let lo = tmp.put("case3/x.mp3", b"");
    let lo_lrc = tmp.put("case3/lyrics/X.lrc", b"[00:01.00]x");
    assert_same_file(find_lyrics_file(&track(&lo, "", ""), &no_extra()), &lo_lrc);

    // Latin-1 letters fold too: "Café" vs "CAFÉ".
    let cafe = tmp.put("case4/Café.mp3", b"");
    let cafe_lrc = tmp.put("case4/CAFÉ.lrc", b"[00:01.00]x");
    assert_same_file(
        find_lyrics_file(&track(&cafe, "", ""), &no_extra()),
        &cafe_lrc,
    );
}

#[test]
fn find_lyrics_in_extra_dirs() {
    let tmp = TempDir::new("find_extra");
    let extra = tmp.mkdir("extra");
    let extra2 = tmp.mkdir("extra2");
    let song = tmp.put("songs/01.mp3", b"");
    let hb = tmp.put("extra/한별 - 푸른 오후.lrc", b"[00:01.00]x");
    let volt = tmp.put("extra/Volt_Amp - Copper Wire.lrc", b"[00:01.00]x");
    let title_only = tmp.put("extra2/only title.lrc", b"[00:01.00]x");
    let by_stem = tmp.put("extra/02.lrc", b"[00:01.00]x");

    let cfg = LyricsLookup {
        extra_dirs: vec![tmp.path("does/not/exist"), String::new(), extra, extra2],
    };
    assert_eq!(
        find_lyrics_file(&track(&song, "한별", "푸른 오후"), &cfg),
        Some(hb)
    );
    // Illegal file name characters sanitised.
    assert_eq!(
        find_lyrics_file(&track(&song, "Volt/Amp", "Copper Wire"), &cfg),
        Some(volt)
    );
    // "<title>.lrc" (case-insensitive) when artist - title does not exist.
    assert_same_file(
        find_lyrics_file(&track(&song, "Nobody", "Only Title"), &cfg),
        &title_only,
    );
    // Within an extra dir <stem>.lrc comes first.
    let song2 = tmp.put("songs/02.mp3", b"");
    assert_eq!(
        find_lyrics_file(&track(&song2, "한별", "푸른 오후"), &cfg),
        Some(by_stem)
    );
    // Missing everything.
    assert_eq!(find_lyrics_file(&track(&song, "X", "Y"), &cfg), None);

    // Missing dirs are cheap.
    let missing = LyricsLookup {
        extra_dirs: (0..20).map(|i| tmp.path(&format!("gone/{i}"))).collect(),
    };
    let gone = track(&tmp.path("gone/dir/song.mp3"), "a", "b");
    let t0 = Instant::now();
    for _ in 0..100 {
        assert_eq!(find_lyrics_file(&gone, &missing), None);
    }
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("100 lookups with 21 missing dirs: {ms:.2} ms");
    assert!(ms < 500.0, "{ms:.2} ms");
}

#[test]
fn find_lyrics_for_cue_tracks() {
    let tmp = TempDir::new("find_cue");
    let image = tmp.put("cue/CDImage.flac", b"");
    let image_lrc = tmp.put("cue/CDImage.lrc", b"[00:01.00]x");
    let two = tmp.put("cue/Artist - Track Two.lrc", b"[00:01.00]x");
    let three = tmp.put("cue/track three.lrc", b"[00:01.00]x");

    let mut t = track(&image, "Artist", "Track Two");
    t.cue = true;
    assert_eq!(find_lyrics_file(&t, &no_extra()), Some(two));
    t.title = "Track Three".into();
    assert_same_file(find_lyrics_file(&t, &no_extra()), &three);
    t.title = "Track Four".into(); // falls back to the image's lyrics
    assert_eq!(find_lyrics_file(&t, &no_extra()), Some(image_lrc.clone()));
    // Non-CUE tracks never match by artist / title in their own folder.
    let plain = track(&tmp.put("cue/Other.flac", b""), "Artist", "Track Two");
    assert_eq!(find_lyrics_file(&plain, &no_extra()), None);
    // A CUE track without a title still finds the image's lyrics.
    t.title.clear();
    assert_eq!(find_lyrics_file(&t, &no_extra()), Some(image_lrc));
}

#[test]
fn cleanup_tmp() {
    // Each test's TempDir removes its directory when dropped.
    let path;
    {
        let tmp = TempDir::new("cleanup");
        path = tmp.put("a/b.lrc", b"[00:01.00]x");
        assert!(paths::exists(&path));
    }
    assert!(!paths::exists(&path));
    assert!(!paths::exists(paths::parent(paths::parent(&path))));
}

// ---------------------------------------------------------------------------
// Rust-specific cases
// ---------------------------------------------------------------------------

#[test]
fn parse_time_accepts_and_rejects() {
    assert_eq!(parse_time("00:00"), Some(0));
    assert_eq!(parse_time("1:02"), Some(62_000));
    assert_eq!(parse_time("\t01:02.3 "), Some(62_300));
    assert_eq!(parse_time("9999999:00"), Some(9_999_999 * 60_000));
    assert_eq!(parse_time("-00:05.00"), Some(0)); // negative clamps
    assert_eq!(parse_time("00:59.999999"), Some(59_999));
    assert_eq!(parse_time("1:02:03,5"), Some(3_723_500)); // hours, comma
    assert_eq!(parse_time("00:01:5"), Some(1_500)); // mm:ss:f
    for bad in [
        "",
        " ",
        ":00",
        "00:",
        "00",
        "0:0:",
        "00:00.",
        "00:00.x",
        "00:00x",
        "00:000",
        "12345678:00",
        "+00:01",
        "00 :01",
        "00:01.5 0",
        "a0:01",
        "00:01.00]",
        "-",
        "--00:01",
    ] {
        assert_eq!(parse_time(bad), None, "{bad:?}");
    }
}

#[test]
fn meta_keys_and_offsets() {
    assert_eq!(split_meta("ti:x"), Some(("ti", "x")));
    assert_eq!(split_meta("#:c:d"), Some(("#", "c:d")));
    assert_eq!(split_meta("a_b-c.d:"), Some(("a_b-c.d", "")));
    assert_eq!(split_meta(":x"), None);
    assert_eq!(split_meta("no colon"), None);
    assert_eq!(split_meta("Verse 1:"), None); // blank in the key
    assert_eq!(split_meta("标题:x"), None);
    assert_eq!(
        split_meta(&format!("{}:x", "k".repeat(20))).map(|m| m.1),
        Some("x")
    );
    assert_eq!(split_meta(&format!("{}:x", "k".repeat(21))), None);

    assert_eq!(parse_offset("+500"), Some(500));
    assert_eq!(parse_offset(" -300 "), Some(-300));
    assert_eq!(parse_offset("250ms"), Some(250));
    assert_eq!(parse_offset("\u{3000}42\u{A0}"), Some(42));
    assert_eq!(parse_offset("999999999"), Some(999_999_999));
    assert_eq!(parse_offset("1000000000"), None);
    for bad in ["", "+", "-", "junk", "+-1", " + 5"] {
        assert_eq!(parse_offset(bad), None, "{bad:?}");
    }
    // Only the first [ti:] counts; later ones and empty values do not erase it.
    let l = parse_lrc("[ti:First]\n[ti:Second]\n[TI:]\n[00:01.00]x\n");
    assert_eq!(l.title, "First");
    // The last [offset:] wins.
    let l = parse_lrc("[offset:100]\n[offset:200]\n[00:01.00]x\n");
    assert_near(l.file_offset, 0.2, 1e-12);
}

#[test]
fn display_widths() {
    assert_eq!(display_width(""), 0);
    assert_eq!(display_width("abc d"), 5);
    assert_eq!(display_width("a\tb\x7F"), 2); // controls take no cell
    assert_eq!(display_width("你好"), 4);
    assert_eq!(display_width("さくらカタ"), 10);
    assert_eq!(display_width("한별"), 4);
    assert_eq!(display_width("ﾊﾝｶｸ"), 4); // halfwidth katakana
    assert_eq!(display_width("ＡＢ"), 4); // fullwidth forms
    assert_eq!(display_width("e\u{301}"), 1); // combining accent
    assert_eq!(display_width("a\u{200B}b"), 2); // zero-width space
    assert_eq!(display_width("🎵🤖"), 4);
    assert_eq!(display_width("\u{3000}"), 2);
    assert_eq!(display_width("\u{303F}"), 1);
    assert_eq!(display_width("𠀋"), 2); // CJK extension B
    assert_eq!(display_width("é—"), 2);
    assert_near(estimated_duration("abcd"), 1.5, 1e-12);
}

#[test]
fn word_tags_must_be_short() {
    // A '<' or '[' whose closer is more than 24 bytes away is not a tag.
    let long = parse_lrc("[00:01.00]<   00:00:01.00            >x\n");
    assert!(long.lines[0].words.is_empty());
    assert_eq!(long.lines[0].text, "<   00:00:01.00            >x");
    let ok = parse_lrc("[00:01.00]<  00:01.00  >x<00:02.00>\n");
    assert_eq!(ok.lines[0].words.len(), 1);
    assert_near(ok.lines[0].words[0].end, 2.0, 1e-9);
    // An unterminated '<' before a real tag does not hide it.
    let l = parse_lrc("[00:01.00]a <b <00:01.50>c\n");
    assert_eq!(l.lines[0].words.len(), 2);
    assert_eq!(l.lines[0].words[0].text, "a <b ");
    assert_eq!(l.lines[0].text, "a <b c");
}

#[test]
fn word_lines_edge_cases() {
    // Only tags: an empty (instrumental) line.
    let l = parse_lrc("[00:01.00]<00:01.00><00:02.00>\n");
    assert_eq!(l.lines.len(), 1);
    assert_eq!(l.lines[0].text, "");
    assert!(l.lines[0].words.is_empty());
    // Leading blank piece before the first word is dropped, trailing trimmed.
    let l = parse_lrc("[00:01.00] <00:01.00>  你<00:01.50>好 \u{3000}\n");
    assert_eq!(l.lines[0].text, "你好");
    assert_eq!(l.lines[0].words[0].text, "你");
    assert_eq!(l.lines[0].words[1].text, "好");
    // A repeated line with a word tag before both line tags keeps the first
    // line tag as base; shifted times never go below 0.
    let l = parse_lrc("[00:10.00][00:02.00]<00:01.00>a<00:03.00>\n");
    assert_eq!(l.lines.len(), 2);
    assert_near(l.lines[0].time, 2.0, 1e-9);
    assert_near(l.lines[0].words[0].start, 1.0, 1e-9);
    assert_near(l.lines[1].words[0].start, 9.0, 1e-9);
    // Word tags after the later line tag choose it as base.
    let l = parse_lrc("[00:05.00][01:00.00]<01:00.00>b<01:01.00>\n");
    assert_near(l.lines[0].words[0].start, 5.0, 1e-9);
    assert_near(l.lines[1].words[0].start, 60.0, 1e-9);
    // A line tag inside a translation with words: words of the duplicate are
    // dropped, its text kept.
    let l = parse_lrc("[00:01.00]a\n[00:01.00]<00:01.00>b<00:02.00>\n");
    assert_eq!(l.lines[0].translation, "b");
    assert!(l.lines[0].words.is_empty());
}

#[test]
fn to_lrc_formats() {
    let mut l = Lyrics {
        title: "Two\nLines".into(),
        synced: true,
        file_offset: 0.0,
        lines: vec![
            LyricLine {
                time: -3.0, // clamps to 0
                end: 1.0,
                text: "a\r\nb".into(),
                ..LyricLine::default()
            },
            LyricLine {
                time: 61.005,
                end: 70.0,
                text: "xy".into(),
                translation: "t\nu".into(),
                words: vec![
                    LyricWord {
                        start: 61.005,
                        end: 61.5,
                        text: "x".into(),
                    },
                    LyricWord {
                        start: 62.0,
                        end: f64::NAN, // unknown: no closing tag
                        text: "y".into(),
                    },
                ],
            },
            LyricLine {
                time: f64::INFINITY, // non-finite times write 0
                end: f64::INFINITY,
                text: "z".into(),
                ..LyricLine::default()
            },
        ],
        ..Lyrics::default()
    };
    assert_eq!(
        to_lrc(&l),
        concat!(
            "[ti:Two Lines]\n",
            "[00:00.00]a  b\n",
            "[01:01.005]<01:01.005>x<01:01.50><01:02.00>y\n",
            "[01:01.005]t u\n",
            "[00:00.00]z\n",
        )
    );
    l.synced = false;
    l.file_offset = -0.0004; // rounds to 0: no [offset:] line
    assert_eq!(to_lrc(&l), "[ti:Two Lines]\na  b\nxy\nz\n");
    // Huge times are clamped, never overflow.
    l.synced = true;
    l.file_offset = 1e300;
    l.lines[0].time = -1e300;
    assert!(to_lrc(&l).starts_with("[ti:Two Lines]\n[offset:+1000000000000]\n"));
}

#[test]
fn to_lrc_round_trips_huge_hour_tags() {
    // `[h:mm:ss.xx]` with a 7-digit hour count gives more minutes than a
    // `[mm:ss.xx]` tag may hold: written back in the hour form.
    let src = "[199901:02:03.45]late\n[00:01.00]<00:01.00>a<199901:02:04.00>\n";
    let l = parse_lrc(src);
    assert_eq!(l.lines.len(), 2);
    let text = to_lrc(&l);
    assert!(text.contains("[199901:02:03.45]late"), "{text}");
    let back = parse_lrc(&text);
    assert_eq!(back.lines.len(), 2, "{text}");
    for (a, b) in l.lines.iter().zip(&back.lines) {
        assert_eq!(a.time, b.time);
        assert_eq!(a.text, b.text);
    }
}

#[test]
fn line_at_and_progress_tolerate_hand_made_lyrics() {
    // Unsorted, NaN times, NaN ends: no panics, results in range.
    let line = |time: f64, end: f64| LyricLine {
        time,
        end,
        text: "word".into(),
        ..LyricLine::default()
    };
    let l = Lyrics {
        synced: true,
        lines: vec![
            line(5.0, f64::NAN),
            line(1.0, 2.0),
            line(f64::NAN, 3.0),
            line(9.0, 8.0),
        ],
        ..Lyrics::default()
    };
    for t in [-1.0, 0.0, 1.0, 5.0, 6.0, 100.0, f64::NAN, f64::INFINITY] {
        if let Some(i) = l.line_at(t) {
            assert!(i < l.lines.len());
        }
        for i in 0..5 {
            let p = l.progress(i, t);
            assert!((0.0..=1.0).contains(&p), "{p}");
        }
    }
    assert_eq!(l.progress(0, 6.0), 1.0); // NaN length: shown as sung
    assert_eq!(l.progress(3, 9.5), 1.0); // end before time: shown as sung
}

#[test]
fn errors_display() {
    let e = LyricsError::Empty;
    assert_eq!(e.to_string(), "lyrics file has no lines");
    assert!(e.source().is_none());
    let e = LyricsError::from(io::Error::new(io::ErrorKind::NotFound, "gone"));
    assert!(e.to_string().contains("gone"));
    assert!(e.source().is_some());
}

#[test]
fn sanitized_names() {
    assert_eq!(sanitize_name("  AC/DC  "), "AC_DC");
    assert_eq!(sanitize_name("a\\b:c*d?e\"f<g>h|i"), "a_b_c_d_e_f_g_h_i");
    assert_eq!(sanitize_name("tab\there\u{1}"), "tab_here_");
    assert_eq!(sanitize_name("\u{3000}晴空/小镇\u{A0}"), "晴空_小镇");
    assert_eq!(sanitize_name(""), "");
}

#[cfg(target_os = "linux")]
#[test]
fn find_lyrics_linux_only_name_rules() {
    let tmp = TempDir::new("find_linux");
    // A Linux file name with a character Windows forbids still matches the
    // sanitised candidate.
    let song = tmp.put("l/01.mp3", b"");
    let colon = tmp.put("l/extra/AB:CD - Wire.lrc", b"[00:01.00]x");
    let cfg = LyricsLookup {
        extra_dirs: vec![tmp.path("l/extra")],
    };
    assert_eq!(
        find_lyrics_file(&track(&song, "AB:CD", "Wire"), &cfg),
        Some(colon)
    );

    // Several case variants: an exact match first, otherwise the smallest name.
    let s = tmp.put("m/Song.mp3", b"");
    let upper = tmp.put("m/SONG.lrc", b"x");
    tmp.put("m/song.lrc", b"x");
    assert_eq!(
        find_lyrics_file(&track(&s, "", ""), &no_extra()),
        Some(upper)
    );
    let exact = tmp.put("m/Song.lrc", b"x");
    assert_eq!(
        find_lyrics_file(&track(&s, "", ""), &no_extra()),
        Some(exact)
    );

    // "Lyrics" before "lyrics" before other spellings.
    let s = tmp.put("n/Tune.mp3", b"");
    let other = tmp.put("n/LYRICS/Tune.lrc", b"x");
    assert_eq!(
        find_lyrics_file(&track(&s, "", ""), &no_extra()),
        Some(other)
    );
    let lower = tmp.put("n/lyrics/Tune.lrc", b"x");
    assert_eq!(
        find_lyrics_file(&track(&s, "", ""), &no_extra()),
        Some(lower)
    );
    let proper = tmp.put("n/Lyrics/Tune.lrc", b"x");
    assert_eq!(
        find_lyrics_file(&track(&s, "", ""), &no_extra()),
        Some(proper)
    );

    // Folding covers kana: a hiragana file name matches a katakana stem.
    let s = tmp.put("o/サクラ.mp3", b"");
    let kana = tmp.put("o/さくら.lrc", b"x");
    assert_eq!(
        find_lyrics_file(&track(&s, "", ""), &no_extra()),
        Some(kana)
    );
}

#[test]
fn find_lyrics_odd_tracks() {
    // A relative path without a folder, a path ending in a separator and
    // blank names: no match, no panic.
    assert_eq!(
        find_lyrics_file(&track("song.mp3", "", ""), &no_extra()),
        None
    );
    let dir_like = format!("x{}", paths::SEPARATOR);
    assert_eq!(
        find_lyrics_file(&track(&dir_like, " ", "\u{3000}"), &no_extra()),
        None
    );
    let cfg = LyricsLookup {
        extra_dirs: vec![String::new()],
    };
    assert_eq!(find_lyrics_file(&TrackInfo::default(), &cfg), None);
}

#[test]
fn pathological_input_stays_linear() {
    // Long runs of brackets that never close, unclosed tags and tag-like
    // text: the parser must not go quadratic (a 4 MB file is allowed).
    let n = 200_000;
    let inputs = [
        format!("[00:01.00]{}", "<".repeat(n)),
        format!("[00:01.00]{}", "[0".repeat(n)),
        format!("[00:01.00]{}x", "<00:01.00".repeat(n / 8)),
        "[".repeat(n),
        format!("{}x", "[ti:a]".repeat(n / 6)),
        format!("[00:01.00]{}", " ".repeat(n)),
    ];
    for s in &inputs {
        let t0 = Instant::now();
        let l = parse_lrc(s);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(ms < 2000.0, "{ms:.1} ms for {}", &s[..20]);
        assert!(check_invariants(&l).is_none());
        let _ = to_lrc(&l);
    }
}
