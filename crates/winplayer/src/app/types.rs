//! Plain data types of the controller API.

use super::Background;
use wp_audio::engine::PlayState;
use wp_core::playlist::PlayMode;
use wp_core::settings::Settings;

/// A session handle for a user playlist. Stable while the app runs (indices
/// shift when lists are deleted or reordered, handles do not); not saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PlaylistId(pub u32);

/// A list the UI shows rows of: a user playlist or the play history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ListRef {
    /// The play history (read-only apart from "Clear history").
    History,
    /// A user playlist.
    User(PlaylistId),
}

/// Where the queue came from ("Playing from …", highlighting).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum QueueSource {
    /// Nothing (empty queue).
    #[default]
    None,
    /// A library album ([`wp_core::library::Album::key`]).
    Album(String),
    /// The Songs tab (the whole library or a search result).
    Songs,
    /// A user playlist or the history.
    List(ListRef),
    /// Files from Explorer, the command line, a second instance or Open.
    Files,
}

/// The repeat toggle (off → all → one).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Repeat {
    /// Stop after the last track.
    Off,
    /// Wrap around.
    #[default]
    All,
    /// Repeat the current track.
    One,
}

impl Repeat {
    /// Off → All → One → Off (the Repeat button).
    pub fn next(self) -> Repeat {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }

    /// Settings text: `off`, `all`, `one`.
    pub fn as_setting(self) -> &'static str {
        match self {
            Repeat::Off => "off",
            Repeat::All => "all",
            Repeat::One => "one",
        }
    }

    /// Parses [`as_setting`](Self::as_setting) text.
    pub fn from_setting(s: &str) -> Option<Repeat> {
        match s.trim() {
            "off" => Some(Repeat::Off),
            "all" => Some(Repeat::All),
            "one" => Some(Repeat::One),
            _ => None,
        }
    }
}

/// The two play-mode toggles of the design: Shuffle on/off and Repeat
/// off/all/one, mapped onto [`PlayMode`].
///
/// * automatic advance (a track ended): Repeat one repeats the track;
///   otherwise Shuffle plays the shuffle cycle (it never stops, like the C++
///   app's Shuffle mode); otherwise Repeat all wraps and Repeat off stops at
///   the end.
/// * the user's Next / Previous: Shuffle walks the shuffle cycle; otherwise
///   Repeat off stops at the ends and Repeat all / one wrap.
///
/// Persisted compatibly with the C++ app: `playback.mode` keeps the C++
/// number (0 Sequential, 1 RepeatAll, 2 RepeatOne, 3 Shuffle) of
/// [`auto_mode`](Self::auto_mode), and `playback.shuffle` /
/// `playback.repeat` keep the exact toggles. When those disagree with
/// `playback.mode` (the C++ app changed it), `playback.mode` wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlayModes {
    /// Shuffle on.
    pub shuffle: bool,
    /// The repeat toggle.
    pub repeat: Repeat,
}

impl Default for PlayModes {
    /// Shuffle off, Repeat all (the C++ default `RepeatAll`).
    fn default() -> Self {
        PlayModes {
            shuffle: false,
            repeat: Repeat::All,
        }
    }
}

impl PlayModes {
    /// Settings key of the C++ play mode number.
    pub const KEY_MODE: &'static str = "playback.mode";
    /// Settings key of the shuffle toggle.
    pub const KEY_SHUFFLE: &'static str = "playback.shuffle";
    /// Settings key of the repeat toggle.
    pub const KEY_REPEAT: &'static str = "playback.repeat";

    /// The mode for automatic advance (also what `playback.mode` stores).
    pub fn auto_mode(self) -> PlayMode {
        match (self.repeat, self.shuffle) {
            (Repeat::One, _) => PlayMode::RepeatOne,
            (_, true) => PlayMode::Shuffle,
            (Repeat::All, false) => PlayMode::RepeatAll,
            (Repeat::Off, false) => PlayMode::Sequential,
        }
    }

    /// The mode for the user's Next / Previous.
    pub fn user_mode(self) -> PlayMode {
        match (self.shuffle, self.repeat) {
            (true, _) => PlayMode::Shuffle,
            (false, Repeat::Off) => PlayMode::Sequential,
            (false, _) => PlayMode::RepeatAll,
        }
    }

    /// The toggles that show a C++ play mode.
    pub fn from_play_mode(m: PlayMode) -> PlayModes {
        match m {
            PlayMode::Sequential => PlayModes {
                shuffle: false,
                repeat: Repeat::Off,
            },
            PlayMode::RepeatAll => PlayModes {
                shuffle: false,
                repeat: Repeat::All,
            },
            PlayMode::RepeatOne => PlayModes {
                shuffle: false,
                repeat: Repeat::One,
            },
            PlayMode::Shuffle => PlayModes {
                shuffle: true,
                repeat: Repeat::All,
            },
        }
    }

