//! The narrow view model the screens are drawn from, and the commands they
//! send back.
//!
//! The screens never reach into the player, the library or the settings:
//! they read the plain data below from a [`ViewModel`] and send
//! [`Command`]s. The app implements the trait on its controller; the demo
//! uses [`super::fake::FakeModel`].
//!
//! Rules for an implementation:
//! * Reads are cheap: `player()` is called on every animation tick while
//!   playing; `list()` should hand out the same `Rc` until the rows change.
//! * The screens hold an `Rc` of each list / lyrics / cover they draw, so the
//!   model may rebuild its own copy at any time.
//! * [`ViewModel::command`] is always called from the UI thread's message
//!   loop, never from inside a window procedure of the screens, so it may
//!   open modal dialogs. After it returns the screens re-read the model.
//! * When state changes for any other reason (engine events, scan results,
//!   a decoded cover), call [`super::Screens::refresh`].

pub use crate::app::{PlaylistSort, PlaylistView, Sleep};
pub use crate::update::{Failure as UpdateFailure, Step as UpdateStep};
use std::rc::Rc;
pub use wp_core::library::AlbumSort;

pub use wp_core::lrc::Lyrics;

use crate::uninstall;

/// Play / pause state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PlayState {
    /// Nothing loaded (or stopped).
    #[default]
    Stopped,
    /// Playing.
    Playing,
    /// Paused.
    Paused,
}

/// The Repeat toggle (off → all → one → off).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Repeat {
    /// Play to the end of the queue.
    #[default]
    Off,
    /// Repeat the queue.
    All,
    /// Repeat the current song.
    One,
}

impl Repeat {
    /// The state after one click.
    pub fn next(self) -> Repeat {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }
}

/// The five tabs under the play bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tab {
    /// The playlist shown in the picker.
    #[default]
    Playlist,
    /// Library albums (and an opened album).
    Albums,
    /// Artists of the library (and an opened one).
    Artists,
    /// Every song, A–Z.
    Songs,
    /// Play history, newest first, grouped by day.
    History,
}

impl Tab {
    /// All tabs in strip order.
    pub const ALL: [Tab; 5] = [
        Tab::Playlist,
        Tab::Albums,
        Tab::Artists,
        Tab::Songs,
        Tab::History,
    ];

    /// Position in the strip.
    pub fn index(self) -> usize {
        match self {
            Tab::Playlist => 0,
            Tab::Albums => 1,
            Tab::Artists => 2,
            Tab::Songs => 3,
            Tab::History => 4,
        }
    }
}

pub use crate::app::{Background, GlobalKeys};

/// UI language setting (`ui.language`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Language {
    /// Follow the Windows display language.
    #[default]
    Auto,
    /// English.
    English,
    /// Simplified Chinese.
    Chinese,
}

/// Identifies a cover image; chosen by the model (0 = no cover).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub struct CoverId(pub u64);

impl CoverId {
    /// No cover: the placeholder is drawn.
    pub const NONE: CoverId = CoverId(0);
}

/// A decoded cover: premultiplied BGRA, tightly packed rows (`w`, `h`,
/// `bgra`). The cover cache's own bitmap, so handing one to the screens
/// shares the pixels instead of copying them.
pub use crate::covers::Bitmap as CoverImage;

/// What the window chrome shows; compared by value to find changes.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ViewState {
    /// The selected tab.
    pub tab: Tab,
    /// The Lyrics view is open (it replaces the tabs and the list).
    pub lyrics: bool,
    /// Albums tab: the title of the opened album page (`None` = album list).
    pub album: Option<String>,
    /// Artists tab: the name of the opened artist (`None` = artist list).
    pub artist: Option<String>,
    /// The playlist shown on the Playlist tab ([`PlaylistEntry::id`]).
    pub playlist: u64,
    /// The side list is there ([`ViewModel::side`]): the playlists, albums
    /// or artists beside the songs of the one that is shown.
    pub side: bool,
    /// Search text of the list on screen ("" = none).
    pub search: String,
    /// Mini mode is on.
    pub mini: bool,
    /// Goes up with each [`Command::Locate`]: scroll to the playing row.
    pub located: u32,
    /// No music in the library and nothing playing: the empty state.
    pub empty_library: bool,
}

