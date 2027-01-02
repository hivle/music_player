//! The song list that drops down from the mini strip: the whole play queue
//! in play order, or all songs of the library while the queue is empty.
//! This is the content of the popup ([`super::popup::PopupReq::Songs`]) and
//! what the pointer and the keys do to it; the popup does the rest.
//!
//! There may be tens of thousands of songs. The list knows how many there
//! are and which one plays; it reads only the rows it shows, again whenever
//! it scrolls or the model changes. It scrolls by whole rows.

use std::time::{Duration, Instant};

use wp_ui::geom::Rect;
use wp_ui::gfx::TextStyle;
use wp_ui::icons::{self, Icon};
use wp_ui::keys::{
    VK_DOWN, VK_END, VK_HOME, VK_NEXT, VK_PRIOR, VK_RETURN, VK_SPACE, VK_TAB, VK_UP,
};
use wp_ui::paint::Painter;
use wp_ui::skin::{self, RowState, SbPart};
use wp_ui::theme::{Font, C};
use wp_ui::window::{Key, MouseEvent, PxRect};

use super::draw;
use super::list::Sb;
use super::model::*;
use super::text::{self, tr};

/// As wide as the strip.
const W: f32 = super::mini::W;
const PAD: f32 = 3.0;
const ROW: f32 = 22.0;
/// Rows on screen, at most, and at least where there is little room.
const ROWS: usize = 9;
const ROWS_MIN: usize = 3;
/// Rows the wheel scrolls for a notch.
const WHEEL: f32 = 3.0;
/// Letters typed within this time belong to one word.
const TYPING: Duration = Duration::from_millis(1000);

/// The key 0 of the number pad; 1 to 9 follow.
const NUMPAD_0: u8 = 0x60;

/// What a key or a click did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Did {
    /// Nothing: not for the list.
    Nothing,
    /// Something changed, or it was at least the list's.
    Used,
    /// The user chose this song.
    Chose(SongKey),
}

/// How many rows fit beside the strip `owner` on its monitor (`work`), and
/// whether the list goes above it: only when there is more room there and
/// `len` songs (or as many as it shows) do not fit below.
pub(super) fn room(owner: PxRect, work: PxRect, scale: f32, len: usize) -> (usize, bool) {
    let rows = |px: i32| ((px as f32 / scale - 2.0 * PAD) / ROW + 0.01).max(0.0) as usize;
    let below = rows(work.bottom - owner.bottom);
    let above = rows(owner.top - work.top);
    let up = below < len.clamp(1, ROWS) && above > below;
    let fits = if up { above } else { below };
    (fits.clamp(ROWS_MIN, ROWS), up)
}

/// The list's left edge: the strip's, or on its monitor where the strip hangs
/// over the side of it.
pub(super) fn left(owner: PxRect, work: PxRect) -> i32 {
    owner.left.min(work.right - owner.width()).max(work.left)
}

/// The list.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct SongList {
    songs: Songs,
    /// The songs on screen: `rows[0]` is the `top`-th.
    rows: Vec<SongRow>,
    top: usize,
    /// Rows there is room for.
    most: usize,
    /// It hangs above the strip: when its height changes the bottom stays.
    pub above: bool,
    /// The row under the pointer, or where the keys went.
    cursor: Option<(usize, SongKey)>,
    pointer: Option<(f32, f32)>,
    press: Option<SongKey>,
    sb: Sb,
    /// Part of a row that the wheel still owes.
    wheel: f32,
    typed: String,
    typed_at: Option<Instant>,
}

impl SongList {
    /// Opens it with room for `most` rows, the current song in the middle.
    pub fn open(m: &dyn SongSource, songs: Songs, most: usize, above: bool) -> SongList {
        let mut l = SongList {
            songs,
            rows: Vec::new(),
            top: 0,
            most,
            above,
            cursor: None,
            pointer: None,
            press: None,
            sb: Sb::default(),
            wheel: 0.0,
            typed: String::new(),
            typed_at: None,
        };
        l.show_current(m);
        l
    }

    /// Size in DIPs.
    pub fn size(&self) -> (f32, f32) {
        (W, 2.0 * PAD + self.page().max(1) as f32 * ROW)
    }

