//! The virtual list under the toolbar: album-grouped playlist rows, the
//! Albums list (36px covers), Songs and History (16px covers), an opened
//! album. Only rows in view are painted. Multi-select (Ctrl / Shift),
//! drag reorder (playlists), double click / Enter to play, Delete,
//! keyboard navigation and its own scroll bar.
//!
//! The widget reports through [`ListOut`]s collected in [`List::out`]; it
//! emits `Custom(0)` so the window handler drains them.

use std::any::Any;
use std::rc::Rc;

use wp_ui::keys::{VK_DELETE, VK_DOWN, VK_END, VK_HOME, VK_NEXT, VK_PRIOR, VK_RETURN, VK_UP};

use wp_ui::geom::Rect;
use wp_ui::gfx::TextStyle;
use wp_ui::icons::{self, Icon};
use wp_ui::paint::Painter;
use wp_ui::skin::{self, RowState, SbPart, State};
use wp_ui::theme::{Font, C};
use wp_ui::window::{Cx, EventKind, Key, Widget, WidgetBase};

use super::draw::{self, Frame};
use super::metrics;
use super::model::*;
use super::screens::Shared;
use super::text::{self, tr};

/// What the list asks the window to do.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum ListOut {
    /// Double click / Enter on rows: play them.
    Play(Rows),
    /// Albums tab: open the album of this row.
    OpenAlbum(Rows),
    /// Drag reorder: move rows before row `to`.
    Move(Rows, usize),
    /// Delete key on the selection.
    Delete(Rows),
    /// The user clicked a row (the window gives the list focus).
    Clicked,
}

const SCROLL_W: f32 = skin::SB_WIDTH;
const ROW: f32 = 22.0;

/// Scroll bar state (track, arrows, thumb drag).
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Sb {
    pub total: f32,
    pub page: f32,
    pub pos: f32,
    pub hover: Option<SbPart>,
    pub pressed: Option<SbPart>,
    grab: f32,
}

impl Sb {
    fn max(&self) -> f32 {
        (self.total - self.page).max(0.0)
    }

    pub fn thumb(&self, r: Rect) -> Option<Rect> {
        skin::scroll_thumb(r, self.total, self.page, self.pos)
    }

    pub fn part_at(&self, r: Rect, y: f32) -> Option<SbPart> {
        if y < r.t + skin::SB_ARROW {
            Some(SbPart::Up)
        } else if y >= r.b - skin::SB_ARROW {
            Some(SbPart::Down)
        } else if self.thumb(r).is_some_and(|t| y >= t.t && y < t.b) {
            Some(SbPart::Thumb)
        } else {
            Some(SbPart::Track)
        }
    }

    /// Press at `y`: the new position.
    pub fn press(&mut self, r: Rect, y: f32) -> f32 {
        let part = self.part_at(r, y);
        self.pressed = part;
        match part {
            Some(SbPart::Up) => self.pos - ROW,
            Some(SbPart::Down) => self.pos + ROW,
            Some(SbPart::Thumb) => {
                self.grab = y - self.thumb(r).map_or(y, |t| t.t);
                self.pos
            }
            Some(SbPart::Track) => {
                let above = self.thumb(r).is_some_and(|t| y < t.t);
                if above {
                    self.pos - self.page
                } else {
                    self.pos + self.page
                }
            }
            None => self.pos,
        }
    }

    pub fn drag(&self, r: Rect, y: f32) -> f32 {
        let Some(th) = self.thumb(r) else {
            return self.pos;
        };
        let track_t = r.t + skin::SB_ARROW + 1.0;
        let track_h = (r.h() - 2.0 * skin::SB_ARROW - 2.0 - th.h()).max(1.0);
        ((y - self.grab - track_t) / track_h).clamp(0.0, 1.0) * self.max()
    }
}

struct Press {
    row: usize,
    y: f32,
    /// The row was already selected (a plain click selects it alone on
    /// release, unless a drag started).
    keep: bool,
}

/// The list widget.
pub(super) struct List {
    pub base: WidgetBase,
    sh: Rc<Shared>,
    data: Rc<ListData>,
    tops: Vec<f32>,
    alt: Vec<bool>,
    scroll: f32,
    sel: Vec<bool>,
    anchor: Option<usize>,
    focus_row: Option<usize>,
    hover: Option<usize>,
    hover_btn: bool,
    sb: Sb,
    sb_captured: bool,
    press: Option<Press>,
    /// Drag reorder: the insertion index while dragging.
    drop_at: Option<usize>,
    /// Titles of rows just moved, to select them again in the new rows.
    reselect: Option<(Vec<String>, usize)>,
    /// Device px per DIP (cover bitmaps).
    pub scale: f32,
    /// Reports for the window.
    pub out: Vec<ListOut>,
    /// Text when the list is empty ("No matches").
    pub empty_text: String,
}

/// The play button of an album under the mouse: a small one with the word,
/// not to be taken for the player's own.
fn play_button(p: &mut Painter, r: Rect, s: State) {
    let b = r.inset(1.0);
    let (text, dy) = skin::push_button(p, b, s, false, false, false);
    let g = Rect::xywh(b.l + 7.0, (b.cy() - 4.5).round() + dy, 9.0, 9.0);
    icons::draw(p, Icon::RowPlay, g, draw::accent(p));
    let at = Rect::new(b.l + PLAY_TEXT, b.t + dy, b.r, b.b + dy - 1.0);
    p.text(
        play_label(),
        at,
        &TextStyle::role(Font::Row).no_ellipsis(),
        text,
    );
}

