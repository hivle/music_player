//! The controller: everything WinPlayer does, without drawing.
//!
//! [`App`] owns the audio engine, the library, the user playlists, the play
//! history, the queue, lyrics, the cover cache and the settings. The UI
//! calls its methods and observes [`AppEvent`]s; the Windows shell (tray,
//! media flyout, media keys, single instance) talks to it through
//! [`Command`]s and the [`Host`] trait.
//!
//! # Threading
//!
//! `App` lives on the UI thread (it is `!Send`). Worker threads — the engine
//! decode thread, the library scanner, the tag loader, the cover decoder and
//! lyrics loading — never touch it: they leave results in a shared inbox and
//! wake the UI thread through the [`Host`]'s [`Waker`] (coalesced: one wake
//! per [`Wake`] kind until it is handled). On Windows a wake is a
//! `PostMessageW` of a `WM_APP_*` id ([`host`] lists them) to the sink
//! window of [`win`], which calls [`App::handle_wake`].
//!
//! Every change queues [`AppEvent`]s and wakes [`Wake::Events`]; the
//! platform then calls [`App::take_events`] and hands them to the UI, so an
//! event is never delivered inside the call that caused it. There are no
//! polling timers: the only periodic timer is [`Timer::Position`], running
//! while playing **and** the UI is visible ([`App::set_ui_visible`]); the
//! others are one-shots (saving, the tray notification, the next update
//! check; see the `notices` module docs for the last two).
//!
//! # Persistence
//!
//! Exactly the C++ app's files and keys (see `docs/ARCHITECTURE.md`):
//! `settings.ini`, `playlists/<id>.m3u8` + `playlists.order` /
//! `playlists.name.<id>`, `history.m3u8`, `queue.m3u8` + `session.*`, plus
//! the new caches `library.rs.idx`, `tagcache.rs.txt`, `loudness.txt`,
//! `covers/` and the side file `history.times.txt` (times and counts for the
//! History tab).

mod history;
mod host;
mod loudness;
mod lyrics;
mod notices;
mod playlists;
mod queue;
mod session;
mod sleep;
mod types;
mod updating;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_edge;
#[cfg(test)]
mod tests_notices;
#[cfg(test)]
mod tests_updating;
#[cfg(test)]
pub(crate) mod testutil;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod unix;
#[cfg(windows)]
pub mod win;

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use wp_audio::engine::{
    AudioEngine, Callbacks, EngineEvent, EngineOptions, EngineTrack, PlayState,
};
use wp_audio::spectrum::Spectrum;
use wp_core::artists::Artists;
use wp_core::library::{AlbumSort, Library, INDEX_FILE_NAME};
use wp_core::lrc::Lyrics;
use wp_core::paths;
use wp_core::playlist::{Playlist, SortKey};
use wp_core::playlist_io::{self, PlaylistEntry, PlaylistError};
use wp_core::settings::{self, Settings};
use wp_core::tags::{self, Job, TagCache, TagLoader};
use wp_core::text;
use wp_core::track::{TrackInfo, TrackState};
use wp_ui::theme::Mode as ThemeMode;

use crate::covers::{CodecFactory, CoverCache, CoverState};

pub use history::{History, TIMES_FILE_NAME};
pub use host::*;
pub use loudness::FILE_NAME as LOUDNESS_FILE_NAME;
pub use lyrics::{lrc_name, EMBEDDED as EMBEDDED_LYRICS};
pub use notices::{
    track_notice, UpdateConfig, UpdateNotice, TRACK_NOTICE_DELAY_MS, UPDATE_START_DELAY_MS,
};
#[cfg(test)]
pub(crate) use playlists::FIRST_VIEW;
pub use playlists::{PlaylistSort, PlaylistView, Playlists, UserList};
pub use queue::Queue;
pub use session::QUEUE_FILE_NAME;
pub use sleep::Sleep;
pub use types::*;

/// Re-exported for the UI: the engine's transport state.
pub use wp_audio::engine::PlayState as EnginePlayState;

/// Position tick period while playing and visible.
pub const POSITION_TICK_MS: u32 = 250;
/// Delay before edited playlists and the history are written.
pub const SAVE_DELAY_MS: u32 = 2000;
/// "Previous" restarts the track when more than this far in (seconds).
pub const PREV_RESTART_SECONDS: f64 = 3.0;
/// Seek step of the seek commands (seconds).
pub const SEEK_STEP: f64 = 5.0;
/// Volume step of the volume commands.
pub const VOLUME_STEP: f32 = 0.05;

/// Settings keys (the C++ app's names).
pub mod keys {
    /// Music folders, `|`-separated. Missing = the Windows Music folder.
    pub const FOLDERS: &str = "library.folders";
    /// Volume 0..=1 (3 decimals), default 0.8.
    pub const VOLUME: &str = "playback.volume";
    /// Mute.
    pub const MUTED: &str = "playback.muted";
    /// Every song plays equally loud (default true). New with the Rust app.
    pub const SAME_LOUDNESS: &str = "playback.same_loudness";
    /// Resume the last track on start (default true).
    pub const RESUME: &str = "general.resume";
    /// Close button hides to the tray (default false).
    pub const CLOSE_TO_TRAY: &str = "general.close_to_tray";
    /// Main window always on top (the pin; default false). The mini strip
    /// is on top with it. New with the Rust app.
    pub const ON_TOP: &str = "window.on_top";
    /// The mini strip stays on top although the main window is not pinned
    /// (default true, as it always did). New with the Rust app.
    pub const MINI_ON_TOP: &str = "window.mini.on_top";
    /// On-top windows stay above borderless full-screen windows too
    /// (default false). New with the Rust app.
    pub const OVER_BORDERLESS: &str = "window.over_borderless";
    /// A window at the edge of the screen hides there (default false). New
    /// with the Rust app.
    pub const EDGE_HIDE: &str = "window.edge_hide";
    /// The windows have no taskbar button (macOS: the app no Dock icon)
    /// while there is a tray icon (default false). New with the Rust app.
    pub const TRAY_ONLY: &str = "window.tray_only";
    /// The jumping bars in the LCD and the mini strip (default true, unless
    /// the system asks for less motion). New with the Rust app.
    pub const BARS: &str = "window.bars";
    /// The Artists tab is there.
    pub const ARTISTS_TAB: &str = "window.artists_tab";
    /// Alt+J / K / L work in any application (Windows).
    pub const GLOBAL_KEYS: &str = "keys.global";
    /// Playlists and albums beside their songs.
    pub const SIDE_LIST: &str = "window.side_list";
    /// Its width, if the user dragged it to one.
    pub const SIDE_WIDTH: &str = "window.side_width";
    /// The desktop asked for less motion when it last told (Linux, where
    /// the answer comes after the window).
    pub const LESS_MOTION: &str = "desktop.less_motion";
    /// macOS: Previous, Play / Pause and Next beside the menu-bar icon
    /// (default true). New with the Rust app.
    pub const MENU_BAR_BUTTONS: &str = "desktop.menu_bar_buttons";
    /// macOS: the song's title beside that icon (default true). New with the
    /// Rust app.
    pub const MENU_BAR_TITLE: &str = "desktop.menu_bar_title";
    /// `en`, `zh`, empty = automatic.
    pub const LANGUAGE: &str = "ui.language";
    /// `light`, `dark`, `system` (default).
    pub const THEME: &str = "theme";
    /// Albums tab order: `artist` (default), `title`, `year`, `added`.
    pub const ALBUM_SORT: &str = "albums.sort";
    /// Tray notification when a track starts while no window is on screen
    /// (default true). New with the Rust app.
    pub const TRAY_NOTIFY: &str = "tray.notify";
    /// The "WinPlayer is still playing" hint was shown (once ever).
    pub const TRAY_HINT_SHOWN: &str = "tray.hint_shown";
    /// Check for updates (default true; only in a build with an update
    /// address).
    pub const UPDATE_CHECK: &str = "update.check";
    /// Unix seconds of the last update check.
    pub const UPDATE_LAST: &str = "update.last";
    /// The newest version a check found, if newer than the one running.
    pub const UPDATE_SEEN: &str = "update.seen";
    /// Its download page (`https://…`, may be empty).
    pub const UPDATE_URL: &str = "update.url";
    /// One line about it (may be empty).
    pub const UPDATE_NOTES: &str = "update.notes";
    /// The version whose notice the user closed.
    pub const UPDATE_DISMISSED: &str = "update.dismissed";
    /// The kinds of program ([`crate::update::Kind::name`]) there is a
    /// package of it for, with spaces between.
    pub const UPDATE_PACKAGES: &str = "update.packages";
}

/// A track's title for display: the title tag, else the file name without
/// its extension.
pub fn track_title(t: &TrackInfo) -> &str {
    if t.title.trim().is_empty() {
        paths::stem(&t.path)
    } else {
        &t.title
    }
}

/// The C++ `albums.sort` values.
pub fn album_sort_from_setting(v: &str) -> AlbumSort {
    match v {
        "title" => AlbumSort::Title,
        "year" => AlbumSort::Year,
        "added" => AlbumSort::RecentlyAdded,
        _ => AlbumSort::Artist,
    }
}

/// The settings value of an album order.
pub fn album_sort_setting(s: AlbumSort) -> &'static str {
    match s {
        AlbumSort::Title => "title",
        AlbumSort::Year => "year",
        AlbumSort::RecentlyAdded => "added",
        AlbumSort::Artist => "artist",
    }
}

/// How to build an [`App`].
pub struct AppConfig {
    /// The data directory (created if missing).
    pub data_dir: String,
    /// Where the audio goes (WASAPI on Windows, offline in tests).
    pub engine: EngineOptions,
    /// Default music folder when `library.folders` was never set (the
    /// Windows Music folder).
    pub default_music_folder: Option<String>,
    /// Cover decoding (`None` = no covers).
    pub covers: Option<CodecFactory>,
    /// The Windows display language is Chinese (resolves
    /// [`Language::Auto`]).
    pub system_chinese: bool,
    /// The system asks for less motion: the jumping bars start switched off
    /// for a user who never chose.
    pub less_motion: bool,
    /// The update reminder (`None` = this build has none: no request is
    /// ever made).
    pub update: Option<UpdateConfig>,
}

impl std::fmt::Debug for AppConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppConfig")
            .field("data_dir", &self.data_dir)
            .field("engine", &self.engine)
            .field("default_music_folder", &self.default_music_folder)
            .field("covers", &self.covers.is_some())
            .field("system_chinese", &self.system_chinese)
            .field("less_motion", &self.less_motion)
            .field("update", &self.update)
            .finish()
    }
}

impl AppConfig {
    /// A configuration with no default folder, no covers, English.
    pub fn new(data_dir: impl Into<String>, engine: EngineOptions) -> AppConfig {
        AppConfig {
            data_dir: data_dir.into(),
            engine,
            default_music_folder: None,
            covers: None,
            system_chinese: false,
            less_motion: false,
            update: None,
        }
    }

    /// The real app on Windows: `%APPDATA%\WinPlayer` (or `WP_DATA_DIR`),
    /// WASAPI output, the Music folder, WIC covers, the system language.
    /// Also registers the Media Foundation decoder and the system's legacy
    /// code page for old playlists / tags. Call once at startup, with COM
    /// initialised (STA) on the UI thread.
    #[cfg(windows)]
    pub fn windows() -> std::io::Result<AppConfig> {
        crate::shell::init_text_encoding();
        wp_audio::mf::register();
        let data_dir = paths::app_data_dir()?;
        Ok(AppConfig {
            data_dir,
            engine: EngineOptions::device(Box::new(wp_audio::wasapi::WasapiOutput::new())),
            default_music_folder: crate::shell::music_folder(),
            covers: Some(crate::covers::wic_codec::factory()),
            system_chinese: crate::shell::system_language_is_chinese(),
            less_motion: crate::shell::less_motion(),
            update: UpdateConfig::from_build(),
        })
    }

