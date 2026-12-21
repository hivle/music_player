//! The demo scene shared by `ui-demo` (in a window) and `ui-shot` (into
//! PNG files): the approved design's Playlist screen with static content
//! from `docs/design/mockup/data.js` (invented albums and songs), the mini
//! window, and a sheet of every skin part.

use std::any::Any;

use wp_ui::geom::{Rect, Xform};
use wp_ui::gfx::{self, TextStyle};
use wp_ui::icons::{self, Icon, Transport};
use wp_ui::layout::SbPart;
use wp_ui::paint::{Fill, Painter, Stroke};
use wp_ui::seg7;
use wp_ui::skin::{self, CapKind, RowState, State};
use wp_ui::theme::{self, Font, Rgba, C, G};
use wp_ui::widget::Widget;
use wp_ui::widgets::*;

// ---- content (same as data.js) ----

#[derive(Clone, Copy)]
enum Motif {
    Moon,
    Square,
    Tri,
}

pub struct Album {
    pub title: &'static str,
    pub artist: &'static str,
    pub year: u16,
    colors: [u32; 2],
    motif: Motif,
    pub tracks: &'static [(&'static str, &'static str)],
}

pub const ALBUMS: [Album; 4] = [
    Album {
        title: "星河漫步",
        artist: "林晓雨",
        year: 2019,
        colors: [0x2b2f77, 0xf2c6dd],
        motif: Motif::Moon,
        tracks: &[
            ("银色的风", "4:12"),
            ("纸飞机与灯塔", "3:47"),
            ("慢慢走回家", "5:03"),
        ],
    },
    Album {
        title: "Paper Lanterns",
        artist: "The Quiet Harbor",
        year: 2021,
        colors: [0xc98a7a, 0xe9c39a],
        motif: Motif::Square,
        tracks: &[
            ("Lantern Song", "3:58"),
            ("Harbor Lights", "4:26"),
            ("Slow Tide", "3:31"),
            ("Letters Home", "4:44"),
        ],
    },
    Album {
        title: "夏の終わりに",
        artist: "青木ユウ",
        year: 2018,
        colors: [0xff9a6b, 0xff5f6d],
        motif: Motif::Tri,
        tracks: &[
            ("夕立のあとで", "4:05"),
            ("線香花火", "3:39"),
            ("帰り道", "4:51"),
        ],
    },
    Album {
        title: "Northern Lines",
        artist: "Mira Vale",
        year: 2016,
        colors: [0x14606b, 0x7fc8a9],
        motif: Motif::Moon,
        tracks: &[
            ("Cold Platform", "3:24"),
            ("Ticket Home", "4:31"),
            ("Signal Lamp", "3:57"),
        ],
    },
];
pub const PLAYLIST: &str = "Chill 放松";
pub const NOW_ALBUM: usize = 0;
pub const NOW_TRACK: usize = 1;
pub const DURATION: u32 = 227; // 3:47
pub const POSITION: u32 = 83; // 1:23

/// Window client coordinates of a mockup box (the mockup measures inside
/// the 1px window border).
pub fn c(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::xywh(x + 1.0, y + 1.0, w, h)
}

// ---- cover art (data.js coverSVG: diagonal gradient + motif) ----

const TRI: &str = "M50 24 L78 74 L22 74 Z";

pub fn cover(p: &mut Painter, a: &Album, r: Rect) {
    p.fill_rect(
        r,
        Fill::Diag(
            [Rgba::hex(a.colors[0]), Rgba::hex(a.colors[1])],
            (0.35, 1.0),
        ),
    );
    let w = Rgba::WHITE.with_alpha(0.38);
    p.push_clip(r);
    p.save_transform(Xform::scale(r.w() / 100.0, r.h() / 100.0) * Xform::translation(r.l, r.t));
    match a.motif {
        Motif::Moon => p.fill_ellipse(Rect::new(26.0, 28.0, 74.0, 76.0), w),
        Motif::Square => p.fill_rect(Rect::xywh(28.0, 30.0, 44.0, 44.0), w),
        Motif::Tri => p.fill_path(TRI, w),
    }
    p.restore();
    p.pop_clip();
}

// ---- the playlist list model ----

enum Row {
    Header(usize, bool),
    Track(usize, usize),
}

pub struct PlaylistModel {
    rows: Vec<Row>,
}

impl PlaylistModel {
    pub fn new() -> PlaylistModel {
        let mut rows = Vec::new();
        for (ai, a) in ALBUMS.iter().enumerate() {
            rows.push(Row::Header(ai, ai > 0));
            for ti in 0..a.tracks.len() {
                rows.push(Row::Track(ai, ti));
            }
        }
        PlaylistModel { rows }
    }

    pub fn index_of(&self, ai: usize, ti: usize) -> Option<usize> {
        self.rows
            .iter()
            .position(|r| matches!(r, Row::Track(a, t) if *a == ai && *t == ti))
    }
}

impl ListModel for PlaylistModel {
    fn len(&self) -> usize {
        self.rows.len()
    }

    fn height(&self, i: usize) -> f32 {
        match self.rows[i] {
            Row::Header(_, line) => {
                if line {
                    33.0
                } else {
                    32.0
                }
            }
            Row::Track(..) => 22.0,
        }
    }

    fn selectable(&self, i: usize) -> bool {
        matches!(self.rows[i], Row::Track(..))
    }

