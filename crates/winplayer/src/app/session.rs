//! Session resume, in the C++ app's format:
//!
//! * `<data>/queue.m3u8`: the queue, absolute paths (removed when the queue
//!   is empty);
//! * `session.index`: the current row (-1 = none);
//! * `session.position`: seconds into it, one decimal (0 when stopped);
//! * `session.source.kind`: 0 None, 1 Album, 2 Songs, 3 Playlist, 4 Files;
//! * `session.source.album`: the album key (kind 1);
//! * `session.source.playlist`: the user playlist's index in the display
//!   order, or -2 for the play history (kind 3).
//!
//! The app resumes *paused*: the track is shown at the saved position and
//! loaded into the engine only when the user presses Play.

use wp_core::paths;
use wp_core::playlist_io::{self, PlaylistEntry, PlaylistError};
use wp_core::settings::Settings;
use wp_core::track::TrackInfo;

use super::types::{ListRef, QueueSource};

/// The queue file's name in the data directory.
pub const QUEUE_FILE_NAME: &str = "queue.m3u8";

/// `session.source.playlist` value for the history (C++ `kHistoryPlaylist`).
pub const HISTORY_INDEX: i32 = -2;

/// The C++ `QueueSource::Kind` numbers.
const KIND_NONE: i32 = 0;
const KIND_ALBUM: i32 = 1;
const KIND_SONGS: i32 = 2;
const KIND_PLAYLIST: i32 = 3;
const KIND_FILES: i32 = 4;

/// What [`save`] writes.
#[derive(Debug, Clone, Copy)]
pub struct SessionState<'a> {
    /// The queue rows.
    pub tracks: &'a [TrackInfo],
    /// The current row.
    pub index: Option<usize>,
    /// Seconds into it (`None` = stopped, saved as 0).
    pub position: Option<f64>,
    /// Where the queue came from.
    pub source: &'a QueueSource,
    /// Display index of a user playlist source (`None` if the source is
    /// not a user playlist or it no longer exists).
    pub playlist_index: Option<usize>,
}

/// Writes the session (see the module docs).
pub fn save(
    data_dir: &str,
    s: &SessionState<'_>,
    settings: &mut Settings,
) -> Result<(), PlaylistError> {
    let qfile = paths::join(data_dir, QUEUE_FILE_NAME);
    if s.tracks.is_empty() {
        let _ = std::fs::remove_file(&qfile);
        settings.remove_prefix("session.");
        return Ok(());
    }
    playlist_io::save_m3u8(&qfile, s.tracks, false)?;
    let index = s
        .index
        .filter(|&i| i < s.tracks.len())
        .map_or(-1, |i| i32::try_from(i).unwrap_or(-1));
    settings.set_int("session.index", index);
    let pos = s
        .position
        .filter(|p| p.is_finite() && *p > 0.0)
        .unwrap_or(0.0);
    settings.set_double("session.position", (pos * 10.0).round() / 10.0);
    let (kind, album, playlist) = match s.source {
        QueueSource::None => (KIND_NONE, "", -1),
        QueueSource::Album(key) => (KIND_ALBUM, key.as_str(), -1),
        QueueSource::Songs => (KIND_SONGS, "", -1),
        QueueSource::List(ListRef::History) => (KIND_PLAYLIST, "", HISTORY_INDEX),
        QueueSource::List(ListRef::User(_)) => match s.playlist_index {
            Some(i) => (KIND_PLAYLIST, "", i32::try_from(i).unwrap_or(-1)),
            None => (KIND_FILES, "", -1),
        },
        QueueSource::Files => (KIND_FILES, "", -1),
    };
    settings.set_int("session.source.kind", kind);
    settings.set("session.source.album", album);
    settings.set_int("session.source.playlist", playlist);
    Ok(())
}

/// Where a restored queue came from, before playlist indices are mapped to
/// handles.
#[derive(Debug, Clone, PartialEq)]
pub enum SavedSource {
    /// A plain source.
    Source(QueueSource),
    /// The user playlist at this display index.
    PlaylistIndex(usize),
}

/// What [`load`] read.
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    /// The queue entries.
    pub entries: Vec<PlaylistEntry>,
    /// The current row (validated against `entries`).
    pub index: Option<usize>,
    /// Seconds into it (≥ 0).
    pub position: f64,
    /// Where it came from.
    pub source: SavedSource,
}