    /// The real app on Linux and macOS: `~/.config/winplayer` or
    /// `~/Library/Application Support/WinPlayer` (or `WP_DATA_DIR`), the
    /// system's default output, the Music folder, covers through the
    /// `image` crate, the language of the locale, updates through `curl`.
    /// Also registers the legacy code page that goes with the locale. Call
    /// once at start-up.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn unix() -> std::io::Result<AppConfig> {
        crate::shell::init_text_encoding();
        #[cfg(target_os = "linux")]
        use crate::shell::linux::fetch;
        #[cfg(target_os = "macos")]
        use crate::shell::macos::fetch;
        let data_dir = paths::app_data_dir()?;
        Ok(AppConfig {
            data_dir,
            engine: EngineOptions::device(wp_audio::output::system_output()),
            default_music_folder: crate::shell::music_folder(),
            covers: Some(crate::covers::soft_codec::factory()),
            system_chinese: crate::shell::system_language_is_chinese(),
            less_motion: crate::shell::less_motion(),
            update: fetch::update_config(),
        })
    }
}

/// The library scan status for the status line.
impl ScanStatus {
    fn from_library(lib: &Library) -> ScanStatus {
        let p = lib.progress();
        ScanStatus {
            // The scan thread clears its running flag only after its last
            // notification, which the UI thread may have handled already
            // (no wake follows): a finished scan is not scanning.
            scanning: lib.scanning() && !p.finished,
            files_found: p.files_found,
            files_done: p.files_done,
        }
    }
}

// ---------------------------------------------------------------------------
// The inbox shared with worker threads
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct Upcoming {
    /// The current track id this answer is for.
    after: u64,
    track: Option<EngineTrack>,
}