    /// Rows on screen.
    fn page(&self) -> usize {
        self.songs.len.min(self.most)
    }

    fn scrolls(&self) -> bool {
        self.songs.len > self.most
    }

    fn list_rect(&self) -> Rect {
        let bar = if self.scrolls() { skin::SB_WIDTH } else { 0.0 };
        Rect::new(PAD, PAD, W - PAD - bar, self.size().1 - PAD)
    }

    fn bar_rect(&self) -> Rect {
        let r = self.list_rect();
        Rect::new(r.r, r.t, W - PAD, r.b)
    }

    fn row_at(&self, x: f32, y: f32) -> Option<&SongRow> {
        let r = self.list_rect();
        let i = ((y - r.t) / ROW) as usize;
        self.rows.get(i).filter(|_| r.contains(x, y))
    }

    // ---- what it shows ----

    /// Reads the rows from `top` on (kept inside the list).
    fn load(&mut self, m: &dyn SongSource, top: usize) {
        self.top = top.min(self.songs.len - self.page());
        self.rows = m.song_rows(self.top, self.page());
        self.sb.total = self.songs.len as f32 * ROW;
        self.sb.page = self.page() as f32 * ROW;
        self.sb.pos = self.top as f32 * ROW;
    }

    /// Scrolls to `top` if that is somewhere else.
    fn scroll(&mut self, m: &dyn SongSource, top: usize) {
        if top.min(self.songs.len - self.page()) != self.top {
            self.load(m, top);
        }
    }

    fn scroll_px(&mut self, m: &dyn SongSource, pos: f32) {
        self.scroll(m, (pos.max(0.0) / ROW).round() as usize);
    }

    fn show_current(&mut self, m: &dyn SongSource) {
        let cur = self.songs.current.unwrap_or(0);
        self.load(m, cur.saturating_sub(self.page() / 2));
    }

    fn shows(&self, i: usize) -> bool {
        (self.top..self.top + self.page()).contains(&i)
    }

    /// Scrolls as little as shows row `i`.
    fn reveal(&mut self, m: &dyn SongSource, i: usize) {
        if i < self.top {
            self.scroll(m, i);
        } else if !self.shows(i) {
            self.scroll(m, i + 1 - self.page());
        }
    }

    /// The model changed. The same songs stay in view, and the song playing
    /// if it was in view. False if there is nothing new to draw.
    pub fn sync(&mut self, m: &dyn SongSource) -> bool {
        let new = m.songs();
        if new == self.songs && self.rows.len() == self.page() {
            return false;
        }
        let was = self.clone();
        self.songs = new;
        if new.queue != was.songs.queue {
            self.cursor = None;
            self.show_current(m);
            return true;
        }
        let first = was.rows.first().and_then(|r| m.song_position(r.key));
        self.load(m, first.unwrap_or(was.top));
        if was.songs.current.is_some_and(|c| was.shows(c)) {
            if let Some(c) = new.current {
                self.reveal(m, c);
            }
        }
        self.cursor = was.cursor.and_then(|(_, k)| Some((m.song_position(k)?, k)));
        // (Its stamp alone is nothing to see.)
        let stamp = std::mem::replace(&mut self.songs.stamp, was.songs.stamp);
        let same = *self == was;
        self.songs.stamp = stamp;
        !same
    }

    // ---- pointer ----

    /// The pointer is over whatever row is under it now.
    fn point(&mut self) {
        let Some((x, y)) = self.pointer else { return };
        let row = self.row_at(x, y).map(|r| r.key);
        let i = ((y - PAD) / ROW) as usize;
        self.cursor = row.map(|k| (self.top + i, k));
        let bar = self.bar_rect();
        self.sb.hover = bar
            .contains(x, y)
            .then(|| self.sb.part_at(bar, y))
            .flatten();
    }