/// Where the word begins in it, from its frame.
const PLAY_TEXT: f32 = 20.0;

fn play_label() -> &'static str {
    tr("Play", "播放")
}

fn is_header(r: &Row) -> bool {
    r.is_header()
}

impl List {
    pub fn new(sh: Rc<Shared>, rect: Rect) -> List {
        List {
            base: WidgetBase::new(rect),
            sh,
            data: Rc::new(ListData::default()),
            tops: vec![0.0],
            alt: Vec::new(),
            scroll: 0.0,
            sel: Vec::new(),
            anchor: None,
            focus_row: None,
            hover: None,
            hover_btn: false,
            sb: Sb::default(),
            sb_captured: false,
            press: None,
            drop_at: None,
            reselect: None,
            scale: 1.0,
            out: Vec::new(),
            empty_text: String::new(),
        }
    }

    /// New rows. Keeps the scroll position and the selection when the list
    /// is the same kind and length and the selected lines are where they were
    /// (a refresh), else resets them.
    pub fn set_data(&mut self, d: Rc<ListData>) {
        if Rc::ptr_eq(&d, &self.data) {
            return;
        }
        let same = d.kind == self.data.kind
            && d.rows.len() == self.data.rows.len()
            && self.selected_stay(&d);
        let kind_changed = d.kind != self.data.kind;
        self.data = d;
        self.relayout();
        if !same {
            self.sel = vec![false; self.data.rows.len()];
            self.anchor = None;
            self.focus_row = None;
            self.hover = None;
        }
        if kind_changed {
            self.scroll = 0.0;
        }
        if let Some((titles, near)) = self.reselect.take() {
            self.select_titles(&titles, near);
        }
        self.update_sb();
    }

    /// Whether the selected lines, and the one the keys are at, are at the
    /// same places in `d`. Lines may move without a change of the length (a
    /// song played again in the history, a playlist sorted, another playlist
    /// as long); Delete would then remove what the user did not select.
    fn selected_stay(&self, d: &ListData) -> bool {
        let line = |r: &Row| match r {
            Row::Track {
                title,
                artist,
                played_at,
                ..
            } => Some((title.clone(), artist.clone(), played_at.clone())),
            Row::Album {
                title,
                artist,
                year,
                ..
            } => Some((title.clone(), artist.clone(), year.to_string())),
            _ => None,
        };
        (0..self.sel.len())
            .filter(|&i| self.sel[i] || self.focus_row == Some(i))
            .all(|i| self.data.rows.get(i).map(line) == d.rows.get(i).map(line))
    }

    fn relayout(&mut self) {
        let rows = &self.data.rows;
        self.tops.clear();
        self.alt.clear();
        let mut y = 0.0;
        let mut k = 0usize;
        for (i, r) in rows.iter().enumerate() {
            self.tops.push(y);
            let after_row = i > 0 && !is_header(&rows[i - 1]);
            y += match r {
                Row::Group { .. } => {
                    if after_row {
                        33.0
                    } else {
                        32.0
                    }
                }
                Row::Day { .. } => {
                    if after_row {
                        25.0
                    } else {
                        24.0
                    }
                }
                Row::Album { .. } => 44.0,
                Row::Track { .. } => ROW,
            };
            if is_header(r) {
                k = 0;
                self.alt.push(false);
            } else {
                self.alt.push(k % 2 == 1);
                k += 1;
            }
        }
        self.tops.push(y);
        self.sel.resize(rows.len(), false);
    }

    fn select_titles(&mut self, titles: &[String], near: usize) {
        self.sel = vec![false; self.data.rows.len()];
        for t in titles {
            let best = self
                .data
                .rows
                .iter()
                .enumerate()
                .filter(|(i, r)| {
                    !self.sel[*i] && matches!(r, Row::Track { title, .. } if title == t)
                })
                .min_by_key(|(i, _)| i.abs_diff(near))
                .map(|(i, _)| i);
            if let Some(i) = best {
                self.sel[i] = true;
                self.focus_row = Some(i);
                self.anchor.get_or_insert(i);
            }
        }
    }

    fn content_h(&self) -> f32 {
        self.tops.last().copied().unwrap_or(0.0)
    }

    /// Width of the scroll bar: none where all rows fit.
    fn sb_w(&self) -> f32 {
        if self.content_h() > self.base.rect.h() {
            SCROLL_W
        } else {
            0.0
        }
    }

    fn list_rect(&self) -> Rect {
        let r = self.base.rect;
        Rect::new(r.l, r.t, r.r - self.sb_w(), r.b)
    }

    /// How much wider the rows are than in the design (338 wide list).
    fn stretch(&self) -> f32 {
        (self.base.rect.w() - 338.0).max(0.0)
    }

    fn sb_rect(&self) -> Rect {
        let r = self.base.rect;
        Rect::new(r.r - self.sb_w(), r.t, r.r, r.b)
    }