    fn paint_row(&self, p: &mut Painter, i: usize, r: Rect, s: RowState) {
        let t = p.theme;
        let drop = t.c(C::TextDrop);
        match self.rows[i] {
            Row::Header(ai, line) => {
                let a = &ALBUMS[ai];
                skin::group_header(p, r, line);
                let top = if line { r.t + 1.0 } else { r.t };
                let inner = Rect::new(r.l, top, r.r, r.b - 1.0);
                let cov = Rect::xywh(r.l + 8.0, (inner.cy() - 11.0).round(), 22.0, 22.0);
                skin::cover_frame(p, cov, false);
                cover(p, a, cov);
                let bold = TextStyle::role(Font::GroupTitle);
                let tw = gfx::measure(a.title, &bold).0.min(170.0);
                let ty = (inner.cy() - 8.0).round();
                p.text_drop(
                    a.title,
                    Rect::new(r.l + 38.0, ty, r.l + 38.0 + tw + 1.0, ty + 16.0),
                    &bold,
                    t.c(C::GroupTitle),
                    drop,
                );
                let meta = format!("{} · {}", a.artist, a.year);
                let mx = r.l + 38.0 + tw + 6.0;
                p.text_drop(
                    &meta,
                    Rect::new(mx, ty + 0.5, r.r - 8.0, ty + 16.5),
                    &TextStyle::role(Font::GroupMeta),
                    t.c(C::GroupMeta),
                    drop,
                );
            }
            Row::Track(ai, ti) => {
                let a = &ALBUMS[ai];
                let playing = ai == NOW_ALBUM && ti == NOW_TRACK;
                let s = RowState {
                    alt: ti % 2 == 1,
                    playing,
                    ..s
                };
                let col = skin::row(p, r, s);
                let (title, time) = a.tracks[ti];
                let ty = r.t + 1.0;
                let num_box = Rect::new(r.l + 8.0, ty, r.l + 30.0, ty + 20.0);
                if playing {
                    let mark = if s.selected {
                        t.c(C::RowSelText)
                    } else {
                        t.c(C::PlayingText)
                    };
                    icons::draw(p, Icon::PlayingMark, num_box.centered(12.0, 12.0), mark);
                } else if s.hover && !s.selected {
                    icons::draw(
                        p,
                        Icon::RowPlay,
                        num_box.centered(10.0, 10.0),
                        t.c(C::AccentText),
                    );
                } else {
                    let st = TextStyle::role(Font::RowNumber).center().no_ellipsis();
                    p.text_drop(&(ti + 1).to_string(), num_box, &st, col.text2, col.drop);
                }
                let fs = if playing {
                    TextStyle::role(Font::Row).weight(Font::Row.spec().alt_weight)
                } else {
                    TextStyle::role(Font::Row)
                };
                p.text_drop(
                    title,
                    Rect::new(r.l + 38.0, ty, r.r - 44.0, ty + 20.0),
                    &fs,
                    col.text,
                    col.drop,
                );
                let ts = TextStyle::role(Font::RowTime).right().no_ellipsis();
                p.text_drop(
                    time,
                    Rect::new(r.r - 44.0, ty, r.r - 8.0, ty + 20.0),
                    &ts,
                    col.time,
                    col.drop,
                );
            }
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

pub const LYRIC: &str = "灯塔在远方眨眼睛";
pub const LYRIC_TR: &str = "The lighthouse blinks far away";

pub fn caption_items(mini: bool) -> Vec<CapItem> {
    let item = |kind, w, tip: &str| CapItem {
        kind,
        w,
        tooltip: tip.to_string(),
    };
    if mini {
        vec![
            item(CapKind::Full, 26.0, "Back to full window"),
            item(CapKind::Close, 32.0, "Close"),
        ]
    } else {
        vec![
            item(CapKind::Skin, 26.0, &theme::skin_tooltip()),
            item(CapKind::Settings, 34.0, "Settings"),
            item(CapKind::Mini, 26.0, "Mini mode"),
            item(CapKind::Minimize, 26.0, "Minimise"),
            item(CapKind::Close, 38.0, "Close"),
        ]
    }
}

pub fn header_texts(p: &mut Painter) {
    let t = p.theme;
    let drop = t.c(C::TextDrop);
    let a = &ALBUMS[NOW_ALBUM];
    let title = TextStyle::role(Font::HeaderTitle);
    p.text_drop(
        a.tracks[NOW_TRACK].0,
        c(80.0, 33.0, 250.0, 18.0),
        &title,
        t.c(C::HeaderTitle),
        drop,
    );
    let meta = TextStyle::role(Font::HeaderMeta);
    let strong = a.artist;
    let w = gfx::measure(strong, &meta).0;
    p.text_drop(
        strong,
        c(80.0, 51.0, 250.0, 16.0),
        &meta,
        t.c(C::HeaderMetaStrong),
        drop,
    );
    let rest = format!(" · {} · {}", a.title, a.year);
    p.text_drop(
        &rest,
        c(80.0 + w, 51.0, 250.0 - w, 16.0),
        &meta,
        t.c(C::HeaderMeta),
        drop,
    );
}

// ---- the main window ----

/// The widgets of the main window, in the order they are added (and
/// painted).
pub struct MainWidgets {
    pub caption: CaptionBar,
    pub lcd: Lcd,
    pub lyric: LyricLine,
    pub seek: SeekBar,
    pub speaker: IconButton,
    pub volume: Slider,
    pub prev: RoundButton,
    pub play: RoundButton,
    pub next: RoundButton,
    pub shuffle: Button,
    pub repeat: Button,
    pub lyrics: Button,
    pub tabs: Tabs,
    pub picker: Combo,
    pub search: SearchBox,
    pub list: ListView,
    pub add: Button,
}

impl MainWidgets {
    /// The Playlist screen as the mockup shows it; `sung` = the fraction of
    /// the lyric line already sung.
    pub fn new(sung: f32, volume: f32) -> MainWidgets {
        let caption = CaptionBar::new(331.0, 1.0, caption_items(false));

        let mut lcd = Lcd::new(c(80.0, 72.0, 250.0, 26.0));
        lcd.elapsed = seg7::lcd_time(POSITION);
        lcd.next = ALBUMS[NOW_ALBUM].tracks[NOW_TRACK + 1].0.to_string();
        lcd.total = format!("/ {}", seg7::duration(DURATION));
        lcd.next_tooltip = "Up next · 11 songs".into();

        let mut lyric = LyricLine::new(c(8.0, 104.0, 322.0, 22.0));
        lyric.mode = LyricLineMode::Lyric {
            line: LYRIC.into(),
            translation: LYRIC_TR.into(),
            sung,
        };

        let mut seek = SeekBar::new(c(8.0, 137.0, 228.0, 20.0));
        seek.value = POSITION as f32 / DURATION as f32;
        seek.duration = DURATION;
        let mut speaker = IconButton::new(c(252.0, 139.0, 16.0, 16.0), Icon::Speaker, C::Speaker);
        speaker.base.tooltip = "Mute".into();
        let mut vol = Slider::new(c(274.0, 139.0, 56.0, 16.0), volume, 11.0);
        vol.base.tooltip = "Volume 70%".into();

        let mut prev = RoundButton::new(c(8.0, 163.0, 24.0, 24.0), Transport::Prev, false, 10.0);
        prev.base.tooltip = "Previous".into();
        let mut play = RoundButton::new(c(35.0, 159.0, 32.0, 32.0), Transport::Pause, true, 14.0);
        play.base.tooltip = "Pause".into();
        let mut next = RoundButton::new(c(70.0, 163.0, 24.0, 24.0), Transport::Next, false, 10.0);
        next.base.tooltip = "Next".into();

        let mut shuffle = Button::toggle(c(109.0, 163.0, 0.0, 24.0), Icon::Shuffle, "Shuffle");
        shuffle.base.tooltip = "Shuffle: off".into();
        let mut repeat = Button::new(c(0.0, 163.0, 0.0, 24.0), Some(Icon::Repeat), "Repeat");
        repeat.pad = (5.0, 6.0);
        repeat.icon_box = (18.0, 16.0);
        repeat.icon_advance = 16.0;
        repeat.checked = true;
        repeat.base.tooltip = "Repeat: all (click: one song)".into();
        let mut lyrics = Button::toggle(c(0.0, 163.0, 0.0, 24.0), Icon::Lyrics, "Lyrics");
        lyrics.base.tooltip = "Full lyrics".into();
        // Fit rule (tokens playBar.controlRow.fit): icon-only Shuffle / Repeat
        // when the labels do not fit in 322.
        let (sw, rw, lw) = (
            shuffle.preferred_width(),
            repeat.preferred_width(),
            lyrics.preferred_width(),
        );
        let narrow = 8.0 + 86.0 + 4.0 + 7.0 + 4.0 + sw + 4.0 + rw + 4.0 + lw > 330.0;
        let (sw, rw) = if narrow {
            for b in [&mut shuffle, &mut repeat] {
                b.base.tooltip = format!("{} ({})", b.label, b.base.tooltip);
                b.label.clear();
            }
            (28.0, 28.0)
        } else {
            (sw, rw)
        };
        shuffle.base.rect = c(109.0, 163.0, sw, 24.0);
        repeat.base.rect = c(109.0 + sw + 4.0, 163.0, rw, 24.0);
        lyrics.base.rect = c(330.0 - lw, 163.0, lw, 24.0);

        let tab_items = vec![
            (Icon::Playlist, "Playlist".to_string()),
            (Icon::Albums, "Albums".to_string()),
            (Icon::Songs, "Songs".to_string()),
            (Icon::History, "History".to_string()),
        ];
        let tabs = Tabs::new(c(0.0, 194.0, 338.0, 24.0), tab_items, 0);
        let mut picker = Combo::new(c(8.0, 221.0, 118.0, 22.0), PLAYLIST);
        picker.playing = true;
        let search = SearchBox::new(
            c(131.0, 221.0, 199.0, 22.0),
            &format!("Search in {PLAYLIST}"),
        );

        let model = PlaylistModel::new();
        let playing = model.index_of(NOW_ALBUM, NOW_TRACK);
        let selected = model.index_of(1, 1);
        let hover = model.index_of(1, 3);
        let mut list = ListView::new(c(0.0, 246.0, 338.0, 368.0), model);
        list.playing = playing;
        list.selected = selected;
        list.hover = hover; // the mockup shows Letters Home hovered
        list.set_scroll_extent(368.0 * 336.0 / 150.0); // thumb as drawn in the mockup

        let mut add = Button::new(
            c(5.0, 616.0, 0.0, 20.0),
            Some(Icon::FolderAdd),
            "Add music folder…",
        );
        add.style = ButtonStyle::Flat;
        add.font = TextStyle::role(Font::StatusButton).no_ellipsis();
        add.pad = (3.0, 5.0);
        add.gap = 5.0;
        add.text_role = Some(C::StatusStrong);
        add.base.tooltip = "Add music folder".into();
        let aw = add.preferred_width();
        add.base.rect = c(5.0, 616.0, aw, 20.0);

        MainWidgets {
            caption,
            lcd,
            lyric,
            seek,
            speaker,
            volume: vol,
            prev,
            play,
            next,
            shuffle,
            repeat,
            lyrics,
            tabs,
            picker,
            search,
            list,
            add,
        }
    }

    /// Every widget, in painting order.
    #[allow(dead_code)]
    pub fn all(&self) -> [&dyn Widget; 17] {
        [
            &self.caption,
            &self.lcd,
            &self.lyric,
            &self.seek,
            &self.speaker,
            &self.volume,
            &self.prev,
            &self.play,
            &self.next,
            &self.shuffle,
            &self.repeat,
            &self.lyrics,
            &self.tabs,
            &self.picker,
            &self.search,
            &self.list,
            &self.add,
        ]
    }
}

/// What the main window paints under its widgets (client height `h`).
pub fn paint_main(p: &mut Painter, h: f32) {
    let t = p.theme;
    skin::title_bar(p, c(0.0, 0.0, 338.0, 28.0));
    skin::brand(p, 9.0, 6.0, "WinPlayer");
    skin::header(p, c(0.0, 28.0, 338.0, 104.0));
    let cov = c(8.0, 34.0, 64.0, 64.0);
    skin::cover_frame(p, cov, true);
    cover(p, &ALBUMS[NOW_ALBUM], cov);
    skin::cover_inner(p, cov);
    header_texts(p);
    skin::play_bar(p, c(0.0, 132.0, 338.0, 62.0));
    skin::vsep(p, 244.0, 140.0, 156.0);
    skin::vsep(p, 102.0, 165.0, 187.0);
    skin::toolbar(p, c(0.0, 218.0, 338.0, 28.0));
    let strip = Rect::new(1.0, h - 1.0 - 24.0, 339.0, h - 1.0);
    skin::status_strip(p, strip);
    let st = TextStyle::role(Font::Status).right().no_ellipsis();
    p.text_drop(
        "13 songs · 54:08",
        Rect::new(strip.l + 100.0, strip.t + 1.0, strip.r - 18.0, strip.b),
        &st,
        t.c(C::StatusText),
        t.c(C::TextDrop),
    );
    skin::size_grip(p, strip.r, strip.b);
}

// ---- the mini window ----

/// The widgets of the mini window, in the order they are added.
pub struct MiniWidgets {
    pub caption: CaptionBar,
    pub prev: RoundButton,
    pub play: RoundButton,
    pub next: RoundButton,
    pub speaker: IconButton,
    pub volume: Slider,
}

impl MiniWidgets {
    pub fn new() -> MiniWidgets {
        let mut speaker = IconButton::new(c(292.0, 23.0, 16.0, 16.0), Icon::Speaker, C::Speaker);
        speaker.base.tooltip = "Mute".into();
        MiniWidgets {
            caption: CaptionBar::new(359.0 - 6.0, 1.0, caption_items(true)),
            prev: RoundButton::new(c(194.0, 18.0, 26.0, 26.0), Transport::Prev, false, 11.0),
            play: RoundButton::new(c(224.0, 14.0, 34.0, 34.0), Transport::Pause, true, 15.0),
            next: RoundButton::new(c(262.0, 18.0, 26.0, 26.0), Transport::Next, false, 11.0),
            speaker,
            volume: Slider::new(c(311.0, 23.0, 40.0, 16.0), 0.7, 11.0),
        }
    }

    /// Every widget, in painting order.
    #[allow(dead_code)]
    pub fn all(&self) -> [&dyn Widget; 6] {
        [
            &self.caption,
            &self.prev,
            &self.play,
            &self.next,
            &self.speaker,
            &self.volume,
        ]
    }
}

/// What the mini window (`w × h`) paints under its widgets.
pub fn paint_mini(p: &mut Painter, w: f32, h: f32) {
    let t = p.theme;
    p.fill_rect(Rect::new(1.0, 1.0, w - 1.0, h - 1.0), t.g(G::Mini));
    p.hline(1.0, w - 1.0, 1.0, t.c(C::Highlight));
    let cov = c(7.0, 7.0, 48.0, 48.0);
    skin::cover_frame(p, cov, true);
    cover(p, &ALBUMS[NOW_ALBUM], cov);
    skin::cover_inner(p, cov);
    let lcd = c(63.0, 7.0, 124.0, 48.0);
    skin::lcd_panel(p, lcd);
    let (l, r) = (lcd.l + 1.0 + 8.0, lcd.r - 1.0 - 7.0);
    let top = lcd.t + 1.0 + 5.0;
    p.text(
        ALBUMS[NOW_ALBUM].tracks[NOW_TRACK].0,
        Rect::new(l, top, r, top + 16.0),
        &TextStyle::role(Font::MiniTitle),
        t.c(C::LcdText),
    );
    let segw = seg7::width_for_height(&seg7::lcd_time(POSITION), 11.0);
    p.text(
        ALBUMS[NOW_ALBUM].artist,
        Rect::new(l, top + 16.0, r - segw - 6.0, top + 31.0),
        &TextStyle::role(Font::MiniArtist),
        t.c(C::LcdText2),
    );
    skin::seven_seg(
        p,
        r - segw,
        top + 18.0,
        11.0,
        &seg7::lcd_time(POSITION),
        t.c(C::LcdSegOn),
        t.c(C::LcdSegOff),
    );
    let prog = Rect::new(l, lcd.b - 1.0 - 6.0 - 3.0, r, lcd.b - 1.0 - 6.0);
    p.fill_rect(prog, t.c(C::LcdProgressTrack));
    p.fill_rect(
        Rect::new(
            prog.l,
            prog.t,
            prog.l + prog.w() * POSITION as f32 / DURATION as f32,
            prog.b,
        ),
        t.c(C::LcdProgress),
    );
}

// ---- the parts sheet: every skin part and painter primitive ----

/// Size of the parts sheet in DIPs.
pub const PARTS_SIZE: (f32, f32) = (800.0, 640.0);

const ICONS: [Icon; 36] = [
    Icon::Logo,
    Icon::Gear,
    Icon::DropDown,
    Icon::ToMini,
    Icon::ToFull,
    Icon::Skin,
    Icon::CapMin,
    Icon::CapClose,
    Icon::Search,
    Icon::Playlist,
    Icon::Albums,
    Icon::Songs,
    Icon::History,
    Icon::Shuffle,
    Icon::Repeat,
    Icon::RepeatOne,
    Icon::Lyrics,
    Icon::LyricsOn,
    Icon::LyricsDim,
    Icon::Speaker,
    Icon::SpeakerMuted,
    Icon::PlayingMark,
    Icon::NoteMark,
    Icon::RowPlay,
    Icon::FolderAdd,
    Icon::Folder,
    Icon::Plus,
    Icon::Info,
    Icon::Back,
    Icon::Radio,
    Icon::SubMenu,
    Icon::Remove,
    Icon::ScrollUp,
    Icon::ScrollDown,
    Icon::Grip,
    Icon::Disc,
];

const STATES: [State; 4] = [State::Normal, State::Hover, State::Pressed, State::Disabled];

const STAR: [(f32, f32); 10] = [
    (15.0, 0.0),
    (18.5, 10.3),
    (29.3, 10.4),
    (20.6, 16.8),
    (23.8, 27.1),
    (15.0, 20.9),
    (6.2, 27.1),
    (9.4, 16.8),
    (0.7, 10.4),
    (11.5, 10.3),
];

const WAVE: &str = "M2 12 C8 0 14 0 20 12 C26 24 32 24 38 12 A6 6 0 0 1 50 12 L56 4";
const DONUT: &str =
    "M15 1 A14 14 0 1 0 15 29 A14 14 0 1 0 15 1 Z M15 9 A6 6 0 1 1 15 21 A6 6 0 1 1 15 9 Z";

/// A 16 × 16 premultiplied BGRA test image (colour bars over a ramp).
fn test_bitmap() -> Vec<u8> {
    let mut px = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16u32 {
        for x in 0..16u32 {
            let a = if y < 8 { 255 } else { 96 + x * 10 };
            let (b, g, r) = match x / 4 {
                0 => (255, 64, 32),
                1 => (32, 200, 64),
                2 => (32, 64, 255),
                _ => (y * 16, y * 16, y * 16),
            };
            px.extend([b * a / 255, g * a / 255, r * a / 255, a].map(|v| v as u8));
        }
    }
    px
}

/// Every skin part in its states, every icon, the painter's primitives and
/// text in the design's styles, on one `PARTS_SIZE` sheet.
pub fn paint_parts(p: &mut Painter) {
    let t = p.theme;
    let (w, h) = PARTS_SIZE;
    p.fill_rect(Rect::new(0.0, 0.0, w, h), t.c(C::ListBg));

    // Column 1 (x 8..268): chrome.
    skin::title_bar(p, Rect::xywh(8.0, 8.0, 260.0, 28.0));
    skin::brand(p, 16.0, 13.0, "WinPlayer");
    let kinds = [
        (CapKind::Skin, 26.0),
        (CapKind::Settings, 34.0),
        (CapKind::Mini, 26.0),
        (CapKind::Full, 26.0),
        (CapKind::Minimize, 26.0),
        (CapKind::Close, 38.0),
    ];
    for (row, state) in STATES.iter().take(3).enumerate() {
        let y = 44.0 + row as f32 * 26.0;
        let total: f32 = kinds.iter().map(|k| k.1).sum::<f32>() + 2.0;
        let frame = Rect::xywh(8.0, y, total, 21.0);
        skin::caption_frame(p, frame);
        let mut x = frame.l + 1.0;
        for (i, (kind, kw)) in kinds.iter().enumerate() {
            let last = i + 1 == kinds.len();
            skin::caption_segment(
                p,
                Rect::xywh(x, y, *kw, 20.0),
                *kind,
                *state,
                row == 1 && i == 1,
                last,
                (i == 0, last),
            );
            x += kw;
        }
    }
    skin::header(p, Rect::xywh(8.0, 124.0, 260.0, 60.0));
    skin::cover_frame(p, Rect::xywh(16.0, 132.0, 44.0, 44.0), true);
    cover(p, &ALBUMS[0], Rect::xywh(16.0, 132.0, 44.0, 44.0));
    skin::cover_inner(p, Rect::xywh(16.0, 132.0, 44.0, 44.0));
    skin::cover_frame(p, Rect::xywh(70.0, 132.0, 44.0, 44.0), false);
    skin::cover_placeholder(p, Rect::xywh(70.0, 132.0, 44.0, 44.0));
    skin::cover_frame(p, Rect::xywh(124.0, 143.0, 22.0, 22.0), false);
    cover(p, &ALBUMS[1], Rect::xywh(124.0, 143.0, 22.0, 22.0));
    cover(p, &ALBUMS[2], Rect::xywh(156.0, 132.0, 44.0, 44.0));
    p.bitmap(
        9001,
        16,
        16,
        &test_bitmap(),
        Rect::xywh(210.0, 132.0, 24.0, 24.0),
        1.0,
    );
    p.bitmap(
        9001,
        16,
        16,
        &test_bitmap(),
        Rect::xywh(238.0, 132.0, 16.0, 16.0),
        1.0,
    );
    p.bitmap(
        9001,
        16,
        16,
        &test_bitmap(),
        Rect::xywh(238.0, 152.0, 24.0, 24.0),
        0.5,
    );

    let lcd = Rect::xywh(8.0, 192.0, 260.0, 48.0);
    skin::lcd_panel(p, lcd);
    skin::seven_seg(
        p,
        lcd.l + 9.0,
        lcd.t + 8.0,
        14.0,
        "12:34",
        t.c(C::LcdSegOn),
        t.c(C::LcdSegOff),
    );
    skin::seven_seg(
        p,
        lcd.l + 9.0,
        lcd.t + 28.0,
        11.0,
        "-0:56.789",
        t.c(C::LcdSegOn),
        t.c(C::LcdSegOff),
    );
    skin::lcd_next_frame(p, Rect::xywh(lcd.l + 90.0, lcd.t + 6.0, 76.0, 16.0), false);
    skin::lcd_next_frame(p, Rect::xywh(lcd.l + 172.0, lcd.t + 6.0, 76.0, 16.0), true);
    p.text(
        "纸飞机与灯塔 Lantern",
        Rect::xywh(lcd.l + 90.0, lcd.t + 26.0, 160.0, 16.0),
        &TextStyle::role(Font::MiniTitle),
        t.c(C::LcdText),
    );

    for (i, (hover, bar)) in [(false, false), (true, false), (true, true)]
        .iter()
        .enumerate()
    {
        let r = Rect::xywh(8.0, 248.0 + i as f32 * 26.0, 260.0, 22.0);
        skin::lyric_line_frame(p, r, *hover, *bar);
        skin::karaoke(
            p,
            LYRIC,
            Rect::new(r.l + 26.0, r.t + 3.0, r.r - 8.0, r.t + 19.0),
            &TextStyle::role(Font::LyricLine),
            t.c(C::HeaderTitle),
            t.c(C::AccentText),
            0.25 + i as f32 * 0.3,
            t.c(C::TextDrop),
        );
    }

    skin::play_bar(p, Rect::xywh(8.0, 328.0, 260.0, 96.0));
    for (i, state) in STATES.iter().enumerate() {
        let x = 16.0 + i as f32 * 62.0;
        skin::round_button(
            p,
            Rect::xywh(x, 334.0, 24.0, 24.0),
            *state,
            false,
            [
                Transport::Prev,
                Transport::Next,
                Transport::Play,
                Transport::Pause,
            ][i],
            10.0,
        );
        skin::round_button(
            p,
            Rect::xywh(x + 27.0, 330.0, 32.0, 32.0),
            *state,
            true,
            if i % 2 == 0 {
                Transport::Pause
            } else {
                Transport::Play
            },
            14.0,
        );
        let g = Rect::xywh(x, 372.0 + 3.0, 52.0, 6.0);
        skin::groove(p, g);
        skin::groove_fill(p, g, g.l + 10.0 + i as f32 * 10.0, i == 3);
        if i == 1 {
            skin::seek_hover_tick(p, g.l + 40.0, g);
        }
        skin::knob(p, g.l + 10.0 + i as f32 * 10.0, g.cy(), 11.0, *state);
        skin::knob(p, x + 8.0, 404.0, 15.0, *state);
        skin::vsep(p, x + 28.0, 394.0, 416.0);
        p.etched_v(x + 40.0, 394.0, 416.0);
    }
    p.etched_h(16.0, 260.0, 420.0);

    // Push buttons: state × (plain, checked, flat, default).
    for (i, state) in STATES.iter().enumerate() {
        for (j, (checked, flat, default)) in [
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ]
        .iter()
        .enumerate()
        {
            let r = Rect::xywh(8.0 + j as f32 * 66.0, 432.0 + i as f32 * 28.0, 60.0, 24.0);
            let (col, dy) = skin::push_button(p, r, *state, *checked, *flat, *default);
            icons::draw(
                p,
                Icon::Shuffle,
                Rect::xywh(r.l + 6.0, r.t + 4.0 + dy, 16.0, 16.0),
                col,
            );
            p.text(
                "Mix",
                Rect::new(r.l + 26.0, r.t + dy, r.r - 4.0, r.b + dy),
                &TextStyle::role(Font::Button),
                col,
            );
            if i == 1 && j == 0 {
                skin::focus_ring(p, r, 2.0, false);
            }
        }
    }
    let strip = Rect::xywh(8.0, 548.0, 260.0, 24.0);
    skin::status_strip(p, strip);
    skin::size_grip(p, strip.r, strip.b);
    p.text_drop(
        "13 songs · 54:08",
        Rect::new(strip.l + 8.0, strip.t + 1.0, strip.r - 18.0, strip.b),
        &TextStyle::role(Font::Status),
        t.c(C::StatusText),
        t.c(C::TextDrop),
    );
    skin::tooltip_body(p, Rect::xywh(8.0, 580.0, 120.0, 22.0), "Repeat: all 重复");
    skin::drop_shadow(
        p,
        Rect::xywh(150.0, 584.0, 50.0, 20.0),
        4.0,
        0.0,
        2.0,
        6.0,
        Rgba::rgb8(0, 0, 0, 0.5),
    );
    p.fill_round(Rect::xywh(150.0, 584.0, 50.0, 20.0), 4.0, t.c(C::ListBg));
    let ins = Rect::xywh(214.0, 580.0, 50.0, 28.0);
    p.fill_rect(ins, t.c(C::ListBg));
    skin::inset_shadow(p, ins, Rgba::rgb8(0, 0, 0, 0.45), 1.0, 4.0);
    skin::below_line(p, ins, 4.0, t.c(C::Highlight));

    // Column 2 (x 280..540): tabs, toolbar, list, menu.
    let x2 = 280.0;
    let strip = Rect::xywh(x2, 8.0, 260.0, 24.0);
    skin::tab_strip(p, strip);
    for (i, (icon, label)) in [
        (Icon::Playlist, "Playlist"),
        (Icon::Albums, "Albums"),
        (Icon::Songs, "Songs"),
        (Icon::History, "History"),
    ]
    .iter()
    .enumerate()
    {
        let r = Rect::xywh(x2 + i as f32 * 65.0, 8.0, 65.0, 24.0);
        let col = skin::tab(p, r, i == 0, i == 2);
        icons::draw(p, *icon, Rect::xywh(r.l + 5.0, r.t + 5.0, 14.0, 14.0), col);
        p.text(
            label,
            Rect::new(r.l + 21.0, r.t + 3.0, r.r - 2.0, r.b - 3.0),
            &TextStyle::role(Font::Tab),
            col,
        );
    }
    skin::toolbar(p, Rect::xywh(x2, 32.0, 260.0, 28.0));
    for (i, (focused, open, hover)) in [(false, false, false), (true, true, true)]
        .iter()
        .enumerate()
    {
        let r = Rect::xywh(x2 + 8.0 + i as f32 * 126.0, 35.0, 118.0, 22.0);
        skin::field(p, r, *focused, 2.0);
        skin::combo_arrow(
            p,
            Rect::new(r.r - 19.0, r.t + 1.0, r.r - 1.0, r.b - 1.0),
            *open,
            *hover,
        );
        icons::draw(
            p,
            Icon::Search,
            Rect::xywh(r.l + 6.0, r.t + 5.0, 12.0, 12.0),
            t.c(C::AccentText),
        );
        p.text(
            PLAYLIST,
            Rect::new(r.l + 24.0, r.t + 3.0, r.r - 22.0, r.b - 3.0),
            &TextStyle::role(Font::Row),
            t.c(C::HeaderTitle),
        );
    }
    skin::group_header(p, Rect::xywh(x2, 60.0, 244.0, 32.0), false);
    p.text_drop(
        ALBUMS[0].title,
        Rect::xywh(x2 + 38.0, 68.0, 120.0, 16.0),
        &TextStyle::role(Font::GroupTitle),
        t.c(C::GroupTitle),
        t.c(C::TextDrop),
    );
    let rows = [
        RowState::default(),
        RowState {
            alt: true,
            ..RowState::default()
        },
        RowState {
            hover: true,
            ..RowState::default()
        },
        RowState {
            selected: true,
            ..RowState::default()
        },
        RowState {
            selected: true,
            focused: true,
            ..RowState::default()
        },
        RowState {
            playing: true,
            alt: true,
            ..RowState::default()
        },
        RowState {
            focused: true,
            ..RowState::default()
        },
    ];
    for (i, s) in rows.iter().enumerate() {
        let r = Rect::xywh(x2, 92.0 + i as f32 * 22.0, 244.0, 22.0);
        let col = skin::row(p, r, *s);
        let a = &ALBUMS[i % 4];
        let (title, time) = a.tracks[i % a.tracks.len()];
        if s.playing {
            icons::draw(
                p,
                Icon::PlayingMark,
                Rect::xywh(r.l + 13.0, r.t + 5.0, 12.0, 12.0),
                t.c(C::PlayingText),
            );
        } else {
            p.text_drop(
                &(i + 1).to_string(),
                Rect::new(r.l + 8.0, r.t + 1.0, r.l + 30.0, r.t + 21.0),
                &TextStyle::role(Font::RowNumber).center().no_ellipsis(),
                col.text2,
                col.drop,
            );
        }
        p.text_drop(
            title,
            Rect::new(r.l + 38.0, r.t + 1.0, r.r - 44.0, r.t + 21.0),
            &TextStyle::role(Font::Row),
            col.text,
            col.drop,
        );
        p.text_drop(
            time,
            Rect::new(r.r - 44.0, r.t + 1.0, r.r - 8.0, r.t + 21.0),
            &TextStyle::role(Font::RowTime).right().no_ellipsis(),
            col.time,
            col.drop,
        );
    }
    skin::group_header(p, Rect::xywh(x2, 246.0, 244.0, 33.0), true);
    let sb = Rect::xywh(x2 + 244.0, 60.0, 16.0, 219.0);
    skin::scrollbar(
        p,
        sb,
        Some(Rect::xywh(sb.l, sb.t + 40.0, 16.0, 70.0)),
        Some(SbPart::Thumb),
        Some(SbPart::Down),
    );
    let sb2 = Rect::xywh(x2 + 224.0, 290.0, 16.0, 120.0);
    skin::scrollbar(
        p,
        sb2,
        Some(Rect::xywh(sb2.l, sb2.t + 20.0, 16.0, 40.0)),
        Some(SbPart::Up),
        Some(SbPart::Thumb),
    );
    let sb3 = Rect::xywh(x2 + 244.0, 290.0, 16.0, 120.0);
    skin::scrollbar(p, sb3, None, None, None);

    let menu = Rect::xywh(x2, 290.0, 200.0, 120.0);
    skin::drop_shadow(p, menu, 4.0, 0.0, 3.0, 10.0, Rgba::rgb8(0, 0, 0, 0.35));
    skin::menu_body(p, menu, true, true);
    skin::menu_hover(p, Rect::xywh(menu.l + 3.0, menu.t + 27.0, 194.0, 22.0));
    for (i, (icon, label)) in [
        (Icon::Folder, "Add music folder…"),
        (Icon::Plus, "New playlist 新建"),
        (Icon::Info, "About WinPlayer"),
        (Icon::Remove, "Remove from playlist"),
    ]
    .iter()
    .enumerate()
    {
        let r = Rect::xywh(menu.l + 3.0, menu.t + 5.0 + i as f32 * 22.0, 194.0, 22.0);
        icons::draw(
            p,
            *icon,
            Rect::xywh(r.l + 5.0, r.t + 3.0, 16.0, 16.0),
            t.c(C::AccentText),
        );
        p.text(
            label,
            Rect::new(r.l + 30.0, r.t + 3.0, r.r - 20.0, r.b - 3.0),
            &TextStyle::role(Font::Row),
            t.c(C::HeaderTitle),
        );
        if i == 1 {
            icons::draw(
                p,
                Icon::SubMenu,
                Rect::xywh(r.r - 16.0, r.t + 5.0, 12.0, 12.0),
                t.c(C::HeaderTitle),
            );
        }
    }
    let menu2 = Rect::xywh(x2, 420.0, 120.0, 50.0);
    skin::menu_body(p, menu2, false, false);

    // Icons: 16-DIP boxes, then some at other sizes.
    for (i, icon) in ICONS.iter().enumerate() {
        let (col, row) = (i % 12, i / 12);
        icons::draw(
            p,
            *icon,
            Rect::xywh(
                x2 + col as f32 * 21.0,
                480.0 + row as f32 * 21.0,
                16.0,
                16.0,
            ),
            t.c(C::HeaderTitle),
        );
    }
    for (i, icon) in [Icon::Logo, Icon::Disc, Icon::Gear, Icon::Skin, Icon::Lyrics]
        .iter()
        .enumerate()
    {
        icons::draw(
            p,
            *icon,
            Rect::xywh(x2 + i as f32 * 40.0, 548.0, 32.0, 32.0),
            t.c(C::AccentText),
        );
    }
    for (i, k) in [
        Transport::Prev,
        Transport::Play,
        Transport::Pause,
        Transport::Next,
    ]
    .iter()
    .enumerate()
    {
        icons::transport(
            p,
            *k,
            Rect::xywh(x2 + 204.0 + i as f32 * 15.0, 552.0, 14.0, 15.0),
            t.c(C::HeaderTitle),
            t.c(C::TextDrop),
        );
    }
    for (i, k) in [Transport::Prev, Transport::Play].iter().enumerate() {
        icons::transport(
            p,
            *k,
            Rect::xywh(x2 + i as f32 * 34.0, 590.0, 28.0, 30.0),
            t.c(C::HeaderTitle),
            t.c(C::TextDrop),
        );
    }

    // Column 3 (x 552..792): painter primitives and text.
    let x3 = 552.0;
    let ink = t.c(C::HeaderTitle);
    let acc = t.c(C::AccentText);
    let two = [Rgba::hex(0x2b6cb0), Rgba::hex(0xf2c6dd)];
    p.fill_rect(Rect::xywh(x3, 8.0, 40.0, 24.0), Fill::Pair(two));
    p.fill_rect(Rect::xywh(x3 + 46.0, 8.0, 40.0, 24.0), Fill::SplitH(two));
    p.fill_rect(
        Rect::xywh(x3 + 92.0, 8.0, 40.0, 24.0),
        Fill::Diag(two, (0.35, 1.0)),
    );
    p.fill_rect(Rect::xywh(x3 + 138.0, 8.0, 40.0, 24.0), t.g(G::Mini));
    p.fill_rect(
        Rect::xywh(x3 + 184.0, 8.5, 40.5, 23.25),
        acc.with_alpha(0.5),
    );
    p.fill_round(Rect::xywh(x3, 38.0, 40.0, 24.0), 6.0, Fill::Pair(two));
    p.fill_round(
        Rect::xywh(x3 + 46.0, 38.0, 40.0, 24.0),
        12.0,
        Fill::Pair(two).reversed(),
    );
    p.fill_ellipse(
        Rect::xywh(x3 + 92.0, 38.0, 40.0, 24.0),
        Fill::Diag(two, (1.0, 1.0)),
    );
    p.fill_ellipse(Rect::xywh(x3 + 138.0, 38.0, 24.0, 24.0), acc);
    p.fill_round(
        Rect::xywh(x3 + 168.0, 38.0, 56.0, 24.0),
        3.0,
        Fill::Pair(two).brightened(0.4),
    );
    p.stroke_rect(Rect::xywh(x3, 68.0, 40.0, 24.0), ink);
    p.stroke_round(Rect::xywh(x3 + 46.0, 68.0, 40.0, 24.0), 5.0, ink);
    p.stroke_round_centered(Rect::xywh(x3 + 93.0, 69.0, 38.0, 22.0), 5.0, acc, 2.0);
    p.stroke_round_centered(Rect::xywh(x3 + 139.5, 69.5, 37.0, 21.0), 0.0, acc, 1.0);
    p.stroke_round_tsb(
        Rect::xywh(x3 + 184.0, 68.0, 40.0, 24.0),
        4.0,
        Rgba::hex(0xd03030),
        Rgba::hex(0x30a030),
        Rgba::hex(0x3030d0),
    );
    p.stroke_ellipse(Rect::xywh(x3, 98.0, 40.0, 24.0), ink, 1.0);
    p.stroke_ellipse(Rect::xywh(x3 + 46.0, 98.0, 24.0, 24.0), acc, 3.0);
    p.focus_rect(Rect::xywh(x3 + 76.0, 98.0, 40.0, 24.0), ink);
    p.focus_rect(Rect::xywh(x3 + 122.0, 98.0, 41.0, 23.0), ink);
    p.hline(x3 + 170.0, x3 + 224.0, 100.0, ink);
    p.vline(x3 + 170.0, 104.0, 122.0, ink);
    p.etched_h(x3 + 176.0, x3 + 224.0, 108.0);
    p.etched_v(x3 + 176.0, 112.0, 122.0);
    p.line(
        (x3 + 184.0, 120.0),
        (x3 + 222.0, 113.0),
        acc,
        1.0,
        Stroke::Plain,
    );
    p.line((x3, 130.0), (x3 + 40.0, 146.0), ink, 1.0, Stroke::Plain);
    p.line(
        (x3 + 46.0, 130.0),
        (x3 + 86.0, 146.0),
        ink,
        3.0,
        Stroke::Plain,
    );
    p.line(
        (x3 + 96.0, 132.0),
        (x3 + 132.0, 144.0),
        ink,
        5.0,
        Stroke::Round,
    );
    p.line(
        (x3 + 140.0, 138.0),
        (x3 + 178.0, 138.0),
        acc,
        2.0,
        Stroke::Round,
    );
    p.line(
        (x3 + 200.0, 130.0),
        (x3 + 200.0, 146.0),
        acc,
        1.5,
        Stroke::Plain,
    );
    p.translate(x3, 154.0);
    p.fill_polygon(&STAR, Fill::Pair(two));
    p.translate(36.0, 0.0);
    p.fill_path(DONUT, acc);
    p.translate(36.0, 0.0);
    p.fill_path_evenodd(DONUT, Fill::Diag(two, (1.0, 1.0)));
    p.translate(36.0, 2.0);
    p.stroke_path(WAVE, ink, 1.5, Stroke::Plain);
    p.translate(60.0, 0.0);
    p.stroke_path(WAVE, acc, 3.0, Stroke::Round);
    p.restore();
    p.restore();
    p.restore();
    p.restore();
    p.restore();
    // Transforms: scale, rotation, skew.
    p.save_transform(Xform::scale(1.5, 0.75) * Xform::translation(x3, 190.0));
    p.fill_polygon(&STAR, acc);
    p.restore();
    p.save_transform(Xform::rotation(20.0) * Xform::translation(x3 + 70.0, 190.0));
    p.fill_rect(Rect::xywh(0.0, 0.0, 30.0, 16.0), Fill::Pair(two));
    p.stroke_path(WAVE, ink, 1.0, Stroke::Plain);
    p.restore();
    p.save_transform(Xform::skew(-12.0, 0.0) * Xform::translation(x3 + 150.0, 190.0));
    p.fill_rect(Rect::xywh(0.0, 0.0, 30.0, 20.0), acc);
    p.fill_round(Rect::xywh(36.0, 0.0, 30.0, 20.0), 5.0, Fill::Pair(two));
    p.restore();
    // Clips: a shape, text and a bitmap cut by a clip rectangle.
    p.push_clip(Rect::xywh(x3 + 4.0, 226.5, 96.0, 17.0));
    p.fill_ellipse(Rect::xywh(x3, 220.0, 40.0, 30.0), acc);
    p.text(
        "Clipped text 剪切",
        Rect::xywh(x3 + 40.0, 218.0, 120.0, 16.0),
        &TextStyle::new(13.0),
        ink,
    );
    p.bitmap(
        9001,
        16,
        16,
        &test_bitmap(),
        Rect::xywh(x3 + 84.0, 222.0, 28.0, 28.0),
        1.0,
    );
    p.pop_clip();

    // Text: the design's sizes and weights, CJK, alignment, trimming.
    let mut y = 256.0;
    for (size, weight, s) in [
        (11.0, 400, "Sphinx of black quartz 11 — 0123456789"),
        (12.0, 400, "Sphinx of black quartz 12 — 0123456789"),
        (12.0, 600, "Sphinx of black quartz 12 semibold"),
        (12.0, 700, "Sphinx of black quartz 12 bold"),
        (13.0, 400, "Sphinx of black quartz 13 — AVA To fi"),
        (13.0, 700, "Sphinx of black quartz 13 bold"),
        (12.0, 400, "星河漫步 夏の終わりに 가짜 노래 12"),
        (12.0, 700, "星河漫步 夏の終わりに 가짜 노래 bold"),
        (16.0, 400, "Larger 16 银色的风 線香花火"),
    ] {
        let st = TextStyle::new(size).weight(weight);
        p.text(s, Rect::xywh(x3, y, 240.0, 16.0), &st, ink);
        y += if size > 14.0 { 22.0 } else { 16.0 };
    }
    let boxed = |p: &mut Painter, r: Rect| p.stroke_rect(r.inflate(1.0, 1.0), acc.with_alpha(0.35));
    let r = Rect::xywh(x3, y + 4.0, 110.0, 16.0);
    boxed(p, r);
    p.text("Trimmed with an ellipsis", r, &TextStyle::new(12.0), ink);
    let r = Rect::xywh(x3 + 124.0, y + 4.0, 110.0, 16.0);
    boxed(p, r);
    p.text(
        "纸飞机与灯塔慢慢走回家银色的风",
        r,
        &TextStyle::new(12.0),
        ink,
    );
    y += 26.0;
    for (i, st) in [
        TextStyle::new(12.0),
        TextStyle::new(12.0).center(),
        TextStyle::new(12.0).right(),
    ]
    .iter()
    .enumerate()
    {
        let r = Rect::xywh(x3 + i as f32 * 80.0, y, 74.0, 16.0);
        boxed(p, r);
        p.text(["Left", "Centre", "Right"][i], r, st, ink);
    }
    y += 24.0;
    let r = Rect::xywh(x3, y, 150.0, 50.0);
    boxed(p, r);
    p.text(
        "Wrapped text breaks at word boundaries 纸飞机与灯塔 and stays in its box",
        r,
        &TextStyle::new(12.0).wrapping().top(),
        ink,
    );
    let r = Rect::xywh(x3 + 160.0, y, 74.0, 50.0);
    boxed(p, r);
    p.text(
        "1:23\n10:08\n111:11",
        r,
        &TextStyle::new(12.0).tabular().right().top(),
        ink,
    );
    y += 58.0;
    let spaced = TextStyle {
        letter_spacing: 2.0,
        ..TextStyle::new(11.0).bold()
    };
    p.text(
        "NEXT  LETTER SPACING",
        Rect::xywh(x3, y, 240.0, 16.0),
        &spaced,
        acc,
    );
    y += 18.0;
    p.text_drop(
        "Text with the design's 1px drop",
        Rect::xywh(x3, y, 240.0, 16.0),
        &TextStyle::new(12.0),
        ink,
        Rgba::rgb8(255, 0, 0, 0.6),
    );
    y += 18.0;
    let _ = gfx::measure("warm", &TextStyle::new(12.0));
    p.text(
        &theme::skin_tooltip(),
        Rect::xywh(x3, y, 240.0, 16.0),
        &TextStyle::new(11.0),
        ink,
    );
}
