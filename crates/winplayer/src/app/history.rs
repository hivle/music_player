//! Play history with the time of each line and how often it was played.
//!
//! The list itself is [`wp_core::history`]: `history.m3u8`, most recent
//! first, absolute paths, capped at [`HISTORY_MAX`] — the C++ app's format,
//! unchanged. A song has one line per local calendar day, so the same path
//! may occur several times. The History tab also shows *when* (day headers, a
//! clock time per row) and how often that day, which that format cannot hold,
//! so these live in a side file `history.times.txt` next to it:
//!
//! ```text
//! WPHISTTIMES 1
//! <unix seconds>\t<CUE start in ms>\t<path>
//! plays\t<n>
//! ```
//!
//! one entry per row, in list order. `plays` belongs to the entry above it
//! and is written only when it is more than 1. A row without a time has `-`
//! for the seconds: that keeps the entries in step with the rows. Versions
//! up to 2.1.7 skip both kinds of line, so they still read the file (and give
//! every line of a song the time of its newest one).
//!
//! Rows are matched to entries in order (see [`assign`]), so a history
//! written by the C++ app (no side file, or a stale one) still loads; rows
//! without a time have none (`None`, shown as "earlier").
//!
//! While songs play *from* the history, its rows stand still
//! ([`History::hold`]): the marker goes down the list as in any other list,
//! instead of every song jumping to the top. What is played meanwhile waits,
//! with its time, and goes to its place when something is played from
//! elsewhere ([`History::release`]). The files have it at once.
//!
//! The day of a line is not stored: it is the local day of its time, in the
//! time zone the computer is in now.

use std::collections::{HashMap, HashSet, VecDeque};

use wp_core::history::{self as core_history, song_key, start_ms, HISTORY_MAX};
use wp_core::paths;
use wp_core::playlist::Playlist;
use wp_core::playlist_io::{PlaylistEntry, PlaylistError};
use wp_core::track::TrackInfo;

/// Name of the side file with the play times.
pub const TIMES_FILE_NAME: &str = "history.times.txt";
const TIMES_HEADER: &str = "WPHISTTIMES 1";
/// In place of the time of a row without one.
const NO_TIME: &str = "-";
/// Starts the line with the number of plays.
const PLAYS: &str = "plays\t";

/// The local calendar day (as a number) a time falls on.
fn local_day(unix: i64) -> i64 {
    crate::shell::local_time(unix).day_number()
}

/// The plays one line stands for.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Play {
    /// Unix seconds of the last one.
    at: i64,
    /// How many that day (at least 1).
    plays: u32,
}

/// An entry of the side file.
struct Entry<'a> {
    /// `None` for a row without a time.
    play: Option<Play>,
    ms: i64,
    path: &'a str,
}

fn parse_times(text: &str) -> Vec<Entry<'_>> {
    let mut out: Vec<Entry> = Vec::new();
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some(TIMES_HEADER) {
        return out;
    }
    // Whether the line above was an entry: a count after a damaged line is
    // not the count of the entry before that.
    let mut follows = false;
    for line in lines {
        if let (true, Some(n)) = (follows, line.strip_prefix(PLAYS)) {
            follows = false;
            if let (Some(p), Ok(n)) = (
                out.last_mut().and_then(|e| e.play.as_mut()),
                n.trim().parse::<u32>(),
            ) {
                p.plays = n.max(1);
            }
            continue;
        }
        follows = false;
        let mut f = line.splitn(3, '\t');
        let (Some(t), Some(ms), Some(path)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        let play = match t.parse::<i64>() {
            Ok(at) => Some(Play { at, plays: 1 }),
            Err(_) if t == NO_TIME => None,
            Err(_) => continue,
        };
        let Ok(ms) = ms.parse::<i64>() else {
            continue;
        };
        if !path.is_empty() {
            out.push(Entry { play, ms, path });
            follows = true;
        }
    }
    out
}

