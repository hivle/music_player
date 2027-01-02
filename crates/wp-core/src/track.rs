//! The track record shared by the library, playlists, the queue and the UI.

/// What we know about a track's file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrackState {
    /// Tags not read yet (the title may come from a playlist hint or the file name).
    #[default]
    Unloaded,
    /// Tags read.
    Loaded,
    /// The file does not exist.
    Missing,
    /// The file exists but could not be decoded.
    Unplayable,
}

/// One playable item: a whole audio file, or a CUE-sheet sub-track of one.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TrackInfo {
    /// Unique for the app session; assigned when the track enters a `Playlist`. 0 = none.
    pub id: u64,
    /// UTF-8 absolute path of the audio file.
    pub path: String,
    /// Empty: display falls back to the file name.
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Empty: same as `artist`.
    pub album_artist: String,
    pub year: i32,
    pub disc_no: i32,
    pub track_no: i32,
    /// Seconds; 0 = unknown.
    pub duration: f64,

    /// CUE sheet sub-track: plays `[start, end)` seconds of `path` (`end == 0` = to the end of the file).
    pub cue: bool,
    pub start: f64,
    pub end: f64,

    /// kbps
    pub bitrate: i32,
    /// Hz
    pub sample_rate: i32,
    pub channels: i32,
    /// Bits per sample of a lossless file; 0 = unknown, or a compressed one.
    pub bits: i32,
    pub state: TrackState,
}

/// Tag and audio-property fields read from a file by `tags::read`. Applied to a
/// [`TrackInfo`] by `Playlist::apply_tags` and by the library scan.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TagFields {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Album artist tag (TPE2 / ALBUMARTIST / aART); empty if absent.
    pub album_artist: String,
    pub year: i32,
    pub disc_no: i32,
    pub track_no: i32,
    /// Seconds; 0 = unknown.
    pub duration: f64,
    /// kbps
    pub bitrate: i32,
    /// Hz
    pub sample_rate: i32,
    pub channels: i32,
    /// Bits per sample of a lossless file; 0 = unknown, or a compressed one.
    pub bits: i32,
}

impl TrackInfo {
    /// False for files known to be missing or undecodable.
    pub fn playable(&self) -> bool {
        !matches!(self.state, TrackState::Missing | TrackState::Unplayable)
    }

    /// "Artist - Title", or "Title", or the file name without its extension.
    pub fn display_name(&self) -> String {
        if has_text(&self.title) {
            if has_text(&self.artist) {
                format!("{} - {}", self.artist, self.title)
            } else {
                self.title.clone()
            }
        } else {
            file_stem(&self.path).to_owned()
        }
    }
}

/// True if `s` has something other than ASCII whitespace (tags padded with
/// spaces must not produce "Artist - ").
fn has_text(s: &str) -> bool {
    s.bytes()
        .any(|c| !matches!(c, b' ' | b'\t' | b'\r' | b'\n'))
}

/// File name without directory and extension. Lexical, accepts both separators
/// (playlist paths may come from either platform), keeps dot-files whole.
fn file_stem(path: &str) -> &str {
    let name = match path.rfind(['/', '\\']) {
        Some(sep) => &path[sep + 1..],
        None => path,
    };
    match name.rfind('.') {
        Some(dot) if dot > 0 => &name[..dot],
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(path: &str, title: &str, artist: &str) -> TrackInfo {
        TrackInfo {
            path: path.into(),
            title: title.into(),
            artist: artist.into(),
            ..Default::default()
        }
    }

    #[test]
    fn display_name_prefers_artist_and_title() {
        assert_eq!(
            track("/m/a.mp3", "晴天", "周一然").display_name(),
            "周一然 - 晴天"
        );
        assert_eq!(track("/m/a.mp3", "Solo", "").display_name(), "Solo");
        assert_eq!(track("/m/a.mp3", "Solo", "  \t").display_name(), "Solo");
    }

    #[test]
    fn display_name_falls_back_to_file_stem() {
        assert_eq!(track("/music/夜 曲.flac", "", "X").display_name(), "夜 曲");
        assert_eq!(track("C:\\Music\\a.b.mp3", " ", "").display_name(), "a.b");
        assert_eq!(track("/m/.hidden", "", "").display_name(), ".hidden");
        assert_eq!(track("noext", "", "").display_name(), "noext");
        assert_eq!(track("", "", "").display_name(), "");
    }

    #[test]
    fn playable_reflects_state() {
        let mut t = TrackInfo::default();
        assert!(t.playable());
        t.state = TrackState::Loaded;
        assert!(t.playable());
        t.state = TrackState::Missing;
        assert!(!t.playable());
        t.state = TrackState::Unplayable;
        assert!(!t.playable());
    }
}