/// Reads the session; `None` if there is no (non-empty) queue file.
/// `playlist_count` validates a playlist index (an invalid one becomes
/// [`QueueSource::Files`], as in the C++ app).
pub fn load(data_dir: &str, settings: &Settings, playlist_count: usize) -> Option<Saved> {
    let qfile = paths::join(data_dir, QUEUE_FILE_NAME);
    if !paths::is_file(&qfile) {
        return None;
    }
    let entries = playlist_io::load_playlist_file(&qfile).ok()?;
    if entries.is_empty() {
        return None;
    }
    let index = usize::try_from(settings.get_int("session.index", -1))
        .ok()
        .filter(|&i| i < entries.len());
    let position = settings.get_double("session.position", 0.0);
    let position = if position.is_finite() {
        position.max(0.0)
    } else {
        0.0
    };
    let source = match settings.get_int("session.source.kind", KIND_NONE) {
        KIND_ALBUM => {
            let key = settings.get_or("session.source.album", "");
            SavedSource::Source(QueueSource::Album(
                wp_core::library::Library::stored_album_key(key),
            ))
        }
        KIND_SONGS => SavedSource::Source(QueueSource::Songs),
        KIND_PLAYLIST => match settings.get_int("session.source.playlist", -1) {
            HISTORY_INDEX => SavedSource::Source(QueueSource::List(ListRef::History)),
            i => match usize::try_from(i) {
                Ok(i) if i < playlist_count => SavedSource::PlaylistIndex(i),
                _ => SavedSource::Source(QueueSource::Files),
            },
        },
        KIND_FILES => SavedSource::Source(QueueSource::Files),
        _ => SavedSource::Source(QueueSource::None),
    };
    Some(Saved {
        entries,
        index,
        position,
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testutil::TempDir;
    use crate::app::types::PlaylistId;

    fn t(dir: &str, name: &str) -> TrackInfo {
        TrackInfo {
            path: paths::join(dir, name),
            title: name.into(),
            ..TrackInfo::default()
        }
    }

    #[test]
    fn round_trip() {
        let tmp = TempDir::new("session_rt");
        let mut s = Settings::new();
        let tracks = vec![t(&tmp.0, "a.mp3"), t(&tmp.0, "b.flac")];
        let src = QueueSource::List(ListRef::User(PlaylistId(7)));
        save(
            &tmp.0,
            &SessionState {
                tracks: &tracks,
                index: Some(1),
                position: Some(12.345),
                source: &src,
                playlist_index: Some(2),
            },
            &mut s,
        )
        .unwrap();
        assert_eq!(s.get("session.position"), Some("12.3"));
        assert_eq!(s.get_int("session.source.kind", 0), 3);
        let got = load(&tmp.0, &s, 3).unwrap();
        assert_eq!(got.entries.len(), 2);
        assert_eq!(got.entries[1].path, tracks[1].path);
        assert_eq!(got.index, Some(1));
        assert_eq!(got.position, 12.3);
        assert_eq!(got.source, SavedSource::PlaylistIndex(2));
        // The playlist is gone: Files, as the C++ app did.
        assert_eq!(
            load(&tmp.0, &s, 2).unwrap().source,
            SavedSource::Source(QueueSource::Files)
        );

        // History and album sources.
        for (src, want) in [
            (
                QueueSource::List(ListRef::History),
                QueueSource::List(ListRef::History),
            ),
            (
                QueueSource::Album("k\u{1}x".into()),
                QueueSource::Album("k\u{1}x".into()),
            ),
            (QueueSource::Songs, QueueSource::Songs),
        ] {
            save(
                &tmp.0,
                &SessionState {
                    tracks: &tracks,
                    index: None,
                    position: None,
                    source: &src,
                    playlist_index: None,
                },
                &mut s,
            )
            .unwrap();
            let got = load(&tmp.0, &s, 0).unwrap();
            assert_eq!(got.source, SavedSource::Source(want));
            assert_eq!((got.index, got.position), (None, 0.0));
        }

        // Empty queue: file and keys removed.
        save(
            &tmp.0,
            &SessionState {
                tracks: &[],
                index: None,
                position: None,
                source: &QueueSource::None,
                playlist_index: None,
            },
            &mut s,
        )
        .unwrap();
        assert!(!paths::exists(&paths::join(&tmp.0, QUEUE_FILE_NAME)));
        assert_eq!(s.keys_with_prefix("session.").count(), 0);
        assert!(load(&tmp.0, &s, 0).is_none());
    }

    /// Keys and `queue.m3u8` as the C++ app wrote them.
    #[test]
    fn reads_cpp_session() {
        let tmp = TempDir::new("session_cpp");
        let a = paths::join(&tmp.0, "Lib/春の歌.flac");
        let b = paths::join(&tmp.0, "Lib/image.flac");
        let nl = if cfg!(windows) { "\r\n" } else { "\n" };
        let q = format!(
            "#EXTM3U{nl}#EXTINF:245,林 雨 - 春の歌{nl}#EXTALB:季节{nl}{a}{nl}\
             #EXTINF:210,Disc Artist - Part 2{nl}#EXTALB:Live 1999{nl}#WP-CUE:190.493333,400.013333,2{nl}{b}{nl}"
        );
        paths::write_file_atomic(&paths::join(&tmp.0, QUEUE_FILE_NAME), q.as_bytes()).unwrap();
        let ini = "session.index=1\nsession.position=33.4\nsession.source.album=\n\
                   session.source.kind=1\nsession.source.playlist=-1\n";
        let file = paths::join(&tmp.0, "settings.ini");
        paths::write_file_atomic(&file, ini.as_bytes()).unwrap();
        let (s, r) = Settings::open(&file);
        r.unwrap();
        let got = load(&tmp.0, &s, 0).unwrap();
        assert_eq!(got.entries.len(), 2);
        assert_eq!(got.entries[0].title, "春の歌");
        assert!(got.entries[1].cue);
        assert_eq!(got.index, Some(1));
        assert_eq!(got.position, 33.4);
        assert_eq!(
            got.source,
            SavedSource::Source(QueueSource::Album(String::new()))
        );
    }
}