    /// Reads the toggles (see the type docs).
    pub fn load(s: &Settings) -> PlayModes {
        let mode = PlayMode::from_index(s.get_int(Self::KEY_MODE, PlayMode::RepeatAll.index()))
            .unwrap_or(PlayMode::RepeatAll);
        let exact = s
            .get(Self::KEY_REPEAT)
            .and_then(Repeat::from_setting)
            .filter(|_| s.has(Self::KEY_SHUFFLE))
            .map(|repeat| PlayModes {
                shuffle: s.get_bool(Self::KEY_SHUFFLE, false),
                repeat,
            });
        match exact {
            Some(m) if m.auto_mode() == mode => m,
            _ => PlayModes::from_play_mode(mode),
        }
    }

    /// Writes the toggles (see the type docs).
    pub fn save(self, s: &mut Settings) {
        s.set_int(Self::KEY_MODE, self.auto_mode().index());
        s.set_bool(Self::KEY_SHUFFLE, self.shuffle);
        s.set(Self::KEY_REPEAT, self.repeat.as_setting());
    }
}

/// The tabs that have their own search text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tab {
    /// The playlist tab (the selected user playlist).
    Playlist,
    /// The album list.
    Albums,
    /// An artist's page (no tab of the strip).
    Artist,
    /// Every track.
    Songs,
    /// Play history.
    History,
}

impl Tab {
    /// Every tab.
    pub const ALL: [Tab; 5] = [
        Tab::Playlist,
        Tab::Albums,
        Tab::Artist,
        Tab::Songs,
        Tab::History,
    ];

    pub(crate) fn index(self) -> usize {
        self as usize
    }
}

/// Library scan state for the status line ("Scanning 1,204 / 3,000").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScanStatus {
    /// A scan is running.
    pub scanning: bool,
    /// Files found so far (known once the folders are listed).
    pub files_found: usize,
    /// Files read so far.
    pub files_done: usize,
}

/// The Up next list: what plays after the current track, in order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpNext {
    /// Queue rows ([`App::queue`](crate::app::App::queue)), first = next.
    pub rows: Vec<usize>,
    /// How many more tracks follow after `rows` (Shuffle: the rest of the
    /// queue, in an order decided as it plays).
    pub more: usize,
    /// Shuffle is on: only the explicit "Play next" items and the very next
    /// track are known in advance.
    pub shuffled: bool,
}

/// What the main window's close button should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    /// Keep playing without the window, which goes this way (the user chose
    /// that).
    Keep(Background),
    /// The user never chose: ask first
    /// ([`App::close_answered`](crate::app::App::close_answered)). Closed
    /// by a program (`taskkill`), with nobody there to answer, it exits.
    Ask,
    /// Exit: call [`App::quit`](crate::app::App::quit).
    Quit,
}

/// UI language (setting `ui.language`: `en`, `zh`, empty = automatic).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Language {
    /// Follow the Windows display language (Chinese → 中文, else English).
    #[default]
    Auto,
    /// English.
    English,
    /// 中文.
    Chinese,
}

impl Language {
    /// The setting value.
    pub fn as_setting(self) -> &'static str {
        match self {
            Language::Auto => "",
            Language::English => "en",
            Language::Chinese => "zh",
        }
    }

    /// Parses a setting value (unknown = Auto).
    pub fn from_setting(s: &str) -> Language {
        match s.trim() {
            "en" => Language::English,
            "zh" => Language::Chinese,
            _ => Language::Auto,
        }
    }
}

