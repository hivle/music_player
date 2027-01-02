//! Tests for `playlist`, ported from `winplayer/tests/test_playlist.cpp`
//! (same case names) plus cases for the Rust API. Names and titles are
//! invented.

use super::*;
use std::collections::BTreeSet;
use std::time::Instant;

#[allow(non_snake_case)]
fn E(
    path: &str,
    title: &str,
    artist: &str,
    album: &str,
    track_no: i32,
    duration: f64,
) -> PlaylistEntry {
    PlaylistEntry {
        path: path.into(),
        title: title.into(),
        artist: artist.into(),
        album: album.into(),
        track_no,
        duration: (duration > 0.0).then_some(duration),
        ..PlaylistEntry::default()
    }
}

/// Entry with just a path (and optionally a title).
fn p(path: &str) -> PlaylistEntry {
    PlaylistEntry::new(path)
}

fn pt(path: &str, title: &str) -> PlaylistEntry {
    E(path, title, "", "", 0, -1.0)
}

#[allow(non_snake_case)]
fn CueE(path: &str, start: f64, end: f64, track_no: i32, title: &str) -> PlaylistEntry {
    PlaylistEntry {
        cue: true,
        start,
        end,
        track_no,
        duration: (end > 0.0).then_some(end - start),
        ..pt(path, title)
    }
}

/// One row per letter; the title is the letter.
fn fill_letters(pl: &mut Playlist, letters: &str) {
    let v: Vec<_> = letters
        .chars()
        .map(|c| pt(&format!("/m/{c}.mp3"), &c.to_string()))
        .collect();
    pl.add(&v, None);
}

fn titles(pl: &Playlist) -> String {
    pl.items().iter().map(|t| t.title.as_str()).collect()
}

fn ids(pl: &Playlist) -> Vec<u64> {
    pl.items().iter().map(|t| t.id).collect()
}

/// Every row's id maps back to its row.
fn index_consistent(pl: &Playlist) -> bool {
    (0..pl.len()).all(|i| {
        pl.index_of(pl[i].id) == Some(i) && std::ptr::eq(pl.find(pl[i].id).unwrap(), &pl[i])
    })
}

fn playable_ids(pl: &Playlist) -> Vec<u64> {
    let mut v: Vec<u64> = pl
        .items()
        .iter()
        .filter(|t| t.playable())
        .map(|t| t.id)
        .collect();
    v.sort_unstable();
    v
}

/// `advance()` `count` times in `mode`, checking `peek_next() == advance()`.
/// `None` results are recorded as 0.
fn run(pl: &mut Playlist, mode: PlayMode, count: usize, user: bool) -> Vec<u64> {
    let mut out = Vec::new();
    for _ in 0..count {
        let peek = pl.peek_next(mode);
        let before = pl.current();
        let got = pl.advance(mode, user);
        assert_eq!(peek, got);
        assert_eq!(pl.current(), got.or(before));
        out.push(got.unwrap_or(0));
    }
    out
}

fn sorted(mut v: Vec<u64>) -> Vec<u64> {
    v.sort_unstable();
    v
}

#[test]
fn play_mode_names() {
    assert_eq!(PlayMode::Sequential.name(), "Sequential");
    assert_eq!(PlayMode::RepeatAll.name(), "RepeatAll");
    assert_eq!(PlayMode::RepeatOne.name(), "RepeatOne");
    assert_eq!(PlayMode::Shuffle.name(), "Shuffle");
    // The `playback.mode` setting stores 0..=3 like the C++ app.
    for (i, m) in PlayMode::ALL.iter().enumerate() {
        assert_eq!(m.index(), i as i32);
        assert_eq!(PlayMode::from_index(i as i32), Some(*m));
    }
    assert_eq!(PlayMode::from_index(-1), None);
    assert_eq!(PlayMode::from_index(4), None);
    assert_eq!(PlayMode::Sequential.next(), PlayMode::RepeatAll);
    assert_eq!(PlayMode::Shuffle.next(), PlayMode::Sequential);
}

#[test]
fn add_assigns_ids_and_hints() {
    let mut pl = Playlist::new("Default");
    assert_eq!(pl.name, "Default");
    assert_eq!(pl.len(), 0);
    assert!(pl.is_empty());
    assert!(!pl.is_modified());
    assert_eq!(pl.index_of(1), None);
    assert_eq!(pl.index_of(0), None);
    assert!(pl.find(12345).is_none());

    let mut cue = CueE("/m/img.flac", 60.0, 180.0, 2, "Cue Two");
    cue.duration = None; // hint missing: derived from the range
    assert_eq!(
        pl.add(
            &[
                E("/m/a.mp3", "A", "Art", "Alb", 3, 61.5),
                p("/m/b.mp3"),
                cue
            ],
            None
        ),
        Some(0)
    );
    assert_eq!(pl.len(), 3);
    assert!(pl.is_modified());
    let v1 = pl.version();
    assert!(v1 > 0);
    let a = &pl[0];
    assert_ne!(a.id, 0);
    assert_eq!(a.path, "/m/a.mp3");
    assert_eq!(a.title, "A");
    assert_eq!(a.artist, "Art");
    assert_eq!(a.album, "Alb");
    assert_eq!(a.track_no, 3);
    assert_eq!(a.duration, 61.5);
    assert_eq!(a.state, TrackState::Unloaded);
    assert_eq!(pl[1].duration, 0.0); // no hint → 0 (unknown)
    assert!(pl[2].cue);
    assert_eq!(pl[2].start, 60.0);
    assert_eq!(pl[2].end, 180.0);
    assert_eq!(pl[2].duration, 120.0);
    assert_eq!(pl[2].track_no, 2);
    assert!(pl[0].id < pl[1].id && pl[1].id < pl[2].id);
    assert!(index_consistent(&pl));

    // Insert in the middle, past the end, and nothing.
    assert_eq!(
        pl.add(&[pt("/m/x.mp3", "X"), pt("/m/y.mp3", "Y")], Some(1)),
        Some(1)
    );
    assert_eq!(pl[1].title, "X");
    assert_eq!(pl[2].title, "Y");
    assert_eq!(pl[3].path, "/m/b.mp3");
    assert!(pl.version() > v1);
    assert!(index_consistent(&pl));
    assert_eq!(pl.add(&[pt("/m/z.mp3", "Z")], Some(1000)), Some(5));
    assert_eq!(pl.add(&[pt("/m/w.mp3", "W")], Some(0)), Some(0));
    let v2 = pl.version();
    assert_eq!(pl.add(&[], None), None);
    assert_eq!(pl.version(), v2);
    assert!(index_consistent(&pl));

    // Ids are unique across playlists (one process-wide counter).
    let mut other = Playlist::default();
    other.add(&[p("/m/a.mp3")], None);
    let all: BTreeSet<u64> = ids(&pl).into_iter().collect();
    assert!(!all.contains(&other[0].id));
    assert!(other[0].id > *all.iter().next_back().unwrap());
    assert_eq!(other.index_of(pl[0].id), None);

    pl.clear_modified();
    assert!(!pl.is_modified());
    assert!(pl.get(6).is_some() && pl.get(7).is_none());
}

#[test]
fn index_survives_incremental_growth() {
    let mut pl = Playlist::default();
    for i in 0..1500 {
        pl.add(&[p(&format!("/m/{i}.mp3"))], None);
    }
    assert_eq!(pl.len(), 1500);
    assert!(index_consistent(&pl));
    pl.add(&[p("/m/front.mp3")], Some(0));
    assert!(index_consistent(&pl));
    assert_eq!(pl.index_of(pl[0].id), Some(0));
}

#[test]
fn remove_rows() {
    let mut pl = Playlist::default();
    fill_letters(&mut pl, "ABCDEF");
    let (a, d) = (pl[0].id, pl[3].id);
    let v = pl.version();
    pl.remove(&[3, 0, 3, 99, usize::MAX]);
    assert_eq!(titles(&pl), "BCEF");
    assert_eq!(pl.index_of(a), None);
    assert_eq!(pl.index_of(d), None);
    assert!(pl.find(a).is_none());
    assert!(index_consistent(&pl));
    assert!(pl.version() > v);
    let v2 = pl.version();
    pl.remove(&[]);
    pl.remove(&[7, 4]);
    assert_eq!(pl.version(), v2);
    pl.remove(&[0, 1, 2, 3]);
    assert_eq!(pl.len(), 0);
    assert!(index_consistent(&pl));
}

