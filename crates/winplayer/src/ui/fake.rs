//! A [`ViewModel`] with the invented content of the design mockup
//! (`docs/design/mockup/data.js`): for the screens demo, screenshots and
//! development without the player. Every title, name and lyric line is
//! invented.
//!
//! Commands change the fake state as the app would (tabs, search, play /
//! pause, volume, modes, playlists, reorder …); nothing plays.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::model::*;
use super::text::{title_starts, tr};
use crate::uninstall;
use wp_core::lrc::{LyricLine, Lyrics};

/// Cover motif of the mockup's generated art.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Motif {
    Moon,
    Square,
    Tri,
    Dot,
    Sun,
    Stripes,
    Wave,
    LetterU,
}

struct Album {
    title: &'static str,
    artist: &'static str,
    year: i32,
    colors: [u32; 2],
    motif: Motif,
    /// (title, length, track artist if not the album's)
    tracks: &'static [(&'static str, &'static str, &'static str)],
}

// Only the last part of a path is shown: it must be one of this system.
#[cfg(windows)]
const MUSIC: &str = "C:\\Users\\Demo\\Music";
#[cfg(windows)]
const LRC: &str = "C:\\Users\\Demo\\Music\\林晓雨\\纸飞机与灯塔.lrc";
#[cfg(not(windows))]
const MUSIC: &str = "/home/demo/Music";
#[cfg(not(windows))]
const LRC: &str = "/home/demo/Music/林晓雨/纸飞机与灯塔.lrc";

const ALBUMS: [Album; 12] = [
    Album {
        title: "星河漫步",
        artist: "林晓雨",
        year: 2019,
        colors: [0x2b2f77, 0xf2c6dd],
        motif: Motif::Moon,
        tracks: &[
            ("银色的风", "4:12", ""),
            ("纸飞机与灯塔", "3:47", ""),
            ("慢慢走回家", "5:03", ""),
        ],
    },
    Album {
        title: "Paper Lanterns",
        artist: "The Quiet Harbor",
        year: 2021,
        colors: [0xc98a7a, 0xe9c39a],
        motif: Motif::Square,
        tracks: &[
            ("Lantern Song", "3:58", ""),
            ("Harbor Lights", "4:26", ""),
            ("Slow Tide", "3:31", ""),
            ("Letters Home", "4:44", ""),
        ],
    },
    Album {
        title: "夏の終わりに",
        artist: "青木ユウ",
        year: 2018,
        colors: [0xff9a6b, 0xff5f6d],
        motif: Motif::Tri,
        tracks: &[
            ("夕立のあとで", "4:05", ""),
            ("線香花火", "3:39", ""),
            ("帰り道", "4:51", ""),
        ],
    },
    Album {
        title: "Northern Lines",
        artist: "Mira Vale",
        year: 2016,
        colors: [0x14606b, 0x7fc8a9],
        motif: Motif::Moon,
        tracks: &[
            ("Cold Platform", "3:24", ""),
            ("Ticket Home", "4:31", ""),
            ("Signal Lamp", "3:57", ""),
        ],
    },
    Album {
        title: "푸른 밤",
        artist: "하늘빛",
        year: 2020,
        colors: [0x0f2233, 0x2c5a73],
        motif: Motif::Dot,
        tracks: &[("별빛 정원", "3:48", ""), ("새벽 버스", "4:10", "")],
    },
    Album {
        title: "Morning Tea",
        artist: "Sunny Field",
        year: 2023,
        colors: [0xff9f1a, 0xffd21a],
        motif: Motif::Sun,
        tracks: &[("Kettle Blues", "2:58", ""), ("Window Seat", "3:36", "")],
    },
    Album {
        title: "雨夜电台",
        artist: "陈默",
        year: 2015,
        colors: [0x3d1d6e, 0xd0587e],
        motif: Motif::Moon,
        tracks: &[
            ("午夜频率", "4:20", ""),
            ("雨停之前", "3:52", ""),
            ("旧收音机", "4:37", ""),
        ],
    },
    Album {
        title: "Live at the Lighthouse",
        artist: "Coastal Echo",
        year: 2012,
        colors: [0x2a2c30, 0x6a6e76],
        motif: Motif::Square,
        tracks: &[
            ("Opening Waves", "5:25", ""),
            ("Keeper's Stair", "4:02", ""),
            ("Foghorn Lullaby", "6:11", ""),
        ],
    },
    Album {
        title: "城市之光 City Lights",
        artist: "Various Artists",
        year: 2017,
        colors: [0x7a1df0, 0x4a00e0],
        motif: Motif::Tri,
        tracks: &[
            ("霓虹路口", "3:33", "周一然"),
            ("Last Train", "4:08", "Glass Pilots"),
            ("天台", "3:59", "林晓雨"),
        ],
    },
    Album {
        title: "Untitled Sketches",
        artist: "Dust Atlas",
        year: 2022,
        colors: [0x6b4423, 0xa0703a],
        motif: Motif::LetterU,
        tracks: &[("Sketch No. 1", "2:22", ""), ("Sketch No. 2", "2:45", "")],
    },
    Album {
        title: "Glass Garden",
        artist: "Ivory Lane",
        year: 2014,
        colors: [0x1d976c, 0x93f9b9],
        motif: Motif::Stripes,
        tracks: &[
            ("Greenhouse", "3:15", ""),
            ("Dew Point", "4:01", ""),
            ("Fern Song", "3:28", ""),
        ],
    },
    Album {
        title: "風の手紙",
        artist: "水野あかり",
        year: 2011,
        colors: [0x36d1dc, 0x5b86e5],
        motif: Motif::Wave,
        tracks: &[
            ("春一番", "4:14", ""),
            ("手紙", "3:50", ""),
            ("遠い町", "4:33", ""),
        ],
    },
];

/// Songs A–Z (Latin first, then CJK by pinyin), as the mockup sorts them
/// with `Intl.Collator('zh-u-co-pinyin')`: (album, track).
const SONGS_AZ: [(usize, usize); 34] = [
    (3, 0),
    (10, 1),
    (10, 2),
    (7, 2),
    (10, 0),
    (1, 1),
    (7, 1),
    (5, 0),
    (1, 0),
    (8, 1),
    (1, 3),
    (7, 0),
    (3, 2),
    (9, 0),
    (9, 1),
    (1, 2),
    (3, 1),
    (5, 1),
    (11, 0),
    (2, 2),
    (6, 2),
    (0, 2),
    (8, 0),
    (11, 1),
    (8, 2),
    (6, 0),
    (2, 0),
    (2, 1),
    (0, 0),
    (6, 1),
    (11, 2),
    (0, 1),
    (4, 0),
    (4, 1),
];