impl ViewState {
    /// The title of the opened page of an album or artist.
    pub fn page(&self) -> Option<&String> {
        self.album.as_ref().or(self.artist.as_ref())
    }
}

/// Transport, volume and modes; read on every tick while playing.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Player {
    /// Play state.
    pub state: PlayState,
    /// Position in seconds.
    pub position: f64,
    /// Length of the current song in seconds (0 = unknown / none).
    pub duration: f64,
    /// 0..=1.
    pub volume: f32,
    /// Muted (the volume level is kept).
    pub muted: bool,
    /// Shuffle toggle.
    pub shuffle: bool,
    /// Repeat toggle.
    pub repeat: Repeat,
    /// Something can be played (queue or library not empty): enables the
    /// transport buttons.
    pub can_play: bool,
    /// Playing was tried and there is no working sound device.
    pub no_sound: bool,
}

/// The song loaded in the engine.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct NowPlaying {
    /// Title (the file name when untagged).
    pub title: String,
    /// Artist.
    pub artist: String,
    /// Album.
    pub album: String,
    /// It is of an album of the library ([`Command::PlayingAlbum`]).
    pub album_page: bool,
    /// Where the artists of the library are in `artist` (byte ranges).
    pub credits: Vec<std::ops::Range<usize>>,
    /// Year (0 = unknown).
    pub year: i32,
    /// Its cover.
    pub cover: CoverId,
    /// The lyrics file the app looks for next to the song
    /// (`<file stem>.lrc`), shown when there are no lyrics.
    pub lrc_name: String,
    /// Name of the list the queue came from ("Chill 放松").
    pub from: String,
    /// 1-based position of the song in the queue.
    pub index: usize,
    /// Number of songs in the queue.
    pub count: usize,
}

/// One row of the list under the toolbar.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    /// Album group header (Playlist tab, album page): 22px cover, bold title,
    /// "artist · year". Double click plays the album from here.
    Group {
        /// Album title.
        title: String,
        /// Album artist.
        artist: String,
        /// Year (0 = unknown).
        year: i32,
        /// Cover.
        cover: CoverId,
    },
    /// History day header ("Today · 4 songs").
    Day {
        /// "Today", "Yesterday", "Thursday, 17 Dec" (already localised).
        label: String,
        /// Songs played that day (each counted once).
        count: usize,
    },
    /// A song.
    Track {
        /// Number shown in the first column (Playlist / album page): the
        /// position inside its album group, 1-based.
        number: u32,
        /// Title.
        title: String,
        /// Artist (Songs / History column); on an artist's page the album.
        artist: String,
        /// Length in seconds (0 = unknown).
        seconds: u32,
        /// Cover (Songs / History first column).
        cover: CoverId,
        /// History: the clock time it was played ("21:40").
        played_at: String,
        /// History: how often it was played that day (shown when more than
        /// 1; 0 in the other lists).
        plays: u32,
    },
    /// An album of the Albums list, or an artist of the Artists list (the
    /// name, and the number of albums in place of the artist).
    Album {
        /// Title.
        title: String,
        /// Artist.
        artist: String,
        /// Year (0 = unknown).
        year: i32,
        /// Number of songs.
        songs: usize,
        /// Cover.
        cover: CoverId,
    },
    /// A playlist (side list).
    Playlist(SideEntry),
}

/// A line of the side list on the Playlist tab.
#[derive(Clone, Debug, PartialEq)]
pub struct SideEntry {
    /// The playlist; 0: "New playlist…".
    pub id: u64,
    /// Name.
    pub name: String,
    /// Number of songs.
    pub songs: usize,
    /// The queue was started from it.
    pub playing: bool,
}

impl Row {
    /// Headers are not selectable.
    pub fn is_header(&self) -> bool {
        matches!(self, Row::Group { .. } | Row::Day { .. })
    }
}

/// How the list on screen is laid out and what it allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ListKind {
    /// A user playlist: album groups, numbers; reorder, remove.
    #[default]
    Playlist,
    /// Library albums (44px rows).
    Albums,
    /// Library artists (rows as those of the albums).
    Artists,
    /// Playlists (side list only).
    Playlists,
    /// An opened album: one group, numbers.
    Album,
    /// Every song, or those of an artist: cover, title, artist, time.
    Songs,
    /// Play history: day headers, cover, title, artist, clock time.
    History,
}