#[test]
fn move_rows_drag_and_drop() {
    let mut pl = Playlist::default();
    let reset = |pl: &mut Playlist| {
        pl.clear();
        fill_letters(pl, "ABCDEF");
    };
    reset(&mut pl);
    assert_eq!(pl.move_rows(&[4, 1], 0), Some(0)); // any order in, row order kept
    assert_eq!(titles(&pl), "BEACDF");
    assert!(index_consistent(&pl));

    reset(&mut pl);
    assert_eq!(pl.move_rows(&[0, 2], 6), Some(4)); // to == len(): end
    assert_eq!(titles(&pl), "BDEFAC");
    assert!(index_consistent(&pl));

    reset(&mut pl);
    assert_eq!(pl.move_rows(&[1, 3], 5), Some(3)); // before F
    assert_eq!(titles(&pl), "ACEBDF");

    reset(&mut pl);
    assert_eq!(pl.move_rows(&[4, 5], 1), Some(1));
    assert_eq!(titles(&pl), "AEFBCD");

    reset(&mut pl);
    assert_eq!(pl.move_rows(&[5], 0), Some(0));
    assert_eq!(titles(&pl), "FABCDE");

    reset(&mut pl);
    assert_eq!(pl.move_rows(&[0, 5], 3), Some(2)); // non-contiguous both sides of `to`
    assert_eq!(titles(&pl), "BCAFDE");
    assert!(index_consistent(&pl));

    // Dropping a selection onto itself changes nothing.
    reset(&mut pl);
    let v = pl.version();
    assert_eq!(pl.move_rows(&[2, 3], 3), Some(2));
    assert_eq!(pl.move_rows(&[2, 3], 2), Some(2));
    assert_eq!(pl.move_rows(&[2, 3], 4), Some(2));
    assert_eq!(pl.move_rows(&[5], 6), Some(5));
    assert_eq!(titles(&pl), "ABCDEF");
    assert_eq!(pl.version(), v);

    // Out-of-range input.
    assert_eq!(pl.move_rows(&[], 0), None);
    assert_eq!(pl.move_rows(&[9, usize::MAX], 0), None);
    assert_eq!(pl.move_rows(&[1], 0), Some(0));
    assert_eq!(titles(&pl), "BACDEF");
    assert_eq!(pl.move_rows(&[0], 100), Some(5)); // `to` clamped
    assert_eq!(titles(&pl), "ACDEFB");
    assert!(index_consistent(&pl));
    assert_eq!(Playlist::default().move_rows(&[0], 0), None);
}

#[test]
fn sort_by_each_key() {
    let mut pl = Playlist::default();
    pl.add(
        &[
            E("/m/c/10.mp3", "Track 10", "beta", "Second", 2, 30.0),
            E("/m/c/2.mp3", "track 2", "Alpha", "First", 1, 10.0),
            E("/m/a/1.mp3", "Track 1", "alpha", "Second", 1, 20.0),
            E("/m/b/x.mp3", "", "Beta", "First", 3, 0.0), // no title: sorts by file name "x"
        ],
        None,
    );
    let paths_of =
        |pl: &Playlist| -> String { pl.items().iter().map(|t| format!("{} ", t.path)).collect() };
    pl.sort(SortKey::Title, false);
    assert_eq!(titles(&pl), "Track 1track 2Track 10");
    assert_eq!(pl[3].path, "/m/b/x.mp3");
    assert!(index_consistent(&pl));
    pl.sort(SortKey::Title, true);
    assert_eq!(pl[0].path, "/m/b/x.mp3");
    assert_eq!(pl[3].title, "Track 1");

    // Artist (case-folded), then album, then track number.
    pl.sort(SortKey::Artist, false);
    assert_eq!(
        paths_of(&pl),
        "/m/c/2.mp3 /m/a/1.mp3 /m/b/x.mp3 /m/c/10.mp3 "
    );
    pl.sort(SortKey::Album, false); // First(1: 2.mp3, 3: x) Second(1: 1.mp3, 2: 10.mp3)
    assert_eq!(
        paths_of(&pl),
        "/m/c/2.mp3 /m/b/x.mp3 /m/a/1.mp3 /m/c/10.mp3 "
    );
    pl.sort(SortKey::Path, false);
    assert_eq!(
        paths_of(&pl),
        "/m/a/1.mp3 /m/b/x.mp3 /m/c/2.mp3 /m/c/10.mp3 "
    );
    pl.sort(SortKey::Duration, false);
    assert_eq!(
        paths_of(&pl),
        "/m/b/x.mp3 /m/c/2.mp3 /m/a/1.mp3 /m/c/10.mp3 "
    );
    pl.sort(SortKey::Duration, true);
    assert_eq!(
        paths_of(&pl),
        "/m/c/10.mp3 /m/a/1.mp3 /m/c/2.mp3 /m/b/x.mp3 "
    );
    pl.sort(SortKey::TrackNo, false); // 1 (First, Second), 2, 3
    assert_eq!(
        paths_of(&pl),
        "/m/c/2.mp3 /m/a/1.mp3 /m/c/10.mp3 /m/b/x.mp3 "
    );
    pl.sort(SortKey::Reverse, false);
    assert_eq!(
        paths_of(&pl),
        "/m/b/x.mp3 /m/c/10.mp3 /m/a/1.mp3 /m/c/2.mp3 "
    );
    assert!(index_consistent(&pl));

    // Sorting an already sorted list is not a change.
    pl.sort(SortKey::Path, false);
    let v = pl.version();
    pl.sort(SortKey::Path, false);
    assert_eq!(pl.version(), v);
    assert!(pl.is_modified());

    // Random keeps the same rows.
    let before = sorted(ids(&pl));
    pl.sort(SortKey::Random, false);
    assert_eq!(sorted(ids(&pl)), before);
    assert!(index_consistent(&pl));

    // One row or none: nothing to do.
    let mut one = Playlist::default();
    fill_letters(&mut one, "A");
    let v = one.version();
    one.sort(SortKey::Reverse, false);
    one.sort(SortKey::Title, true);
    assert_eq!(one.version(), v);
}

#[test]
fn sort_tolerates_nan_and_signed_zero() {
    // Rows built by hand (the fields are public) may carry NaN times. The
    // comparator must stay a total order: Rust's sort may panic otherwise.
    let mut pl = Playlist::default();
    let mut tracks = Vec::new();
    for i in 0..64 {
        let odd = |v: f64| match i % 4 {
            0 => f64::NAN,
            1 => -0.0,
            2 => 0.0,
            _ => v,
        };
        tracks.push(TrackInfo {
            path: format!("/m/{}.mp3", i % 7),
            title: format!("t{i:02}"),
            duration: odd(f64::from(i % 5)),
            cue: true,
            start: odd(f64::from(i % 3)),
            ..TrackInfo::default()
        });
    }
    pl.add_tracks(&tracks, None);
    for key in [SortKey::Duration, SortKey::Path, SortKey::Title] {
        pl.sort(key, false);
        pl.sort(key, true);
        assert!(index_consistent(&pl));
    }
    // NaN sorts as 0 and the sort is stable: unknown, -0 and 0 keep the
    // order they had.
    let mut pl = Playlist::default();
    let v: Vec<TrackInfo> = [f64::NAN, 2.0, -0.0, 0.0, 1.0, f64::NAN]
        .iter()
        .enumerate()
        .map(|(i, &d)| TrackInfo {
            path: "/m/same.mp3".into(),
            title: i.to_string(),
            duration: d,
            ..TrackInfo::default()
        })
        .collect();
    pl.add_tracks(&v, None);
    pl.sort(SortKey::Duration, false);
    assert_eq!(titles(&pl), "023541");
}

#[test]
fn sort_is_stable_and_folds_cjk() {
    let mut pl = Playlist::default();
    // Katakana and hiragana fold together; fullwidth digits/letters to ASCII.
    pl.add(
        &[
            E("/m/1.mp3", "サクラ", "", "B", 0, -1.0),
            E("/m/2.mp3", "さくら", "", "A", 0, -1.0),
            pt("/m/3.mp3", "Ａbc"),
            pt("/m/4.mp3", "abd"),
        ],
        None,
    );
    pl.sort(SortKey::Title, false);
    assert_eq!(pl[0].path, "/m/3.mp3");
    assert_eq!(pl[1].path, "/m/4.mp3");
    assert_eq!(pl[2].path, "/m/2.mp3"); // equal titles: album A before B
    assert_eq!(pl[3].path, "/m/1.mp3");

    // Exact ties keep their order (stable), ascending and descending.
    let mut dup = Playlist::default();
    dup.add(
        &[
            pt("/m/s.mp3", "Same"),
            pt("/m/s.mp3", "Same"),
            pt("/m/s.mp3", "Same"),
            pt("/m/a.mp3", "Aaa"),
        ],
        None,
    );
    let (i0, i1, i2) = (dup[0].id, dup[1].id, dup[2].id);
    dup.sort(SortKey::Title, false);
    assert_eq!((dup[1].id, dup[2].id, dup[3].id), (i0, i1, i2));
    dup.sort(SortKey::Title, true);
    assert_eq!((dup[0].id, dup[1].id, dup[2].id), (i0, i1, i2));

    // CUE tracks of one image: track number, then start.
    let mut cue = Playlist::default();
    cue.add(
        &[
            CueE("/m/img.flac", 200.0, 0.0, 3, ""),
            CueE("/m/img.flac", 0.0, 100.0, 1, ""),
            CueE("/m/img.flac", 100.0, 200.0, 2, ""),
        ],
        None,
    );
    cue.sort(SortKey::Album, false);
    assert_eq!(cue[0].track_no, 1);
    assert_eq!(cue[2].track_no, 3);
    cue.sort(SortKey::Path, false);
    assert_eq!(cue[0].start, 0.0);
    assert_eq!(cue[2].start, 200.0);
}

