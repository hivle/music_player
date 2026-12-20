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
}