/// The counts in the bottom strip.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Summary {
    /// Nothing ("").
    #[default]
    None,
    /// "13 songs · 54:08".
    Songs {
        /// Songs.
        songs: usize,
        /// Total length in seconds.
        seconds: u64,
    },
    /// "128 albums · 1,204 songs".
    Albums {
        /// Albums.
        albums: usize,
        /// Songs.
        songs: usize,
    },
    /// "86 artists · 1,204 songs".
    Artists {
        /// Artists.
        artists: usize,
        /// Songs.
        songs: usize,
    },
    /// "1,204 songs · A–Z".
    Library {
        /// Songs.
        songs: usize,
    },
    /// "212 plays · last 30 days".
    History {
        /// Plays (a song played three times that day is three).
        plays: usize,
        /// Days covered.
        days: u32,
    },
}

/// The rows of the list on screen (current tab, playlist, album, search).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ListData {
    /// Changes whenever the rows change; row commands quote it so the model
    /// can ignore a command meant for rows that are gone.
    pub id: u64,
    /// Layout and allowed actions.
    pub kind: ListKind,
    /// A playlist without album headings: its rows look like those of the
    /// Songs tab.
    pub plain: bool,
    /// A playlist in another order than its own: songs cannot be dragged.
    pub sorted: bool,
    /// The rows.
    pub rows: Vec<Row>,
    /// The row of the song playing now (a `Track`, or the `Album` holding it).
    pub playing: Option<usize>,
    /// Side list: the row whose songs are shown.
    pub shown: Option<usize>,
    /// Bottom-strip counts.
    pub summary: Summary,
}

/// A user playlist (picker drop-down).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct PlaylistEntry {
    /// Stable id.
    pub id: u64,
    /// Name.
    pub name: String,
    /// Number of songs.
    pub songs: usize,
    /// How it is shown.
    pub view: PlaylistView,
    /// The queue was started from this playlist.
    pub playing: bool,
}

/// One song of the Up next popup.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct UpNextRow {
    /// Title.
    pub title: String,
    /// Artist.
    pub artist: String,
    /// Length in seconds.
    pub seconds: u32,
    /// Cover.
    pub cover: CoverId,
}

/// The songs after the current one, in play order (follows Shuffle; songs
/// added with Play next come first).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct UpNext {
    /// Where the queue came from ("Chill 放松").
    pub source: String,
    /// The next songs; at least the first 5 (more are fine).
    pub rows: Vec<UpNextRow>,
    /// Number of songs still to come.
    pub total: usize,
}

/// The songs of mini mode's drop-down list: how many and which one plays.
/// The songs themselves are read a page at a time
/// ([`SongSource::song_rows`]), because there may be tens of thousands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Songs {
    /// Changes whenever anything about them may have changed.
    pub stamp: u64,
    /// The play queue in play order; false: it is empty, and these are all
    /// songs of the library in the order of the Songs tab.
    pub queue: bool,
    /// Number of songs.
    pub len: usize,
    /// The song playing now.
    pub current: Option<usize>,
}

/// One song of that list, whatever its place in it becomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SongKey {
    /// A row of the queue (its id).
    Queue(u64),
    /// A song of the library: a hash of its file and place in it, which it
    /// keeps while a scan adds and removes others.
    Library(u64),
}

/// What the list shows of a song.
#[derive(Clone, Debug, PartialEq)]
pub struct SongRow {
    /// Which song.
    pub key: SongKey,
    /// Title.
    pub title: String,
    /// Artist.
    pub artist: String,
    /// Length in seconds (0 = unknown).
    pub seconds: u32,
}