/// History of the mockup, with the number of plays, which came later: (day
/// label en, zh, [(album, track, time, plays)]).
type Day = (
    &'static str,
    &'static str,
    &'static [(usize, usize, &'static str, u32)],
);
/// A line of the history: song, time, plays.
type Played = (Song, &'static str, u32);
const HISTORY: [Day; 3] = [
    (
        "Today",
        "今天",
        &[
            (0, 1, "21:40", 3),
            (0, 0, "21:36", 2),
            (5, 0, "21:33", 1),
            (6, 0, "21:28", 1),
        ],
    ),
    (
        "Yesterday",
        "昨天",
        &[
            (1, 1, "23:02", 1),
            (1, 0, "22:58", 1),
            (4, 0, "22:54", 12),
            (2, 0, "22:50", 1),
            (2, 2, "22:41", 3),
            (0, 1, "22:37", 2),
        ],
    ),
    (
        "Thursday, 17 Dec",
        "12月17日 星期四",
        &[
            (3, 0, "08:12", 1),
            (3, 1, "08:08", 2),
            (10, 0, "08:04", 1),
            (11, 1, "07:59", 1),
            (7, 2, "07:52", 1),
        ],
    ),
];

const LYRICS: [(&str, &str); 9] = [
    ("纸飞机越过旧屋顶", "A paper plane crosses the old rooftops"),
    ("把晚风折成一封信", "Folding the evening wind into a letter"),
    ("灯塔在远方眨眼睛", "The lighthouse blinks far away"),
    ("我数着浪花等天明", "I count the waves until dawn"),
    ("如果你也看见那束光", "If you can see that beam too"),
    ("请替我说一声晚安", "Say good night for me"),
    ("星星落进了口袋里", "Stars have fallen into my pocket"),
    ("口袋里装着整个夏季", "My pocket holds the whole summer"),
    ("纸飞机飞回了屋顶", "The paper plane flies back to the roof"),
];

fn secs(t: &str) -> u32 {
    let (m, s) = t.split_once(':').unwrap_or(("0", "0"));
    m.parse::<u32>().unwrap_or(0) * 60 + s.parse::<u32>().unwrap_or(0)
}

/// A song reference: (album, track).
type Song = (usize, usize);

fn artist_of(s: Song) -> &'static str {
    let t = ALBUMS[s.0].tracks[s.1];
    if t.2.is_empty() {
        ALBUMS[s.0].artist
    } else {
        t.2
    }
}

fn cover_of(album: usize) -> CoverId {
    CoverId(album as u64 + 1)
}

/// Marks the id of a side list.
const SIDE: u64 = 1 << 63;

struct Playlist {
    id: u64,
    name: String,
    songs: Vec<Song>,
}

/// The jumping bars and their caps at one moment of the mockup's loop
/// (`bars.js`, step 52): 20 of them, and the design's 11 and 14.
const LEVELS: [f32; 20] = [
    0.667, 0.710, 0.708, 0.816, 0.891, 0.816, 0.410, 0.515, 0.425, 0.333, //
    0.391, 0.416, 0.384, 0.408, 0.325, 0.326, 0.376, 0.480, 0.599, 0.677,
];
const CAPS: [f32; 20] = [
    0.667, 0.719, 0.778, 0.925, 1.0, 0.925, 0.517, 0.609, 0.510, 0.379, //
    0.470, 0.416, 0.426, 0.408, 0.423, 0.359, 0.480, 0.589, 0.708, 0.787,
];
const SPECTRA: [(&[f32], &[f32]); 2] = [
    (
        &[
            0.687, 0.723, 0.891, 0.636, 0.547, 0.367, 0.431, 0.414, 0.371, 0.469, 0.658,
        ],
        &[
            0.687, 0.789, 1.0, 0.717, 0.642, 0.446, 0.431, 0.414, 0.425, 0.579, 0.767,
        ],
    ),
    (
        &[
            0.677, 0.711, 0.820, 0.891, 0.509, 0.532, 0.353, 0.401, 0.434, 0.411, 0.349, 0.372,
            0.497, 0.667,
        ],
        &[
            0.677, 0.761, 0.929, 1.0, 0.621, 0.626, 0.446, 0.480, 0.434, 0.411, 0.445, 0.477,
            0.606, 0.776,
        ],
    ),
];

/// The fake player state.
pub struct FakeModel {
    view: ViewState,
    player: Player,
    playing: Option<Song>,
    queue: Vec<Song>,
    queue_name: String,
    playlists: Vec<Playlist>,
    /// The playlists' views, if not the design's (headings, own order).
    views: Vec<(u64, PlaylistView)>,
    next_playlist_id: u64,
    history: Vec<(usize, Vec<Played>)>,
    lyrics: Option<Rc<Lyrics>>,
    settings: SettingsState,
    /// Position is fixed (screenshots) instead of following the clock.
    frozen: bool,
    started: Option<(Instant, f64)>,
    list_cache: RefCell<Option<Rc<ListData>>>,
    list_gen: u64,
    side_room: bool,
    covers: RefCell<HashMap<(CoverId, u32), Rc<CoverImage>>>,
    /// Somebody looks at the jumping bars (for tests).
    pub watched: Cell<bool>,
    /// Commands received (for tests and the demo's log).
    pub log: Vec<Command>,
}

impl Default for FakeModel {
    fn default() -> Self {
        FakeModel::new()
    }
}

impl FakeModel {
    /// The mockup's state: "Chill 放松" playing 纸飞机与灯塔 at 1:23 (frozen
    /// there), Repeat all, volume 70 %.
    pub fn new() -> FakeModel {
        let chill: Vec<Song> = (0..4)
            .flat_map(|a| (0..ALBUMS[a].tracks.len()).map(move |t| (a, t)))
            .collect();
        let all: Vec<Song> = (0..ALBUMS.len())
            .flat_map(|a| (0..ALBUMS[a].tracks.len()).map(move |t| (a, t)))
            .collect();
        let pick = |n: usize, skip: usize| -> Vec<Song> {
            all.iter().cycle().skip(skip).take(n).copied().collect()
        };
        let playlists = vec![
            Playlist {
                id: 1,
                name: "Chill 放松".into(),
                songs: chill.clone(),
            },
            Playlist {
                id: 2,
                name: "Gym".into(),
                songs: pick(24, 5),
            },
            Playlist {
                id: 3,
                name: "Late night drive".into(),
                songs: pick(18, 13),
            },
            Playlist {
                id: 4,
                name: "J-Pop ベスト".into(),
                songs: pick(9, 7),
            },
        ];
        let history = HISTORY
            .iter()
            .enumerate()
            .map(|(d, (_, _, rows))| {
                let rows = rows.iter().map(|&(a, t, w, n)| ((a, t), w, n));
                (d, rows.collect())
            })
            .collect();
        let mut m = FakeModel {
            view: ViewState {
                tab: Tab::Playlist,
                playlist: 1,
                ..ViewState::default()
            },
            player: Player {
                state: PlayState::Playing,
                position: 83.0,
                duration: 227.0,
                volume: 0.7,
                muted: false,
                shuffle: false,
                repeat: Repeat::All,
                can_play: true,
                no_sound: false,
            },
            playing: Some((0, 1)),
            queue: chill,
            queue_name: "Chill 放松".into(),
            views: Vec::new(),
            playlists,
            next_playlist_id: 5,
            history,
            lyrics: None,
            settings: SettingsState {
                background: Some(Background::Tray),
                folders: vec![MUSIC.into()],
                scanning: false,
                close_to_tray: false,
                ask_close: true,
                on_top: false,
                mini_on_top: true,
                over_borderless: false,
                edge_hide: false,
                menu_bar: cfg!(target_os = "macos").then_some((true, true)),
                tray_only: false,
                tray_icon: true,
                less_motion: false,
                bars: true,
                same_loudness: true,
                artists_tab: false,
                side_list: false,
                global_keys: GlobalKeys::Off,
                sleep: None,
                album_sort: AlbumSort::Artist,
                resume: true,
                language: Language::Auto,
                theme: wp_ui::theme::Mode::FollowWindows,
                notify: false,
                update_check: None,
                update: None,
            },
            frozen: true,
            started: None,
            list_cache: RefCell::new(None),
            list_gen: 1,
            side_room: false,
            covers: RefCell::new(HashMap::new()),
            watched: Cell::new(false),
            log: Vec::new(),
        };
        m.lyrics = Some(Rc::new(m.make_lyrics()));
        m
    }