    /// Call after the rectangle changed.
    pub fn update_sb(&mut self) {
        let page = self.base.rect.h();
        self.scroll = self.scroll.clamp(0.0, (self.content_h() - page).max(0.0));
        self.sb.total = self.content_h();
        self.sb.page = page;
        self.sb.pos = self.scroll;
    }

    fn set_scroll(&mut self, y: f32) -> bool {
        let before = self.scroll;
        self.scroll = y;
        self.update_sb();
        self.scroll != before
    }

    /// Scrolls so row `i` is the first one shown.
    pub fn scroll_to(&mut self, i: usize) {
        if let Some(&t) = self.tops.get(i) {
            self.set_scroll(t);
        }
    }

    /// How far it is scrolled.
    pub fn scroll_pos(&self) -> f32 {
        self.scroll
    }

    /// Restores a scroll offset.
    pub fn set_scroll_pos(&mut self, y: f32) {
        self.set_scroll(y);
    }

    /// The row of the song playing now.
    pub fn playing(&self) -> Option<usize> {
        self.data.playing
    }

    /// Shows row `i` in the middle and selects it (the song playing now).
    pub fn reveal(&mut self, i: usize) {
        if i + 1 >= self.tops.len() {
            return;
        }
        let mid = (self.tops[i] + self.tops[i + 1]) / 2.0;
        self.set_scroll((mid - self.base.rect.h() / 2.0).round());
        if self.selectable(i) {
            self.select_only(i);
            self.focus_row = Some(i);
        }
    }

    /// Makes row `i` fully visible.
    pub fn ensure_visible(&mut self, i: usize) {
        if i + 1 >= self.tops.len() {
            return;
        }
        let (t, b) = (self.tops[i], self.tops[i + 1]);
        let h = self.base.rect.h();
        if t < self.scroll {
            self.set_scroll(t);
        } else if b > self.scroll + h {
            self.set_scroll(b - h);
        }
    }

    /// Client y of the top of row `i`.
    pub fn row_top(&self, i: usize) -> Option<f32> {
        Some(self.base.rect.t + self.tops.get(i)? - self.scroll)
    }

    /// The row at a client y.
    pub fn row_at(&self, y: f32) -> Option<usize> {
        let cy = y - self.base.rect.t + self.scroll;
        if cy < 0.0 || cy >= self.content_h() {
            return None;
        }
        let i = self.tops.partition_point(|&t| t <= cy);
        i.checked_sub(1).filter(|&i| i < self.data.rows.len())
    }

    fn row_rect(&self, i: usize) -> Rect {
        let lr = self.list_rect();
        let top = lr.t + self.tops[i] - self.scroll;
        Rect::new(lr.l, top, lr.r, top + (self.tops[i + 1] - self.tops[i]))
    }

    fn selectable(&self, i: usize) -> bool {
        self.data.rows.get(i).is_some_and(|r| !is_header(r))
    }

    /// The selected rows.
    pub fn selection(&self) -> Rows {
        Rows {
            list: self.data.id,
            rows: (0..self.sel.len()).filter(|&i| self.sel[i]).collect(),
        }
    }

    fn rows_of(&self, v: Vec<usize>) -> Rows {
        Rows {
            list: self.data.id,
            rows: v,
        }
    }

    /// Right click at `y`: selects the row unless it is selected already
    /// and returns the rows the menu acts on (`None` = no row there).
    pub fn context_at(&mut self, y: f32) -> Option<Rows> {
        let i = self.row_at(y)?;
        if is_header(&self.data.rows[i]) {
            return Some(self.rows_of(vec![i]));
        }
        if !self.sel.get(i).copied().unwrap_or(false) {
            self.select_only(i);
        }
        Some(self.selection())
    }

    /// Selects one row (demo / keyboard).
    pub fn select_only(&mut self, i: usize) {
        self.sel = vec![false; self.data.rows.len()];
        if i < self.sel.len() {
            self.sel[i] = true;
        }
        self.anchor = Some(i);
        self.focus_row = Some(i);
    }

    /// Selects rows (demo).
    pub fn select(&mut self, rows: &[usize]) {
        self.sel = vec![false; self.data.rows.len()];
        for &i in rows {
            if i < self.sel.len() {
                self.sel[i] = true;
            }
        }
        self.anchor = rows.first().copied();
        self.focus_row = rows.last().copied();
    }

    /// Shows the pointer over a row (demo).
    pub fn set_hover(&mut self, i: Option<usize>) {
        self.hover = i;
    }

    /// Rows for the window's Enter / Delete keys.
    pub fn focus_or_selection(&self) -> Rows {
        let s = self.selection();
        if s.rows.is_empty() {
            self.rows_of(self.focus_row.into_iter().collect())
        } else {
            s
        }
    }

    /// Selects every song row.
    pub fn select_all(&mut self) {
        self.sel = (0..self.data.rows.len())
            .map(|i| self.selectable(i))
            .collect();
    }

    fn can_reorder(&self) -> bool {
        self.data.kind == ListKind::Playlist
            && !self.data.sorted
            && self.sh.snap().view.search.is_empty()
    }

