//! What WinPlayer shows in the Mac's menu bar: the decisions, portable and
//! tested on Linux. `macos::status` puts it on the screen.
//!
//! ```text
//! ♪ Title – Artist  ⏮  ⏯  ⏭
//! ```
//!
//! The menu bar is laid out from the right, so when another title has
//! another width the buttons, which come last, stay under the pointer.

use wp_audio::engine::PlayState;

use super::desktop::{NowPlaying, TrackMeta};

/// The user's choices (Settings → Options).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Look {
    /// Previous, Play / Pause, Next.
    pub buttons: bool,
    /// The song's title.
    pub title: bool,
}

/// What is there to see.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct State {
    /// The buttons are there.
    pub buttons: bool,
    /// The buttons that would do something: Previous, Play / Pause, Next.
    pub enabled: [bool; 3],
    /// Play is Pause.
    pub playing: bool,
    /// The text beside the note, in full.
    pub title: Option<String>,
    /// "Title – Artist" for the tooltips; `None` when nothing is loaded.
    pub tip: Option<String>,
}

/// What to show.
pub fn state(look: Look, now: &NowPlaying) -> State {
    let tip = now.track.as_ref().map(TrackMeta::tooltip);
    State {
        buttons: look.buttons,
        enabled: [now.can_prev, now.can_play, now.can_next],
        playing: now.track.is_some() && now.state == PlayState::Playing,
        title: tip
            .as_deref()
            .filter(|_| look.title)
            .map(one_line)
            .filter(|t| !t.is_empty()),
        tip,
    }
}

/// `s` without line breaks and other control characters (a tag may hold
/// anything).
fn one_line(s: &str) -> String {
    s.replace(char::is_control, " ").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Look = Look {
        buttons: true,
        title: true,
    };

    fn playing(title: &str, artist: &str) -> NowPlaying {
        NowPlaying {
            track: Some(TrackMeta {
                title: title.into(),
                artist: artist.into(),
                ..TrackMeta::default()
            }),
            state: PlayState::Playing,
            can_next: true,
            can_prev: true,
            can_play: true,
            ..NowPlaying::default()
        }
    }

    #[test]
    fn the_title_is_there_while_a_song_is_loaded() {
        let mut now = playing("Paper Boats", "The Invented");
        let title = |now: &NowPlaying| state(ALL, now).title;
        let full = Some("Paper Boats \u{2013} The Invented".to_owned());
        assert_eq!(title(&now), full);
        now.state = PlayState::Paused;
        assert_eq!(title(&now), full, "paused too");
        assert_eq!(title(&playing("纸船", "")).as_deref(), Some("纸船"));
        assert_eq!(
            title(&playing("Two\nlines", "")).as_deref(),
            Some("Two lines")
        );
        assert_eq!(title(&playing("\n", "")), None);
        assert_eq!(title(&NowPlaying::default()), None);
        // Never cut here: the tooltip has all of it.
        let long = "long ".repeat(100);
        let s = state(ALL, &playing(&long, "x"));
        assert_eq!(s.tip, Some(format!("{long} \u{2013} x")));
        assert_eq!(s.title, s.tip);
    }

    #[test]
    fn the_buttons_follow_the_player() {
        let mut now = playing("Paper Boats", "");
        let s = state(ALL, &now);
        assert!(s.buttons && s.playing);
        assert_eq!(s.enabled, [true; 3]);
        now.state = PlayState::Paused;
        now.can_next = false;
        let s = state(ALL, &now);
        assert!(!s.playing);
        assert_eq!(s.enabled, [true, true, false]);
        // Nothing loaded: Play starts the library, if there is one.
        for can_play in [true, false] {
            let now = NowPlaying {
                can_play,
                ..NowPlaying::default()
            };
            let s = state(ALL, &now);
            assert!(s.buttons && !s.playing);
            assert_eq!(s.enabled, [false, can_play, false]);
        }
    }

    #[test]
    fn each_part_can_be_off_and_the_position_changes_nothing() {
        let mut now = playing("Paper Boats", "");
        let s = state(Look::default(), &now);
        assert!(!s.buttons && s.title.is_none());
        assert_eq!(s.tip.as_deref(), Some("Paper Boats"), "the tooltip stays");
        let only = |buttons, title| state(Look { buttons, title }, &now);
        assert!(only(true, false).buttons && only(true, false).title.is_none());
        assert!(!only(false, true).buttons && only(false, true).title.is_some());
        // So nothing is drawn again while a song just plays.
        let before = state(ALL, &now);
        now.position = 42.0;
        now.volume = 0.3;
        assert_eq!(state(ALL, &now), before);
    }
}
