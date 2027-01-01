//! The screens' view model ([`ViewModel`]) on the real controller
//! ([`App`]): turns the App's state into the plain rows and records the
//! screens draw, and the screens' [`Command`]s into App calls.
//!
//! The App lives in its own `Rc<RefCell<App>>` (the Windows sink delivers
//! worker results to it); the bridge keeps only a weak reference and borrows
//! it for one read or one call at a time. Everything only the platform can
//! do — dialogs, Explorer, hiding the window, delivering the events an App
//! call caused — goes through the [`Shell`] trait, so the mapping itself is
//! portable and tested on Linux.
//!
//! The list on screen is rebuilt only when an [`AppEvent`] that can change
//! it arrives ([`Bridge::note_events`] bumps a generation counter); a
//! rebuild that yields the same rows keeps the same [`ListData::id`] and
//! `Rc`, so the screens keep their selection and row commands stay valid.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use wp_audio::spectrum::Spectrum;
use wp_core::history::song_key;
use wp_core::library::Library;
use wp_core::paths;
use wp_core::playlist::Playlist;
use wp_core::text;
use wp_core::track::TrackInfo;

use crate::app::{
    self, track_title, App, AppEvent, Background, CloseAction, EnginePlayState, ListRef,
    PlaylistId, QueueSource,
};
use crate::covers::{Cover, CoverState};
use crate::shell;
use crate::ui::model::{
    Command, CoverId, CoverImage, Language, ListData, ListKind, Lyrics, NowPlaying, PlayState,
    Player, PlaylistEntry, PlaylistSort, PlaylistView, Repeat, Row, Rows, SettingsState, SideEntry,
    SongKey, SongRow, SongSource, Songs, Summary, Tab, Target, UpNext, UpNextRow, UpdateInfo,
    ViewModel, ViewState,
};
use crate::ui::text::{title_starts, tr};
use crate::uninstall::{self, Places};

/// The dialogs the screens ask for (they belong to the platform: modal).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialog {
    /// Settings → Music folders → Add folder….
    AddMusicFolder,
    /// Import playlists….
    ImportPlaylist,
    /// Export playlist….
    ExportPlaylist(PlaylistId),
    /// Delete a playlist (asks first when it is not empty).
    DeletePlaylist(PlaylistId),
    /// Clear the history (asks first).
    ClearHistory,
    /// "The new language takes effect after a restart".
    LanguageNotice,
}

/// What only the platform can do.
pub trait Shell {
    /// Runs `f` on the App and delivers the events it caused (Windows: the
    /// sink's `with_app`).
    fn app(&self, f: &mut dyn FnMut(&mut App));
    /// Shows a modal dialog (never with the App borrowed).
    fn dialog(&self, d: Dialog);
    /// Opens Explorer with `path` selected.
    fn show_in_folder(&self, path: &str);
    /// The music goes on without the window: hide or minimise it, as
    /// [`crate::ui::Screens::to_background`] does.
    fn to_background(&self, how: Background);
    /// Opens an `https://` page in the default browser.
    fn open_url(&self, url: &str);
    /// What uninstalling needs from the system.
    fn system(&self) -> Box<dyn uninstall::System>;
}

/// What a row of the list on screen stands for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum RowRef {
    /// An album group or day header: the rows under it.
    Header,
    /// A row of the shown list (user playlist or history).
    List(usize),
    /// A library track ([`Library::tracks`] index).
    Lib(usize),
    /// A library album ([`Library::albums`] index).
    Album(usize),
    /// A library artist ([`Artists::all`](wp_core::artists::Artists::all) index).
    Artist(usize),
}

/// Which list is on screen.
#[derive(Debug, Clone, PartialEq, Default)]
enum Ctx {
    /// Nothing (no playlist).
    #[default]
    None,
    /// A user playlist or the history.
    List(ListRef),
    /// The playlists (side list).
    Playlists,
    /// The album list.
    Albums,
    /// An album page ([`wp_core::library::Album::key`]).
    Album(String),
    /// The artist list.
    Artists,
    /// An artist's page ([`wp_core::artists::Artist::key`]).
    Artist(String),
    /// Every song.
    Songs,
}

/// The ids of side lists are above this, those of the others below.
const SIDE_IDS: u64 = 1 << 63;

#[derive(Default)]
struct ListCache {
    /// Generation the data was built for (`u64::MAX` = never).
    gen: u64,
    data: Rc<ListData>,
    ctx: Ctx,
    map: Vec<RowRef>,
    next_id: u64,
}

#[derive(Default)]
struct CoverIds {
    by_path: HashMap<String, u64>,
    paths: Vec<String>,
}

/// The order of mini mode's song list.
enum SongOrder {
    /// Rows of the queue.
    Queue(Vec<u32>),
    /// Library tracks.
    Library(Rc<Vec<usize>>),
}

/// What mini mode's song list shows, as numbers only: the songs are read
/// from the App when they come into view.
struct SongCache {
    /// Its `stamp` is the generation it was built for (`u64::MAX` = never).
    songs: Songs,
    order: SongOrder,
}

impl SongOrder {
    fn len(&self) -> usize {
        match self {
            SongOrder::Queue(v) => v.len(),
            SongOrder::Library(v) => v.len(),
        }
    }

    fn track<'a>(&self, a: &'a App, i: usize) -> Option<&'a TrackInfo> {
        match self {
            SongOrder::Queue(v) => a.queue().get(*v.get(i)? as usize),
            SongOrder::Library(v) => a.library().tracks().get(*v.get(i)?),
        }
    }
}

/// What a library song keeps through every scan ([`SongKey::Library`]).
fn library_id(t: &TrackInfo) -> u64 {
    let mut h = DefaultHasher::new();
    (&t.path, t.cue.then(|| t.start.to_bits())).hash(&mut h);
    h.finish()
}

/// The view model of the screens on the App. See the module docs.
pub struct Bridge {
    app: Weak<RefCell<App>>,
    shell: Box<dyn Shell>,
    gen: Rc<Cell<u64>>,
    cache: RefCell<ListCache>,
    /// The side list.
    side: RefCell<ListCache>,
    /// The album and the artist last shown beside it.
    side_page: RefCell<[Option<String>; 2]>,
    /// See [`Bridge::sorted`].
    sorted: RefCell<SortCache>,
    /// How often [`Command::Locate`] was carried out.
    located: Cell<u32>,
    covers: RefCell<CoverIds>,
    songs: RefCell<SongCache>,
    /// The jumping bars, once a window has shown them.
    spectrum: RefCell<Option<Spectrum>>,
}

impl std::fmt::Debug for Bridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bridge")
            .field("gen", &self.gen.get())
            .finish_non_exhaustive()
    }
}

/// UI tab ↔ App tab.
fn ui_tab(t: app::Tab) -> Tab {
    match t {
        app::Tab::Playlist => Tab::Playlist,
        app::Tab::Albums => Tab::Albums,
        app::Tab::Artists => Tab::Artists,
        app::Tab::Songs => Tab::Songs,
        app::Tab::History => Tab::History,
    }
}

fn app_tab(t: Tab) -> app::Tab {
    match t {
        Tab::Playlist => app::Tab::Playlist,
        Tab::Albums => app::Tab::Albums,
        Tab::Artists => app::Tab::Artists,
        Tab::Songs => app::Tab::Songs,
        Tab::History => app::Tab::History,
    }
}

/// The UI's playlist ids are the App's handles + 1 (0 = none).
fn ui_pid(id: PlaylistId) -> u64 {
    u64::from(id.0) + 1
}

fn app_pid(id: u64) -> Option<PlaylistId> {
    id.checked_sub(1)
        .and_then(|v| u32::try_from(v).ok())
        .map(PlaylistId)
}

fn ui_state(s: EnginePlayState) -> PlayState {
    match s {
        EnginePlayState::Playing => PlayState::Playing,
        EnginePlayState::Paused => PlayState::Paused,
        EnginePlayState::Stopped => PlayState::Stopped,
    }
}

fn ui_repeat(r: app::Repeat) -> Repeat {
    match r {
        app::Repeat::Off => Repeat::Off,
        app::Repeat::All => Repeat::All,
        app::Repeat::One => Repeat::One,
    }
}

fn app_repeat(r: Repeat) -> app::Repeat {
    match r {
        Repeat::Off => app::Repeat::Off,
        Repeat::All => app::Repeat::All,
        Repeat::One => app::Repeat::One,
    }
}