    /// The empty library: nothing playing, no playlists but "Default".
    pub fn empty() -> FakeModel {
        let mut m = FakeModel::new();
        m.playing = None;
        m.queue.clear();
        m.queue_name.clear();
        m.playlists = vec![Playlist {
            id: 1,
            name: tr("Default", "默认").into(),
            songs: Vec::new(),
        }];
        m.history.clear();
        m.lyrics = None;
        m.view.empty_library = true;
        m.player = Player {
            state: PlayState::Stopped,
            position: 0.0,
            duration: 0.0,
            volume: 0.7,
            repeat: Repeat::Off,
            can_play: false,
            no_sound: false,
            ..Player::default()
        };
        m
    }

    /// Lets the clock run while playing (the demo without `--frozen`).
    pub fn set_frozen(&mut self, frozen: bool) {
        self.frozen = frozen;
        self.started = None;
        if !frozen && self.player.state == PlayState::Playing {
            self.started = Some((Instant::now(), self.player.position));
        }
    }

    /// A build with the update check, and a newer version found: the
    /// main window shows the update banner and Options its toggle.
    pub fn with_update(mut self, version: &str) -> FakeModel {
        self.settings.update_check = Some(true);
        self.settings.update = Some(UpdateInfo {
            version: version.to_owned(),
            notes: "Faster start-up and a quieter tray".into(),
            has_link: true,
            install: true,
            ..UpdateInfo::default()
        });
        self
    }

    /// Its banner in one of its other states; without `install` it can only
    /// be downloaded by hand.
    pub fn with_update_step(mut self, install: bool, step: UpdateStep) -> FakeModel {
        if let Some(u) = &mut self.settings.update {
            u.install = install;
            u.step = step;
        }
        self
    }

    /// What closing the window can do on this pretend desktop.
    pub fn with_background(mut self, b: Option<Background>) -> FakeModel {
        self.settings.background = b;
        self.settings.ask_close = b.is_some();
        self
    }

    /// Playing was tried and there is no sound device.
    pub fn without_sound(mut self) -> FakeModel {
        self.player.no_sound = true;
        self.player.state = PlayState::Paused;
        self
    }

    /// Removes the lyrics of the song playing (the no-lyrics state).
    pub fn without_lyrics(mut self) -> FakeModel {
        self.lyrics = None;
        self
    }

    /// The song playing has lyrics without times.
    pub fn with_plain_lyrics(mut self) -> FakeModel {
        let one = self.make_lyrics();
        self.lyrics = Some(Rc::new(Lyrics {
            source: "embedded".into(),
            synced: false,
            lines: one
                .lines
                .iter()
                .cycle()
                .take(48)
                .map(|l| LyricLine {
                    text: l.text.clone(),
                    ..LyricLine::default()
                })
                .collect(),
            ..Lyrics::default()
        }));
        self
    }

    /// Applies a command (as the screens would send it).
    pub fn apply(&mut self, cmd: Command) {
        self.command(cmd);
    }

    fn make_lyrics(&self) -> Lyrics {
        // Line 3 is being sung at 1:23, 45 % in (the mockup's karaoke
        // sweep): its sweep lasts 0.25 s per display cell + 0.5 s = 4.5 s.
        let start = 83.0 - 0.45 * 4.5 - 2.0 * 8.0;
        let lines = LYRICS
            .iter()
            .enumerate()
            .map(|(i, (t, tr))| {
                let time = start + i as f64 * 8.0;
                LyricLine {
                    time,
                    end: time + 8.0,
                    text: (*t).into(),
                    translation: (*tr).into(),
                    words: Vec::new(),
                }
            })
            .collect();
        Lyrics {
            source: LRC.into(),
            synced: true,
            lines,
            ..Lyrics::default()
        }
    }

    fn position(&self) -> f64 {
        match self.started {
            Some((t0, p0)) => (p0 + t0.elapsed().as_secs_f64()).min(self.player.duration),
            None => self.player.position,
        }
    }

    fn invalidate_list(&mut self) {
        self.list_gen += 1;
        *self.list_cache.borrow_mut() = None;
    }

    fn matches(&self, s: Song) -> bool {
        let q = self.view.search.trim().to_lowercase();
        if q.is_empty() {
            return true;
        }
        let a = &ALBUMS[s.0];
        [a.tracks[s.1].0, artist_of(s), a.title]
            .iter()
            .any(|f| f.to_lowercase().contains(&q))
    }

    fn view_of(&self, id: u64) -> PlaylistView {
        let set = self.views.iter().find(|v| v.0 == id);
        let design = PlaylistView {
            albums: true,
            ..PlaylistView::default()
        };
        set.map_or(design, |v| v.1)
    }

    fn shown_playlist(&self) -> Option<&Playlist> {
        self.playlists.iter().find(|p| p.id == self.view.playlist)
    }

    fn track_row(&self, s: Song, number: u32, played_at: &str) -> Row {
        let t = ALBUMS[s.0].tracks[s.1];
        Row::Track {
            number,
            title: t.0.into(),
            artist: artist_of(s).into(),
            seconds: secs(t.1),
            cover: cover_of(s.0),
            played_at: played_at.into(),
            plays: 0,
        }
    }

    /// Album groups: consecutive songs of the same album under one header.
    fn grouped(&self, songs: &[Song], out: &mut ListData, map: &mut Vec<Option<Song>>) {
        let mut last: Option<usize> = None;
        let mut n = 0;
        for &s in songs.iter().filter(|s| self.matches(**s)) {
            if !out.plain && last != Some(s.0) {
                let a = &ALBUMS[s.0];
                out.rows.push(Row::Group {
                    title: a.title.into(),
                    artist: a.artist.into(),
                    year: a.year,
                    cover: cover_of(s.0),
                });
                map.push(None);
                last = Some(s.0);
                n = 0;
            }
            n += 1;
            if self.playing == Some(s) && out.playing.is_none() {
                out.playing = Some(out.rows.len());
            }
            out.rows.push(self.track_row(s, n, ""));
            map.push(Some(s));
        }
    }

    /// The list on screen and, per row, the song it stands for.
    fn build(&self) -> (ListData, Vec<Option<Song>>) {
        self.build_page(self.view.page())
    }