/// How many of the first pairs of the two agree.
fn agreeing<'a>(
    rows: impl Iterator<Item = &'a TrackInfo>,
    entries: impl Iterator<Item = &'a Entry<'a>>,
) -> usize {
    rows.zip(entries)
        .take_while(|(r, e)| start_ms(r.start) == e.ms && r.path == e.path)
        .count()
}

/// The entry of each row.
///
/// Normally the two are in step. When they are not (a damaged entry, a list
/// saved without its times, a stale side file), what still agrees at the top
/// and at the bottom is matched first, so that a hole stays where it is
/// instead of shifting the times of a song's other days; what is left in the
/// middle goes by song, in order.
fn assign(rows: &[TrackInfo], entries: &[Entry]) -> Vec<Option<Play>> {
    let mut out = vec![None; rows.len()];
    let (top, bottom);
    if rows.len() <= entries.len() {
        top = agreeing(rows.iter(), entries.iter());
        bottom = agreeing(rows[top..].iter().rev(), entries[top..].iter().rev());
    } else {
        // More rows than entries: the new ones are at the top, so the bottom
        // goes first.
        bottom = agreeing(rows.iter().rev(), entries.iter().rev());
        top = agreeing(
            rows[..rows.len() - bottom].iter(),
            entries[..entries.len() - bottom].iter(),
        );
    }
    for (o, e) in out.iter_mut().zip(entries).take(top) {
        *o = e.play;
    }
    for (o, e) in out.iter_mut().rev().zip(entries.iter().rev()).take(bottom) {
        *o = e.play;
    }
    let rest = &rows[top..rows.len() - bottom];
    let left = &entries[top..entries.len() - bottom];
    if rest.is_empty() || left.is_empty() {
        return out;
    }
    // By key, not by spelling: the rows may have the library's spelling of a
    // path by now.
    let mut by_song: HashMap<(String, i64), VecDeque<Option<Play>>> = HashMap::new();
    for e in left {
        by_song
            .entry((song_key(e.path, 0.0).0, e.ms))
            .or_default()
            .push_back(e.play);
    }
    for (i, r) in rest.iter().enumerate() {
        if let Some(q) = by_song.get_mut(&song_key(&r.path, r.start)) {
            out[top + i] = q.pop_front().flatten();
        }
    }
    out
}

/// The play history (UI thread).
#[derive(Debug)]
pub struct History {
    list: Playlist,
    /// Row id → its plays.
    played: HashMap<u64, Play>,
    /// Row id of the last play, also when that row is gone.
    newest: u64,
    /// The rows stand still: the row of each song that was queued from here.
    held: Option<HashMap<(String, i64), u64>>,
    /// What was played meanwhile, oldest first.
    waiting: Vec<(TrackInfo, i64)>,
    times_file: String,
    times_dirty: bool,
    /// [`local_day`], but for the tests.
    day_of: fn(i64) -> i64,
}

impl History {
    /// Loads `<data_dir>/history.m3u8` and its times. `resolve` returns the
    /// library's copy of an entry when it has one. A missing or unreadable
    /// file gives an empty history.
    pub fn load(
        data_dir: &str,
        resolve: impl FnMut(&PlaylistEntry) -> Option<TrackInfo>,
    ) -> History {
        let mut h = History::empty(data_dir);
        if let Ok(list) = core_history::load(&h.list.file, resolve) {
            h.list = list;
        }
        h.newest = h.list.get(0).map_or(0, |t| t.id);
        h.load_times();
        h
    }

    /// An empty history saved under `data_dir` (nothing is read).
    pub fn empty(data_dir: &str) -> History {
        History {
            list: core_history::empty(&core_history::file_in(data_dir)),
            played: HashMap::new(),
            newest: 0,
            held: None,
            waiting: Vec::new(),
            times_file: paths::join(data_dir, TIMES_FILE_NAME),
            times_dirty: false,
            day_of: local_day,
        }
    }

