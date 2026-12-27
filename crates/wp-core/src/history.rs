//! Play history: the last [`HISTORY_MAX`] lines of tracks that became
//! audible, most recent first, kept as an ordinary [`Playlist`] and saved as
//! `history.m3u8` (absolute paths) in the data directory.
//!
//! A song has one line per day: played again the same day, its line moves to
//! the top, keeping its row id; played on another day, it gets a new line and
//! the older ones stay where they are. Which rows are from "today" is the
//! caller's to say (the times are kept by the app, next to this list). The
//! history is read-only for the user apart from "Clear history".

use crate::paths;
use crate::playlist::Playlist;
use crate::playlist_io::{self, PlaylistEntry, PlaylistError};
use crate::track::TrackInfo;

/// How many lines the history keeps (pass to [`record`]).
pub const HISTORY_MAX: usize = 2000;

/// The history file's name inside the data directory.
pub const FILE_NAME: &str = "history.m3u8";

/// The history playlist's [`Playlist::name`].
pub const NAME: &str = "History";

/// `<data_dir>/history.m3u8`.
pub fn file_in(data_dir: &str) -> String {
    paths::join(data_dir, FILE_NAME)
}

/// An empty history that will be saved to `file`.
pub fn empty(file: &str) -> Playlist {
    let mut h = Playlist::new(NAME);
    h.file = file.to_owned();
    h
}

/// A CUE start in whole milliseconds (a start read back from our own
/// `#WP-CUE` microseconds matches the sheet's 1/75 s value). 0 for a number
/// that is none.
pub fn start_ms(start: f64) -> i64 {
    // The cast turns NaN into 0; infinities must not become the extremes.
    if start.is_finite() {
        (start * 1000.0).round() as i64
    } else {
        0
    }
}

/// Equal for two rows of the same song: same file (as [`paths::same_path`]
/// compares) and same CUE start. For looking up many rows at once.
pub fn song_key(path: &str, start: f64) -> (String, i64) {
    let abs = paths::absolute(path);
    let key = if cfg!(windows) {
        playlist_io::windows_case_key(&abs)
    } else {
        abs
    };
    (key, start_ms(start))
}

/// Puts `track` (the one that just became audible) at the top of `history`.
///
/// If one of the rows `today` says yes to is the same file and CUE start
/// (paths compared with [`paths::same_path`]), it moves to the top and keeps
/// its id and fields; otherwise a copy of `track` is inserted at the top with
/// a new id and the list is trimmed to `cap` rows (normally [`HISTORY_MAX`]).
/// Rows of other days are never touched. Returns false if nothing changed
/// (today's row of the track was already on top).
pub fn record(
    history: &mut Playlist,
    track: &TrackInfo,
    cap: usize,
    today: impl Fn(&TrackInfo) -> bool,
) -> bool {
    let start = start_ms(track.start);
    let found = history.items().iter().position(|o| {
        start_ms(o.start) == start && today(o) && paths::same_path(&o.path, &track.path)
    });
    match found {
        Some(0) => false,
        Some(row) => {
            history.move_rows(&[row], 0);
            true
        }
        None => {
            history.add_tracks(std::slice::from_ref(track), Some(0));
            if history.len() > cap {
                let extra: Vec<usize> = (cap..history.len()).collect();
                history.remove(&extra);
            }
            true
        }
    }
}

/// Empties the history ("Clear history"). Returns false if it was already
/// empty.
pub fn clear(history: &mut Playlist) -> bool {
    if history.is_empty() {
        return false;
    }
    history.clear();
    true
}

/// Loads the history from `file` (see [`file_in`]). Each entry goes through
/// `resolve`, which normally returns the library's copy of the track (so it
/// shows full tags at once); entries it does not know become plain rows
/// ([`PlaylistEntry::to_track`]) whose tags load later. A missing file gives
/// an empty history. The result is not [`is_modified`](Playlist::is_modified).
///
/// Fails only if the file exists but cannot be read; [`empty`] then gives a
/// history to start from.
pub fn load(
    file: &str,
    mut resolve: impl FnMut(&PlaylistEntry) -> Option<TrackInfo>,
) -> Result<Playlist, PlaylistError> {
    let mut h = empty(file);
    if !paths::is_file(file) {
        return Ok(h);
    }
    let entries = playlist_io::load_playlist_file(file)?;
    let tracks: Vec<TrackInfo> = entries
        .iter()
        .map(|e| resolve(e).unwrap_or_else(|| e.to_track()))
        .collect();
    h.add_tracks(&tracks, None);
    h.clear_modified();
    Ok(h)
}