    /// ...with this page of an album or artist open.
    fn build_page(&self, page: Option<&String>) -> (ListData, Vec<Option<Song>>) {
        let mut d = ListData {
            id: self.list_gen,
            ..ListData::default()
        };
        let mut map = Vec::new();
        match (self.view.tab, page) {
            (Tab::Playlist, _) => {
                d.kind = ListKind::Playlist;
                d.plain = !self.view_of(self.view.playlist).headings();
                if let Some(p) = self.shown_playlist() {
                    let songs = p.songs.clone();
                    self.grouped(&songs, &mut d, &mut map);
                    d.summary = Summary::Songs {
                        songs: p.songs.len(),
                        seconds: p
                            .songs
                            .iter()
                            .map(|s| secs(ALBUMS[s.0].tracks[s.1].1) as u64)
                            .sum(),
                    };
                }
            }
            (Tab::Albums, Some(title)) => {
                d.kind = ListKind::Album;
                if let Some(ai) = ALBUMS.iter().position(|a| a.title == title) {
                    let songs: Vec<Song> = (0..ALBUMS[ai].tracks.len()).map(|t| (ai, t)).collect();
                    self.grouped(&songs, &mut d, &mut map);
                    d.summary = Summary::Songs {
                        songs: songs.len(),
                        seconds: songs
                            .iter()
                            .map(|s| secs(ALBUMS[s.0].tracks[s.1].1) as u64)
                            .sum(),
                    };
                }
            }
            (Tab::Albums, None) => {
                d.kind = ListKind::Albums;
                let q = self.view.search.trim().to_lowercase();
                for (i, a) in ALBUMS.iter().enumerate() {
                    if !q.is_empty()
                        && !a.title.to_lowercase().contains(&q)
                        && !a.artist.to_lowercase().contains(&q)
                    {
                        continue;
                    }
                    if self.playing.is_some_and(|s| s.0 == i) {
                        d.playing = Some(d.rows.len());
                    }
                    d.rows.push(Row::Album {
                        title: a.title.into(),
                        artist: a.artist.into(),
                        year: a.year,
                        songs: a.tracks.len(),
                        cover: cover_of(i),
                    });
                    map.push(Some((i, 0)));
                }
                d.summary = Summary::Albums {
                    albums: 128,
                    songs: 1204,
                };
            }
            (Tab::Artists, None) => {
                d.kind = ListKind::Artists;
                let mut names: Vec<&str> = ALBUMS.iter().map(|a| a.artist).collect();
                names.sort_unstable();
                names.dedup();
                for name in names {
                    let of: Vec<usize> = (0..ALBUMS.len())
                        .filter(|&i| ALBUMS[i].artist == name)
                        .collect();
                    d.rows.push(Row::Album {
                        title: name.into(),
                        artist: super::text::albums(of.len()),
                        year: 0,
                        songs: of.iter().map(|&i| ALBUMS[i].tracks.len()).sum(),
                        cover: cover_of(of[0]),
                    });
                    map.push(Some((of[0], 0)));
                }
                d.summary = Summary::Artists {
                    artists: d.rows.len(),
                    songs: 1204,
                };
            }
            (Tab::Artists, _) => {
                d.kind = ListKind::Songs;
                let all = (0..ALBUMS.len())
                    .flat_map(|a| (0..ALBUMS[a].tracks.len()).map(move |t| (a, t)))
                    .filter(|&s| self.view.artist.as_deref() == Some(artist_of(s)));
                for s in all.filter(|&s| self.matches(s)) {
                    if self.playing == Some(s) {
                        d.playing = Some(d.rows.len());
                    }
                    let mut row = self.track_row(s, 0, "");
                    if let Row::Track { artist, .. } = &mut row {
                        *artist = ALBUMS[s.0].title.into();
                    }
                    d.rows.push(row);
                    map.push(Some(s));
                }
                d.summary = Summary::Songs {
                    songs: d.rows.len(),
                    seconds: 754,
                };
            }
            (Tab::Songs, _) => {
                d.kind = ListKind::Songs;
                for &s in SONGS_AZ.iter().filter(|s| self.matches(**s)) {
                    if self.playing == Some(s) {
                        d.playing = Some(d.rows.len());
                    }
                    d.rows.push(self.track_row(s, 0, ""));
                    map.push(Some(s));
                }
                d.summary = Summary::Library { songs: 1204 };
            }
            (Tab::History, _) => {
                d.kind = ListKind::History;
                for (day, rows) in &self.history {
                    let rows: Vec<_> = rows.iter().filter(|(s, ..)| self.matches(*s)).collect();
                    if rows.is_empty() {
                        continue;
                    }
                    let (en, zh, _) = HISTORY[*day];
                    d.rows.push(Row::Day {
                        label: tr(en, zh).into(),
                        count: rows.len(),
                    });
                    map.push(None);
                    for (s, at, times) in rows {
                        // The newest entry is the song playing now.
                        if d.playing.is_none() && self.playing == Some(*s) && d.rows.len() == 1 {
                            d.playing = Some(d.rows.len());
                        }
                        let mut row = self.track_row(*s, 0, at);
                        if let Row::Track { plays, .. } = &mut row {
                            *plays = *times;
                        }
                        d.rows.push(row);
                        map.push(Some(*s));
                    }
                }
                d.summary = Summary::History {
                    plays: 212,
                    days: 30,
                };
            }
        }
        (d, map)
    }

    /// The side list came or went: beside it a page is always open.
    fn fix_side(&mut self) {
        let v = &mut self.view;
        v.side = self.side_room && self.settings.side_list && {
            matches!(v.tab, Tab::Playlist | Tab::Albums | Tab::Artists)
        };
        let at = self.playing.map_or(0, |s| s.0);
        if v.side && v.tab == Tab::Albums {
            v.album.get_or_insert(ALBUMS[at].title.into());
        }
        if v.side && v.tab == Tab::Artists {
            v.artist.get_or_insert(ALBUMS[at].artist.into());
        }
        self.invalidate_list();
    }

    fn songs_of(&self, r: &Rows) -> Vec<Song> {
        let (d, map) = match r.list {
            l if l == self.list_gen => self.build(),
            l if l == self.list_gen | SIDE => self.build_page(None),
            _ => return Vec::new(),
        };
        let mut out = Vec::new();
        for &i in &r.rows {
            match (d.rows.get(i), map.get(i).copied().flatten()) {
                (Some(Row::Album { .. }), Some((a, _))) => {
                    out.extend((0..ALBUMS[a].tracks.len()).map(|t| (a, t)))
                }
                (Some(Row::Group { .. }), _) => {
                    // the songs under this header
                    let mut j = i + 1;
                    while let Some(Some(s)) = map.get(j) {
                        out.push(*s);
                        j += 1;
                    }
                }
                (_, Some(s)) => out.push(s),
                _ => {}
            }
        }
        out
    }

    /// The songs of mini mode's list.
    fn song_list(&self) -> &[Song] {
        match self.queue.is_empty() {
            false => &self.queue,
            true if self.view.empty_library => &[],
            true => &SONGS_AZ,
        }
    }

    fn play_song(&mut self, s: Song) {
        self.playing = Some(s);
        self.player.state = PlayState::Playing;
        self.player.position = 0.0;
        self.player.duration = secs(ALBUMS[s.0].tracks[s.1].1) as f64;
        self.started = (!self.frozen).then(|| (Instant::now(), 0.0));
        self.lyrics = (s == (0, 1)).then(|| Rc::new(self.make_lyrics()));
        if let Some(d) = self.history.first_mut() {
            let old = d.1.iter().position(|x| x.0 == s).map(|i| d.1.remove(i));
            d.1.insert(0, (s, "now", old.map_or(1, |x| x.2 + 1)));
        }
        self.invalidate_list();
    }

    fn step(&mut self, d: isize) {
        let Some(cur) = self.playing else { return };
        let Some(i) = self.queue.iter().position(|s| *s == cur) else {
            return;
        };
        let n = self.queue.len() as isize;
        let j = (i as isize + d).rem_euclid(n.max(1)) as usize;
        if let Some(&s) = self.queue.get(j) {
            self.play_song(s);
        }
    }