#[test]
fn sort_order_matches_natural_compare() {
    // Random titles from a nasty alphabet (digit runs with leading zeros,
    // fullwidth digits and letters, case, CJK, kana, punctuation) must come
    // out ordered by text::natural_compare on the folded strings.
    let atoms = [
        "0",
        "1",
        "2",
        "9",
        "00",
        "007",
        "10",
        "a",
        "A",
        "b",
        "Z",
        " ",
        "-",
        ".",
        "_",
        "１",
        "Ａ",
        "七",
        "サ",
        "さ",
        "É",
        "é",
        "~",
        "9999999999999999999999",
        // a run of 70 digits: its length byte is an ASCII capital letter
        "1234567890123456789012345678901234567890123456789012345678901234567890",
    ];
    let mut seed: u64 = 12345;
    let mut rnd = |n: usize| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((seed >> 33) % n as u64) as usize
    };
    let mut v = Vec::new();
    for i in 0..3000 {
        let len = 1 + rnd(6);
        let t: String = (0..len).map(|_| atoms[rnd(atoms.len())]).collect();
        v.push(pt(&format!("/m/{i}.mp3"), &t));
    }
    let mut pl = Playlist::default();
    pl.add(&v, None);
    for desc in [false, true] {
        pl.sort(SortKey::Title, desc);
        let bad = (1..pl.len())
            .filter(|&i| {
                let c = text::natural_compare(
                    &text::fold_case(&pl[i - 1].title),
                    &text::fold_case(&pl[i].title),
                );
                if desc {
                    c == Ordering::Less
                } else {
                    c == Ordering::Greater
                }
            })
            .count();
        assert_eq!(bad, 0, "descending = {desc}");
    }
    pl.sort(SortKey::Path, false);
    let bad = (1..pl.len())
        .filter(|&i| {
            text::natural_compare(
                &text::fold_case(&pl[i - 1].path),
                &text::fold_case(&pl[i].path),
            ) == Ordering::Greater
        })
        .count();
    assert_eq!(bad, 0);
    assert!(index_consistent(&pl));
}

#[test]
fn clear_remove_missing_and_duplicates() {
    let mut pl = Playlist::default();
    pl.add(
        &[
            p("/m/a.mp3"),
            p("/m/./a.mp3"),
            p("/m/x/../a.mp3"),
            p("/m/b.mp3"),
            p("/m//b.mp3"),
            CueE("/m/img.flac", 0.0, 100.0, 1, ""),
            CueE("/m/img.flac", 100.0, 0.0, 2, ""),
            CueE("/m/img.flac", 0.0, 100.0, 1, ""),
            CueE("/m/img.flac", 0.0000001, 100.0000001, 1, ""), // same range at ms resolution
            p("/m/img.flac"), // whole file: different from its CUE tracks
            p("/m/A.mp3"),    // case differs
        ],
        None,
    );
    let first_a = pl[0].id;
    if cfg!(windows) {
        assert_eq!(pl.remove_duplicates(), 6); // case-insensitive file system
        assert_eq!(pl.len(), 5);
    } else {
        assert_eq!(pl.remove_duplicates(), 5);
        assert_eq!(pl.len(), 6);
    }
    assert_eq!(pl[0].id, first_a); // keeps the first
    assert!(index_consistent(&pl));
    assert_eq!(pl.remove_duplicates(), 0);

    let mut m = Playlist::default();
    fill_letters(&mut m, "ABCDE");
    m.set_state(m[1].id, TrackState::Missing);
    m.set_state(m[3].id, TrackState::Unplayable);
    m.set_state(m[4].id, TrackState::Loaded);
    assert_eq!(m.remove_missing(), 2);
    assert_eq!(titles(&m), "ACE");
    assert_eq!(m.remove_missing(), 0);

    let v = m.version();
    m.clear();
    assert_eq!(m.len(), 0);
    assert!(m.version() > v);
    assert_eq!(m.index_of(1), None);
    let v2 = m.version();
    m.clear();
    assert_eq!(m.version(), v2);
    assert_eq!(m.total_duration(), 0.0);
    assert_eq!(m.peek_next(PlayMode::Shuffle), None);
    assert_eq!(m.advance(PlayMode::RepeatAll, true), None);
    assert_eq!(m.previous(PlayMode::Shuffle), None);
    m.reshuffle();
    fill_letters(&mut m, "XY"); // usable again after clear()
    assert!(index_consistent(&m));
    assert!(m.advance(PlayMode::Shuffle, false).is_some());
}

#[test]
fn dedupe_key_details() {
    assert!(looks_normalized(if cfg!(windows) {
        "C:\\m\\a.mp3"
    } else {
        "/m/a.mp3"
    }));
    assert!(!looks_normalized("/"));
    assert!(!looks_normalized("m/a.mp3"));
    assert!(!looks_normalized(if cfg!(windows) {
        "C:\\m\\..\\a"
    } else {
        "/m/../a"
    }));
    assert!(!looks_normalized(if cfg!(windows) {
        "C:\\m\\"
    } else {
        "/m/"
    }));
    if cfg!(windows) {
        assert!(looks_normalized("\\\\nas\\share\\a.mp3"));
        assert!(!looks_normalized("C:/m/a.mp3"));
    }
    // Relative paths are made absolute, so two spellings meet.
    let t = |path: &str| TrackInfo {
        path: path.into(),
        ..TrackInfo::default()
    };
    assert_eq!(dedupe_key(&t("x/../y.mp3")), dedupe_key(&t("y.mp3")));
    assert_eq!(
        dedupe_key(&t("y.mp3")),
        dedupe_key(&t(&paths::absolute("y.mp3")))
    );
}

