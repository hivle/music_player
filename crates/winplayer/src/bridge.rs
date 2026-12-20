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
use std::rc::{Rc, Weak};

use wp_core::library::Library;
use wp_core::paths;
use wp_core::track::TrackInfo;

use crate::app::{
    self, track_title, App, AppEvent, CloseAction, EnginePlayState, ListRef, PlaylistId,
    QueueSource,
};
use crate::covers::Cover;
use crate::shell;
use crate::ui::model::{
    Command, CoverId, CoverImage, Language, ListData, ListKind, Lyrics, NowPlaying, PlayState,
    Player, PlaylistEntry, Repeat, Row, Rows, SettingsState, SortKey, Summary, Tab, Target, UpNext,
    UpNextRow, ViewModel, ViewState,
};
use crate::ui::text::tr;

/// The dialogs the screens ask for (they belong to the platform: modal).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialog {
    /// Settings → Music folders → Add folder….
    AddMusicFolder,
    /// Import playlist….
    ImportPlaylist,
    /// Export playlist….
    ExportPlaylist(PlaylistId),
    /// Delete a playlist (asks first when it is not empty).
    DeletePlaylist(PlaylistId),
    /// Clear the history (asks first).
    ClearHistory,
    /// About WinPlayer.
    About,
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
    /// Close to the notification area: hide every window.
    fn hide_window(&self);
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
}

/// Which list is on screen.
#[derive(Debug, Clone, PartialEq, Default)]
enum Ctx {
    /// Nothing (no playlist).
    #[default]
    None,
    /// A user playlist or the history.
    List(ListRef),
    /// The album list.
    Albums,
    /// An album page ([`wp_core::library::Album::key`]).
    Album(String),
    /// Every song.
    Songs,
}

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

/// The view model of the screens on the App. See the module docs.
pub struct Bridge {
    app: Weak<RefCell<App>>,
    shell: Box<dyn Shell>,
    gen: Rc<Cell<u64>>,
    cache: RefCell<ListCache>,
    covers: RefCell<CoverIds>,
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
        app::Tab::Songs => Tab::Songs,
        app::Tab::History => Tab::History,
    }
}