    fn playlist_mut(&mut self, id: u64) -> Option<&mut Playlist> {
        self.playlists.iter_mut().find(|p| p.id == id)
    }
}

impl SongSource for FakeModel {
    fn songs(&self) -> Songs {
        let list = self.song_list();
        let queue = !self.queue.is_empty();
        Songs {
            stamp: self.list_gen,
            queue,
            len: list.len(),
            current: (self.playing).and_then(|p| list.iter().position(|s| *s == p && queue)),
        }
    }

    fn song_rows(&self, first: usize, n: usize) -> Vec<SongRow> {
        let list = self.song_list().iter().enumerate().skip(first).take(n);
        list.map(|(i, &s)| SongRow {
            key: if self.queue.is_empty() {
                SongKey::Library(i as u64)
            } else {
                SongKey::Queue(i as u64)
            },
            title: ALBUMS[s.0].tracks[s.1].0.into(),
            artist: artist_of(s).into(),
            seconds: secs(ALBUMS[s.0].tracks[s.1].1),
        })
        .collect()
    }

    fn song_position(&self, key: SongKey) -> Option<usize> {
        let i = match key {
            SongKey::Queue(id) | SongKey::Library(id) => id as usize,
        };
        let queue = matches!(key, SongKey::Queue(_));
        (i < self.song_list().len() && queue != self.queue.is_empty()).then_some(i)
    }

    fn song_starting(&self, text: &str, from: usize) -> Option<usize> {
        let list = self.song_list();
        let from = from.min(list.len());
        (from..list.len())
            .chain(0..from)
            .find(|&i| title_starts(ALBUMS[list[i].0].tracks[list[i].1].0, text))
    }
}

impl ViewModel for FakeModel {
    fn view(&self) -> ViewState {
        self.view.clone()
    }

    fn player(&self) -> Player {
        Player {
            position: self.position(),
            ..self.player
        }
    }

    fn now_playing(&self) -> Option<NowPlaying> {
        let s = self.playing?;
        let a = &ALBUMS[s.0];
        let title = a.tracks[s.1].0;
        Some(NowPlaying {
            title: title.into(),
            artist: artist_of(s).into(),
            album: a.title.into(),
            album_page: true,
            credits: std::iter::once(0..artist_of(s).len()).collect(),
            year: a.year,
            cover: cover_of(s.0),
            lrc_name: format!("{title}.lrc"),
            from: self.queue_name.clone(),
            index: self.queue.iter().position(|x| *x == s).map_or(0, |i| i + 1),
            count: self.queue.len(),
        })
    }

    fn lyrics(&self) -> Option<Rc<Lyrics>> {
        self.lyrics.clone()
    }

    fn side(&self) -> Rc<ListData> {
        let mut d = match (self.view.side, self.view.tab) {
            (false, _) => ListData::default(),
            (_, Tab::Playlist) => ListData {
                kind: ListKind::Playlists,
                shown: (self.playlists.iter()).position(|p| p.id == self.view.playlist),
                rows: (self.playlists().into_iter())
                    .map(|p| SideEntry {
                        id: p.id,
                        name: p.name,
                        songs: p.songs,
                        playing: p.playing,
                    })
                    .chain([SideEntry {
                        id: 0,
                        name: tr("New playlist…", "新建歌单…").into(),
                        songs: 0,
                        playing: false,
                    }])
                    .map(Row::Playlist)
                    .collect(),
                ..ListData::default()
            },
            _ => {
                let mut d = self.build_page(None).0;
                let page = self.view.page();
                d.shown = (d.rows.iter())
                    .position(|r| matches!(r, Row::Album { title, .. } if Some(title) == page));
                d
            }
        };
        d.id = self.list_gen | SIDE;
        Rc::new(d)
    }

    fn list(&self) -> Rc<ListData> {
        if let Some(l) = self.list_cache.borrow().as_ref() {
            return l.clone();
        }
        let l = Rc::new(self.build().0);
        *self.list_cache.borrow_mut() = Some(l.clone());
        l
    }

    fn up_next(&self) -> UpNext {
        let Some(cur) = self.playing else {
            return UpNext::default();
        };
        let i = self.queue.iter().position(|s| *s == cur).unwrap_or(0);
        let rest = &self.queue[(i + 1).min(self.queue.len())..];
        UpNext {
            source: self.queue_name.clone(),
            rows: rest
                .iter()
                .take(8)
                .map(|&s| UpNextRow {
                    title: ALBUMS[s.0].tracks[s.1].0.into(),
                    artist: artist_of(s).into(),
                    seconds: secs(ALBUMS[s.0].tracks[s.1].1),
                    cover: cover_of(s.0),
                })
                .collect(),
            total: rest.len(),
        }
    }

    fn playlists(&self) -> Vec<PlaylistEntry> {
        self.playlists
            .iter()
            .map(|p| PlaylistEntry {
                id: p.id,
                name: p.name.clone(),
                songs: match p.id {
                    // the mockup's counts
                    2 => 24,
                    3 => 18,
                    4 => 9,
                    _ => p.songs.len(),
                },
                view: self.view_of(p.id),
                playing: !self.queue_name.is_empty() && p.name == self.queue_name,
            })
            .collect()
    }

    fn settings(&self) -> SettingsState {
        self.settings.clone()
    }

    fn cover(&self, id: CoverId, px: u32) -> Option<Rc<CoverImage>> {
        let album = (id.0 as usize)
            .checked_sub(1)
            .filter(|&a| a < ALBUMS.len())?;
        let px = px.clamp(8, 256);
        let key = (id, px);
        if let Some(c) = self.covers.borrow().get(&key) {
            return Some(c.clone());
        }
        let img = Rc::new(render_cover(&ALBUMS[album], px));
        self.covers.borrow_mut().insert(key, img.clone());
        Some(img)
    }

    fn spectrum(&self, bands: usize, _dt: f32, show: &mut dyn FnMut(&[f32], &[f32])) -> bool {
        self.watched.set(true);
        let playing = self.player.state == PlayState::Playing && self.playing.is_some();
        // Live, the picture wanders through the bars.
        let shift = match self.started {
            Some((t, _)) if !self.frozen => t.elapsed().as_secs_f32() * 9.0,
            _ => 0.0,
        };
        let row = |of: &[f32; 20]| -> Vec<f32> {
            // (The design has a row of its own for the number of bars at
            // its own width; the others are drawn from the longest one.)
            let at = |i: usize| {
                let x = i as f32 * 19.0 / (bands.max(2) - 1) as f32 + shift;
                let (k, part) = (x as usize, x.fract());
                of[k % 20] + (of[(k + 1) % 20] - of[k % 20]) * part
            };
            let up = if playing { 1.0 } else { 0.0 };
            (0..bands).map(|i| at(i) * up).collect()
        };
        match SPECTRA.iter().find(|s| s.0.len() == bands && shift == 0.0) {
            Some((levels, caps)) if playing => show(levels, caps),
            _ => show(&row(&LEVELS), &row(&CAPS)),
        }
        playing
    }

    fn spectrum_off(&self) -> bool {
        self.watched.set(false);
        true
    }