#[test]
fn apply_tags_and_state() {
    let mut pl = Playlist::default();
    let mut last = CueE("/m/img.flac", 60.0, 0.0, 3, "Cue Title");
    last.artist = "Cue Artist".into();
    pl.add(
        &[
            E("/m/a.mp3", "Hint", "Hint Artist", "Hint Album", 0, 100.0),
            last,
            CueE("/m/img.flac", 0.0, 60.0, 2, "Mid"),
            pt("/m/b.mp3", "B"),
        ],
        None,
    );
    let (a, c3, c2, b) = (pl[0].id, pl[1].id, pl[2].id, pl[3].id);

    let r = TagFields {
        title: "Real Title".into(),
        track_no: 4,
        duration: 200.5,
        bitrate: 320,
        sample_rate: 44100,
        channels: 2,
        ..TagFields::default()
    };
    let mut v = pl.version();
    pl.apply_tags(a, &r);
    let t = pl.find(a).unwrap();
    assert_eq!(t.title, "Real Title");
    assert_eq!(t.artist, "Hint Artist"); // empty tag keeps the hint
    assert_eq!(t.album, "Hint Album");
    assert_eq!(t.track_no, 4);
    assert_eq!(t.duration, 200.5);
    assert_eq!(t.bitrate, 320);
    assert_eq!(t.sample_rate, 44100);
    assert_eq!(t.channels, 2);
    assert_eq!(t.state, TrackState::Loaded);
    assert!(pl.version() > v);
    v = pl.version();
    pl.apply_tags(a, &r); // nothing new: no change
    assert_eq!(pl.version(), v);

    // CUE sub-tracks only take audio properties (+ duration for the last one).
    let img = TagFields {
        title: "Image Title".into(),
        artist: "Image Artist".into(),
        album: "Image Album".into(),
        track_no: 9,
        duration: 300.0,
        bitrate: 900,
        sample_rate: 48000,
        channels: 2,
        ..TagFields::default()
    };
    pl.apply_tags(c3, &img);
    let t = pl.find(c3).unwrap();
    assert_eq!(t.title, "Cue Title");
    assert_eq!(t.artist, "Cue Artist");
    assert_eq!(t.album, "");
    assert_eq!(t.track_no, 3);
    assert_eq!(t.duration, 240.0); // 300 - 60
    assert_eq!(t.bitrate, 900);
    assert_eq!(t.sample_rate, 48000);
    assert_eq!(t.state, TrackState::Loaded);
    pl.apply_tags(c2, &img);
    assert_eq!(pl.find(c2).unwrap().duration, 60.0); // has an end: keeps the range length
    assert_eq!(pl.find(c2).unwrap().title, "Mid");

    // A failed read marks an Unloaded row loaded, nothing else.
    pl.mark_tags_failed(b);
    assert_eq!(pl.find(b).unwrap().state, TrackState::Loaded);
    assert_eq!(pl.find(b).unwrap().title, "B");
    pl.set_state(b, TrackState::Missing);
    pl.mark_tags_failed(b);
    assert_eq!(pl.find(b).unwrap().state, TrackState::Missing);
    pl.apply_tags(b, &r); // readable again → the file is back
    assert_eq!(pl.find(b).unwrap().state, TrackState::Loaded);
    pl.set_state(b, TrackState::Unplayable);
    pl.apply_tags(b, &r);
    assert_eq!(pl.find(b).unwrap().state, TrackState::Unplayable);

    v = pl.version();
    pl.apply_tags(999_999_999, &r); // unknown id
    pl.mark_tags_failed(999_999_999);
    pl.set_state(999_999_999, TrackState::Missing);
    pl.set_state(b, TrackState::Unplayable); // same state
    assert_eq!(pl.version(), v);
    // A state is shown (new version) but not saved in playlist files.
    pl.clear_modified();
    pl.set_state(b, TrackState::Loaded);
    assert!(pl.version() > v);
    assert!(!pl.is_modified());

    assert!((pl.total_duration() - (200.5 + 240.0 + 60.0 + 200.5)).abs() < 1e-9);

    // Non-finite or negative durations are ignored.
    let bad = TagFields {
        duration: f64::NAN,
        ..TagFields::default()
    };
    let v = pl.version();
    pl.apply_tags(a, &bad);
    pl.apply_tags(
        a,
        &TagFields {
            duration: -5.0,
            ..TagFields::default()
        },
    );
    pl.apply_tags(
        a,
        &TagFields {
            duration: f64::INFINITY,
            ..TagFields::default()
        },
    );
    assert_eq!(pl.find(a).unwrap().duration, 200.5);
    assert_eq!(pl.version(), v);
}

#[test]
fn apply_tags_album_fields() {
    let mut pl = Playlist::default();
    pl.add(
        &[
            pt("/m/a.mp3", "A"),
            CueE("/m/img.flac", 0.0, 60.0, 1, "Cue One"),
        ],
        None,
    );
    let (a, c) = (pl[0].id, pl[1].id);
    let mut r = TagFields {
        album_artist: "群星".into(),
        year: 2004,
        disc_no: 2,
        ..TagFields::default()
    };
    let mut v = pl.version();
    pl.apply_tags(a, &r);
    assert_eq!(pl.find(a).unwrap().album_artist, "群星");
    assert_eq!(pl.find(a).unwrap().year, 2004);
    assert_eq!(pl.find(a).unwrap().disc_no, 2);
    assert!(pl.version() > v);
    v = pl.version();
    pl.apply_tags(a, &r);
    assert_eq!(pl.version(), v); // unchanged
    pl.apply_tags(a, &TagFields::default()); // empty fields keep what is there
    assert_eq!(pl.find(a).unwrap().album_artist, "群星");
    assert_eq!(pl.find(a).unwrap().year, 2004);
    assert_eq!(pl.version(), v);
    // CUE sub-tracks take the album fields of their audio file.
    r.title = "File Title".into();
    pl.apply_tags(c, &r);
    let t = pl.find(c).unwrap();
    assert_eq!(t.title, "Cue One");
    assert_eq!(t.album_artist, "群星");
    assert_eq!(t.year, 2004);
    assert_eq!(t.disc_no, 2);
}

#[test]
fn add_tracks_keeps_fields_and_assigns_ids() {
    let mut pl = Playlist::default();
    fill_letters(&mut pl, "xy");
    pl.set_current(Some(pl[1].id));
    let mut lib: Vec<TrackInfo> = (0..3)
        .map(|i| TrackInfo {
            path: format!("/lib/{i}.flac"),
            title: ((b'a' + i as u8) as char).to_string(),
            artist: "歌手".into(),
            album: "专辑".into(),
            album_artist: "群星".into(),
            year: 2010,
            disc_no: 1,
            track_no: i + 1,
            duration: 100.0 + f64::from(i),
            bitrate: 900,
            sample_rate: 44100,
            channels: 2,
            state: TrackState::Loaded,
            ..TrackInfo::default()
        })
        .collect();
    lib[2].cue = true;
    lib[2].start = 30.0;
    lib[2].end = 60.0;
    lib[1].state = TrackState::Unplayable;
    let v = pl.version();
    assert_eq!(pl.add_tracks(&[], None), None);
    assert_eq!(pl.version(), v);
    assert_eq!(pl.add_tracks(&lib, Some(1)), Some(1)); // insert before "y"
    assert_eq!(titles(&pl), "xabcy");
    assert!(pl.version() > v);
    assert!(pl.is_modified());
    assert!(index_consistent(&pl));
    let all: BTreeSet<u64> = ids(&pl).into_iter().collect();
    assert!(!all.contains(&0));
    assert_eq!(all.len(), 5);
    let b = &pl[2];
    assert_eq!(b.path, "/lib/1.flac");
    assert_eq!(b.album_artist, "群星");
    assert_eq!(b.year, 2010);
    assert_eq!(b.disc_no, 1);
    assert_eq!(b.track_no, 2);
    assert_eq!(b.duration, 101.0);
    assert_eq!(b.bitrate, 900);
    assert_eq!(b.state, TrackState::Unplayable); // state kept
    assert!(pl[3].cue);
    assert_eq!(pl[3].start, 30.0);
    assert_eq!(pl[3].end, 60.0);
    assert_eq!(pl[1].state, TrackState::Loaded);
    assert_eq!(pl.current(), Some(pl[4].id)); // cursor follows its row

    // Adding the same library tracks again gives new ids; append by default.
    assert_eq!(pl.add_tracks(&lib, None), Some(5));
    assert_eq!(titles(&pl), "xabcyabc");
    assert_ne!(pl[5].id, pl[1].id);
    assert!(index_consistent(&pl));
    // Navigation covers the new rows (Unplayable ones skipped).
    pl.set_current(None);
    let seen: BTreeSet<u64> = (0..16)
        .filter_map(|_| pl.advance(PlayMode::Shuffle, false))
        .collect();
    assert_eq!(seen.len(), 6);
}

#[test]
fn nav_sequential() {
    let mut pl = Playlist::default();
    fill_letters(&mut pl, "ABCDE");
    let id = ids(&pl);
    pl.set_state(id[2], TrackState::Unplayable);
    pl.set_state(id[4], TrackState::Missing);
    let v = pl.version();

    assert_eq!(pl.current(), None);
    let seq = run(&mut pl, PlayMode::Sequential, 4, false);
    assert_eq!(seq[0], id[0]); // no current: first playable
    assert_eq!(seq[1], id[1]);
    assert_eq!(seq[2], id[3]); // skips the unplayable row
    assert_eq!(seq[3], 0); // end (the last row is missing)
    assert_eq!(pl.current(), Some(id[3])); // cursor stays on the last track
    assert_eq!(pl.version(), v); // navigation is not an edit

    assert_eq!(pl.previous(PlayMode::Sequential), Some(id[1]));
    assert_eq!(pl.previous(PlayMode::Sequential), Some(id[0]));
    assert_eq!(pl.previous(PlayMode::Sequential), None); // no wrap
    assert_eq!(pl.current(), Some(id[0]));

    // The current row was removed: next = first playable.
    pl.set_current(Some(id[3]));
    pl.remove(&[3]);
    assert_eq!(pl.peek_next(PlayMode::Sequential), Some(id[0]));
    assert_eq!(pl.advance(PlayMode::Sequential, false), Some(id[0]));
    pl.set_current(None);
    assert_eq!(pl.previous(PlayMode::Sequential), Some(id[0]));

    // An unplayable current row still navigates from its position.
    pl.set_current(Some(id[2]));
    assert_eq!(pl.peek_next(PlayMode::Sequential), None);
    assert_eq!(pl.previous(PlayMode::Sequential), Some(id[1]));

    pl.set_current(Some(0)); // 0 is "none" too
    assert_eq!(pl.current(), None);
    pl.set_state(id[0], TrackState::Missing);
    pl.set_state(id[1], TrackState::Missing);
    assert_eq!(pl.advance(PlayMode::Sequential, true), None); // nothing playable
    assert_eq!(pl.advance(PlayMode::RepeatAll, true), None);
    assert_eq!(pl.advance(PlayMode::Shuffle, true), None);
    assert_eq!(pl.previous(PlayMode::RepeatOne), None);
}

