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
use wp_ui::icons::{self, Icon, Transport};
use wp_ui::paint::Painter;
use wp_ui::skin::{self, RowState, SbPart, State};
use wp_ui::theme::{Font, Rgba, C, G};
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
    /// Side list: show this playlist (0: make a new one).
    Playlist(u64),
    /// Drag reorder: move rows before row `to`.
    Move(Rows, usize),
    /// Delete key on the selection.
    Delete(Rows),
    /// The user clicked a row (the window gives the list focus).
    Clicked,
}

const SCROLL_W: f32 = skin::SB_WIDTH;
const ROW: f32 = 22.0;
/// A playlist of the side list.
const SIDE_ROW: f32 = 26.0;
/// An album (or an artist), and one in the side list.
const ALBUM_ROW: f32 = 44.0;
const SIDE_ALBUM_ROW: f32 = 48.0;
/// About the size of a cover's place where the side list shows only those.
const COVER_CELL: f32 = 75.0;
/// The slim scroll bar over the right edge of the side list: where it takes
/// the mouse, and its thumb.
const SLIM_W: f32 = 10.0;
const SLIM_THUMB: f32 = 5.0;

/// Scroll bar state (track, arrows, thumb drag).
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Sb {
    pub total: f32,
    pub page: f32,
    pub pos: f32,
    pub hover: Option<SbPart>,
    pub pressed: Option<SbPart>,
    grab: f32,
    /// Only a thin thumb: no arrows.
    slim: bool,
}

impl Sb {
    fn arrow(&self) -> f32 {
        if self.slim {
            0.0
        } else {
            skin::SB_ARROW
        }
    }

    fn max(&self) -> f32 {
        (self.total - self.page).max(0.0)
    }

    pub fn thumb(&self, r: Rect) -> Option<Rect> {
        // (That one leaves room for the arrows.)
        let out = skin::SB_ARROW - self.arrow();
        let r = Rect::new(r.l, r.t - out, r.r, r.b + out);
        skin::scroll_thumb(r, self.total, self.page, self.pos)
    }