    fn click_select(&mut self, i: usize) {
        let m = wp_ui::window::modifiers();
        let (ctrl, shift) = (m.ctrl, m.shift);
        let n = self.data.rows.len();
        self.sel.resize(n, false);
        if shift {
            let a = self.anchor.unwrap_or(i);
            if !ctrl {
                self.sel = vec![false; n];
            }
            for j in a.min(i)..=a.max(i) {
                if self.selectable(j) {
                    self.sel[j] = true;
                }
            }
        } else if ctrl {
            self.sel[i] = !self.sel[i];
            self.anchor = Some(i);
        } else {
            self.select_only(i);
        }
        self.focus_row = Some(i);
    }

    fn step(&self, i: usize, dir: i32) -> Option<usize> {
        let mut j = i as i64;
        loop {
            j += dir as i64;
            if j < 0 || j as usize >= self.data.rows.len() {
                return None;
            }
            if self.selectable(j as usize) {
                return Some(j as usize);
            }
        }
    }

    fn insertion_at(&self, y: f32) -> usize {
        let n = self.data.rows.len();
        match self.row_at(y) {
            Some(i) => {
                let r = self.row_rect(i);
                if is_header(&self.data.rows[i]) {
                    // Before a group header, or after it when below its middle.
                    if y < r.cy() {
                        i
                    } else {
                        i + 1
                    }
                } else if y < r.cy() {
                    i
                } else {
                    i + 1
                }
            }
            None if y < self.base.rect.t => 0,
            None => n,
        }
    }

    fn album_button(&self, i: usize) -> Rect {
        let r = self.row_rect(i);
        let text = draw::text_w(play_label(), &TextStyle::role(Font::Row)).ceil();
        let w = 1.0 + PLAY_TEXT + text + 8.0;
        Rect::xywh(r.r - 8.0 - w, (r.cy() - 12.0).round(), w, 24.0)
    }

    // ---- painting ----