#[test]
fn nav_repeat_all_and_one() {
    let mut pl = Playlist::default();
    fill_letters(&mut pl, "ABCD");
    let id = ids(&pl);
    pl.set_state(id[0], TrackState::Missing);

    pl.set_current(Some(id[3]));
    assert_eq!(pl.peek_next(PlayMode::RepeatAll), Some(id[1])); // wraps, skipping A
    let all = run(&mut pl, PlayMode::RepeatAll, 5, false);
    assert_eq!(all, [id[1], id[2], id[3], id[1], id[2]]);
    pl.set_current(Some(id[1]));
    assert_eq!(pl.previous(PlayMode::RepeatAll), Some(id[3])); // wraps backwards
    assert_eq!(pl.previous(PlayMode::RepeatAll), Some(id[2]));

    // RepeatOne: auto-advance repeats; user next/prev move and wrap.
    pl.set_current(Some(id[2]));
    assert_eq!(pl.peek_next(PlayMode::RepeatOne), Some(id[2]));
    let one = run(&mut pl, PlayMode::RepeatOne, 3, false);
    assert_eq!(one, [id[2], id[2], id[2]]);
    assert_eq!(pl.advance(PlayMode::RepeatOne, true), Some(id[3]));
    assert_eq!(pl.advance(PlayMode::RepeatOne, true), Some(id[1]));
    assert_eq!(pl.previous(PlayMode::RepeatOne), Some(id[3]));
    assert_eq!(pl.current(), Some(id[3]));
    // ... but not onto an unplayable current track.
    pl.set_state(id[3], TrackState::Unplayable);
    assert_eq!(pl.peek_next(PlayMode::RepeatOne), Some(id[1]));
    assert_eq!(pl.advance(PlayMode::RepeatOne, false), Some(id[1]));
    // No current: first playable.
    pl.set_current(None);
    assert_eq!(pl.peek_next(PlayMode::RepeatOne), Some(id[1]));

    // A single playable track repeats in RepeatAll too.
    let mut single = Playlist::default();
    fill_letters(&mut single, "Q");
    let q = single[0].id;
    assert_eq!(single.advance(PlayMode::RepeatAll, false), Some(q));
    assert_eq!(single.advance(PlayMode::RepeatAll, true), Some(q));
    assert_eq!(single.previous(PlayMode::RepeatAll), Some(q));
    assert_eq!(single.advance(PlayMode::Sequential, true), None);
}

#[test]
fn nav_shuffle_cycles() {
    for user in [false, true] {
        let mut pl = Playlist::default();
        fill_letters(&mut pl, "ABCDEFGHIJKLMNOPQRST");
        pl.set_state(pl[3].id, TrackState::Missing);
        pl.set_state(pl[7].id, TrackState::Unplayable);
        pl.set_state(pl[19].id, TrackState::Missing);
        let want = playable_ids(&pl);
        assert_eq!(want.len(), 17);

        let mut cycles = Vec::new();
        for _ in 0..8 {
            let got = run(&mut pl, PlayMode::Shuffle, want.len(), user);
            assert_eq!(sorted(got.clone()), want); // each playable id exactly once per cycle
            cycles.push(got);
        }
        for c in 1..cycles.len() {
            assert_ne!(cycles[c][0], *cycles[c - 1].last().unwrap()); // no immediate repeat
        }
        assert!(cycles[1..].iter().any(|c| *c != cycles[0])); // a new permutation per cycle
    }

    // Two tracks: never the same one twice in a row.
    let mut two = Playlist::default();
    fill_letters(&mut two, "AB");
    let seq = run(&mut two, PlayMode::Shuffle, 40, false);
    for w in seq.windows(2) {
        assert_ne!(w[0], w[1]);
    }

    // One track: repeats (nothing else to play).
    let mut one = Playlist::default();
    fill_letters(&mut one, "A");
    let a = one[0].id;
    assert_eq!(run(&mut one, PlayMode::Shuffle, 3, false), [a, a, a]);
}

#[test]
fn nav_shuffle_previous_and_reshuffle() {
    let mut pl = Playlist::default();
    fill_letters(&mut pl, "ABCDEFGHIJ");
    let fwd = run(&mut pl, PlayMode::Shuffle, 6, false);
    for k in (0..=4).rev() {
        assert_eq!(pl.previous(PlayMode::Shuffle), Some(fwd[k]));
    }
    // Forward again replays the same order.
    let again = run(&mut pl, PlayMode::Shuffle, 5, false);
    assert_eq!(again[..], fwd[1..6]);
    // At the start of the permutation, previous wraps to its end.
    for _ in 0..5 {
        pl.previous(PlayMode::Shuffle);
    }
    assert_eq!(pl.current(), Some(fwd[0]));
    let wrapped = pl.previous(PlayMode::Shuffle).unwrap();
    assert_ne!(wrapped, fwd[0]);
    assert!(!fwd.contains(&wrapped));

    // reshuffle(): the playing track opens a new cycle; all others follow once.
    let fifth = pl[4].id;
    pl.set_current(Some(fifth));
    pl.reshuffle();
    assert_eq!(pl.current(), Some(fifth));
    let mut rest = run(&mut pl, PlayMode::Shuffle, 9, false);
    rest.push(fifth);
    assert_eq!(sorted(rest), playable_ids(&pl));

    // Previous with no current: the first playable of the cycle.
    let mut fresh = Playlist::default();
    fill_letters(&mut fresh, "ABC");
    fresh.set_state(fresh[0].id, TrackState::Missing);
    let first = fresh.previous(PlayMode::Shuffle).unwrap();
    assert_ne!(first, fresh[0].id);
}

#[test]
fn nav_shuffle_with_mutations() {
    let mut pl = Playlist::default();
    fill_letters(&mut pl, "ABCDEFGHIJ");
    let played = run(&mut pl, PlayMode::Shuffle, 4, false);

    // Added ids join the current cycle, after the cursor.
    pl.add(&[p("/m/n1.mp3"), p("/m/n2.mp3"), p("/m/n3.mp3")], None);
    pl.add(&[p("/m/n4.mp3"), p("/m/n5.mp3")], Some(2));
    let rest = run(&mut pl, PlayMode::Shuffle, 6 + 5, false);
    let all = sorted([played, rest].concat());
    assert_eq!(all, playable_ids(&pl)); // also: no duplicates

    // Removing unplayed ids mid-cycle: the rest still plays exactly once.
    let mut r = Playlist::default();
    fill_letters(&mut r, "ABCDEFGHIJ");
    let played = run(&mut r, PlayMode::Shuffle, 3, false);
    let drop: Vec<usize> = (0..r.len())
        .filter(|&i| !played.contains(&r[i].id))
        .take(2)
        .collect();
    r.remove(&drop);
    let rest = run(&mut r, PlayMode::Shuffle, 5, false);
    assert_eq!(sorted([played, rest].concat()), playable_ids(&r));

    // A track becoming unplayable mid-cycle is skipped.
    let mut u = Playlist::default();
    fill_letters(&mut u, "ABCDEF");
    let played = run(&mut u, PlayMode::Shuffle, 2, false);
    let victim = u
        .items()
        .iter()
        .rev()
        .find(|t| !played.contains(&t.id))
        .unwrap()
        .id;
    u.set_state(victim, TrackState::Unplayable);
    let rest = run(&mut u, PlayMode::Shuffle, 3, false);
    assert!(!rest.contains(&victim));
    assert_eq!(sorted([played, rest].concat()), playable_ids(&u));

    // The user picks an unplayed track: the cycle continues without losing
    // or repeating anything.
    let mut s = Playlist::default();
    fill_letters(&mut s, "ABCDEFGH");
    let mut played = run(&mut s, PlayMode::Shuffle, 2, false);
    let pick = s
        .items()
        .iter()
        .find(|t| !played.contains(&t.id))
        .unwrap()
        .id;
    s.set_current(Some(pick));
    played.push(pick);
    let rest = run(&mut s, PlayMode::Shuffle, 5, false);
    assert_eq!(sorted([played, rest].concat()), playable_ids(&s));

    // Sequential play keeps the shuffle cycle in step: switching to shuffle
    // continues with tracks not yet played.
    let mut m = Playlist::default();
    fill_letters(&mut m, "ABCDEF");
    let played = run(&mut m, PlayMode::Sequential, 2, false);
    let rest = run(&mut m, PlayMode::Shuffle, 4, false);
    assert_eq!(sorted([played, rest].concat()), playable_ids(&m));

    // Removing the current track: next is the first playable of the cycle.
    let mut c = Playlist::default();
    fill_letters(&mut c, "ABCDE");
    run(&mut c, PlayMode::Shuffle, 2, false);
    let cur = c.index_of(c.current().unwrap()).unwrap();
    c.remove(&[cur]);
    let peek = c.peek_next(PlayMode::Shuffle).unwrap();
    assert!(c.index_of(peek).is_some());
    assert_eq!(c.advance(PlayMode::Shuffle, false), Some(peek));

    // Sorting and moving rows does not disturb the cycle.
    let mut o = Playlist::default();
    fill_letters(&mut o, "ABCDEFG");
    let played = run(&mut o, PlayMode::Shuffle, 3, false);
    o.sort(SortKey::Reverse, false);
    o.move_rows(&[0, 1], 5);
    let rest = run(&mut o, PlayMode::Shuffle, 4, false);
    assert_eq!(sorted([played, rest].concat()), playable_ids(&o));
}