fn app_tab(t: Tab) -> app::Tab {
    match t {
        Tab::Playlist => app::Tab::Playlist,
        Tab::Albums => app::Tab::Albums,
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
            if crate::ui::text::is_chinese() {
                format!("{}月{}日 {zh}", t.month, t.day)
            } else {
                let mon = MONTHS[(t.month as usize).clamp(1, 12) - 1];
                format!("{en}, {} {mon}", t.day)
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

fn group_of(lib: &Library, t: &TrackInfo) -> GroupInfo {
    if let Some(a) = lib_index(lib, t)
        .and_then(|i| lib.album_of_track(i))
        .and_then(|a| lib.albums().get(a))
    {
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
    let artist = if t.album_artist.trim().is_empty() {
        t.artist.clone()
    } else {
        t.album_artist.clone()
    };
    GroupInfo {
        key: Library::album_key(t),
        title,
        artist,
        year: t.year,
        cover_path: t.path.clone(),
    }
}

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
            covers: RefCell::new(CoverIds::default()),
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

    fn track_row(&self, lib: &Library, t: &TrackInfo, number: u32, played_at: String) -> Row {
        Row::Track {
            number,
            title: track_title(t).to_owned(),
            artist: t.artist.clone(),
            seconds: track_seconds(t).round() as u32,
            cover: self.cover_id(&group_of(lib, t).cover_path),
            played_at,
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

    fn ctx_of(a: &App) -> Ctx {
        let n = a.nav();
        match n.tab {
            app::Tab::Playlist => {
                Self::shown_playlist(a).map_or(Ctx::None, |id| Ctx::List(ListRef::User(id)))
            }
            app::Tab::Albums => match &n.album {
                Some(k) if a.library().find_album(k).is_some() => Ctx::Album(k.clone()),
                _ => Ctx::Albums,
            },
            app::Tab::Songs => Ctx::Songs,
            app::Tab::History => Ctx::List(ListRef::History),
        }
    }

    fn build(&self, a: &App) -> (ListData, Ctx, Vec<RowRef>) {
        let ctx = Self::ctx_of(a);
        let mut d = ListData::default();
        let mut map = Vec::new();
        let lib = a.library();
        match &ctx {
            Ctx::None => d.kind = ListKind::Playlist,
            Ctx::List(ListRef::User(id)) => {
                d.kind = ListKind::Playlist;
                let r = ListRef::User(*id);
                let rows = a.list_rows(r);
                if let Some(list) = a.list(r) {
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
                let playing = a
                    .now_playing()
                    .and_then(|t| lib.find_track(&t.path, if t.cue { t.start } else { 0.0 }))
                    .and_then(|i| lib.album_of_track(i));
                for ai in a.album_rows() {
                    let al = &lib.albums()[ai];
                    if playing == Some(ai) {
                        d.playing = Some(d.rows.len());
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
                    let hits: Option<HashSet<usize>> =
                        (!q.trim().is_empty()).then(|| lib.search_tracks(q).into_iter().collect());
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
                        d.rows
                            .push(self.track_row(lib, t, n as u32 + 1, String::new()));
                        map.push(RowRef::Lib(ti));
                    }
                    d.summary = Summary::Songs {
                        songs: shown.len(),
                        seconds: secs,
                    };
                }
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
                    let cover = lib
                        .album_of_track(ti)
                        .and_then(|al| lib.albums().get(al))
                        .map_or(t.path.as_str(), |al| al.cover_path.as_str());
                    d.rows.push(Row::Track {
                        number: 0,
                        title: track_title(t).to_owned(),
                        artist: t.artist.clone(),
                        seconds: track_seconds(t).round() as u32,
                        cover: self.cover_id(cover),
                        played_at: String::new(),
                    });
                    map.push(RowRef::Lib(ti));
                }
                d.summary = Summary::Library { songs: rows.len() };
            }
        }
        (d, ctx, map)
    }

    /// Consecutive tracks of the same album under one header.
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
        let mut last_cover = CoverId::NONE;
        let mut n = 0u32;
        for (row, t) in rows {
            let ti = lib_index(lib, t);
            // A library album: its strings are copied only for a header,
            // and its cover is looked up once per group.
            let cover = match ti
                .and_then(|i| lib.album_of_track(i))
                .and_then(|ai| lib.albums().get(ai))
            {
                Some(al) => {
                    if last.as_deref() != Some(al.key.as_str()) {
                        last_cover = self.cover_id(&al.cover_path);
                        d.rows.push(Row::Group {
                            title: al.title.clone(),
                            artist: al.artist.clone(),
                            year: al.year,
                            cover: last_cover,
                        });
                        map.push(RowRef::Header);
                        last = Some(al.key.clone());
                        n = 0;
                    }
                    last_cover
                }
                None => {
                    let g = group_of(lib, t);
                    let cover = self.cover_id(&g.cover_path);
                    if last.as_deref() != Some(g.key.as_str()) {
                        d.rows.push(Row::Group {
                            title: g.title,
                            artist: g.artist,
                            year: g.year,
                            cover,
                        });
                        map.push(RowRef::Header);
                        last = Some(g.key);
                        n = 0;
                    }
                    cover
                }
            };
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
                cover,
                played_at: String::new(),
            });
            map.push(RowRef::List(row));
        }
    }

    /// History: newest first under day headers, with clock times.
    fn history_rows(&self, a: &App, d: &mut ListData, map: &mut Vec<RowRef>) {
        let lib = a.library();
        let h = a.history();
        let list = h.list();
        let rows = a.list_rows(ListRef::History);
        let today = shell::local_time(unix_now()).day_number();
        let playing_now = a.state() != EnginePlayState::Stopped;
        let mut last_day: Option<i64> = None;
        let mut header = 0usize;
        let mut oldest: Option<i64> = None;
        for &r in &rows {
            let t = &list[r];
            let at = h.played_at(r);
            let lt = at.map(shell::local_time);
            let day = lt.map_or(i64::MIN, |l| l.day_number());
            if last_day != Some(day) {
                let label = match &lt {
                    Some(l) => day_label(l, today - day),
                    None => tr("Earlier", "更早").into(),
                };
                header = d.rows.len();
                d.rows.push(Row::Day { label, count: 0 });
                map.push(RowRef::Header);
                last_day = Some(day);
            }
            if let Some(Row::Day { count, .. }) = d.rows.get_mut(header) {
                *count += 1;
            }
            if lt.is_some() {
                oldest = Some(oldest.map_or(day, |o: i64| o.min(day)));
            }
            let now = r == 0 && playing_now && a.is_now_playing(t);
            if now {
                d.playing = Some(d.rows.len());
            }
            let stamp = match (now, lt) {
                (true, _) => tr("now", "现在").to_owned(),
                (false, Some(l)) => format!("{:02}:{:02}", l.hour, l.minute),
                (false, None) => String::new(),
            };
            d.rows.push(self.track_row(lib, t, 0, stamp));
            map.push(RowRef::List(r));
        }
        d.summary = Summary::History {
            plays: rows.len(),
            days: oldest.map_or(0, |o| (today - o + 1).max(1) as u32),
        };
    }

    /// Brings the cached list up to date.
    fn refresh_list(&self) {
        let gen = self.gen.get();
        if self.cache.borrow().gen == gen {
            return;
        }
        let Some((mut data, ctx, map)) = self.read_opt(|a| self.build(a)) else {
            return;
        };
        let mut c = self.cache.borrow_mut();
        c.gen = gen;
        let same_rows = c.ctx == ctx && c.data.kind == data.kind && c.data.rows == data.rows;
        if same_rows {
            data.id = c.data.id;
            c.map = map;
            if c.data.playing == data.playing && c.data.summary == data.summary {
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

    /// The rows of the list on screen (`r.list` must be the current list).
    fn rows_of(&self, r: &Rows) -> Option<(Ctx, Vec<RowRef>)> {
        self.refresh_list();
        let c = self.cache.borrow();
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

    /// The tracks rows stand for (an album row: its tracks).
    fn tracks_of(&self, ctx: &Ctx, refs: &[RowRef]) -> Vec<TrackInfo> {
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
                .cache
                .borrow()
                .map
                .get(r.rows[0])
                .is_some_and(|x| *x == RowRef::Header);
        match ctx {
            Ctx::None => {}
            Ctx::List(l) => {
                let rows = Self::list_rows_of(&refs);
                if single && !header {
                    // The list (as shown) from this row.
                    let all = self.read(|a| a.list_rows(l));
                    let start = all.iter().position(|&x| x == rows[0]).unwrap_or(0);
                    self.call(|a| a.play_list_rows(l, &all, start));
                } else {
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
            Ctx::Songs => {
                let lib_rows: Vec<usize> = refs
                    .iter()
                    .filter_map(|r| match r {
                        RowRef::Lib(i) => Some(*i),
                        _ => None,
                    })
                    .collect();
                if single {
                    let all = self.read(|a| a.song_rows().to_vec());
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

impl ViewModel for Bridge {
    fn view(&self) -> ViewState {
        self.read(|a| {
            let n = a.nav();
            let album = n.album.as_ref().and_then(|k| {
                a.library()
                    .find_album(k)
                    .map(|i| a.library().albums()[i].title.clone())
            });
            let scanning = a.scan_status().scanning;
            ViewState {
                tab: ui_tab(n.tab),
                lyrics: n.lyrics,
                album,
                playlist: Self::shown_playlist(a).map_or(0, ui_pid),
                search: a.search(n.tab).to_owned(),
                mini: n.mini,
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
                year: if t.year > 0 { t.year } else { g.year },
                cover: self.cover_id(&g.cover_path),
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

    fn up_next(&self) -> UpNext {
        self.read(|a| {
            if a.now_playing().is_none() {
                return UpNext::default();
            }
            let un = a.up_next(8);
            let lib = a.library();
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
                        cover: self.cover_id(&group_of(lib, t).cover_path),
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
                    playing: src == QueueSource::List(ListRef::User(l.id)),
                })
                .collect()
        })
    }

    fn settings(&self) -> SettingsState {
        self.read(|a| SettingsState {
            folders: a.folders().to_vec(),
            scanning: a.scan_status().scanning,
            close_to_tray: a.close_to_tray(),
            resume: a.resume_on_start(),
            language: match a.language() {
                app::Language::Auto => Language::Auto,
                app::Language::English => Language::English,
                app::Language::Chinese => Language::Chinese,
            },
            theme: a.theme_mode(),
        })
    }

    fn cover(&self, id: CoverId, px: u32) -> Option<Rc<CoverImage>> {
        let path = self.cover_path(id)?;
        self.read_opt(|a| match a.covers().get(&path, px) {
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

    fn command(&mut self, cmd: Command) {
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
            Command::OpenAlbum(r) => {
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
                    self.call(|a| {
                        a.set_search(app::Tab::Albums, "");
                        a.open_album(&k);
                    });
                }
            }
            Command::CloseAlbum => self.call(App::close_album),
            Command::Search(s) => self.call(|a| {
                let tab = a.nav().tab;
                a.set_search(tab, &s);
            }),
            Command::SetMini(on) => self.call(|a| a.set_mini(on)),

            // ---- list rows ----
            Command::Play(r) => self.play(&r),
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
            Command::SortPlaylist(id, key) => {
                let key = match key {
                    SortKey::Title => wp_core::playlist::SortKey::Title,
                    SortKey::Artist => wp_core::playlist::SortKey::Artist,
                    SortKey::Album => wp_core::playlist::SortKey::Album,
                };
                if let Some(id) = app_pid(id) {
                    self.call(|a| {
                        a.sort_playlist(id, key);
                    });
                }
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
            Command::SetResume(on) => self.call(|a| a.set_resume_on_start(on)),
            Command::About => self.shell.dialog(Dialog::About),
            Command::Minimized => {}
            Command::Close => {
                let action = self.read_opt(App::close_action);
                match action {
                    Some(CloseAction::HideToTray) => self.shell.hide_window(),
                    _ => self.call(App::quit),
                }
            }
            Command::Exit => self.call(App::quit),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testutil::{write_wav, Harness, TempDir};
    use crate::app::AppEvent;

    /// Runs App calls directly and records their events.
    struct TestShell {
        app: Weak<RefCell<App>>,
        gen: Rc<Cell<u64>>,
        dialogs: Rc<RefCell<Vec<Dialog>>>,
        events: Rc<RefCell<Vec<AppEvent>>>,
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
        fn show_in_folder(&self, _path: &str) {}
        fn hide_window(&self) {}
    }

    type Dialogs = Rc<RefCell<Vec<Dialog>>>;

    fn setup(tmp: &TempDir) -> (Rc<RefCell<App>>, Bridge, Dialogs) {
        let m = tmp.path("Music");
        for f in [
            "Alpha/01 Dawn.wav",
            "Alpha/02 Noon.wav",
            "Beta/01 Dusk.wav",
            "Beta/02 Night.wav",
        ] {
            write_wav(&paths::join(&m, f), 0.4, 8000);
        }
        let mut h = Harness::new(&tmp.path("data"), Some(&m));
        h.app.start(&[]);
        h.pump_until("scan", |a, _| {
            !a.scan_status().scanning && a.library().progress().finished
        });
        h.take();
        let Harness { app, .. } = h;
        let app = Rc::new(RefCell::new(app));
        let dialogs = Rc::new(RefCell::new(Vec::new()));
        let gen = Rc::new(Cell::new(0));
        let shell = TestShell {
            app: Rc::downgrade(&app),
            gen: Rc::clone(&gen),
            dialogs: Rc::clone(&dialogs),
            events: Rc::new(RefCell::new(Vec::new())),
        };
        let mut b = Bridge::new(&app, Box::new(shell));
        b.gen = gen;
        (app, b, dialogs)
    }

    fn titles(d: &ListData) -> Vec<String> {
        d.rows
            .iter()
            .map(|r| match r {
                Row::Group { title, .. } => format!("[{title}]"),
                Row::Day { label, count } => format!("<{label} {count}>"),
                Row::Track { title, .. } => title.clone(),
                Row::Album { title, songs, .. } => format!("{title}/{songs}"),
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
                cover: match &l.rows[1] {
                    Row::Track { cover, .. } => *cover,
                    _ => CoverId::NONE,
                },
                played_at: String::new(),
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
        assert_eq!(app_pid(ui_pid(PlaylistId(0))), Some(PlaylistId(0)));
        assert_eq!(app_pid(0), None);
    }
}