fn track_seconds(t: &TrackInfo) -> f64 {
    if t.cue && t.end > t.start {
        t.end - t.start
    } else {
        t.duration.max(0.0)
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

const WEEKDAYS: [(&str, &str); 7] = [
    ("Sunday", "星期日"),
    ("Monday", "星期一"),
    ("Tuesday", "星期二"),
    ("Wednesday", "星期三"),
    ("Thursday", "星期四"),
    ("Friday", "星期五"),
    ("Saturday", "星期六"),
];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// "Today", "Yesterday", "Thursday, 17 Dec" / "今天", "昨天", "12月17日 星期四".
fn day_label(t: &shell::LocalTime, days_ago: i64) -> String {
    match days_ago {
        0 => tr("Today", "今天").into(),
        1 => tr("Yesterday", "昨天").into(),
        _ => {
            let (en, zh) = WEEKDAYS[(t.weekday as usize) % 7];
            // The history can reach back years: without the year, a day of
            // last year would look like one of this year.
            let old = days_ago > 300;
            if crate::ui::text::is_chinese() {
                let year = if old {
                    format!("{}年", t.year)
                } else {
                    String::new()
                };
                format!("{year}{}月{}日 {zh}", t.month, t.day)
            } else {
                let mon = MONTHS[(t.month as usize).clamp(1, 12) - 1];
                let year = if old {
                    format!(" {}", t.year)
                } else {
                    String::new()
                };
                format!("{en}, {} {mon}{year}", t.day)
            }
        }
    }
}

/// The album group a track belongs to (library album when known).
struct GroupInfo {
    key: String,
    title: String,
    artist: String,
    year: i32,
    cover_path: String,
}

/// The library's copy of a track ([`Library::tracks`] index), if any.
fn lib_index(lib: &Library, t: &TrackInfo) -> Option<usize> {
    lib.find_track(&t.path, if t.cue { t.start } else { 0.0 })
}

/// The album of `t` in the library.
fn album_of(lib: &Library, t: &TrackInfo) -> Option<usize> {
    let own = lib_index(lib, t).and_then(|i| lib.album_of_track(i));
    // (A song from elsewhere can be of an album that is in the library.)
    own.or_else(|| lib.album_for(t))
}

fn group_of(lib: &Library, t: &TrackInfo) -> GroupInfo {
    if let Some(a) = album_of(lib, t).and_then(|a| lib.albums().get(a)) {
        return GroupInfo {
            key: a.key.clone(),
            title: a.title.clone(),
            artist: a.artist.clone(),
            year: a.year,
            cover_path: a.cover_path.clone(),
        };
    }
    let title = if t.album.trim().is_empty() {
        paths::filename(paths::parent(&t.path)).to_owned()
    } else {
        t.album.trim().to_owned()
    };
    GroupInfo {
        key: Library::album_key(t),
        title,
        artist: Library::album_artist(t).to_owned(),
        year: t.year,
        cover_path: t.path.clone(),
    }
}

/// A cover from this size on (device pixels) is the one of the song playing
/// now.
const BIG_COVER: u32 = 56;

/// Sorts albums: title, artist, then what tells two alike apart.
type AlbumKey = (Vec<u8>, Vec<u8>, String);

/// The rows of a playlist in this order.
fn sorted_rows(lib: &Library, list: &Playlist, sort: PlaylistSort) -> Vec<usize> {
    let mut rows: Vec<usize> = (0..list.len()).collect();
    // (Stable sorts: the playlist's own order decides the rest.)
    let key = |s: &str| text::natural_key(s);
    match sort {
        PlaylistSort::Own => {}
        PlaylistSort::Newest => rows.reverse(),
        PlaylistSort::Title => rows.sort_by_cached_key(|&r| {
            let t = &list[r];
            (key(track_title(t)), key(&t.artist))
        }),
        PlaylistSort::Artist | PlaylistSort::Album => {
            // An album's title is made a sort key once, not for each song.
            let mut known: HashMap<usize, Rc<AlbumKey>> = HashMap::new();
            let mut others: HashMap<String, Rc<AlbumKey>> = HashMap::new();
            let keyed = |g: GroupInfo| Rc::new((key(&g.title), key(&g.artist), g.key));
            rows.sort_by_cached_key(|&r| {
                let t = &list[r];
                let album = match lib_index(lib, t).and_then(|i| lib.album_of_track(i)) {
                    Some(a) => known.entry(a).or_insert_with(|| keyed(group_of(lib, t))),
                    None => others
                        .entry(Library::album_key(t))
                        .or_insert_with(|| keyed(group_of(lib, t))),
                };
                let artist = (sort == PlaylistSort::Artist).then(|| key(&t.artist));
                let name = key(paths::filename(&t.path));
                (artist, Rc::clone(album), t.disc_no, t.track_no, name)
            });
        }
    }
    rows
}

/// What [`sorted_rows`] made last, and of what: playlist, its version, the
/// library's version, the order.
type SortCache = Option<((PlaylistId, u64, u64, PlaylistSort), Rc<Vec<usize>>)>;

impl Bridge {
    /// A bridge for `app`; `shell` does the platform's part.
    pub fn new(app: &Rc<RefCell<App>>, shell: Box<dyn Shell>) -> Bridge {
        Bridge {
            app: Rc::downgrade(app),
            shell,
            gen: Rc::new(Cell::new(0)),
            cache: RefCell::new(ListCache {
                gen: u64::MAX,
                ..ListCache::default()
            }),
            side: RefCell::new(ListCache {
                gen: u64::MAX,
                next_id: SIDE_IDS,
                ..ListCache::default()
            }),
            side_page: RefCell::default(),
            sorted: RefCell::default(),
            located: Cell::new(0),
            covers: RefCell::new(CoverIds::default()),
            songs: RefCell::new(SongCache {
                songs: Songs {
                    stamp: u64::MAX,
                    ..Songs::default()
                },
                order: SongOrder::Queue(Vec::new()),
            }),
            spectrum: RefCell::new(None),
        }
    }

    /// The generation counter [`note_events`](Self::note_events) bumps;
    /// share it with the App's event subscriber (which must not borrow the
    /// bridge: it may run inside one of its commands).
    pub fn generation(&self) -> Rc<Cell<u64>> {
        Rc::clone(&self.gen)
    }

    /// Looks at a batch of App events: bumps `gen` when the list on screen
    /// may have changed; returns whether the screens need a refresh at all
    /// (position ticks and lyric lines do not: the screens animate those
    /// themselves).
    pub fn note_events(gen: &Cell<u64>, events: &[AppEvent]) -> bool {
        let mut refresh = false;
        for e in events {
            match e {
                AppEvent::Position { .. } | AppEvent::LyricLine(_) => {}
                AppEvent::CoverReady
                | AppEvent::VolumeChanged
                | AppEvent::ModesChanged(_)
                | AppEvent::ScanProgress(_)
                | AppEvent::LyricsChanged
                | AppEvent::ThemeChanged(_)
                | AppEvent::SettingsChanged
                | AppEvent::UpdateChanged
                | AppEvent::DeviceError(_)
                | AppEvent::ShowWindow
                | AppEvent::Quit => refresh = true,
                _ => {
                    gen.set(gen.get().wrapping_add(1));
                    refresh = true;
                }
            }
        }
        refresh
    }

    fn read<R: Default>(&self, f: impl FnOnce(&App) -> R) -> R {
        self.read_opt(f).unwrap_or_default()
    }

    fn read_opt<R>(&self, f: impl FnOnce(&App) -> R) -> Option<R> {
        let app = self.app.upgrade()?;
        let a = app.try_borrow().ok()?;
        Some(f(&a))
    }

    fn call(&self, mut f: impl FnMut(&mut App)) {
        self.shell.app(&mut f);
    }

    fn uninstall_plan_on(&self, system: &dyn uninstall::System) -> uninstall::Plan {
        let (mut users, extra) = system.places();
        let places = self.read(|a| {
            users.extend(a.folders().iter().map(PathBuf::from));
            Places {
                data: a.data_dir().into(),
                playlists: a.named_playlists(),
                users: std::mem::take(&mut users),
                extra: extra.clone(),
            }
        });
        uninstall::Plan::new(&places, system.program())
    }

    /// The cover id of an image path (0 for none).
    fn cover_id(&self, path: &str) -> CoverId {
        if path.is_empty() {
            return CoverId::NONE;
        }
        let mut c = self.covers.borrow_mut();
        if let Some(&id) = c.by_path.get(path) {
            return CoverId(id);
        }
        c.paths.push(path.to_owned());
        let id = c.paths.len() as u64;
        c.by_path.insert(path.to_owned(), id);
        CoverId(id)
    }

    fn cover_path(&self, id: CoverId) -> Option<String> {
        let c = self.covers.borrow();
        (id.0 as usize)
            .checked_sub(1)
            .and_then(|i| c.paths.get(i))
            .cloned()
    }

    /// Where the queue came from, for "Playing from …" and Up next.
    fn source_name(a: &App) -> String {
        if let Some(n) = a.queue_source_name() {
            return n.to_owned();
        }
        match a.queue_source() {
            QueueSource::Songs => tr("Songs", "歌曲").into(),
            QueueSource::List(ListRef::History) => tr("History", "播放历史").into(),
            QueueSource::Files => tr("Files", "文件").into(),
            _ => String::new(),
        }
    }

    fn track_row(&self, t: &TrackInfo, number: u32) -> Row {
        Row::Track {
            number,
            title: track_title(t).to_owned(),
            artist: t.artist.clone(),
            seconds: track_seconds(t).round() as u32,
            cover: self.cover_id(&t.path),
            played_at: String::new(),
            plays: 0,
        }
    }

    // ---- building the list --------------------------------------------------

    /// The playlist on the Playlist tab: the one last shown, else the first.
    fn shown_playlist(a: &App) -> Option<PlaylistId> {
        a.nav()
            .playlist
            .filter(|&id| a.playlist(id).is_some())
            .or_else(|| a.playlists().first().map(|l| l.id))
    }

    /// The side list is there.
    fn has_side(&self, a: &App) -> bool {
        a.side_list() && {
            matches!(
                a.nav().tab,
                app::Tab::Playlist | app::Tab::Albums | app::Tab::Artists
            )
        }
    }

    /// The album on the Albums tab, the artist on the Artists tab. Beside
    /// the side list there is always one: the last, else that of the song
    /// playing, else the first.
    fn page_of(&self, a: &App) -> Option<String> {
        let (n, lib) = (a.nav(), a.library());
        let albums = match n.tab {
            app::Tab::Albums => true,
            app::Tab::Artists => false,
            _ => return None,
        };
        let there = |k: &String| match albums {
            true => lib.find_album(k).is_some(),
            false => a.artists().find(k).is_some(),
        };
        let open = if albums { &n.album } else { &n.artist };
        let open = open.clone().filter(there);
        if !self.has_side(a) {
            return open;
        }
        let mut last = self.side_page.borrow_mut();
        let last = &mut last[usize::from(!albums)];
        let page = open.or_else(|| last.clone().filter(there)).or_else(|| {
            let now = a.now_playing();
            if albums {
                let playing = now.and_then(|t| album_of(lib, t));
                let i = playing.or_else(|| a.album_rows().first().copied())?;
                return Some(lib.albums().get(i)?.key.clone());
            }
            let all = a.artists();
            let playing = now.and_then(|t| {
                let r = all.credits(&t.artist).into_iter().next()?;
                Some(all.find(&t.artist[r])?.key.clone())
            });
            let first = || Some(all.all().get(*a.artist_rows().first()?)?.key.clone());
            playing.or_else(first)
        });
        last.clone_from(&page);
        page
    }

    fn side_ctx(&self, a: &App) -> Ctx {
        match a.nav().tab {
            _ if !self.has_side(a) => Ctx::None,
            app::Tab::Playlist => Ctx::Playlists,
            app::Tab::Albums => Ctx::Albums,
            app::Tab::Artists => Ctx::Artists,
            _ => Ctx::None,
        }
    }

    fn ctx_of(&self, a: &App) -> Ctx {
        let n = a.nav();
        match n.tab {
            app::Tab::Playlist => {
                Self::shown_playlist(a).map_or(Ctx::None, |id| Ctx::List(ListRef::User(id)))
            }
            app::Tab::Albums => self.page_of(a).map_or(Ctx::Albums, Ctx::Album),
            app::Tab::Artists => self.page_of(a).map_or(Ctx::Artists, Ctx::Artist),
            app::Tab::Songs => Ctx::Songs,
            app::Tab::History => Ctx::List(ListRef::History),
        }
    }

    fn build(&self, a: &App, ctx: Ctx) -> (ListData, Ctx, Vec<RowRef>) {
        // (Beside the side list the search is for that one.)
        let side = self.has_side(a);
        let mut d = ListData::default();
        let mut map = Vec::new();
        let lib = a.library();
        match &ctx {
            Ctx::None => d.kind = ListKind::Playlist,
            Ctx::Playlists => {
                d.kind = ListKind::Playlists;
                let shown = Self::shown_playlist(a);
                for l in a.playlists() {
                    if shown == Some(l.id) {
                        d.shown = Some(d.rows.len());
                    }
                    d.rows.push(Row::Playlist(SideEntry {
                        id: ui_pid(l.id),
                        name: l.list.name.clone(),
                        songs: l.list.len(),
                        playing: *a.queue_source() == QueueSource::List(ListRef::User(l.id)),
                    }));
                    map.push(RowRef::Header);
                }
                d.rows.push(Row::Playlist(SideEntry {
                    id: 0,
                    name: tr("New playlist…", "新建歌单…").into(),
                    songs: 0,
                    playing: false,
                }));
                map.push(RowRef::Header);
            }
            Ctx::List(ListRef::User(id)) => {
                d.kind = ListKind::Playlist;
                let r = ListRef::User(*id);
                let mut rows = a.list_rows(r);
                let view = a.playlist(*id).map(|l| l.view).unwrap_or_default();
                d.plain = !view.headings();
                d.sorted = view.sort != PlaylistSort::Own;
                if let Some(list) = a.list(r) {
                    if d.sorted {
                        let all = self.sorted(a, *id);
                        if rows.len() == all.len() {
                            rows = all.to_vec();
                        } else {
                            let found: HashSet<usize> = rows.into_iter().collect();
                            rows = all.iter().copied().filter(|r| found.contains(r)).collect();
                        }
                    }
                    self.grouped(a, rows.iter().map(|&i| (i, &list[i])), &mut d, &mut map);
                    d.summary = Summary::Songs {
                        songs: rows.len(),
                        seconds: rows
                            .iter()
                            .map(|&i| track_seconds(&list[i]).round() as u64)
                            .sum(),
                    };
                }
            }
            Ctx::List(ListRef::History) => {
                d.kind = ListKind::History;
                self.history_rows(a, &mut d, &mut map);
            }
            Ctx::Albums => {
                d.kind = ListKind::Albums;
                let page = self.page_of(a).filter(|_| side);
                let shown = page.and_then(|k| lib.find_album(&k));
                let playing = a
                    .now_playing()
                    .and_then(|t| lib.find_track(&t.path, if t.cue { t.start } else { 0.0 }))
                    .and_then(|i| lib.album_of_track(i));
                for ai in a.album_rows() {
                    let al = &lib.albums()[ai];
                    if playing == Some(ai) {
                        d.playing = Some(d.rows.len());
                    }
                    if shown == Some(ai) {
                        d.shown = Some(d.rows.len());
                    }
                    d.rows.push(Row::Album {
                        title: al.title.clone(),
                        artist: al.artist.clone(),
                        year: al.year,
                        songs: al.tracks.len(),
                        cover: self.cover_id(&al.cover_path),
                    });
                    map.push(RowRef::Album(ai));
                }
                d.summary = Summary::Albums {
                    albums: lib.albums().len(),
                    songs: lib.tracks().len(),
                };
            }
            Ctx::Album(key) => {
                d.kind = ListKind::Album;
                if let Some(ai) = lib.find_album(key) {
                    let al = &lib.albums()[ai];
                    let q = a.search(app::Tab::Albums);
                    let hits: Option<HashSet<usize>> = (!side && !q.trim().is_empty())
                        .then(|| lib.search_tracks(q).into_iter().collect());
                    let shown: Vec<usize> = al
                        .tracks
                        .iter()
                        .copied()
                        .filter(|i| hits.as_ref().is_none_or(|h| h.contains(i)))
                        .collect();
                    d.rows.push(Row::Group {
                        title: al.title.clone(),
                        artist: al.artist.clone(),
                        year: al.year,
                        cover: self.cover_id(&al.cover_path),
                    });
                    map.push(RowRef::Header);
                    let mut secs = 0u64;
                    for (n, &ti) in shown.iter().enumerate() {
                        let t = &lib.tracks()[ti];
                        if d.playing.is_none() && a.is_now_playing(t) {
                            d.playing = Some(d.rows.len());
                        }
                        secs += track_seconds(t).round() as u64;
                        d.rows.push(self.track_row(t, n as u32 + 1));
                        map.push(RowRef::Lib(ti));
                    }
                    d.summary = Summary::Songs {
                        songs: shown.len(),
                        seconds: secs,
                    };
                }
            }
            Ctx::Artists => {
                d.kind = ListKind::Artists;
                let all = a.artists();
                let page = self.page_of(a).filter(|_| side);
                for i in a.artist_rows() {
                    let x = &all.all()[i];
                    if page.as_ref() == Some(&x.key) {
                        d.shown = Some(d.rows.len());
                    }
                    let first = x.tracks.first().and_then(|&t| lib.tracks().get(t));
                    d.rows.push(Row::Album {
                        title: x.name.clone(),
                        artist: crate::ui::text::albums(x.albums),
                        year: 0,
                        songs: x.tracks.len(),
                        cover: first.map_or(CoverId::NONE, |t| self.cover_id(&t.path)),
                    });
                    map.push(RowRef::Artist(i));
                }
                d.summary = Summary::Artists {
                    artists: all.all().len(),
                    songs: lib.tracks().len(),
                };
            }
            Ctx::Artist(key) => {
                d.kind = ListKind::Songs;
                let rows = self.artist_songs(a, key);
                let playing = a.now_playing().and_then(|t| lib_index(lib, t));
                let mut seconds = 0u64;
                for &ti in &rows {
                    let t = &lib.tracks()[ti];
                    if playing == Some(ti) {
                        d.playing = Some(d.rows.len());
                    }
                    seconds += track_seconds(t).round() as u64;
                    let mut row = self.track_row(t, 0);
                    // Whose songs these are is known: the album instead.
                    if let Row::Track { artist, .. } = &mut row {
                        let al = lib.album_of_track(ti).and_then(|i| lib.albums().get(i));
                        *artist = al.map_or_else(String::new, |al| al.title.clone());
                    }
                    d.rows.push(row);
                    map.push(RowRef::Lib(ti));
                }
                d.summary = Summary::Songs {
                    songs: rows.len(),
                    seconds,
                };
            }
            Ctx::Songs => {
                d.kind = ListKind::Songs;
                let rows = a.song_rows();
                let playing = a
                    .now_playing()
                    .and_then(|t| lib.find_track(&t.path, if t.cue { t.start } else { 0.0 }));
                d.rows.reserve(rows.len());
                map.reserve(rows.len());
                for &ti in rows.iter() {
                    let t = &lib.tracks()[ti];
                    if playing == Some(ti) {
                        d.playing = Some(d.rows.len());
                    }
                    d.rows.push(Row::Track {
                        number: 0,
                        title: track_title(t).to_owned(),
                        artist: t.artist.clone(),
                        seconds: track_seconds(t).round() as u32,
                        cover: self.cover_id(&t.path),
                        played_at: String::new(),
                        plays: 0,
                    });
                    map.push(RowRef::Lib(ti));
                }
                d.summary = Summary::Library { songs: rows.len() };
            }
        }
        (d, ctx, map)
    }

    /// The songs on an artist's page.
    fn artist_songs(&self, a: &App, key: &str) -> Vec<usize> {
        if self.has_side(a) {
            let all = a.artists();
            return all.find(key).map_or_else(Vec::new, |x| x.tracks.clone());
        }
        a.artist_songs(key)
    }

    /// The rows of a playlist in the order it is shown in (sorted again only
    /// after a change).
    fn sorted(&self, a: &App, id: PlaylistId) -> Rc<Vec<usize>> {
        let Some(l) = a.playlist(id) else {
            return Rc::default();
        };
        let of = (id, l.list.version(), a.library().version(), l.view.sort);
        let mut c = self.sorted.borrow_mut();
        if let Some((_, rows)) = c.as_ref().filter(|c| c.0 == of) {
            return Rc::clone(rows);
        }
        let rows = Rc::new(sorted_rows(a.library(), &l.list, l.view.sort));
        *c = Some((of, Rc::clone(&rows)));
        rows
    }

    /// Consecutive tracks of the same album under one header (without the
    /// headers if `d` is plain).
    fn grouped<'a>(
        &self,
        a: &App,
        rows: impl Iterator<Item = (usize, &'a TrackInfo)>,
        d: &mut ListData,
        map: &mut Vec<RowRef>,
    ) {
        let lib = a.library();
        // The now-playing track's place in the library: two different
        // library tracks are never the same song, so most rows need no
        // path comparison.
        let playing_lib = a.now_playing().and_then(|t| lib_index(lib, t));
        let mut last: Option<String> = None;
        let mut n = 0u32;
        for (row, t) in rows {
            let ti = lib_index(lib, t);
            // A library album: its strings are copied only for a header.
            match ti
                .and_then(|i| lib.album_of_track(i))
                .and_then(|ai| lib.albums().get(ai))
            {
                Some(al) => {
                    if last.as_deref() != Some(al.key.as_str()) {
                        if !d.plain {
                            d.rows.push(Row::Group {
                                title: al.title.clone(),
                                artist: al.artist.clone(),
                                year: al.year,
                                cover: self.cover_id(&al.cover_path),
                            });
                            map.push(RowRef::Header);
                        }
                        last = Some(al.key.clone());
                        n = 0;
                    }
                }
                None => {
                    let g = group_of(lib, t);
                    if !d.plain && last.as_deref() != Some(g.key.as_str()) {
                        d.rows.push(Row::Group {
                            title: g.title,
                            artist: g.artist,
                            year: g.year,
                            cover: self.cover_id(&g.cover_path),
                        });
                        map.push(RowRef::Header);
                        last = Some(g.key);
                        n = 0;
                    }
                }
            }
            n += 1;
            if d.playing.is_none()
                && !matches!((ti, playing_lib), (Some(x), Some(y)) if x != y)
                && a.is_now_playing(t)
            {
                d.playing = Some(d.rows.len());
            }
            d.rows.push(Row::Track {
                number: n,
                title: track_title(t).to_owned(),
                artist: t.artist.clone(),
                seconds: track_seconds(t).round() as u32,
                // Its own: songs of one album may have different ones.
                cover: self.cover_id(&t.path),
                played_at: String::new(),
                plays: 0,
            });
            map.push(RowRef::List(row));
        }
    }

    /// History: newest first under day headers, with clock times.
    fn history_rows(&self, a: &App, d: &mut ListData, map: &mut Vec<RowRef>) {
        let h = a.history();
        let list = h.list();
        let rows = a.list_rows(ListRef::History);
        let today = shell::local_time(unix_now()).day_number();
        let playing_now = a.state() != EnginePlayState::Stopped;
        // The rows of each day (`None`: no time known), in the order of the
        // list. A day has one header, also when the clock was set back in
        // between and its rows are not next to each other.
        type Shown = (usize, Option<shell::LocalTime>);
        let mut days: Vec<(Option<i64>, Vec<Shown>)> = Vec::new();
        let mut place: HashMap<Option<i64>, usize> = HashMap::new();
        let mut plays = 0usize;
        for &r in &rows {
            let lt = h.played_at(r).map(shell::local_time);
            let day = lt.map(|l| l.day_number());
            let at = *place.entry(day).or_insert_with(|| {
                days.push((day, Vec::new()));
                days.len() - 1
            });
            days[at].1.push((r, lt));
            plays += h.plays(r) as usize;
        }
        d.rows.reserve(rows.len() + days.len());
        map.reserve(rows.len() + days.len());
        for (day, shown) in &days {
            let label = match (day, shown[0].1) {
                (Some(day), Some(l)) => day_label(&l, today - day),
                _ => tr("Earlier", "更早").into(),
            };
            d.rows.push(Row::Day {
                label,
                count: shown.len(),
            });
            map.push(RowRef::Header);
            for &(r, lt) in shown {
                let t = &list[r];
                let now = playing_now && h.is_marked(r) && a.is_now_playing(t);
                if now {
                    d.playing = Some(d.rows.len());
                }
                let mut row = self.track_row(t, 0);
                if let Row::Track {
                    played_at, plays, ..
                } = &mut row
                {
                    *plays = h.plays(r);
                    *played_at = match (now, lt) {
                        (true, _) => tr("now", "现在").to_owned(),
                        (false, Some(l)) => format!("{:02}:{:02}", l.hour, l.minute),
                        (false, None) => String::new(),
                    };
                }
                d.rows.push(row);
                map.push(RowRef::List(r));
            }
        }
        let oldest = days.iter().filter_map(|(day, _)| *day).min();
        d.summary = Summary::History {
            plays,
            days: oldest.map_or(0, |o| (today - o + 1).max(1) as u32),
        };
    }

    /// Brings the cached list up to date.
    fn refresh_list(&self) {
        self.refresh(&self.cache, |a| self.ctx_of(a));
    }

    fn refresh_side(&self) {
        self.refresh(&self.side, |a| self.side_ctx(a));
    }

    fn refresh(&self, cache: &RefCell<ListCache>, ctx: impl Fn(&App) -> Ctx) {
        let gen = self.gen.get();
        if cache.borrow().gen == gen {
            return;
        }
        let Some((mut data, ctx, map)) = self.read_opt(|a| self.build(a, ctx(a))) else {
            return;
        };
        let mut c = cache.borrow_mut();
        c.gen = gen;
        let same_rows = c.ctx == ctx
            && (c.data.kind, c.data.plain, c.data.sorted) == (data.kind, data.plain, data.sorted)
            && c.data.rows == data.rows;
        if same_rows {
            data.id = c.data.id;
            c.map = map;
            if (c.data.playing, c.data.shown, c.data.summary)
                == (data.playing, data.shown, data.summary)
            {
                return;
            }
        } else {
            c.next_id += 1;
            data.id = c.next_id;
            c.map = map;
            c.ctx = ctx;
        }
        c.data = Rc::new(data);
    }

    /// Brings the order of mini mode's song list up to date.
    fn refresh_songs(&self) {
        let stamp = self.gen.get();
        if self.songs.borrow().songs.stamp == stamp {
            return;
        }
        let built = self.read_opt(|a| {
            let queue = !a.queue().is_empty();
            let (order, current) = if queue {
                let v = a.play_order();
                let row = a.now_playing_row();
                let cur = row.and_then(|r| v.iter().position(|&x| x as usize == r));
                (SongOrder::Queue(v), cur)
            } else {
                (SongOrder::Library(a.songs_az()), None)
            };
            let songs = Songs {
                stamp,
                queue,
                len: order.len(),
                current,
            };
            SongCache { songs, order }
        });
        if let Some(c) = built {
            *self.songs.borrow_mut() = c;
        }
    }

    fn play_song(&self, key: SongKey) {
        match key {
            SongKey::Queue(id) => self.call(|a| a.play_queued(id)),
            // As a double click on the Songs tab.
            SongKey::Library(id) => self.call(|a| {
                let all = a.songs_az();
                let tracks = a.library().tracks();
                let at = all.iter().position(|&t| library_id(&tracks[t]) == id);
                if let Some(at) = at {
                    a.play_library_tracks(&all, at);
                }
            }),
        }
    }

    /// (`keep`: chosen in the side list, the search is for that.)
    fn open_album(&self, key: &str, keep: bool) {
        self.call(|a| {
            if !keep {
                a.set_search(app::Tab::Albums, "");
            }
            a.open_album(key);
        });
    }

    fn open_artist(&self, key: &str, keep: bool) {
        self.call(|a| {
            if !keep {
                a.set_search(app::Tab::Artists, "");
            }
            a.open_artist(key);
        });
    }

    /// The list or the side list, whichever `r` is of.
    fn cache_of(&self, r: &Rows) -> &RefCell<ListCache> {
        if r.list > SIDE_IDS {
            &self.side
        } else {
            &self.cache
        }
    }

    /// The rows of a list on screen (`r.list` must be the current list or
    /// side list).
    fn rows_of(&self, r: &Rows) -> Option<(Ctx, Vec<RowRef>)> {
        self.refresh_list();
        self.refresh_side();
        let c = self.cache_of(r).borrow();
        if r.list != c.data.id {
            return None;
        }
        // Each row once, in the order asked for ("select all" names every
        // row of a long list: no linear search per row).
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for &i in &r.rows {
            match c.map.get(i) {
                Some(RowRef::Header) => {
                    // The rows under the header.
                    for rr in c.map.iter().skip(i + 1) {
                        if *rr == RowRef::Header {
                            break;
                        }
                        if seen.insert(rr) {
                            out.push(rr.clone());
                        }
                    }
                }
                Some(rr) if seen.insert(rr) => out.push(rr.clone()),
                _ => {}
            }
        }
        Some((c.ctx.clone(), out))
    }

    /// The tracks rows stand for (an album row: its tracks; rows of the
    /// history: each song once).
    fn tracks_of(&self, ctx: &Ctx, refs: &[RowRef]) -> Vec<TrackInfo> {
        if *ctx == Ctx::List(ListRef::History) {
            let mut rows = Self::list_rows_of(refs);
            self.each_song_once(&mut rows, 0);
            return self.read(|a| {
                let list = a.history().list();
                rows.iter().filter_map(|&r| list.get(r).cloned()).collect()
            });
        }
        self.read(|a| {
            let lib = a.library();
            let mut out = Vec::new();
            for r in refs {
                match r {
                    RowRef::List(i) => {
                        if let Ctx::List(l) = ctx {
                            if let Some(t) = a.list(*l).and_then(|p| p.get(*i)) {
                                out.push(t.clone());
                            }
                        }
                    }
                    RowRef::Lib(i) => out.extend(lib.tracks().get(*i).cloned()),
                    RowRef::Album(ai) => {
                        if let Some(al) = lib.albums().get(*ai) {
                            out.extend(al.tracks.iter().map(|&i| lib.tracks()[i].clone()));
                        }
                    }
                    RowRef::Artist(i) => {
                        if let Some(x) = a.artists().all().get(*i) {
                            out.extend(x.tracks.iter().map(|&i| lib.tracks()[i].clone()));
                        }
                    }
                    RowRef::Header => {}
                }
            }
            out
        })
    }

    fn list_rows_of(refs: &[RowRef]) -> Vec<usize> {
        refs.iter()
            .filter_map(|r| match r {
                RowRef::List(i) => Some(*i),
                _ => None,
            })
            .collect()
    }

    /// Leaves one of the rows of every song of the history in `rows`, for
    /// playing them from the `start`-th on: the first one from there on, so
    /// that nothing below it is passed over because it was also played on a
    /// later day; the songs that are only above stay above. Returns where
    /// `start` is now.
    fn each_song_once(&self, rows: &mut Vec<usize>, start: usize) -> usize {
        self.read(|a| {
            let list = a.history().list();
            let mut seen = HashSet::new();
            let mut new = |r: &usize| {
                list.get(*r)
                    .is_some_and(|t| seen.insert(song_key(&t.path, t.start)))
            };
            let below: Vec<usize> = rows[start..].iter().copied().filter(&mut new).collect();
            rows.truncate(start);
            rows.retain(&mut new);
            let at = rows.len();
            rows.extend(below);
            at
        })
    }

    fn play(&self, r: &Rows) {
        let Some((ctx, refs)) = self.rows_of(r) else {
            return;
        };
        if refs.is_empty() {
            return;
        }
        let single = r.rows.len() == 1;
        let header = single
            && self
                .cache_of(r)
                .borrow()
                .map
                .get(r.rows[0])
                .is_some_and(|x| *x == RowRef::Header);
        match ctx {
            Ctx::None | Ctx::Playlists => {}
            Ctx::List(l) => {
                let rows = Self::list_rows_of(&refs);
                if single && !header {
                    // The list (as shown) from this row.
                    let mut all = Self::list_rows_of(&self.cache.borrow().map);
                    let mut start = all.iter().position(|&x| x == rows[0]).unwrap_or(0);
                    if l == ListRef::History {
                        start = self.each_song_once(&mut all, start);
                    }
                    self.call(|a| a.play_list_rows(l, &all, start));
                } else {
                    let mut rows = rows;
                    if l == ListRef::History {
                        self.each_song_once(&mut rows, 0);
                    }
                    self.call(|a| a.play_list_rows(l, &rows, 0));
                }
            }
            Ctx::Album(key) => {
                if header {
                    self.call(|a| {
                        a.play_album(&key, false);
                    });
                } else if single {
                    let pos = self.read(|a| {
                        let lib = a.library();
                        let RowRef::Lib(ti) = refs[0] else { return 0 };
                        lib.find_album(&key)
                            .and_then(|ai| lib.albums()[ai].tracks.iter().position(|&x| x == ti))
                            .unwrap_or(0)
                    });
                    self.call(|a| {
                        a.play_album_from(&key, pos);
                    });
                } else {
                    let tracks = self.tracks_of(&Ctx::Album(key.clone()), &refs);
                    self.call(|a| a.play_tracks(&tracks, 0, QueueSource::Album(key.clone())));
                }
            }
            Ctx::Albums => {
                if single {
                    let key = self.read(|a| match refs[0] {
                        RowRef::Album(ai) => a
                            .library()
                            .albums()
                            .get(ai)
                            .map(|al| al.key.clone())
                            .unwrap_or_default(),
                        _ => String::new(),
                    });
                    self.call(|a| {
                        a.play_album(&key, false);
                    });
                } else {
                    let idx: Vec<usize> = self.read(|a| {
                        let lib = a.library();
                        refs.iter()
                            .filter_map(|r| match r {
                                RowRef::Album(ai) => lib.albums().get(*ai),
                                _ => None,
                            })
                            .flat_map(|al| al.tracks.iter().copied())
                            .collect()
                    });
                    self.call(|a| a.play_library_tracks(&idx, 0));
                }
            }
            Ctx::Artists => {
                let songs: Vec<usize> = self.read(|a| {
                    let all = a.artists();
                    let mut seen = HashSet::new();
                    refs.iter()
                        .filter_map(|r| match r {
                            RowRef::Artist(i) => all.all().get(*i),
                            _ => None,
                        })
                        .flat_map(|x| x.tracks.iter().copied())
                        .filter(|&t| seen.insert(t))
                        .collect()
                });
                self.call(|a| a.play_library_tracks(&songs, 0));
            }
            Ctx::Songs | Ctx::Artist(_) => {
                let lib_rows: Vec<usize> = refs
                    .iter()
                    .filter_map(|r| match r {
                        RowRef::Lib(i) => Some(*i),
                        _ => None,
                    })
                    .collect();
                if single {
                    let all = self.read(|a| match &ctx {
                        Ctx::Artist(key) => self.artist_songs(a, key),
                        _ => a.song_rows().to_vec(),
                    });
                    let start = all.iter().position(|&x| x == lib_rows[0]).unwrap_or(0);
                    self.call(|a| a.play_library_tracks(&all, start));
                } else {
                    self.call(|a| a.play_library_tracks(&lib_rows, 0));
                }
            }
        }
    }

    fn move_rows(&self, r: &Rows, to: usize) {
        let Some((Ctx::List(ListRef::User(id)), refs)) = self.rows_of(r) else {
            return;
        };
        let moving = Self::list_rows_of(&refs);
        let target = {
            let c = self.cache.borrow();
            let after = c.map.iter().skip(to).find_map(|x| match x {
                RowRef::List(i) if !moving.contains(i) => Some(*i),
                _ => None,
            });
            after.unwrap_or_else(|| {
                // After the last row shown.
                c.map
                    .iter()
                    .rev()
                    .find_map(|x| match x {
                        RowRef::List(i) => Some(i + 1),
                        _ => None,
                    })
                    .unwrap_or(usize::MAX)
            })
        };
        self.call(|a| {
            a.move_rows(id, &moving, target);
        });
    }
}

impl SongSource for Bridge {
    fn songs(&self) -> Songs {
        self.refresh_songs();
        self.songs.borrow().songs
    }

    fn song_rows(&self, first: usize, n: usize) -> Vec<SongRow> {
        self.refresh_songs();
        let c = self.songs.borrow();
        self.read(|a| {
            (first..first.saturating_add(n).min(c.order.len()))
                .filter_map(|i| {
                    let t = c.order.track(a, i)?;
                    let key = match &c.order {
                        SongOrder::Queue(_) => SongKey::Queue(t.id),
                        SongOrder::Library(_) => SongKey::Library(library_id(t)),
                    };
                    Some(SongRow {
                        key,
                        title: track_title(t).to_owned(),
                        artist: t.artist.clone(),
                        seconds: track_seconds(t).round() as u32,
                    })
                })
                .collect()
        })
    }

    fn song_position(&self, key: SongKey) -> Option<usize> {
        self.refresh_songs();
        let c = self.songs.borrow();
        match (&c.order, key) {
            (SongOrder::Queue(v), SongKey::Queue(id)) => {
                let row = self.read(|a| a.queue().index_of(id))? as u32;
                v.iter().position(|&r| r == row)
            }
            (SongOrder::Library(v), SongKey::Library(id)) => self.read(|a| {
                let all = a.library().tracks();
                v.iter()
                    .position(|&t| all.get(t).is_some_and(|t| library_id(t) == id))
            }),
            _ => None,
        }
    }

    fn song_starting(&self, text: &str, from: usize) -> Option<usize> {
        self.refresh_songs();
        let c = self.songs.borrow();
        let n = c.order.len();
        let from = from.min(n);
        self.read(|a| {
            (from..n).chain(0..from).find(|&i| {
                let t = c.order.track(a, i);
                t.is_some_and(|t| title_starts(track_title(t), text))
            })
        })
    }
}

impl ViewModel for Bridge {
    fn view(&self) -> ViewState {
        self.read(|a| {
            let n = a.nav();
            let page = self.page_of(a);
            let album = page.as_ref().filter(|_| n.tab == app::Tab::Albums);
            let album = album.and_then(|k| {
                a.library()
                    .find_album(k)
                    .map(|i| a.library().albums()[i].title.clone())
            });
            let artist = (page.as_ref().filter(|_| n.tab == app::Tab::Artists))
                .and_then(|k| a.artists().find(k).map(|x| x.name.clone()));
            let scanning = a.scan_status().scanning;
            ViewState {
                artist,
                side: self.has_side(a),
                tab: ui_tab(n.tab),
                lyrics: n.lyrics,
                album,
                playlist: Self::shown_playlist(a).map_or(0, ui_pid),
                search: a.search(n.tab).to_owned(),
                mini: n.mini,
                located: self.located.get(),
                empty_library: a.library().tracks().is_empty() && a.queue().is_empty() && !scanning,
            }
        })
    }

    fn player(&self) -> Player {
        self.read(|a| {
            let m = a.modes();
            Player {
                state: ui_state(a.state()),
                position: a.position(),
                duration: a.duration(),
                volume: a.volume(),
                muted: a.muted(),
                shuffle: m.shuffle,
                repeat: ui_repeat(m.repeat),
                can_play: a.can_play(),
                no_sound: a.no_sound(),
            }
        })
    }

    fn now_playing(&self) -> Option<NowPlaying> {
        self.read_opt(|a| {
            let t = a.now_playing()?;
            let g = group_of(a.library(), t);
            let album = if t.album.trim().is_empty() {
                g.title.clone()
            } else {
                t.album.clone()
            };
            Some(NowPlaying {
                title: track_title(t).to_owned(),
                artist: t.artist.clone(),
                album,
                album_page: album_of(a.library(), t).is_some(),
                credits: a.artists().credits(&t.artist),
                year: if t.year > 0 { t.year } else { g.year },
                cover: self.cover_id(&t.path),
                lrc_name: a.lyrics_file_hint().unwrap_or_default(),
                from: Self::source_name(a),
                index: a.now_playing_row().map_or(0, |r| r + 1),
                count: a.queue().len(),
            })
        })
        .flatten()
    }

    fn lyrics(&self) -> Option<Rc<Lyrics>> {
        self.read_opt(|a| a.lyrics().cloned()).flatten()
    }

    fn list(&self) -> Rc<ListData> {
        self.refresh_list();
        self.cache.borrow().data.clone()
    }

    fn side(&self) -> Rc<ListData> {
        self.refresh_side();
        self.side.borrow().data.clone()
    }

    fn up_next(&self) -> UpNext {
        self.read(|a| {
            if a.now_playing().is_none() {
                return UpNext::default();
            }
            let un = a.up_next(8);
            let q = a.queue();
            UpNext {
                source: Self::source_name(a),
                rows: un
                    .rows
                    .iter()
                    .filter_map(|&r| q.get(r))
                    .map(|t| UpNextRow {
                        title: track_title(t).to_owned(),
                        artist: t.artist.clone(),
                        seconds: track_seconds(t).round() as u32,
                        cover: self.cover_id(&t.path),
                    })
                    .collect(),
                total: un.rows.len() + un.more,
            }
        })
    }

    fn playlists(&self) -> Vec<PlaylistEntry> {
        self.read(|a| {
            let src = a.queue_source().clone();
            a.playlists()
                .iter()
                .map(|l| PlaylistEntry {
                    id: ui_pid(l.id),
                    name: l.list.name.clone(),
                    songs: l.list.len(),
                    view: l.view,
                    playing: src == QueueSource::List(ListRef::User(l.id)),
                })
                .collect()
        })
    }

    fn settings(&self) -> SettingsState {
        self.read(|a| SettingsState {
            folders: a.folders().to_vec(),
            scanning: a.scan_status().scanning,
            background: a.background(),
            close_to_tray: a.close_to_tray(),
            ask_close: a.close_action() == CloseAction::Ask,
            on_top: a.on_top(),
            mini_on_top: a.mini_on_top(),
            over_borderless: a.over_borderless(),
            edge_hide: a.edge_hide(),
            menu_bar: cfg!(target_os = "macos").then(|| (a.menu_bar_buttons(), a.menu_bar_title())),
            tray_only: a.tray_only(),
            tray_icon: a.has_tray_icon(),
            less_motion: a.less_motion(),
            bars: a.bars(),
            artists_tab: a.artists_tab(),
            side_list: a.side_list(),
            global_keys: a.global_keys(),
            same_loudness: a.same_loudness(),
            sleep: a.sleep(),
            album_sort: a.album_sort(),
            resume: a.resume_on_start(),
            language: match a.language() {
                app::Language::Auto => Language::Auto,
                app::Language::English => Language::English,
                app::Language::Chinese => Language::Chinese,
            },
            theme: a.theme_mode(),
            notify: a.notify_on_track_change(),
            update_check: a.update_supported().then(|| a.update_check_enabled()),
            update: a.update_notice().map(|n| UpdateInfo {
                version: n.version,
                notes: n.notes.unwrap_or_default(),
                has_link: n.url.is_some(),
                install: n.install,
                step: n.step,
            }),
        })
    }

    fn cover(&self, id: CoverId, px: u32) -> Option<Rc<CoverImage>> {
        let path = self.cover_path(id)?;
        if px >= BIG_COVER {
            // The next song's too, so that it is there when the song starts.
            self.read_opt(|a| {
                let next = a.up_next(1).rows.first().and_then(|&r| a.queue().get(r));
                if let Some(t) = next.filter(|_| a.now_playing().is_some()) {
                    a.covers().get(&a.cover_source(&t.path), px);
                }
            });
        }
        self.read_opt(|a| match a.covers().get(&a.cover_source(&path), px) {
            // A nearer size is still decoding: wait for it (the screens keep
            // what they got, so an inexact image would stick).
            Cover::Ready {
                bitmap,
                exact: true,
            } => Some(bitmap),
            _ => None,
        })
        .flatten()
    }

    fn no_cover(&self, id: CoverId) -> bool {
        let Some(path) = self.cover_path(id) else {
            return true;
        };
        self.read(|a| a.covers().state(&a.cover_source(&path), 1) == CoverState::None)
    }

    fn spectrum(&self, bands: usize, dt: f32, show: &mut dyn FnMut(&[f32], &[f32])) -> bool {
        let mut bars = self.spectrum.borrow_mut();
        let bars = bars.get_or_insert_with(|| Spectrum::new(bands));
        bars.set_bands(bands);
        let up = self.read_opt(|a| a.update_spectrum(bars, dt));
        show(bars.levels(), bars.peaks());
        up.unwrap_or_else(|| !bars.at_rest())
    }

    fn spectrum_off(&self) -> bool {
        if let Some(bars) = self.spectrum.borrow_mut().as_mut() {
            bars.reset();
        }
        self.read_opt(App::end_spectrum).is_some()
    }

    fn command(&mut self, cmd: Command) {
        // Uninstalled: only the way out is left.
        if self.read_opt(App::is_quitting) == Some(true)
            && !matches!(cmd, Command::Close | Command::Exit)
        {
            return;
        }
        match cmd {
            // ---- transport ----
            Command::PlayPause => self.call(App::play_pause),
            Command::Prev => self.call(App::prev),
            Command::Next => self.call(App::next),
            Command::Seek(s) => self.call(|a| a.seek(s.max(0.0))),
            Command::SeekBy(d) => self.call(|a| {
                if a.now_playing().is_some() {
                    a.seek_by(d);
                }
            }),
            Command::SetVolume(v) => self.call(|a| a.set_volume(v.clamp(0.0, 1.0))),
            Command::VolumeBy(d) => self.call(|a| a.set_volume((a.volume() + d).clamp(0.0, 1.0))),
            Command::SetMuted(m) => self.call(|a| a.set_muted(m)),
            Command::SetShuffle(on) => self.call(|a| a.set_shuffle(on)),
            Command::SetRepeat(r) => self.call(|a| a.set_repeat(app_repeat(r))),

            // ---- navigation ----
            Command::SetTab(t) => self.call(|a| a.set_tab(app_tab(t))),
            Command::SetLyrics(on) => self.call(|a| a.set_lyrics_view(on)),
            Command::PlayingAlbum => {
                let key = self.read_opt(|a| {
                    let lib = a.library();
                    let i = album_of(lib, a.now_playing()?)?;
                    Some(lib.albums().get(i)?.key.clone())
                });
                if let Some(k) = key.flatten() {
                    self.open_album(&k, false);
                }
            }
            Command::OpenArtist(name) => {
                let key = self.read_opt(|a| a.artists().find(&name).map(|x| x.key.clone()));
                if let Some(k) = key.flatten() {
                    self.open_artist(&k, false);
                }
            }
            Command::OpenAlbum(r) => {
                let keep = r.list > SIDE_IDS;
                let artist = self.rows_of(&r).and_then(|(_, refs)| match refs.first() {
                    Some(RowRef::Artist(i)) => {
                        self.read(|a| a.artists().all().get(*i).map(|x| x.key.clone()))
                    }
                    _ => None,
                });
                if let Some(k) = artist {
                    return self.open_artist(&k, keep);
                }
                let key = self.rows_of(&r).and_then(|(_, refs)| {
                    self.read_opt(|a| {
                        let lib = a.library();
                        refs.iter().find_map(|x| match x {
                            RowRef::Album(ai) => lib.albums().get(*ai).map(|al| al.key.clone()),
                            RowRef::Lib(ti) => lib
                                .album_of_track(*ti)
                                .and_then(|ai| lib.albums().get(ai))
                                .map(|al| al.key.clone()),
                            _ => None,
                        })
                    })
                    .flatten()
                });
                if let Some(k) = key {
                    self.open_album(&k, keep);
                }
            }
            Command::CloseAlbum => self.call(App::close_page),
            Command::Search(s) => self.call(|a| {
                let tab = a.nav().tab;
                a.set_search(tab, &s);
            }),
            Command::SetMini(on) => self.call(|a| a.set_mini(on)),

            // ---- list rows ----
            Command::Play(r) => {
                self.play(&r);
                if r.list > SIDE_IDS {
                    // Beside the side list is what plays.
                    self.command(Command::OpenAlbum(r));
                }
            }
            Command::PlayNext(r) => {
                if let Some((ctx, refs)) = self.rows_of(&r) {
                    let tracks = self.tracks_of(&ctx, &refs);
                    self.call(|a| a.play_next(&tracks));
                }
            }
            Command::AddToPlaylist(r, target) => {
                let Some((ctx, refs)) = self.rows_of(&r) else {
                    return;
                };
                let tracks = self.tracks_of(&ctx, &refs);
                match target {
                    Target::Playlist(id) => {
                        if let Some(id) = app_pid(id) {
                            self.call(|a| {
                                a.add_to_playlist(id, &tracks);
                            });
                        }
                    }
                    Target::New(name) => self.call(|a| {
                        a.new_playlist_with(&name, &tracks);
                    }),
                }
            }
            Command::Remove(r) => {
                if let Some((Ctx::List(l), refs)) = self.rows_of(&r) {
                    let rows = Self::list_rows_of(&refs);
                    self.call(|a| {
                        a.remove_rows(l, &rows);
                    });
                }
            }
            Command::Move(r, to) => self.move_rows(&r, to),
            Command::ShowInFolder(r) => {
                if let Some((ctx, refs)) = self.rows_of(&r) {
                    if let Some(t) = self.tracks_of(&ctx, &refs).first() {
                        self.shell.show_in_folder(&t.path);
                    }
                }
            }
            Command::ClearHistory => self.shell.dialog(Dialog::ClearHistory),

            // ---- playlists ----
            Command::ShowPlaylist(id) => {
                if let Some(id) = app_pid(id) {
                    self.call(|a| a.show_playlist(id));
                }
            }
            Command::NewPlaylist(name) => self.call(|a| {
                let id = a.create_playlist(&name);
                a.show_playlist(id);
            }),
            Command::RenamePlaylist(id, name) => {
                if let Some(id) = app_pid(id) {
                    self.call(|a| {
                        a.rename_playlist(id, &name);
                    });
                }
            }
            Command::DeletePlaylist(id) => {
                if let Some(id) = app_pid(id) {
                    self.shell.dialog(Dialog::DeletePlaylist(id));
                }
            }
            Command::KeepPlaylistOrder(id) => {
                if let Some(id) = app_pid(id) {
                    let rows = self.read(|a| self.sorted(a, id));
                    self.call(|a| {
                        let Some(view) = a.playlist(id).map(|l| l.view) else {
                            return;
                        };
                        a.set_playlist_order(id, &rows);
                        let sort = PlaylistSort::Own;
                        a.set_playlist_view(id, PlaylistView { sort, ..view });
                    });
                }
            }
            Command::Locate => {
                let v = self.view();
                if v.lyrics || v.mini || self.list().playing.is_none() {
                    self.call(App::go_to_now_playing);
                }
                self.located.set(self.located.get().wrapping_add(1));
                self.gen.set(self.gen.get() + 1);
            }
            Command::ImportPlaylist => self.shell.dialog(Dialog::ImportPlaylist),
            Command::ExportPlaylist(id) => {
                if let Some(id) = app_pid(id) {
                    self.shell.dialog(Dialog::ExportPlaylist(id));
                }
            }

            // ---- Up next ----
            Command::UpNextPlay(i) => self.call(|a| a.up_next_play(i)),
            Command::UpNextRemove(i) => self.call(|a| a.up_next_remove(i)),
            Command::UpNextMove(f, t) => self.call(|a| a.up_next_move(f, t)),
            Command::PlaySong(key) => self.play_song(key),

            // ---- library, files, settings ----
            Command::AddMusicFolder => self.shell.dialog(Dialog::AddMusicFolder),
            Command::RemoveMusicFolder(i) => self.call(|a| {
                a.remove_music_folder(i);
            }),
            Command::Rescan => self.call(App::rescan),
            Command::OpenSongFolder => {
                if let Some(Some(p)) = self.read_opt(|a| a.now_playing().map(|t| t.path.clone())) {
                    self.shell.show_in_folder(&p);
                }
            }
            Command::OpenPaths(p) => self.call(|a| a.open_paths(&p)),
            Command::ThemeChanged(m) => self.call(|a| a.set_theme_mode(m)),
            Command::SetLanguage(l) => {
                let l = match l {
                    Language::Auto => app::Language::Auto,
                    Language::English => app::Language::English,
                    Language::Chinese => app::Language::Chinese,
                };
                let changed = self.read(|a| a.language() != l);
                self.call(|a| a.set_language(l));
                if changed {
                    self.shell.dialog(Dialog::LanguageNotice);
                }
            }
            Command::SetCloseToTray(on) => self.call(|a| a.set_close_to_tray(on)),
            Command::CloseAnswer { keep, remember } => {
                let mut action = None;
                self.call(|a| action = a.close_answered(keep, remember));
                match action {
                    Some(CloseAction::Keep(to)) => self.shell.to_background(to),
                    Some(_) => self.call(App::quit),
                    None => {}
                }
            }
            Command::SetOnTop(on) => self.call(|a| a.set_on_top(on)),
            Command::SetOverBorderless(on) => self.call(|a| a.set_over_borderless(on)),
            Command::SetEdgeHide(on) => self.call(|a| a.set_edge_hide(on)),
            Command::SetMenuBarButtons(on) => self.call(|a| a.set_menu_bar_buttons(on)),
            Command::SetMenuBarTitle(on) => self.call(|a| a.set_menu_bar_title(on)),
            Command::SetTrayOnly(on) => self.call(|a| a.set_tray_only(on)),
            Command::SetGlobalKeys(on) => self.call(|a| a.set_global_keys(on)),
            Command::SetSideList(on) => {
                self.call(|a| a.set_side_list(on));
                self.gen.set(self.gen.get() + 1);
            }
            Command::SetArtistsTab(on) => self.call(|a| a.set_artists_tab(on)),
            Command::SetBars(on) => self.call(|a| a.set_bars(on)),
            Command::SetPlaylistView(id, view) => {
                if let Some(id) = app_pid(id) {
                    self.call(|a| a.set_playlist_view(id, view));
                }
            }
            Command::SetSameLoudness(on) => self.call(|a| a.set_same_loudness(on)),
            Command::SetAlbumSort(s) => self.call(|a| a.set_album_sort(s)),
            Command::SleepIn(minutes) => self.call(|a| a.sleep_in(minutes)),
            Command::SleepAt(time) => self.call(|a| a.sleep_at(time)),
            Command::SleepAtSongEnd => self.call(App::sleep_at_song_end),
            Command::SleepOff => self.call(App::sleep_off),
            Command::SetResume(on) => self.call(|a| a.set_resume_on_start(on)),
            Command::SetNotify(on) => self.call(|a| a.set_notify_on_track_change(on)),
            Command::SetUpdateCheck(on) => self.call(|a| a.set_update_check(on)),
            Command::OpenUpdate => {
                // Only a page the version file named, and only https.
                let url = self
                    .read_opt(|a| a.update_notice().and_then(|n| n.url))
                    .flatten()
                    .filter(|u| crate::update::is_https(u));
                if let Some(u) = url {
                    self.shell.open_url(&u);
                }
            }
            Command::CheckForUpdates => self.call(|a| {
                a.set_mini(false); // the banner is in the main window
                a.check_for_updates();
            }),
            Command::InstallUpdate => self.call(App::install_update),
            Command::CancelUpdate => self.call(App::cancel_update),
            Command::DismissUpdate => self.call(App::dismiss_update),
            Command::Minimized => {}
            Command::HideToTray => {
                self.shell.to_background(Background::Tray);
                // (The hint speaks of the icon as Windows and Linux have it.
                // On a Mac a click on it opens its menu.)
                if !cfg!(target_os = "macos") {
                    self.call(App::note_closed_to_tray);
                }
            }
            Command::Close => {
                let action = self.read_opt(App::close_action);
                match action {
                    Some(CloseAction::Keep(to)) => {
                        self.shell.to_background(to);
                        if to == Background::Tray {
                            // The first time ever: say where the app went.
                            self.call(App::note_closed_to_tray);
                        }
                    }
                    _ => self.call(App::quit),
                }
            }
            Command::Exit => self.call(App::quit),
        }
    }

    fn uninstall_plan(&self) -> uninstall::Plan {
        self.uninstall_plan_on(&*self.shell.system())
    }

    fn uninstall(&mut self, program: bool) -> uninstall::Report {
        let system = self.shell.system();
        if system.another_instance() {
            return uninstall::Report::busy();
        }
        // The data stays then, so it stays as it is now.
        if self.uninstall_plan_on(&*system).refused {
            self.call(App::save_state);
        }
        self.call(App::retire);
        if !self.read_opt(App::is_quitting).unwrap_or(false) {
            return uninstall::Report::busy();
        }
        // (No borrow of the App from here on: the shell may handle messages
        // while it moves the program.)
        let plan = self.uninstall_plan_on(&*system);
        let report = uninstall::perform(&plan, program, &*system);
        if let Some(p) = report.by_hand.as_deref().and_then(|p| p.to_str()) {
            self.shell.show_in_folder(p);
        }
        if report.is_clean() {
            self.call(App::quit);
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testutil::{write_wav, write_wav_tagged, Harness, TempDir};
    use crate::app::AppEvent;

    /// Runs App calls directly and records their events.
    struct TestShell {
        app: Weak<RefCell<App>>,
        gen: Rc<Cell<u64>>,
        dialogs: Rc<RefCell<Vec<Dialog>>>,
        events: Rc<RefCell<Vec<AppEvent>>>,
        folders: Rc<RefCell<Vec<String>>>,
        hidden: Rc<Cell<u32>>,
        went: Rc<Cell<Option<Background>>>,
        urls: Rc<RefCell<Vec<String>>>,
    }

    impl Shell for TestShell {
        fn app(&self, f: &mut dyn FnMut(&mut App)) {
            let Some(app) = self.app.upgrade() else {
                return;
            };
            let ev = {
                let mut a = app.borrow_mut();
                f(&mut a);
                a.take_events()
            };
            Bridge::note_events(&self.gen, &ev);
            self.events.borrow_mut().extend(ev);
        }
        fn dialog(&self, d: Dialog) {
            self.dialogs.borrow_mut().push(d);
        }
        fn show_in_folder(&self, path: &str) {
            self.folders.borrow_mut().push(path.to_owned());
        }
        fn to_background(&self, how: Background) {
            self.went.set(Some(how));
            self.hidden.set(self.hidden.get() + 1);
        }
        fn open_url(&self, url: &str) {
            self.urls.borrow_mut().push(url.to_owned());
        }
        fn system(&self) -> Box<dyn uninstall::System> {
            Box::new(uninstall::tests::current())
        }
    }

    type Dialogs = Rc<RefCell<Vec<Dialog>>>;

    const FOUR_SONGS: [&str; 4] = [
        "Alpha/01 Dawn.wav",
        "Alpha/02 Noon.wav",
        "Beta/01 Dusk.wav",
        "Beta/02 Night.wav",
    ];

    /// An App with a scanned library, its bridge and what the shell saw.
    struct Fx {
        app: Rc<RefCell<App>>,
        b: Bridge,
        dialogs: Dialogs,
        events: Rc<RefCell<Vec<AppEvent>>>,
        folders: Rc<RefCell<Vec<String>>>,
        went: Rc<Cell<Option<Background>>>,
        hidden: Rc<Cell<u32>>,
        urls: Rc<RefCell<Vec<String>>>,
        host: Rc<crate::app::testutil::FakeHost>,
        music: String,
    }

    /// `files` (relative to `<tmp>/Music`) are written as short WAVs;
    /// `prepare` gets the music and the data directory before the App
    /// exists; `tweak` adjusts its configuration.
    fn fixture(
        tmp: &TempDir,
        files: &[&str],
        prepare: impl FnOnce(&str, &str),
        tweak: impl FnOnce(&mut crate::app::AppConfig),
    ) -> Fx {
        // Most of these tests are about playlists with album headings.
        app::FIRST_VIEW.set(PlaylistView {
            albums: true,
            ..PlaylistView::default()
        });
        let m = tmp.path("Music");
        paths::create_dirs(&m).unwrap();
        for f in files {
            write_wav(&paths::join(&m, f), 0.4, 8000);
        }
        let data = tmp.path("data");
        prepare(&m, &data);
        let mut h = Harness::with_config(&data, Some(&m), tweak);
        h.app.start(&[]);
        h.pump_until("scan", |a, _| {
            !a.scan_status().scanning && a.library().progress().finished
        });
        h.pump_until("tags", |a, _| {
            a.history()
                .list()
                .items()
                .iter()
                .chain(a.playlists().iter().flat_map(|l| l.list.items()))
                .all(|t| t.state != wp_core::track::TrackState::Unloaded)
        });
        h.take();
        let Harness { app, host, .. } = h;
        let app = Rc::new(RefCell::new(app));
        let urls = Rc::new(RefCell::new(Vec::new()));
        let dialogs = Rc::new(RefCell::new(Vec::new()));
        let events = Rc::new(RefCell::new(Vec::new()));
        let folders = Rc::new(RefCell::new(Vec::new()));
        let hidden = Rc::new(Cell::new(0));
        let went = Rc::new(Cell::new(None));
        let gen = Rc::new(Cell::new(0));
        let shell = TestShell {
            app: Rc::downgrade(&app),
            gen: Rc::clone(&gen),
            dialogs: Rc::clone(&dialogs),
            events: Rc::clone(&events),
            folders: Rc::clone(&folders),
            hidden: Rc::clone(&hidden),
            went: Rc::clone(&went),
            urls: Rc::clone(&urls),
        };
        let mut b = Bridge::new(&app, Box::new(shell));
        b.gen = gen;
        Fx {
            app,
            b,
            dialogs,
            events,
            folders,
            hidden,
            went,
            urls,
            host,
            music: m,
        }
    }

    fn setup(tmp: &TempDir) -> (Rc<RefCell<App>>, Bridge, Dialogs) {
        let f = fixture(tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        (f.app, f.b, f.dialogs)
    }

    fn titles(d: &ListData) -> Vec<String> {
        d.rows
            .iter()
            .map(|r| match r {
                Row::Group { title, .. } => format!("[{title}]"),
                Row::Day { label, count } => format!("<{label} {count}>"),
                Row::Track { title, .. } => title.clone(),
                Row::Album { title, songs, .. } => format!("{title}/{songs}"),
                Row::Playlist(e) => format!("{}/{}", e.name, e.songs),
            })
            .collect()
    }

    #[test]
    fn albums_songs_and_album_page() {
        let tmp = TempDir::new("bridge_lists");
        let (app, mut b, _) = setup(&tmp);
        let v = b.view();
        assert_eq!(v.tab, Tab::Albums);
        assert!(!v.empty_library);
        let l = b.list();
        assert_eq!(l.kind, ListKind::Albums);
        assert_eq!(titles(&l), ["Alpha/2", "Beta/2"]);
        assert_eq!(
            l.summary,
            Summary::Albums {
                albums: 2,
                songs: 4
            }
        );
        // Same rows: same Rc.
        assert!(Rc::ptr_eq(&l, &b.list()));

        b.command(Command::OpenAlbum(Rows {
            list: l.id,
            rows: vec![1],
        }));
        assert_eq!(b.view().album.as_deref(), Some("Beta"));
        let page = b.list();
        assert_eq!(page.kind, ListKind::Album);
        assert_eq!(titles(&page), ["[Beta]", "01 Dusk", "02 Night"]);

        // Double click on the second song plays the album from there.
        b.command(Command::Play(Rows {
            list: page.id,
            rows: vec![2],
        }));
        let np = b.now_playing().expect("playing");
        assert_eq!(np.title, "02 Night");
        assert_eq!((np.index, np.count), (2, 2));
        assert_eq!(np.from, "Beta");
        assert_eq!(b.list().playing, Some(2));

        b.command(Command::SetTab(Tab::Songs));
        let s = b.list();
        assert_eq!(s.kind, ListKind::Songs);
        assert_eq!(titles(&s), ["01 Dawn", "01 Dusk", "02 Night", "02 Noon"]);
        assert_eq!(s.playing, Some(2));
        b.command(Command::Search("noon".into()));
        assert_eq!(titles(&b.list()), ["02 Noon"]);
        assert_eq!(b.view().search, "noon");
        // A command for rows of a list that is gone does nothing.
        b.command(Command::Play(Rows {
            list: s.id,
            rows: vec![0],
        }));
        assert_eq!(b.now_playing().unwrap().title, "02 Night");
        drop(app);
    }

    #[test]
    fn playlists_add_move_remove() {
        let tmp = TempDir::new("bridge_playlists");
        let (_app, mut b, dialogs) = setup(&tmp);
        b.command(Command::SetTab(Tab::Songs));
        let s = b.list();
        b.command(Command::AddToPlaylist(
            Rows {
                list: s.id,
                rows: vec![0, 1, 3],
            },
            Target::New("Mix".into()),
        ));
        let pls = b.playlists();
        assert_eq!(pls.len(), 1);
        assert_eq!((pls[0].name.as_str(), pls[0].songs), ("Mix", 3));
        // The Playlist tab shows the first playlist until one is picked.
        b.command(Command::SetTab(Tab::Playlist));
        let v = b.view();
        assert_eq!((v.tab, v.playlist), (Tab::Playlist, pls[0].id));
        let l = b.list();
        assert_eq!(
            titles(&l),
            ["[Alpha]", "01 Dawn", "[Beta]", "01 Dusk", "[Alpha]", "02 Noon"]
        );
        assert_eq!(
            l.rows[5],
            Row::Track {
                number: 1,
                title: "02 Noon".into(),
                artist: String::new(),
                seconds: 0,
                cover: cover_of(&s.rows[3]),
                played_at: String::new(),
                plays: 0,
            }
        );
        // Drag "02 Noon" before "01 Dawn".
        b.command(Command::Move(
            Rows {
                list: l.id,
                rows: vec![5],
            },
            1,
        ));
        let l = b.list();
        assert_eq!(
            titles(&l),
            ["[Alpha]", "02 Noon", "01 Dawn", "[Beta]", "01 Dusk"]
        );
        // Remove the Beta group.
        b.command(Command::Remove(Rows {
            list: l.id,
            rows: vec![3],
        }));
        let l = b.list();
        assert_eq!(titles(&l), ["[Alpha]", "02 Noon", "01 Dawn"]);
        // Play the playlist from its second row.
        b.command(Command::Play(Rows {
            list: l.id,
            rows: vec![2],
        }));
        let np = b.now_playing().unwrap();
        assert_eq!((np.title.as_str(), np.from.as_str()), ("01 Dawn", "Mix"));
        assert!(b.playlists()[0].playing);
        assert_eq!(b.list().playing, Some(2));
        assert_eq!(b.up_next().total, 1); // Repeat all wraps to "02 Noon"
                                          // Deleting goes through the platform's confirmation.
        b.command(Command::DeletePlaylist(b.playlists()[0].id));
        assert!(matches!(
            dialogs.borrow().as_slice(),
            [Dialog::DeletePlaylist(_)]
        ));
    }

    #[test]
    fn playlist_rows_outside_the_library() {
        let tmp = TempDir::new("bridge_outside");
        let (app, mut b, _) = setup(&tmp);
        // Two files the library does not know, in one folder, between two
        // library tracks; select-all names every row once.
        let other = tmp.path("Other");
        let mut tracks: Vec<TrackInfo> = app.borrow().library().tracks()[..2].to_vec();
        for (i, name) in ["x1.wav", "x2.wav"].into_iter().enumerate() {
            let path = paths::join(&other, name);
            write_wav(&path, 0.4, 8000);
            tracks.insert(
                1 + i,
                TrackInfo {
                    path,
                    title: format!("Outside {}", i + 1),
                    ..TrackInfo::default()
                },
            );
        }
        let id = app.borrow_mut().new_playlist_with("Mixed", &tracks);
        app.borrow_mut().show_playlist(id);
        b.command(Command::SetTab(Tab::Playlist));
        let l = b.list();
        assert_eq!(
            titles(&l),
            [
                "[Alpha]",
                "01 Dawn",
                "[Other]",
                "Outside 1",
                "Outside 2",
                "[Alpha]",
                "02 Noon"
            ]
        );
        // Play the second outside file: its row is the playing one.
        b.command(Command::Play(Rows {
            list: l.id,
            rows: vec![4],
        }));
        assert_eq!(b.now_playing().unwrap().title, "Outside 2");
        let l = b.list();
        assert_eq!(l.playing, Some(4));
        // Rows named twice (a header and its rows) come back once, in order.
        let all = Rows {
            list: l.id,
            rows: (0..l.rows.len()).collect(),
        };
        let (_, refs) = b.rows_of(&all).unwrap();
        assert_eq!(refs, (0..4).map(RowRef::List).collect::<Vec<_>>());
    }

    #[test]
    fn history_days_and_transport() {
        let tmp = TempDir::new("bridge_history");
        let (app, mut b, _) = setup(&tmp);
        let l = b.list();
        b.command(Command::Play(Rows {
            list: l.id,
            rows: vec![0],
        }));
        // The engine reports the start: history records it.
        app.borrow_mut().render_for_test(0.1);
        b.gen.set(b.gen.get() + 1);
        b.command(Command::SetTab(Tab::History));
        let h = b.list();
        assert_eq!(h.kind, ListKind::History);
        assert_eq!(titles(&h), ["<Today 1>", "01 Dawn"]);
        assert_eq!(h.summary, Summary::History { plays: 1, days: 1 });
        let p = b.player();
        assert!(p.can_play);
        b.command(Command::SetShuffle(true));
        b.command(Command::SetRepeat(Repeat::One));
        let p = b.player();
        assert!(p.shuffle);
        assert_eq!(p.repeat, Repeat::One);
        b.command(Command::SetVolume(0.5));
        b.command(Command::VolumeBy(-0.1));
        assert!((b.player().volume - 0.4).abs() < 1e-3);
        let up = b.up_next();
        assert_eq!(up.source, "Alpha");
        b.command(Command::SetMini(true));
        assert!(b.view().mini);
        let s = b.settings();
        assert_eq!(s.folders.len(), 1);
        assert!(!s.scanning);
    }

    #[test]
    fn day_labels() {
        let t = shell::civil_time(1_766_000_000, 0); // a Wednesday in Dec 2025
        assert_eq!(day_label(&t, 0), "Today");
        assert_eq!(day_label(&t, 1), "Yesterday");
        assert_eq!(day_label(&t, 3), "Wednesday, 17 Dec");
        assert_eq!(day_label(&t, 300), "Wednesday, 17 Dec");
        assert_eq!(day_label(&t, 365), "Wednesday, 17 Dec 2025");
        assert_eq!(app_pid(ui_pid(PlaylistId(0))), Some(PlaylistId(0)));
        assert_eq!(app_pid(0), None);
    }

    // ---- helpers for the tests below ---------------------------------------

    fn rows(d: &ListData, rows: &[usize]) -> Rows {
        Rows {
            list: d.id,
            rows: rows.to_vec(),
        }
    }

    fn lib_track(f: &Fx, title: &str) -> TrackInfo {
        f.app
            .borrow()
            .library()
            .tracks()
            .iter()
            .find(|t| track_title(t) == title)
            .unwrap_or_else(|| panic!("no {title}"))
            .clone()
    }

    fn outside(dir: &str, name: &str, title: &str, album: &str) -> TrackInfo {
        TrackInfo {
            path: paths::join(dir, name),
            title: title.into(),
            album: album.into(),
            state: wp_core::track::TrackState::Loaded,
            ..TrackInfo::default()
        }
    }

    /// Creates a playlist of `tracks` and shows it on the Playlist tab.
    fn show_list(f: &mut Fx, name: &str, tracks: &[TrackInfo]) -> PlaylistId {
        let id = f.app.borrow_mut().new_playlist_with(name, tracks);
        f.app.borrow_mut().show_playlist(id);
        f.app.borrow_mut().take_events();
        f.b.gen.set(f.b.gen.get() + 1);
        id
    }

    fn list_rows(refs: &[RowRef]) -> Vec<usize> {
        Bridge::list_rows_of(refs)
    }

    fn cover_of(r: &Row) -> CoverId {
        match r {
            Row::Group { cover, .. } | Row::Track { cover, .. } | Row::Album { cover, .. } => {
                *cover
            }
            Row::Day { .. } | Row::Playlist(_) => CoverId::NONE,
        }
    }

    fn playlist_titles(f: &Fx, id: PlaylistId) -> Vec<String> {
        f.app
            .borrow()
            .playlist(id)
            .unwrap()
            .list
            .items()
            .iter()
            .map(|t| track_title(t).to_owned())
            .collect()
    }

    // ---- which rows a command means ------------------------------------------

    #[test]
    fn selections_name_each_row_once_in_the_order_given() {
        let tmp = TempDir::new("bridge_rows_of");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        let t = |n: &str| lib_track(&f, n);
        // Dawn appears twice (the same song added twice).
        let tracks = [
            t("01 Dawn"),
            t("02 Noon"),
            t("01 Dusk"),
            t("01 Dawn"),
            t("02 Night"),
        ];
        show_list(&mut f, "Mix", &tracks);
        let l = f.b.list();
        assert_eq!(
            titles(&l),
            [
                "[Alpha]", "01 Dawn", "02 Noon", "[Beta]", "01 Dusk", "[Alpha]", "01 Dawn",
                "[Beta]", "02 Night"
            ]
        );
        let of = |r: &[usize]| list_rows(&f.b.rows_of(&rows(&l, r)).unwrap().1);
        // Select all: every song once, in list order (headers add nothing).
        assert_eq!(of(&(0..9).collect::<Vec<_>>()), [0, 1, 2, 3, 4]);
        // The order asked for is kept.
        assert_eq!(of(&[8, 7, 6, 5, 4, 3, 2, 1, 0]), [4, 3, 2, 1, 0]);
        assert_eq!(of(&[6, 1]), [3, 0], "the two copies are two rows");
        // A header stands for the rows under it, up to the next header.
        assert_eq!(of(&[0]), [0, 1]);
        assert_eq!(of(&[3]), [2]);
        assert_eq!(of(&[7]), [4]);
        // A header and its own rows, rows given twice.
        assert_eq!(of(&[0, 1, 0, 2, 1, 2, 2]), [0, 1]);
        assert_eq!(of(&[2, 0]), [1, 0]);
        // Rows that do not exist are skipped.
        assert_eq!(of(&[100, 2, usize::MAX, 9]), [1]);
        assert!(of(&[]).is_empty());
        // Rows of a list that is no longer on screen mean nothing.
        for stale in [0, l.id + 1, u64::MAX] {
            assert!(f
                .b
                .rows_of(&Rows {
                    list: stale,
                    rows: vec![1]
                })
                .is_none());
        }

        // On the Songs tab a row is a library track; on Albums an album.
        f.b.command(Command::SetTab(Tab::Songs));
        let s = f.b.list();
        let (ctx, refs) = f.b.rows_of(&rows(&s, &[3, 0, 3, 1, 0])).unwrap();
        assert_eq!(ctx, Ctx::Songs);
        assert_eq!(refs.len(), 3);
        assert!(refs.iter().all(|r| matches!(r, RowRef::Lib(_))));
        let got: Vec<String> =
            f.b.tracks_of(&ctx, &refs)
                .iter()
                .map(|t| track_title(t).to_owned())
                .collect();
        assert_eq!(got, ["02 Noon", "01 Dawn", "01 Dusk"]);
        assert!(
            f.b.rows_of(&rows(&l, &[1])).is_none(),
            "the playlist's rows are gone"
        );
        f.b.command(Command::SetTab(Tab::Albums));
        let a = f.b.list();
        let (ctx, refs) = f.b.rows_of(&rows(&a, &[1, 0, 1])).unwrap();
        let got: Vec<String> =
            f.b.tracks_of(&ctx, &refs)
                .iter()
                .map(|t| track_title(t).to_owned())
                .collect();
        assert_eq!(got, ["01 Dusk", "02 Night", "01 Dawn", "02 Noon"]);
    }

    #[test]
    fn select_all_on_a_long_playlist() {
        let tmp = TempDir::new("bridge_select_all");
        let mut f = fixture(&tmp, &[], |_, _| {}, |_| {});
        // 3 000 songs in 300 albums of 10, none of them in the library.
        let n = 3000;
        let tracks: Vec<TrackInfo> = (0..n)
            .map(|i| {
                outside(
                    &tmp.path(&format!("far/album {:03}", i / 10)),
                    &format!("{i:04}.mp3"),
                    &format!("Song {i:04}"),
                    &format!("Album {:03}", i / 10),
                )
            })
            .collect();
        let id = show_list(&mut f, "Long", &tracks);
        let l = f.b.list();
        assert_eq!(l.rows.len(), n + 300);
        assert_eq!(
            l.summary,
            Summary::Songs {
                songs: n,
                seconds: 0
            }
        );
        // Numbers restart in every group.
        assert!(matches!(&l.rows[0], Row::Group { title, .. } if title == "Album 000"));
        assert!(
            matches!(&l.rows[10], Row::Track { number: 10, title, .. } if title == "Song 0009")
        );
        assert!(matches!(&l.rows[11], Row::Group { title, .. } if title == "Album 001"));
        assert!(matches!(&l.rows[12], Row::Track { number: 1, .. }));
        // Ctrl+A names every row, headers included.
        let all = rows(&l, &(0..l.rows.len()).collect::<Vec<_>>());
        let (_, refs) = f.b.rows_of(&all).unwrap();
        assert_eq!(list_rows(&refs), (0..n).collect::<Vec<_>>());
        // Play next with everything selected queues each song once.
        f.b.command(Command::PlayNext(all.clone()));
        assert_eq!(f.app.borrow().queue().len(), n);
        // Removing the selection empties the playlist.
        f.b.command(Command::Remove(all));
        assert!(f.app.borrow().playlist(id).unwrap().list.is_empty());
        let l = f.b.list();
        assert!(l.rows.is_empty());
        assert_eq!(
            l.summary,
            Summary::Songs {
                songs: 0,
                seconds: 0
            }
        );
    }

    // ---- grouped playlist rows -------------------------------------------------

    #[test]
    fn playlist_groups_numbers_and_summary() {
        let tmp = TempDir::new("bridge_groups");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        let far = tmp.path("far");
        let mut tagged = outside(&far, "a.flac", "Tagged One", "Field Notes");
        tagged.artist = "Ines Okafor".into();
        tagged.album_artist = "Various Hands".into();
        tagged.year = 2019;
        tagged.duration = 61.4;
        let mut tagged2 = outside(
            &tmp.path("elsewhere"),
            "b.flac",
            "Tagged Two",
            "Field Notes",
        );
        tagged2.album_artist = "Various Hands".into();
        tagged2.duration = 59.6;
        let mut other_artist = outside(&far, "c.flac", "Same Name", "Field Notes");
        other_artist.album_artist = "Someone Else".into();
        let untagged1 = outside(&tmp.path("far/Loose Files"), "x1.mp3", "", "");
        let untagged2 = outside(&tmp.path("far/Loose Files"), "x2.mp3", "", "  ");
        let mut cue = outside(&far, "image.flac", "Cue Part", "Field Notes");
        cue.album_artist = "Various Hands".into();
        cue.cue = true;
        cue.start = 30.0;
        cue.end = 100.0;
        cue.duration = 999.0;
        let tracks = [
            lib_track(&f, "02 Noon"),
            lib_track(&f, "01 Dawn"),
            tagged.clone(),
            tagged2,
            other_artist,
            untagged1,
            untagged2,
            cue,
            lib_track(&f, "01 Dawn"),
            lib_track(&f, "01 Dawn"),
        ];
        show_list(&mut f, "Groups", &tracks);
        let l = f.b.list();
        assert_eq!(l.kind, ListKind::Playlist);
        assert_eq!(
            titles(&l),
            [
                "[Alpha]",
                "02 Noon",
                "01 Dawn",
                // Same album title and album artist: one group, wherever
                // the files are.
                "[Field Notes]",
                "Tagged One",
                "Tagged Two",
                // Same title, another album artist: another album.
                "[Field Notes]",
                "Same Name",
                // No album tag: the folder.
                "[Loose Files]",
                "x1",
                "x2",
                "[Field Notes]",
                "Cue Part",
                // The same song twice in a row stays in one group.
                "[Alpha]",
                "01 Dawn",
                "01 Dawn",
            ]
        );
        let numbers: Vec<u32> = l
            .rows
            .iter()
            .map(|r| match r {
                Row::Track { number, .. } => *number,
                _ => 0,
            })
            .collect();
        assert_eq!(numbers, [0, 1, 2, 0, 1, 2, 0, 1, 0, 1, 2, 0, 1, 0, 1, 2]);
        assert_eq!(
            l.rows[3],
            Row::Group {
                title: "Field Notes".into(),
                artist: "Various Hands".into(),
                year: 2019,
                cover: cover_of(&l.rows[4]),
            }
        );
        assert!(
            matches!(&l.rows[4], Row::Track { artist, seconds: 61, .. } if artist == "Ines Okafor")
        );
        assert!(matches!(&l.rows[5], Row::Track { seconds: 60, .. }));
        // A CUE track's length is its own part of the file.
        assert!(matches!(&l.rows[12], Row::Track { seconds: 70, .. }));
        // The library tracks are 0.4 s long: they round to 0.
        assert_eq!(
            l.summary,
            Summary::Songs {
                songs: 10,
                seconds: 61 + 60 + 70
            }
        );
        assert_eq!(l.playing, None);

        // A search regroups what is left and counts only that.
        f.b.command(Command::Search("dawn".into()));
        let s = f.b.list();
        assert_eq!(titles(&s), ["[Alpha]", "01 Dawn", "01 Dawn", "01 Dawn"]);
        assert_eq!(
            s.summary,
            Summary::Songs {
                songs: 3,
                seconds: 0
            }
        );
        assert_ne!(s.id, l.id);
        // The rows still stand for the right playlist rows.
        let (_, refs) = f.b.rows_of(&rows(&s, &[0])).unwrap();
        assert_eq!(list_rows(&refs), [1, 8, 9]);
        f.b.command(Command::Search("tagged".into()));
        assert_eq!(
            titles(&f.b.list()),
            ["[Field Notes]", "Tagged One", "Tagged Two"]
        );
        f.b.command(Command::Search("no such thing".into()));
        let none = f.b.list();
        assert!(none.rows.is_empty());
        assert_eq!(
            none.summary,
            Summary::Songs {
                songs: 0,
                seconds: 0
            }
        );
        assert!(!f.b.view().empty_library);
        // Clearing the search brings the same rows back.
        f.b.command(Command::Search(String::new()));
        assert_eq!(f.b.list().rows, l.rows);
    }

    /// Gives [`FOUR_SONGS`] their folders as albums.
    fn tag_albums(music: &str) {
        for f in FOUR_SONGS {
            let (path, album) = (paths::join(music, f), f.split('/').next().unwrap());
            write_wav_tagged(&path, 0.4, 8000, paths::stem(f), "", album);
        }
    }

    #[test]
    fn a_song_has_its_own_cover_in_every_view() {
        let tmp = TempDir::new("bridge_cover_ids");
        let mut f = fixture(&tmp, &FOUR_SONGS, |music, _| tag_albums(music), |_| {});
        let far = tmp.path("far");
        let tracks = [
            lib_track(&f, "01 Dawn"),
            lib_track(&f, "02 Noon"),
            lib_track(&f, "01 Dusk"),
            outside(&far, "p.flac", "Far One", "Far Album"),
            outside(&far, "q.flac", "Far Two", "Far Album"),
            lib_track(&f, "02 Noon"),
        ];
        show_list(&mut f, "Covers", &tracks);
        let l = f.b.list();
        let c: Vec<CoverId> = l.rows.iter().map(cover_of).collect();
        // [Alpha] Dawn Noon [Beta] Dusk [Far Album] One Two [Alpha] Noon
        assert_eq!(c.len(), 10);
        assert!(c.iter().all(|id| *id != CoverId::NONE));
        // A heading shows its album's first song, and each song itself.
        assert_eq!(c[0], c[1]);
        assert_ne!(c[1], c[2], "songs of one album may have different covers");
        assert_eq!(c[3], c[4]);
        assert_ne!(c[0], c[3], "another album, another cover");
        assert_eq!((c[8], c[9]), (c[0], c[2]), "the same again further down");
        assert_eq!(c[5], c[6]);
        assert_ne!(c[6], c[7]);
        assert!(c[6] != c[0] && c[6] != c[3] && c[7] != c[0] && c[7] != c[3]);

        // Every other view gives a song the same id, so the screens decode
        // and keep one image for it.
        let noon = c[2];
        let alpha = c[0];
        let beta = c[3];
        f.b.command(Command::Play(rows(&l, &[1])));
        assert_eq!(f.b.now_playing().unwrap().cover, alpha);
        let up = f.b.up_next();
        let up_covers: Vec<CoverId> = up.rows.iter().map(|r| r.cover).collect();
        assert_eq!(up_covers, [noon, beta, c[6], c[7], noon]);
        f.b.command(Command::SetTab(Tab::Songs));
        let s = f.b.list();
        assert_eq!(titles(&s), ["01 Dawn", "01 Dusk", "02 Night", "02 Noon"]);
        let night = cover_of(&s.rows[2]);
        assert!(!c.contains(&night));
        assert_eq!(
            s.rows.iter().map(cover_of).collect::<Vec<_>>(),
            [alpha, beta, night, noon]
        );
        f.b.command(Command::SetTab(Tab::Albums));
        let a = f.b.list();
        assert_eq!(
            a.rows.iter().map(cover_of).collect::<Vec<_>>(),
            [alpha, beta]
        );
        f.b.command(Command::OpenAlbum(rows(&a, &[1])));
        let page = f.b.list();
        let covers = |l: &ListData| l.rows.iter().map(cover_of).collect::<Vec<_>>();
        assert_eq!(covers(&page), [beta, beta, night]);
        // The ids do not change when the list is built again.
        f.b.gen.set(f.b.gen.get() + 1);
        assert_eq!(covers(&f.b.list()), [beta, beta, night]);
        f.b.command(Command::SetTab(Tab::Playlist));
        assert_eq!(f.b.list().rows.iter().map(cover_of).collect::<Vec<_>>(), c);
    }

    /// Waits for the cover worker (the fixture has no message loop).
    fn wait_cover(f: &Fx, id: CoverId, px: u32) -> Option<Rc<CoverImage>> {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            f.app.borrow_mut().handle_wake(app::Wake::Covers);
            let path = f.b.cover_path(id)?;
            let state = f.app.borrow().covers().state(&path, px);
            if let Some(img) = f.b.cover(id, px) {
                return Some(img);
            }
            if state == crate::covers::CoverState::None {
                return None;
            }
            assert!(
                std::time::Instant::now() < end,
                "cover {id:?} never decoded"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// An album is asked for its cover by its first song. If that has none,
    /// the others are asked.
    #[test]
    fn the_cover_of_another_song_stands_in() {
        let tmp = TempDir::new("bridge_cover_other");
        let n = std::sync::Arc::default();
        let f = fixture(
            &tmp,
            &[],
            |music, _| {
                for no in 1..=3 {
                    let file = paths::join(music, &format!("Set/CD{no}/{no}.wav"));
                    write_wav_tagged(&file, 0.2, 8000, "Song", "Someone", "Set");
                }
                let art = crate::covers::fake::image(600, 600, 0x20_40_60);
                std::fs::write(paths::join(music, "Set/CD3/cover.jpg"), art).unwrap();
            },
            move |cfg| cfg.covers = Some(crate::covers::fake::factory(n)),
        );
        let l = f.b.list();
        assert_eq!((l.kind, l.rows.len()), (ListKind::Albums, 1));
        let id = cover_of(&l.rows[0]);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while f.b.cover(id, 64).is_none() {
            assert!(std::time::Instant::now() < end, "no cover");
            f.app.borrow_mut().handle_wake(app::Wake::Covers);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    fn cover_images_are_shared_not_copied() {
        let tmp = TempDir::new("bridge_cover_images");
        let decodes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = std::sync::Arc::clone(&decodes);
        let f = fixture(
            &tmp,
            &FOUR_SONGS,
            |music, _| {
                std::fs::write(
                    paths::join(music, "Alpha/cover.jpg"),
                    crate::covers::fake::image(600, 600, 0x20_40_60),
                )
                .unwrap();
            },
            move |cfg| cfg.covers = Some(crate::covers::fake::factory(n)),
        );
        let l = f.b.list();
        assert_eq!(titles(&l), ["Alpha/2", "Beta/2"]);
        let (alpha, beta) = (cover_of(&l.rows[0]), cover_of(&l.rows[1]));
        // No cover id, or one that was never handed out: nothing.
        assert!(f.b.cover(CoverId::NONE, 64).is_none());
        assert!(f.b.cover(CoverId(9_999), 64).is_none());
        assert!(f.b.cover(CoverId(u64::MAX), 64).is_none());
        // The first request starts the decoding and has nothing yet.
        assert!(f.b.cover(alpha, 64).is_none());
        let img = wait_cover(&f, alpha, 64).expect("Alpha has a cover");
        assert_eq!((img.w, img.h), (64, 64));
        // Asking again gives the very same pixels: no copy per row or frame.
        for _ in 0..3 {
            assert!(Rc::ptr_eq(&img, &f.b.cover(alpha, 64).unwrap()));
        }
        // … and they are the cover cache's own.
        let path = f.b.cover_path(alpha).unwrap();
        match f.app.borrow().covers().get(&path, 64) {
            Cover::Ready { bitmap, exact } => {
                assert!(exact);
                assert!(Rc::ptr_eq(&bitmap, &img));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(f.app.borrow().covers().memory(), 64 * 64 * 4);
        let after_first = decodes.load(std::sync::atomic::Ordering::SeqCst);
        // Another size is not answered with the wrong one meanwhile (the
        // screens keep what they get).
        assert!(f.b.cover(alpha, 300).is_none());
        let big = wait_cover(&f, alpha, 300).expect("the large size");
        assert!(big.w > 64);
        assert!(!Rc::ptr_eq(&big, &img));
        assert!(
            Rc::ptr_eq(&img, &f.b.cover(alpha, 64).unwrap()),
            "the small one is still there"
        );
        assert!(
            Rc::ptr_eq(&img, &f.b.cover(alpha, 60).unwrap()),
            "same size bucket"
        );
        // An album without a picture has none, and is not decoded again
        // and again.
        assert!(wait_cover(&f, beta, 64).is_none());
        let settled = decodes.load(std::sync::atomic::Ordering::SeqCst);
        assert!(settled >= after_first);
        for _ in 0..5 {
            assert!(f.b.cover(beta, 64).is_none());
            assert!(f.b.cover(alpha, 64).is_some());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(decodes.load(std::sync::atomic::Ordering::SeqCst), settled);

        // Without a cover decoder (or once the App is gone) there are none.
        let tmp2 = TempDir::new("bridge_cover_none");
        let f2 = fixture(&tmp2, &FOUR_SONGS, |_, _| {}, |_| {});
        let id = cover_of(&f2.b.list().rows[0]);
        assert_ne!(id, CoverId::NONE);
        assert!(f2.b.cover(id, 64).is_none());
        let Fx { app, b, .. } = f;
        drop(app);
        assert!(b.cover(alpha, 64).is_none());
    }

    // ---- what an event batch refreshes ---------------------------------------

    #[test]
    fn events_that_do_and_do_not_rebuild_the_list() {
        use crate::app::{PlayModes, ScanStatus};
        let gen = Cell::new(7u64);
        // Nothing to do: the screens animate the position themselves.
        assert!(!Bridge::note_events(&gen, &[]));
        assert!(!Bridge::note_events(
            &gen,
            &[
                AppEvent::Position {
                    position: 1.0,
                    duration: 2.0
                },
                AppEvent::LyricLine(Some(3)),
                AppEvent::LyricLine(None),
            ]
        ));
        assert_eq!(gen.get(), 7);
        // A repaint, but the rows on screen are the same.
        for e in [
            AppEvent::CoverReady,
            AppEvent::VolumeChanged,
            AppEvent::ModesChanged(PlayModes::default()),
            AppEvent::ScanProgress(ScanStatus {
                scanning: true,
                files_found: 5,
                files_done: 1,
            }),
            AppEvent::LyricsChanged,
            AppEvent::ThemeChanged(wp_ui::theme::Mode::Dark),
            AppEvent::SettingsChanged,
            AppEvent::DeviceError("no device".into()),
            AppEvent::ShowWindow,
            AppEvent::Quit,
        ] {
            assert!(Bridge::note_events(&gen, std::slice::from_ref(&e)), "{e:?}");
            assert_eq!(gen.get(), 7, "{e:?}");
        }
        // The rows (or the playing mark, the counts) may have changed.
        let rebuild = [
            AppEvent::TrackChanged,
            AppEvent::PlayState(EnginePlayState::Paused),
            AppEvent::LibraryChanged,
            AppEvent::PlaylistsChanged,
            AppEvent::PlaylistContent(ListRef::History),
            AppEvent::PlaylistContent(ListRef::User(PlaylistId(1))),
            AppEvent::QueueChanged,
            AppEvent::SearchChanged(app::Tab::Songs),
            AppEvent::NavChanged,
            AppEvent::TrackFailed {
                path: "x".into(),
                message: "y".into(),
            },
        ];
        for (i, e) in rebuild.iter().enumerate() {
            assert!(Bridge::note_events(&gen, std::slice::from_ref(e)), "{e:?}");
            assert_eq!(gen.get(), 8 + i as u64, "{e:?}");
        }
        // A mixed batch: one look is enough to know both.
        let gen = Cell::new(u64::MAX);
        assert!(Bridge::note_events(
            &gen,
            &[
                AppEvent::Position {
                    position: 0.0,
                    duration: 0.0
                },
                AppEvent::QueueChanged,
                AppEvent::VolumeChanged,
            ]
        ));
        assert_eq!(gen.get(), 0, "the counter wraps instead of overflowing");
    }

    #[test]
    fn the_list_is_rebuilt_only_when_it_has_to_be() {
        let tmp = TempDir::new("bridge_rebuild");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        f.b.command(Command::SetTab(Tab::Songs));
        let l = f.b.list();
        let gen = f.b.gen.get();
        // Volume, modes, theme, mini mode's own events: the same list object
        // (the screens keep their selection and scroll position).
        f.b.command(Command::SetVolume(0.3));
        f.b.command(Command::SetMuted(true));
        f.b.command(Command::SetShuffle(true));
        f.b.command(Command::SetRepeat(Repeat::Off));
        assert_eq!(
            f.b.gen.get(),
            gen + 2,
            "volume and mute are not looked at; Shuffle and Repeat change Up next"
        );
        assert!(Rc::ptr_eq(&l, &f.b.list()));
        f.b.command(Command::SetShuffle(false));
        let gen = f.b.gen.get();
        // Something changed that left the rows alone: same id, same object.
        f.b.command(Command::SetMini(true));
        f.b.command(Command::SetLyrics(true));
        f.b.command(Command::SetLyrics(false));
        assert!(f.b.gen.get() > gen);
        assert!(Rc::ptr_eq(&l, &f.b.list()));
        // Playing a row: the same rows and id, a new playing mark.
        f.b.command(Command::Play(rows(&l, &[1])));
        let p = f.b.list();
        assert_eq!((p.id, &p.rows), (l.id, &l.rows));
        assert_eq!(p.playing, Some(1));
        assert!(!Rc::ptr_eq(&l, &p));
        // Row commands quoting the id from before still work.
        f.b.command(Command::Play(rows(&l, &[3])));
        assert_eq!(f.b.now_playing().unwrap().title, "02 Noon");
        assert_eq!(f.b.list().playing, Some(3));
        // Pause / resume: nothing on the list changes.
        let before = f.b.list();
        f.b.command(Command::PlayPause);
        f.b.command(Command::PlayPause);
        assert!(Rc::ptr_eq(&before, &f.b.list()));
        // A search changes the rows: a new id; clearing it, another one
        // (old row numbers must not be trusted across the two).
        f.b.command(Command::Search("d".into()));
        let s = f.b.list();
        assert_ne!(s.id, l.id);
        f.b.command(Command::Search(String::new()));
        let again = f.b.list();
        assert_eq!(again.rows, l.rows);
        assert!(again.id != s.id && again.id != l.id);
        // Without any event nothing is rebuilt, whatever changed behind.
        let id = f.app.borrow_mut().create_playlist("Unseen");
        f.app.borrow_mut().show_playlist(id);
        assert!(Rc::ptr_eq(&again, &f.b.list()));
        let ev = f.app.borrow_mut().take_events();
        assert!(Bridge::note_events(&f.b.generation(), &ev));
        assert_eq!(f.b.list().kind, ListKind::Playlist);
    }

    // ---- the playing row -----------------------------------------------------

    #[test]
    fn the_playing_row_on_every_tab() {
        let tmp = TempDir::new("bridge_playing");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        let far = tmp.path("far/one.wav");
        write_wav(&far, 0.4, 8000);
        let tracks = [
            lib_track(&f, "01 Dusk"),
            lib_track(&f, "02 Noon"),
            outside(&tmp.path("far"), "one.wav", "Far One", ""),
            lib_track(&f, "02 Noon"),
        ];
        let id = show_list(&mut f, "Marks", &tracks);
        let l = f.b.list();
        assert_eq!(
            titles(&l),
            ["[Beta]", "01 Dusk", "[Alpha]", "02 Noon", "[far]", "Far One", "[Alpha]", "02 Noon"]
        );
        assert_eq!(l.playing, None);
        assert!(f.b.now_playing().is_none());
        assert!(f.b.playlists().iter().all(|p| !p.playing));

        // Double click on "02 Noon": the playlist plays from there.
        f.b.command(Command::Play(rows(&l, &[3])));
        let np = f.b.now_playing().unwrap();
        assert_eq!(
            (np.title.as_str(), np.album.as_str(), np.from.as_str()),
            ("02 Noon", "Alpha", "Marks")
        );
        assert_eq!((np.index, np.count), (2, 4));
        assert_eq!(np.lrc_name, "02 Noon.lrc");
        assert_eq!(f.b.list().playing, Some(3), "the first row of that song");
        assert!(f.b.playlists()[0].playing);
        assert_eq!(f.b.player().state, PlayState::Playing);
        // Songs: the song's row. Albums: its album. Album page: its row.
        f.b.command(Command::SetTab(Tab::Songs));
        assert_eq!(f.b.list().playing, Some(3)); // Dawn, Dusk, Night, Noon
        f.b.command(Command::Search("d".into()));
        assert_eq!(titles(&f.b.list()), ["01 Dawn", "01 Dusk"]);
        assert_eq!(f.b.list().playing, None, "hidden by the search");
        f.b.command(Command::Search(String::new()));
        f.b.command(Command::SetTab(Tab::Albums));
        let albums = f.b.list();
        assert_eq!(albums.playing, Some(0));
        f.b.command(Command::OpenAlbum(rows(&albums, &[1])));
        assert_eq!(f.b.list().playing, None, "another album's page");
        f.b.command(Command::CloseAlbum);
        f.b.command(Command::OpenAlbum(rows(&f.b.list(), &[0])));
        assert_eq!(titles(&f.b.list()), ["[Alpha]", "01 Dawn", "02 Noon"]);
        assert_eq!(f.b.list().playing, Some(2));

        // Next: the file outside the library. No library row is marked.
        f.b.command(Command::Next);
        let np = f.b.now_playing().unwrap();
        assert_eq!((np.title.as_str(), np.album.as_str()), ("Far One", "far"));
        assert_eq!(np.index, 3);
        assert_eq!(f.b.list().playing, None);
        f.b.command(Command::CloseAlbum);
        assert_eq!(f.b.list().playing, None);
        f.b.command(Command::SetTab(Tab::Songs));
        assert_eq!(f.b.list().playing, None);
        f.b.command(Command::SetTab(Tab::Playlist));
        assert_eq!(f.b.list().playing, Some(5));

        // Stopping keeps the song selected (and marked); the transport shows
        // stopped.
        f.app.borrow_mut().stop();
        f.b.gen.set(f.b.gen.get() + 1);
        assert_eq!(f.b.player().state, PlayState::Stopped);
        assert_eq!(f.b.list().playing, Some(5));
        // Removing the playing song from the playlist: no mark, the music
        // (the queue's copy) is untouched.
        f.b.command(Command::Remove(rows(&f.b.list(), &[5])));
        let l = f.b.list();
        assert_eq!(
            titles(&l),
            ["[Beta]", "01 Dusk", "[Alpha]", "02 Noon", "02 Noon"]
        );
        assert_eq!(l.playing, None);
        assert_eq!(f.b.now_playing().unwrap().title, "Far One");
        assert_eq!(playlist_titles(&f, id), ["01 Dusk", "02 Noon", "02 Noon"]);
        // Another playlist that holds the playing song marks it too, without
        // being "the playlist that is playing".
        let other = [outside(&tmp.path("far"), "one.wav", "Far One", "")];
        show_list(&mut f, "Other", &other);
        assert_eq!(f.b.list().playing, Some(1));
        let pls = f.b.playlists();
        assert_eq!(
            pls.iter().map(|p| p.playing).collect::<Vec<_>>(),
            [true, false]
        );
        assert_eq!(pls.iter().map(|p| p.songs).collect::<Vec<_>>(), [3, 1]);
    }

    // ---- search ----------------------------------------------------------------

    #[test]
    fn each_tab_keeps_its_own_search() {
        let tmp = TempDir::new("bridge_search");
        let mut f = fixture(
            &tmp,
            &[
                "Alpha/01 Dawn.wav",
                "Alpha/02 Noon.wav",
                "Beta/01 Dusk.wav",
                "夜航/灯塔.wav",
            ],
            |_, _| {},
            |_| {},
        );
        let all = [
            lib_track(&f, "01 Dawn"),
            lib_track(&f, "01 Dusk"),
            lib_track(&f, "灯塔"),
        ];
        show_list(&mut f, "One", &all);
        f.b.command(Command::Search("dusk".into()));
        assert_eq!(titles(&f.b.list()), ["[Beta]", "01 Dusk"]);
        f.b.command(Command::SetTab(Tab::Songs));
        assert_eq!(f.b.view().search, "");
        assert_eq!(f.b.list().rows.len(), 4);
        // Any case, CJK, and a search that is only spaces.
        f.b.command(Command::Search("NOON".into()));
        assert_eq!(titles(&f.b.list()), ["02 Noon"]);
        assert_eq!(f.b.list().summary, Summary::Library { songs: 1 });
        f.b.command(Command::Search("灯".into()));
        assert_eq!(titles(&f.b.list()), ["灯塔"]);
        f.b.command(Command::Search("   ".into()));
        assert_eq!(f.b.list().rows.len(), 4);
        f.b.command(Command::Search("d".into()));
        assert_eq!(titles(&f.b.list()), ["01 Dawn", "01 Dusk"]);
        // Playing from a search result queues the result, from the row.
        f.b.command(Command::Play(rows(&f.b.list(), &[1])));
        let np = f.b.now_playing().unwrap();
        assert_eq!((np.title.as_str(), np.index, np.count), ("01 Dusk", 2, 2));
        assert_eq!(np.from, "Songs");

        f.b.command(Command::SetTab(Tab::Albums));
        assert_eq!(f.b.view().search, "");
        f.b.command(Command::Search("夜".into()));
        let a = f.b.list();
        assert_eq!(titles(&a), ["夜航/1"]);
        // The counts are the library's, not the search result's.
        assert_eq!(
            a.summary,
            Summary::Albums {
                albums: 3,
                songs: 4
            }
        );
        // Opening an album from a search clears the search (the page would
        // otherwise hide the songs that do not match it).
        f.b.command(Command::OpenAlbum(rows(&a, &[0])));
        assert_eq!(f.b.view().search, "");
        assert_eq!(f.b.view().album.as_deref(), Some("夜航"));
        assert_eq!(titles(&f.b.list()), ["[夜航]", "灯塔"]);
        f.b.command(Command::CloseAlbum);
        f.b.command(Command::OpenAlbum(rows(&f.b.list(), &[0])));
        // Typing on an album page searches inside the album.
        f.b.command(Command::Search("noon".into()));
        let page = f.b.list();
        assert_eq!(titles(&page), ["[Alpha]", "02 Noon"]);
        assert_eq!(
            page.summary,
            Summary::Songs {
                songs: 1,
                seconds: 0
            }
        );
        assert!(matches!(page.rows[1], Row::Track { number: 1, .. }));
        // Double click there plays the album from that song, not the result.
        f.b.command(Command::Play(rows(&page, &[1])));
        let np = f.b.now_playing().unwrap();
        assert_eq!((np.title.as_str(), np.index, np.count), ("02 Noon", 2, 2));
        assert_eq!(np.from, "Alpha");

        // Every tab still has what was typed on it.
        f.b.command(Command::SetTab(Tab::Songs));
        assert_eq!(f.b.view().search, "d");
        f.b.command(Command::SetTab(Tab::Playlist));
        assert_eq!(f.b.view().search, "dusk");
        assert_eq!(titles(&f.b.list()), ["[Beta]", "01 Dusk"]);
        f.b.command(Command::SetTab(Tab::History));
        assert_eq!(f.b.view().search, "");
        // Showing another playlist starts without a search; coming back to
        // the same one keeps it.
        let pid = f.b.playlists()[0].id;
        f.b.command(Command::SetTab(Tab::Playlist));
        f.b.command(Command::ShowPlaylist(pid));
        assert_eq!(f.b.view().search, "dusk");
        f.b.command(Command::NewPlaylist("Two".into()));
        assert_eq!(f.b.view().search, "");
        assert_eq!(f.b.view().playlist, f.b.playlists()[1].id);
        assert!(f.b.list().rows.is_empty());
        f.b.command(Command::ShowPlaylist(pid));
        assert_eq!(f.b.view().search, "");
        assert_eq!(f.b.list().rows.len(), 6);
    }

    // ---- history ---------------------------------------------------------------

    #[test]
    fn history_day_headers_times_and_search() {
        let tmp = TempDir::new("bridge_history_days");
        // The headers depend on today's date: build again if midnight
        // passed while the test ran.
        loop {
            let now = unix_now();
            let today = shell::local_time(now).day_number();
            let day = 86_400;
            // Noon of the local day, so that "n days ago" is exact whatever
            // the time and the time zone.
            let lt = shell::local_time(now);
            let noon = now - i64::from(lt.hour) * 3600 - i64::from(lt.minute) * 60 + 12 * 3600;
            let plays = [
                ("Alpha/01 Dawn.wav", Some(now)),
                ("Alpha/02 Noon.wav", Some(noon - day)),
                ("Beta/01 Dusk.wav", Some(noon - day - 60)),
                ("Beta/02 Night.wav", Some(noon - 3 * day)),
                ("Gone/Old One.wav", None),
                ("Gone/Old Two.wav", None),
                ("Alpha/03 Late.wav", Some(noon - 40 * day)),
            ];
            let f = fixture(
                &tmp,
                &[
                    "Alpha/01 Dawn.wav",
                    "Alpha/02 Noon.wav",
                    "Alpha/03 Late.wav",
                    "Beta/01 Dusk.wav",
                    "Beta/02 Night.wav",
                ],
                |music, data| {
                    tag_albums(music);
                    let _ = std::fs::remove_dir_all(data);
                    paths::create_dirs(data).unwrap();
                    let mut m3u = String::from("#EXTM3U\n");
                    let mut times = String::from("WPHISTTIMES 1\n");
                    for (file, at) in plays {
                        let p = paths::join(music, file);
                        m3u.push_str(&format!("{p}\n"));
                        if let Some(at) = at {
                            times.push_str(&format!("{at}\t0\t{p}\n"));
                        }
                    }
                    std::fs::write(paths::join(data, "history.m3u8"), m3u).unwrap();
                    std::fs::write(paths::join(data, app::TIMES_FILE_NAME), times).unwrap();
                },
                |_| {},
            );
            let mut f = f;
            f.b.command(Command::SetTab(Tab::History));
            let h = f.b.list();
            if shell::local_time(unix_now()).day_number() != today {
                continue;
            }
            let stamp = |at: i64| {
                let l = shell::local_time(at);
                format!("{:02}:{:02}", l.hour, l.minute)
            };
            let older = |at: i64| {
                day_label(
                    &shell::local_time(at),
                    today - shell::local_time(at).day_number(),
                )
            };
            assert_eq!(h.kind, ListKind::History);
            assert_eq!(
                titles(&h),
                [
                    "<Today 1>".to_owned(),
                    "01 Dawn".into(),
                    "<Yesterday 2>".into(),
                    "02 Noon".into(),
                    "01 Dusk".into(),
                    format!("<{} 1>", older(noon - 3 * day)),
                    "02 Night".into(),
                    // Rows from before play times were kept (the C++ app's
                    // history).
                    "<Earlier 2>".into(),
                    "Old One".into(),
                    "Old Two".into(),
                    format!("<{} 1>", older(noon - 40 * day)),
                    "03 Late".into(),
                ]
            );
            assert!(
                !older(noon - 3 * day).contains("day,") || older(noon - 3 * day).contains(", ")
            );
            let stamps: Vec<&str> = h
                .rows
                .iter()
                .filter_map(|r| match r {
                    Row::Track { played_at, .. } => Some(played_at.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(
                stamps,
                [
                    stamp(now).as_str(),
                    "12:00",
                    "11:59",
                    "12:00",
                    "",
                    "",
                    "12:00"
                ]
            );
            assert_eq!(h.summary, Summary::History { plays: 7, days: 41 });
            // Nothing is playing: no row is "now".
            assert_eq!(h.playing, None);
            // History rows are plain rows: no numbers, their own covers.
            assert!(h
                .rows
                .iter()
                .all(|r| !matches!(r, Row::Track { number, .. } if *number != 0)));
            assert_ne!(cover_of(&h.rows[3]), cover_of(&h.rows[1]));
            assert_ne!(cover_of(&h.rows[4]), cover_of(&h.rows[1]));

            // A day header stands for that day's rows.
            let (ctx, refs) = f.b.rows_of(&rows(&h, &[2])).unwrap();
            assert_eq!(ctx, Ctx::List(ListRef::History));
            assert_eq!(list_rows(&refs), [1, 2]);
            // Searching keeps the days of what is left, with their counts.
            f.b.command(Command::Search("d".into())); // Dawn, Dusk, Old One, Old Two
            let s = f.b.list();
            assert_eq!(
                titles(&s),
                [
                    "<Today 1>",
                    "01 Dawn",
                    "<Yesterday 1>",
                    "01 Dusk",
                    "<Earlier 2>",
                    "Old One",
                    "Old Two"
                ]
            );
            assert_eq!(s.summary, Summary::History { plays: 4, days: 2 });
            f.b.command(Command::Search("old".into()));
            assert_eq!(f.b.list().summary, Summary::History { plays: 2, days: 0 });
            f.b.command(Command::Search(String::new()));

            // Double click on yesterday's second row: the history plays from
            // there, and the rows stand still. Once something else plays, the
            // song gets a line today, and yesterday stays as it was.
            let h = f.b.list();
            f.b.command(Command::Play(rows(&h, &[4])));
            let np = f.b.now_playing().unwrap();
            assert_eq!(
                (np.title.as_str(), np.from.as_str()),
                ("01 Dusk", "History")
            );
            assert_eq!((np.index, np.count), (3, 7));
            f.app.borrow_mut().render_for_test(0.1);
            f.b.gen.set(f.b.gen.get() + 1);
            let still = f.b.list();
            assert_eq!((titles(&still), still.playing), (titles(&h), Some(4)));
            f.app.borrow_mut().release_history();
            f.b.gen.set(f.b.gen.get() + 1);
            if shell::local_time(unix_now()).day_number() != today {
                continue;
            }
            let h = f.b.list();
            assert_eq!(
                titles(&h)[..5],
                [
                    "<Today 2>",
                    "01 Dusk",
                    "01 Dawn",
                    "<Yesterday 2>",
                    "02 Noon"
                ]
            );
            assert_eq!(h.playing, Some(1));
            assert!(matches!(&h.rows[1], Row::Track { played_at, .. } if played_at == "now"));
            assert_eq!(h.summary, Summary::History { plays: 8, days: 41 });
            // Paused is still "now"; stopped shows the time it was played.
            f.b.command(Command::PlayPause);
            assert_eq!(f.b.list().playing, Some(1));
            f.app.borrow_mut().stop();
            f.b.gen.set(f.b.gen.get() + 1);
            let h = f.b.list();
            assert_eq!(h.playing, None);
            assert!(
                matches!(&h.rows[1], Row::Track { played_at, .. } if played_at.len() == 5 && played_at.contains(':'))
            );
            // Removing a day removes its rows; clearing asks first.
            f.b.command(Command::Remove(rows(&h, &[3])));
            assert_eq!(
                titles(&f.b.list())[..4],
                ["<Today 2>", "01 Dusk", "01 Dawn", titles(&h)[6].as_str()]
            );
            assert_eq!(f.app.borrow().history().list().len(), 6);
            f.b.command(Command::ClearHistory);
            assert_eq!(f.dialogs.borrow().as_slice(), [Dialog::ClearHistory]);
            assert_eq!(
                f.app.borrow().history().list().len(),
                6,
                "not before the user confirmed"
            );
            // History rows cannot be dragged.
            f.b.command(Command::Move(rows(&f.b.list(), &[2]), 1));
            assert_eq!(
                titles(&f.b.list())[..3],
                ["<Today 2>", "01 Dusk", "01 Dawn"]
            );
            break;
        }
    }

    #[test]
    fn history_with_songs_of_several_days() {
        let tmp = TempDir::new("bridge_history_again");
        // Built again if midnight passed while the test ran.
        loop {
            let now = unix_now();
            let today = shell::local_time(now).day_number();
            let lt = shell::local_time(now);
            let midnight = now - i64::from(lt.hour) * 3600 - i64::from(lt.minute) * 60;
            let ago = |days: i64| midnight + 12 * 3600 - days * 86_400;
            // In the order of the list; the clock was a day ahead for a
            // moment, so yesterday's lines are not next to each other.
            let plays = [
                ("Alpha/01 Dawn.wav", ago(1), 3),
                ("Alpha/02 Noon.wav", ago(0), 1),
                ("Beta/01 Dusk.wav", ago(1), 1),
                ("Alpha/01 Dawn.wav", ago(2), 1),
                ("Beta/02 Night.wav", ago(2), 2),
                ("Beta/01 Dusk.wav", ago(2), 1),
                ("Alpha/02 Noon.wav", ago(9), 1),
            ];
            let mut f = fixture(
                &tmp,
                &FOUR_SONGS,
                |music, data| {
                    let _ = std::fs::remove_dir_all(data);
                    paths::create_dirs(data).unwrap();
                    let mut m3u = String::from("#EXTM3U\n");
                    let mut times = String::from("WPHISTTIMES 1\n");
                    for (file, at, n) in plays {
                        let p = paths::join(music, file);
                        m3u.push_str(&format!("{p}\n"));
                        times.push_str(&format!("{at}\t0\t{p}\nplays\t{n}\n"));
                    }
                    std::fs::write(paths::join(data, "history.m3u8"), m3u).unwrap();
                    std::fs::write(paths::join(data, app::TIMES_FILE_NAME), times).unwrap();
                },
                |_| {},
            );
            f.b.command(Command::SetTab(Tab::History));
            let h = f.b.list();
            if shell::local_time(unix_now()).day_number() != today {
                continue;
            }
            let t = titles(&h);
            assert_eq!(
                t[..5],
                [
                    "<Yesterday 2>",
                    "01 Dawn",
                    "01 Dusk",
                    "<Today 1>",
                    "02 Noon"
                ]
            );
            assert_eq!(t[6..9], ["01 Dawn", "02 Night", "01 Dusk"]);
            assert_eq!((t.len(), t[10].as_str()), (11, "02 Noon"));
            let counts: Vec<u32> = h
                .rows
                .iter()
                .filter_map(|r| match r {
                    Row::Track { plays, .. } => Some(*plays),
                    _ => None,
                })
                .collect();
            assert_eq!(counts, [3, 1, 1, 1, 2, 1, 1]);
            assert_eq!(
                h.summary,
                Summary::History {
                    plays: 10,
                    days: 10
                }
            );

            let queue = |f: &Fx| -> Vec<String> {
                let a = f.app.borrow();
                let q = a.queue();
                q.items()
                    .iter()
                    .map(|t| track_title(t).to_owned())
                    .collect()
            };
            // Double click on Dawn, two days ago: it and what is below, each
            // song once; Noon is below too, so it is not kept above.
            f.b.command(Command::Play(rows(&h, &[6])));
            assert_eq!(queue(&f), ["01 Dawn", "02 Night", "01 Dusk", "02 Noon"]);
            assert_eq!(f.b.now_playing().unwrap().index, 1);
            // On the last line: the other songs are above it, the newest
            // line of each.
            let h = f.b.list();
            f.b.command(Command::Play(rows(&h, &[10])));
            assert_eq!(queue(&f), ["01 Dawn", "01 Dusk", "02 Night", "02 Noon"]);
            assert_eq!(f.b.now_playing().unwrap().index, 4);
            assert_eq!(f.b.now_playing().unwrap().title, "02 Noon");
            // Several rows, and a day.
            let h = f.b.list();
            f.b.command(Command::Play(rows(&h, &[1, 2, 6, 7])));
            assert_eq!(queue(&f), ["01 Dawn", "01 Dusk", "02 Night"]);
            let h = f.b.list();
            f.b.command(Command::Play(rows(&h, &[5])));
            assert_eq!(queue(&f), ["01 Dawn", "02 Night", "01 Dusk"]);
            // Added to a playlist: each song once.
            let h = f.b.list();
            let every: Vec<usize> = (0..h.rows.len()).collect();
            f.b.command(Command::AddToPlaylist(
                rows(&h, &every),
                Target::New("Heard".into()),
            ));
            let heard = f.app.borrow().playlists()[0].id;
            assert_eq!(
                playlist_titles(&f, heard),
                ["01 Dawn", "01 Dusk", "02 Noon", "02 Night"]
            );
            f.b.command(Command::PlayNext(rows(&h, &[1, 6])));
            assert_eq!(queue(&f), ["01 Dawn", "01 Dawn", "02 Night", "01 Dusk"]);

            // It becomes audible: marked where it was clicked, not on its
            // line of yesterday. Then a line today, the only one marked.
            f.app.borrow_mut().render_for_test(0.1);
            f.b.gen.set(f.b.gen.get() + 1);
            f.b.command(Command::SetTab(Tab::History));
            let still = f.b.list();
            assert_eq!((titles(&still), still.playing), (t, Some(6)));
            f.app.borrow_mut().release_history();
            f.b.gen.set(f.b.gen.get() + 1);
            let h = f.b.list();
            if shell::local_time(unix_now()).day_number() != today {
                continue;
            }
            assert_eq!(
                titles(&h)[..6],
                [
                    "<Today 2>",
                    "01 Dawn",
                    "02 Noon",
                    "<Yesterday 2>",
                    "01 Dawn",
                    "01 Dusk"
                ]
            );
            assert_eq!(h.playing, Some(1));
            let now = |h: &ListData| {
                h.rows
                    .iter()
                    .filter(|r| matches!(r, Row::Track { played_at, .. } if played_at == "now"))
                    .count()
            };
            assert_eq!(now(&h), 1);
            assert_eq!(
                h.summary,
                Summary::History {
                    plays: 11,
                    days: 10
                }
            );
            // Found on each of its days.
            f.b.command(Command::Search("dawn".into()));
            let s = f.b.list();
            assert_eq!(
                titles(&s)[..4],
                ["<Today 1>", "01 Dawn", "<Yesterday 1>", "01 Dawn"]
            );
            assert_eq!(s.summary, Summary::History { plays: 5, days: 3 });
            assert_eq!(s.playing, Some(1));
            f.b.command(Command::Search(String::new()));
            // Today's line removed: the other days stay, none is "now".
            f.b.command(Command::Remove(rows(&f.b.list(), &[1])));
            let h = f.b.list();
            assert_eq!(titles(&h)[..3], ["<Yesterday 2>", "01 Dawn", "01 Dusk"]);
            assert_eq!((h.playing, now(&h)), (None, 0));
            break;
        }
    }

    /// Run by hand: `cargo test --release -p winplayer -- --ignored --nocapture
    /// full_history_timing`.
    #[test]
    #[ignore = "a measurement"]
    fn full_history_timing() {
        let tmp = TempDir::new("bridge_history_full");
        let files: Vec<String> = (0..300)
            .map(|i| format!("Album {}/Song {i:03}.wav", i / 10))
            .collect();
        let names: Vec<&str> = files.iter().map(String::as_str).collect();
        let f = fixture(&tmp, &names, |_, _| {}, |_| {});
        let data = f.app.borrow().data_dir().to_owned();
        let tracks = f.app.borrow().library().tracks().to_vec();
        let mut h = app::History::empty(&data);
        for i in 0..2000 {
            h.record(&tracks[i * 7 % 300], 1_700_000_000 + i as i64 * 1500);
        }
        let since = std::time::Instant::now;
        let t = since();
        h.save().unwrap();
        println!("save {} rows: {:?}", h.list().len(), t.elapsed());
        let t = since();
        let a = f.app.borrow();
        let lib = a.library();
        let again = app::History::load(&data, |e| {
            lib.find_track(&e.path, 0.0)
                .map(|i| lib.tracks()[i].clone())
        });
        println!("load {} rows: {:?}", again.list().len(), t.elapsed());
        let t = since();
        h.record(&tracks[0], 1_800_000_000);
        println!("record: {:?}", t.elapsed());
        drop(a);
        *f.app.borrow_mut().history_mut() = again;
        f.app.borrow_mut().set_tab(app::Tab::History);
        for _ in 0..3 {
            f.b.gen.set(f.b.gen.get() + 1);
            let t = since();
            let n = f.b.list().rows.len();
            println!("build {n} rows: {:?}", t.elapsed());
        }
    }

    // ---- nothing there -----------------------------------------------------------

    #[test]
    fn empty_library_playlists_and_history() {
        let tmp = TempDir::new("bridge_empty");
        let mut f = fixture(&tmp, &[], |_, _| {}, |_| {});
        let v = f.b.view();
        assert!(v.empty_library);
        assert_eq!(
            (v.tab, v.playlist, v.album.as_deref(), v.search.as_str()),
            (Tab::Albums, 0, None, "")
        );
        assert!(!v.lyrics && !v.mini);
        assert!(f.b.now_playing().is_none());
        assert!(f.b.lyrics().is_none());
        assert_eq!(f.b.up_next(), UpNext::default());
        assert!(f.b.playlists().is_empty());
        let p = f.b.player();
        assert_eq!(
            (p.state, p.position, p.duration),
            (PlayState::Stopped, 0.0, 0.0)
        );
        assert!(!p.can_play);
        let s = f.b.settings();
        assert_eq!(s.folders, [f.music.clone()]);
        assert!(!s.scanning);
        for (tab, kind, summary) in [
            (
                Tab::Albums,
                ListKind::Albums,
                Summary::Albums {
                    albums: 0,
                    songs: 0,
                },
            ),
            (Tab::Songs, ListKind::Songs, Summary::Library { songs: 0 }),
            (
                Tab::History,
                ListKind::History,
                Summary::History { plays: 0, days: 0 },
            ),
            // No playlist yet: an empty playlist view without counts.
            (Tab::Playlist, ListKind::Playlist, Summary::None),
        ] {
            f.b.command(Command::SetTab(tab));
            let l = f.b.list();
            assert_eq!(
                (l.kind, l.rows.len(), l.playing, l.summary),
                (kind, 0, None, summary),
                "{tab:?}"
            );
            // Whatever the screens send for rows that are not there is
            // ignored.
            let r = rows(&l, &[0, 1, 5]);
            f.b.command(Command::Play(r.clone()));
            f.b.command(Command::PlayNext(r.clone()));
            f.b.command(Command::Remove(r.clone()));
            f.b.command(Command::Move(r.clone(), 0));
            f.b.command(Command::OpenAlbum(r.clone()));
            f.b.command(Command::ShowInFolder(r.clone()));
            f.b.command(Command::AddToPlaylist(r.clone(), Target::Playlist(1)));
            f.b.command(Command::Search("nothing".into()));
            assert!(f.b.list().rows.is_empty());
            f.b.command(Command::Search(String::new()));
        }
        for c in [
            Command::PlayPause,
            Command::Next,
            Command::Prev,
            Command::Seek(10.0),
            Command::SeekBy(-5.0),
            Command::UpNextPlay(0),
            Command::UpNextRemove(3),
            Command::UpNextMove(0, 4),
            Command::OpenSongFolder,
            Command::CloseAlbum,
            Command::ShowPlaylist(0),
            Command::ShowPlaylist(77),
            Command::RenamePlaylist(77, "x".into()),
            Command::KeepPlaylistOrder(77),
            Command::DeletePlaylist(0),
            Command::ExportPlaylist(0),
            Command::RemoveMusicFolder(9),
            Command::OpenPaths(Vec::new()),
            Command::OpenPaths(vec![tmp.path("no/such/file.mp3x")]),
            Command::Minimized,
        ] {
            f.b.command(c);
        }
        assert!(f.b.now_playing().is_none());
        assert!(f.folders.borrow().is_empty());
        assert!(f.dialogs.borrow().is_empty());
        assert!(f.app.borrow().playlists().is_empty());
        assert_eq!(f.b.player().state, PlayState::Stopped);
        // "Add to a new playlist" with nothing selected still makes the
        // (empty) playlist the user named.
        let l = f.b.list();
        f.b.command(Command::AddToPlaylist(
            rows(&l, &[]),
            Target::New("Named".into()),
        ));
        let pls = f.b.playlists();
        assert_eq!(pls.len(), 1);
        assert_eq!(
            (pls[0].name.as_str(), pls[0].songs, pls[0].playing),
            ("Named", 0, false)
        );
        let l = f.b.list();
        assert_eq!((l.kind, l.rows.len()), (ListKind::Playlist, 0));
        assert_eq!(
            l.summary,
            Summary::Songs {
                songs: 0,
                seconds: 0
            }
        );
        assert_eq!(f.b.view().playlist, pls[0].id);

        // Opening a file with an empty library: it plays, and the "add
        // music" screen gives way to the player.
        let song = paths::join(&tmp.path("one"), "Solo.wav");
        write_wav(&song, 0.4, 8000);
        f.b.command(Command::OpenPaths(vec![song.clone()]));
        assert!(!f.b.view().empty_library);
        let np = f.b.now_playing().unwrap();
        assert_eq!(
            (np.title.as_str(), np.album.as_str(), np.from.as_str()),
            ("Solo", "one", "Files")
        );
        assert_eq!((np.index, np.count), (1, 1));
        assert!(f.b.player().can_play);
        assert!(f.b.up_next().rows.is_empty());
        assert_eq!(f.b.up_next().source, "Files");
        f.b.command(Command::OpenSongFolder);
        assert_eq!(f.folders.borrow().as_slice(), [song]);
    }

    /// While the App is busy (borrowed by a call in progress) or gone, the
    /// screens get empty answers instead of a panic.
    #[test]
    fn reading_while_the_app_is_borrowed_or_gone() {
        let tmp = TempDir::new("bridge_borrowed");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        let l = f.b.list();
        assert_eq!(l.rows.len(), 2);
        f.b.command(Command::Play(rows(&l, &[0])));
        {
            let _busy = f.app.borrow_mut();
            assert_eq!(f.b.view(), ViewState::default());
            assert_eq!(f.b.player(), Player::default());
            assert!(f.b.now_playing().is_none());
            assert!(f.b.lyrics().is_none());
            assert_eq!(f.b.up_next(), UpNext::default());
            assert!(f.b.playlists().is_empty());
            assert_eq!(f.b.settings(), SettingsState::default());
            // The list keeps what it showed last.
            f.b.gen.set(f.b.gen.get() + 1);
            assert_eq!(f.b.list().rows, l.rows);
        }
        // Afterwards everything is back, and the pending rebuild happens.
        assert_eq!(f.b.now_playing().unwrap().title, "01 Dawn");
        assert_eq!(f.b.list().playing, Some(0));
        let Fx { app, mut b, .. } = f;
        drop(app);
        assert_eq!(b.view(), ViewState::default());
        assert!(b.now_playing().is_none());
        assert_eq!(b.list().rows, l.rows);
        b.command(Command::PlayPause);
        b.command(Command::Play(rows(&l, &[0])));
        b.command(Command::Close);
        b.command(Command::Exit);
    }

    // ---- row commands ------------------------------------------------------------

    #[test]
    fn remove_move_play_next_and_add_on_selections() {
        let tmp = TempDir::new("bridge_row_cmds");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        let t = |n: &str| lib_track(&f, n);
        let tracks = [
            t("01 Dawn"),
            t("02 Noon"),
            t("01 Dusk"),
            t("02 Night"),
            t("01 Dawn"),
        ];
        let id = show_list(&mut f, "Edit", &tracks);
        let l = f.b.list();
        assert_eq!(
            titles(&l),
            [
                "[Alpha]", "01 Dawn", "02 Noon", "[Beta]", "01 Dusk", "02 Night", "[Alpha]",
                "01 Dawn"
            ]
        );

        // Play next on a header: the songs under it, in order, once.
        f.b.command(Command::Play(rows(&l, &[7])));
        f.b.command(Command::PlayNext(rows(&l, &[3, 4])));
        let up: Vec<String> = f.b.up_next().rows.iter().map(|r| r.title.clone()).collect();
        assert_eq!(up[..2], ["01 Dusk", "02 Night"]);
        assert_eq!(f.app.borrow().queue().len(), 7);
        // Up next commands.
        f.b.command(Command::UpNextMove(1, 0));
        f.b.command(Command::UpNextRemove(1));
        let up: Vec<String> = f.b.up_next().rows.iter().map(|r| r.title.clone()).collect();
        assert_eq!(up[0], "02 Night");
        assert_ne!(up[1], "01 Dusk");
        f.b.command(Command::UpNextPlay(0));
        assert_eq!(f.b.now_playing().unwrap().title, "02 Night");

        // Show in folder: the first selected song's file.
        f.b.command(Command::ShowInFolder(rows(&l, &[5, 1])));
        f.b.command(Command::ShowInFolder(rows(&l, &[0])));
        let shown = f.folders.borrow().clone();
        assert_eq!(shown.len(), 2);
        assert!(
            shown[0].ends_with("02 Night.wav") && shown[1].ends_with("01 Dawn.wav"),
            "{shown:?}"
        );

        // Drag two songs (one from each of two groups) to the very top.
        f.b.command(Command::Move(rows(&l, &[2, 5]), 0));
        assert_eq!(
            playlist_titles(&f, id),
            ["02 Noon", "02 Night", "01 Dawn", "01 Dusk", "01 Dawn"]
        );
        // Drag the first below everything (a drop position past the end).
        let l = f.b.list();
        assert_eq!(
            titles(&l),
            [
                "[Alpha]", "02 Noon", "[Beta]", "02 Night", "[Alpha]", "01 Dawn", "[Beta]",
                "01 Dusk", "[Alpha]", "01 Dawn"
            ]
        );
        f.b.command(Command::Move(rows(&l, &[1]), 99));
        assert_eq!(
            playlist_titles(&f, id),
            ["02 Night", "01 Dawn", "01 Dusk", "01 Dawn", "02 Noon"]
        );
        // Dropping a row where it already is changes nothing (and saves
        // nothing).
        let l = f.b.list();
        f.events.borrow_mut().clear();
        f.b.command(Command::Move(rows(&l, &[1]), 1));
        f.b.command(Command::Move(rows(&l, &[1]), 0));
        assert_eq!(
            playlist_titles(&f, id),
            ["02 Night", "01 Dawn", "01 Dusk", "01 Dawn", "02 Noon"]
        );
        assert!(!f
            .events
            .borrow()
            .contains(&AppEvent::PlaylistContent(ListRef::User(id))));
        // A whole group dragged by its header.
        assert_eq!(
            titles(&l)[..4],
            ["[Beta]", "02 Night", "[Alpha]", "01 Dawn"]
        );
        f.b.command(Command::Move(rows(&l, &[2]), 99));
        assert_eq!(
            playlist_titles(&f, id),
            ["02 Night", "01 Dusk", "01 Dawn", "02 Noon", "01 Dawn"]
        );

        // Remove: a header and one of its rows, named in any order, plus a
        // row far away.
        let l = f.b.list();
        assert_eq!(
            titles(&l),
            ["[Beta]", "02 Night", "01 Dusk", "[Alpha]", "01 Dawn", "02 Noon", "01 Dawn"]
        );
        f.b.command(Command::Remove(rows(&l, &[2, 0, 6])));
        assert_eq!(playlist_titles(&f, id), ["01 Dawn", "02 Noon"]);
        // The old list id is stale now: a second, late Remove does nothing.
        f.b.command(Command::Remove(rows(&l, &[4])));
        assert_eq!(playlist_titles(&f, id), ["01 Dawn", "02 Noon"]);
        // Remove and Move do nothing on tabs that are not a user playlist.
        f.b.command(Command::SetTab(Tab::Songs));
        let s = f.b.list();
        f.b.command(Command::Remove(rows(&s, &[0, 1])));
        f.b.command(Command::Move(rows(&s, &[0]), 3));
        assert_eq!(f.b.list().rows.len(), 4);
        assert_eq!(f.app.borrow().library().tracks().len(), 4);
        assert_eq!(playlist_titles(&f, id), ["01 Dawn", "02 Noon"]);

        // Add to an existing playlist: songs from Songs, whole albums from
        // Albums; a playlist that does not exist gets nothing.
        let target = f.b.playlists()[0].id;
        f.b.command(Command::AddToPlaylist(
            rows(&s, &[2]),
            Target::Playlist(target),
        ));
        f.b.command(Command::AddToPlaylist(
            rows(&s, &[2]),
            Target::Playlist(target + 40),
        ));
        f.b.command(Command::AddToPlaylist(rows(&s, &[2]), Target::Playlist(0)));
        f.b.command(Command::SetTab(Tab::Albums));
        let a = f.b.list();
        f.b.command(Command::AddToPlaylist(
            rows(&a, &[1]),
            Target::Playlist(target),
        ));
        assert_eq!(
            playlist_titles(&f, id),
            ["01 Dawn", "02 Noon", "02 Night", "01 Dusk", "02 Night"]
        );
        assert_eq!(f.b.playlists().len(), 1);
        // A new playlist from albums, with and without a name.
        f.b.command(Command::AddToPlaylist(
            rows(&a, &[0]),
            Target::New(" Mornings ".into()),
        ));
        f.b.command(Command::AddToPlaylist(
            rows(&a, &[0, 1]),
            Target::New(String::new()),
        ));
        let names: Vec<String> = f.b.playlists().iter().map(|p| p.name.clone()).collect();
        assert_eq!(names, ["Edit", "Mornings", "New playlist"]);
        assert_eq!(f.b.playlists()[1].songs, 2);
        assert_eq!(f.b.playlists()[2].songs, 4);
        // Double click on an album plays it; several selected albums play
        // one after the other.
        f.b.command(Command::Play(rows(&a, &[1])));
        let np = f.b.now_playing().unwrap();
        assert_eq!(
            (np.title.as_str(), np.from.as_str(), np.count),
            ("01 Dusk", "Beta", 2)
        );
        f.b.command(Command::Play(rows(&a, &[1, 0])));
        let np = f.b.now_playing().unwrap();
        assert_eq!((np.title.as_str(), np.count), ("01 Dusk", 4));
    }

    /// A fetcher with a fixed answer.
    struct Canned(&'static str);

    impl crate::update::Fetcher for Canned {
        fn fetch(&self, _url: &str) -> Option<Vec<u8>> {
            Some(self.0.as_bytes().to_vec())
        }
    }

    fn with_update(body: &'static str) -> impl FnOnce(&mut crate::app::AppConfig) {
        move |c| {
            c.update = Some(crate::app::UpdateConfig::reminder(
                "https://updates.invalid/v.txt".into(),
                "2.0.0".into(),
                std::sync::Arc::new(Canned(body)),
            ));
        }
    }

    /// Runs the update check of the fixture's App to its end.
    fn run_update_check(f: &Fx) {
        f.app.borrow_mut().on_timer(crate::app::Timer::UpdateCheck);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while f.b.settings().update.is_none() {
            assert!(std::time::Instant::now() < end, "no update notice");
            std::thread::sleep(std::time::Duration::from_millis(5));
            let ev = {
                let mut a = f.app.borrow_mut();
                a.handle_wake(crate::app::Wake::Update);
                a.take_events()
            };
            Bridge::note_events(&f.gen_of(), &ev);
        }
    }

    impl Fx {
        fn gen_of(&self) -> Rc<Cell<u64>> {
            self.b.generation()
        }
    }

    #[test]
    fn tray_notice_toggle_and_the_first_close_to_tray() {
        let tmp = TempDir::new("bridge_notify");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        // No update address in this build: the toggle does not exist.
        let s = f.b.settings();
        assert!(!s.notify, "off by default");
        assert_eq!((s.update_check, s.update), (None, None));
        f.b.command(Command::SetUpdateCheck(true));
        for c in [
            Command::OpenUpdate,
            Command::CheckForUpdates,
            Command::InstallUpdate,
            Command::CancelUpdate,
            Command::DismissUpdate,
        ] {
            f.b.command(c);
        }
        assert!(f.urls.borrow().is_empty());
        assert_eq!(f.b.settings().update_check, None);

        f.b.command(Command::SetNotify(true));
        assert!(f.b.settings().notify);
        assert!(f.events.borrow().contains(&AppEvent::SettingsChanged));
        f.b.command(Command::SetNotify(false));
        assert!(!f.b.settings().notify);

        // Closing to the tray says once where the app went; an ordinary
        // close (exit) says nothing.
        f.b.command(Command::SetCloseToTray(true));
        f.b.command(Command::Close);
        assert_eq!(f.hidden.get(), 1);
        assert_eq!(f.host.notices.borrow().len(), 1);
        assert!(f.host.notices.borrow()[0].text.contains("Click the icon"));
        f.b.command(Command::Close);
        assert_eq!(f.hidden.get(), 2);
        assert_eq!(f.host.notices.borrow().len(), 1, "once ever");
        f.b.command(Command::SetCloseToTray(false));
        f.b.command(Command::Close);
        assert!(f.app.borrow().is_quitting());
        assert_eq!(f.host.notices.borrow().len(), 1);
    }

    #[test]
    fn the_close_question_and_its_answers() {
        let tmp = TempDir::new("bridge_ask");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        assert!(f.b.settings().ask_close);
        f.b.command(Command::CloseAnswer {
            keep: true,
            remember: true,
        });
        assert_eq!(f.hidden.get(), 1);
        let s = f.b.settings();
        assert!(s.close_to_tray && !s.ask_close);
        // From now on × closes to the tray, and says nothing more.
        f.b.command(Command::Close);
        assert_eq!(f.hidden.get(), 2);
        assert!(f.host.notices.borrow().is_empty());
        assert!(!f.app.borrow().is_quitting());
        f.b.command(Command::CloseAnswer {
            keep: false,
            remember: false,
        });
        assert!(f.app.borrow().is_quitting());

        // Closed by a program (taskkill) without a choice: exits, no
        // question.
        let tmp = TempDir::new("bridge_ask_other");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        f.b.command(Command::Close);
        assert!(f.app.borrow().is_quitting());
        assert_eq!(f.hidden.get(), 0);

        // Without a tray the window is minimised, and no hint speaks of one.
        let tmp = TempDir::new("bridge_ask_minimise");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        f.host.background.set(Some(Background::Minimise));
        let s = f.b.settings();
        assert!(s.ask_close && s.background == Some(Background::Minimise));
        f.b.command(Command::CloseAnswer {
            keep: true,
            remember: true,
        });
        f.b.command(Command::Close);
        assert_eq!((f.hidden.get(), f.went.get()), (2, s.background));
        assert!(f.host.notices.borrow().is_empty());
        // It appears: closing goes there, and says so once.
        f.host.background.set(Some(Background::Tray));
        f.b.command(Command::Close);
        assert_eq!(f.went.get(), Some(Background::Tray));
        assert_eq!(f.host.notices.borrow().len(), 1);
        // Neither: exits, as it always did.
        f.host.background.set(None);
        assert!(!f.b.settings().ask_close);
        f.b.command(Command::Close);
        assert!(f.app.borrow().is_quitting());
    }

    #[test]
    fn the_jumping_bars_are_on_unless_less_motion_is_asked_for() {
        let tmp = TempDir::new("bridge_bars");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        assert!(f.b.settings().bars, "on by default");
        // The desktop's answer comes after the start (Linux), and is known
        // at the next one.
        f.app.borrow_mut().set_less_motion(true);
        assert!(!f.b.settings().bars);
        assert!(f.app.borrow().settings().has("desktop.less_motion"));
        // The user's own choice counts more, either way.
        f.b.command(Command::SetBars(true));
        assert!(f.b.settings().bars);
        assert!(f.app.borrow().settings().get_bool("window.bars", false));
        f.app.borrow_mut().set_less_motion(false);
        f.app.borrow_mut().set_less_motion(true);
        assert!(f.b.settings().bars);
        f.b.command(Command::SetBars(false));
        f.app.borrow_mut().set_less_motion(false);
        assert!(!f.b.settings().bars);

        // Known before the start (Windows, macOS).
        let tmp = TempDir::new("bridge_bars_still");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |c| c.less_motion = true);
        assert!(!f.b.settings().bars);
        f.b.command(Command::SetBars(true));
        assert!(f.b.settings().bars);
    }

    #[test]
    fn each_playlist_has_its_own_view() {
        const AZ: PlaylistView = PlaylistView {
            sort: PlaylistSort::Album,
            albums: true,
        };
        const IN_ORDER: PlaylistView = PlaylistView {
            sort: PlaylistSort::Own,
            albums: true,
        };
        let tmp = TempDir::new("bridge_views");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        // (The other tests here are about the headings.)
        app::FIRST_VIEW.set(PlaylistView::default());
        let t = f.app.borrow().library().tracks().to_vec();
        let mixed = [&t[3], &t[1], &t[2], &t[0]].map(TrackInfo::clone);
        let id = f.app.borrow_mut().new_playlist_with("Mix", &mixed);
        let other = f.app.borrow_mut().new_playlist_with("Other", &t);
        let show = |f: &mut Fx, id, view| {
            f.app.borrow_mut().show_playlist(id);
            if let Some(v) = view {
                f.b.command(Command::SetPlaylistView(ui_pid(id), v));
            }
            f.b.gen.set(f.b.gen.get() + 1);
            f.b.list()
        };
        let l = show(&mut f, id, None);
        assert_eq!(
            (l.plain, l.sorted, l.kind),
            (true, false, ListKind::Playlist)
        );
        assert_eq!(titles(&l), ["02 Night", "02 Noon", "01 Dusk", "01 Dawn"]);
        // Moving and removing mean the rows as they are shown.
        f.b.command(Command::Move(rows(&l, &[3]), 0));
        let l = f.b.list();
        assert_eq!(titles(&l), ["01 Dawn", "02 Night", "02 Noon", "01 Dusk"]);

        // A to Z: each album once, its songs by track number.
        let l = show(&mut f, id, Some(AZ));
        assert_eq!((l.plain, l.sorted), (false, true));
        let az = [
            "[Alpha]", "01 Dawn", "02 Noon", "[Beta]", "01 Dusk", "02 Night",
        ];
        assert_eq!(titles(&l), az);
        // It plays as it is shown, and takes away what is selected there.
        f.b.command(Command::Play(rows(&l, &[2])));
        assert_eq!(f.b.now_playing().unwrap().title, "02 Noon");
        let queue: Vec<String> = f
            .app
            .borrow()
            .queue()
            .items()
            .iter()
            .map(|t| track_title(t).to_owned())
            .collect();
        assert_eq!(queue, ["01 Dawn", "02 Noon", "01 Dusk", "02 Night"]);
        let l = f.b.list();
        f.b.command(Command::Remove(rows(&l, &[5])));

        // The other one is as it was, and the own order comes back.
        assert!(show(&mut f, other, None).plain);
        let l = show(&mut f, id, Some(IN_ORDER));
        assert_eq!(
            titles(&l),
            ["[Alpha]", "01 Dawn", "02 Noon", "[Beta]", "01 Dusk"]
        );
        let l = show(&mut f, other, Some(AZ));
        assert!(l.sorted);
        let saved = |f: &Fx| {
            let a = f.app.borrow();
            std::fs::read_to_string(paths::join(a.data_dir(), "settings.ini")).unwrap()
        };
        let ini = saved(&f);
        assert!(
            ini.contains("playlists.view.1=order+albums")
                && ini.contains("playlists.view.2=album+albums")
        );
        let views: Vec<PlaylistView> = f.b.playlists().iter().map(|p| p.view).collect();
        assert_eq!(views, [IN_ORDER, AZ]);
        let l = show(&mut f, id, Some(PlaylistView::default()));
        assert_eq!(titles(&l), ["01 Dawn", "02 Noon", "01 Dusk"]);
        assert!(!saved(&f).contains("playlists.view.1"));
    }

    #[test]
    fn a_playlist_is_shown_in_every_order() {
        let tmp = TempDir::new("bridge_orders");
        let mut f = fixture(&tmp, &[], |_, _| {}, |_| {});
        let song = |title: &str, artist: &str, album: &str, no| TrackInfo {
            path: tmp.path(&format!("far/{title}.mp3")),
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            track_no: no,
            state: wp_core::track::TrackState::Loaded,
            ..TrackInfo::default()
        };
        let t = [
            song("Zebra", "林晓雨", "Two", 2),
            song("apple 10", "Mira", "One", 1),
            song("Apple 2", "Lily", "Two", 1),
            song("晴天", "Mira", "Another", 1),
        ];
        let id = f.app.borrow_mut().new_playlist_with("Mix", &t);
        f.app.borrow_mut().show_playlist(id);
        let mut by = |sort| {
            let v = PlaylistView {
                sort,
                albums: false,
            };
            f.b.command(Command::SetPlaylistView(ui_pid(id), v));
            f.b.gen.set(f.b.gen.get() + 1);
            let l = f.b.list();
            assert_eq!(l.sorted, sort != PlaylistSort::Own);
            titles(&l)
        };
        let own = ["Zebra", "apple 10", "Apple 2", "晴天"];
        assert_eq!(by(PlaylistSort::Own), own);
        // Numbers count as numbers, Chinese as pinyin (qing, lin).
        assert_eq!(
            by(PlaylistSort::Title),
            ["Apple 2", "apple 10", "晴天", "Zebra"]
        );
        assert_eq!(
            by(PlaylistSort::Artist),
            ["Apple 2", "Zebra", "晴天", "apple 10"]
        );
        assert_eq!(
            by(PlaylistSort::Album),
            ["晴天", "apple 10", "Apple 2", "Zebra"]
        );
        assert_eq!(
            by(PlaylistSort::Newest),
            ["晴天", "Apple 2", "apple 10", "Zebra"]
        );
        assert_eq!(by(PlaylistSort::Own), own, "nothing was changed");
        // Searched, it stays in its order.
        by(PlaylistSort::Newest);
        f.b.command(Command::Search("apple".into()));
        assert_eq!(titles(&f.b.list()), ["Apple 2", "apple 10"]);
        f.b.command(Command::Search(String::new()));
        // A song added later is sorted in.
        f.app
            .borrow_mut()
            .add_to_playlist(id, &[song("New", "A", "B", 1)]);
        f.b.gen.set(f.b.gen.get() + 1);
        assert_eq!(titles(&f.b.list())[0], "New");
        // Kept: now it is the own order.
        f.b.command(Command::KeepPlaylistOrder(ui_pid(id)));
        let l = f.b.list();
        assert!(!l.sorted);
        assert_eq!(titles(&l), ["New", "晴天", "Apple 2", "apple 10", "Zebra"]);
    }

    #[test]
    fn the_side_list_is_there_beside_its_songs() {
        let tmp = TempDir::new("bridge_side");
        let mut f = fixture(
            &tmp,
            &[],
            |m, _| {
                for (file, title, artist, album) in [
                    ("a1", "One", "Ann", "Early"),
                    ("a2", "Two", "Ann", "Late"),
                    ("a3", "Three", "Bob", "Solo"),
                ] {
                    let path = paths::join(m, &format!("{album}/{file}.wav"));
                    write_wav_tagged(&path, 0.4, 8000, title, artist, album);
                }
            },
            |_| {},
        );
        let names = |d: &ListData| {
            let row = |r: &Row| match r {
                Row::Album { title, .. } | Row::Track { title, .. } => title.clone(),
                Row::Playlist(e) => format!("{}:{}", e.id, e.name),
                _ => "-".into(),
            };
            d.rows.iter().map(row).collect::<Vec<_>>()
        };
        f.b.command(Command::SetTab(Tab::Albums));
        // Off by default.
        assert!(!f.b.settings().side_list);
        assert!(!f.b.view().side && f.b.side().rows.is_empty());
        assert_eq!(names(&f.b.list()), ["Early", "Late", "Solo"]);
        // The first album is open beside the albums.
        f.b.command(Command::SetSideList(true));
        let v = f.b.view();
        assert_eq!((v.side, v.album.as_deref()), (true, Some("Early")));
        let side = f.b.side();
        assert_eq!(side.shown, Some(0));
        assert_eq!(names(&side), ["Early", "Late", "Solo"]);
        assert_eq!(names(&f.b.list()), ["-", "One"]);
        assert_ne!(side.id, f.b.list().id);
        // Another is chosen, in the side list.
        f.b.command(Command::OpenAlbum(rows(&side, &[2])));
        assert_eq!(f.b.side().shown, Some(2));
        assert_eq!(names(&f.b.list()), ["-", "Three"]);
        // The search is for the albums; the songs stay.
        f.b.command(Command::Search("a".into()));
        let side = f.b.side();
        assert_eq!(
            (names(&side), side.shown),
            (vec!["Early".to_string(), "Late".into()], None)
        );
        assert_eq!(names(&f.b.list()), ["-", "Three"]);
        // Choosing a match keeps the search.
        f.b.command(Command::OpenAlbum(rows(&side, &[1])));
        assert_eq!(
            (f.b.view().search.as_str(), f.b.side().shown),
            ("a", Some(1))
        );
        assert_eq!(names(&f.b.list()), ["-", "Two"]);
        // Rows of either list play.
        f.b.command(Command::Play(rows(&f.b.side(), &[0])));
        assert_eq!(f.b.now_playing().unwrap().title, "One");
        f.b.command(Command::Play(rows(&f.b.list(), &[1])));
        assert_eq!(f.b.now_playing().unwrap().title, "Two");
        f.b.command(Command::Search(String::new()));
        // Artists: that of the song playing. All songs of theirs, also while
        // the artists are searched.
        f.b.command(Command::SetArtistsTab(true));
        f.b.command(Command::SetTab(Tab::Artists));
        assert_eq!(
            (names(&f.b.side()), f.b.side().shown),
            (vec!["Ann".to_string(), "Bob".into()], Some(0))
        );
        f.b.command(Command::Search("bob".into()));
        assert_eq!(names(&f.b.side()), ["Bob"]);
        assert_eq!(names(&f.b.list()), ["One", "Two"]);
        // Playlists, and one to make at the end.
        f.b.command(Command::SetTab(Tab::Playlist));
        f.b.command(Command::NewPlaylist("Mix".into()));
        f.b.command(Command::NewPlaylist("Gym".into()));
        let side = f.b.side();
        let last = side.rows.len() - 1;
        assert!(matches!(&side.rows[last], Row::Playlist(e) if e.id == 0));
        assert_eq!(side.shown, Some(last - 1), "the new one");
        let Row::Playlist(first) = &side.rows[0] else {
            panic!()
        };
        f.b.command(Command::ShowPlaylist(first.id));
        assert_eq!(f.b.side().shown, Some(0));
        // Songs and History are as ever.
        for t in [Tab::Songs, Tab::History] {
            f.b.command(Command::SetTab(t));
            assert!(!f.b.view().side && f.b.side().rows.is_empty());
        }
        // Switched off again: the albums.
        f.b.command(Command::SetTab(Tab::Albums));
        assert!(f.b.view().side);
        f.b.command(Command::SetSideList(false));
        assert!(!f.b.view().side && f.b.side().rows.is_empty());
        assert_eq!(names(&f.b.list()), ["Early", "Late", "Solo"]);
        // (Its page stays if the album was chosen since.)
        f.b.command(Command::SetSideList(true));
        assert_eq!(f.b.view().album.as_deref(), Some("Late"), "the last one");
        f.b.command(Command::OpenAlbum(rows(&f.b.side(), &[2])));
        f.b.command(Command::SetSideList(false));
        assert_eq!(names(&f.b.list()), ["-", "Three"]);
        f.b.command(Command::CloseAlbum);
        assert_eq!(names(&f.b.list()), ["Early", "Late", "Solo"]);
        // Playing one of the side list shows it, too.
        f.b.command(Command::SetSideList(true));
        f.b.command(Command::OpenAlbum(rows(&f.b.side(), &[0])));
        f.b.command(Command::Play(rows(&f.b.side(), &[1])));
        assert_eq!(f.b.view().album.as_deref(), Some("Late"));
        assert_eq!(f.b.now().map(|n| n.album), Some("Late".to_owned()));
    }

    #[test]
    fn artists_have_pages_that_the_header_leads_to() {
        let tmp = TempDir::new("bridge_artists");
        let mut f = fixture(
            &tmp,
            &[],
            |m, _| {
                for (file, title, artist, album) in [
                    ("a1", "One", "Ann", "Early"),
                    ("a2", "Two", "Ann, Bob", "Late"),
                    ("a3", "Three", "bob", "Solo"),
                    ("a4", "Four", "Tyler, The Creator", "Igor"),
                ] {
                    let path = paths::join(m, &format!("{album}/{file}.wav"));
                    write_wav_tagged(&path, 0.4, 8000, title, artist, album);
                }
            },
            |_| {},
        );
        let page = |b: &Bridge| {
            let row = |r: &Row| match r {
                Row::Track { title, artist, .. } => format!("{title}/{artist}"),
                Row::Album {
                    title,
                    artist,
                    songs,
                    ..
                } => format!("{title}/{artist}/{songs}"),
                _ => String::new(),
            };
            b.list().rows.iter().map(row).collect::<Vec<_>>()
        };
        assert!(!f.b.settings().artists_tab, "off by default");
        f.b.command(Command::SetArtistsTab(true));
        f.b.command(Command::SetTab(Tab::Artists));
        let l = f.b.list();
        assert_eq!(l.kind, ListKind::Artists);
        assert_eq!(
            l.summary,
            Summary::Artists {
                artists: 3,
                songs: 4
            }
        );
        let all = page(&f.b);
        assert_eq!(all[0], "Ann/2 albums/2");
        assert!(all[1].eq_ignore_ascii_case("bob/2 albums/2"), "{all:?}");
        assert_eq!(all[2], "Tyler, The Creator/1 album/1");
        // The search, and a page (which begins without it).
        f.b.command(Command::Search("AN".into()));
        assert_eq!(page(&f.b), ["Ann/2 albums/2"]);
        f.b.command(Command::OpenAlbum(rows(&f.b.list(), &[0])));
        assert_eq!(page(&f.b), ["One/Early", "Two/Late"]);
        let v = f.b.view();
        assert_eq!((v.artist.as_deref(), v.search.as_str()), (Some("Ann"), ""));
        // A double click plays the page from there.
        f.b.command(Command::Play(rows(&f.b.list(), &[1])));
        let n = f.b.now_playing().unwrap();
        assert_eq!((n.title.as_str(), n.index, n.count), ("Two", 2, 2));
        assert_eq!(f.b.list().playing, Some(1));
        // The header knows both artists and the album.
        let names: Vec<_> = n.credits.iter().map(|r| &n.artist[r.clone()]).collect();
        assert_eq!((names, n.album_page), (vec!["Ann", "Bob"], true));
        f.b.command(Command::PlayingAlbum);
        let v = f.b.view();
        assert_eq!((v.tab, v.album.as_deref()), (Tab::Albums, Some("Late")));
        assert_eq!(v.artist, None);
        // Back: to the list of the artists...
        f.b.command(Command::OpenArtist("Bob".into()));
        assert_eq!(page(&f.b), ["Two/Late", "Three/Solo"]);
        f.b.command(Command::CloseAlbum);
        assert_eq!(f.b.list().kind, ListKind::Artists);
        // ...which is left when its tab goes; then back to where one was.
        f.b.command(Command::SetArtistsTab(false));
        assert_eq!(f.b.view().tab, Tab::Albums);
        f.b.command(Command::SetTab(Tab::History));
        f.b.command(Command::OpenArtist("Bob".into()));
        assert_eq!(f.b.view().tab, Tab::Artists);
        f.b.command(Command::CloseAlbum);
        assert_eq!(f.b.view().tab, Tab::History);
        // Nobody of that name: nothing happens.
        f.b.command(Command::OpenArtist("Zed".into()));
        assert_eq!(f.b.view().tab, Tab::History);
    }

    #[test]
    fn locate_goes_to_the_song_playing_now() {
        let tmp = TempDir::new("bridge_locate");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        // Nothing plays: nothing happens.
        f.b.command(Command::Locate);
        assert_eq!(f.b.view().tab, Tab::Albums);
        let t = f.app.borrow().library().tracks().to_vec();
        let id = f.app.borrow_mut().new_playlist_with("Mix", &t);
        f.b.command(Command::ShowPlaylist(ui_pid(id)));
        let l = f.b.list();
        f.b.command(Command::Play(rows(&l, &[1])));
        // From another tab and from the lyrics, past a search that hides it.
        f.b.command(Command::Search("night".into()));
        f.b.command(Command::SetTab(Tab::History));
        f.b.command(Command::SetLyrics(true));
        let before = f.b.view().located;
        f.b.command(Command::Locate);
        let v = f.b.view();
        assert_eq!(
            (v.tab, v.playlist, v.lyrics),
            (Tab::Playlist, ui_pid(id), false)
        );
        assert_eq!((v.search.as_str(), v.located), ("", before + 1));
        assert_eq!(f.b.list().playing, Some(1));
        // On a list that has it, it stays there.
        f.b.command(Command::SetTab(Tab::Songs));
        f.b.command(Command::Locate);
        assert_eq!(f.b.view().tab, Tab::Songs);
        assert!(f.b.list().playing.is_some());
    }

    #[test]
    fn same_loudness_is_on_until_it_is_switched_off() {
        let tmp = TempDir::new("bridge_loudness");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        assert!(f.b.settings().same_loudness, "on by default");
        for on in [false, true] {
            f.b.command(Command::SetSameLoudness(on));
            assert_eq!(f.b.settings().same_loudness, on);
            let saved = std::fs::read_to_string(tmp.path("data/settings.ini")).unwrap();
            assert!(saved.contains(&format!("playback.same_loudness={}", u8::from(on))));
        }
    }

    #[test]
    fn the_engine_measures_only_while_somebody_looks_at_the_bars() {
        let tmp = TempDir::new("bridge_spectrum");
        let f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        let measures = || f.app.borrow().measures_spectrum();
        assert!(!measures());
        // Nothing plays: at rest, as many bars as asked for.
        for n in [11, 14, 11] {
            let mut seen = Vec::new();
            let up = f.b.spectrum(n, 0.033, &mut |levels, caps| {
                assert_eq!(levels.len(), caps.len());
                assert!(levels.iter().chain(caps).all(|&v| v == 0.0));
                seen.push(levels.len());
            });
            assert!(!up);
            assert_eq!(seen, [n]);
            assert!(measures());
        }
        assert!(f.b.spectrum_off());
        assert!(!measures());
        // With the App busy nothing breaks, and the screens learn that they
        // have to ask again.
        f.b.spectrum(11, 0.033, &mut |_, _| {});
        let busy = f.app.borrow_mut();
        f.b.spectrum(11, 0.033, &mut |_, _| {});
        assert!(!f.b.spectrum_off());
        drop(busy);
        assert!(measures());
        assert!(f.b.spectrum_off());
        assert!(!measures());
    }

    #[test]
    fn the_window_switches_reach_the_settings() {
        let tmp = TempDir::new("bridge_window_switches");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        let s = f.b.settings();
        assert!(!s.on_top && s.mini_on_top && !s.over_borderless);
        assert!(!s.edge_hide && !s.tray_only, "off by default");
        f.b.command(Command::SetOnTop(true));
        f.b.command(Command::SetOverBorderless(true));
        f.b.command(Command::SetEdgeHide(true));
        let s = f.b.settings();
        assert!(s.on_top && s.mini_on_top && s.over_borderless);
        assert!(
            s.edge_hide
                && f.app
                    .borrow()
                    .settings()
                    .get_bool("window.edge_hide", false)
        );
        assert!(f.events.borrow().contains(&AppEvent::SettingsChanged));
    }

    #[test]
    fn the_menu_bar_options_reach_the_settings() {
        let tmp = TempDir::new("bridge_menu_bar");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        // Offered only where there is such a menu bar.
        let mac = cfg!(target_os = "macos");
        assert_eq!(f.b.settings().menu_bar, mac.then_some((true, true)));
        let now = |f: &Fx| {
            let a = f.app.borrow();
            (a.menu_bar_buttons(), a.menu_bar_title())
        };
        assert_eq!(now(&f), (true, true), "on by default");
        for (c, key, want) in [
            (
                Command::SetMenuBarButtons(false),
                "desktop.menu_bar_buttons",
                (false, true),
            ),
            (
                Command::SetMenuBarTitle(false),
                "desktop.menu_bar_title",
                (false, false),
            ),
        ] {
            f.events.borrow_mut().clear();
            f.b.command(c);
            assert_eq!(now(&f), want);
            assert!(!f.app.borrow().settings().get_bool(key, true));
            assert!(f.events.borrow().contains(&AppEvent::SettingsChanged));
        }
    }

    #[test]
    fn only_in_the_tray_holds_while_there_is_one() {
        let tmp = TempDir::new("bridge_tray_only");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        let s = f.b.settings();
        assert!(s.tray_icon && !s.no_button());
        f.b.command(Command::SetTrayOnly(true));
        assert!(f.b.settings().no_button());
        assert!(f
            .app
            .borrow()
            .settings()
            .get_bool("window.tray_only", false));
        assert!(f.events.borrow().contains(&AppEvent::SettingsChanged));
        // The tray goes: the button is back, the choice stays.
        f.host.tray_icon.set(false);
        let s = f.b.settings();
        assert!(s.tray_only && !s.no_button());
        f.host.tray_icon.set(true);
        assert!(f.b.settings().no_button());

        // Closing is as it was: not chosen yet, so it asks.
        assert!(f.b.settings().ask_close);
        // Minimising hides, never exits, and says once where the app went.
        f.b.command(Command::HideToTray);
        assert_eq!(f.went.get(), Some(Background::Tray));
        f.b.command(Command::HideToTray);
        assert_eq!(f.hidden.get(), 2);
        let said = usize::from(!cfg!(target_os = "macos"));
        assert_eq!(f.host.notices.borrow().len(), said);
        assert!(f.b.settings().ask_close && !f.app.borrow().is_quitting());
        f.b.command(Command::SetTrayOnly(false));
        assert!(!f.b.settings().no_button());
    }

    #[test]
    fn the_update_notice_opens_only_an_https_page_and_can_be_dismissed() {
        let tmp = TempDir::new("bridge_update");
        let mut f = fixture(
            &tmp,
            &FOUR_SONGS,
            |_, _| {},
            with_update("version=2.1.0\nurl=https://example.org/get\nnotes=Tidier\n"),
        );
        let s = f.b.settings();
        assert_eq!((s.update_check, s.update), (Some(true), None));
        let gen = f.b.generation().get();
        run_update_check(&f);
        assert_eq!(
            f.b.settings().update,
            Some(UpdateInfo {
                version: "2.1.0".into(),
                notes: "Tidier".into(),
                has_link: true,
                ..UpdateInfo::default()
            })
        );
        assert_eq!(f.b.generation().get(), gen, "the list is not rebuilt");
        // This copy cannot replace itself: a click could only have come from
        // a banner that is gone.
        f.b.command(Command::InstallUpdate);
        assert_eq!(
            f.b.settings().update.unwrap().step,
            crate::update::Step::Offer
        );
        f.b.command(Command::OpenUpdate);
        assert_eq!(f.urls.borrow().as_slice(), ["https://example.org/get"]);
        // A tampered settings.ini cannot make the notice open something
        // else.
        f.app.borrow_mut().settings_mut().set(
            crate::app::keys::UPDATE_URL,
            "C:\\Windows\\System32\\calc.exe",
        );
        assert!(!f.b.settings().update.unwrap().has_link);
        f.b.command(Command::OpenUpdate);
        assert_eq!(f.urls.borrow().len(), 1);
        // ×: gone, and the toggle stays.
        f.events.borrow_mut().clear();
        f.b.command(Command::DismissUpdate);
        assert!(f.events.borrow().contains(&AppEvent::UpdateChanged));
        let s = f.b.settings();
        assert_eq!((s.update_check, s.update), (Some(true), None));
        // Remembered: that version stays hidden.
        assert_eq!(
            f.app
                .borrow_mut()
                .settings_mut()
                .get(crate::app::keys::UPDATE_DISMISSED),
            Some("2.1.0")
        );
        f.b.command(Command::OpenUpdate);
        assert_eq!(f.urls.borrow().len(), 1);
        f.b.command(Command::SetUpdateCheck(false));
        assert_eq!(f.b.settings().update_check, Some(false));

        // Without a download page the notice is not a link.
        let tmp2 = TempDir::new("bridge_update_nolink");
        let mut f = fixture(
            &tmp2,
            &FOUR_SONGS,
            |_, _| {},
            with_update("version=3.0\nurl=http://example.org/get\n"),
        );
        run_update_check(&f);
        let u = f.b.settings().update.unwrap();
        assert_eq!((u.version.as_str(), u.has_link), ("3.0", false));
        f.b.command(Command::OpenUpdate);
        assert!(f.urls.borrow().is_empty());
    }

    #[test]
    fn playlist_picker_commands_and_dialogs() {
        let tmp = TempDir::new("bridge_picker");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        f.b.command(Command::NewPlaylist("  Road 路上  ".into()));
        f.b.command(Command::NewPlaylist(String::new()));
        let pls = f.b.playlists();
        let names: Vec<&str> = pls.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Road 路上", "New playlist"]);
        // A new playlist is shown at once.
        let v = f.b.view();
        assert_eq!((v.tab, v.playlist), (Tab::Playlist, pls[1].id));
        f.b.command(Command::ShowPlaylist(pls[0].id));
        assert_eq!(f.b.view().playlist, pls[0].id);
        f.b.command(Command::RenamePlaylist(pls[0].id, " Coast ".into()));
        f.b.command(Command::RenamePlaylist(pls[1].id, "   ".into())); // refused
        let names: Vec<String> = f.b.playlists().iter().map(|p| p.name.clone()).collect();
        assert_eq!(names, ["Coast", "New playlist"]);
        // Ids stay with their playlists.
        assert_eq!(
            f.b.playlists().iter().map(|p| p.id).collect::<Vec<_>>(),
            [pls[0].id, pls[1].id]
        );

        // Sorting.
        f.b.command(Command::SetTab(Tab::Songs));
        let s = f.b.list();
        f.b.command(Command::AddToPlaylist(
            rows(&s, &[3, 2, 1, 0]),
            Target::Playlist(pls[0].id),
        ));
        f.b.command(Command::SetTab(Tab::Playlist));
        assert_eq!(
            titles(&f.b.list()),
            ["[Alpha]", "02 Noon", "[Beta]", "02 Night", "01 Dusk", "[Alpha]", "01 Dawn"]
        );
        let by = |sort| PlaylistView { sort, albums: true };
        f.b.command(Command::SetPlaylistView(pls[0].id, by(PlaylistSort::Title)));
        f.b.command(Command::KeepPlaylistOrder(pls[0].id));
        assert_eq!(f.b.playlists()[0].view, by(PlaylistSort::Own));
        assert_eq!(
            titles(&f.b.list()),
            ["[Alpha]", "01 Dawn", "[Beta]", "01 Dusk", "02 Night", "[Alpha]", "02 Noon"]
        );
        f.b.command(Command::SetPlaylistView(pls[0].id, by(PlaylistSort::Album)));
        assert_eq!(
            titles(&f.b.list()),
            ["[Alpha]", "01 Dawn", "02 Noon", "[Beta]", "01 Dusk", "02 Night"]
        );

        // What needs a dialog goes to the platform and changes nothing yet.
        f.b.command(Command::DeletePlaylist(pls[0].id));
        f.b.command(Command::ExportPlaylist(pls[1].id));
        f.b.command(Command::ImportPlaylist);
        f.b.command(Command::AddMusicFolder);
        let app_id = |ui: u64| app_pid(ui).unwrap();
        assert_eq!(
            f.dialogs.borrow().as_slice(),
            [
                Dialog::DeletePlaylist(app_id(pls[0].id)),
                Dialog::ExportPlaylist(app_id(pls[1].id)),
                Dialog::ImportPlaylist,
                Dialog::AddMusicFolder,
            ]
        );
        assert_eq!(f.b.playlists().len(), 2);
        f.dialogs.borrow_mut().clear();

        // Settings.
        f.b.command(Command::SetLanguage(Language::Auto)); // already
        assert!(f.dialogs.borrow().is_empty());
        f.b.command(Command::SetLanguage(Language::Chinese));
        f.b.command(Command::SetLanguage(Language::Chinese));
        assert_eq!(
            f.dialogs.borrow().as_slice(),
            [Dialog::LanguageNotice],
            "told once"
        );
        assert_eq!(f.b.settings().language, Language::Chinese);
        f.b.command(Command::SetResume(false));
        f.b.command(Command::ThemeChanged(wp_ui::theme::Mode::Dark));
        let s = f.b.settings();
        assert!(!s.resume && !s.close_to_tray);
        assert_eq!(s.theme, wp_ui::theme::Mode::Dark);
        f.b.command(Command::RemoveMusicFolder(0));
        assert!(f.b.settings().folders.is_empty());

        // The close button: quits, or hides when "close to tray" is on.
        f.b.command(Command::SetCloseToTray(true));
        assert!(f.b.settings().close_to_tray);
        f.b.command(Command::Close);
        assert_eq!(f.hidden.get(), 1);
        assert!(!f.app.borrow().is_quitting());
        f.b.command(Command::SetCloseToTray(false));
        f.events.borrow_mut().clear();
        f.b.command(Command::Close);
        assert_eq!(f.hidden.get(), 1);
        assert!(f.app.borrow().is_quitting());
        f.b.command(Command::Exit);
        f.b.command(Command::Close);
        let quits = f
            .events
            .borrow()
            .iter()
            .filter(|e| **e == AppEvent::Quit)
            .count();
        assert_eq!(quits, 1);
    }

    // ---- mini mode's song list ----------------------------------------------

    fn song_titles(b: &Bridge) -> Vec<String> {
        let n = b.songs().len;
        b.song_rows(0, n).into_iter().map(|r| r.title).collect()
    }

    #[test]
    fn the_song_list_is_the_library_until_something_plays() {
        let tmp = TempDir::new("bridge_songs");
        let (app, mut b, _) = setup(&tmp);
        let s = b.songs();
        assert_eq!((s.queue, s.len, s.current), (false, 4, None));
        let az = ["01 Dawn", "01 Dusk", "02 Night", "02 Noon"];
        assert_eq!(song_titles(&b), az);
        // The search of the Songs tab is not the list's.
        app.borrow_mut().set_search(app::Tab::Songs, "noon");
        b.gen.set(b.gen.get() + 1);
        assert_eq!(b.songs().len, 4);
        assert_eq!(b.song_starting("02 n", 0), Some(2));
        assert_eq!(b.song_starting("02 n", 3), Some(3));
        assert_eq!(b.song_starting("01 dawn", 3), Some(0));
        assert_eq!(b.song_starting("x", 1), None);

        let row = b.song_rows(1, 1).remove(0);
        assert_eq!(b.song_position(row.key), Some(1));
        // One that is gone: nothing happens.
        b.command(Command::PlaySong(SongKey::Library(0)));
        assert!(b.now_playing().is_none());
        b.command(Command::PlaySong(row.key));
        assert_eq!(b.now_playing().unwrap().title, "01 Dusk");
        let s = b.songs();
        assert_eq!((s.queue, s.len, s.current), (true, 4, Some(1)));
        assert_eq!(song_titles(&b), az);
        assert_eq!(
            b.song_position(row.key),
            None,
            "of the library, not the queue"
        );
    }

    /// A scan goes on for minutes and changes the library all the time: the
    /// click that goes on meanwhile still plays the song it was on.
    #[test]
    fn a_library_song_keeps_its_name_while_a_scan_runs() {
        let tmp = TempDir::new("bridge_songs_scan");
        let mut f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        let dusk = f.b.song_rows(1, 1).remove(0);
        let gone = f.b.song_rows(2, 1).remove(0);
        assert_eq!((&*dusk.title, &*gone.title), ("01 Dusk", "02 Night"));
        write_wav(&paths::join(&f.music, "Alpha/00 First.wav"), 0.4, 8000);
        std::fs::remove_file(paths::join(&f.music, "Beta/02 Night.wav")).unwrap();
        f.app.borrow_mut().rescan();
        let want = ["00 First", "01 Dawn", "01 Dusk", "02 Noon"];
        for _ in 0..500 {
            f.app.borrow_mut().handle_wake(app::Wake::Library);
            f.b.gen.set(f.b.gen.get() + 1);
            if song_titles(&f.b) == want {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(song_titles(&f.b), want);
        assert_eq!(f.b.song_position(dusk.key), Some(2));
        assert_eq!(f.b.song_position(gone.key), None);
        f.b.command(Command::PlaySong(gone.key));
        assert!(f.b.now_playing().is_none());
        f.b.command(Command::PlaySong(dusk.key));
        assert_eq!(f.b.now_playing().unwrap().title, "01 Dusk");
        assert_eq!(f.b.songs().current, Some(2));
    }

    #[test]
    fn a_song_of_the_queue_plays_and_the_queue_stays() {
        let tmp = TempDir::new("bridge_songs_queue");
        let (app, mut b, _) = setup(&tmp);
        app.borrow_mut().play_library_tracks(&[0, 1, 2, 3], 2);
        b.gen.set(b.gen.get() + 1);
        let before = song_titles(&b);
        assert_eq!(b.songs().current, Some(2), "with what was before it");
        let first = b.song_rows(0, 1).remove(0);
        b.command(Command::PlaySong(first.key));
        assert_eq!(b.now_playing().unwrap().title, first.title);
        assert_eq!(
            (b.songs().current, song_titles(&b)),
            (Some(0), before.clone())
        );
        // Without an event nothing is built again.
        let stamp = b.songs().stamp;
        assert_eq!(b.songs().stamp, stamp);
        // Shuffle: the order it will play.
        b.command(Command::SetShuffle(true));
        assert_ne!(b.songs().stamp, stamp);
        assert_eq!(b.songs().current, Some(0));
        let order = song_titles(&b);
        for t in &order[1..] {
            b.command(Command::Next);
            assert_eq!(&b.now_playing().unwrap().title, t);
            assert_eq!(song_titles(&b), order);
        }
        // Songs that go and come, and one that is gone.
        b.command(Command::SetShuffle(false));
        b.command(Command::PlaySong(first.key));
        let last = b.song_rows(3, 1).remove(0);
        b.command(Command::UpNextRemove(2));
        assert_eq!(song_titles(&b), before[..3]);
        assert_eq!(b.song_position(last.key), None);
        b.command(Command::PlaySong(last.key));
        assert_eq!(b.now_playing().unwrap().title, first.title);
    }

    /// How long the parts of the list take with a queue of 10,000:
    /// `cargo test --release -p winplayer long_queue -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement"]
    fn long_queue() {
        let tmp = TempDir::new("bridge_songs_long");
        let (app, b, _) = setup(&tmp);
        let songs: Vec<TrackInfo> = (0..10_000)
            .map(|i| {
                outside(
                    "/music",
                    &format!("{i}.wav"),
                    &format!("Song {i} 歌"),
                    "Many",
                )
            })
            .collect();
        app.borrow_mut()
            .play_tracks(&songs, 5000, QueueSource::Files);
        let time = |what: &str, n: u32, f: &mut dyn FnMut()| {
            let t = std::time::Instant::now();
            (0..n).for_each(|_| f());
            println!("{what}: {:?}", t.elapsed() / n);
        };
        for shuffle in [false, true] {
            app.borrow_mut().set_shuffle(shuffle);
            println!("shuffle {shuffle}");
            time("order after a change", 200, &mut || {
                b.gen.set(b.gen.get() + 1);
                assert_eq!(b.songs().len, 10_000);
            });
            time("no change", 10_000, &mut || {
                assert_eq!(b.songs().len, 10_000);
            });
            time("a page of rows", 10_000, &mut || {
                assert_eq!(b.song_rows(6000, 9).len(), 9);
            });
            time("a title not found", 200, &mut || {
                assert_eq!(b.song_starting("zzz", 0), None);
            });
        }
    }

    /// Uninstalling with a song playing, edits not saved yet and the
    /// settings changed: all of it goes, and nothing comes back, whatever
    /// asks the App to save afterwards.
    #[test]
    fn uninstalling_removes_the_data_for_good() {
        use crate::uninstall::tests::{set_current, tree, Fake};
        let tmp = TempDir::new("bridge_uninstall");
        let (app, mut b, _) = setup(&tmp);
        let data = tmp.path("data");
        let dir = std::path::Path::new(&data);
        b.command(Command::SetTab(Tab::Songs));
        let l = b.list();
        let rows = |i| Rows {
            list: l.id,
            rows: vec![i],
        };
        b.command(Command::AddToPlaylist(rows(0), Target::New("夜".into())));
        b.command(Command::Play(rows(1)));
        app.borrow_mut().save_state();
        b.command(Command::AddToPlaylist(rows(2), Target::New("Two".into())));
        b.command(Command::SetVolume(0.3));
        let before = tree(dir);
        assert!(before.contains("playlists/1.m3u8") && before.contains("queue.m3u8"));

        // Looking, or another instance: nothing happens.
        let plan = b.uninstall_plan();
        assert_eq!(plan.data, dir);
        assert!(!plan.refused && plan.stays.is_empty() && !plan.files.is_empty());
        set_current(Fake {
            another: true,
            ..Fake::default()
        });
        assert!(b.uninstall(true).busy);
        assert!(!app.borrow().is_quitting());
        assert_eq!(tree(dir), before);

        let exe = std::path::PathBuf::from(tmp.path("WinPlayer"));
        std::fs::write(&exe, "x").unwrap();
        let sys = Fake {
            program: uninstall::Program::Show(exe.clone()),
            ..Fake::default()
        };
        set_current(sys);
        let r = b.uninstall(true);
        assert!(r.failed.is_empty() && r.by_hand == Some(exe), "{r:?}");
        assert!(!dir.exists());
        assert!(std::path::Path::new(&tmp.path("Music/Alpha/01 Dawn.wav")).exists());

        // The message is on screen: the App waits for Exit and nothing else.
        let sent = |a: &Rc<RefCell<App>>| a.borrow_mut().take_events().contains(&AppEvent::Quit);
        assert!(!sent(&app));
        b.command(Command::SetVolume(0.9));
        b.command(Command::NewPlaylist("x".into()));
        b.command(Command::Play(rows(0)));
        {
            let mut a = app.borrow_mut();
            a.command(crate::app::Command::Play);
            a.command(crate::app::Command::ShowWindow);
            a.open_paths(&[tmp.path("Music/Alpha/01 Dawn.wav")]);
            for t in [
                crate::app::Timer::SavePlaylists,
                crate::app::Timer::Position,
                crate::app::Timer::UpdateCheck,
            ] {
                a.on_timer(t);
            }
            a.settings_mut().set_int("window.main.x", 77);
            assert!(a.settings_mut().save().is_err());
            a.save_state();
            assert!(!a.take_events().contains(&AppEvent::ShowWindow));
        }
        assert!(!dir.exists());
        // × exits, whatever the setting for it says.
        b.command(Command::Close);
        b.command(Command::Exit);
        drop(b);
        assert!(app.borrow().is_quitting());
        app.borrow_mut().save_state();
        drop(app);
        assert!(!dir.exists());
        set_current(Fake::default());
    }

    #[test]
    fn a_clean_uninstall_quits_by_itself() {
        let tmp = TempDir::new("bridge_uninstall2");
        let f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        let mut b = f.b;
        f.events.borrow_mut().clear();
        // The music folder is the data folder's neighbour; a stranger in
        // the data folder stays there.
        let note = tmp.path("data/note.txt");
        std::fs::write(&note, "x").unwrap();
        assert_eq!(b.uninstall_plan().stays.len(), 1);
        assert!(b.uninstall(true).is_clean());
        let quits = |e: &AppEvent| *e == AppEvent::Quit;
        assert_eq!(f.events.borrow().iter().filter(|e| quits(e)).count(), 1);
        b.command(Command::Exit);
        assert_eq!(f.events.borrow().iter().filter(|e| quits(e)).count(), 1);
        let left: Vec<String> = std::fs::read_dir(tmp.path("data"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(left, ["note.txt"]);
        assert!(f.host.timers.borrow().is_empty());
    }

    /// In the middle of a scan with many files.
    #[test]
    fn uninstalling_during_a_scan() {
        let tmp = TempDir::new("bridge_uninstall3");
        let names: Vec<String> = (0..60).map(|i| format!("A{}/{i}.wav", i % 7)).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let f = fixture(&tmp, &names, |_, _| {}, |_| {});
        let mut b = f.b;
        b.command(Command::Rescan);
        assert!(b.uninstall(true).is_clean());
        assert!(!f.app.borrow().scan_status().scanning);
        drop(b);
        drop(f.app);
        assert!(!std::path::Path::new(&tmp.path("data")).exists());
    }

    /// A data folder that is a music folder too.
    #[test]
    fn data_among_the_music_is_left_alone() {
        use crate::uninstall::tests::tree;
        let tmp = TempDir::new("bridge_uninstall4");
        let f = fixture(&tmp, &FOUR_SONGS, |_, _| {}, |_| {});
        let mut b = f.b;
        let data = tmp.path("data");
        f.app.borrow_mut().add_music_folder(&data);
        assert!(b.uninstall_plan().refused);
        // Nothing goes, and what was not saved yet is not lost.
        b.command(Command::NewPlaylist("夜".into()));
        b.command(Command::SetVolume(0.3));
        assert!(b.uninstall(true).is_clean());
        let dir = std::path::Path::new(&data);
        assert!(tree(dir).contains("playlists/1.m3u8"));
        let ini = std::fs::read_to_string(dir.join("settings.ini")).unwrap();
        assert!(ini.contains("playlists.name.1=夜"), "{ini}");
    }

    /// The app shows every list it finds in its folder; one the user put
    /// there is not WinPlayer's for that.
    #[test]
    fn a_list_the_user_put_there_stays() {
        let tmp = TempDir::new("bridge_uninstall5");
        let own = tmp.path("data/playlists/Summer.m3u8");
        let f = fixture(
            &tmp,
            &FOUR_SONGS,
            |_, _| {
                paths::create_dirs(paths::parent(&own)).unwrap();
                std::fs::write(&own, "#EXTM3U\n").unwrap();
            },
            |_| {},
        );
        let mut b = f.b;
        b.command(Command::NewPlaylist("Mine".into()));
        assert_eq!(f.app.borrow().playlists().len(), 2);
        assert_eq!(b.uninstall_plan().stays.len(), 1);
        assert!(b.uninstall(true).is_clean());
        let left = crate::uninstall::tests::tree(std::path::Path::new(&tmp.path("data")));
        let left: Vec<&str> = left.iter().map(String::as_str).collect();
        assert_eq!(left, ["playlists/", "playlists/Summer.m3u8"]);
    }
}