    fn load_times(&mut self) {
        let Ok(bytes) = paths::read_file(&self.times_file, 8 << 20) else {
            return;
        };
        let text = String::from_utf8_lossy(&bytes);
        let rows = self.list.items();
        for (row, play) in rows.iter().zip(assign(rows, &parse_times(&text))) {
            if let Some(p) = play {
                self.played.insert(row.id, p);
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

    fn play_of(&self, row: usize) -> Option<&Play> {
        self.list.get(row).and_then(|t| self.played.get(&t.id))
    }

    /// When row `row` was last played (unix seconds), if known.
    pub fn played_at(&self, row: usize) -> Option<i64> {
        self.play_of(row).map(|p| p.at)
    }

    /// How often row `row` was played on its day (1 if not known).
    pub fn plays(&self, row: usize) -> u32 {
        self.play_of(row).map_or(1, |p| p.plays)
    }

    /// True for the only row that can be the song playing now: the one of
    /// the last play, or the one the song was queued from. (If the user
    /// removed it, none is.)
    pub fn is_marked(&self, row: usize) -> bool {
        self.list.get(row).is_some_and(|t| match &self.held {
            Some(from) => from.get(&song_key(&t.path, t.start)) == Some(&t.id),
            None => t.id == self.newest,
        })
    }

    /// These rows are the queue now: from here on no row moves and none is
    /// added, until [`release`](Self::release). (A song that is there twice
    /// is marked at the first.)
    pub fn hold(&mut self, rows: impl IntoIterator<Item = usize>) {
        let mut from = HashMap::new();
        for t in rows.into_iter().filter_map(|r| self.list.get(r)) {
            from.entry(song_key(&t.path, t.start)).or_insert(t.id);
        }
        self.held = Some(from);
    }

    /// The rows may move again: what was played meanwhile goes to its place.
    /// Returns false if that was nothing.
    pub fn release(&mut self) -> bool {
        self.held = None;
        let waiting = std::mem::take(&mut self.waiting);
        for (t, at) in &waiting {
            self.record(t, *at);
        }
        !waiting.is_empty()
    }

    /// Records `track` as played at `now` (unix seconds). Its line of that
    /// day goes to the top and counts one more play; without one, a new line
    /// is added (later, while the rows are [held](Self::hold)). Returns false if the rows are as before (it was on top
    /// already).
    pub fn record(&mut self, track: &TrackInfo, now: i64) -> bool {
        if self.held.is_some() {
            self.waiting.push((track.clone(), now));
            self.times_dirty = true;
            return false;
        }
        let today = (self.day_of)(now);
        let (played, day_of) = (&self.played, self.day_of);
        let changed = core_history::record(&mut self.list, track, HISTORY_MAX, |t| {
            played.get(&t.id).is_some_and(|p| day_of(p.at) == today)
        });
        if let Some(top) = self.list.get(0) {
            self.newest = top.id;
            // (Counted from the entry: a row without a time is never today's.)
            let plays = self.played.get(&top.id).map_or(0, |p| p.plays);
            self.played.insert(
                top.id,
                Play {
                    at: now,
                    plays: plays.saturating_add(1),
                },
            );
            self.times_dirty = true;
        }
        if changed {
            self.prune();
        }
        changed
    }

    fn prune(&mut self) {
        if self.played.len() > self.list.len() {
            let live: HashSet<u64> = self.list.items().iter().map(|t| t.id).collect();
            self.played.retain(|id, _| live.contains(id));
        }
    }

    /// Empties the history. False if it was empty.
    pub fn clear(&mut self) -> bool {
        let changed = core_history::clear(&mut self.list) || !self.waiting.is_empty();
        self.held = None;
        if changed {
            self.waiting.clear();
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

    /// A copy (with other row ids) in which nothing waits.
    fn with_waiting(&self) -> History {
        let mut h = History {
            list: core_history::empty(&self.list.file),
            played: HashMap::new(),
            newest: 0,
            held: None,
            waiting: self.waiting.clone(),
            times_file: self.times_file.clone(),
            times_dirty: true,
            day_of: self.day_of,
        };
        h.list.add_tracks(self.list.items(), None);
        for (old, new) in self.list.items().iter().zip(h.list.items()) {
            if let Some(p) = self.played.get(&old.id) {
                h.played.insert(new.id, *p);
            }
        }
        h.release();
        h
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
        if !self.waiting.is_empty() {
            // The files have what waits at its place already.
            self.with_waiting().save()?;
            self.list.clear_modified();
            self.times_dirty = false;
            return Ok(());
        }
        let list_modified = self.list.is_modified();
        core_history::save(&mut self.list)?;
        if list_modified || self.times_dirty {
            let mut out = String::with_capacity(96 * self.list.len() + 16);
            out.push_str(TIMES_HEADER);
            out.push('\n');
            for t in self.list.items() {
                // Left out of history.m3u8 too.
                if t.path.is_empty() || t.path.contains(['\r', '\n']) {
                    continue;
                }
                let play = self.played.get(&t.id);
                match play {
                    Some(p) => out.push_str(&p.at.to_string()),
                    None => out.push_str(NO_TIME),
                }
                out.push_str(&format!("\t{}\t{}\n", start_ms(t.start), t.path));
                if let Some(p) = play.filter(|p| p.plays > 1) {
                    out.push_str(&format!("{PLAYS}{}\n", p.plays));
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

    const DAY: i64 = 86_400;

    /// The day in a time zone without an offset, so that no test depends on
    /// where it runs.
    fn utc_day(t: i64) -> i64 {
        t.div_euclid(DAY)
    }

    fn empty(dir: &str) -> History {
        History {
            day_of: utc_day,
            ..History::empty(dir)
        }
    }

    fn load(dir: &str) -> History {
        History {
            day_of: utc_day,
            ..History::load(dir, |_| None)
        }
    }

    /// The lines as "title time plays".
    fn lines(h: &History) -> Vec<String> {
        (0..h.list().len())
            .map(|r| {
                let at = h.played_at(r).map_or("-".into(), |t| t.to_string());
                format!("{} {at} {}", paths::stem(&h.list()[r].path), h.plays(r))
            })
            .collect()
    }

    fn times_text(dir: &str) -> String {
        let file = paths::join(dir, TIMES_FILE_NAME);
        String::from_utf8(paths::read_file(&file, 1 << 20).unwrap()).unwrap()
    }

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
        let mut h = load(&tmp.0);
        assert!(h.list().is_empty());
        h.record(&track(&tmp.0, "a.mp3"), 100);
        h.record(&track(&tmp.0, "b.mp3"), 200);
        h.record(&track(&tmp.0, "a.mp3"), 300); // moves up, new time
        assert_eq!(h.played_at(0), Some(300));
        assert_eq!(h.played_at(1), Some(200));
        h.save().unwrap();
        assert!(!h.is_dirty());

        let again = load(&tmp.0);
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
        assert_eq!(load(&tmp.0).played_at(0), Some(400));
    }

    #[test]
    fn cpp_history_without_times_loads() {
        let tmp = TempDir::new("hist_cpp");
        let a = paths::join(&tmp.0, "夜航.flac");
        let file = core_history::file_in(&tmp.0);
        let nl = if cfg!(windows) { "\r\n" } else { "\n" };
        let text = format!("#EXTM3U{nl}#EXTINF:201,林雨 - 夜航{nl}#EXTALB:远方{nl}{a}{nl}");
        paths::write_file_atomic(&file, text.as_bytes()).unwrap();
        let mut h = load(&tmp.0);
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
        let h = load(&tmp.0);
        assert_eq!(h.played_at(0), Some(7));
    }

    #[test]
    fn remove_and_clear() {
        let tmp = TempDir::new("hist_rm");
        let mut h = empty(&tmp.0);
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
        let text = times_text(&tmp.0);
        assert_eq!(text, format!("{TIMES_HEADER}\n"));
    }

    #[test]
    fn capped_at_the_limit_and_times_pruned() {
        let tmp = TempDir::new("hist_cap");
        let mut h = empty(&tmp.0);
        // A hundred songs a day.
        let at = |i: usize| i as i64 * (DAY / 100);
        for i in 0..HISTORY_MAX + 25 {
            assert!(h.record(&track(&tmp.0, &format!("t{i:04}.mp3")), at(i)));
        }
        assert_eq!(h.list().len(), HISTORY_MAX);
        // Newest first; the 25 oldest fell off the end.
        assert_eq!(h.list()[0].title, format!("t{:04}.mp3", HISTORY_MAX + 24));
        assert_eq!(h.list()[HISTORY_MAX - 1].title, "t0025.mp3");
        assert_eq!(h.played_at(0), Some(at(HISTORY_MAX + 24)));
        assert_eq!(h.played_at(HISTORY_MAX - 1), Some(at(25)));
        assert_eq!(h.played_at(HISTORY_MAX), None);
        assert_eq!(
            h.played.len(),
            HISTORY_MAX,
            "times of dropped rows are forgotten"
        );
        // Replaying a row of that day moves it up; nothing falls off for that.
        let now = at(HISTORY_MAX + 24) + 1;
        assert!(h.record(&track(&tmp.0, "t2003.mp3"), now));
        assert_eq!(h.list().len(), HISTORY_MAX);
        assert_eq!(h.list()[0].title, "t2003.mp3");
        assert_eq!((h.played_at(0), h.plays(0)), (Some(now), 2));
        assert_eq!(h.list()[HISTORY_MAX - 1].title, "t0025.mp3");
        // A song of the oldest day gets a new line, for the oldest one.
        assert!(h.record(&track(&tmp.0, "t0025.mp3"), now));
        assert_eq!(h.list().len(), HISTORY_MAX);
        assert_eq!(h.list()[0].title, "t0025.mp3");
        assert_eq!(h.plays(0), 1);
        assert_eq!(h.list()[HISTORY_MAX - 1].title, "t0026.mp3");
        assert_eq!(h.played.len(), HISTORY_MAX);
        h.save().unwrap();
        let text = times_text(&tmp.0);
        // (The song played twice has a count.)
        assert_eq!(text.lines().count(), 2 + HISTORY_MAX);
        let again = load(&tmp.0);
        assert_eq!(again.list().len(), HISTORY_MAX);
        assert!((0..HISTORY_MAX).all(|r| again.played_at(r) == h.played_at(r)));
    }

    #[test]
    fn same_song_is_one_row_cue_tracks_are_their_own() {
        let tmp = TempDir::new("hist_dedup");
        let mut h = empty(&tmp.0);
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
        let again = load(&tmp.0);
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
        load(dir)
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
        let mut h = load(d);
        assert_eq!(h.played_at(0), None);
        assert!(h.record(&track(d, "b.mp3"), 5));
        assert!(h.save().is_err());
        assert_eq!(h.list().len(), 2);
        assert_eq!(load(d).list().len(), 2, "the list itself was saved");
    }

    #[test]
    fn out_of_range_rows_and_empty_lists() {
        let tmp = TempDir::new("hist_range");
        let mut h = empty(&tmp.0);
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

    #[test]
    fn one_line_per_song_and_day() {
        let tmp = TempDir::new("hist_days");
        let d = &tmp.0;
        let (a, b) = (track(d, "a"), track(d, "b"));
        let mut h = empty(d);
        h.record(&a, 100);
        h.record(&b, 200);
        h.record(&a, 300);
        assert_eq!(lines(&h), ["a 300 2", "b 200 1"]);
        // One second before midnight, and at midnight.
        assert!(!h.record(&a, DAY - 1));
        assert_eq!(lines(&h), [format!("a {} 3", DAY - 1), "b 200 1".into()]);
        assert!(h.record(&a, DAY));
        let old = [format!("a {} 3", DAY - 1), "b 200 1".into()];
        assert_eq!(lines(&h)[0], format!("a {DAY} 1"));
        assert_eq!(lines(&h)[1..], old);
        assert!(h.record(&b, DAY + 5));
        assert!(h.record(&a, DAY + 9));
        assert_eq!(
            lines(&h)[..2],
            [format!("a {} 2", DAY + 9), format!("b {} 1", DAY + 5)]
        );
        assert_eq!(lines(&h)[2..], old, "yesterday is as it was");
        // A year later.
        assert!(h.record(&b, 366 * DAY));
        assert_eq!(h.list().len(), 5);

        // The same after a save and a load.
        h.save().unwrap();
        let mut again = load(d);
        assert_eq!(lines(&again), lines(&h));
        assert!(!again.is_dirty());
        // Counting goes on where it was.
        assert!(!again.record(&b, 366 * DAY + 1));
        assert_eq!(lines(&again)[0], format!("b {} 2", 366 * DAY + 1));
        assert!(again.is_dirty());
        assert_eq!(lines(&again)[1..], lines(&h)[1..]);
    }

    #[test]
    fn clock_set_back_and_another_time_zone() {
        let tmp = TempDir::new("hist_clock");
        let d = &tmp.0;
        let (a, b) = (track(d, "a"), track(d, "b"));
        let mut h = empty(d);
        h.record(&a, 5 * DAY);
        h.record(&b, 5 * DAY + 10);
        // Back within the day: still today's line.
        h.record(&a, 5 * DAY + 4);
        assert_eq!(
            lines(&h),
            [
                format!("a {} 2", 5 * DAY + 4),
                format!("b {} 1", 5 * DAY + 10)
            ]
        );
        // Back over midnight: another day, the later one is left alone.
        h.record(&a, 5 * DAY - 1);
        h.record(&b, 5 * DAY - 1);
        h.record(&a, 5 * DAY - 1);
        // Forward again: the line of that day is found below the others.
        h.record(&b, 5 * DAY + 20);
        assert_eq!(
            lines(&h),
            [
                format!("b {} 2", 5 * DAY + 20),
                format!("a {} 2", 5 * DAY - 1),
                format!("b {} 1", 5 * DAY - 1),
                format!("a {} 2", 5 * DAY + 4),
            ]
        );
        h.save().unwrap();
        assert_eq!(lines(&load(d)), lines(&h));

        // East by ten hours: 15:00 and 23:00 are now on two days, 23:00 and
        // 01:00 on one.
        let mut h = empty(&tmp.path("tz"));
        h.record(&a, 13 * 3600);
        h.record(&a, 15 * 3600);
        assert_eq!(h.list().len(), 1);
        h.day_of = |t| utc_day(t + 10 * 3600);
        h.record(&a, 23 * 3600); // the line of 15:00 is today's here too
        h.record(&a, 25 * 3600);
        assert_eq!(lines(&h), [format!("a {} 4", 25 * 3600)]);
        h.day_of = utc_day;
        h.record(&a, 26 * 3600);
        h.day_of = |t| utc_day(t - 10 * 3600);
        h.record(&b, 27 * 3600);
        h.record(&a, 35 * 3600);
        assert_eq!(h.list().len(), 3);
        // Lines that fall on one day only in the new zone stay two.
        let mut h = empty(&tmp.path("tz2"));
        h.record(&a, 23 * 3600);
        h.record(&a, 25 * 3600);
        assert_eq!(h.list().len(), 2);
        h.day_of = |t| utc_day(t + 10 * 3600);
        h.record(&a, 26 * 3600);
        assert_eq!(
            lines(&h),
            [format!("a {} 2", 26 * 3600), format!("a {} 1", 23 * 3600)]
        );
    }

    #[test]
    fn side_file_with_counts_and_rows_without_a_time() {
        let tmp = TempDir::new("hist_counts");
        let d = &tmp.0;
        let p = |n: &str| paths::join(d, n);
        // A history of the C++ app: no times at all.
        let mut h = with_times(d, &["a", "b"], b"");
        // Played now: a new line, the old one is of an unknown day.
        h.record(&track(d, "a"), 10);
        h.record(&track(d, "a"), 20);
        assert_eq!(lines(&h), ["a 20 2", "a - 1", "b - 1"]);
        h.save().unwrap();
        assert_eq!(
            times_text(d),
            format!(
                "{TIMES_HEADER}\n20\t0\t{a}\nplays\t2\n-\t0\t{a}\n-\t0\t{b}\n",
                a = p("a"),
                b = p("b")
            )
        );
        assert_eq!(lines(&load(d)), ["a 20 2", "a - 1", "b - 1"]);

        // Counts that are damaged, twice there, or of no entry.
        let text = format!(
            "{TIMES_HEADER}\nplays\t9\n5\t0\t{a}\nplays\tmany\n4\t0\t{b}\nplays\t3\nplays\t7\n\
             x\t0\t{c}\nplays\t8\n2\t0\t{d}\nplays\t0\n1\t0\t{e}\nplays\t99999999999\n",
            a = p("a"),
            b = p("b"),
            c = p("c"),
            d = p("d"),
            e = p("e"),
        );
        let h = with_times(d, &["a", "b", "c", "d", "e"], text.as_bytes());
        assert_eq!(lines(&h), ["a 5 1", "b 4 3", "c - 1", "d 2 1", "e 1 1"]);
    }

    #[test]
    fn rows_out_of_step_with_their_times() {
        let tmp = TempDir::new("hist_step");
        let d = &tmp.0;
        let p = |n: &str| paths::join(d, n);
        let names = ["a", "b", "a", "b", "a"];
        let entries = [(50, "a"), (40, "b"), (30, "a"), (20, "b"), (10, "a")];
        let text = |skip: Option<usize>| {
            let mut s = format!("{TIMES_HEADER}\n");
            for (i, (t, n)) in entries.iter().enumerate() {
                match skip == Some(i) {
                    true => s.push_str("broken\n"),
                    false => s.push_str(&format!("{t}\t0\t{}\n", p(n))),
                }
            }
            s
        };
        let all = [Some(50), Some(40), Some(30), Some(20), Some(10)];
        assert_eq!(times_of(&with_times(d, &names, text(None).as_bytes())), all);
        // One damaged entry: a hole there, the other days keep their times.
        for i in 0..5 {
            let mut want = all;
            want[i] = None;
            let h = with_times(d, &names, text(Some(i)).as_bytes());
            assert_eq!(times_of(&h), want, "{i}");
        }
        // The list was saved, the times were not: the new line has none.
        let h = with_times(d, &["a", "a", "b", "a", "b", "a"], text(None).as_bytes());
        assert_eq!(times_of(&h)[1..], all);
        assert_eq!(times_of(&h)[0], None);
        // Cut off.
        let t = text(None);
        let h = with_times(d, &names, &t.as_bytes()[..t.len() / 2]);
        assert_eq!(times_of(&h)[..2], all[..2]);
        assert_eq!(h.list().len(), 5);
        // Another spelling of every path (nothing agrees): by song, in order.
        let t = text(None).replace(
            &format!("{d}{}", paths::SEPARATOR),
            &format!("{d}{s}x{s}..{s}", s = paths::SEPARATOR),
        );
        assert_eq!(times_of(&with_times(d, &names, t.as_bytes())), all);
        // More times than rows.
        let h = with_times(d, &names[..2], text(None).as_bytes());
        assert_eq!(times_of(&h), all[..2]);
    }

    #[test]
    fn the_newest_line() {
        let tmp = TempDir::new("hist_newest");
        let d = &tmp.0;
        let a = track(d, "a");
        let mut h = empty(d);
        assert!(!h.is_marked(0));
        h.record(&a, 1);
        h.record(&a, DAY);
        assert!(h.is_marked(0) && !h.is_marked(1));
        h.save().unwrap();
        let mut h = load(d);
        assert!(h.is_marked(0) && !h.is_marked(1));
        // Removed: the line of the day before does not take its place.
        assert!(h.remove(&[0]));
        assert!(!h.is_marked(0));
        h.record(&a, DAY + 1);
        assert_eq!(lines(&h), [format!("a {} 1", DAY + 1), "a 1 1".into()]);
        assert!(h.is_marked(0) && !h.is_marked(1));
    }

    /// What versions up to 2.1.7 make of the side file: they split each line
    /// in three at the tabs, skip what has no two numbers, and give every
    /// line of a song the first time they find.
    #[test]
    fn older_versions_can_read_the_file() {
        let tmp = TempDir::new("hist_older");
        let d = &tmp.0;
        let mut h = with_times(d, &["c"], b"");
        h.record(&track(d, "a"), 10);
        h.record(&track(d, "a"), DAY);
        h.record(&track(d, "a"), DAY + 1);
        h.save().unwrap();
        let text = times_text(d);
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some("WPHISTTIMES 1"));
        let read: Vec<(i64, i64, &str)> = lines
            .filter_map(|l| {
                let f: Vec<&str> = l.splitn(3, '\t').collect();
                let [t, s, p] = f[..] else { return None };
                Some((t.parse().ok()?, s.parse().ok()?, p))
            })
            .collect();
        let a = paths::join(d, "a");
        assert_eq!(read, [(DAY + 1, 0, a.as_str()), (10, 0, a.as_str())]);
    }

    #[test]
    fn a_full_history_stays_quick() {
        let tmp = TempDir::new("hist_quick");
        let d = &tmp.0;
        // 100 songs, 20 days, the times under another spelling of the folder, so
        // that no entry is found by its text.
        let mut h = empty(d);
        for i in 0..HISTORY_MAX as i64 {
            let t = track(d, &format!("some folder/song {:03}.mp3", i % 100));
            h.record(&t, i / 100 * DAY + i);
        }
        assert_eq!(h.list().len(), HISTORY_MAX);
        h.save().unwrap();
        let file = paths::join(d, TIMES_FILE_NAME);
        let text = times_text(d).replace("some folder", "x/../some folder");
        paths::write_file_atomic(&file, text.as_bytes()).unwrap();
        let t0 = std::time::Instant::now();
        let mut again = load(d);
        assert_eq!(times_of(&again), times_of(&h));
        for i in 0..100 {
            again.record(&track(d, "some folder/song 000.mp3"), 30 * DAY + i);
        }
        assert_eq!(again.plays(0), 100);
        assert_eq!(again.list().len(), HISTORY_MAX);
        // Milliseconds; the limit only catches work that grows with the
        // square of the rows.
        assert!(t0.elapsed().as_secs() < 5, "{:?}", t0.elapsed());
    }

    #[test]
    fn rows_stand_still_while_songs_play_from_them() {
        let tmp = TempDir::new("hist_hold");
        let t = |n: &str| track(&tmp.0, n);
        let mut h = empty(&tmp.0);
        h.record(&t("a.mp3"), DAY); // yesterday
        for (n, at) in [("b.mp3", 0), ("a.mp3", 1), ("c.mp3", 2)] {
            h.record(&t(n), 2 * DAY + at);
        }
        let before = lines(&h);
        assert_eq!(before.len(), 4);
        // From yesterday's "a" on; then "b", again, and one from elsewhere.
        h.hold([3, 2]);
        for (n, at) in [("a.mp3", 10), ("b.mp3", 11), ("b.mp3", 12), ("d.mp3", 13)] {
            assert!(!h.record(&t(n), 2 * DAY + at));
        }
        assert_eq!(lines(&h), before);
        let marked: Vec<usize> = (0..4).filter(|&r| h.is_marked(r)).collect();
        assert_eq!(marked, [2, 3], "not today's line of a");

        let after = [
            format!("d {} 1", 2 * DAY + 13),
            format!("b {} 3", 2 * DAY + 12),
            format!("a {} 2", 2 * DAY + 10),
            format!("c {} 1", 2 * DAY + 2),
            format!("a {DAY} 1"),
        ];
        // The files have it at once, and only once.
        h.save().unwrap();
        assert!(!h.is_dirty());
        assert_eq!(lines(&load(&tmp.0)), after);
        assert_eq!(lines(&h), before);
        // Released: all of it is there.
        assert!(h.release());
        assert_eq!(lines(&h), after);
        assert!(h.is_marked(0) && !h.release());
        h.save().unwrap();
        assert_eq!(lines(&load(&tmp.0)), after);
        // Cleared while it stands still.
        h.hold([0]);
        h.record(&t("d.mp3"), 2 * DAY + 20);
        assert!(h.clear() && !h.release() && h.list().is_empty());
        h.save().unwrap();
        assert!(load(&tmp.0).list().is_empty());
    }
}