/// Something that changed. Queued by the [`App`](crate::app::App) and
/// handed out by [`App::take_events`](crate::app::App::take_events) after a
/// [`Wake::Events`](crate::app::Wake::Events) (on Windows the sink window
/// does this on `WM_APP_EVENTS` and calls the subscribers), so never inside
/// the call that caused it. Consecutive duplicates are merged. Read the new
/// state from the `App`.
#[derive(Debug, Clone, PartialEq)]
pub enum AppEvent {
    /// The now-playing track changed, or its tags were read. Lyrics follow
    /// with [`LyricsChanged`](Self::LyricsChanged) once loaded (meanwhile
    /// [`App::lyrics_loading`](crate::app::App::lyrics_loading) is true);
    /// the UI asks the cover cache for its cover.
    TrackChanged,
    /// Playing / paused / stopped (also sent after a seek while paused).
    PlayState(PlayState),
    /// Position tick: sent periodically only while playing **and** the UI
    /// is visible ([`App::set_ui_visible`](crate::app::App::set_ui_visible)),
    /// plus once after every seek, track change and state change.
    Position {
        /// Seconds into the track.
        position: f64,
        /// Track length in seconds (0 = unknown).
        duration: f64,
    },
    /// The current lyric line changed (index into
    /// [`App::lyrics`](crate::app::App::lyrics) lines; `None` before the
    /// first line or without synced lyrics). Checked on position ticks.
    LyricLine(Option<usize>),
    /// The library snapshot changed (scan results applied).
    LibraryChanged,
    /// Scan progress changed.
    ScanProgress(ScanStatus),
    /// User playlists were added, removed, renamed or reordered.
    PlaylistsChanged,
    /// Rows of a list changed (added / removed / moved / tags read / state).
    PlaylistContent(ListRef),
    /// The queue was replaced or edited, or its source changed (Up next,
    /// the NEXT label and "Playing from …" need refreshing).
    QueueChanged,
    /// Lyrics for the now-playing track were loaded or cleared.
    LyricsChanged,
    /// Some cover finished decoding (views that wait for a cover repaint).
    CoverReady,
    /// The theme setting changed (apply it with
    /// `wp_ui::window::set_theme_mode`).
    ThemeChanged(wp_ui::theme::Mode),
    /// Volume or mute changed.
    VolumeChanged,
    /// Shuffle / Repeat changed.
    ModesChanged(PlayModes),
    /// A tab's search text changed.
    SearchChanged(Tab),
    /// Navigation state changed ([`App::nav`](crate::app::App::nav): tab,
    /// album page, shown playlist, Lyrics view, mini mode).
    NavChanged,
    /// Music folders, close-to-tray, resume, language, "Notify on track
    /// change" or "Check for updates" changed.
    SettingsChanged,
    /// The update notice appeared, changed or went away
    /// ([`App::update_notice`](crate::app::App::update_notice)).
    UpdateChanged,
    /// A track could not be played (it is marked unplayable and skipped).
    TrackFailed {
        /// The track's path.
        path: String,
        /// Why.
        message: String,
    },
    /// The audio device failed; playback is paused (Play retries).
    DeviceError(String),
    /// Bring the main window to the front (tray click, a second instance,
    /// "Show WinPlayer").
    ShowWindow,
    /// The app saved its state and is exiting: destroy the windows and end
    /// the message loop.
    Quit,
}

/// Commands from menus, hotkeys, the tray, SMTC and media keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Command {
    /// Play / pause.
    PlayPause,
    /// Play (if not playing).
    Play,
    /// Pause (if playing).
    Pause,
    /// Stop.
    Stop,
    /// Next track.
    Next,
    /// Previous track (restarts the track if more than 3 s in).
    Prev,
    /// Seek +5 s.
    SeekForward,
    /// Seek -5 s.
    SeekBack,
    /// Volume +5 %.
    VolumeUp,
    /// Volume -5 %.
    VolumeDown,
    /// Toggle mute.
    Mute,
    /// Toggle shuffle.
    ToggleShuffle,
    /// Cycle repeat off → all → one.
    CycleRepeat,
    /// Bring the window to the front.
    ShowWindow,
    /// Save and exit.
    Exit,
}

impl Command {
    const ALL: [Command; 15] = [
        Command::PlayPause,
        Command::Play,
        Command::Pause,
        Command::Stop,
        Command::Next,
        Command::Prev,
        Command::SeekForward,
        Command::SeekBack,
        Command::VolumeUp,
        Command::VolumeDown,
        Command::Mute,
        Command::ToggleShuffle,
        Command::CycleRepeat,
        Command::ShowWindow,
        Command::Exit,
    ];

    /// A number for `WPARAM` (stable within one build).
    pub fn code(self) -> usize {
        Command::ALL.iter().position(|&c| c == self).unwrap_or(0)
    }

    /// The command with this [`code`](Self::code).
    pub fn from_code(code: usize) -> Option<Command> {
        Command::ALL.get(code).copied()
    }
}

/// Navigation state of the main window: which list is on screen. Kept by
/// the controller so search text, "Back to <tab>" and the shown playlist
/// survive view changes ([`AppEvent::NavChanged`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nav {
    /// The selected tab.
    pub tab: Tab,
    /// Albums tab: the opened album page ([`wp_core::library::Album::key`]).
    pub album: Option<String>,
    /// Artist's page: the opened artist ([`wp_core::artists::Artist::key`]).
    pub artist: Option<String>,
    /// The playlist shown on the Playlist tab.
    pub playlist: Option<PlaylistId>,
    /// The Lyrics view is open (it covers the tabs; "Back to `tab`").
    pub lyrics: bool,
    /// Mini mode.
    pub mini: bool,
}

impl Default for Nav {
    fn default() -> Self {
        Nav {
            tab: Tab::Albums,
            album: None,
            artist: None,
            playlist: None,
            lyrics: false,
            mini: false,
        }
    }
}

/// The file dialogs, each remembering its last folder in
/// `shell.last_dir.<kind>` (the C++ keys).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DialogKind {
    /// Open music files (`audio`).
    Audio,
    /// Pick a music folder (`folder`; remembers the folder's parent).
    Folder,
    /// Import / export a playlist (`playlist`).
    Playlist,
}

impl DialogKind {
    /// The settings key.
    pub fn key(self) -> &'static str {
        match self {
            DialogKind::Audio => "shell.last_dir.audio",
            DialogKind::Folder => "shell.last_dir.folder",
            DialogKind::Playlist => "shell.last_dir.playlist",
        }
    }
}