    pub fn mouse(&mut self, m: &dyn SongSource, e: MouseEvent) -> Did {
        match e {
            MouseEvent::Move(x, y) if self.sb.pressed.is_some() => {
                self.pointer = Some((x, y));
                if self.sb.pressed == Some(SbPart::Thumb) {
                    self.scroll_px(m, self.sb.drag(self.bar_rect(), y));
                }
            }
            MouseEvent::Move(x, y) => {
                // (A window that comes up under a pointer at rest, or one
                // that is painted again, is told of a move as well.)
                if self.pointer.replace((x, y)) != Some((x, y)) {
                    self.point();
                }
            }
            MouseEvent::Down(x, y) | MouseEvent::Double(x, y) => {
                self.pointer = Some((x, y));
                let bar = self.bar_rect();
                if bar.contains(x, y) {
                    let pos = self.sb.press(bar, y);
                    self.scroll_px(m, pos);
                } else {
                    self.point();
                    self.press = self.cursor.map(|c| c.1);
                }
            }
            MouseEvent::Up(x, y) => {
                self.pointer = Some((x, y));
                let press = self.press.take();
                let bar = self.sb.pressed.take().is_some();
                let over = self.row_at(x, y).map(|r| r.key);
                if let Some(key) = press.filter(|_| !bar && press == over) {
                    return Did::Chose(key);
                }
                self.point();
            }
            MouseEvent::Leave => {
                self.pointer = None;
                self.press = None;
                self.cursor = None;
                self.sb.pressed = None;
                self.sb.hover = None;
            }
        }
        Did::Used
    }

    /// The wheel turned (+1 = away from the user).
    pub fn wheel(&mut self, m: &dyn SongSource, notches: f32) {
        let rows = self.wheel - notches * WHEEL;
        self.wheel = rows.fract();
        let top = self.top as f32 + rows.trunc();
        if self.sb.pressed.is_none() && self.scrolls() {
            self.scroll(m, top.max(0.0) as usize);
            self.point();
        }
    }

    // ---- keys ----

    /// Puts the cursor on row `i`.
    pub fn select(&mut self, m: &dyn SongSource, i: usize) {
        let i = i.min(self.songs.len.saturating_sub(1));
        self.reveal(m, i);
        self.cursor = self.rows.get(i - self.top).map(|r| (i, r.key));
    }

    /// A key, at the time `now`.
    pub fn key(&mut self, m: &dyn SongSource, k: Key, now: Instant) -> Did {
        let n = self.songs.len;
        if k.alt || k.ctrl {
            return Did::Nothing;
        }
        // From the song playing until the pointer or a key was somewhere.
        let at = self.cursor.map(|c| c.0).or(self.songs.current);
        let to = match k.vk {
            VK_RETURN => {
                let chosen = self.cursor.filter(|_| !k.repeat);
                return chosen.map_or(Did::Used, |c| Did::Chose(c.1));
            }
            VK_DOWN | VK_UP | VK_TAB => match at {
                Some(i) if k.vk == VK_UP || (k.vk == VK_TAB && k.shift) => i.saturating_sub(1),
                Some(i) => i + 1,
                None => 0,
            },
            VK_NEXT => at.unwrap_or(0) + self.page(),
            VK_PRIOR => at.unwrap_or(0).saturating_sub(self.page()),
            VK_HOME => 0,
            VK_END => n,
            _ => return self.letter(m, k.vk, at, now),
        };
        if n > 0 {
            self.select(m, to);
        }
        Did::Used
    }

    /// A typed letter or digit goes to the next title that starts with it;
    /// more of them soon after it, to one that starts with all of them.
    fn letter(&mut self, m: &dyn SongSource, vk: u16, at: Option<usize>, now: Instant) -> Did {
        if (self.typed_at).is_none_or(|t| now.saturating_duration_since(t) > TYPING) {
            self.typed.clear();
        }
        let c = match u8::try_from(vk) {
            // (Codes of keys, not characters: 'a' to 'z' are the number pad
            // and F1 to F11.)
            Ok(b) if b.is_ascii_uppercase() => b.to_ascii_lowercase() as char,
            Ok(b) if b.is_ascii_digit() => b as char,
            Ok(b) if (NUMPAD_0..NUMPAD_0 + 10).contains(&b) => (b - NUMPAD_0 + b'0') as char,
            // Inside a title; else Space is Play / Pause.
            Ok(_) if vk == VK_SPACE && !self.typed.is_empty() => ' ',
            _ => return Did::Nothing,
        };
        // The same letter again goes on to the next title.
        let next = self.typed.chars().all(|t| t == c);
        self.typed.push(c);
        self.typed_at = Some(now);
        let from = at.map_or(0, |i| i + usize::from(next));
        let text = if next {
            c.to_string()
        } else {
            self.typed.clone()
        };
        if let Some(i) = m.song_starting(&text, from) {
            self.select(m, i);
        }
        Did::Used
    }