/// Writes the history to its [`Playlist::file`] with absolute paths if it
/// was modified, and marks it saved. Does nothing if it was not modified.
pub fn save(history: &mut Playlist) -> Result<(), PlaylistError> {
    if !history.is_modified() {
        return Ok(());
    }
    playlist_io::save_m3u8(&history.file, history.items(), false)?;
    history.clear_modified();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playlist::PlayMode;
    use crate::track::TrackState;

    /// A fresh, empty directory for one test, removed when dropped.
    struct TempDir(String);

    impl TempDir {
        fn new(name: &str) -> TempDir {
            let base = std::env::temp_dir().into_os_string().into_string().unwrap();
            let dir = paths::join(
                &paths::absolute(&base),
                &format!("wp_test_history_{}_{name}", std::process::id()),
            );
            let _ = std::fs::remove_dir_all(&dir);
            paths::create_dirs(&dir).unwrap();
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn track(path: &str, title: &str) -> TrackInfo {
        TrackInfo {
            path: paths::absolute(path),
            title: title.into(),
            state: TrackState::Loaded,
            ..TrackInfo::default()
        }
    }

    fn cue(path: &str, start: f64, end: f64, no: i32) -> TrackInfo {
        TrackInfo {
            cue: true,
            start,
            end,
            track_no: no,
            ..track(path, &format!("Part {no}"))
        }
    }

    /// [`super::record`] on one and the same day.
    fn record(h: &mut Playlist, t: &TrackInfo, cap: usize) -> bool {
        super::record(h, t, cap, |_| true)
    }

    fn titles(h: &Playlist) -> Vec<&str> {
        h.items().iter().map(|t| t.title.as_str()).collect()
    }

    #[test]
    fn record_inserts_at_top_and_moves_repeats() {
        let mut h = empty("");
        assert!(record(&mut h, &track("/m/a.mp3", "A"), HISTORY_MAX));
        assert!(record(&mut h, &track("/m/b.mp3", "B"), HISTORY_MAX));
        assert!(record(&mut h, &track("/m/c.mp3", "C"), HISTORY_MAX));
        assert_eq!(titles(&h), ["C", "B", "A"]);
        assert!(h.is_modified());
        let a_id = h[2].id;
        assert_ne!(a_id, 0);

        // Played again: moves up, keeps its id, not listed twice.
        let mut again = track("/m/a.mp3", "A (new title)");
        again.id = 987_654; // the queue's id, not the history's
        assert!(record(&mut h, &again, HISTORY_MAX));
        assert_eq!(titles(&h), ["A", "C", "B"]);
        assert_eq!(h[0].id, a_id);

        // Already on top: nothing changes.
        let v = h.version();
        assert!(!record(&mut h, &again, HISTORY_MAX));
        assert_eq!(h.version(), v);

        // Another spelling of the same file is the same track.
        assert!(record(&mut h, &track("/m/x/../b.mp3", "B"), HISTORY_MAX));
        assert_eq!(titles(&h), ["B", "A", "C"]);
        assert_eq!(h.len(), 3);
    }

    #[test]
    fn record_cue_tracks_by_start() {
        let mut h = empty("");
        record(&mut h, &cue("/m/img.flac", 0.0, 100.0, 1), HISTORY_MAX);
        record(&mut h, &cue("/m/img.flac", 100.0, 0.0, 2), HISTORY_MAX);
        assert_eq!(h.len(), 2); // same file, different start

        // A start read back from history.m3u8 (microseconds) matches 1/75 s.
        let mut t = cue("/m/img.flac", 240.0 + 37.0 / 75.0, 0.0, 3);
        record(&mut h, &t, HISTORY_MAX);
        let id = h[0].id;
        record(&mut h, &track("/m/other.mp3", "O"), HISTORY_MAX);
        t.start = 240.493333;
        record(&mut h, &t, HISTORY_MAX);
        assert_eq!(h.len(), 4);
        assert_eq!(h[0].id, id);
        // The whole file has start 0, like CUE track 1 (same audio start).
        record(&mut h, &track("/m/img.flac", "Whole"), HISTORY_MAX);
        assert_eq!(h.len(), 4);
        assert_eq!(h[0].title, "Part 1");
    }

    #[test]
    fn record_trims_to_cap() {
        let mut h = empty("");
        for i in 0..HISTORY_MAX + 50 {
            let t = track(&format!("/m/{i}.mp3"), &i.to_string());
            super::record(&mut h, &t, HISTORY_MAX, |_| false);
        }
        assert_eq!(h.len(), HISTORY_MAX);
        assert_eq!(h[0].title, (HISTORY_MAX + 49).to_string()); // most recent first
        assert_eq!(h[HISTORY_MAX - 1].title, "50");
        // A repeat moves up without dropping anything.
        record(&mut h, &track("/m/120.mp3", "120"), HISTORY_MAX);
        assert_eq!(h.len(), HISTORY_MAX);
        assert_eq!(h[0].title, "120");
        assert_eq!(h[HISTORY_MAX - 1].title, "50");

        let mut small = empty("");
        for name in ["a", "b", "c", "d"] {
            record(&mut small, &track(&format!("/m/{name}.mp3"), name), 3);
        }
        assert_eq!(titles(&small), ["d", "c", "b"]);
        record(&mut small, &track("/m/e.mp3", "e"), 0);
        assert!(small.is_empty());
    }

    #[test]
    fn record_leaves_other_days_alone() {
        let mut h = empty("");
        let a = track("/m/a.mp3", "A");
        record(&mut h, &a, HISTORY_MAX);
        record(&mut h, &track("/m/b.mp3", "B"), HISTORY_MAX);
        let old: Vec<u64> = h.items().iter().map(|t| t.id).collect();
        // The next day: a new line, also for the song on top.
        let new = |t: &TrackInfo| !old.contains(&t.id);
        assert!(super::record(
            &mut h,
            &track("/m/b.mp3", "B"),
            HISTORY_MAX,
            new
        ));
        assert!(super::record(&mut h, &a, HISTORY_MAX, new));
        assert_eq!(titles(&h), ["A", "B", "B", "A"]);
        assert_eq!([h[2].id, h[3].id], old[..]);
        // Again that day: its own line moves, not the old one.
        let b = h[1].id;
        assert!(super::record(
            &mut h,
            &track("/m/x/../b.mp3", "B"),
            HISTORY_MAX,
            new
        ));
        assert_eq!(titles(&h), ["B", "A", "B", "A"]);
        assert_eq!(h[0].id, b);
        assert_eq!([h[2].id, h[3].id], old[..]);
    }

    #[test]
    fn song_keys() {
        assert_eq!(song_key("/m/x/../a.mp3", 0.0), song_key("/m/a.mp3", 0.0004));
        assert_ne!(song_key("/m/a.mp3", 0.0), song_key("/m/a.mp3", 1.0));
        assert_ne!(song_key("/m/a.mp3", 0.0), song_key("/m/b.mp3", 0.0));
        assert_eq!(
            song_key("/m/A.mp3", 0.0) == song_key("/m/a.mp3", 0.0),
            cfg!(windows)
        );
        assert_eq!(start_ms(f64::NAN) + start_ms(f64::INFINITY), 0);
    }

    #[test]
    fn record_case_insensitive_on_windows() {
        let mut h = empty("");
        record(&mut h, &track("/m/Song.mp3", "S"), HISTORY_MAX);
        record(&mut h, &track("/m/x.mp3", "X"), HISTORY_MAX);
        record(&mut h, &track("/m/SONG.MP3", "S2"), HISTORY_MAX);
        assert_eq!(h.len(), if cfg!(windows) { 2 } else { 3 });
    }

    #[test]
    fn clear_history() {
        let mut h = empty("");
        assert!(!clear(&mut h));
        record(&mut h, &track("/m/a.mp3", "A"), HISTORY_MAX);
        h.clear_modified();
        assert!(clear(&mut h));
        assert!(h.is_empty());
        assert!(h.is_modified());
        assert!(!clear(&mut h));
        assert_eq!(h.advance(PlayMode::Sequential, false), None);
    }

    #[test]
    fn save_and_load_round_trip() {
        let tmp = TempDir::new("roundtrip");
        let file = file_in(&tmp.0);
        assert!(file.ends_with(FILE_NAME));

        // No file yet: an empty, unmodified history.
        let h = load(&file, |_| None).unwrap();
        assert!(h.is_empty());
        assert!(!h.is_modified());
        assert_eq!(h.name, NAME);
        assert_eq!(h.file, file);

        let mut h = empty(&file);
        let song = |name: &str| paths::join(&tmp.0, name);
        let mut first = track(&song("林雨/夜航.flac"), "夜航");
        first.artist = "林雨".into();
        first.album = "远方".into();
        first.duration = 201.4;
        record(&mut h, &first, HISTORY_MAX);
        record(&mut h, &cue(&song("img.flac"), 60.0, 0.0, 2), HISTORY_MAX);
        record(
            &mut h,
            &track("/elsewhere_wp/星河.mp3", "星河"),
            HISTORY_MAX,
        );
        save(&mut h).unwrap();
        assert!(!h.is_modified());

        // Absolute paths, most recent first.
        let text =
            String::from_utf8(paths::read_file(&file, paths::DEFAULT_READ_LIMIT).unwrap()).unwrap();
        let path_lines: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(
            path_lines,
            [
                paths::absolute("/elsewhere_wp/星河.mp3"),
                paths::absolute(&song("img.flac")),
                paths::absolute(&song("林雨/夜航.flac")),
            ]
        );
        assert!(text.contains("#WP-CUE:60,0,2"));

        // Load: the library knows one track; the others become plain rows.
        let mut asked = Vec::new();
        let loaded = load(&file, |e| {
            asked.push(e.path.clone());
            (e.path == h[2].path).then(|| TrackInfo {
                bitrate: 900,
                ..h[2].clone()
            })
        })
        .unwrap();
        assert_eq!(asked.len(), 3);
        assert_eq!(loaded.len(), 3);
        assert!(!loaded.is_modified());
        assert_eq!(loaded.file, file);
        assert_eq!(loaded[0].title, "星河");
        assert_eq!(loaded[0].state, TrackState::Unloaded);
        assert!(loaded[1].cue);
        assert_eq!(
            (loaded[1].start, loaded[1].end, loaded[1].track_no),
            (60.0, 0.0, 2)
        );
        assert_eq!(loaded[2].bitrate, 900); // from the library
        assert_eq!(loaded[2].artist, "林雨");
        assert_ne!(loaded[2].id, h[2].id); // new rows, new ids

        // Saving unchanged history writes nothing.
        std::fs::remove_file(&file).unwrap();
        let mut loaded = loaded;
        save(&mut loaded).unwrap();
        assert!(!paths::exists(&file));

        // Recording into a loaded history moves the loaded row.
        let id = loaded[2].id;
        record(&mut loaded, &first, HISTORY_MAX);
        assert_eq!(loaded[0].id, id);
        save(&mut loaded).unwrap();
        assert!(paths::is_file(&file));
    }

    #[test]
    fn load_and_save_errors() {
        let tmp = TempDir::new("errors");
        // A directory where the file should be.
        let file = file_in(&tmp.0);
        paths::create_dirs(&file).unwrap();
        assert!(load(&file, |_| None).unwrap().is_empty()); // not a file: nothing to load
        let mut h = empty(&file);
        record(&mut h, &track("/m/a.mp3", "A"), HISTORY_MAX);
        assert!(save(&mut h).is_err());
        assert!(h.is_modified()); // still needs saving

        let mut nowhere = empty("");
        record(&mut nowhere, &track("/m/a.mp3", "A"), HISTORY_MAX);
        assert!(matches!(
            save(&mut nowhere),
            Err(PlaylistError::InvalidPath)
        ));
    }

    /// `history.m3u8` as the C++ app wrote it (`save_m3u8(.., false)`: absolute
    /// paths), on Windows (MinGW build run under Wine) and on Linux. The
    /// mixed separator is how that one path was handed to the writer.
    const CPP_HISTORY_WIN: &str = "#EXTM3U\r\n\
#EXTINF:62,Ann - Inside\r\nC:\\wpgen\\data\\playlists\\inside.mp3\r\n\
#EXTINF:1,Lead\r\nC:\\wpgen\\data\\playlists\\ lead.mp3\r\n\
#EXTINF:-1,#1 Hit\r\n#EXTALB:Alb\r\nC:\\wpgen\\data\\playlists\\sub\\#1 Hit.flac\r\n\
#EXTINF:245,林 雨 - 春の歌\r\n#EXTALB:季节\r\nD:\\Music\\Lib\\春の歌.flac\r\n\
#EXTINF:-1,Line  break\r\n#EXTALB:Al bum\r\nD:\\Music\\Lib/mixed.mp3\r\n\
#EXTINF:210,Disc Artist - Part 2\r\n#EXTALB:Live 1999\r\n#WP-CUE:190.493333,400.013333,2\r\nD:\\Music\\Lib\\image.flac\r\n\
#EXTINF:-1,Disc Artist - Part 3\r\n#EXTALB:Live 1999\r\n#WP-CUE:400.013333,0,3\r\nD:\\Music\\Lib\\image.flac\r\n\
#EXTINF:0,序\r\n#EXTALB:夜曲\r\nD:\\Music\\Lib\\夜曲\\CD1\\01 序.mp3\r\n";

    const CPP_HISTORY_LINUX: &str = "#EXTM3U\n\
#EXTINF:62,Ann - Inside\n/tmp/wpgen-data/playlists/inside.mp3\n\
#EXTINF:1,Lead\n/tmp/wpgen-data/playlists/ lead.mp3\n\
#EXTINF:-1,#1 Hit\n#EXTALB:Alb\n/tmp/wpgen-data/playlists/sub/#1 Hit.flac\n\
#EXTINF:245,林 雨 - 春の歌\n#EXTALB:季节\n/srv/Music/Lib/春の歌.flac\n\
#EXTINF:-1,Line  break\n#EXTALB:Al bum\n/srv/Music/Lib/mixed.mp3\n\
#EXTINF:210,Disc Artist - Part 2\n#EXTALB:Live 1999\n#WP-CUE:190.493333,400.013333,2\n/srv/Music/Lib/image.flac\n\
#EXTINF:-1,Disc Artist - Part 3\n#EXTALB:Live 1999\n#WP-CUE:400.013333,0,3\n/srv/Music/Lib/image.flac\n\
#EXTINF:0,序\n#EXTALB:夜曲\n/srv/Music/Lib/夜曲/CD1/01 序.mp3\n";

    #[test]
    fn reads_and_writes_cpp_app_history() {
        let tmp = TempDir::new("cpp");
        let file = file_in(&tmp.0);
        let (src, image) = if cfg!(windows) {
            (CPP_HISTORY_WIN, "D:\\Music\\Lib\\image.flac")
        } else {
            (CPP_HISTORY_LINUX, "/srv/Music/Lib/image.flac")
        };
        paths::write_file_atomic(&file, src.as_bytes()).unwrap();
        let mut h = load(&file, |_| None).unwrap();
        assert_eq!(h.len(), 8);
        assert!(!h.is_modified());
        assert_eq!(
            titles(&h),
            [
                "Inside",
                "Lead",
                "#1 Hit",
                "春の歌",
                "Line  break",
                "Part 2",
                "Part 3",
                "序"
            ]
        );
        assert_eq!((h[3].artist.as_str(), h[3].duration), ("林 雨", 245.0));
        assert_eq!(h[4].path, paths::absolute(&h[4].path)); // normalised
        assert!(h[5].cue && h[6].cue);
        assert_eq!((h[5].track_no, h[5].end), (2, 400.013333));

        // Saving it again gives the C++ bytes back (but for what the C++ app
        // also changes on a re-save: the mixed separator, a 0 s duration).
        playlist_io::save_m3u8(&file, h.items(), false).unwrap();
        let want = src
            .replace("D:\\Music\\Lib/mixed", "D:\\Music\\Lib\\mixed")
            .replace("#EXTINF:0,", "#EXTINF:-1,");
        let got = paths::read_file(&file, paths::DEFAULT_READ_LIMIT).unwrap();
        assert_eq!(String::from_utf8(got).unwrap(), want);

        // The library's copy of CUE track 2 (start in 1/75 s, not the
        // microseconds of the file) is the same history row.
        let part2 = TrackInfo {
            path: image.to_owned(),
            cue: true,
            start: 190.0 + 37.0 / 75.0,
            end: 400.0 + 1.0 / 75.0,
            track_no: 2,
            ..TrackInfo::default()
        };
        let id = h[5].id;
        assert!(record(&mut h, &part2, HISTORY_MAX));
        assert_eq!((h.len(), h[0].id), (8, id));
        save(&mut h).unwrap();
        let again = load(&file, |_| None).unwrap();
        assert_eq!(again[0].title, "Part 2");
        assert_eq!(again.len(), 8);
    }

    #[test]
    fn tags_arriving_after_load_rewrite_only_what_changed() {
        use crate::track::TagFields;
        let tmp = TempDir::new("tags_after_load");
        let file = file_in(&tmp.0);
        let mut h = empty(&file);
        let song = |name: &str| paths::join(&tmp.0, name);
        for (i, (name, title, artist)) in [
            ("🎵 tune.mp3", "🎵 Tune", "DJ 😀"),
            ("夜航.flac", "夜航", "林雨"),
            ("한국어 노래.ogg", "가짜 노래", ""),
            ("untitled take.m4a", "", ""),
        ]
        .into_iter()
        .enumerate()
        {
            let mut t = track(&song(name), title);
            t.artist = artist.into();
            t.duration = 100.0 + i as f64 + 0.4;
            assert!(record(&mut h, &t, HISTORY_MAX));
        }
        save(&mut h).unwrap();
        let saved = paths::read_file(&file, paths::DEFAULT_READ_LIMIT).unwrap();

        // The next start: no library yet, then every file's tags are read.
        let mut h = load(&file, |_| None).unwrap();
        assert_eq!(h.len(), 4);
        std::fs::remove_file(&file).unwrap();
        let rows: Vec<TrackInfo> = h.items().to_vec();
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row.state, TrackState::Unloaded);
            h.apply_tags(
                row.id,
                &TagFields {
                    title: row.title.clone(),
                    artist: row.artist.clone(),
                    // What the file really is: a little off the whole second.
                    duration: row.duration + 0.4,
                    year: 2020 + i as i32,
                    bitrate: 320,
                    sample_rate: 44_100,
                    channels: 2,
                    ..TagFields::default()
                },
            );
        }
        h.set_state(rows[0].id, TrackState::Unplayable);
        // The most recent track plays again: still on top.
        assert!(!record(&mut h, &rows[0], HISTORY_MAX));
        assert!(h.items().iter().all(|t| t.bitrate == 320));
        assert!(!h.is_modified());
        save(&mut h).unwrap();
        assert!(!paths::exists(&file), "nothing to save: no write");

        // One retagged file: saved, and the file says so.
        h.apply_tags(
            rows[2].id,
            &TagFields {
                title: "夜航 (重制)".into(),
                ..TagFields::default()
            },
        );
        assert!(h.is_modified());
        save(&mut h).unwrap();
        let now = paths::read_file(&file, paths::DEFAULT_READ_LIMIT).unwrap();
        assert_ne!(now, saved);
        let back = load(&file, |_| None).unwrap();
        // Most recent first; a file without a title is listed by its name.
        assert_eq!(
            titles(&back),
            ["untitled take", "가짜 노래", "夜航 (重制)", "🎵 Tune"]
        );
        assert_eq!(back[3].artist, "DJ 😀");
        // Loading and saving that again is byte-identical.
        let mut back = back;
        std::fs::remove_file(&file).unwrap();
        playlist_io::save_m3u8(&file, back.items(), false).unwrap();
        assert_eq!(
            paths::read_file(&file, paths::DEFAULT_READ_LIMIT).unwrap(),
            now
        );
        save(&mut back).unwrap();
    }
}