    /// Of an invented program in an invented place.
    fn uninstall_plan(&self) -> uninstall::Plan {
        let (data, program) = if cfg!(windows) {
            (
                r"C:\Users\someone\AppData\Roaming\WinPlayer",
                r"C:\Users\someone\Downloads\WinPlayer.exe",
            )
        } else {
            ("/home/someone/.config/winplayer", "/home/someone/WinPlayer")
        };
        uninstall::Plan {
            data: data.into(),
            program: uninstall::Program::Trash(program.into()),
            ..uninstall::Plan::default()
        }
    }

    fn uninstall(&mut self, _program: bool) -> uninstall::Report {
        uninstall::Report::busy()
    }

    fn command(&mut self, cmd: Command) {
        self.log.push(cmd.clone());
        match cmd {
            Command::PlayPause => {
                if self.playing.is_none() {
                    if let Some(&s) = self.queue.first() {
                        self.play_song(s);
                    }
                    return;
                }
                let pos = self.position();
                self.player.position = pos;
                self.player.state = if self.player.state == PlayState::Playing {
                    self.started = None;
                    PlayState::Paused
                } else {
                    self.started = (!self.frozen).then(|| (Instant::now(), pos));
                    PlayState::Playing
                };
            }
            Command::PlaySong(key) => {
                let song = self.song_position(key).map(|i| self.song_list()[i]);
                if let Some(s) = song {
                    if self.queue.is_empty() {
                        self.queue = SONGS_AZ.to_vec();
                    }
                    self.play_song(s);
                }
            }
            Command::Prev => self.step(-1),
            Command::Next => self.step(1),
            Command::Seek(s) | Command::SeekBy(s) => {
                let base = if matches!(cmd, Command::SeekBy(_)) {
                    self.position()
                } else {
                    0.0
                };
                let p = (base + s).clamp(0.0, self.player.duration);
                self.player.position = p;
                if self.started.is_some() {
                    self.started = Some((Instant::now(), p));
                }
            }
            Command::SetVolume(v) => self.player.volume = v.clamp(0.0, 1.0),
            Command::VolumeBy(d) => {
                self.player.volume = (self.player.volume + d).clamp(0.0, 1.0);
            }
            Command::SetMuted(m) => self.player.muted = m,
            Command::SetShuffle(s) => self.player.shuffle = s,
            Command::SetRepeat(r) => self.player.repeat = r,
            Command::SetTab(t) => {
                self.view.tab = t;
                self.view.lyrics = false;
                self.view.album = None;
                self.view.artist = None;
                self.view.search.clear();
                self.fix_side();
            }
            Command::SetLyrics(on) => self.view.lyrics = on,
            Command::PlayingAlbum => {
                if let Some(s) = self.playing {
                    self.view.tab = Tab::Albums;
                    self.view.lyrics = false;
                    self.view.artist = None;
                    self.view.album = Some(ALBUMS[s.0].title.into());
                    self.view.search.clear();
                    self.invalidate_list();
                }
            }
            Command::OpenArtist(name) => {
                self.view.tab = Tab::Artists;
                self.view.lyrics = false;
                self.view.album = None;
                self.view.artist = Some(name);
                self.view.search.clear();
                self.invalidate_list();
            }
            Command::OpenAlbum(r) if self.view.tab == Tab::Artists => {
                if let Some(&(a, _)) = self.songs_of(&r).first() {
                    self.apply(Command::OpenArtist(ALBUMS[a].artist.into()));
                }
            }
            Command::OpenAlbum(r) => {
                if let Some(&(a, _)) = self.songs_of(&r).first() {
                    self.view.album = Some(ALBUMS[a].title.into());
                    self.view.search.clear();
                    self.invalidate_list();
                }
            }
            Command::CloseAlbum => {
                self.view.album = None;
                self.view.artist = None;
                self.invalidate_list();
            }
            Command::Search(s) => {
                self.view.search = s;
                self.invalidate_list();
            }
            Command::SetMini(on) => self.view.mini = on,
            Command::Play(r) => {
                let songs = self.songs_of(&r);
                if let Some(&first) = songs.first() {
                    if r.rows.len() == 1 && !matches!(self.view.tab, Tab::Albums) {
                        // play the list from here
                        let (_, map) = self.build();
                        self.queue = map.into_iter().flatten().collect();
                    } else {
                        self.queue = songs.clone();
                    }
                    self.queue_name = match self.view.tab {
                        Tab::Playlist => self.shown_playlist().map(|p| p.name.clone()),
                        _ => None,
                    }
                    .unwrap_or_else(|| tr("Library", "音乐库").into());
                    self.play_song(first);
                }
            }
            Command::PlayNext(r) => {
                let songs = self.songs_of(&r);
                let at = self
                    .playing
                    .and_then(|c| self.queue.iter().position(|s| *s == c))
                    .map_or(0, |i| i + 1);
                for (k, s) in songs.into_iter().enumerate() {
                    self.queue.insert(at + k, s);
                }
            }
            Command::AddToPlaylist(r, target) => {
                let songs = self.songs_of(&r);
                let id = match target {
                    Target::Playlist(id) => id,
                    Target::New(name) => {
                        let id = self.next_playlist_id;
                        self.next_playlist_id += 1;
                        self.playlists.push(Playlist {
                            id,
                            name,
                            songs: Vec::new(),
                        });
                        id
                    }
                };
                if let Some(p) = self.playlist_mut(id) {
                    p.songs.extend(songs);
                }
                self.invalidate_list();
            }
            Command::Remove(r) => {
                if r.list != self.list_gen {
                    return;
                }
                let (_, map) = self.build();
                let gone: Vec<Song> = r
                    .rows
                    .iter()
                    .filter_map(|&i| map.get(i).copied().flatten())
                    .collect();
                match self.view.tab {
                    Tab::Playlist => {
                        let id = self.view.playlist;
                        if let Some(p) = self.playlist_mut(id) {
                            p.songs.retain(|s| !gone.contains(s));
                        }
                    }
                    Tab::History => {
                        for d in &mut self.history {
                            d.1.retain(|(s, ..)| !gone.contains(s));
                        }
                        self.history.retain(|d| !d.1.is_empty());
                    }
                    _ => {}
                }
                self.invalidate_list();
            }
            Command::Move(r, to) => {
                if r.list != self.list_gen || self.view.tab != Tab::Playlist {
                    return;
                }
                let (_, map) = self.build();
                let moving: Vec<Song> = r
                    .rows
                    .iter()
                    .filter_map(|&i| map.get(i).copied().flatten())
                    .collect();
                // the first song at or after `to` that is not moving
                let anchor = map
                    .iter()
                    .skip(to)
                    .flatten()
                    .find(|s| !moving.contains(s))
                    .copied();
                let id = self.view.playlist;
                if let Some(p) = self.playlist_mut(id) {
                    p.songs.retain(|s| !moving.contains(s));
                    let at = anchor
                        .and_then(|a| p.songs.iter().position(|s| *s == a))
                        .unwrap_or(p.songs.len());
                    for (k, s) in moving.into_iter().enumerate() {
                        p.songs.insert(at + k, s);
                    }
                }
                self.invalidate_list();
            }
            Command::ClearHistory => {
                self.history.clear();
                self.invalidate_list();
            }
            Command::ShowPlaylist(id) => {
                self.view.playlist = id;
                self.view.search.clear();
                self.invalidate_list();
            }
            Command::NewPlaylist(name) => {
                let id = self.next_playlist_id;
                self.next_playlist_id += 1;
                self.playlists.push(Playlist {
                    id,
                    name,
                    songs: Vec::new(),
                });
                self.view.playlist = id;
                self.invalidate_list();
            }
            Command::RenamePlaylist(id, name) => {
                if let Some(p) = self.playlist_mut(id) {
                    p.name = name;
                }
            }
            Command::DeletePlaylist(id) => {
                if self.playlists.len() > 1 {
                    self.playlists.retain(|p| p.id != id);
                    if self.view.playlist == id {
                        self.view.playlist = self.playlists[0].id;
                    }
                    self.invalidate_list();
                }
            }
            Command::KeepPlaylistOrder(_) => {}
            Command::Locate => self.view.located += 1,
            Command::UpNextPlay(n) => {
                if let Some(i) = self
                    .playing
                    .and_then(|c| self.queue.iter().position(|s| *s == c))
                {
                    if let Some(&s) = self.queue.get(i + 1 + n) {
                        self.play_song(s);
                    }
                }
            }
            Command::UpNextRemove(n) => {
                if let Some(i) = self
                    .playing
                    .and_then(|c| self.queue.iter().position(|s| *s == c))
                {
                    if i + 1 + n < self.queue.len() {
                        self.queue.remove(i + 1 + n);
                    }
                }
            }
            Command::UpNextMove(from, to) => {
                if let Some(i) = self
                    .playing
                    .and_then(|c| self.queue.iter().position(|s| *s == c))
                {
                    let (f, t) = (i + 1 + from, i + 1 + to);
                    if f < self.queue.len() && t < self.queue.len() {
                        let s = self.queue.remove(f);
                        self.queue.insert(t, s);
                    }
                }
            }
            Command::RemoveMusicFolder(i) => {
                if i < self.settings.folders.len() {
                    self.settings.folders.remove(i);
                }
            }
            Command::Rescan => {}
            Command::SetLanguage(l) => self.settings.language = l,
            Command::SetCloseToTray(on) => {
                self.settings.close_to_tray = on;
                self.settings.ask_close = false;
            }
            Command::CloseAnswer { keep, remember } => {
                if remember {
                    self.apply(Command::SetCloseToTray(keep));
                }
            }
            Command::SetOnTop(on) => {
                if self.view.mini {
                    self.settings.mini_on_top = on;
                    self.settings.on_top &= on;
                } else {
                    self.settings.on_top = on;
                }
            }
            Command::SetOverBorderless(on) => self.settings.over_borderless = on,
            Command::SetEdgeHide(on) => self.settings.edge_hide = on,
            Command::SetMenuBarButtons(on) => {
                if let Some(m) = &mut self.settings.menu_bar {
                    m.0 = on;
                }
            }
            Command::SetMenuBarTitle(on) => {
                if let Some(m) = &mut self.settings.menu_bar {
                    m.1 = on;
                }
            }
            Command::SetTrayOnly(on) => self.settings.tray_only = on,
            Command::SetGlobalKeys(on) => {
                self.settings.global_keys = match on {
                    true => GlobalKeys::Alt,
                    false => GlobalKeys::Off,
                }
            }
            Command::SetSideList(on) => {
                self.settings.side_list = on;
                self.fix_side();
            }
            Command::SideRoom(on) => {
                self.side_room = on;
                self.fix_side();
            }
            Command::SetArtistsTab(on) => self.settings.artists_tab = on,
            Command::SetBars(on) => self.settings.bars = on,
            Command::SetPlaylistView(id, v) => {
                self.views.retain(|x| x.0 != id);
                self.views.push((id, v));
                self.invalidate_list();
            }
            Command::SetSameLoudness(on) => self.settings.same_loudness = on,
            Command::SetAlbumSort(s) => self.settings.album_sort = s,
            Command::SleepIn(min) => {
                let end = Instant::now() + Duration::from_secs(u64::from(min) * 60);
                self.settings.sleep = Some(Sleep::At(min, end));
            }
            Command::SleepAt(time) => self.settings.sleep = Some(Sleep::Clock(time)),
            Command::SleepAtSongEnd => self.settings.sleep = Some(Sleep::SongEnd),
            Command::SleepOff => self.settings.sleep = None,
            Command::SetResume(on) => self.settings.resume = on,
            Command::SetNotify(on) => self.settings.notify = on,
            Command::SetUpdateCheck(on) => {
                if self.settings.update_check.is_some() {
                    self.settings.update_check = Some(on);
                }
                if !on {
                    self.settings.update = None;
                }
            }
            Command::DismissUpdate => self.settings.update = None,
            Command::CheckForUpdates => {
                if let Some(u) = &mut self.settings.update {
                    u.step = UpdateStep::Checking;
                }
            }
            Command::InstallUpdate => {
                if let Some(u) = &mut self.settings.update {
                    u.step = UpdateStep::Downloading(0);
                }
            }
            Command::CancelUpdate => {
                if let Some(u) = &mut self.settings.update {
                    u.step = UpdateStep::Offer;
                }
            }
            Command::ThemeChanged(m) => self.settings.theme = m,
            // Dialogs, Explorer, files, theme saving and closing are the app's.
            Command::ImportPlaylist
            | Command::ExportPlaylist(_)
            | Command::AddMusicFolder
            | Command::OpenSongFolder
            | Command::ShowInFolder(_)
            | Command::OpenPaths(_)
            | Command::OpenUpdate
            | Command::Minimized
            | Command::HideToTray
            | Command::Close
            | Command::Exit => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Cover art: data.js coverSVG (diagonal gradient + white motif), rasterised
// ---------------------------------------------------------------------------

fn rgb(v: u32) -> [f32; 3] {
    [
        (v >> 16 & 0xff) as f32 / 255.0,
        (v >> 8 & 0xff) as f32 / 255.0,
        (v & 0xff) as f32 / 255.0,
    ]
}

/// Motif coverage at (x, y) in the 100 × 100 design box, and its alpha.
fn motif_alpha(m: Motif, x: f32, y: f32) -> f32 {
    let circle = |cx: f32, cy: f32, r: f32| (x - cx).powi(2) + (y - cy).powi(2) <= r * r;
    let rect = |l: f32, t: f32, w: f32, h: f32| x >= l && x < l + w && y >= t && y < t + h;
    let w = 0.38;
    match m {
        Motif::Moon => {
            if circle(50.0, 52.0, 24.0) {
                w
            } else {
                0.0
            }
        }
        Motif::Square => {
            if rect(28.0, 30.0, 44.0, 44.0) {
                w
            } else {
                0.0
            }
        }
        Motif::Tri => {
            // M50 24 L78 74 L22 74 Z
            let inside = (24.0..=74.0).contains(&y) && {
                let half = (y - 24.0) / 50.0 * 28.0;
                (x - 50.0).abs() <= half
            };
            if inside {
                w
            } else {
                0.0
            }
        }
        Motif::Dot => {
            if circle(50.0, 56.0, 12.0) {
                w
            } else {
                0.0
            }
        }
        Motif::Sun => {
            if circle(50.0, 50.0, 13.0) {
                0.6
            } else {
                0.0
            }
        }
        Motif::Stripes => {
            if rect(20.0, 30.0, 60.0, 7.0)
                || rect(20.0, 46.0, 60.0, 7.0)
                || rect(20.0, 62.0, 60.0, 7.0)
            {
                w
            } else {
                0.0
            }
        }
        Motif::Wave => {
            // M10 58 Q30 38 50 58 T90 58 V100 H10 Z: two quadratic humps
            if !(10.0..=90.0).contains(&x) {
                return 0.0;
            }
            let (x0, c, sign) = if x <= 50.0 {
                (10.0, 30.0, 1.0)
            } else {
                (50.0, 70.0, -1.0)
            };
            let _ = c;
            let t = (x - x0) / 40.0;
            // y(t) = (1-t)²·58 + 2(1-t)t·cy + t²·58 with cy = 38 or 78
            let cy = 58.0 - 20.0 * sign;
            let yc = (1.0 - t).powi(2) * 58.0 + 2.0 * (1.0 - t) * t * cy + t * t * 58.0;
            if y >= yc {
                w
            } else {
                0.0
            }
        }
        Motif::LetterU => {
            // A bold "U" (44px Open Sans Bold, centred, baseline 66).
            let in_bars = (rect(36.0, 35.0, 8.0, 18.0)) || rect(56.0, 35.0, 8.0, 18.0);
            let ring = {
                let d = ((x - 50.0).powi(2) + (y - 53.0).powi(2)).sqrt();
                y >= 53.0 && (6.0..=14.0).contains(&d)
            };
            if in_bars || ring {
                w
            } else {
                0.0
            }
        }
    }
}

fn render_cover(a: &Album, px: u32) -> CoverImage {
    let (c0, c1) = (rgb(a.colors[0]), rgb(a.colors[1]));
    const SS: u32 = 4;
    let mut bgra = Vec::with_capacity((px * px * 4) as usize);
    let scale = 100.0 / px as f32;
    // gradient vector (0,0) → (0.35, 1) in box units
    let (gx, gy) = (0.35f32, 1.0f32);
    let gl = gx * gx + gy * gy;
    for py in 0..px {
        for pxx in 0..px {
            let mut acc = [0.0f32; 3];
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = (pxx as f32 + (sx as f32 + 0.5) / SS as f32) * scale;
                    let y = (py as f32 + (sy as f32 + 0.5) / SS as f32) * scale;
                    let t = ((x / 100.0 * gx + y / 100.0 * gy) / gl).clamp(0.0, 1.0);
                    let mut c = [
                        c0[0] + (c1[0] - c0[0]) * t,
                        c0[1] + (c1[1] - c0[1]) * t,
                        c0[2] + (c1[2] - c0[2]) * t,
                    ];
                    let al = motif_alpha(a.motif, x, y);
                    if al > 0.0 {
                        for v in &mut c {
                            *v = *v * (1.0 - al) + al;
                        }
                    }
                    for k in 0..3 {
                        acc[k] += c[k];
                    }
                }
            }
            let n = (SS * SS) as f32;
            let q = |v: f32| (v / n * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            bgra.extend_from_slice(&[q(acc[2]), q(acc[1]), q(acc[0]), 255]);
        }
    }
    CoverImage { w: px, h: px, bgra }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mockup_state() {
        let m = FakeModel::new();
        let l = m.list();
        assert_eq!(l.kind, ListKind::Playlist);
        // 4 album headers + 13 songs
        assert_eq!(l.rows.len(), 17);
        assert_eq!(l.playing, Some(2));
        assert_eq!(
            l.summary,
            Summary::Songs {
                songs: 13,
                seconds: 54 * 60 + 8
            }
        );
        let up = m.up_next();
        assert_eq!(up.total, 11);
        assert_eq!(up.rows[0].title, "慢慢走回家");
        let ly = m.lyrics().unwrap();
        let i = ly.line_at(83.0).unwrap();
        assert_eq!(i, 2);
        assert!((ly.progress(i, 83.0) - 0.45).abs() < 0.01);
        assert_eq!(m.player().position, 83.0);
    }

    #[test]
    fn the_update_banner_shows_until_dismissed() {
        use crate::ui::metrics::{bands, banner_height, BANNER_H};
        let shown = |m: &FakeModel| banner_height(m.settings().update.is_some());
        // The default build: no update check, no banner, the design layout.
        let m = FakeModel::new();
        assert_eq!(m.settings().update_check, None);
        assert_eq!(shown(&m), 0.0);
        assert_eq!(bands(640.0, shown(&m)).list, 247.0);

        let mut m = FakeModel::new().with_update("2.1.0");
        let u = m.settings().update.unwrap();
        assert_eq!((u.version.as_str(), u.has_link), ("2.1.0", true));
        assert!(!u.notes.is_empty());
        assert_eq!(shown(&m), BANNER_H);
        assert_eq!(bands(640.0, shown(&m)).list, 247.0 + BANNER_H);
        // The status text is the list's as always (the banner does not
        // take its place).
        assert!(matches!(m.list().summary, Summary::Songs { songs: 13, .. }));
        // Opening the page is the app's business and hides nothing.
        m.apply(Command::OpenUpdate);
        assert_eq!(shown(&m), BANNER_H);
        // ×: the banner goes and the layout is the design's again; the
        // Options toggle stays.
        m.apply(Command::DismissUpdate);
        assert_eq!(m.settings().update, None);
        assert_eq!(m.settings().update_check, Some(true));
        assert_eq!(shown(&m), 0.0);
        assert_eq!(bands(640.0, shown(&m)), bands(640.0, 0.0));

        // Turning the check off hides it too.
        let mut m = FakeModel::new().with_update("2.1.0");
        m.apply(Command::SetUpdateCheck(false));
        assert_eq!(shown(&m), 0.0);
        assert_eq!(m.settings().update_check, Some(false));
    }

    #[test]
    fn commands_change_the_state() {
        let mut m = FakeModel::new();
        m.apply(Command::SetTab(Tab::Songs));
        let l = m.list();
        assert_eq!(l.rows.len(), 34);
        assert_eq!(l.playing, Some(31));
        // Title, artist or album: the four songs of "Paper Lanterns".
        m.apply(Command::Search("lantern".into()));
        assert_eq!(m.list().rows.len(), 4);
        m.apply(Command::Search("signal".into()));
        assert_eq!(m.list().rows.len(), 1);
        m.apply(Command::SetTab(Tab::Playlist));
        let l = m.list();
        // move "Letters Home" (row 8) before "Lantern Song" (row 5)
        m.apply(Command::Move(
            Rows {
                list: l.id,
                rows: vec![8],
            },
            5,
        ));
        let l = m.list();
        assert!(matches!(&l.rows[5], Row::Track { title, .. } if title == "Letters Home"));
        m.apply(Command::Remove(Rows {
            list: l.id,
            rows: vec![5],
        }));
        assert_eq!(m.list().rows.len(), 16);
        m.apply(Command::SetRepeat(Repeat::One));
        assert_eq!(m.player().repeat, Repeat::One);
    }

    #[test]
    fn covers_are_rendered() {
        let m = FakeModel::new();
        let c = m.cover(CoverId(1), 22).unwrap();
        assert_eq!((c.w, c.h, c.bgra.len()), (22, 22, 22 * 22 * 4));
        assert!(m.cover(CoverId::NONE, 22).is_none());
        // same request, same image
        assert!(Rc::ptr_eq(&c, &m.cover(CoverId(1), 22).unwrap()));
    }
}