#[test]
fn filter_queries() {
    let mut pl = Playlist::default();
    pl.add(
        &[
            E("/m/lin/01.mp3", "夜航", "林雨", "夜航", 0, -1.0),
            E("/m/x/hello.MP3", "Hello World", "Mira", "25", 0, -1.0),
            E("/m/sakura.flac", "サクラ", "Kazeoto", "", 0, -1.0),
            p("/m/Unknown Song.ogg"),
            E("/m/w.wav", "ＦＵＬＬ", "Ｗidth", "", 0, -1.0),
            E("/m/e.mp3", "CafÉ", "", "Été", 0, -1.0),
        ],
        None,
    );
    let f = |q: &str| pl.filter(q);
    assert_eq!(f(""), [0, 1, 2, 3, 4, 5]);
    assert_eq!(f("  \t "), [0, 1, 2, 3, 4, 5]);
    assert_eq!(f("林雨"), [0]);
    assert_eq!(f("夜航 林"), [0]);
    assert_eq!(f("林雨\u{3000}夜"), [0]); // ideographic space
    assert_eq!(f("hello mira"), [1]);
    assert!(f("HELLO zzz").is_empty());
    assert_eq!(f("さくら"), [2]); // hiragana finds katakana
    assert_eq!(f("song"), [3]); // file name
    assert_eq!(f(".mp3"), [0, 1, 5]);
    assert_eq!(f("full width"), [4]);
    assert_eq!(f("café été"), [5]);
    assert!(f("lin").is_empty()); // folder names are not searched
    assert_eq!(f("world\nmira").len(), 1);
    assert!(f("world\nmira25").is_empty()); // fields do not run together
}

#[test]
fn perf_20k_items() {
    let n = 20_000usize;
    let artists = ["Alpha", "Beta", "林雨", "Gamma Band", "星河"];
    let entries: Vec<PlaylistEntry> = (0..n)
        .map(|i| {
            let k = (i * 7919) % n; // scrambled numbering
            let title = if k.is_multiple_of(3) {
                format!("歌曲 {k}")
            } else {
                format!("Song {k}")
            };
            let dir = if cfg!(windows) {
                format!("C:\\music\\album {}\\", k % 500)
            } else {
                format!("/music/album {}/", k % 500)
            };
            E(
                &format!("{dir}{k} track.mp3"),
                &title,
                artists[k % 5],
                &format!("Album {}", k % 500),
                (k % 12) as i32 + 1,
                180.0 + (k % 60) as f64,
            )
        })
        .collect();
    let ms = |t0: Instant| t0.elapsed().as_secs_f64() * 1000.0;
    let mut pl = Playlist::default();
    let t0 = Instant::now();
    pl.add(&entries, None);
    let t_add = ms(t0);

    let t0 = Instant::now();
    pl.sort(SortKey::Title, false);
    let t_sort_title = ms(t0);
    let t0 = Instant::now();
    pl.sort(SortKey::Artist, false);
    let t_sort_artist = ms(t0);
    let t0 = Instant::now();
    pl.sort(SortKey::Path, false);
    let t_sort_path = ms(t0);

    let t0 = Instant::now();
    let hits = pl.filter("song 12");
    let t_filter = ms(t0);
    let t0 = Instant::now();
    let cjk_hits = pl.filter("林雨 歌曲");
    let t_filter_cjk = ms(t0);

    let t0 = Instant::now();
    let ok = (0..n).all(|i| pl.index_of(pl[i].id) == Some(i));
    let t_index = ms(t0);

    let t0 = Instant::now();
    for _ in 0..100 {
        pl.advance(PlayMode::Shuffle, false);
    }
    let t_shuffle = ms(t0);

    let t0 = Instant::now();
    let dups = pl.remove_duplicates();
    let t_dedupe = ms(t0);

    println!(
        "    20k: add {t_add:.1} ms, sort title {t_sort_title:.1} / artist {t_sort_artist:.1} / path {t_sort_path:.1} ms, \
         filter {t_filter:.1} / cjk {t_filter_cjk:.1} ms ({}, {} hits), index_of x20k {t_index:.1} ms, \
         100 shuffle steps {t_shuffle:.1} ms, dedupe {t_dedupe:.1} ms",
        hits.len(),
        cjk_hits.len()
    );
    assert!(ok);
    assert_eq!(dups, 0);
    assert!(!hits.is_empty());
    assert!(!cjk_hits.is_empty());
    // Generous bounds for unoptimised debug builds; release is far below
    // 100 ms for each (see the printed timings with --release).
    let bound = if cfg!(debug_assertions) {
        2000.0
    } else {
        100.0
    };
    assert!(t_add < bound, "add {t_add} ms");
    assert!(t_sort_title < bound, "sort {t_sort_title} ms");
    assert!(t_filter < bound, "filter {t_filter} ms");
    assert!(t_filter_cjk < bound, "filter {t_filter_cjk} ms");
}

#[test]
fn natural_key_ascii_matches_folded() {
    // The ASCII fast path (no fold_case) must give the same key bytes.
    for s in ["Track 10", "ABC007xyz", "a-B_c.D", "9999999999", "Z0"] {
        let mut fast = Vec::new();
        text::push_natural_key(&mut fast, s);
        let mut slow = Vec::new();
        text::push_natural_key(&mut slow, &text::fold_case(s));
        assert_eq!(fast, slow, "{s}");
    }
}

/// Reading the tags of a playlist loaded from its own file must not make it
/// need saving: only what the file holds counts as modified.
#[test]
fn tag_results_modify_only_what_is_saved() {
    use crate::playlist_io::{load_playlist_file, save_m3u8};

    let base = std::env::temp_dir().into_os_string().into_string().unwrap();
    let dir = paths::join(
        &paths::absolute(&base),
        &format!("wp_test_playlist_{}_saved_fields", std::process::id()),
    );
    let _ = std::fs::remove_dir_all(&dir);
    paths::create_dirs(&dir).unwrap();
    let file = paths::join(&dir, "list.m3u8");
    let read = |f: &str| paths::read_file(f, paths::DEFAULT_READ_LIMIT).unwrap();
    let song = |name: &str| paths::join(&dir, name);

    let mut first = Playlist::new("L");
    let mut img = CueE(&song("img.flac"), 60.0, 0.0, 2, "Second Part");
    img.duration = Some(240.0);
    first.add(
        &[
            E(
                &song("a.mp3"),
                "Paper Boats",
                "Lin Yu",
                "Far Shore",
                0,
                201.4,
            ),
            E(&song("b.mp3"), "Lanterns", "", "", 0, 95.0),
            img,
            pt(&song("gone.mp3"), "Gone"),
        ],
        None,
    );
    save_m3u8(&file, first.items(), true).unwrap();
    let saved = read(&file);

    // The next start: rows from the file, then their tags arrive.
    let mut pl = Playlist::new("L");
    pl.add(&load_playlist_file(&file).unwrap(), None);
    pl.clear_modified();
    let (a, b, c, gone) = (pl[0].id, pl[1].id, pl[2].id, pl[3].id);
    let tags_a = TagFields {
        title: "Paper Boats".into(),
        artist: "Lin Yu".into(),
        album: "Far Shore".into(),
        album_artist: "Lin Yu".into(),
        year: 2019,
        disc_no: 1,
        track_no: 3,
        duration: 201.4, // the file says 201
        bitrate: 320,
        sample_rate: 44_100,
        channels: 2,
        bits: 16,
    };
    let v = pl.version();
    pl.apply_tags(a, &tags_a);
    assert!(pl.version() > v); // the views show the new state and details
    assert_eq!(pl[0].state, TrackState::Loaded);
    assert_eq!(pl[0].duration, 201.4);
    assert_eq!(pl[0].year, 2019);
    pl.apply_tags(
        b,
        &TagFields {
            duration: 95.3,
            bitrate: 128,
            ..TagFields::default()
        },
    );
    // The last track of a sheet: the file's length minus its start.
    pl.apply_tags(
        c,
        &TagFields {
            title: "Whole Image".into(),
            duration: 300.2,
            sample_rate: 48_000,
            ..TagFields::default()
        },
    );
    pl.set_state(gone, TrackState::Missing);
    pl.mark_tags_failed(b);
    assert!(!pl.is_modified());
    // And indeed the file would come out the same.
    let again = paths::join(&dir, "again.m3u8");
    save_m3u8(&again, pl.items(), true).unwrap();
    assert_eq!(read(&again), saved);

    // A duration that rounds to another second is saved.
    pl.apply_tags(
        b,
        &TagFields {
            duration: 95.6,
            ..TagFields::default()
        },
    );
    assert!(pl.is_modified());
    // So are a new title, artist or album, one at a time.
    for field in 0..3 {
        pl.clear_modified();
        let mut t = tags_a.clone();
        match field {
            0 => t.title = "Paper Boats (Live)".into(),
            1 => t.artist = "Lin Yu Trio".into(),
            _ => t.album = "Farther Shore".into(),
        }
        pl.apply_tags(a, &t);
        assert!(pl.is_modified(), "field {field}");
        pl.apply_tags(a, &tags_a);
        assert!(pl.is_modified());
    }
    // A first duration for a row that had none is saved too.
    pl.clear_modified();
    pl.apply_tags(
        gone,
        &TagFields {
            duration: 12.0,
            ..TagFields::default()
        },
    );
    assert_eq!(pl[3].state, TrackState::Loaded);
    assert!(pl.is_modified());

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// "Modified" means "the saved file would differ": generated playlists
// ---------------------------------------------------------------------------

use crate::playlist_io::{load_playlist_file, save_m3u8};

/// Deterministic pseudo-random numbers (xorshift64*).
struct Gen(u64);

impl Gen {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    /// Uniform in lo..hi.
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * ((self.next() >> 11) as f64 / (1u64 << 53) as f64)
    }

    fn pick<'a>(&mut self, pool: &[&'a str]) -> &'a str {
        pool[self.below(pool.len())]
    }
}

