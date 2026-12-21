//! Play history with the time each row was last played.
//!
//! The list itself is [`wp_core::history`]: `history.m3u8`, most recent
//! first, absolute paths, capped at [`HISTORY_MAX`] — the C++ app's file,
//! unchanged. The design's History tab also shows *when* (day headers, a
//! clock time per row), which the C++ format cannot hold, so the times live
//! in a side file `history.times.txt` next to it:
//!
//! ```text
//! WPHISTTIMES 1
//! <unix seconds>\t<CUE start in ms>\t<path>
//! ```
//!
//! one line per row, in list order. Rows are matched to times by path and
//! start, so a history written by the C++ app (no side file, or a stale one)
//! still loads; rows without a time have none (`None`, shown as "earlier").

use std::collections::HashMap;

use wp_core::history::{self as core_history, HISTORY_MAX};
use wp_core::paths;
use wp_core::playlist::Playlist;
use wp_core::playlist_io::{PlaylistEntry, PlaylistError};
use wp_core::track::TrackInfo;

/// Name of the side file with the play times.
pub const TIMES_FILE_NAME: &str = "history.times.txt";
const TIMES_HEADER: &str = "WPHISTTIMES 1";

fn start_ms(start: f64) -> i64 {
    if start.is_finite() {
        (start * 1000.0).round() as i64
    } else {
        0
    }
}

/// The play history (UI thread).
#[derive(Debug)]
pub struct History {
    list: Playlist,
    /// Row id → unix seconds of its last play.
    played: HashMap<u64, i64>,
    times_file: String,
    times_dirty: bool,
}

impl History {
    /// Loads `<data_dir>/history.m3u8` and its times. `resolve` returns the
    /// library's copy of an entry when it has one. A missing or unreadable
    /// file gives an empty history.
    pub fn load(
        data_dir: &str,
        resolve: impl FnMut(&PlaylistEntry) -> Option<TrackInfo>,
    ) -> History {
        let file = core_history::file_in(data_dir);
        let list =
            core_history::load(&file, resolve).unwrap_or_else(|_| core_history::empty(&file));
        let mut h = History {
            list,
            played: HashMap::new(),
            times_file: paths::join(data_dir, TIMES_FILE_NAME),
            times_dirty: false,
        };
        h.load_times();
        h
    }

    /// An empty history saved under `data_dir` (nothing is read).
    pub fn empty(data_dir: &str) -> History {
        History {
            list: core_history::empty(&core_history::file_in(data_dir)),
            played: HashMap::new(),
            times_file: paths::join(data_dir, TIMES_FILE_NAME),
            times_dirty: false,
        }
    }

