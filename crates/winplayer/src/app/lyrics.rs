//! Lyrics for the now-playing track, as the C++ app found them: a `.lrc`
//! next to the song (or in a `Lyrics` sub-folder, see
//! [`wp_core::lrc::find_lyrics_file`]), else lyrics embedded in the tags
//! (whole files only: a CUE sub-track's file holds the whole disc).
//! Bilingual LRC (two lines with the same time) gives each line its
//! [`translation`](wp_core::lrc::LyricLine::translation).
//!
//! Loading reads files, so the controller runs [`load_for`] on a short-lived
//! worker thread and applies the result on the UI thread.

use wp_core::lrc::{self, Lyrics, LyricsLookup};
use wp_core::paths;
use wp_core::tags;
use wp_core::track::TrackInfo;

/// Source of lyrics read from the tags ([`Lyrics::source`]).
pub const EMBEDDED: &str = "embedded";

/// Finds and parses the lyrics of `track`; `None` if it has none (or they
/// have no lines).
pub fn load_for(track: &TrackInfo) -> Option<Lyrics> {
    if let Some(f) = lrc::find_lyrics_file(track, &LyricsLookup::default()) {
        if let Ok(l) = lrc::load_lyrics_file(&f) {
            if !l.is_empty() {
                return Some(l);
            }
        }
    }
    if track.cue {
        return None;
    }
    let text = tags::read_embedded_lyrics(&track.path)?;
    let mut l = lrc::parse_lrc(&text);
    l.source = EMBEDDED.to_owned();
    (!l.is_empty()).then_some(l)
}

/// The file name the app looks for next to the song (`<stem>.lrc`), for
/// the "no lyrics" screen.
pub fn lrc_name(track: &TrackInfo) -> String {
    format!("{}.lrc", paths::stem(&track.path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testutil::TempDir;

    #[test]
    fn finds_lrc_next_to_song_and_in_lyrics_folder() {
        let tmp = TempDir::new("lyrics_find");
        let song = paths::join(&tmp.0, "纸飞机与灯塔.mp3");
        std::fs::write(&song, b"not audio").unwrap();
        let t = TrackInfo {
            path: song.clone(),
            ..TrackInfo::default()
        };
        assert_eq!(lrc_name(&t), "纸飞机与灯塔.lrc");
        assert!(load_for(&t).is_none());

        let sub = paths::join(&tmp.0, "Lyrics");
        paths::create_dirs(&sub).unwrap();
        std::fs::write(
            paths::join(&sub, "纸飞机与灯塔.lrc"),
            "[00:01.00]第一行\n[00:01.00]First line\n[00:05.50]第二行\n",
        )
        .unwrap();
        let l = load_for(&t).unwrap();
        assert!(l.synced);
        assert_eq!(l.lines.len(), 2);
        assert_eq!(l.lines[0].text, "第一行");
        assert_eq!(l.lines[0].translation, "First line");
        assert_eq!(l.line_at(6.0), Some(1));

        // Next to the song wins over the sub-folder.
        std::fs::write(paths::join(&tmp.0, "纸飞机与灯塔.lrc"), "[00:02.00]Only\n").unwrap();
        let l = load_for(&t).unwrap();
        assert_eq!(l.lines.len(), 1);
        assert!(l.source.ends_with("纸飞机与灯塔.lrc"));

        // An empty file falls through to the tags (none here).
        std::fs::write(paths::join(&tmp.0, "纸飞机与灯塔.lrc"), "").unwrap();
        std::fs::remove_file(paths::join(&sub, "纸飞机与灯塔.lrc")).unwrap();
        assert!(load_for(&t).is_none());
    }
}