    // ---- painting ----

    pub fn paint(&self, p: &mut Painter) {
        let t = p.theme;
        let (w, h) = self.size();
        skin::menu_body(p, Rect::new(0.0, 0.0, w, h), false, false);
        let r = self.list_rect();
        p.fill_rect(r, t.c(C::ListBg));
        if self.songs.len == 0 {
            p.text(
                tr("No music yet", "还没有音乐"),
                Rect::new(r.l + 8.0, r.t, r.r - 8.0, r.b),
                &TextStyle::role(Font::Row).center(),
                t.c(C::Text3),
            );
        }
        // The numbers of a long queue take more room.
        let digits = "0".repeat(self.songs.len.to_string().len());
        let num_w = draw::text_w(&digits, &TextStyle::role(Font::RowNumber)).ceil();
        let num_w = num_w.max(22.0);
        for (k, row) in self.rows.iter().enumerate() {
            let top = r.t + k as f32 * ROW;
            let rect = Rect::new(r.l, top, r.r, top + ROW);
            if rect.intersects(&p.clip()) {
                self.paint_row(p, self.top + k, row, rect, num_w);
            }
        }
        if self.scrolls() {
            let bar = self.bar_rect();
            let thumb = self.sb.thumb(bar);
            skin::scrollbar(p, bar, thumb, self.sb.hover, self.sb.pressed);
        }
    }