/// Settings shown in the settings menu.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SettingsState {
    /// Music folders.
    pub folders: Vec<String>,
    /// A library scan is running (Rescan is disabled).
    pub scanning: bool,
    /// What the window does when it is closed and the music goes on
    /// (`None`: it cannot, closing exits). A tray may come and go.
    pub background: Option<Background>,
    /// The close button keeps the music playing.
    pub close_to_tray: bool,
    /// The user never said what the close button does, and there is a
    /// choice: closing the window asks.
    pub ask_close: bool,
    /// The main window is pinned: always on top.
    pub on_top: bool,
    /// The mini strip is always on top (by itself or because of the pin).
    pub mini_on_top: bool,
    /// On-top windows stay above borderless full-screen windows.
    pub over_borderless: bool,
    /// A window at the edge of the screen hides there.
    pub edge_hide: bool,
    /// Whether the play buttons and the song's title are beside the icon in
    /// the Mac's menu bar. `None` on the other systems (the entries are
    /// hidden).
    pub menu_bar: Option<(bool, bool)>,
    /// "Show only in the tray" is chosen. See [`Self::no_button`].
    pub tray_only: bool,
    /// There is a tray icon. It may come and go.
    pub tray_icon: bool,
    /// The system asks for less motion: nothing slides.
    pub less_motion: bool,
    /// The jumping bars (spectrum) in the LCD and the mini strip.
    pub bars: bool,
    /// Every song plays equally loud.
    pub same_loudness: bool,
    /// "Artists tab".
    pub artists_tab: bool,
    /// "Side list".
    pub side_list: bool,
    /// Its width, if it was dragged to one.
    pub side_width: Option<u32>,
    /// "Alt+J/K/L in any app".
    pub global_keys: GlobalKeys,
    /// The sleep timer, while it is on.
    pub sleep: Option<Sleep>,
    /// The order of the Albums tab.
    pub album_sort: AlbumSort,
    /// Resume the last song on start.
    pub resume: bool,
    /// UI language.
    pub language: Language,
    /// Theme choice (`theme=` in settings.ini). The screens apply it when
    /// it changes; the skin button and the menu report changes back with
    /// [`Command::ThemeChanged`].
    pub theme: wp_ui::theme::Mode,
    /// Tray notification when a track starts while no window is on screen.
    pub notify: bool,
    /// "Check for updates automatically": `None` when this build has no update check
    /// (the menu item is hidden), else whether it is on.
    pub update_check: Option<bool>,
    /// A newer version to mention (not dismissed): the main window shows
    /// the update banner under its title bar while this is set.
    pub update: Option<UpdateInfo>,
}

impl SettingsState {
    /// The windows have no taskbar button now (macOS: the app has no Dock
    /// icon), and minimising hides them in the tray: as chosen, while the
    /// tray icon is there to bring them back.
    pub fn no_button(&self) -> bool {
        self.tray_only && self.tray_icon
    }
}

/// A newer version of the app.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct UpdateInfo {
    /// The version ("2.1.0").
    pub version: String,
    /// One line about it ("" = none): the tooltip of the banner's text.
    pub notes: String,
    /// There is a download page to open ([`Command::OpenUpdate`]).
    pub has_link: bool,
    /// The program can update itself ([`Command::InstallUpdate`]).
    pub install: bool,
    /// How far that is.
    pub step: UpdateStep,
}

/// Rows of the list on screen (indices into [`ListData::rows`]).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Rows {
    /// [`ListData::id`] of the list they belong to.
    pub list: u64,
    /// Row indices, ascending.
    pub rows: Vec<usize>,
}

/// Where "Add to playlist" goes.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// An existing playlist ([`PlaylistEntry::id`]).
    Playlist(u64),
    /// A new playlist with this name.
    New(String),
}