    fn load_times(&mut self) {
        let Ok(bytes) = paths::read_file(&self.times_file, 8 << 20) else {
            return;
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut lines = text.lines();
        if lines.next().map(str::trim) != Some(TIMES_HEADER) {
            return;
        }
        // (path, start ms) → time; the first (most recent) line wins.
        let mut times: Vec<(i64, i64, &str)> = Vec::new();
        for line in lines {
            let mut f = line.splitn(3, '\t');
            let (Some(t), Some(s), Some(p)) = (f.next(), f.next(), f.next()) else {
                continue;
            };
            let (Ok(t), Ok(s)) = (t.parse::<i64>(), s.parse::<i64>()) else {
                continue;
            };
            if !p.is_empty() {
                times.push((t, s, p));
            }
        }
        // The file is written from the rows' own paths, so a row is normally
        // found by its exact spelling; only the others are compared as paths
        // (another spelling of the same file), which normalises both sides.
        let mut exact: HashMap<(i64, &str), i64> = HashMap::with_capacity(times.len());
        for &(t, s, p) in &times {
            exact.entry((s, p)).or_insert(t);
        }
        for row in self.list.items() {
            let ms = start_ms(row.start);
            let found = exact.get(&(ms, row.path.as_str())).copied().or_else(|| {
                times
                    .iter()
                    .find(|(_, s, p)| *s == ms && paths::same_path(p, &row.path))
                    .map(|&(t, _, _)| t)
            });
            if let Some(t) = found {
                self.played.insert(row.id, t);
            }
        }
    }

    /// The rows, most recent first.
    pub fn list(&self) -> &Playlist {
        &self.list
    }

    pub(crate) fn list_mut(&mut self) -> &mut Playlist {
        &mut self.list
    }

    /// When row `row` was last played (unix seconds), if known.
    pub fn played_at(&self, row: usize) -> Option<i64> {
        self.list
            .get(row)
            .and_then(|t| self.played.get(&t.id))
            .copied()
    }

    /// Records `track` as played at `now` (unix seconds): it goes to the
    /// top (a repeat moves up). Returns false if nothing changed.
    pub fn record(&mut self, track: &TrackInfo, now: i64) -> bool {
        let changed = core_history::record(&mut self.list, track, HISTORY_MAX);
        if let Some(top) = self.list.get(0) {
            let id = top.id;
            if self.played.insert(id, now) != Some(now) {
                self.times_dirty = true;
            }
        }
        if changed {
            self.prune();
        }
        changed
    }

    fn prune(&mut self) {
        if self.played.len() > self.list.len() {
            let live: std::collections::HashSet<u64> =
                self.list.items().iter().map(|t| t.id).collect();
            self.played.retain(|id, _| live.contains(id));
        }
    }

    /// Empties the history. False if it was empty.
    pub fn clear(&mut self) -> bool {
        let changed = core_history::clear(&mut self.list);
        if changed {
            self.played.clear();
            self.times_dirty = true;
        }
        changed
    }

    /// Removes rows (indices). False if none was valid.
    pub fn remove(&mut self, rows: &[usize]) -> bool {
        let valid: Vec<usize> = rows
            .iter()
            .copied()
            .filter(|&r| r < self.list.len())
            .collect();
        if valid.is_empty() {
            return false;
        }
        self.list.remove(&valid);
        self.prune();
        self.times_dirty = true;
        true
    }

    /// Needs saving.
    pub fn is_dirty(&self) -> bool {
        self.list.is_modified() || self.times_dirty
    }

    /// Writes `history.m3u8` (if modified) and the times.
    pub fn save(&mut self) -> Result<(), PlaylistError> {
        if !self.is_dirty() {
            return Ok(());
        }
        let list_modified = self.list.is_modified();
        core_history::save(&mut self.list)?;
        if list_modified || self.times_dirty {
            let mut out = String::with_capacity(64 * self.list.len() + 16);
            out.push_str(TIMES_HEADER);
            out.push('\n');
            for t in self.list.items() {
                if let Some(at) = self.played.get(&t.id) {
                    out.push_str(&format!("{at}\t{}\t{}\n", start_ms(t.start), t.path));
                }
            }
            paths::write_file_atomic(&self.times_file, out.as_bytes())
                .map_err(PlaylistError::Write)?;
            self.times_dirty = false;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testutil::TempDir;
    use wp_core::track::TrackState;

    fn track(dir: &str, name: &str) -> TrackInfo {
        TrackInfo {
            path: paths::join(dir, name),
            title: name.into(),
            state: TrackState::Loaded,
            ..TrackInfo::default()
        }
    }

    #[test]
    fn times_round_trip_and_follow_moves() {
        let tmp = TempDir::new("hist_times");
        let mut h = History::load(&tmp.0, |_| None);
        assert!(h.list().is_empty());
        h.record(&track(&tmp.0, "a.mp3"), 100);
        h.record(&track(&tmp.0, "b.mp3"), 200);
        h.record(&track(&tmp.0, "a.mp3"), 300); // moves up, new time
        assert_eq!(h.played_at(0), Some(300));
        assert_eq!(h.played_at(1), Some(200));
        h.save().unwrap();
        assert!(!h.is_dirty());

        let again = History::load(&tmp.0, |_| None);
        assert_eq!(again.list().len(), 2);
        assert_eq!(again.list()[0].title, "a.mp3");
        assert_eq!(
            (again.played_at(0), again.played_at(1)),
            (Some(300), Some(200))
        );

        // Replaying the top track only refreshes its time.
        let mut h = again;
        assert!(!h.record(&track(&tmp.0, "a.mp3"), 400));
        assert!(h.is_dirty());
        h.save().unwrap();
        assert_eq!(History::load(&tmp.0, |_| None).played_at(0), Some(400));
    }

    #[test]
    fn cpp_history_without_times_loads() {
        let tmp = TempDir::new("hist_cpp");
        let a = paths::join(&tmp.0, "夜航.flac");
        let file = core_history::file_in(&tmp.0);
        let nl = if cfg!(windows) { "\r\n" } else { "\n" };
        let text = format!("#EXTM3U{nl}#EXTINF:201,林雨 - 夜航{nl}#EXTALB:远方{nl}{a}{nl}");
        paths::write_file_atomic(&file, text.as_bytes()).unwrap();
        let mut h = History::load(&tmp.0, |_| None);
        assert_eq!(h.list().len(), 1);
        assert_eq!(h.list()[0].artist, "林雨");
        assert_eq!(h.played_at(0), None);
        // Saving untouched history writes nothing.
        h.save().unwrap();
        assert!(!paths::exists(&paths::join(&tmp.0, TIMES_FILE_NAME)));
        // A stale times file (other rows) is ignored row by row.
        paths::write_file_atomic(
            &paths::join(&tmp.0, TIMES_FILE_NAME),
            format!("{TIMES_HEADER}\n5\t0\t/nowhere/x.mp3\n7\t0\t{a}\n").as_bytes(),
        )
        .unwrap();
        let h = History::load(&tmp.0, |_| None);
        assert_eq!(h.played_at(0), Some(7));
    }

    #[test]
    fn remove_and_clear() {
        let tmp = TempDir::new("hist_rm");
        let mut h = History::empty(&tmp.0);
        for (i, n) in ["a", "b", "c"].iter().enumerate() {
            h.record(&track(&tmp.0, n), i as i64);
        }
        assert!(h.remove(&[1, 9]));
        assert_eq!(h.list().len(), 2);
        assert_eq!((h.played_at(0), h.played_at(1)), (Some(2), Some(0)));
        assert!(!h.remove(&[5]));
        assert!(h.clear());
        assert!(!h.clear());
        h.save().unwrap();
        let text = String::from_utf8(
            paths::read_file(&paths::join(&tmp.0, TIMES_FILE_NAME), 1 << 20).unwrap(),
        )
        .unwrap();
        assert_eq!(text, format!("{TIMES_HEADER}\n"));
    }

    #[test]
    fn capped_at_the_limit_and_times_pruned() {
        let tmp = TempDir::new("hist_cap");
        let mut h = History::empty(&tmp.0);
        for i in 0..HISTORY_MAX + 25 {
            assert!(h.record(&track(&tmp.0, &format!("t{i:04}.mp3")), i as i64));
        }
        assert_eq!(h.list().len(), HISTORY_MAX);
        // Newest first; the 25 oldest fell off the end.
        assert_eq!(h.list()[0].title, format!("t{:04}.mp3", HISTORY_MAX + 24));
        assert_eq!(h.list()[HISTORY_MAX - 1].title, "t0025.mp3");
        assert_eq!(h.played_at(0), Some((HISTORY_MAX + 24) as i64));
        assert_eq!(h.played_at(HISTORY_MAX - 1), Some(25));
        assert_eq!(h.played_at(HISTORY_MAX), None);
        assert_eq!(
            h.played.len(),
            HISTORY_MAX,
            "times of dropped rows are forgotten"
        );
        // Replaying the oldest row moves it up; nothing falls off for that.
        assert!(h.record(&track(&tmp.0, "t0025.mp3"), 9_000));
        assert_eq!(h.list().len(), HISTORY_MAX);
        assert_eq!(h.list()[0].title, "t0025.mp3");
        assert_eq!(h.played_at(0), Some(9_000));
        assert_eq!(h.list()[HISTORY_MAX - 1].title, "t0026.mp3");
        h.save().unwrap();
        let text = String::from_utf8(
            paths::read_file(&paths::join(&tmp.0, TIMES_FILE_NAME), 1 << 20).unwrap(),
        )
        .unwrap();
        assert_eq!(text.lines().count(), 1 + HISTORY_MAX);
        let again = History::load(&tmp.0, |_| None);
        assert_eq!(again.list().len(), HISTORY_MAX);
        assert!((0..HISTORY_MAX).all(|r| again.played_at(r) == h.played_at(r)));
    }

    #[test]
    fn same_song_is_one_row_cue_tracks_are_their_own() {
        let tmp = TempDir::new("hist_dedup");
        let mut h = History::empty(&tmp.0);
        let a = track(&tmp.0, "a.mp3");
        assert!(h.record(&a, 1));
        // Another spelling of the same file is the same song.
        let mut respelled = a.clone();
        respelled.path = paths::join(&paths::join(&tmp.0, "sub"), "../a.mp3");
        respelled.title = "other title".into();
        assert!(!h.record(&respelled, 2));
        assert_eq!(h.list().len(), 1);
        assert_eq!(h.list()[0].title, "a.mp3", "the row keeps its fields");
        assert_eq!(h.played_at(0), Some(2));
        // The same file name in another folder is another song.
        assert!(h.record(&track(&paths::join(&tmp.0, "sub"), "a.mp3"), 3));
        assert_eq!(h.list().len(), 2);
        // CUE tracks of one image file: one row per start.
        let cue = |start: f64, title: &str| TrackInfo {
            path: paths::join(&tmp.0, "album.flac"),
            title: title.into(),
            cue: true,
            start,
            end: start + 60.0,
            ..TrackInfo::default()
        };
        assert!(h.record(&cue(0.0, "one"), 10));
        assert!(h.record(&cue(60.0, "two"), 11));
        assert!(h.record(&cue(0.0, "one"), 12));
        assert!(!h.record(&cue(0.0004, "one"), 13)); // same millisecond
        let titles: Vec<&str> = h.list().items().iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, ["one", "two", "a.mp3", "a.mp3"]);
        assert_eq!(
            (0..4).map(|r| h.played_at(r)).collect::<Vec<_>>(),
            [Some(13), Some(11), Some(3), Some(2)]
        );
        // The times follow the CUE rows through a save and a load.
        h.save().unwrap();
        let again = History::load(&tmp.0, |_| None);
        assert_eq!(again.list().len(), 4);
        assert_eq!(
            (0..4).map(|r| again.played_at(r)).collect::<Vec<_>>(),
            [Some(13), Some(11), Some(3), Some(2)]
        );
        assert!(again.list()[1].cue);
        assert!((again.list()[1].start - 60.0).abs() < 1e-6);
    }

    /// Writes a history of `names` (in `dir`) and the given times file.
    fn with_times(dir: &str, names: &[&str], times: &[u8]) -> History {
        let nl = if cfg!(windows) { "\r\n" } else { "\n" };
        let mut text = format!("#EXTM3U{nl}");
        for n in names {
            text.push_str(&paths::join(dir, n));
            text.push_str(nl);
        }
        paths::write_file_atomic(&core_history::file_in(dir), text.as_bytes()).unwrap();
        paths::write_file_atomic(&paths::join(dir, TIMES_FILE_NAME), times).unwrap();
        History::load(dir, |_| None)
    }

    fn times_of(h: &History) -> Vec<Option<i64>> {
        (0..h.list().len()).map(|r| h.played_at(r)).collect()
    }

    #[test]
    fn times_file_with_stale_duplicate_and_respelled_entries() {
        let tmp = TempDir::new("hist_times_edge");
        let d = &tmp.0;
        let p = |n: &str| paths::join(d, n);
        let names = ["a.mp3", "b.mp3", "c.mp3", "d.mp3"];

        // Exact paths, in another order than the rows, with entries for
        // files that are no longer in the history and one row without any.
        let text = format!(
            "{TIMES_HEADER}\n40\t0\t{}\n99\t0\t{}\n10\t0\t{}\n20\t0\t{}\n",
            p("d.mp3"),
            p("gone.mp3"),
            p("a.mp3"),
            p("b.mp3"),
        );
        let h = with_times(d, &names, text.as_bytes());
        assert_eq!(times_of(&h), [Some(10), Some(20), None, Some(40)]);
        // Loading with a stale times file is not a change to save.
        assert!(!h.is_dirty());

        // The same file written twice: the first line (the most recent
        // play) counts.
        let text = format!("{TIMES_HEADER}\n77\t0\t{a}\n11\t0\t{a}\n", a = p("a.mp3"));
        let h = with_times(d, &names, text.as_bytes());
        assert_eq!(times_of(&h), [Some(77), None, None, None]);

        // Another spelling of a row's path still finds the row; an exact
        // line for another row is not disturbed by it.
        let respelled = paths::join(&paths::join(d, "x"), "../b.mp3");
        let doubled = format!("{d}{sep}{sep}c.mp3", sep = paths::SEPARATOR);
        let text = format!(
            "{TIMES_HEADER}\n5\t0\t{respelled}\n6\t0\t{doubled}\n7\t0\t{}\n",
            p("a.mp3")
        );
        let h = with_times(d, &names, text.as_bytes());
        assert_eq!(times_of(&h), [Some(7), Some(5), Some(6), None]);

        // The start must match too: a time for a CUE track at 30 s is not
        // the time of the whole file, and the other way round.
        let text = format!(
            "{TIMES_HEADER}\n5\t30000\t{}\n6\t0\t{}\n",
            p("a.mp3"),
            p("b.mp3")
        );
        let h = with_times(d, &names, text.as_bytes());
        assert_eq!(times_of(&h), [None, Some(6), None, None]);

        // Windows line ends, blank lines, and lines that are not entries.
        let text = format!(
            "{TIMES_HEADER}\r\n\r\nnot an entry\r\n12\t0\r\n\t\t\r\nsoon\t0\t{a}\r\n13\tzero\t{a}\r\n14\t0\t\r\n15\t0\t{a}\r\n-3\t0\t{b}\r\n",
            a = p("a.mp3"),
            b = p("b.mp3"),
        );
        let h = with_times(d, &names, text.as_bytes());
        assert_eq!(times_of(&h), [Some(15), Some(-3), None, None]);

        // A path with a tab in it is kept whole (three fields, the last one
        // is the rest of the line).
        let tabbed = p("tab\there.mp3");
        let text = format!("{TIMES_HEADER}\n8\t0\t{tabbed}\n");
        let h = with_times(d, &["tab\there.mp3"], text.as_bytes());
        if h.list().len() == 1 && h.list()[0].path == tabbed {
            assert_eq!(times_of(&h), [Some(8)]);
        }
    }

    #[test]
    fn times_file_that_is_not_ours_is_ignored() {
        let tmp = TempDir::new("hist_times_bad");
        let d = &tmp.0;
        let a = paths::join(d, "a.mp3");
        let entry = format!("7\t0\t{a}\n");
        let mut cases: Vec<Vec<u8>> = vec![
            Vec::new(),
            entry.clone().into_bytes(),                     // no header
            format!("WPHISTTIMES 2\n{entry}").into_bytes(), // a later format
            format!("\n{TIMES_HEADER}\n{entry}").into_bytes(),
            vec![0xff, 0xfe, 0x00, 0x9f, 0x0a, 0x00],
            vec![b'\n'; 4096],
        ];
        // Not UTF-8 after a good header: the good lines still count.
        let mut mixed = format!("{TIMES_HEADER}\n").into_bytes();
        mixed.extend_from_slice(&[0xff, 0xfe, b'\t', 0x9f, b'\t', 0xc3, 0x28, b'\n']);
        mixed.extend_from_slice(entry.as_bytes());
        cases.push(mixed);
        // Cut off in the middle of the last line.
        let cut = format!("{TIMES_HEADER}\n{entry}9\t0\t{}", &a[..a.len() - 3]);
        cases.push(cut.into_bytes());
        // A header with spaces around it and a time that does not fit.
        cases.push(
            format!("  {TIMES_HEADER}  \n99999999999999999999\t0\t{a}\n{entry}").into_bytes(),
        );
        let want = [
            None,
            None,
            None,
            None,
            None,
            None,
            Some(7),
            Some(7),
            Some(7),
        ];
        for (bytes, want) in cases.iter().zip(want) {
            let mut h = with_times(d, &["a.mp3"], bytes);
            assert_eq!(h.list().len(), 1);
            assert_eq!(h.played_at(0), want, "{:?}", String::from_utf8_lossy(bytes));
            // Not a reason to write anything, and the file is left as it is.
            assert!(!h.is_dirty());
            h.save().unwrap();
            assert_eq!(
                &paths::read_file(&paths::join(d, TIMES_FILE_NAME), 1 << 20).unwrap(),
                bytes
            );
        }
        // A folder where the times file should be: no times; a play is
        // still recorded and saving reports the error without panicking.
        std::fs::remove_file(paths::join(d, TIMES_FILE_NAME)).unwrap();
        paths::create_dirs(&paths::join(d, TIMES_FILE_NAME)).unwrap();
        let mut h = History::load(d, |_| None);
        assert_eq!(h.played_at(0), None);
        assert!(h.record(&track(d, "b.mp3"), 5));
        assert!(h.save().is_err());
        assert_eq!(h.list().len(), 2);
        assert_eq!(
            History::load(d, |_| None).list().len(),
            2,
            "the list itself was saved"
        );
    }

    #[test]
    fn out_of_range_rows_and_empty_lists() {
        let tmp = TempDir::new("hist_range");
        let mut h = History::empty(&tmp.0);
        assert_eq!(h.played_at(0), None);
        assert!(!h.remove(&[]));
        assert!(!h.remove(&[0, 1, usize::MAX]));
        assert!(!h.clear());
        assert!(!h.is_dirty());
        h.save().unwrap();
        assert!(!paths::exists(&core_history::file_in(&tmp.0)));
        h.record(&track(&tmp.0, "a"), 1);
        h.record(&track(&tmp.0, "b"), 2);
        h.record(&track(&tmp.0, "c"), 3);
        assert!(h.remove(&[2, 2, 0, usize::MAX])); // duplicates, any order
        assert_eq!(h.list().len(), 1);
        assert_eq!(h.list()[0].title, "b");
        assert_eq!(h.played_at(0), Some(2));
        assert_eq!(h.played_at(1), None);
        assert_eq!(h.played.len(), 1);
    }
}