struct Inbox {
    waker: Arc<dyn Waker>,
    posted: [AtomicBool; Wake::ALL.len()],
    engine: Mutex<Vec<EngineEvent>>,
    upcoming: Mutex<Upcoming>,
    stalled_after: AtomicU64,
    lyrics: Mutex<Option<(u64, Option<Lyrics>)>>,
    /// The update check's answer (`Some(None)` = it failed).
    update: Mutex<Option<Option<crate::update::Manifest>>>,
    /// What an update that was asked for came to.
    install: Mutex<Vec<(Arc<crate::update::install::Job>, updating::Answer)>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Inbox {
    fn wake(&self, w: Wake) {
        if !self.posted[w.index()].swap(true, Ordering::SeqCst) {
            self.waker.wake(w);
        }
    }

    fn clear(&self, w: Wake) {
        self.posted[w.index()].store(false, Ordering::SeqCst);
    }

    /// A lyrics loader finished for track generation `gen`. The loader of
    /// a track the user has skipped past may finish after the one of the
    /// track playing now: it must not replace the newer answer.
    fn post_lyrics(&self, gen: u64, lyrics: Option<Lyrics>) {
        {
            let mut slot = lock(&self.lyrics);
            if slot.as_ref().is_none_or(|(g, _)| *g <= gen) {
                *slot = Some((gen, lyrics));
            }
        }
        self.wake(Wake::Lyrics);
    }
}

fn to_engine(t: &TrackInfo) -> EngineTrack {
    if t.cue {
        EngineTrack::range(t.id, t.path.clone(), t.start, t.end)
    } else {
        EngineTrack::new(t.id, t.path.clone())
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn unloaded_jobs(p: &Playlist) -> Vec<Job> {
    p.items()
        .iter()
        .filter(|t| t.state == TrackState::Unloaded)
        .map(|t| Job {
            id: t.id,
            path: t.path.clone(),
        })
        .collect()
}

fn apply_tag_result(p: &mut Playlist, r: &tags::LoadResult) -> bool {
    if p.index_of(r.id).is_none() {
        return false;
    }
    if r.missing {
        p.set_state(r.id, TrackState::Missing);
    } else if let Some(t) = &r.tags {
        p.apply_tags(r.id, t);
    } else {
        p.mark_tags_failed(r.id);
    }
    true
}

// ---------------------------------------------------------------------------
// App
// ---------------------------------------------------------------------------

/// The controller (UI thread). See the module docs.
pub struct App {
    host: Rc<dyn Host>,
    inbox: Arc<Inbox>,
    data_dir: String,
    system_chinese: bool,
    less_motion: bool,
    /// What came of "Alt+J/K/L in any app".
    global_keys: GlobalKeys,
    settings: Settings,
    engine: Option<AudioEngine>,
    engine_error: Option<String>,
    /// The last attempt to play failed for want of a sound device.
    no_sound: bool,
    library: Library,
    tag_cache: Arc<TagCache>,
    tag_loader: TagLoader,
    playlists: Playlists,
    history: History,
    queue: Queue,
    modes: PlayModes,
    covers: CoverCache,
    /// The sleep timer.
    sleep: Option<Sleep>,
    /// "End of this song" was taken back, maybe after the engine was told
    /// that nothing follows.
    sleep_undone: bool,
    loudness: loudness::LoudnessKeeper,
    /// The library as it was last given to `loudness`.
    loudness_version: Option<u64>,

    /// Session resume: shown paused at this position; the engine is loaded
    /// on Play.
    resume: Option<f64>,
    announced_id: u64,
    /// The id of the engine's last `TrackStarted` / `TrackFailed` (also a
    /// row that is no longer in the queue).
    engine_last: u64,
    /// The id of the engine's last `TrackFailed` since the App last told
    /// it what to play (0 = none).
    engine_failed: u64,
    /// The row asked for by the last `play()` until the engine reports it
    /// started or failed (0 = none): starts of other rows seen meanwhile
    /// were sent before that `play()` and are ignored.
    engine_awaited: u64,
    lyrics: Option<Rc<Lyrics>>,
    lyrics_gen: u64,
    lyrics_loading: bool,
    lyric_line: Option<usize>,

    nav: Nav,
    search: [String; 5],
    artists: std::cell::RefCell<(u64, Rc<Artists>)>,
    /// The tab an artist's page was opened from.
    before_artist: Tab,
    songs_order: std::cell::RefCell<(u64, Rc<Vec<usize>>)>,

    ui_visible: bool,
    position_timer: bool,
    save_timer: bool,
    /// [`Timer::TrackNotice`] is armed.
    track_notice: bool,
    /// The queue row last announced (Repeat one does not announce the
    /// same row again and again).
    noticed_id: u64,
    update: Option<UpdateConfig>,
    /// [`Timer::UpdateCheck`] is armed.
    update_timer: bool,
    /// A check is on its way (the worker thread has not answered yet).
    update_running: bool,
    /// This run of the app has asked already.
    update_asked: bool,
    /// How "Check for updates" of the menu stands ([`Step::Checking`],
    /// [`Step::Latest`] or [`Step::NoAnswer`]), while the banner says so.
    ///
    /// [`Step::Checking`]: crate::update::Step::Checking
    /// [`Step::Latest`]: crate::update::Step::Latest
    /// [`Step::NoAnswer`]: crate::update::Step::NoAnswer
    update_answer: Option<crate::update::Step>,
    /// The user asked in this run: what was found is shown even if the
    /// automatic check is off.
    update_wanted: bool,
    updating: updating::Updating,
    scan_saved: bool,
    index_saved_version: u64,
    events: Vec<AppEvent>,
    quitting: bool,
    /// Uninstalled: [`App::quit`] has only the event left to send.
    retired: bool,
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App")
            .field("data_dir", &self.data_dir)
            .field("tracks", &self.library.tracks().len())
            .field("queue", &self.queue.list().len())
            .field("playlists", &self.playlists.len())
            .finish_non_exhaustive()
    }
}

impl App {
    // ---- lifecycle -------------------------------------------------------

    /// Loads settings, the library snapshot, playlists and history, starts
    /// the engine, the tag loader and the cover worker. Nothing is played
    /// or scanned yet: call [`start`](Self::start) once the UI exists.
    pub fn new(cfg: AppConfig, host: Rc<dyn Host>) -> App {
        let data_dir = paths::absolute(&cfg.data_dir);
        let _ = paths::create_dirs(&data_dir);
        let mut settings = Settings::new();
        let _ = settings.load(&paths::join(&data_dir, settings::FILE_NAME));

        let inbox = Arc::new(Inbox {
            waker: host.waker(),
            posted: Default::default(),
            engine: Mutex::new(Vec::new()),
            upcoming: Mutex::new(Upcoming::default()),
            stalled_after: AtomicU64::new(0),
            lyrics: Mutex::new(None),
            update: Mutex::new(None),
            install: Mutex::default(),
        });

        let tag_cache = Arc::new(TagCache::new());
        let _ = tag_cache.load(&paths::join(&data_dir, tags::CACHE_FILE_NAME));
        let tag_loader = TagLoader::new(Some(Arc::clone(&tag_cache)));
        {
            let ib = Arc::clone(&inbox);
            tag_loader.set_notify(Some(Box::new(move || ib.wake(Wake::Tags))));
        }

        let mut library = Library::new();
        let folders = if settings.has(keys::FOLDERS) {
            playlists::split_folders(settings.get_or(keys::FOLDERS, ""))
        } else {
            cfg.default_music_folder
                .iter()
                .filter(|m| paths::is_dir(m))
                .cloned()
                .collect()
        };
        library.set_folders(folders);
        let _ = library.load_index(&paths::join(&data_dir, INDEX_FILE_NAME));
        let index_saved_version = library.version();

        let modes = PlayModes::load(&settings);
        let resolve = |e: &PlaylistEntry| -> Option<TrackInfo> {
            library
                .find_track(&e.path, if e.cue { e.start } else { 0.0 })
                .map(|i| library.tracks()[i].clone())
        };
        let playlists = Playlists::load(&paths::join(&data_dir, "playlists"), &settings, |e| {
            resolve(e).unwrap_or_else(|| e.to_track())
        });
        let history = History::load(&data_dir, resolve);

        let covers = match cfg.covers {
            Some(factory) => {
                let ib = Arc::clone(&inbox);
                CoverCache::new(
                    factory,
                    Some(paths::join(&data_dir, "covers")),
                    Box::new(move || ib.wake(Wake::Covers)),
                )
            }
            None => CoverCache::disabled(),
        };

        let loudness = loudness::LoudnessKeeper::load(
            paths::join(&data_dir, LOUDNESS_FILE_NAME),
            settings.get_bool(keys::SAME_LOUDNESS, true),
        );

        let (engine, engine_error) = {
            let ib_next = Arc::clone(&inbox);
            let ib_ev = Arc::clone(&inbox);
            let cb = Callbacks::new(
                move |finished| {
                    let u = lock(&ib_next.upcoming);
                    if finished != u.after {
                        // The engine got ahead of the UI thread (very short
                        // or failing tracks): end here; the UI continues from
                        // `finished` on PlaybackFinished.
                        ib_next.stalled_after.store(finished, Ordering::SeqCst);
                        return None;
                    }
                    u.track.clone()
                },
                move |e| {
                    lock(&ib_ev.engine).push(e);
                    ib_ev.wake(Wake::Engine);
                },
            )
            .with_gain(loudness.gain());
            match AudioEngine::new(cb, cfg.engine) {
                Ok(e) => (Some(e), None),
                Err(e) => (None, Some(e.to_string())),
            }
        };
        if let Some(e) = &engine {
            loudness.set_engine(e.gain_signal());
            let v = settings.get_double(keys::VOLUME, 0.8);
            e.set_volume(if v.is_finite() {
                v.clamp(0.0, 1.0) as f32
            } else {
                0.8
            });
            e.set_muted(settings.get_bool(keys::MUTED, false));
        }

        App {
            host,
            inbox,
            data_dir,
            system_chinese: cfg.system_chinese,
            less_motion: cfg.less_motion,
            global_keys: GlobalKeys::Off,
            settings,
            engine,
            engine_error,
            no_sound: false,
            library,
            tag_cache,
            tag_loader,
            playlists,
            history,
            queue: Queue::new(),
            modes,
            covers,
            loudness,
            loudness_version: None,
            resume: None,
            announced_id: 0,
            engine_last: 0,
            engine_failed: 0,
            engine_awaited: 0,
            sleep: None,
            sleep_undone: false,
            lyrics: None,
            lyrics_gen: 0,
            lyrics_loading: false,
            lyric_line: None,
            nav: Nav::default(),
            search: Default::default(),
            artists: std::cell::RefCell::new((u64::MAX, Rc::default())),
            before_artist: Tab::Albums,
            songs_order: std::cell::RefCell::new((u64::MAX, Rc::new(Vec::new()))),
            ui_visible: false,
            position_timer: false,
            save_timer: false,
            track_notice: false,
            noticed_id: 0,
            update: cfg.update,
            update_timer: false,
            update_running: false,
            update_asked: false,
            update_answer: None,
            update_wanted: false,
            updating: Default::default(),
            scan_saved: false,
            index_saved_version,
            events: Vec::new(),
            quitting: false,
            retired: false,
        }
    }

    /// Restores the session (if "Resume" is on; paused at the saved
    /// position), starts the library scan, queues tag reading for list rows
    /// the library does not know, and plays `args` (command-line files).
    pub fn start(&mut self, args: &[String]) {
        if self.is_after_update() || self.resume_on_start() {
            self.restore_session();
        }
        if self.nav.playlist.is_none() {
            self.nav.playlist = self.playlists.at(0).map(|l| l.id);
        }
        self.rescan();
        let mut jobs = unloaded_jobs(self.queue.list());
        for l in self.playlists.all() {
            jobs.extend(unloaded_jobs(&l.list));
        }
        jobs.extend(unloaded_jobs(self.history.list()));
        if !jobs.is_empty() {
            self.tag_loader.enqueue(jobs);
        }
        if !args.is_empty() {
            self.open_paths(args);
        }
        self.refresh_shell();
        self.schedule_update_check();
        self.go_on_after_update();
        self.emit(AppEvent::NavChanged);
    }

    /// Saves everything and stops playback, the scan and the workers, then
    /// emits [`AppEvent::Quit`] (the UI destroys its windows and ends the
    /// message loop). Idempotent.
    pub fn quit(&mut self) {
        if std::mem::take(&mut self.retired) {
            self.emit(AppEvent::Quit);
        }
        if self.quitting {
            return;
        }
        // Capture the session before the engine forgets its position.
        self.save_session();
        if let Some(e) = &self.engine {
            e.stop();
        }
        self.loudness.stop();
        // Everything is on disk before anything is waited for: ending the
        // engine may take seconds when the sound server hangs, and the
        // system may not give us that long.
        self.save_rest();
        self.end_work();
        self.emit(AppEvent::Quit);
    }

    /// Uninstalling: as [`quit`](Self::quit), but nothing is saved, now or
    /// later (the data folder is [sealed](paths::seal)), and the windows
    /// stay until [`quit`](Self::quit) is called, so the user can be told
    /// how it went. The App does nothing any more.
    pub fn retire(&mut self) {
        if self.quitting {
            return;
        }
        paths::seal(&self.data_dir);
        if let Some(e) = &self.engine {
            e.stop();
        }
        self.end_work();
        self.retired = true;
    }

    /// Ends the engine, the workers and the timers.
    fn end_work(&mut self) {
        self.end_update();
        if let Some(e) = &self.engine {
            e.shutdown();
        }
        self.library.cancel_scan();
        self.tag_loader.cancel_all();
        self.covers.shutdown();
        self.loudness.stop();
        self.quitting = true;
        self.host.set_timer(Timer::Position, None);
        self.host.set_timer(Timer::SavePlaylists, None);
        self.host.set_timer(Timer::Settled, None);
        self.host.set_timer(Timer::UpdateNote, None);
        self.host.set_timer(Timer::Sleep, None);
        self.position_timer = false;
        self.save_timer = false;
        self.cancel_track_notice();
        self.schedule_update_check(); // quitting: stops the timer
        self.host.now_playing(None, PlayState::Stopped);
    }

    /// True once [`quit`](Self::quit) or [`retire`](Self::retire) ran.
    pub fn is_quitting(&self) -> bool {
        self.quitting
    }

    /// Writes the session, playlists, history, caches and settings (Windows
    /// session end: `WM_QUERYENDSESSION` / `WM_ENDSESSION`).
    pub fn save_state(&mut self) {
        if self.quitting {
            return;
        }
        self.save_session();
        self.save_rest();
    }

    fn save_rest(&mut self) {
        self.save_lists();
        if self.library.version() != self.index_saved_version
            && self
                .library
                .save_index(&paths::join(&self.data_dir, INDEX_FILE_NAME))
                .is_ok()
        {
            self.index_saved_version = self.library.version();
        }
        let _ = self.tag_cache.save();
        self.loudness.save();
        let _ = self.settings.save();
    }

    // ---- events, wakes, timers -------------------------------------------

    fn emit(&mut self, e: AppEvent) {
        let mergeable = matches!(
            e,
            AppEvent::TrackChanged
                | AppEvent::LibraryChanged
                | AppEvent::PlaylistsChanged
                | AppEvent::QueueChanged
                | AppEvent::LyricsChanged
                | AppEvent::CoverReady
                | AppEvent::VolumeChanged
                | AppEvent::SettingsChanged
                | AppEvent::NavChanged
                | AppEvent::PlaylistContent(_)
                | AppEvent::SearchChanged(_)
        );
        if let AppEvent::Position { .. } = e {
            self.events
                .retain(|o| !matches!(o, AppEvent::Position { .. }));
        } else if self.events.last() == Some(&e) || (mergeable && self.events.contains(&e)) {
            return;
        }
        self.events.push(e);
        self.inbox.wake(Wake::Events);
    }

    /// The events queued since the last call, oldest first. The platform
    /// calls this on [`Wake::Events`] (and may call it any time).
    pub fn take_events(&mut self) -> Vec<AppEvent> {
        self.inbox.clear(Wake::Events);
        std::mem::take(&mut self.events)
    }

    /// A worker woke the UI thread (`WM_APP_*`, see [`Wake::message`]).
    /// [`Wake::Events`] only clears the flag: call
    /// [`take_events`](Self::take_events) afterwards in any case.
    pub fn handle_wake(&mut self, w: Wake) {
        self.inbox.clear(w);
        if self.quitting && w != Wake::Events {
            return;
        }
        match w {
            Wake::Engine => {
                let evs = std::mem::take(&mut *lock(&self.inbox.engine));
                for e in evs {
                    self.on_engine_event(e);
                }
            }
            Wake::Tags => self.on_tags(),
            Wake::Library => self.on_library_results(),
            Wake::Covers => {
                if self.covers.on_decoded() {
                    self.emit(AppEvent::CoverReady);
                }
            }
            Wake::Lyrics => self.on_lyrics(),
            Wake::Update => {
                self.on_update_result();
                self.on_install_progress();
            }
            Wake::Events => {}
        }
    }

    /// A [`Host::set_timer`] timer fired.
    pub fn on_timer(&mut self, t: Timer) {
        match t {
            Timer::Position => {
                if !self.update_position_timer() {
                    return;
                }
                self.emit_position();
            }
            Timer::SavePlaylists => {
                self.host.set_timer(Timer::SavePlaylists, None);
                self.save_timer = false;
                self.save_lists();
            }
            Timer::TrackNotice => self.on_track_notice_timer(),
            Timer::UpdateCheck => self.on_update_timer(),
            Timer::Settled => self.on_settled_timer(),
            Timer::UpdateNote => self.hide_check_answer(),
            Timer::Sleep => self.on_sleep_timer(),
        }
    }

    /// Whether the main window (or mini mode) is visible — not minimised,
    /// not hidden in the tray. Position ticks run only while visible and
    /// playing.
    ///
    /// A front end that follows the position by itself never calls this
    /// (`WinPlayer.exe` does not: its screens read [`position`](Self::position)
    /// when something on screen is due to change), so the timer never runs.
    pub fn set_ui_visible(&mut self, visible: bool) {
        if self.ui_visible == visible {
            return;
        }
        self.ui_visible = visible;
        if self.update_position_timer() {
            self.emit_position();
        }
    }

    /// Starts / stops the position timer; true if it runs.
    fn update_position_timer(&mut self) -> bool {
        let want = !self.quitting && self.ui_visible && self.state() == PlayState::Playing;
        if want != self.position_timer {
            self.position_timer = want;
            self.host
                .set_timer(Timer::Position, want.then_some(POSITION_TICK_MS));
        }
        want
    }

    fn emit_position(&mut self) {
        let position = self.position();
        let duration = self.duration();
        self.emit(AppEvent::Position { position, duration });
        let line = self.lyrics.as_ref().and_then(|l| l.line_at(position));
        if line != self.lyric_line {
            self.lyric_line = line;
            self.emit(AppEvent::LyricLine(line));
        }
    }

    fn state_changed(&mut self) {
        let s = self.state();
        self.emit(AppEvent::PlayState(s));
        self.update_position_timer();
        self.emit_position();
        self.refresh_shell();
    }

    fn refresh_shell(&self) {
        if self.quitting {
            return;
        }
        self.host.now_playing(self.now_playing(), self.state());
    }

    /// Menus, hotkeys, the tray, SMTC and media keys.
    pub fn command(&mut self, c: Command) {
        if self.retired && c != Command::Exit {
            return;
        }
        match c {
            Command::PlayPause => self.play_pause(),
            Command::Play => {
                if self.state() != PlayState::Playing {
                    self.play_pause();
                }
            }
            Command::Pause => {
                if self.state() == PlayState::Playing {
                    self.play_pause();
                }
            }
            Command::Stop => self.stop(),
            Command::Next => self.next(),
            Command::Prev => self.prev(),
            Command::SeekForward => {
                if self.now_playing().is_some() {
                    let to = (self.position() + SEEK_STEP).min((self.duration() - 0.5).max(0.0));
                    self.seek(to);
                }
            }
            Command::SeekBack => {
                if self.now_playing().is_some() {
                    self.seek((self.position() - SEEK_STEP).max(0.0));
                }
            }
            Command::VolumeUp => self.set_volume((self.volume() + VOLUME_STEP).min(1.0)),
            Command::VolumeDown => self.set_volume((self.volume() - VOLUME_STEP).max(0.0)),
            Command::Mute => self.set_muted(!self.muted()),
            Command::ToggleShuffle => self.set_shuffle(!self.modes.shuffle),
            Command::CycleRepeat => self.set_repeat(self.modes.repeat.next()),
            Command::ShowWindow => self.emit(AppEvent::ShowWindow),
            Command::Exit => self.quit(),
        }
    }

    // ---- reading state ---------------------------------------------------

    /// The settings (read-only; use the setters to change them).
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// The settings, writable: for what the UI itself keeps (window
    /// placement, `window.*`). Call [`Settings::save`] after changing them
    /// (quitting saves them too).
    pub fn settings_mut(&mut self) -> &mut Settings {
        &mut self.settings
    }

    /// Tests: renders offline audio and handles the engine's events.
    #[cfg(test)]
    pub(crate) fn render_for_test(&mut self, seconds: f64) {
        let Some(rate) = self
            .engine
            .as_ref()
            .map(|e| f64::from(e.output_sample_rate()))
        else {
            return;
        };
        let mut left = (seconds * rate) as usize;
        let mut buf = vec![0f32; 2 * 512];
        while left > 0 {
            let n = left.min(512);
            if let Some(e) = self.engine.as_ref() {
                e.render_offline(&mut buf[..2 * n]);
            }
            left -= n;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        self.handle_wake(Wake::Engine);
    }

    /// The data directory.
    pub fn data_dir(&self) -> &str {
        &self.data_dir
    }

    /// Why the audio engine could not start (nothing plays), if it failed.
    pub fn engine_error(&self) -> Option<&str> {
        self.engine_error.as_deref()
    }

    /// The library snapshot.
    pub fn library(&self) -> &Library {
        &self.library
    }

    /// Scan progress.
    pub fn scan_status(&self) -> ScanStatus {
        ScanStatus::from_library(&self.library)
    }

    /// The cover cache (ask it for covers from `&self` code).
    pub fn covers(&self) -> &CoverCache {
        &self.covers
    }

    /// Where the cover of the audio file `path` comes from: the file itself,
    /// or, once it is known to have none, the next song of its album that is
    /// not known to have none. (An album is asked for by its first song, and
    /// albums are often put together from several places.)
    pub fn cover_source(&self, path: &str) -> String {
        /// So many songs are tried.
        const TRIED: usize = 24;
        let known_none = |p: &str| self.covers.state(p, 64) == CoverState::None;
        let other = || {
            let i = self.library.find_track(path, 0.0)?;
            let tracks = self.library.tracks();
            // (No album: only songs that lie in one folder.)
            text::trim(&tracks[i].album).chars().next()?;
            let album = &self.library.albums()[self.library.album_of_track(i)?];
            let mut songs = album.tracks.iter().take(TRIED).map(|&t| &tracks[t].path);
            songs.find(|p| !known_none(p)).cloned()
        };
        if !known_none(path) {
            return path.to_owned();
        }
        other().unwrap_or_else(|| path.to_owned())
    }

    /// The queue's rows.
    pub fn queue(&self) -> &Playlist {
        self.queue.list()
    }

    /// Where the queue came from.
    pub fn queue_source(&self) -> &QueueSource {
        self.queue.source()
    }

    /// The source's display name: the playlist or album name, `None` for
    /// Songs / Files / History / nothing (the UI names those itself).
    pub fn queue_source_name(&self) -> Option<&str> {
        match self.queue.source() {
            QueueSource::Album(k) => self
                .library
                .find_album(k)
                .map(|i| self.library.albums()[i].title.as_str()),
            QueueSource::List(ListRef::User(id)) => {
                self.playlists.get(*id).map(|l| l.list.name.as_str())
            }
            _ => None,
        }
    }

    /// The now-playing track (the current queue row; also while resumed
    /// paused).
    pub fn now_playing(&self) -> Option<&TrackInfo> {
        self.queue.current()
    }

    /// Row of the now-playing track in [`queue`](Self::queue).
    pub fn now_playing_row(&self) -> Option<usize> {
        self.queue
            .list()
            .current()
            .and_then(|id| self.queue.list().index_of(id))
    }

    /// True if `t` is the track playing now (same path and CUE start).
    pub fn is_now_playing(&self, t: &TrackInfo) -> bool {
        match self.now_playing() {
            Some(n) if n.cue == t.cue && paths::same_path(&n.path, &t.path) => {
                !n.cue || (n.start - t.start).abs() < 0.01
            }
            _ => false,
        }
    }

    /// Playing / paused / stopped (Paused while a resumed session waits for
    /// Play).
    pub fn state(&self) -> PlayState {
        let s = self
            .engine
            .as_ref()
            .map_or(PlayState::Stopped, AudioEngine::state);
        if s == PlayState::Stopped && self.resume.is_some() {
            PlayState::Paused
        } else {
            s
        }
    }

    /// Seconds into the now-playing track.
    pub fn position(&self) -> f64 {
        if let Some(p) = self.resume {
            // A saved position past the end (the file was replaced by a
            // shorter one) is shown at the end, not beyond it.
            let d = self.duration();
            return if d > 0.0 { p.min(d) } else { p };
        }
        match &self.engine {
            Some(e) if e.current_id() != 0 => e.position(),
            _ => 0.0,
        }
    }

    /// Length of the now-playing track (0 = unknown).
    pub fn duration(&self) -> f64 {
        if self.resume.is_none() {
            if let Some(e) = &self.engine {
                if e.current_id() != 0 {
                    let d = e.duration();
                    if d > 0.0 {
                        return d;
                    }
                }
            }
        }
        match self.now_playing() {
            Some(t) if t.cue && t.end > t.start => t.end - t.start,
            Some(t) => t.duration,
            None => 0.0,
        }
    }

    /// Volume 0..=1.
    pub fn volume(&self) -> f32 {
        self.engine.as_ref().map_or_else(
            || self.settings.get_double(keys::VOLUME, 0.8) as f32,
            AudioEngine::volume,
        )
    }

    /// Muted.
    pub fn muted(&self) -> bool {
        self.engine.as_ref().map_or_else(
            || self.settings.get_bool(keys::MUTED, false),
            AudioEngine::muted,
        )
    }

    /// Shuffle and Repeat.
    pub fn modes(&self) -> PlayModes {
        self.modes
    }

    /// Something can be played (queue or library not empty).
    pub fn can_play(&self) -> bool {
        !self.queue.list().is_empty() || !self.library.tracks().is_empty()
    }

    /// Lyrics of the now-playing track (`None`: none found, or
    /// [`lyrics_loading`](Self::lyrics_loading)).
    pub fn lyrics(&self) -> Option<&Rc<Lyrics>> {
        self.lyrics.as_ref()
    }

    /// Lyrics for the new track are being looked for.
    pub fn lyrics_loading(&self) -> bool {
        self.lyrics_loading
    }

    /// The current lyric line at the last position tick.
    pub fn lyric_line(&self) -> Option<usize> {
        self.lyric_line
    }

    /// The file name looked for next to the now-playing song
    /// (`<stem>.lrc`), for the "no lyrics" screen.
    pub fn lyrics_file_hint(&self) -> Option<String> {
        self.now_playing().map(lyrics::lrc_name)
    }

    /// Up to `limit` upcoming tracks (rows of [`queue`](Self::queue)).
    pub fn up_next(&self, limit: usize) -> UpNext {
        self.queue.up_next(self.modes, limit)
    }

    /// Every row of [`queue`](Self::queue) in the order it plays
    /// ([`Queue::play_order`]).
    pub fn play_order(&self) -> Vec<u32> {
        self.queue.play_order(self.modes)
    }

    /// The user playlists, in display order.
    pub fn playlists(&self) -> &[UserList] {
        self.playlists.all()
    }

    /// The ids of the playlists the settings have a name for: those made
    /// here, and not each file that was found in the folder.
    pub fn named_playlists(&self) -> Vec<String> {
        let named = |id: &str| {
            let key = format!("{}{id}", playlists::KEY_NAME_PREFIX);
            self.settings.get(&key).is_some()
        };
        let ids = self.playlists().iter().map(|l| &l.key);
        ids.filter(|id| named(id)).cloned().collect()
    }

    /// A user playlist.
    pub fn playlist(&self, id: PlaylistId) -> Option<&UserList> {
        self.playlists.get(id)
    }

    /// The rows of a list (a user playlist or the history).
    pub fn list(&self, r: ListRef) -> Option<&Playlist> {
        match r {
            ListRef::History => Some(self.history.list()),
            ListRef::User(id) => self.playlists.get(id).map(|l| &l.list),
        }
    }

    /// The play history (most recent first) with play times.
    pub fn history(&self) -> &History {
        &self.history
    }

    /// For the bridge's tests.
    #[cfg(test)]
    pub(crate) fn history_mut(&mut self) -> &mut History {
        &mut self.history
    }

    /// Navigation state.
    pub fn nav(&self) -> &Nav {
        &self.nav
    }

    /// A tab's search text.
    pub fn search(&self, tab: Tab) -> &str {
        &self.search[tab.index()]
    }

    /// The Albums tab: album indices ([`Library::albums`]) in the
    /// `albums.sort` order, filtered by the tab's search.
    pub fn album_rows(&self) -> Vec<usize> {
        let order = self.library.sorted_albums(self.album_sort());
        let q = self.search(Tab::Albums);
        if q.trim().is_empty() {
            return order;
        }
        let hits: HashSet<usize> = self.library.search_albums(q).into_iter().collect();
        order.into_iter().filter(|a| hits.contains(a)).collect()
    }

    /// The Albums tab order.
    pub fn album_sort(&self) -> AlbumSort {
        album_sort_from_setting(self.settings.get_or(keys::ALBUM_SORT, "artist"))
    }

    /// The artists of the library.
    pub fn artists(&self) -> Rc<Artists> {
        let mut c = self.artists.borrow_mut();
        if c.0 != self.library.version() {
            *c = (self.library.version(), Rc::new(Artists::of(&self.library)));
        }
        Rc::clone(&c.1)
    }

    /// The Artists tab: indices into [`Artists::all`], filtered by the tab's
    /// search (every word must be in the name).
    pub fn artist_rows(&self) -> Vec<usize> {
        let q = text::fold_case(self.search(Tab::Artists));
        let all = self.artists();
        (0..all.all().len())
            .filter(|&i| q.split_whitespace().all(|w| all.all()[i].key.contains(w)))
            .collect()
    }

    /// An artist's page: their songs, filtered by the tab's search.
    pub fn artist_songs(&self, key: &str) -> Vec<usize> {
        let all = self.artists();
        let mut songs = all.find(key).map_or_else(Vec::new, |a| a.tracks.clone());
        let q = self.search(Tab::Artists);
        if !q.trim().is_empty() {
            let hits: HashSet<usize> = self.library.search_tracks(q).into_iter().collect();
            songs.retain(|t| hits.contains(t));
        }
        songs
    }

    /// The Songs tab: track indices ([`Library::tracks`]) A–Z by title
    /// (natural order; then artist, album), filtered by the tab's search.
    pub fn song_rows(&self) -> Rc<Vec<usize>> {
        let order = self.songs_az();
        let q = self.search(Tab::Songs);
        if q.trim().is_empty() {
            return order;
        }
        let hits: HashSet<usize> = self.library.search_tracks(q).into_iter().collect();
        Rc::new(order.iter().copied().filter(|t| hits.contains(t)).collect())
    }

    /// Every song in the order of the Songs tab, whatever its search.
    pub fn songs_az(&self) -> Rc<Vec<usize>> {
        let mut c = self.songs_order.borrow_mut();
        if c.0 != self.library.version() {
            let tracks = self.library.tracks();
            let keys: Vec<[Vec<u8>; 3]> = tracks
                .iter()
                .map(|t| [track_title(t), &t.artist, &t.album].map(text::natural_key))
                .collect();
            let mut order: Vec<usize> = (0..tracks.len()).collect();
            order.sort_by(|&a, &b| keys[a].cmp(&keys[b]).then(a.cmp(&b)));
            *c = (self.library.version(), Rc::new(order));
        }
        Rc::clone(&c.1)
    }

    /// Rows of a list matching its tab's search (Playlist tab for user
    /// playlists, History tab for the history), in order.
    pub fn list_rows(&self, r: ListRef) -> Vec<usize> {
        let tab = match r {
            ListRef::History => Tab::History,
            ListRef::User(_) => Tab::Playlist,
        };
        self.list(r)
            .map_or_else(Vec::new, |l| l.filter(self.search(tab)))
    }

    // ---- settings ----------------------------------------------------------

    /// The theme choice (`theme`).
    pub fn theme_mode(&self) -> ThemeMode {
        ThemeMode::from_setting(self.settings.get_or(keys::THEME, "system"))
    }

    /// Saves the theme choice (the skin button or Settings → Theme) and
    /// emits [`AppEvent::ThemeChanged`].
    pub fn set_theme_mode(&mut self, m: ThemeMode) {
        if self.settings.get(keys::THEME) == Some(m.as_setting().as_str()) {
            return;
        }
        self.settings.set(keys::THEME, &m.as_setting());
        let _ = self.settings.save();
        self.emit(AppEvent::ThemeChanged(m));
    }

    /// The language setting.
    pub fn language(&self) -> Language {
        Language::from_setting(self.settings.get_or(keys::LANGUAGE, ""))
    }

    /// The language in effect: Chinese UI?
    pub fn is_chinese(&self) -> bool {
        match self.language() {
            Language::Chinese => true,
            Language::English => false,
            Language::Auto => self.system_chinese,
        }
    }

    /// Saves the language (applies after a restart, as in the C++ app).
    pub fn set_language(&mut self, l: Language) {
        if self.language() == l && self.settings.has(keys::LANGUAGE) {
            return;
        }
        self.settings.set(keys::LANGUAGE, l.as_setting());
        let _ = self.settings.save();
        self.emit(AppEvent::SettingsChanged);
    }

    /// The close button keeps the music playing. (The setting's name is from
    /// when the tray was the only way, see [`Background`].)
    pub fn close_to_tray(&self) -> bool {
        self.settings.get_bool(keys::CLOSE_TO_TRAY, false)
    }

    /// Sets whether the close button keeps the music playing.
    pub fn set_close_to_tray(&mut self, on: bool) {
        // Saved also when it is the default: the user has chosen now, and
        // the close button need not ask any more.
        let changed = self.close_to_tray() != on;
        if !changed && self.close_chosen() {
            return;
        }
        self.settings.set_bool(keys::CLOSE_TO_TRAY, on);
        let _ = self.settings.save();
        if changed {
            self.emit(AppEvent::SettingsChanged);
        }
    }

    /// The user has said what the close button does (or an earlier version
    /// saved it).
    fn close_chosen(&self) -> bool {
        self.settings.has(keys::CLOSE_TO_TRAY)
    }

    /// The answer to "Keep playing in the background, or exit?"
    /// ([`CloseAction::Ask`]): saves it if the user wants it remembered, and
    /// says what to do now. (Nothing to go to any more, but the music was to
    /// be kept: exit is not what the user asked for, so nothing happens:
    /// `None`.)
    pub fn close_answered(&mut self, keep: bool, remember: bool) -> Option<CloseAction> {
        if remember {
            self.set_close_to_tray(keep);
        }
        if !keep {
            return Some(CloseAction::Quit);
        }
        let to = self.host.background()?;
        if to == Background::Tray {
            // The question named the tray: the hint would only repeat it.
            self.settings.set_bool(keys::TRAY_HINT_SHOWN, true);
            let _ = self.settings.save();
        }
        Some(CloseAction::Keep(to))
    }

    fn set_flag(&mut self, key: &str, default: bool, on: bool) {
        if self.settings.get_bool(key, default) == on {
            return;
        }
        self.settings.set_bool(key, on);
        let _ = self.settings.save();
        self.emit(AppEvent::SettingsChanged);
    }

    /// The main window is pinned: always on top.
    pub fn on_top(&self) -> bool {
        self.settings.get_bool(keys::ON_TOP, false)
    }

    /// The mini strip is always on top: by itself (the default) or because
    /// the app is pinned.
    pub fn mini_on_top(&self) -> bool {
        self.on_top() || self.settings.get_bool(keys::MINI_ON_TOP, true)
    }

    /// "Always on top", switched for the window on screen. The full window's
    /// pin holds for the strip too; switched off there, the strip goes back
    /// to its own setting. Switched off in mini mode, both let go.
    pub fn set_on_top(&mut self, on: bool) {
        if !self.nav.mini {
            self.set_flag(keys::ON_TOP, false, on);
            return;
        }
        self.set_flag(keys::MINI_ON_TOP, true, on);
        if !on {
            self.set_flag(keys::ON_TOP, false, false);
        }
    }

    /// "Stay over borderless full screen".
    pub fn over_borderless(&self) -> bool {
        self.settings.get_bool(keys::OVER_BORDERLESS, false)
    }

    /// Sets "Stay over borderless full screen".
    pub fn set_over_borderless(&mut self, on: bool) {
        self.set_flag(keys::OVER_BORDERLESS, false, on);
    }

    /// "Hide at the screen edge".
    pub fn edge_hide(&self) -> bool {
        self.settings.get_bool(keys::EDGE_HIDE, false)
    }

    /// Sets "Hide at the screen edge".
    pub fn set_edge_hide(&mut self, on: bool) {
        self.set_flag(keys::EDGE_HIDE, false, on);
    }

    /// "Play buttons in the menu bar" (macOS).
    pub fn menu_bar_buttons(&self) -> bool {
        self.settings.get_bool(keys::MENU_BAR_BUTTONS, true)
    }

    /// Sets "Play buttons in the menu bar".
    pub fn set_menu_bar_buttons(&mut self, on: bool) {
        self.set_flag(keys::MENU_BAR_BUTTONS, true, on);
    }

    /// "Song title in the menu bar" (macOS).
    pub fn menu_bar_title(&self) -> bool {
        self.settings.get_bool(keys::MENU_BAR_TITLE, true)
    }

    /// Sets "Song title in the menu bar".
    pub fn set_menu_bar_title(&mut self, on: bool) {
        self.set_flag(keys::MENU_BAR_TITLE, true, on);
    }

    /// "Show only in the tray", as the user chose it. It holds while there
    /// is a tray icon ([`has_tray_icon`](Self::has_tray_icon)).
    pub fn tray_only(&self) -> bool {
        self.settings.get_bool(keys::TRAY_ONLY, false)
    }

    /// Sets "Show only in the tray".
    pub fn set_tray_only(&mut self, on: bool) {
        self.set_flag(keys::TRAY_ONLY, false, on);
    }

    /// There is a tray icon now ([`Host::tray_icon`]).
    pub fn has_tray_icon(&self) -> bool {
        self.host.tray_icon()
    }

    /// "Jumping bars": as the user chose; else on, unless the system asks
    /// for less motion.
    pub fn bars(&self) -> bool {
        self.settings.get_bool(keys::BARS, !self.less_motion())
    }

    /// Sets "Jumping bars".
    pub fn set_bars(&mut self, on: bool) {
        self.set_flag(keys::BARS, !self.less_motion(), on);
    }

    /// "Artists tab" (off by default: an artist's page is there without it).
    pub fn artists_tab(&self) -> bool {
        self.settings.get_bool(keys::ARTISTS_TAB, false)
    }

    /// Sets "Artists tab".
    pub fn set_artists_tab(&mut self, on: bool) {
        self.set_flag(keys::ARTISTS_TAB, false, on);
        if !on && self.nav.tab == Tab::Artists && self.nav.artist.is_none() {
            self.set_tab(Tab::Albums);
        }
    }

    /// "Alt+J/K/L in any app" (off by default: other programs may want
    /// them).
    pub fn global_keys(&self) -> GlobalKeys {
        self.global_keys
    }

    /// Sets "Alt+J/K/L in any app".
    pub fn set_global_keys(&mut self, on: bool) {
        self.global_keys = self.host.global_keys(on);
        self.set_flag(keys::GLOBAL_KEYS, false, on);
        self.emit(AppEvent::SettingsChanged);
    }

    /// The platform can listen now: does so if it is switched on.
    pub fn start_global_keys(&mut self) {
        if self.settings.get_bool(keys::GLOBAL_KEYS, false) {
            self.global_keys = self.host.global_keys(true);
        }
    }

    /// "Side list" (off by default).
    pub fn side_list(&self) -> bool {
        self.settings.get_bool(keys::SIDE_LIST, false)
    }

    /// Sets "Side list".
    pub fn set_side_list(&mut self, on: bool) {
        self.set_flag(keys::SIDE_LIST, false, on);
    }

    /// The width the side list was dragged to.
    pub fn side_width(&self) -> Option<u32> {
        let w = self.settings.get_int(keys::SIDE_WIDTH, 0);
        u32::try_from(w).ok().filter(|&w| w > 0)
    }

    /// Sets that width (`None`: it goes with the window's).
    pub fn set_side_width(&mut self, w: Option<u32>) {
        if w == self.side_width() {
            return;
        }
        match w {
            Some(w) => self.settings.set_int(keys::SIDE_WIDTH, w as i32),
            None => self.settings.remove(keys::SIDE_WIDTH),
        }
        let _ = self.settings.save();
        self.emit(AppEvent::SettingsChanged);
    }

    /// The system asks for less motion.
    pub fn less_motion(&self) -> bool {
        self.settings.get_bool(keys::LESS_MOTION, self.less_motion)
    }

    /// The desktop told whether it wants less motion. Kept for the next
    /// start, which will know before it shows a window.
    pub fn set_less_motion(&mut self, on: bool) {
        self.set_flag(keys::LESS_MOTION, self.less_motion, on);
    }

    /// Moves the jumping bars `bars` on by `dt` seconds, towards what is
    /// heard now. Returns whether any is still up. The engine measures from
    /// the first call to [`end_spectrum`](Self::end_spectrum).
    pub fn update_spectrum(&self, bars: &mut Spectrum, dt: f32) -> bool {
        match &self.engine {
            Some(e) => {
                if !e.visual() {
                    e.set_visual(true);
                }
                e.update_spectrum(bars, dt)
            }
            None => bars.update(&[], 48_000.0, dt),
        }
    }

    /// Whether the engine measures for the bars now.
    #[cfg(test)]
    pub(crate) fn measures_spectrum(&self) -> bool {
        self.engine.as_ref().is_some_and(AudioEngine::visual)
    }

    /// Nobody looks at the bars: the engine need not measure anything.
    pub fn end_spectrum(&self) {
        if let Some(e) = &self.engine {
            e.set_visual(false);
        }
    }

    /// "Same loudness for every song".
    pub fn same_loudness(&self) -> bool {
        self.settings.get_bool(keys::SAME_LOUDNESS, true)
    }

    /// Sets "Same loudness for every song". The song playing glides there.
    pub fn set_same_loudness(&mut self, on: bool) {
        self.set_flag(keys::SAME_LOUDNESS, true, on);
        self.loudness.set_on(on);
        self.loudness_version = None;
        self.measure_queue();
        self.measure_library();
    }

    /// Songs about to play are measured before all others.
    fn measure_queue(&self) {
        let Some(current) = self.queue.current().filter(|_| self.same_loudness()) else {
            return;
        };
        let list = self.queue.list();
        let mut songs = vec![loudness::Song::of(current)];
        let ahead = self.queue.up_next(self.modes, loudness::AHEAD);
        songs.extend(ahead.rows.iter().map(|&row| loudness::Song::of(&list[row])));
        // Songs of an album played in its order are equally loud together.
        // Shuffled, each is a song like any other.
        let albums = if self.modes.shuffle {
            Vec::new()
        } else {
            let order = self.queue.play_order(self.modes);
            let row = list.index_of(self.queue.current_id());
            let next = row.into_iter().chain(ahead.rows.iter().copied());
            let mut place = vec![usize::MAX; list.len()];
            for (at, &row) in order.iter().enumerate() {
                place[row as usize] = at;
            }
            let places = next.map(|row| place[row]);
            let song = |at: usize| &list[order[at] as usize];
            loudness::albums(&self.library, order.len(), song, places)
        };
        self.loudness
            .playing(songs, self.queue.current_id(), albums);
    }

    /// The library as the scan has left it, to measure what is new in it.
    fn measure_library(&mut self) {
        let version = Some(self.library.version());
        if !self.library.progress().finished
            || !self.same_loudness()
            || self.loudness_version == version
        {
            return;
        }
        self.loudness_version = version;
        let tracks = self.library.tracks().iter().enumerate();
        let songs = tracks.map(|(i, t)| (t, self.library.mtime(i)));
        self.loudness.library(songs, self.library.folders());
    }

    /// "Resume where I left off".
    pub fn resume_on_start(&self) -> bool {
        self.settings.get_bool(keys::RESUME, true)
    }

    /// Sets "Resume where I left off".
    pub fn set_resume_on_start(&mut self, on: bool) {
        if self.resume_on_start() == on {
            return;
        }
        self.settings.set_bool(keys::RESUME, on);
        let _ = self.settings.save();
        self.emit(AppEvent::SettingsChanged);
    }

    /// Sets the Albums tab order (`albums.sort`).
    pub fn set_album_sort(&mut self, s: AlbumSort) {
        if self.album_sort() == s {
            return;
        }
        self.settings.set(keys::ALBUM_SORT, album_sort_setting(s));
        let _ = self.settings.save();
        self.emit(AppEvent::LibraryChanged);
        self.emit(AppEvent::SettingsChanged);
    }

    /// How the window can go and the music stay, now ([`Host::background`]).
    pub fn background(&self) -> Option<Background> {
        self.host.background()
    }

    /// What the close button does.
    pub fn close_action(&self) -> CloseAction {
        if self.retired {
            return CloseAction::Quit;
        }
        match self.host.background() {
            Some(to) if self.close_to_tray() => CloseAction::Keep(to),
            Some(_) if !self.close_chosen() => CloseAction::Ask,
            _ => CloseAction::Quit,
        }
    }

    /// The folder a file dialog should open in (`shell.last_dir.*`), if it
    /// still exists.
    pub fn dialog_dir(&self, kind: DialogKind) -> Option<String> {
        self.settings
            .get(kind.key())
            .filter(|d| !d.is_empty() && paths::is_dir(d))
            .map(str::to_owned)
    }

    /// Remembers the folder of a file the user picked in a dialog of
    /// `kind` (for [`DialogKind::Folder`], pass the picked folder: its
    /// parent is remembered so the next dialog shows its siblings).
    pub fn remember_dialog_path(&mut self, kind: DialogKind, picked: &str) {
        let dir = paths::parent(picked);
        if !dir.is_empty() {
            self.settings.set(kind.key(), dir);
        }
    }

    // ---- library ----------------------------------------------------------

    /// The music folders.
    pub fn folders(&self) -> &[String] {
        self.library.folders()
    }

    fn save_folders(&mut self) {
        let joined = playlists::join_folders(self.library.folders());
        self.settings.set(keys::FOLDERS, &joined);
        let _ = self.settings.save();
    }

    /// Adds a music folder and rescans. False if it is already listed.
    pub fn add_music_folder(&mut self, dir: &str) -> bool {
        let dir = paths::absolute(dir);
        if dir.is_empty()
            || self
                .library
                .folders()
                .iter()
                .any(|d| paths::same_path(d, &dir))
        {
            return false;
        }
        let mut f = self.library.folders().to_vec();
        f.push(dir);
        self.library.set_folders(f);
        self.save_folders();
        self.rescan();
        self.emit(AppEvent::SettingsChanged);
        true
    }

    /// Removes the `index`-th music folder and rescans.
    pub fn remove_music_folder(&mut self, index: usize) -> bool {
        let mut f = self.library.folders().to_vec();
        if index >= f.len() {
            return false;
        }
        f.remove(index);
        self.library.set_folders(f);
        self.save_folders();
        self.rescan();
        self.emit(AppEvent::SettingsChanged);
        true
    }

    /// (Re)starts the background scan (incremental through the tag cache).
    pub fn rescan(&mut self) {
        if self.quitting {
            return;
        }
        self.scan_saved = false;
        let ib = Arc::clone(&self.inbox);
        self.library.start_scan(
            Some(Arc::clone(&self.tag_cache)),
            Some(Box::new(move || ib.wake(Wake::Library))),
        );
        self.emit(AppEvent::ScanProgress(self.scan_status()));
    }

    fn on_library_results(&mut self) {
        if self.library.apply_scan_results() {
            self.emit(AppEvent::LibraryChanged);
            // (Which songs are one album is up to the library.)
            self.measure_queue();
            self.refresh_shell();
        }
        self.emit(AppEvent::ScanProgress(self.scan_status()));
        // `finished` is set before the scanner publishes its last chunk (the
        // removal of vanished files), which wakes us once more; its running
        // flag may still be set on the last wake. So: once finished, save
        // the index whenever it changed since it was last written.
        if self.library.progress().finished {
            if self.library.version() != self.index_saved_version
                && self
                    .library
                    .save_index(&paths::join(&self.data_dir, INDEX_FILE_NAME))
                    .is_ok()
            {
                self.index_saved_version = self.library.version();
            }
            if !self.scan_saved {
                self.scan_saved = true;
                let _ = self.tag_cache.save();
            }
            self.measure_library();
        }
    }

    fn enrich(&self, entries: &[PlaylistEntry]) -> Vec<TrackInfo> {
        entries
            .iter()
            .map(|e| {
                self.library
                    .find_track(&e.path, if e.cue { e.start } else { 0.0 })
                    .map_or_else(|| e.to_track(), |i| self.library.tracks()[i].clone())
            })
            .collect()
    }

    fn enqueue_unloaded(&self, p: &Playlist, from_row: usize) {
        let jobs: Vec<Job> = p.items()[from_row.min(p.len())..]
            .iter()
            .filter(|t| t.state == TrackState::Unloaded)
            .map(|t| Job {
                id: t.id,
                path: t.path.clone(),
            })
            .collect();
        if !jobs.is_empty() {
            self.tag_loader.enqueue(jobs);
        }
    }

    fn on_tags(&mut self) {
        let results = self.tag_loader.take_results();
        if results.is_empty() {
            return;
        }
        let cur = self.queue.current_id();
        let mut queue_changed = false;
        let mut current_changed = false;
        let mut history_changed = false;
        let mut lists_changed: Vec<PlaylistId> = Vec::new();
        for r in &results {
            if apply_tag_result(self.queue.list_mut(), r) {
                queue_changed = true;
                current_changed |= r.id == cur;
            }
            if apply_tag_result(self.history.list_mut(), r) {
                history_changed = true;
            }
            for l in self.playlists.lists_mut() {
                if apply_tag_result(&mut l.list, r) && !lists_changed.contains(&l.id) {
                    lists_changed.push(l.id);
                }
            }
        }
        // Tags are not edits: these lists need no saving for them.
        if queue_changed {
            self.emit(AppEvent::QueueChanged);
        }
        if history_changed {
            self.emit(AppEvent::PlaylistContent(ListRef::History));
        }
        for id in lists_changed {
            self.emit(AppEvent::PlaylistContent(ListRef::User(id)));
        }
        if current_changed {
            self.update_upcoming();
            self.emit(AppEvent::TrackChanged);
            self.refresh_shell();
        } else if queue_changed {
            self.measure_queue(); // (their albums)
        }
    }

    // ---- queue and playback -------------------------------------------------

    fn update_upcoming(&self) {
        let cur = self.queue.current_id();
        let next = if cur != 0 && self.sleep != Some(Sleep::SongEnd) {
            self.queue.next_auto(self.modes)
        } else {
            None
        };
        let track = next
            .and_then(|id| self.queue.list().find(id))
            .map(to_engine);
        *lock(&self.inbox.upcoming) = Upcoming { after: cur, track };
        self.measure_queue();
    }

    fn announce_track(&mut self) {
        let id = self.queue.current_id();
        if id == self.announced_id {
            return;
        }
        self.announced_id = id;
        self.lyrics = None;
        self.lyric_line = None;
        self.lyrics_gen += 1;
        let gen = self.lyrics_gen;
        match self.queue.current().cloned() {
            Some(track) => {
                self.lyrics_loading = true;
                let ib = Arc::clone(&self.inbox);
                let spawned =
                    std::thread::Builder::new()
                        .name("wp-lyrics".into())
                        .spawn(move || {
                            let l = std::panic::catch_unwind(|| lyrics::load_for(&track))
                                .ok()
                                .flatten();
                            ib.post_lyrics(gen, l);
                        });
                if spawned.is_err() {
                    self.lyrics_loading = false;
                }
            }
            None => self.lyrics_loading = false,
        }
        self.emit(AppEvent::TrackChanged);
        self.emit(AppEvent::LyricsChanged);
        self.emit(AppEvent::QueueChanged);
        self.refresh_shell();
    }

    fn on_lyrics(&mut self) {
        let Some((gen, l)) = lock(&self.inbox.lyrics).take() else {
            return;
        };
        if gen != self.lyrics_gen {
            return; // a newer track is loading
        }
        self.lyrics_loading = false;
        self.lyrics = l.map(Rc::new);
        self.lyric_line = self
            .lyrics
            .as_ref()
            .and_then(|l| l.line_at(self.position()));
        self.emit(AppEvent::LyricsChanged);
        self.emit(AppEvent::LyricLine(self.lyric_line));
    }

    /// There is nothing to play with (the engine did not start).
    fn no_engine(&mut self) {
        self.no_sound = true;
        let msg = self.engine_error.clone().unwrap_or_default();
        self.emit(AppEvent::DeviceError(msg));
    }

    /// Playing was tried and there was no working sound device: the player
    /// waits, paused, until it is told to play again.
    pub fn no_sound(&self) -> bool {
        self.no_sound && self.state() != PlayState::Playing
    }

    fn play_id(&mut self, id: u64, offset: f64) {
        let Some(t) = self.queue.list().find(id).map(to_engine) else {
            return;
        };
        self.queue.set_current(id);
        self.resume = None;
        self.update_upcoming(); // before play(): the decode thread may ask at once
        self.engine_failed = 0;
        match &self.engine {
            Some(e) => {
                self.engine_awaited = id;
                e.play(t, offset);
            }
            None => self.no_engine(),
        }
        self.announce_track();
        self.state_changed();
    }

    /// Replaces the queue with `tracks` and plays `tracks[index]`.
    pub fn play_tracks(&mut self, tracks: &[TrackInfo], index: usize, source: QueueSource) {
        if tracks.is_empty() {
            return;
        }
        let index = index.min(tracks.len() - 1);
        if source != QueueSource::List(ListRef::History) {
            self.release_history();
        }
        self.queue.replace(tracks, source);
        let id = self.queue.list()[index].id;
        self.enqueue_unloaded(self.queue.list(), 0);
        self.emit(AppEvent::QueueChanged);
        self.play_id(id, 0.0);
    }

    /// Plays a library album from its first track (`shuffle`: in a random
    /// order). False if the album is unknown.
    pub fn play_album(&mut self, key: &str, shuffle: bool) -> bool {
        let Some(a) = self.library.find_album(key) else {
            return false;
        };
        let mut tracks: Vec<TrackInfo> = self.library.albums()[a]
            .tracks
            .iter()
            .map(|&i| self.library.tracks()[i].clone())
            .collect();
        if shuffle {
            let mut p = Playlist::new("");
            p.add_tracks(&tracks, None);
            p.sort(SortKey::Random, false);
            tracks = p.items().to_vec();
        }
        self.play_tracks(&tracks, 0, QueueSource::Album(key.to_owned()));
        true
    }

    /// Plays a library album starting at its `pos`-th track.
    pub fn play_album_from(&mut self, key: &str, pos: usize) -> bool {
        let Some(a) = self.library.find_album(key) else {
            return false;
        };
        let tracks: Vec<TrackInfo> = self.library.albums()[a]
            .tracks
            .iter()
            .map(|&i| self.library.tracks()[i].clone())
            .collect();
        self.play_tracks(&tracks, pos, QueueSource::Album(key.to_owned()));
        true
    }

    /// Plays library tracks (indices into [`Library::tracks`], e.g. the
    /// Songs tab's [`song_rows`](Self::song_rows)) from `start`, as the
    /// Songs source.
    pub fn play_library_tracks(&mut self, track_indices: &[usize], start: usize) {
        let tracks: Vec<TrackInfo> = track_indices
            .iter()
            .filter_map(|&i| self.library.tracks().get(i).cloned())
            .collect();
        self.play_tracks(&tracks, start, QueueSource::Songs);
    }

    /// Plays rows of a list (a user playlist or the history) from the
    /// `start`-th of `rows` (rows = the visible rows, e.g. after a search).
    pub fn play_list_rows(&mut self, list: ListRef, rows: &[usize], start: usize) {
        let Some(l) = self.list(list) else {
            return;
        };
        let tracks: Vec<TrackInfo> = rows.iter().filter_map(|&r| l.get(r).cloned()).collect();
        if list == ListRef::History && !tracks.is_empty() {
            self.history.hold(rows.iter().copied());
        }
        self.play_tracks(&tracks, start, QueueSource::List(list));
    }

    /// Nothing plays from the history any more: its rows may move.
    pub(crate) fn release_history(&mut self) {
        if !self.history.release() {
            return;
        }
        // Its rows are copies with their own ids: if a track started before
        // its tags were read, read them for the copy too.
        self.tag_loader.enqueue(unloaded_jobs(self.history.list()));
        self.emit(AppEvent::PlaylistContent(ListRef::History));
    }

    /// "Play next": `tracks` play right after the current one, in order,
    /// before anything else (in Shuffle too).
    pub fn play_next(&mut self, tracks: &[TrackInfo]) {
        if tracks.is_empty() {
            return;
        }
        let was_empty = self.queue.list().is_empty();
        let ids = self.queue.play_next(tracks);
        if was_empty {
            self.release_history();
            self.queue.set_source(QueueSource::Files);
        }
        let first = self.queue.list().index_of(ids[0]).unwrap_or(0);
        self.enqueue_unloaded(self.queue.list(), first);
        self.update_upcoming();
        self.emit(AppEvent::QueueChanged);
    }

    /// Plays the `index`-th Up next item now.
    pub fn up_next_play(&mut self, index: usize) {
        let un = self.queue.up_next(self.modes, index + 1);
        if let Some(&row) = un.rows.get(index) {
            let id = self.queue.list()[row].id;
            self.play_id(id, 0.0);
        }
    }

    /// Plays the queue's row with this id now; the queue stays as it is.
    pub fn play_queued(&mut self, id: u64) {
        self.play_id(id, 0.0);
    }

    /// Removes the `index`-th Up next item from the queue.
    pub fn up_next_remove(&mut self, index: usize) {
        if self.queue.remove_up_next(self.modes, index) {
            self.update_upcoming();
            self.emit(AppEvent::QueueChanged);
        }
    }

    /// Moves the Up next item at `from` to position `to`.
    pub fn up_next_move(&mut self, from: usize, to: usize) {
        if self.queue.move_up_next(self.modes, from, to) {
            self.update_upcoming();
            self.emit(AppEvent::QueueChanged);
        }
    }

    /// Play / pause; from Stopped plays the current track, else the queue's
    /// first, else the whole library.
    pub fn play_pause(&mut self) {
        if self.resume.is_some() {
            let pos = self.position();
            let id = self.queue.current_id();
            self.play_id(id, pos);
            return;
        }
        let Some(e) = &self.engine else {
            return self.no_engine();
        };
        match e.state() {
            PlayState::Playing => e.pause(),
            PlayState::Paused => e.resume(),
            PlayState::Stopped => {
                if self.now_playing().is_some() {
                    let id = self.queue.current_id();
                    self.play_id(id, 0.0);
                } else if let Some(first) = self.queue.list().get(0).map(|t| t.id) {
                    self.play_id(first, 0.0);
                } else if !self.library.tracks().is_empty() {
                    let all = self.library.tracks().to_vec();
                    self.play_tracks(&all, 0, QueueSource::Songs);
                }
                return;
            }
        }
        self.state_changed();
    }

    /// Stops (the current track stays selected).
    pub fn stop(&mut self) {
        // (`engine_awaited` stays: a start sent before the last `play()` may
        // still be on its way and must not change the selection.)
        self.resume = None;
        if let Some(e) = &self.engine {
            e.stop();
        }
        self.state_changed();
    }

    /// The user's Next.
    pub fn next(&mut self) {
        if self.queue.list().is_empty() {
            return;
        }
        match self.queue.advance(self.modes, true) {
            Some(id) => self.play_id(id, 0.0),
            None => self.stop(),
        }
    }

    /// The user's Previous (restarts the track when more than 3 s in).
    pub fn prev(&mut self) {
        if self.queue.list().is_empty() {
            return;
        }
        if self.position() > PREV_RESTART_SECONDS {
            self.seek(0.0);
            return;
        }
        match self.queue.previous(self.modes) {
            Some(id) => self.play_id(id, 0.0),
            None => self.seek(0.0),
        }
    }

    /// Seeks (clamped to the track). While stopped or resumed, remembers
    /// the position and starts there on Play.
    pub fn seek(&mut self, seconds: f64) {
        if self.now_playing().is_none() {
            return;
        }
        let mut s = if seconds.is_finite() {
            seconds.max(0.0)
        } else {
            0.0
        };
        let d = self.duration();
        if d > 0.0 {
            s = s.min(d);
        }
        let stopped = self
            .engine
            .as_ref()
            .is_none_or(|e| e.state() == PlayState::Stopped);
        if self.resume.is_some() || stopped {
            self.resume = Some(s);
        } else if let Some(e) = &self.engine {
            e.seek(s);
        }
        self.state_changed();
    }

    /// Seeks relative to the position.
    pub fn seek_by(&mut self, delta: f64) {
        if self.now_playing().is_some() {
            self.seek(self.position() + delta);
        }
    }

    /// Sets the volume (unmutes when raised above 0).
    pub fn set_volume(&mut self, v: f32) {
        if !v.is_finite() {
            return;
        }
        let v = v.clamp(0.0, 1.0);
        if let Some(e) = &self.engine {
            e.set_volume(v);
        }
        self.settings
            .set_double(keys::VOLUME, (f64::from(v) * 1000.0).round() / 1000.0);
        if v > 0.0 && self.muted() {
            if let Some(e) = &self.engine {
                e.set_muted(false);
            }
            self.settings.set_bool(keys::MUTED, false);
        }
        self.emit(AppEvent::VolumeChanged);
    }

    /// Mutes / unmutes (the level is kept).
    pub fn set_muted(&mut self, m: bool) {
        if let Some(e) = &self.engine {
            e.set_muted(m);
        }
        self.settings.set_bool(keys::MUTED, m);
        self.emit(AppEvent::VolumeChanged);
    }

    /// Sets Shuffle and Repeat (saved as `playback.mode` + the toggles).
    pub fn set_modes(&mut self, m: PlayModes) {
        if m == self.modes {
            return;
        }
        let shuffle_on = m.shuffle && !self.modes.shuffle;
        self.modes = m;
        m.save(&mut self.settings);
        if shuffle_on {
            // A fresh cycle that starts after the current track.
            self.queue.list_mut().reshuffle();
        }
        self.update_upcoming();
        self.emit(AppEvent::ModesChanged(m));
        self.emit(AppEvent::QueueChanged);
    }

    /// The Shuffle toggle.
    pub fn set_shuffle(&mut self, on: bool) {
        self.set_modes(PlayModes {
            shuffle: on,
            ..self.modes
        });
    }

    /// The Repeat toggle.
    pub fn set_repeat(&mut self, r: Repeat) {
        self.set_modes(PlayModes {
            repeat: r,
            ..self.modes
        });
    }

    /// Files from Explorer, the command line, a second instance or the Open
    /// dialog: expanded (folders, playlists, CUE sheets) and played as a
    /// Files queue.
    pub fn open_paths<S: AsRef<str>>(&mut self, paths_in: &[S]) {
        if self.retired {
            return;
        }
        if paths_in.is_empty() {
            return;
        }
        let entries = playlist_io::expand_paths(paths_in);
        if entries.is_empty() {
            return;
        }
        let tracks = self.enrich(&entries);
        self.play_tracks(&tracks, 0, QueueSource::Files);
    }

    fn on_engine_event(&mut self, e: EngineEvent) {
        match e {
            EngineEvent::TrackStarted { id } => {
                if self.engine_awaited != 0 && self.engine_awaited != id {
                    return; // sent before the user skipped on
                }
                let asked_for = self.engine_awaited == id;
                self.engine_awaited = 0;
                self.engine_last = id;
                self.sleep_undone = false;
                if self.engine_failed == id {
                    self.engine_failed = 0; // it plays this time
                }
                if !asked_for {
                    self.sleep_at_next_song();
                }
                if self.queue.list().find(id).is_some() {
                    self.resume = None;
                    if id != self.queue.current_id() {
                        self.queue.set_current(id);
                    }
                    self.update_upcoming();
                    self.announce_track();
                    self.arm_track_notice();
                    if let Some(t) = self.queue.list().find(id).cloned() {
                        if self.history.record(&t, unix_now()) {
                            // The history row is a copy with its own id: if
                            // the track started before its tags were read,
                            // read them for the copy too.
                            if let Some(top) = self
                                .history
                                .list()
                                .get(0)
                                .filter(|t| t.state == TrackState::Unloaded)
                            {
                                self.tag_loader.enqueue([Job {
                                    id: top.id,
                                    path: top.path.clone(),
                                }]);
                            }
                        }
                        // Also when the rows are as before: the time and the
                        // number of plays are not.
                        self.emit(AppEvent::PlaylistContent(ListRef::History));
                        self.arm_save();
                    }
                }
                self.state_changed();
            }
            EngineEvent::TrackFailed { id, message } => {
                self.engine_last = id;
                self.engine_failed = id;
                if self.engine_awaited == id {
                    self.engine_awaited = 0; // the engine moves on by itself
                }
                if let Some(t) = self.queue.list().find(id) {
                    let path = t.path.clone();
                    self.queue.list_mut().set_state(id, TrackState::Unplayable);
                    // The tracks after a failing current one are computed
                    // after it.
                    self.update_upcoming();
                    self.emit(AppEvent::QueueChanged);
                    self.emit(AppEvent::TrackFailed { path, message });
                }
            }
            EngineEvent::PlaybackFinished => {
                let stalled = self.inbox.stalled_after.swap(0, Ordering::SeqCst);
                let stopped = self
                    .engine
                    .as_ref()
                    .is_some_and(|e| e.state() == PlayState::Stopped);
                if stopped {
                    self.engine_awaited = 0;
                    if self.sleep_at_end() {
                        return;
                    }
                    let undone = std::mem::take(&mut self.sleep_undone);
                    let from = self
                        .continue_from(stalled)
                        .or_else(|| undone.then(|| self.queue.current_id()));
                    if let Some(from) = from {
                        self.queue.set_current(from);
                        if let Some(nx) = self.queue.advance(self.modes, false) {
                            // (The same song again: only if it was played.)
                            if nx != from || undone {
                                self.play_id(nx, 0.0);
                                return;
                            }
                        }
                    }
                    self.release_history();
                }
                self.update_upcoming();
                self.state_changed();
            }
            EngineEvent::StateChanged { state, .. } => {
                if state == PlayState::Playing {
                    self.no_sound = false;
                }
                self.state_changed();
            }
            EngineEvent::DeviceError { message, silent } => {
                self.no_sound |= silent;
                self.emit(AppEvent::DeviceError(message));
                self.state_changed();
            }
        }
    }

    /// The engine stopped by itself: the queue row automatic advance should
    /// continue from, if playback ended early. `stalled` is the row the
    /// engine asked to follow when the UI thread had not caught up yet.
    ///
    /// * The engine got ahead (short or failing rows): continue after the
    ///   row it finished. A stale answer (the engine played on since) is
    ///   ignored. The row it finished may have failed before the current
    ///   one was even heard (a very short track followed by a file that
    ///   cannot be played): its failure is the newest one, not the newest
    ///   event.
    /// * That row was removed from the queue after the engine had already
    ///   taken it as the gapless next one: continue after the current row.
    /// * The current row failed: Repeat one asks the engine for that same
    ///   row again until it gives up; continue after it.
    fn continue_from(&self, stalled: u64) -> Option<u64> {
        let cur = self.queue.current_id();
        if stalled != 0 && (stalled == self.engine_last || stalled == self.engine_failed) {
            if self.queue.list().find(stalled).is_some() {
                return Some(stalled);
            }
            return (cur != 0).then_some(cur);
        }
        self.queue
            .current()
            // (The tags of a song that failed may be read after that: then it
            // is not marked `Unplayable` any more.)
            .filter(|t| {
                t.id == self.engine_last
                    && (t.state == TrackState::Unplayable || t.id == self.engine_failed)
            })
            .map(|t| t.id)
    }

    // ---- playlists --------------------------------------------------------

    fn arm_save(&mut self) {
        if self.quitting {
            return;
        }
        // Restarts the delay.
        self.host
            .set_timer(Timer::SavePlaylists, Some(SAVE_DELAY_MS));
        self.save_timer = true;
    }

    fn save_lists(&mut self) {
        if self.save_timer {
            self.host.set_timer(Timer::SavePlaylists, None);
            self.save_timer = false;
        }
        let _ = self.history.save();
        let _ = self.playlists.save_dirty();
    }

    fn list_changed(&mut self, r: ListRef) {
        self.arm_save();
        self.emit(AppEvent::PlaylistContent(r));
        if let ListRef::User(_) = r {
            self.emit(AppEvent::PlaylistsChanged); // song counts
        }
    }

    fn default_playlist_name(&self) -> &'static str {
        if self.is_chinese() {
            "新建歌单"
        } else {
            "New playlist"
        }
    }

    /// Creates an empty playlist (an empty name becomes "New playlist").
    pub fn create_playlist(&mut self, name: &str) -> PlaylistId {
        let n = text::trim(name);
        let n = if n.is_empty() {
            self.default_playlist_name()
        } else {
            n
        }
        .to_owned();
        let id = self.playlists.create(&n, &mut self.settings);
        let _ = self.settings.save();
        self.emit(AppEvent::PlaylistsChanged);
        id
    }

    /// Renames a playlist. False if the name is empty or unchanged.
    pub fn rename_playlist(&mut self, id: PlaylistId, name: &str) -> bool {
        let n = text::trim(name).to_owned();
        if n.is_empty() || !self.playlists.rename(id, &n, &mut self.settings) {
            return false;
        }
        let _ = self.settings.save();
        self.emit(AppEvent::PlaylistsChanged);
        if self.queue.source() == &QueueSource::List(ListRef::User(id)) {
            self.emit(AppEvent::QueueChanged);
        }
        true
    }

    /// Sets how a playlist is shown.
    pub fn set_playlist_view(&mut self, id: PlaylistId, view: PlaylistView) {
        if self.playlists.set_view(id, view, &mut self.settings) {
            let _ = self.settings.save();
            self.emit(AppEvent::PlaylistsChanged);
            self.emit(AppEvent::PlaylistContent(ListRef::User(id)));
        }
    }

    /// Deletes a playlist and its file (the UI asks first when it is not
    /// empty). The queue keeps playing; its source becomes Files.
    pub fn delete_playlist(&mut self, id: PlaylistId) -> bool {
        if !self.playlists.delete(id, &mut self.settings) {
            return false;
        }
        let _ = self.settings.save();
        if self.queue.source() == &QueueSource::List(ListRef::User(id)) {
            self.queue.set_source(QueueSource::Files);
            self.emit(AppEvent::QueueChanged);
        }
        if self.nav.playlist == Some(id) {
            self.nav.playlist = self.playlists.at(0).map(|l| l.id);
            self.search[Tab::Playlist.index()].clear();
            self.emit(AppEvent::NavChanged);
        }
        self.emit(AppEvent::PlaylistsChanged);
        true
    }

    /// Moves a playlist to display position `to`.
    pub fn move_playlist(&mut self, id: PlaylistId, to: usize) -> bool {
        if !self.playlists.reorder(id, to, &mut self.settings) {
            return false;
        }
        let _ = self.settings.save();
        self.emit(AppEvent::PlaylistsChanged);
        true
    }

    /// Appends copies of `tracks` to a playlist ("Add to playlist").
    pub fn add_to_playlist(&mut self, id: PlaylistId, tracks: &[TrackInfo]) -> bool {
        if tracks.is_empty() {
            return false;
        }
        let Some(l) = self.playlists.get_mut(id) else {
            return false;
        };
        let Some(first) = l.list.add_tracks(tracks, None) else {
            return false;
        };
        if let Some(l) = self.playlists.get(id) {
            self.enqueue_unloaded(&l.list, first);
        }
        self.list_changed(ListRef::User(id));
        true
    }

    /// Creates a playlist named `name` holding `tracks` (an empty name: the
    /// album's name when all tracks share one, else "New playlist").
    pub fn new_playlist_with(&mut self, name: &str, tracks: &[TrackInfo]) -> PlaylistId {
        let mut n = text::trim(name).to_owned();
        if n.is_empty() {
            if let Some(first) = tracks.first() {
                if tracks.iter().all(|t| t.album == first.album) {
                    n = first.album.clone();
                }
            }
        }
        let id = self.create_playlist(&n);
        self.add_to_playlist(id, tracks);
        id
    }

    /// Removes rows from a user playlist or the history.
    pub fn remove_rows(&mut self, list: ListRef, rows: &[usize]) -> bool {
        let changed = match list {
            ListRef::History => self.history.remove(rows),
            ListRef::User(id) => match self.playlists.get_mut(id) {
                Some(l) => {
                    let valid: Vec<usize> =
                        rows.iter().copied().filter(|&r| r < l.list.len()).collect();
                    if !valid.is_empty() {
                        l.list.remove(&valid);
                    }
                    !valid.is_empty()
                }
                None => false,
            },
        };
        if changed {
            self.list_changed(list);
        }
        changed
    }

    /// Drag reorder: moves `rows` of a playlist so they start before row
    /// `to` (`len` = the end).
    pub fn move_rows(&mut self, id: PlaylistId, rows: &[usize], to: usize) -> bool {
        let Some(l) = self.playlists.get_mut(id) else {
            return false;
        };
        let before = l.list.version();
        l.list.move_rows(rows, to);
        if l.list.version() == before {
            return false;
        }
        self.list_changed(ListRef::User(id));
        true
    }

    /// Makes this the playlist's own order: `order` names each of its rows
    /// once. False if it is that already.
    pub fn set_playlist_order(&mut self, id: PlaylistId, order: &[usize]) -> bool {
        let Some(l) = self.playlists.get_mut(id) else {
            return false;
        };
        if !l.list.reorder(order) {
            return false;
        }
        self.list_changed(ListRef::User(id));
        true
    }

    /// Empties the history.
    pub fn clear_history(&mut self) {
        if self.history.clear() {
            self.list_changed(ListRef::History);
        }
    }

    /// Imports a `.m3u` / `.m3u8` (or `.pls` / `.cue`) as a new playlist
    /// named after the file, and shows it.
    pub fn import_playlist(&mut self, file: &str) -> Result<PlaylistId, PlaylistError> {
        let entries = playlist_io::load_playlist_file(file)?;
        self.remember_dialog_path(DialogKind::Playlist, file);
        let tracks = self.enrich(&entries);
        let id = self.create_playlist(paths::stem(file));
        if !tracks.is_empty() {
            self.add_to_playlist(id, &tracks);
        }
        self.show_playlist(id);
        Ok(id)
    }

    /// Imports each of these files ([`import_playlist`](Self::import_playlist)),
    /// by name, and shows the first of the new playlists. Returns what to
    /// tell the user about those that could not be read.
    pub fn import_playlists(&mut self, files: &[String]) -> Option<String> {
        let mut files: Vec<&String> = files.iter().collect();
        files.sort_by(|a, b| text::natural_compare(a, b));
        let mut shown = None;
        let mut failed = Vec::new();
        for f in &files {
            match self.import_playlist(f) {
                Ok(id) => shown = shown.or(Some(id)),
                Err(e) => failed.push((paths::filename(f), e)),
            }
        }
        if let Some(id) = shown {
            self.show_playlist(id);
        }
        let zh = self.is_chinese();
        let head = match (failed.len(), zh) {
            (0, _) => return None,
            (_, true) => "无法读取歌单：",
            (1, _) => "Could not read the playlist:",
            _ => "Could not read these playlists:",
        };
        let mut out = head.to_owned();
        const NAMED: usize = 8;
        for (name, e) in failed.iter().take(NAMED) {
            out.push_str(&format!("\n{name}: {e}"));
        }
        if failed.len() > NAMED {
            out.push_str("\n…");
        }
        Some(out)
    }

    /// Exports a playlist as UTF-8 `.m3u8` with paths relative to the file.
    pub fn export_playlist(&mut self, id: PlaylistId, file: &str) -> Result<(), PlaylistError> {
        let Some(l) = self.playlists.get(id) else {
            return Err(PlaylistError::InvalidPath);
        };
        playlist_io::save_m3u8(file, l.list.items(), true)?;
        self.remember_dialog_path(DialogKind::Playlist, file);
        Ok(())
    }

    // ---- navigation ---------------------------------------------------------

    /// Shows a tab (closes the Lyrics view and the album page).
    pub fn set_tab(&mut self, tab: Tab) {
        let page = self.nav.album.is_some() || self.nav.artist.is_some();
        if self.nav.tab == tab && !self.nav.lyrics && !page {
            return;
        }
        self.nav.tab = tab;
        self.nav.lyrics = false;
        self.nav.album = None;
        self.nav.artist = None;
        self.emit(AppEvent::NavChanged);
    }

    /// Opens an album page on the Albums tab.
    pub fn open_album(&mut self, key: &str) {
        self.nav.tab = Tab::Albums;
        self.nav.lyrics = false;
        self.nav.album = Some(key.to_owned());
        self.nav.artist = None;
        self.emit(AppEvent::NavChanged);
    }

    /// Opens an artist's page on the Artists tab.
    pub fn open_artist(&mut self, key: &str) {
        if self.nav.tab != Tab::Artists {
            self.before_artist = self.nav.tab;
        }
        self.nav.tab = Tab::Artists;
        self.nav.lyrics = false;
        self.nav.album = None;
        self.nav.artist = Some(key.to_owned());
        self.emit(AppEvent::NavChanged);
    }

    /// Back from the page of an album or artist to the list of them (without
    /// an Artists tab: to the tab it was opened from).
    pub fn close_page(&mut self) {
        let (album, artist) = (self.nav.album.take(), self.nav.artist.take());
        if artist.is_some() && !self.artists_tab() {
            self.nav.tab = self.before_artist;
        }
        if album.is_some() || artist.is_some() {
            self.emit(AppEvent::NavChanged);
        }
    }

    /// Shows a playlist on the Playlist tab (its search is cleared).
    pub fn show_playlist(&mut self, id: PlaylistId) {
        if self.playlists.get(id).is_none() {
            return;
        }
        if self.nav.playlist != Some(id) {
            self.search[Tab::Playlist.index()].clear();
            self.emit(AppEvent::SearchChanged(Tab::Playlist));
        }
        self.nav.playlist = Some(id);
        self.nav.tab = Tab::Playlist;
        self.nav.lyrics = false;
        self.nav.album = None;
        self.nav.artist = None;
        self.emit(AppEvent::NavChanged);
    }

    /// Goes to the list the song playing now came from, or to one that has it.
    /// (The search there is cleared: it may hide the song.)
    pub fn go_to_now_playing(&mut self) {
        let Some(t) = self.now_playing() else {
            return;
        };
        let known = self
            .library
            .find_track(&t.path, if t.cue { t.start } else { 0.0 })
            .is_some();
        self.set_mini(false);
        match self.queue.source().clone() {
            QueueSource::List(ListRef::User(id)) if self.playlist(id).is_some() => {
                self.show_playlist(id);
            }
            QueueSource::List(ListRef::History) => self.set_tab(Tab::History),
            QueueSource::Album(key) if self.library.find_album(&key).is_some() => {
                self.open_album(&key);
            }
            _ if known => self.set_tab(Tab::Songs),
            _ => self.set_tab(Tab::History),
        }
        self.set_search(self.nav.tab, "");
    }

    /// Opens / closes the Lyrics view.
    pub fn set_lyrics_view(&mut self, open: bool) {
        if self.nav.lyrics != open {
            self.nav.lyrics = open;
            self.emit(AppEvent::NavChanged);
        }
    }

    /// Mini mode on / off.
    pub fn set_mini(&mut self, on: bool) {
        if self.nav.mini != on {
            self.nav.mini = on;
            self.emit(AppEvent::NavChanged);
        }
    }

    /// Sets a tab's search text (as you type).
    pub fn set_search(&mut self, tab: Tab, text: &str) {
        if self.search[tab.index()] == text {
            return;
        }
        self.search[tab.index()] = text.to_owned();
        self.emit(AppEvent::SearchChanged(tab));
    }

    // ---- session ------------------------------------------------------------

    fn save_session(&mut self) {
        let index = self.now_playing_row();
        let state = self.state();
        let position =
            (state != PlayState::Stopped || self.resume.is_some()).then(|| self.position());
        let playlist_index = match self.queue.source() {
            QueueSource::List(ListRef::User(id)) => self.playlists.index_of(*id),
            _ => None,
        };
        let _ = session::save(
            &self.data_dir,
            &session::SessionState {
                tracks: self.queue.list().items(),
                index,
                position,
                source: self.queue.source(),
                playlist_index,
            },
            &mut self.settings,
        );
    }

    fn restore_session(&mut self) {
        let Some(saved) = session::load(&self.data_dir, &self.settings, self.playlists.len())
        else {
            return;
        };
        let tracks = self.enrich(&saved.entries);
        let source = match saved.source {
            session::SavedSource::Source(s) => s,
            session::SavedSource::PlaylistIndex(i) => {
                self.playlists.at(i).map_or(QueueSource::Files, |l| {
                    QueueSource::List(ListRef::User(l.id))
                })
            }
        };
        if let QueueSource::List(ListRef::User(id)) = source {
            self.nav.playlist = Some(id);
        }
        let rows = self.history.list().len();
        if source == QueueSource::List(ListRef::History) && rows > 0 {
            // It goes on playing from there: the rows stand still again.
            self.history.hold(0..rows);
        }
        self.queue.replace(&tracks, source);
        if let Some(i) = saved.index {
            let id = self.queue.list()[i].id;
            self.queue.set_current(id);
            self.resume = Some(saved.position);
            self.update_upcoming();
            self.announce_track();
        }
        self.emit(AppEvent::QueueChanged);
        self.state_changed();
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // Worker threads call back into the inbox only; stop them before
        // the members go.
        if let Some(e) = &self.engine {
            e.shutdown();
        }
        self.library.cancel_scan();
        self.tag_loader.cancel_all();
        self.covers.shutdown();
    }
}