/// What the screens ask the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    // ---- transport ----
    /// Play / pause (Space, the Play button).
    PlayPause,
    /// Previous song (restart if more than 3 s in).
    Prev,
    /// Next song.
    Next,
    /// Seek to seconds.
    Seek(f64),
    /// Seek by seconds (Left / Right: ±5).
    SeekBy(f64),
    /// Volume 0..=1.
    SetVolume(f32),
    /// Volume change (Up / Down, wheel: ±0.05).
    VolumeBy(f32),
    /// Mute on / off.
    SetMuted(bool),
    /// Shuffle on / off.
    SetShuffle(bool),
    /// Repeat mode.
    SetRepeat(Repeat),

    // ---- navigation ----
    /// Show a tab (closes the Lyrics view and any album page).
    SetTab(Tab),
    /// Open / close the Lyrics view.
    SetLyrics(bool),
    /// Open the album or artist of this row (its page).
    OpenAlbum(Rows),
    /// Open the album of the song playing now.
    PlayingAlbum,
    /// Open the page of the artist with this name.
    OpenArtist(String),
    /// Leave the page of an album or artist (back to the list).
    CloseAlbum,
    /// Search text of the list on screen changed (as you type).
    Search(String),
    /// Mini mode on / off.
    SetMini(bool),

    // ---- list rows ----
    /// Play these rows (double click / Enter / Play): a single row plays the
    /// list from there; several rows play just them. A `Group` row plays
    /// its album; an `Album` row plays the album.
    Play(Rows),
    /// Queue these songs right after the current one.
    PlayNext(Rows),
    /// Add the songs to a playlist.
    AddToPlaylist(Rows, Target),
    /// Remove rows from the playlist (Playlist tab) or from the history.
    Remove(Rows),
    /// Move rows of the shown playlist so they start before row `to` (an
    /// index into the same rows; `rows.len()` = the end). Drag reorder.
    Move(Rows, usize),
    /// Open Explorer with the file selected.
    ShowInFolder(Rows),
    /// Clear the play history (the app asks first).
    ClearHistory,

    // ---- playlists ----
    /// Show this playlist on the Playlist tab.
    ShowPlaylist(u64),
    /// Create a playlist (and show it).
    NewPlaylist(String),
    /// Rename a playlist.
    RenamePlaylist(u64, String),
    /// Delete a playlist (the app asks first if it is not empty).
    DeletePlaylist(u64),
    /// Make the order a playlist is shown in its own.
    KeepPlaylistOrder(u64),
    /// Import a .m3u / .m3u8 as a new playlist (file dialog).
    ImportPlaylist,
    /// Export a playlist as .m3u8 (file dialog).
    ExportPlaylist(u64),

    // ---- Up next ----
    /// Play the n-th song of Up next now.
    UpNextPlay(usize),
    /// Remove the n-th song from Up next.
    UpNextRemove(usize),
    /// Move the n-th song of Up next to position `to`.
    UpNextMove(usize, usize),

    /// Play this song of mini mode's list. One of the queue leaves the queue
    /// as it is; one of the library plays all songs from there.
    PlaySong(SongKey),

    // ---- library, files, settings ----
    /// Add a music folder (folder dialog).
    AddMusicFolder,
    /// Remove the n-th music folder.
    RemoveMusicFolder(usize),
    /// Rescan the library.
    Rescan,
    /// Open the folder of the song playing now (no-lyrics view).
    OpenSongFolder,
    /// Files / folders dropped from Explorer: play them.
    OpenPaths(Vec<String>),
    /// The theme choice changed (save it as `theme=`); the screens already
    /// show it.
    ThemeChanged(wp_ui::theme::Mode),
    /// UI language (the app saves it; it applies after a restart).
    SetLanguage(Language),
    /// The close button keeps the music playing on / off.
    SetCloseToTray(bool),
    /// Closing the window asked "Keep playing in the background, or exit?"
    /// and this is the answer.
    CloseAnswer {
        /// Keep playing (else exit).
        keep: bool,
        /// Save it as the close button's setting.
        remember: bool,
    },
    /// "Always on top" for the window on screen (main or mini) on / off.
    SetOnTop(bool),
    /// "Stay over borderless full screen" on / off.
    SetOverBorderless(bool),
    /// "Hide at the screen edge" on / off.
    SetEdgeHide(bool),
    /// "Play buttons in the menu bar" on / off (macOS).
    SetMenuBarButtons(bool),
    /// "Song title in the menu bar" on / off (macOS).
    SetMenuBarTitle(bool),
    /// "Show only in the tray" on / off.
    SetTrayOnly(bool),
    /// "Alt+J/K/L in any app" on / off.
    SetGlobalKeys(bool),
    /// "Side list" on / off.
    SetSideList(bool),
    /// The side list was dragged to this width (`None`: as the window).
    SetSideWidth(Option<u32>),
    /// "Artists tab" on / off.
    SetArtistsTab(bool),
    /// "Jumping bars" on / off.
    SetBars(bool),
    /// "Same loudness for every song" on / off.
    SetSameLoudness(bool),
    /// Show the song playing now in the list it plays from.
    Locate,
    /// How a playlist is shown.
    SetPlaylistView(u64, PlaylistView),
    /// The order of the Albums tab.
    SetAlbumSort(AlbumSort),
    /// Pause the music in so many minutes.
    SleepIn(u32),
    /// Pause the music at a time of day (Unix seconds).
    SleepAt(i64),
    /// Stop the music at the end of the song.
    SleepAtSongEnd,
    /// Sleep timer off.
    SleepOff,
    /// Resume the last song on start.
    SetResume(bool),
    /// Tray notification on track change on / off.
    SetNotify(bool),
    /// Check for updates automatically on / off.
    SetUpdateCheck(bool),
    /// Settings ▾ → "Check for updates": ask now, and say in the banner what
    /// came of it.
    CheckForUpdates,
    /// The update banner's Update link: download the new version, put it in
    /// place and restart.
    InstallUpdate,
    /// The × while it downloads.
    CancelUpdate,
    /// The update banner's Download link: open the download page in the
    /// browser.
    OpenUpdate,
    /// The × on the update banner: do not mention this version again.
    DismissUpdate,
    /// Minimise the main window (the screens already did; e.g. to hide the
    /// tray state).
    Minimized,
    /// The minimise button of a window that is only in the tray: it hides
    /// there.
    HideToTray,
    /// Close (the close button or Alt+F4 once there is nothing to ask;
    /// `taskkill`): keep playing or exit, as the settings say; exit if they
    /// say nothing. The screens do not close anything themselves.
    Close,
    /// Exit the app (settings menu).
    Exit,
}