    fn paint_row(&self, p: &mut Painter, i: usize, r: Rect) {
        let t = p.theme;
        let row = &self.data.rows[i];
        let playing = self.data.playing == Some(i);
        let st = RowState {
            alt: self.alt.get(i).copied().unwrap_or(false),
            hover: self.hover == Some(i) && self.drop_at.is_none(),
            selected: self.sel.get(i).copied().unwrap_or(false),
            focused: self.base.focused && self.base.show_focus && self.focus_row == Some(i),
            playing,
        };
        let drop = t.c(C::TextDrop);
        let after_row = i > 0 && !is_header(&self.data.rows[i - 1]);
        match row {
            Row::Group {
                title,
                artist,
                year,
                cover,
            } => {
                skin::group_header(p, r, after_row);
                let top = if after_row { r.t + 1.0 } else { r.t };
                let inner = Rect::new(r.l, top, r.r, r.b - 1.0);
                let cov = Rect::xywh(r.l + 8.0, (inner.cy() - 11.0).round(), 22.0, 22.0);
                draw::cover(p, &self.sh, *cover, cov, self.scale, Frame::Flat);
                let bold = TextStyle::role(Font::GroupTitle);
                let tw = draw::text_w(title, &bold).min(170.0 + self.stretch());
                let ty = (inner.cy() - 8.0).round();
                p.text_drop(
                    title,
                    Rect::new(r.l + 38.0, ty, r.l + 38.0 + tw + 1.0, ty + 16.0),
                    &bold,
                    t.c(C::GroupTitle),
                    drop,
                );
                let meta = match (artist.is_empty(), *year > 0) {
                    (_, false) => artist.clone(),
                    (true, true) => year.to_string(),
                    (false, true) => format!("{artist} · {year}"),
                };
                p.text_drop(
                    &meta,
                    Rect::new(r.l + 38.0 + tw + 6.0, ty + 0.5, r.r - 8.0, ty + 16.5),
                    &TextStyle::role(Font::GroupMeta),
                    t.c(C::GroupMeta),
                    drop,
                );
            }
            Row::Day { label, count } => {
                skin::group_header(p, r, after_row);
                let top = if after_row { r.t + 1.0 } else { r.t };
                let cy = (top + r.b - 1.0) / 2.0;
                let bold = TextStyle::role(Font::GroupTitle);
                let w = draw::text_w(label, &bold);
                p.text_drop(
                    label,
                    Rect::new(r.l + 8.0, cy - 8.0, r.l + 8.0 + w + 1.0, cy + 8.0),
                    &bold,
                    t.c(C::DayHeadText),
                    drop,
                );
                let n = format!("· {}", text::songs(*count));
                p.text_drop(
                    &n,
                    Rect::new(r.l + 8.0 + w + 6.0, cy - 7.5, r.r - 70.0, cy + 8.5),
                    &TextStyle::role(Font::GroupMeta),
                    t.c(C::GroupMeta),
                    drop,
                );
                p.text_drop(
                    tr("played at", "播放时间"),
                    Rect::new(r.r - 90.0, cy - 7.5, r.r - 8.0, cy + 8.5),
                    &TextStyle::new(10.5).right().no_ellipsis(),
                    t.c(C::PlayedAt),
                    drop,
                );
            }
            Row::Album {
                title,
                artist,
                year,
                songs,
                cover,
            } => {
                let col = skin::row(p, r, st);
                let cov = Rect::xywh(r.l + 8.0, r.t + 4.0, 36.0, 36.0);
                draw::cover(p, &self.sh, *cover, cov, self.scale, Frame::Flat);
                let right = if st.hover {
                    let b = self.album_button(i);
                    let s = match (self.hover_btn, self.base.pressed) {
                        (true, true) => State::Pressed,
                        (true, false) => State::Hover,
                        _ => State::Normal,
                    };
                    play_button(p, b, s);
                    b.l - 6.0
                } else {
                    let s = text::songs(*songs);
                    let st2 = TextStyle::role(Font::AlbumMeta).right().no_ellipsis();
                    let w = draw::text_w(&s, &st2);
                    p.text_drop(
                        &s,
                        Rect::new(r.r - 8.0 - w - 2.0, r.t + 1.0, r.r - 8.0, r.b - 1.0),
                        &st2,
                        if st.selected {
                            col.text2
                        } else {
                            t.c(C::Text3)
                        },
                        col.drop,
                    );
                    r.r - 8.0 - w - 8.0
                };
                let mut x = r.l + 53.0;
                // No artist and no year (loose files): the title alone,
                // centred on the cover.
                let alone = artist.is_empty() && *year == 0;
                let ty = if alone { r.t + 14.0 } else { r.t + 6.5 };
                let tcol = if st.selected {
                    col.text
                } else if playing {
                    t.c(C::PlayingText)
                } else {
                    t.c(C::Text)
                };
                if playing {
                    icons::draw(
                        p,
                        Icon::PlayingMark,
                        Rect::xywh(x, (ty + 2.0).round(), 12.0, 12.0),
                        tcol,
                    );
                    x += 16.0;
                }
                p.text_drop(
                    title,
                    Rect::new(x, ty, right, ty + 16.0),
                    &TextStyle::role(Font::AlbumTitle),
                    tcol,
                    col.drop,
                );
                let meta = match (artist.is_empty(), *year > 0) {
                    (_, false) => artist.clone(),
                    (true, true) => year.to_string(),
                    (false, true) => format!("{artist} · {year}"),
                };
                p.text_drop(
                    &meta,
                    Rect::new(r.l + 53.0, ty + 16.0, right, ty + 31.0),
                    &TextStyle::role(Font::AlbumMeta),
                    if st.selected {
                        col.text2
                    } else {
                        t.c(C::Text2)
                    },
                    col.drop,
                );
            }
            Row::Track {
                number,
                title,
                artist,
                seconds,
                cover,
                quality,
                played_at,
                plays,
            } => {
                let col = skin::row(p, r, st);
                let art = self.data.plain
                    || matches!(self.data.kind, ListKind::Songs | ListKind::History);
                let ty = r.t + 1.0;
                let first = Rect::new(r.l + 8.0, ty, r.l + 30.0, ty + 20.0);
                if playing {
                    let mark = if st.selected {
                        t.c(C::RowSelText)
                    } else {
                        t.c(C::PlayingText)
                    };
                    icons::draw(p, Icon::PlayingMark, first.centered(12.0, 12.0), mark);
                } else if st.hover && !st.selected {
                    icons::draw(
                        p,
                        Icon::RowPlay,
                        first.centered(10.0, 10.0),
                        draw::accent(p),
                    );
                } else if art {
                    let c = Rect::xywh(r.l + 11.0, (r.cy() - 8.0).round(), 16.0, 16.0);
                    draw::cover(p, &self.sh, *cover, c, self.scale, Frame::Flat);
                } else {
                    let s = TextStyle::role(Font::RowNumber).center().no_ellipsis();
                    p.text_drop(&number.to_string(), first, &s, col.text2, col.drop);
                }
                let fs = if playing {
                    draw::alt(Font::Row)
                } else {
                    TextStyle::role(Font::Row)
                };
                // Songs / History: the artist column, wider in a wider list.
                let artist_l = r.r - 44.0 - metrics::artist_column(self.stretch());
                let title_r = if art { artist_l - 8.0 } else { r.r - 44.0 };
                let title_l = r.l + 38.0;
                // The badge right after the title, which is cut to leave it
                // its room.
                let bw = draw::badge_w(*quality);
                let mut title_end = (title_r - bw).max(title_l);
                let tw = draw::text_w(title, &fs).ceil();
                // History: how often that day, after that.
                if *plays > 1 {
                    let s = text::plays(*plays);
                    let st2 = TextStyle::role(Font::AlbumMeta).no_ellipsis();
                    let w = draw::text_w(&s, &st2).ceil() + 1.0;
                    title_end = (title_end - w - 6.0).max(title_l);
                    let x = (title_l + tw).min(title_end) + bw + 6.0;
                    p.text_drop(
                        &s,
                        Rect::new(x, ty, x + w, ty + 20.0),
                        &st2,
                        if st.selected {
                            t.c(C::RowSelText2)
                        } else {
                            t.c(C::Text3)
                        },
                        col.drop,
                    );
                }
                p.text_drop(
                    title,
                    Rect::new(title_l, ty, title_end, ty + 20.0),
                    &fs,
                    col.text,
                    col.drop,
                );
                let one = st.selected.then(|| t.c(C::RowSelText));
                draw::badge(p, *quality, (title_l + tw).min(title_end), ty + 10.0, one);
                if art {
                    p.text_drop(
                        artist,
                        Rect::new(artist_l, ty, r.r - 44.0, ty + 20.0),
                        &TextStyle::role(Font::AlbumMeta),
                        if st.selected {
                            t.c(C::RowSelText2)
                        } else {
                            t.c(C::Text2)
                        },
                        col.drop,
                    );
                }
                let ts = TextStyle::role(Font::RowTime).right().no_ellipsis();
                let (time, tcol) = if self.data.kind == ListKind::History {
                    if playing {
                        (tr("now", "正在播放").to_string(), col.time)
                    } else {
                        (
                            played_at.clone(),
                            if st.selected {
                                col.time
                            } else {
                                t.c(C::PlayedAt)
                            },
                        )
                    }
                } else if *seconds > 0 {
                    (text::duration(*seconds as u64), col.time)
                } else {
                    (String::new(), col.time)
                };
                p.text_drop(
                    &time,
                    Rect::new(r.r - 52.0, ty, r.r - 8.0, ty + 20.0),
                    &ts,
                    tcol,
                    col.drop,
                );
            }
        }
    }
}