const GEN_TITLES: &[&str] = &[
    "",
    "",
    "Paper Boats",
    "夜航",
    "星河 (Live)",
    "🎵🎶",
    "Multi  Space",
    "#hash",
    "1999",
    "e\u{301}toile",
    "가짜 노래",
];
const GEN_ARTISTS: &[&str] = &["", "", "Lin Yu", "林雨", "The Invented Band", "DJ 😀"];
const GEN_ALBUMS: &[&str] = &["", "Far Shore", "远岸", "Vol. 2", "#EXTALB"];
const GEN_NAMES: &[&str] = &[
    "song",
    "夜航",
    "星河 remix",
    "🎵 tune",
    "e\u{301}toile",
    "#1 hit",
    "a.b.c",
    "Ünïcödé",
    "한국어 노래",
    "ひらがな",
];
const GEN_DIRS: &[&str] = &["", "", "sub", "a b", "林雨"];

/// A playlist as a user might have built it: plain files (inside and
/// outside the list's folder), CUE sub-tracks, names in several scripts,
/// with and without hints.
fn generated_tracks(g: &mut Gen, dir: &str) -> Vec<PlaylistEntry> {
    let n = g.below(13);
    (0..n)
        .map(|i| {
            let ext = g.pick(&["mp3", "flac", "ogg", "m4a"]);
            let name = if g.chance(4) {
                // Longer than MAX_PATH by itself.
                format!("{} {i}.{ext}", "長い名前".repeat(70))
            } else {
                format!("{} {i}.{ext}", g.pick(GEN_NAMES))
            };
            let path = if g.chance(15) {
                paths::absolute(&format!("/elsewhere_wp/{name}"))
            } else {
                paths::join(&paths::join(dir, g.pick(GEN_DIRS)), &name)
            };
            let mut e = E(
                &path,
                g.pick(GEN_TITLES),
                g.pick(GEN_ARTISTS),
                g.pick(GEN_ALBUMS),
                0,
                if g.chance(25) {
                    -1.0
                } else {
                    g.range(0.6, 900.0)
                },
            );
            if g.chance(20) {
                e.cue = true;
                e.start = (g.below(3000) as f64) / 75.0;
                e.end = if g.chance(40) {
                    0.0
                } else {
                    e.start + g.range(1.0, 400.0)
                };
                e.track_no = 1 + g.below(30) as i32;
                if e.end > 0.0 {
                    e.duration = Some(e.end - e.start);
                }
            }
            e
        })
        .collect()
}

/// Tags that say what the row already says (possibly less, possibly with
/// more precision and details a playlist file does not hold).
fn agreeing_tags(g: &mut Gen, t: &TrackInfo) -> TagFields {
    let keep = |g: &mut Gen, s: &str| {
        if g.chance(70) {
            s.to_owned()
        } else {
            String::new()
        }
    };
    let whole = extinf_seconds(t.duration);
    let length = if whole >= 1 {
        // Another length that is written as the same whole second.
        whole as f64 + g.range(-0.45, 0.45)
    } else {
        0.0 // the file does not say either
    };
    TagFields {
        title: keep(g, &t.title),
        artist: keep(g, &t.artist),
        album: keep(g, &t.album),
        album_artist: g.pick(GEN_ARTISTS).to_owned(),
        year: g.below(3) as i32 * 1010,
        disc_no: g.below(3) as i32,
        track_no: g.below(20) as i32,
        // A CUE row gets the whole file's length: the last track of a sheet
        // takes it minus its start, the others ignore it.
        duration: if !t.cue {
            length
        } else if t.end <= 0.0 && length > 0.0 {
            t.start + length
        } else if t.end <= 0.0 {
            0.0
        } else {
            g.range(1.0, 5000.0)
        },
        bitrate: g.below(2) as i32 * 320,
        sample_rate: g.below(2) as i32 * 44_100,
        channels: g.below(3) as i32,
        bits: g.below(25) as i32,
    }
}

/// Tags that differ from the row in something a playlist file holds.
fn differing_tags(g: &mut Gen, t: &TrackInfo, serial: &mut u32) -> TagFields {
    let mut tags = agreeing_tags(g, t);
    *serial += 1;
    let fresh = |what: &str| format!("{what} ★{serial}");
    match g.below(4) {
        0 => tags.title = fresh("Title"),
        1 => {
            tags.artist = fresh("Artist");
            // An artist shows (and is saved) only next to a title.
            if t.title.trim().is_empty() {
                tags.title = fresh("Title");
            }
        }
        2 => tags.album = fresh("Album"),
        _ => {
            let whole = extinf_seconds(t.duration).max(0) as f64;
            let length = whole + g.range(1.6, 90.0);
            tags.duration = if t.cue { t.start + length } else { length };
        }
    }
    tags
}

fn utf16le_with_bom(text: &str) -> Vec<u8> {
    let mut out = vec![0xFF, 0xFE];
    out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    out
}