    pub fn part_at(&self, r: Rect, y: f32) -> Option<SbPart> {
        if y < r.t + self.arrow() {
            Some(SbPart::Up)
        } else if y >= r.b - self.arrow() {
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
        let track_t = r.t + self.arrow() + 1.0;
        let track_h = (r.h() - 2.0 * self.arrow() - 2.0 - th.h()).max(1.0);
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
    /// It is the side list: the row that is shown beside it is the one
    /// selected, and the keys show another.
    pub side: bool,
    /// The mouse is over it (the side list shows its scroll bar then).
    near: bool,
    /// Covers side by side: how many (1: rows).
    cols: usize,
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
            side: false,
            near: false,
            cols: 1,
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
        let shown_changed = d.shown != self.data.shown || d.rows.len() != self.data.rows.len();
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
        if self.side {
            self.select_shown();
            if let Some(i) = self.data.shown.filter(|_| shown_changed || kind_changed) {
                self.ensure_visible(i);
            }
        }
    }

    /// Side list: selects the row that is shown.
    fn select_shown(&mut self) {
        match self.data.shown {
            Some(i) => self.select_only(i),
            None => self.sel = vec![false; self.data.rows.len()],
        }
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
        self.cols = 1;
        if self.grid() {
            let w = self.base.rect.w();
            self.cols = (w / COVER_CELL).round().max(1.0) as usize;
            let h = (w / self.cols as f32).round().max(1.0);
            let n = rows.len();
            let lines = (0..n).map(|i| (i / self.cols) as f32 * h);
            self.tops.extend(lines);
            self.tops.push(n.div_ceil(self.cols) as f32 * h);
            self.sel.resize(n, false);
            return;
        }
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
                Row::Album { .. } if self.side => SIDE_ALBUM_ROW,
                Row::Album { .. } => ALBUM_ROW,
                Row::Playlist(_) => SIDE_ROW,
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

    /// The albums of the side list are covers, without names.
    fn grid(&self) -> bool {
        self.side && self.data.kind == ListKind::Albums
    }

    /// Top and bottom of row `i` in the content.
    fn span(&self, i: usize) -> (f32, f32) {
        // (Covers in one line have the same top.)
        let next = (i - i % self.cols + self.cols).min(self.data.rows.len());
        (self.tops[i], self.tops[next])
    }

    fn content_h(&self) -> f32 {
        self.tops.last().copied().unwrap_or(0.0)
    }

    /// The rows do not all fit: there is a scroll bar.
    fn scrolls(&self) -> bool {
        self.content_h() > self.base.rect.h()
    }

    /// Width of the scroll bar.
    fn sb_w(&self) -> f32 {
        match (self.scrolls(), self.side) {
            (false, _) => 0.0,
            (true, false) => SCROLL_W,
            (true, true) => SLIM_W,
        }
    }

    fn list_rect(&self) -> Rect {
        let r = self.base.rect;
        // (The slim one is over the rows.)
        let bar = if self.side { 0.0 } else { self.sb_w() };
        Rect::new(r.l, r.t, r.r - bar, r.b)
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
        if self.grid() {
            // (The covers are as large as the width lets them.)
            self.relayout();
        }
        let page = self.base.rect.h();
        self.scroll = self.scroll.clamp(0.0, (self.content_h() - page).max(0.0));
        self.sb.slim = self.side;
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
        let (t, b) = self.span(i);
        let mid = (t + b) / 2.0;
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
        let (t, b) = self.span(i);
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

    /// The row at a client point (`x` matters for covers side by side).
    pub fn row_at(&self, x: f32, y: f32) -> Option<usize> {
        let cy = y - self.base.rect.t + self.scroll;
        if cy < 0.0 || cy >= self.content_h() {
            return None;
        }
        let i = self.tops.partition_point(|&t| t <= cy).checked_sub(1)?;
        let n = self.data.rows.len();
        if self.cols == 1 {
            return Some(i).filter(|&i| i < n);
        }
        let first = i.min(n - 1) / self.cols * self.cols;
        (first..n.min(first + self.cols)).find(|&i| {
            let r = self.row_rect(i);
            x >= r.l && x < r.r
        })
    }

    fn row_rect(&self, i: usize) -> Rect {
        let lr = self.list_rect();
        let (t, b) = self.span(i);
        let top = lr.t + t - self.scroll;
        let x = |col: usize| lr.l + (lr.w() * col as f32 / self.cols as f32).round();
        let col = i % self.cols;
        Rect::new(x(col), top, x(col + 1), top + b - t)
    }

    fn selectable(&self, i: usize) -> bool {
        let row = self.data.rows.get(i);
        row.is_some_and(|r| !is_header(r) && !matches!(r, Row::Playlist(e) if e.id == 0))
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
        let i = self.row_at(self.base.rect.l, y)?;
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
        match self.row_at(self.base.rect.l, y) {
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
        if self.grid() {
            // In the corner of the cover.
            return Rect::xywh(r.r - 32.0, r.b - 32.0, 24.0, 24.0);
        }
        // (Clear of the slim scroll bar.)
        let right = if self.side { SLIM_W + 2.0 } else { 8.0 };
        Rect::xywh(r.r - right - 24.0, (r.cy() - 12.0).round(), 24.0, 24.0)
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
                // (A narrow list: the artist gets what the title can spare.)
                let most = (170.0 + self.stretch()).min(r.w() - 38.0 - 60.0);
                let tw = draw::text_w(title, &bold).min(most);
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
            } if self.grid() => {
                skin::row(p, r, st);
                // (Square, whatever the cell rounds to.)
                let size = (r.w().min(r.h()) - 10.0).max(8.0);
                let cov = r.centered(size, size);
                let cov = Rect::xywh(cov.l.round(), cov.t.round(), size, size);
                draw::cover(p, &self.sh, *cover, cov, self.scale, Frame::Flat);
                if self.sh.no_cover(*cover) {
                    // Nothing to know it by: its name.
                    p.fill_rect(cov, t.g(G::GroupHead));
                    p.push_clip(cov);
                    p.text(
                        title,
                        cov.inset(4.0),
                        &TextStyle::role(Font::AlbumMeta).center().wrapping(),
                        t.c(C::Text),
                    );
                    p.pop_clip();
                }
                if playing {
                    let b = Rect::xywh(cov.l + 3.0, cov.b - 19.0, 16.0, 16.0);
                    p.fill_round(b, 3.0, Rgba::rgb8(0, 0, 0, 0.6));
                    icons::draw(p, Icon::PlayingMark, b.centered(12.0, 12.0), Rgba::WHITE);
                }
                if st.hover {
                    let b = self.album_button(i);
                    let s = match (self.hover_btn, self.base.pressed) {
                        (true, true) => State::Pressed,
                        (true, false) => State::Hover,
                        _ => State::Normal,
                    };
                    skin::round_button(p, b, s, true, Transport::Play, 10.0);
                }
            }
            Row::Album {
                title,
                artist,
                year,
                songs,
                cover,
            } => {
                let col = skin::row(p, r, st);
                let mid = (r.h() - ALBUM_ROW) / 2.0;
                let cov = Rect::xywh(r.l + 8.0, r.t + mid + 4.0, 36.0, 36.0);
                draw::cover(p, &self.sh, *cover, cov, self.scale, Frame::Flat);
                let right = if st.hover {
                    let b = self.album_button(i);
                    let s = if self.hover_btn {
                        if self.base.pressed {
                            State::Pressed
                        } else {
                            State::Hover
                        }
                    } else {
                        State::Normal
                    };
                    skin::round_button(p, b, s, true, Transport::Play, 10.0);
                    b.l - 6.0
                } else if self.side {
                    r.r - 6.0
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
                let ty = r.t + mid + if alone { 14.0 } else { 6.5 };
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
            Row::Playlist(e) => {
                let col = skin::row(p, r, st);
                let new = e.id == 0;
                let icon = if new { Icon::Plus } else { Icon::Playlist };
                let side = if new { 12.0 } else { 14.0 };
                let at = Rect::xywh(r.l + 8.0, (r.cy() - side / 2.0).round(), side, side);
                icons::draw(p, icon, at, col.text);
                let mut right = r.r - 8.0;
                if !new && r.w() >= 140.0 {
                    let n = text::count(e.songs);
                    let meta = TextStyle::role(Font::AlbumMeta).right().no_ellipsis();
                    let w = draw::text_w(&n, &meta).ceil() + 1.0;
                    let at = Rect::new(right - w, r.t, right, r.b - 1.0);
                    p.text_drop(&n, at, &meta, col.text2, col.drop);
                    right -= w + 6.0;
                }
                if e.playing {
                    let at = Rect::xywh(right - 10.0, (r.cy() - 6.0).round(), 10.0, 12.0);
                    let c = if st.selected {
                        col.text
                    } else {
                        t.c(C::PlayingText)
                    };
                    icons::draw(p, Icon::NoteMark, at, c);
                    right -= 14.0;
                }
                p.text_drop(
                    &e.name,
                    Rect::new(r.l + 28.0, r.t, right, r.b - 1.0),
                    &TextStyle::role(Font::Row),
                    if new && !st.selected {
                        t.c(C::Text2)
                    } else {
                        col.text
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
                let by = art && self.base.rect.w() >= metrics::ARTIST_LIST_W;
                let title_r = if by { artist_l - 8.0 } else { r.r - 44.0 };
                let title_l = r.l + 38.0;
                let mut title_end = title_r;
                // History: how often that day, right after the title, which
                // is cut to leave it its room.
                if *plays > 1 {
                    let s = text::plays(*plays);
                    let st2 = TextStyle::role(Font::AlbumMeta).no_ellipsis();
                    let w = draw::text_w(&s, &st2).ceil() + 1.0;
                    title_end = (title_r - w - 6.0).max(title_l);
                    let x = (title_l + draw::text_w(title, &fs).ceil() + 6.0).min(title_end + 6.0);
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
                if by {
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
            i -= i % self.cols;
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
        if self.side {
            let held = self.sb.pressed.is_some();
            if let (true, Some(th)) = (self.near || held, self.sb.thumb(sr)) {
                let th = Rect::new(th.r - 2.0 - SLIM_THUMB, th.t, th.r - 2.0, th.b);
                let on = held || self.sb.hover == Some(SbPart::Thumb);
                // (Edged, so that it shows on a selected row too.)
                let edge = th.inflate(1.0, 1.0);
                p.fill_round(edge, 3.5, t.c(C::ListBg).fade(0.7));
                let c = t.c(C::Text2).fade(if on { 1.0 } else { 0.6 });
                p.fill_round(th, SLIM_THUMB / 2.0, c);
            }
        } else if !sr.is_empty() {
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
            self.row_at(x, y).filter(|&i| self.selectable(i))
        };
        let btn = h.is_some_and(|i| {
            matches!(self.data.rows[i], Row::Album { .. })
                && self.album_button(i).inflate(1.0, 1.0).contains(x, y)
        });
        let came = !std::mem::replace(&mut self.near, true) && self.side;
        if came || h != self.hover || sbh != self.sb.hover || btn != self.hover_btn {
            if btn != self.hover_btn || (self.grid() && h != self.hover) {
                cx.tooltip_changed();
            }
            self.hover = h;
            self.hover_btn = btn;
            self.sb.hover = sbh;
            cx.invalidate();
        }
    }

    fn tooltip(&self) -> Option<String> {
        // The round button on a hovered album row.
        let tip = match self.data.kind {
            ListKind::Artists => tr("Play all songs", "播放全部歌曲"),
            _ => tr("Play this album", "播放这张专辑"),
        };
        if self.hover_btn {
            return Some(tip.to_owned());
        }
        // A cover: whose it is.
        match self.data.rows.get(self.hover.filter(|_| self.grid())?)? {
            Row::Album {
                title,
                artist,
                year,
                ..
            } => {
                let year = (*year > 0).then(|| year.to_string()).unwrap_or_default();
                let parts = [title, artist, &year].map(String::as_str);
                let parts: Vec<_> = parts.into_iter().filter(|p| !p.is_empty()).collect();
                Some(parts.join(" · "))
            }
            _ => None,
        }
    }

    fn mouse_leave(&mut self, cx: &mut Cx) {
        let left = std::mem::take(&mut self.near) && self.side;
        let row = self.hover.take().is_some();
        if self.sb.hover.take().is_some() || row || left {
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
        let Some(i) = self.row_at(x, y).filter(|&i| self.selectable(i)) else {
            return;
        };
        if matches!(self.data.rows[i], Row::Album { .. } | Row::Playlist(_)) {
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
        let Some(i) = self.row_at(x, y) else { return };
        match self.data.rows[i] {
            Row::Day { .. } => {}
            Row::Album { .. } | Row::Playlist(_) => {}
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
        if let Some(i) = self.row_at(x, y) {
            if let (Row::Playlist(e), true) = (&self.data.rows[i], self.base.hovered) {
                self.out.push(ListOut::Playlist(e.id));
                cx.emit(EventKind::Custom(0));
            }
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
            if self.data.kind == ListKind::Playlists {
                return true;
            }
            if !self.side && matches!(self.data.kind, ListKind::Albums | ListKind::Artists) {
                self.out.push(ListOut::OpenAlbum(rows));
            } else {
                self.out.push(ListOut::Play(rows));
            }
            cx.emit(EventKind::Custom(0));
            return true;
        } else if self.side {
            // (Not for the songs selected in the other list.)
            return k.vk == VK_DELETE;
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
            if self.side {
                if self.data.shown != Some(i) {
                    self.select_only(i);
                    self.out.push(match &self.data.rows[i] {
                        Row::Playlist(e) => ListOut::Playlist(e.id),
                        _ => ListOut::OpenAlbum(self.rows_of(vec![i])),
                    });
                    cx.emit(EventKind::Custom(0));
                }
            } else if k.shift {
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

    #[test]
    fn the_side_list_marks_what_is_shown() {
        let model = Rc::new(RefCell::new(FakeModel::new()));
        let snap = Rc::new(Snap::read(&*model.borrow()));
        let mut l = List::new(Shared::new(model, snap), Rect::new(0.0, 0.0, 200.0, 52.0));
        l.side = true;
        let data = |n: u64, shown| {
            let row = |id| {
                Row::Playlist(SideEntry {
                    id,
                    name: format!("{id}"),
                    songs: 1,
                    playing: false,
                })
            };
            Rc::new(ListData {
                kind: ListKind::Playlists,
                rows: (1..=n).chain([0]).map(row).collect(),
                shown,
                ..ListData::default()
            })
        };
        l.set_data(data(5, Some(4)));
        assert_eq!(l.selection().rows, [4]);
        assert_eq!(l.row_top(4), Some(26.0), "scrolled to");
        // The user scrolls away; a refresh leaves it there.
        l.set_scroll_pos(0.0);
        l.set_data(data(5, Some(4)));
        assert_eq!((l.row_top(0), l.selection().rows), (Some(0.0), vec![4]));
        l.set_data(data(5, None));
        assert!(l.selection().rows.is_empty());
        // "New playlist…" is not a playlist.
        assert!(l.selectable(4) && !l.selectable(5));
        // The scroll bar is there only if the rows need it.
        assert_eq!((l.list_rect().r, l.sb_rect().w()), (200.0, SLIM_W));
        l.side = false;
        assert_eq!(l.list_rect().r, 200.0 - SCROLL_W);
        l.set_data(data(1, None));
        assert_eq!((l.list_rect().r, l.sb_rect().w()), (200.0, 0.0));
        assert!(!l.sb_rect().contains(199.0, 10.0));
    }

    #[test]
    fn the_albums_of_the_side_list_are_covers_side_by_side() {
        let model = Rc::new(RefCell::new(FakeModel::new()));
        let snap = Rc::new(Snap::read(&*model.borrow()));
        let mut l = List::new(Shared::new(model, snap), Rect::new(1.0, 0.0, 227.0, 100.0));
        l.side = true;
        let row = |i| Row::Album {
            title: format!("Album {i}"),
            artist: if i == 0 { String::new() } else { "Band".into() },
            year: 1990 + i,
            songs: 1,
            cover: CoverId::default(),
        };
        l.set_data(Rc::new(ListData {
            kind: ListKind::Albums,
            rows: (0..7).map(row).collect(),
            ..ListData::default()
        }));
        l.update_sb();
        assert_eq!((l.cols, l.content_h()), (3, 225.0));
        // Every cover is where a click finds it, also the one alone in its
        // line; there is nothing beside that one.
        for i in 0..7 {
            l.ensure_visible(i);
            let r = l.row_rect(i);
            assert!(r.t >= 0.0 && r.b <= 100.0, "{i} {r:?}");
            assert_eq!(l.row_at(r.cx(), r.cy()), Some(i));
            assert_eq!(l.row_at(r.l, r.t), Some(i));
        }
        let r = l.row_rect(6);
        assert_eq!(l.row_at(r.r + 5.0, r.cy()), None);
        // Under the mouse: its name.
        l.hover = Some(0);
        assert_eq!(l.tooltip().as_deref(), Some("Album 0 · 1990"));
        l.hover = Some(6);
        assert_eq!(l.tooltip().as_deref(), Some("Album 6 · Band · 1996"));
        // A narrower list has fewer side by side.
        l.base.rect.r = 150.0;
        l.update_sb();
        assert_eq!((l.cols, l.content_h()), (2, 4.0 * 75.0));
        l.set_data(Rc::new(ListData::default()));
        assert_eq!((l.cols, l.row_at(5.0, 5.0)), (1, None));
    }

    #[test]
    fn a_slim_scroll_bar_goes_to_both_ends() {
        let r = Rect::new(0.0, 0.0, SLIM_W, 200.0);
        let mut sb = Sb {
            total: 1000.0,
            page: 200.0,
            slim: true,
            ..Sb::default()
        };
        let th = sb.thumb(r).unwrap();
        assert_eq!((th.t, sb.part_at(r, 2.0)), (1.0, Some(SbPart::Thumb)));
        assert_eq!(sb.part_at(r, 199.0), Some(SbPart::Track));
        sb.press(r, 2.0);
        assert_eq!((sb.drag(r, -50.0), sb.drag(r, 400.0)), (0.0, 800.0));
        sb.pos = 800.0;
        assert_eq!(sb.thumb(r).unwrap().b, 199.0);
    }
}