impl Widget for List {
    fn base(&self) -> &WidgetBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut WidgetBase {
        &mut self.base
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn paint(&self, p: &mut Painter) {
        let t = p.theme;
        let lr = self.list_rect();
        p.fill_rect(lr, t.c(C::ListBg));
        p.push_clip(lr);
        let clip = p.clip().intersect(&lr);
        let n = self.data.rows.len();
        if n == 0 {
            if !self.empty_text.is_empty() {
                p.text(
                    &self.empty_text,
                    Rect::new(lr.l + 8.0, lr.t + 20.0, lr.r - 8.0, lr.t + 40.0),
                    &TextStyle::role(Font::Row).center(),
                    t.c(C::Text3),
                );
            }
        } else {
            let first_y = clip.t - lr.t + self.scroll;
            let mut i = self
                .tops
                .partition_point(|&t| t <= first_y)
                .saturating_sub(1);
            while i < n {
                let r = self.row_rect(i);
                if r.t >= clip.b {
                    break;
                }
                self.paint_row(p, i, r);
                i += 1;
            }
            if let Some(at) = self.drop_at {
                let y = if at < n {
                    self.row_rect(at).t
                } else {
                    self.row_rect(n - 1).b
                };
                let y = y.clamp(lr.t + 1.0, lr.b - 1.0);
                let c = draw::accent(p);
                p.fill_rect(Rect::new(lr.l + 6.0, y - 1.0, lr.r - 6.0, y + 1.0), c);
                p.fill_rect(Rect::new(lr.l + 4.0, y - 3.0, lr.l + 6.0, y + 3.0), c);
                p.fill_rect(Rect::new(lr.r - 6.0, y - 3.0, lr.r - 4.0, y + 3.0), c);
            }
        }
        p.pop_clip();
        let sr = self.sb_rect();
        if !sr.is_empty() {
            skin::scrollbar(p, sr, self.sb.thumb(sr), self.sb.hover, self.sb.pressed);
        }
    }

    fn mouse_move(&mut self, cx: &mut Cx, x: f32, y: f32) {
        if self.sb_captured {
            if self.sb.pressed == Some(SbPart::Thumb) {
                let pos = self.sb.drag(self.sb_rect(), y);
                if self.set_scroll(pos) {
                    cx.invalidate();
                }
            }
            return;
        }
        if let Some(pr) = &self.press {
            if self.base.pressed
                && (self.drop_at.is_some() || (y - pr.y).abs() > 4.0)
                && self.can_reorder()
            {
                // Drag reorder; scroll at the edges.
                let lr = self.list_rect();
                if y < lr.t + 10.0 {
                    self.set_scroll(self.scroll - ROW);
                } else if y > lr.b - 10.0 {
                    self.set_scroll(self.scroll + ROW);
                }
                let at = self.insertion_at(y.clamp(lr.t, lr.b - 1.0));
                if self.drop_at != Some(at) {
                    self.drop_at = Some(at);
                }
                cx.invalidate();
                return;
            }
        }
        let in_sb = self.sb_rect().contains(x, y);
        let sbh = if in_sb {
            self.sb.part_at(self.sb_rect(), y)
        } else {
            None
        };
        let h = if in_sb {
            None
        } else {
            self.row_at(y).filter(|&i| self.selectable(i))
        };
        let btn = h.is_some_and(|i| {
            matches!(self.data.rows[i], Row::Album { .. })
                && self.album_button(i).inflate(1.0, 1.0).contains(x, y)
        });
        if h != self.hover || sbh != self.sb.hover || btn != self.hover_btn {
            if btn != self.hover_btn {
                cx.tooltip_changed();
            }
            self.hover = h;
            self.hover_btn = btn;
            self.sb.hover = sbh;
            cx.invalidate();
        }
    }

    fn tooltip(&self) -> Option<String> {
        self.hover_btn
            .then(|| tr("Play this album", "播放这张专辑").to_owned())
    }

    fn mouse_leave(&mut self, cx: &mut Cx) {
        if self.hover.take().is_some() || self.sb.hover.take().is_some() {
            cx.invalidate();
        }
        self.hover_btn = false;
    }

    fn mouse_down(&mut self, cx: &mut Cx, x: f32, y: f32) {
        if self.sb_rect().contains(x, y) {
            self.sb_captured = true;
            let pos = self.sb.press(self.sb_rect(), y);
            self.set_scroll(pos);
            cx.invalidate();
            return;
        }
        cx.emit(EventKind::Custom(0));
        self.out.push(ListOut::Clicked);
        let Some(i) = self.row_at(y).filter(|&i| self.selectable(i)) else {
            return;
        };
        if matches!(self.data.rows[i], Row::Album { .. }) {
            self.select_only(i);
            cx.invalidate();
            return;
        }
        let was = self.sel.get(i).copied().unwrap_or(false);
        let keep = was && self.selection().rows.len() > 1;
        if !keep {
            self.click_select(i);
        }
        self.press = Some(Press { row: i, y, keep });
        cx.invalidate();
    }

    fn double_click(&mut self, cx: &mut Cx, x: f32, y: f32) {
        if self.sb_rect().contains(x, y) {
            return self.mouse_down(cx, x, y);
        }
        let Some(i) = self.row_at(y) else { return };
        match self.data.rows[i] {
            Row::Day { .. } => {}
            Row::Album { .. } => {}
            Row::Group { .. } => {
                self.out.push(ListOut::Play(self.rows_of(vec![i])));
                cx.emit(EventKind::Custom(0));
            }
            Row::Track { .. } => {
                self.select_only(i);
                self.out.push(ListOut::Play(self.rows_of(vec![i])));
                cx.emit(EventKind::Custom(0));
                cx.invalidate();
            }
        }
    }

    fn mouse_up(&mut self, cx: &mut Cx, x: f32, y: f32, _inside: bool) {
        if self.sb_captured {
            self.sb_captured = false;
            self.sb.pressed = None;
            cx.invalidate();
            return;
        }
        let press = self.press.take();
        if let Some(at) = self.drop_at.take() {
            let sel = self.selection();
            let first = sel.rows.first().copied().unwrap_or(0);
            let last = sel.rows.last().copied().unwrap_or(0);
            let contiguous = sel.rows.len() == last - first + 1;
            let noop = contiguous && at >= first && at <= last + 1;
            if !sel.rows.is_empty() && !noop {
                let titles: Vec<String> = sel
                    .rows
                    .iter()
                    .filter_map(|&i| match &self.data.rows[i] {
                        Row::Track { title, .. } => Some(title.clone()),
                        _ => None,
                    })
                    .collect();
                let before = sel.rows.iter().filter(|&&i| i < at).count();
                self.reselect = Some((titles, at.saturating_sub(before)));
                self.out.push(ListOut::Move(sel, at));
                cx.emit(EventKind::Custom(0));
            }
            cx.invalidate();
            return;
        }
        if let Some(pr) = press {
            if pr.keep {
                self.click_select(pr.row);
                cx.invalidate();
            }
            return;
        }
        // Album rows: the play button plays, elsewhere opens the album.
        if let Some(i) = self.row_at(y) {
            if matches!(self.data.rows[i], Row::Album { .. }) && self.base.hovered {
                let rows = self.rows_of(vec![i]);
                if self.album_button(i).inflate(1.0, 1.0).contains(x, y) {
                    self.out.push(ListOut::Play(rows));
                } else {
                    self.out.push(ListOut::OpenAlbum(rows));
                }
                cx.emit(EventKind::Custom(0));
            }
        }
    }

    fn capture_lost(&mut self, cx: &mut Cx) {
        self.sb_captured = false;
        self.sb.pressed = None;
        self.press = None;
        self.drop_at = None;
        cx.invalidate();
    }

    fn wheel(&mut self, cx: &mut Cx, notches: f32) -> bool {
        if self.set_scroll(self.scroll - notches * 3.0 * ROW) {
            cx.invalidate();
        }
        true
    }

    fn key(&mut self, cx: &mut Cx, k: Key) -> bool {
        let n = self.data.rows.len();
        if n == 0 || k.alt {
            return false;
        }
        let cur = self.focus_row;
        let page_rows = (self.base.rect.h() / ROW).floor().max(1.0) as i32;
        let next = if k.vk == VK_DOWN {
            match cur {
                None => (0..n).find(|&i| self.selectable(i)),
                Some(c) => self.step(c, 1).or(Some(c)),
            }
        } else if k.vk == VK_UP {
            match cur {
                None => (0..n).find(|&i| self.selectable(i)),
                Some(c) => self.step(c, -1).or(Some(c)),
            }
        } else if k.vk == VK_HOME {
            (0..n).find(|&i| self.selectable(i))
        } else if k.vk == VK_END {
            (0..n).rev().find(|&i| self.selectable(i))
        } else if k.vk == VK_NEXT || k.vk == VK_PRIOR {
            let dir = if k.vk == VK_NEXT { 1 } else { -1 };
            let mut c = cur.unwrap_or(0);
            for _ in 0..page_rows {
                match self.step(c, dir) {
                    Some(j) => c = j,
                    None => break,
                }
            }
            Some(c)
        } else if k.vk == VK_RETURN {
            let rows = self.focus_or_selection();
            if rows.rows.is_empty() {
                return false;
            }
            if self.data.kind == ListKind::Albums {
                self.out.push(ListOut::OpenAlbum(rows));
            } else {
                self.out.push(ListOut::Play(rows));
            }
            cx.emit(EventKind::Custom(0));
            return true;
        } else if k.vk == VK_DELETE {
            let rows = self.focus_or_selection();
            if rows.rows.is_empty() {
                return false;
            }
            self.out.push(ListOut::Delete(rows));
            cx.emit(EventKind::Custom(0));
            return true;
        } else if k.ctrl && k.vk == u16::from(b'A') {
            self.select_all();
            cx.invalidate();
            return true;
        } else {
            return false;
        };
        if let Some(i) = next {
            if k.shift {
                let a = self.anchor.unwrap_or(i);
                self.sel = vec![false; n];
                for j in a.min(i)..=a.max(i) {
                    if self.selectable(j) {
                        self.sel[j] = true;
                    }
                }
                self.focus_row = Some(i);
            } else if k.ctrl {
                self.focus_row = Some(i);
            } else {
                self.select_only(i);
            }
            self.ensure_visible(i);
            cx.invalidate();
        }
        true
    }

    fn focusable(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::super::fake::FakeModel;
    use super::super::screens::Snap;
    use super::*;

    #[test]
    fn the_scroll_bar_is_there_only_if_the_rows_need_it() {
        let model = Rc::new(RefCell::new(FakeModel::new()));
        let snap = Rc::new(Snap::read(&*model.borrow()));
        let mut l = List::new(Shared::new(model, snap), Rect::new(0.0, 0.0, 200.0, 100.0));
        for (n, bar) in [(2, 0.0), (3, SCROLL_W)] {
            let album = Row::Album {
                title: "A".into(),
                artist: "B".into(),
                year: 0,
                songs: 1,
                cover: CoverId::NONE,
            };
            l.set_data(Rc::new(ListData {
                kind: ListKind::Albums,
                rows: vec![album; n],
                ..ListData::default()
            }));
            assert_eq!((l.list_rect().r, l.sb_rect().w()), (200.0 - bar, bar));
        }
    }

    #[test]
    fn the_play_button_of_an_album_has_room_for_its_word() {
        let model = Rc::new(RefCell::new(FakeModel::new()));
        let snap = Rc::new(Snap::read(&*model.borrow()));
        let mut l = List::new(Shared::new(model, snap), Rect::new(0.0, 0.0, 338.0, 368.0));
        let album = Row::Album {
            title: "A".into(),
            artist: "B".into(),
            year: 0,
            songs: 1,
            cover: CoverId::NONE,
        };
        l.set_data(Rc::new(ListData {
            kind: ListKind::Albums,
            rows: vec![album],
            ..ListData::default()
        }));
        let (row, b) = (l.row_rect(0), l.album_button(0));
        let word = draw::text_w(play_label(), &TextStyle::role(Font::Row));
        assert!(b.w() - 2.0 >= PLAY_TEXT + word + 4.0, "{b:?}");
        assert!(b.r < row.r && b.t > row.t && b.b < row.b, "{b:?}");
        // It leaves the names most of the row.
        assert!(b.w() < 80.0, "{b:?}");
    }

    #[test]
    fn a_selected_history_line_that_moved_is_not_swapped_for_another() {
        let model = Rc::new(RefCell::new(FakeModel::new()));
        let snap = Rc::new(Snap::read(&*model.borrow()));
        let mut l = List::new(Shared::new(model, snap), Rect::new(0.0, 0.0, 338.0, 368.0));
        let line = |title: &str, at: &str, plays| Row::Track {
            number: 0,
            title: title.into(),
            artist: "Artist".into(),
            seconds: 100,
            cover: CoverId::NONE,
            quality: None,
            played_at: at.into(),
            plays,
        };
        fn set(l: &mut List, lines: [Row; 3]) -> Vec<usize> {
            let mut rows = vec![Row::Day {
                label: "Today".into(),
                count: 3,
            }];
            rows.extend(lines);
            l.set_data(Rc::new(ListData {
                kind: ListKind::History,
                rows,
                ..ListData::default()
            }));
            l.selection().rows
        }
        let c = || line("C", "10:00", 1);
        assert!(set(&mut l, [line("A", "now", 1), line("B", "11:00", 1), c()]).is_empty());
        l.select(&[2, 3]);
        // One more play of the song on top: the others are where they were.
        assert_eq!(
            set(&mut l, [line("A", "now", 2), line("B", "11:00", 1), c()]),
            [2, 3]
        );
        // B starts again: A is now where B was.
        assert!(set(&mut l, [line("B", "now", 2), line("A", "12:00", 2), c()]).is_empty());
        assert!(l.focus_or_selection().rows.is_empty());
        // Nor is the line the keys are at, with nothing selected.
        l.focus_row = Some(2);
        set(&mut l, [line("A", "now", 3), line("B", "12:01", 2), c()]);
        assert!(l.focus_or_selection().rows.is_empty());
        // Albums in another order.
        let album = |title: &str, year| Row::Album {
            title: title.into(),
            artist: "Artist".into(),
            year,
            songs: 9,
            cover: CoverId::NONE,
        };
        let (a, b) = (|| album("A", 2001), || album("B", 2009));
        set(&mut l, [a(), b(), album("C", 2005)]);
        l.select(&[2]);
        assert_eq!(set(&mut l, [a(), b(), album("D", 2005)]), [2]);
        assert!(set(&mut l, [b(), a(), album("D", 2005)]).is_empty());
    }
}