    /// A row as in the main list, with its place in the list.
    fn paint_row(&self, p: &mut Painter, i: usize, row: &SongRow, r: Rect, num_w: f32) {
        let t = p.theme;
        let playing = self.songs.current == Some(i);
        let hover = self.cursor.is_some_and(|c| c.0 == i);
        let state = RowState {
            alt: i % 2 == 1,
            hover,
            playing,
            ..RowState::default()
        };
        let col = skin::row(p, r, state);
        let line = |l: f32, right: f32| Rect::new(l, r.t + 1.0, right, r.t + 21.0);
        let first = line(r.l + 6.0, r.l + 6.0 + num_w);
        if playing {
            let mark = first.centered(12.0, 12.0);
            icons::draw(p, Icon::PlayingMark, mark, t.c(C::PlayingText));
        } else if hover {
            let mark = first.centered(10.0, 10.0);
            icons::draw(p, Icon::RowPlay, mark, draw::accent(p));
        } else {
            let st = TextStyle::role(Font::RowNumber).center().no_ellipsis();
            p.text(&(i + 1).to_string(), first, &st, col.text2);
        }
        let time_l = r.r - 44.0;
        // As much for the artist as in the main list; without one the title
        // takes it.
        let artist_l = time_l - if row.artist.is_empty() { 0.0 } else { 96.0 };
        let st = if playing {
            draw::alt(Font::Row)
        } else {
            TextStyle::role(Font::Row)
        };
        let title = line(first.r + 6.0, artist_l - 6.0 - draw::badge_w(row.quality));
        p.text(&row.title, title, &st, col.text);
        let end = (title.l + draw::text_w(&row.title, &st).ceil()).min(title.r);
        draw::badge(p, row.quality, end, title.cy(), None);
        if !row.artist.is_empty() {
            let st = TextStyle::role(Font::AlbumMeta);
            p.text(&row.artist, line(artist_l, time_l), &st, t.c(C::Text2));
        }
        if row.seconds > 0 {
            let st = TextStyle::role(Font::RowTime).right().no_ellipsis();
            let time = text::duration(row.seconds as u64);
            p.text(&time, line(r.r - 52.0, r.r - 6.0), &st, col.time);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// Titles, with their ids.
    struct Source {
        songs: Vec<(u64, String)>,
        current: Option<u64>,
        stamp: u64,
        queue: bool,
        /// Songs read since the last look.
        read: Cell<usize>,
    }

    impl Source {
        fn new(n: u64) -> Source {
            Source {
                songs: (0..n).map(|i| (i + 1, format!("Song {i}"))).collect(),
                current: None,
                stamp: 1,
                queue: true,
                read: Cell::new(0),
            }
        }
    }

    impl SongSource for Source {
        fn songs(&self) -> Songs {
            let place = |id| self.songs.iter().position(|s| s.0 == id);
            Songs {
                stamp: self.stamp,
                queue: self.queue,
                len: self.songs.len(),
                current: self.current.and_then(place),
            }
        }
        fn song_rows(&self, first: usize, n: usize) -> Vec<SongRow> {
            self.read.set(self.read.get() + n);
            let row = |s: &(u64, String)| SongRow {
                key: SongKey::Queue(s.0),
                title: s.1.clone(),
                artist: String::new(),
                seconds: 0,
                quality: None,
            };
            self.songs.iter().skip(first).take(n).map(row).collect()
        }
        fn song_position(&self, key: SongKey) -> Option<usize> {
            self.songs.iter().position(|s| SongKey::Queue(s.0) == key)
        }
        fn song_starting(&self, text: &str, from: usize) -> Option<usize> {
            let n = self.songs.len();
            let mut all = (from.min(n)..n).chain(0..from.min(n));
            all.find(|&i| text::title_starts(&self.songs[i].1, text))
        }
    }

    fn open(m: &Source) -> SongList {
        SongList::open(m, m.songs(), ROWS, false)
    }

    fn press(l: &mut SongList, m: &Source, vk: u16) -> Did {
        let k = Key {
            vk,
            ctrl: false,
            shift: false,
            alt: false,
            repeat: false,
        };
        l.key(m, k, Instant::now())
    }

    fn at(l: &SongList) -> Option<usize> {
        l.cursor.map(|c| c.0)
    }

    /// The middle of the `i`-th row on screen.
    fn mid(i: usize) -> (f32, f32) {
        (100.0, PAD + (i as f32 + 0.5) * ROW)
    }

    #[test]
    fn below_the_strip_or_above_it_and_always_on_the_screen() {
        let work = PxRect {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 760,
        };
        let strip = |top: i32, scale: f32| PxRect {
            left: 100,
            top,
            right: 100 + (W * scale) as i32,
            bottom: top + (64.0 * scale) as i32,
        };
        assert_eq!(room(strip(10, 1.0), work, 1.0, 500), (ROWS, false));
        assert_eq!(room(strip(696, 1.0), work, 1.0, 500), (ROWS, true));
        // A short list that fits stays below.
        assert_eq!(room(strip(600, 1.0), work, 1.0, 4), (4, false));
        assert_eq!(room(strip(600, 1.0), work, 1.0, 5), (ROWS, true));
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            for top in 0..(760 - (64.0 * scale) as i32) {
                let r = strip(top, scale);
                let (rows, above) = room(r, work, scale, 500);
                let h = ((2.0 * PAD + rows as f32 * ROW) * scale).round() as i32;
                let there = if above { r.top } else { work.bottom - r.bottom };
                assert!(rows >= 6 && h <= there, "{scale} {top}: {rows}");
            }
        }
    }

    #[test]
    fn across_two_monitors_it_stays_on_the_strips_one() {
        let work = |left: i32| PxRect {
            left,
            top: 0,
            right: left + 640,
            bottom: 800,
        };
        let strip = |left: i32| PxRect {
            left,
            top: 100,
            right: left + W as i32,
            bottom: 164,
        };
        assert_eq!(left(strip(700), work(640)), 700);
        assert_eq!(left(strip(500), work(640)), 640);
        assert_eq!(left(strip(400), work(0)), 640 - W as i32);
        assert_eq!(left(strip(-90), work(0)), 0);
    }

    #[test]
    fn opens_at_the_current_song_and_reads_only_what_it_shows() {
        let mut m = Source::new(100_000);
        m.current = Some(50_001);
        let mut l = open(&m);
        assert_eq!((l.top, l.rows.len()), (50_000 - 4, ROWS));
        assert_eq!(l.rows[4].title, "Song 50000");
        assert_eq!(l.size(), (W, 204.0));
        assert_eq!(press(&mut l, &m, VK_END), Did::Used);
        assert_eq!((l.top, at(&l)), (100_000 - ROWS, Some(99_999)));
        l.wheel(&m, 1.0);
        assert_eq!(l.top, 100_000 - ROWS - 3);
        assert_eq!(m.read.get(), 3 * ROWS);
        // At either end there is a full page.
        m.current = Some(1);
        assert_eq!(open(&m).top, 0);
        m.current = Some(100_000);
        assert_eq!(open(&m).top, 100_000 - ROWS);
    }

    #[test]
    fn a_short_list_and_an_empty_one() {
        let m = Source::new(3);
        let mut l = open(&m);
        assert!(!l.scrolls());
        assert_eq!(l.size().1, 2.0 * PAD + 3.0 * ROW);
        l.wheel(&m, -5.0);
        assert_eq!(l.top, 0);
        let m = Source::new(0);
        let mut l = open(&m);
        assert_eq!(l.size().1, 2.0 * PAD + ROW);
        for vk in [VK_DOWN, VK_UP, VK_NEXT, VK_END, VK_RETURN, b'S' as u16] {
            assert_eq!(press(&mut l, &m, vk), Did::Used);
        }
        let (x, y) = mid(0);
        l.mouse(&m, MouseEvent::Down(x, y));
        assert_eq!(l.mouse(&m, MouseEvent::Up(x, y)), Did::Used);
    }

    #[test]
    fn keys_start_at_the_song_playing() {
        let mut m = Source::new(40);
        m.current = Some(11);
        let mut l = open(&m);
        // Nothing was chosen yet.
        assert_eq!(press(&mut l, &m, VK_RETURN), Did::Used);
        press(&mut l, &m, VK_DOWN);
        assert_eq!(at(&l), Some(11));
        press(&mut l, &m, VK_UP);
        press(&mut l, &m, VK_UP);
        assert_eq!(at(&l), Some(9));
        assert_eq!(press(&mut l, &m, VK_RETURN), Did::Chose(SongKey::Queue(10)));
        press(&mut l, &m, VK_NEXT);
        assert_eq!((at(&l), l.top), (Some(18), 10));
        press(&mut l, &m, VK_HOME);
        press(&mut l, &m, VK_PRIOR);
        assert_eq!((at(&l), l.top), (Some(0), 0));
        press(&mut l, &m, VK_END);
        press(&mut l, &m, VK_DOWN);
        assert_eq!((at(&l), l.top), (Some(39), 31));
        assert_eq!(press(&mut l, &m, VK_SPACE), Did::Nothing);
    }

    #[test]
    fn typing_goes_to_a_title() {
        let mut m = Source::new(0);
        let titles = [
            "Cold",
            "Kettle",
            "Keep",
            "纸飞机",
            "Kite",
            "Cold Tea",
            "7 Seconds",
        ];
        m.songs = (1..).zip(titles.map(String::from)).collect();
        let mut l = open(&m);
        let t0 = Instant::now();
        let typed = |l: &mut SongList, c: u8, ms: u64| {
            let k = Key {
                vk: c.into(),
                ctrl: false,
                shift: false,
                alt: false,
                repeat: false,
            };
            l.key(&m, k, t0 + Duration::from_millis(ms));
            at(l)
        };
        // The same letter: one after the other, and round.
        assert_eq!(typed(&mut l, b'K', 0), Some(1));
        assert_eq!(typed(&mut l, b'K', 300), Some(2));
        assert_eq!(typed(&mut l, b'K', 600), Some(4));
        assert_eq!(typed(&mut l, b'K', 900), Some(1));
        // A word, with a space in it.
        for (i, c) in b"COLD T".iter().enumerate() {
            typed(&mut l, *c, 5000 + i as u64 * 100);
        }
        assert_eq!(at(&l), Some(5));
        assert_eq!(typed(&mut l, b'Z', 9000), Some(5));
        // The number pad types digits; F1 to F11 and its other keys nothing.
        assert_eq!(typed(&mut l, 0x67, 12_000), Some(6));
        l.select(&m, 0);
        for vk in 0x6A..=0x7B {
            assert_eq!(typed(&mut l, vk, 15_000), Some(0), "{vk:x}");
            assert!(l.typed.is_empty());
        }
    }

    #[test]
    fn a_click_chooses_the_song_it_went_down_on() {
        let mut m = Source::new(40);
        let mut l = open(&m);
        let ((x, y), (_, y2)) = (mid(2), mid(3));
        l.mouse(&m, MouseEvent::Move(x, y));
        assert_eq!(at(&l), Some(2));
        l.mouse(&m, MouseEvent::Down(x, y));
        let click = l.mouse(&m, MouseEvent::Up(x, y));
        assert_eq!(click, Did::Chose(SongKey::Queue(3)));
        l.mouse(&m, MouseEvent::Down(x, y));
        assert_eq!(l.mouse(&m, MouseEvent::Up(x, y2)), Did::Used);
        // Another song moved under the pointer meanwhile.
        l.mouse(&m, MouseEvent::Down(x, y));
        m.songs.remove(1);
        m.stamp += 1;
        l.sync(&m);
        assert_eq!(l.mouse(&m, MouseEvent::Up(x, y)), Did::Used);
        // The wheel moves the songs under a pointer at rest.
        l.wheel(&m, -1.0);
        assert_eq!(at(&l), Some(5));
        l.wheel(&m, -0.5);
        assert_eq!(l.top, 4);
        l.wheel(&m, -0.5);
        assert_eq!(l.top, 6);
    }

    #[test]
    fn the_scroll_bar_goes_to_both_ends() {
        let m = Source::new(10_000);
        let mut l = open(&m);
        let bar = l.bar_rect();
        let x = bar.cx();
        l.mouse(&m, MouseEvent::Down(x, bar.b - 2.0));
        l.mouse(&m, MouseEvent::Up(x, bar.b - 2.0));
        assert_eq!(l.top, 1);
        let y = l.sb.thumb(bar).expect("scrolls").cy();
        l.mouse(&m, MouseEvent::Down(x, y));
        l.mouse(&m, MouseEvent::Move(x + 90.0, bar.b + 50.0));
        assert_eq!(l.top, 10_000 - ROWS);
        l.mouse(&m, MouseEvent::Move(x, bar.t - 50.0));
        assert_eq!(l.top, 0);
        // Released over a song: that was not a click on it.
        let (x, y) = mid(1);
        assert_eq!(l.mouse(&m, MouseEvent::Up(x, y)), Did::Used);
        assert!(l.sb.pressed.is_none());
    }

    #[test]
    fn it_stays_where_it_is_while_songs_come_and_go() {
        let mut m = Source::new(60);
        m.current = Some(21);
        let mut l = open(&m);
        assert_eq!(l.top, 16);
        l.select(&m, 18);
        assert!(!l.sync(&m), "nothing changed");
        m.stamp += 1;
        assert!(!l.sync(&m), "nothing to see");
        // Five songs less before them: the same rows, five places up.
        m.songs.drain(0..5);
        m.stamp += 1;
        assert!(l.sync(&m));
        assert_eq!((l.top, at(&l)), (11, Some(13)));
        assert_eq!(l.rows[0].title, "Song 16");
        // The next song plays, out of sight below: it comes into view.
        m.current = Some(26);
        m.stamp += 1;
        assert!(l.sync(&m));
        assert_eq!((l.top, l.songs.current), (12, Some(20)));
        // Not if the user has scrolled away from the current one.
        press(&mut l, &m, VK_HOME);
        m.current = Some(40);
        m.stamp += 1;
        l.sync(&m);
        assert_eq!(l.top, 0);
        // The row with the cursor goes, and nearly all of the others.
        m.songs.drain(0..50);
        m.stamp += 1;
        l.sync(&m);
        assert_eq!((l.top, l.rows.len(), at(&l)), (0, 5, None));
        // From the queue to the library.
        m.queue = false;
        m.current = None;
        m.stamp += 1;
        assert!(l.sync(&m));
    }
}