#[test]
fn saved_file_is_the_same_exactly_when_not_modified() {
    let base = std::env::temp_dir().into_os_string().into_string().unwrap();
    let dir = paths::join(
        &paths::absolute(&base),
        &format!("wp_test_playlist_{}_modified_property", std::process::id()),
    );
    let _ = std::fs::remove_dir_all(&dir);
    paths::create_dirs(&dir).unwrap();
    let read = |f: &str| paths::read_file(f, paths::DEFAULT_READ_LIMIT).unwrap();
    let (first, file, again) = (
        paths::join(&dir, "first.m3u8"),
        paths::join(&dir, "list.m3u8"),
        paths::join(&dir, "again.m3u8"),
    );
    let variant = paths::join(&dir, "variant.m3u8");

    let mut g = Gen(0x9E37_79B9_7F4A_7C15);
    let mut serial = 0u32;
    let (mut unchanged, mut changed, mut rows) = (0u32, 0u32, 0usize);
    for round in 0..160 {
        // The list as first saved, then as the app saves what it loaded.
        // (Loading drops what a file cannot hold, e.g. a 0-second length.)
        save_m3u8(
            &first,
            &entries_to_tracks(&generated_tracks(&mut g, &dir)),
            true,
        )
        .unwrap();
        let mut seed = Playlist::new("L");
        seed.add(&load_playlist_file(&first).unwrap(), None);
        save_m3u8(&file, seed.items(), true).unwrap();
        let saved = read(&file);

        // The next start: rows from the file.
        let entries = load_playlist_file(&file).unwrap();
        let mut pl = Playlist::new("L");
        pl.add(&entries, None);
        pl.clear_modified();
        rows += pl.len();
        // Saving what was just loaded changes nothing, whatever the names.
        save_m3u8(&again, pl.items(), true).unwrap();
        assert_eq!(read(&again), saved, "round {round}: load then save");

        // The same list with a BOM, the other line ending, or as UTF-16
        // (edited elsewhere) reads as the same rows.
        if round % 8 == 0 {
            let text = String::from_utf8(saved.clone()).unwrap();
            let other_nl = if text.contains("\r\n") {
                text.replace("\r\n", "\n")
            } else {
                text.replace('\n', "\r\n")
            };
            let mut bom = vec![0xEF, 0xBB, 0xBF];
            bom.extend_from_slice(&saved);
            for bytes in [bom, other_nl.into_bytes(), utf16le_with_bom(&text)] {
                paths::write_file_atomic(&variant, &bytes).unwrap();
                assert_eq!(
                    load_playlist_file(&variant).unwrap(),
                    entries,
                    "round {round}"
                );
            }
        }

        // Tags arrive, states change: sometimes only what the file already
        // says, sometimes more.
        let only_agreeing = g.chance(50);
        let ids: Vec<u64> = pl.items().iter().map(|t| t.id).collect();
        for _ in 0..g.below(3 * ids.len() + 2) {
            if ids.is_empty() {
                pl.apply_tags(77, &TagFields::default());
                pl.set_state(77, TrackState::Missing);
                continue;
            }
            let id = ids[g.below(ids.len())];
            let row = pl.find(id).unwrap().clone();
            match g.below(10) {
                0 => pl.mark_tags_failed(id),
                1 => {
                    let states = [
                        TrackState::Unloaded,
                        TrackState::Loaded,
                        TrackState::Missing,
                        TrackState::Unplayable,
                    ];
                    pl.set_state(id, states[g.below(4)]);
                }
                2 => pl.apply_tags(id + 1_000_000, &differing_tags(&mut g, &row, &mut serial)),
                3..=5 if !only_agreeing => {
                    pl.apply_tags(id, &differing_tags(&mut g, &row, &mut serial));
                }
                _ => pl.apply_tags(id, &agreeing_tags(&mut g, &row)),
            }
        }

        let modified = pl.is_modified();
        save_m3u8(&again, pl.items(), true).unwrap();
        let same = read(&again) == saved;
        assert_eq!(
            same,
            !modified,
            "round {round}: is_modified() = {modified}, the file would be {}",
            if same { "the same" } else { "different" }
        );
        if modified {
            changed += 1;
            // Saved and loaded again, it is settled.
            let mut next = Playlist::new("L");
            next.add(&load_playlist_file(&again).unwrap(), None);
            save_m3u8(&file, next.items(), true).unwrap();
            assert_eq!(read(&file), read(&again), "round {round}: after saving");
        } else {
            unchanged += 1;
        }
    }
    // Both outcomes, over a real number of rows.
    assert!(unchanged >= 40 && changed >= 40, "{unchanged} / {changed}");
    assert!(rows > 500, "{rows} rows");
    let _ = std::fs::remove_dir_all(&dir);
}

fn entries_to_tracks(entries: &[PlaylistEntry]) -> Vec<TrackInfo> {
    entries.iter().map(PlaylistEntry::to_track).collect()
}

/// `is_modified` may say "save" when the file would come out the same; it
/// must never be the other way round. The known harmless cases.
#[test]
fn modified_errs_on_the_side_of_saving() {
    let render = |pl: &Playlist| {
        let base = std::env::temp_dir().into_os_string().into_string().unwrap();
        let f = paths::join(
            &paths::absolute(&base),
            &format!("wp_test_playlist_{}_conservative.m3u8", std::process::id()),
        );
        save_m3u8(&f, pl.items(), false).unwrap();
        let bytes = paths::read_file(&f, paths::DEFAULT_READ_LIMIT).unwrap();
        let _ = std::fs::remove_file(&f);
        bytes
    };
    let fresh = || {
        let mut pl = Playlist::new("L");
        pl.add(
            &[
                p(&paths::absolute("/m/Untitled Take.mp3")),
                E(
                    &paths::absolute("/m/b.mp3"),
                    "Lanterns",
                    "Lin Yu",
                    "",
                    0,
                    95.0,
                ),
            ],
            None,
        );
        pl.clear_modified();
        pl
    };
    let title = |s: &str| TagFields {
        title: s.into(),
        ..TagFields::default()
    };

    // A title equal to the file name the row already shows.
    let mut pl = fresh();
    let before = render(&pl);
    let id = pl[0].id;
    pl.apply_tags(id, &title("Untitled Take"));
    assert!(pl.is_modified());
    assert_eq!(render(&pl), before);

    // An artist for a row without a title: shown nowhere in the file.
    let mut pl = fresh();
    let id = pl[0].id;
    pl.apply_tags(
        id,
        &TagFields {
            artist: "Lin Yu".into(),
            ..TagFields::default()
        },
    );
    assert!(pl.is_modified());
    assert_eq!(render(&pl), before);

    // A change and its reverse.
    let mut pl = fresh();
    let id = pl[1].id;
    pl.apply_tags(id, &title("Lanterns (Live)"));
    pl.apply_tags(id, &title("Lanterns"));
    assert!(pl.is_modified());
    assert_eq!(render(&pl), before);

    // Artist and title that join to the same "Artist - Title" line.
    let mut pl = Playlist::new("L");
    pl.add(
        &[E(
            &paths::absolute("/m/c.mp3"),
            "Part - Two",
            "Lin Yu",
            "",
            0,
            -1.0,
        )],
        None,
    );
    pl.clear_modified();
    let before = render(&pl);
    let id = pl[0].id;
    pl.apply_tags(
        id,
        &TagFields {
            title: "Two".into(),
            artist: "Lin Yu - Part".into(),
            ..TagFields::default()
        },
    );
    assert!(pl.is_modified());
    assert_eq!(render(&pl), before);
}

/// Lengths around a rounding boundary: only crossing it is a change.
#[test]
fn modified_follows_the_whole_second_written() {
    let mut pl = Playlist::new("L");
    pl.add(&[E("/m/a.mp3", "A", "", "", 0, 100.0), p("/m/b.mp3")], None);
    pl.clear_modified();
    let (a, b) = (pl[0].id, pl[1].id);
    let length = |d: f64| TagFields {
        duration: d,
        ..TagFields::default()
    };
    // 99.5 ..< 100.5 is written as 100.
    for d in [100.0, 99.5, 100.49, 99.75, 100.25, 99.500001] {
        pl.apply_tags(a, &length(d));
        assert!(!pl.is_modified(), "{d}");
        assert_eq!(pl[0].duration, d);
    }
    // Unknown, negative and non-finite lengths are no information.
    for d in [
        0.0,
        -1.0,
        -100.4,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        let v = pl.version();
        pl.apply_tags(a, &length(d));
        assert!(!pl.is_modified(), "{d}");
        assert_eq!(pl[0].duration, 99.500001);
        assert_eq!(pl.version(), v, "{d}: nothing to show either");
    }
    for (d, name) in [(100.5, "up"), (99.49, "down")] {
        pl.apply_tags(a, &length(100.0));
        pl.clear_modified();
        pl.apply_tags(a, &length(d));
        assert!(pl.is_modified(), "{name}");
    }
    // A first length is news, even one that is written as 0.
    pl.clear_modified();
    pl.apply_tags(b, &length(0.2));
    assert!(pl.is_modified());
    pl.clear_modified();
    // The state alone never is.
    for s in [
        TrackState::Missing,
        TrackState::Unplayable,
        TrackState::Unloaded,
        TrackState::Loaded,
    ] {
        pl.set_state(b, s);
        pl.mark_tags_failed(b);
    }
    assert!(!pl.is_modified());
}

#[test]
fn reorder_takes_only_an_order_of_all_rows() {
    let mut p = Playlist::new("x");
    let row = |n: &str| TrackInfo {
        path: format!("/m/{n}.mp3"),
        ..TrackInfo::default()
    };
    p.add_tracks(&["a", "b", "c"].map(row), None);
    let ids: Vec<u64> = p.items().iter().map(|t| t.id).collect();
    let before = p.version();
    for bad in [&[0, 1][..], &[0, 1, 1], &[0, 1, 3], &[0, 1, 2], &[]] {
        assert!(!p.reorder(bad), "{bad:?}");
    }
    assert_eq!(p.version(), before);
    assert!(p.reorder(&[2, 0, 1]));
    let now: Vec<u64> = p.items().iter().map(|t| t.id).collect();
    assert_eq!(now, [ids[2], ids[0], ids[1]]);
    assert_eq!(p.index_of(ids[2]), Some(0));
    assert_ne!(p.version(), before);
}