/// The songs of mini mode's list. Read only while the list is open.
pub trait SongSource {
    /// How many there are, and which one plays.
    fn songs(&self) -> Songs;
    /// Up to `n` of those songs from the `first`-th on.
    fn song_rows(&self, first: usize, n: usize) -> Vec<SongRow>;
    /// Where in them this song is now.
    fn song_position(&self, key: SongKey) -> Option<usize>;
    /// The first song from the `from`-th on, and then from the beginning,
    /// whose title starts with `text` ([`super::text::title_starts`]).
    fn song_starting(&self, text: &str, from: usize) -> Option<usize>;
}

/// The view model the screens are drawn from.
pub trait ViewModel: SongSource {
    /// Tab, Lyrics view, album page, playlist, search, mini mode.
    fn view(&self) -> ViewState;
    /// Transport, position, volume and modes.
    fn player(&self) -> Player;
    /// The song loaded in the engine (`None` = idle).
    fn now_playing(&self) -> Option<NowPlaying>;
    /// Lyrics of the song playing (`None` = no lyrics found).
    fn lyrics(&self) -> Option<Rc<Lyrics>>;
    /// The rows of the list on screen for [`ViewModel::view`].
    fn list(&self) -> Rc<ListData>;
    /// The side list for [`ViewState::side`] (empty without).
    fn side(&self) -> Rc<ListData>;
    /// The songs after the current one.
    fn up_next(&self) -> UpNext;
    /// User playlists, in the user's order.
    fn playlists(&self) -> Vec<PlaylistEntry>;
    /// Settings shown in the settings menu.
    fn settings(&self) -> SettingsState;
    /// A cover at about `px` pixels square. `None` while it is not decoded
    /// yet (start decoding and call [`super::Screens::refresh`] when ready)
    /// or when there is none.
    fn cover(&self, id: CoverId, px: u32) -> Option<Rc<CoverImage>>;
    /// Moves the jumping bars on by `dt` seconds, towards what is heard now:
    /// calls `show` once with the levels of `bands` bars (low notes first)
    /// and the caps over them, 0..=1 each. Returns whether any is still up.
    /// Called at every frame while the bars move, and never otherwise.
    fn spectrum(&self, bands: usize, dt: f32, show: &mut dyn FnMut(&[f32], &[f32])) -> bool;
    /// Nobody sees the bars move any more: the player need not measure
    /// anything until the next [`spectrum`](Self::spectrum), whose bars
    /// start at rest. False if the player is busy: ask again.
    fn spectrum_off(&self) -> bool;
    /// Does what the user asked.
    fn command(&mut self, cmd: Command);
    /// What uninstalling would do now (changes nothing).
    fn uninstall_plan(&self) -> uninstall::Plan;
    /// Uninstalls; `program`: the program too. The app does nothing any more
    /// after that and exits, by itself if there is nothing to tell, else at
    /// the next [`Command::Exit`]; unless the report says "busy", then
    /// nothing has happened.
    fn uninstall(&mut self, program: bool) -> uninstall::Report;
}
