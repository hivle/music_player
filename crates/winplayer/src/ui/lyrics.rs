//! The Lyrics view: synced lines centred, the current line boxed with a
//! karaoke sweep and kept at about a third of the height by a smooth
//! auto-scroll; translations under each line; hover shows "▶ m:ss" and a
//! click seeks there; the wheel scrolls by hand (auto-scroll pauses 5 s).
//! Lyrics without times scroll a line at a time with the position in the
//! song, nothing highlighted (it is an estimate); a hand scroll shifts them
//! for good. Also the "No lyrics for this song" state.

use std::any::Any;
use std::rc::Rc;
use std::time::{Duration, Instant};

use wp_ui::geom::Rect;
use wp_ui::gfx::TextStyle;
use wp_ui::icons::{self, Icon};
use wp_ui::paint::Painter;
use wp_ui::skin;
use wp_ui::theme::{Font, Rgba, C, G};
use wp_ui::window::{Cx, EventKind, Widget, WidgetBase};

use super::draw;
use super::metrics;
use super::model::Lyrics;
use super::text::{self, tr};

const FIRST_TOP: f32 = 14.0;
const GAP: f32 = 6.0;
const ANCHOR: f32 = 114.0;

/// What the view shows.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Content {
    /// Lyrics.
    Lines(Rc<Lyrics>),
    /// The song has no lyrics: the file name looked for.
    None(String),
}

/// The Lyrics view widget. Emits `Custom(1)` when a line was clicked
/// ([`LyricsView::seek_to`]).
pub(super) struct LyricsView {
    pub base: WidgetBase,
    content: Content,
    pos: f64,
    /// Length of the song (s), for lyrics without times.
    duration: f64,
    /// Lyrics without times: the estimated line, and how far the user
    /// scrolled away from it.
    plain: usize,
    shift: f32,
    cur: Option<usize>,
    sung: f32,
    tops: Vec<f32>,
    scroll: f32,
    target: f32,
    manual_until: Option<Instant>,
    hover: Option<usize>,
    /// Set with `Custom(1)`: the time of the clicked line.
    pub seek_to: Option<f64>,
}

impl LyricsView {
    pub fn new(rect: Rect) -> LyricsView {
        LyricsView {
            base: WidgetBase::new(rect),
            content: Content::None(String::new()),
            pos: 0.0,
            duration: 0.0,
            plain: 0,
            shift: 0.0,
            cur: None,
            sung: 0.0,
            tops: Vec::new(),
            scroll: 0.0,
            target: 0.0,
            manual_until: None,
            hover: None,
            seek_to: None,
        }
    }

    /// New content (another song, lyrics found).
    /// `duration` is the song's length (s).
    pub fn set_content(&mut self, c: Content, duration: f64) {
        self.duration = duration;
        if c == self.content {
            return;
        }
        let same_lyrics = matches!((&c, &self.content), (Content::Lines(a), Content::Lines(b)) if Rc::ptr_eq(a, b));
        self.content = c;
        if !same_lyrics {
            self.cur = None;
            self.plain = 0;
            self.shift = 0.0;
            self.hover = None;
            self.manual_until = None;
            self.relayout();
            self.target = self.target_scroll();
            self.scroll = self.target;
        }
    }

    fn lyrics(&self) -> Option<&Lyrics> {
        match &self.content {
            Content::Lines(l) => Some(l),
            Content::None(_) => None,
        }
    }

    fn synced(&self) -> bool {
        self.lyrics().is_some_and(|l| l.synced)
    }

    fn line_h(&self, i: usize, cur: bool) -> f32 {
        let has_tr = self
            .lyrics()
            .and_then(|l| l.lines.get(i))
            .is_some_and(|l| !l.translation.is_empty());
        if cur {
            1.0 + 7.0 + 25.0 + if has_tr { 16.0 } else { 0.0 } + 8.0 + 1.0
        } else {
            1.0 + 4.0 + 19.0 + if has_tr { 14.0 } else { 0.0 } + 5.0 + 1.0
        }
    }

    fn relayout(&mut self) {
        self.tops.clear();
        let n = self.lyrics().map_or(0, |l| l.lines.len());
        let mut y = FIRST_TOP;
        for i in 0..n {
            self.tops.push(y);
            y += self.line_h(i, self.cur == Some(i)) + GAP;
        }
        self.tops.push(y);
    }

    fn content_h(&self) -> f32 {
        self.tops.last().copied().unwrap_or(0.0) + 44.0
    }

    fn max_scroll(&self) -> f32 {
        (self.content_h() - self.base.rect.h()).max(0.0)
    }

    /// Where the estimated line of lyrics without times sits: near the
    /// middle, so that it is still in view when the estimate is off.
    fn plain_scroll(&self) -> f32 {
        let top = self.tops.get(self.plain).copied().unwrap_or(0.0);
        top - (self.base.rect.h() * 0.4).round()
    }

    fn target_scroll(&self) -> f32 {
        if self.lyrics().is_some_and(|l| !l.synced) {
            return (self.plain_scroll() + self.shift).clamp(0.0, self.max_scroll());
        }
        let Some(c) = self.cur else {
            return 0.0;
        };
        let anchor = ANCHOR.min((self.base.rect.h() * 0.29).round());
        (self.tops[c] - anchor).clamp(0.0, self.max_scroll())
    }

    /// The current line and its sung fraction at `t`.
    fn state_at(&self, t: f64) -> (Option<usize>, f32) {
        match self.lyrics() {
            Some(l) if l.synced => {
                let c = l.line_at(t);
                (c, c.map_or(0.0, |i| l.progress(i, t)))
            }
            _ => (None, 0.0),
        }
    }

    fn plain_at(&self, t: f64) -> usize {
        match self.lyrics() {
            Some(l) if !l.synced => metrics::plain_line(t, self.duration, l.lines.len()),
            _ => 0,
        }
    }

    /// Whether [`LyricsView::set_position`] would change anything visible.
    pub fn changes_at(&self, t: f64) -> bool {
        let (cur, sung) = self.state_at(t);
        cur != self.cur
            || self.plain_at(t) != self.plain
            || (sung - self.sung).abs() > 0.002
            || self.manual_until.is_some_and(|u| Instant::now() >= u)
    }

    /// Playback position: moves the current line and the sweep. Returns
    /// true if anything visible changed.
    pub fn set_position(&mut self, t: f64) -> bool {
        self.pos = t;
        self.plain = self.plain_at(t);
        let (cur, sung) = self.state_at(t);
        let mut changed = false;
        if cur != self.cur {
            self.cur = cur;
            self.relayout();
            changed = true;
        }
        if (sung - self.sung).abs() > 0.002 {
            self.sung = sung;
            changed = true;
        }
        if self.manual_until.is_some_and(|u| Instant::now() >= u) {
            self.manual_until = None;
        }
        if self.manual_until.is_none() {
            let t = self.target_scroll();
            if (t - self.target).abs() > 0.1 {
                self.target = t;
                changed = true;
            }
        }
        changed
    }

    /// [`LyricsView::set_position`], returning the area to repaint: only
    /// the current line's text while just the sweep moves (most frames
    /// while a line is sung), the whole view otherwise; `None` if nothing
    /// visible changed.
    pub fn advance(&mut self, t: f64) -> Option<Rect> {
        let before = (self.cur, self.target);
        if !self.set_position(t) {
            return None;
        }
        let r = self.base.rect;
        match self.cur {
            Some(i) if (self.cur, self.target) == before && self.scroll == self.target => {
                let b = self.line_box(i);
                // The karaoke text: clip box of the sweep in `paint`.
                Some(Rect::new(b.l + 4.0, b.t, b.r - 4.0, b.t + 1.0 + 7.0 + 25.0).intersect(&r))
            }
            _ => Some(r),
        }
    }

    fn scroll_by_hand(&mut self, notches: f32) {
        let s = (self.scroll - notches * 75.0).clamp(0.0, self.max_scroll());
        self.scroll = s;
        self.target = s;
        self.shift = s - self.plain_scroll();
        self.manual_until = Some(Instant::now() + Duration::from_secs(5));
    }

    /// Call after the rectangle changed.
    pub fn resized(&mut self) {
        self.target = self.target_scroll();
        self.scroll = self.target.min(self.max_scroll());
    }

    /// Shows the pointer over a line (demo).
    pub fn set_hover(&mut self, i: Option<usize>) {
        self.hover = i;
    }

    fn line_box(&self, i: usize) -> Rect {
        let r = self.base.rect;
        let top = r.t + self.tops[i] - self.scroll;
        // Centred; 322 wide in the design, wider with the window.
        let w = metrics::lyric_line(r.w());
        let l = (r.cx() - w / 2.0).round();
        Rect::new(l, top, l + w, top + (self.tops[i + 1] - self.tops[i] - GAP))
    }

    fn line_at(&self, x: f32, y: f32) -> Option<usize> {
        let n = self.tops.len().saturating_sub(1);
        (0..n).find(|&i| self.line_box(i).contains(x, y))
    }

    fn stamp(t: f64) -> String {
        text::duration(t.max(0.0).round() as u64)
    }

    fn paint_none(&self, p: &mut Painter, file: &str) {
        let t = p.theme;
        let r = self.base.rect;
        let cx = r.cx();
        let top = r.t + 84.0;
        icons::draw(
            p,
            Icon::LyricsDim,
            Rect::xywh((cx - 18.0).round(), top, 36.0, 36.0),
            Rgba::WHITE,
        );
        let y = top + 36.0 + 12.0;
        p.text(
            tr("No lyrics for this song", "这首歌没有歌词"),
            Rect::new(r.l + 26.0, y, r.r - 26.0, y + 18.0),
            &TextStyle::role(Font::EmptyTitle).center(),
            t.c(C::EmptyTitle),
        );
        let y = y + 18.0 + 6.0;
        let st = TextStyle::role(Font::EmptyText).center();
        p.text(
            tr("WinPlayer looks for", "WinPlayer 会在歌曲旁查找"),
            Rect::new(r.l + 26.0, y, r.r - 26.0, y + 17.0),
            &st,
            t.c(C::EmptyText),
        );
        let bold = TextStyle::role(Font::EmptyText).bold().no_ellipsis();
        let rest = tr(" next to the song.", "");
        let plain = TextStyle::role(Font::EmptyText).no_ellipsis();
        let w1 = draw::text_w(file, &bold).min(r.w() - 60.0);
        let w2 = draw::text_w(rest, &plain);
        let x = (cx - (w1 + w2) / 2.0).round();
        let y = y + 17.0;
        p.text(
            file,
            Rect::new(x, y, x + w1 + 1.0, y + 17.0),
            &TextStyle::role(Font::EmptyText).bold(),
            t.c(C::EmptyTitle),
        );
        p.text(
            rest,
            Rect::new(x + w1, y, x + w1 + w2 + 2.0, y + 17.0),
            &plain,
            t.c(C::EmptyText),
        );
    }
}

/// A vertical fade drawn as 1px bands of the gradient's colour at that
/// height: a gradient with transparent stops renders differently across
/// Direct2D implementations (straight vs premultiplied interpolation).
fn fade(p: &mut Painter, r: Rect, g: wp_ui::theme::Gradient) {
    let n = r.h().round().max(1.0) as usize;
    for i in 0..n {
        let c = g.at((i as f32 + 0.5) / n as f32);
        if c.a > 0.0 {
            let y = r.t + i as f32;
            p.fill_rect(Rect::new(r.l, y, r.r, y + 1.0), c);
        }
    }
}

impl Widget for LyricsView {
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
        let r = self.base.rect;
        p.fill_rect(r, t.g(G::LyricsBg));
        let lyrics = match &self.content {
            Content::None(file) => {
                self.paint_none(p, file);
                return;
            }
            Content::Lines(l) => l.clone(),
        };
        p.push_clip(r);
        let clip = p.clip();
        let synced = lyrics.synced;
        for (i, line) in lyrics.lines.iter().enumerate() {
            let b = self.line_box(i);
            if b.b < clip.t {
                continue;
            }
            if b.t > clip.b {
                break;
            }
            let has_tr = !line.translation.is_empty();
            if self.cur == Some(i) {
                p.fill_round(b, 4.0, t.g(G::LyricCur));
                p.hline(b.l + 2.0, b.r - 2.0, b.t + 1.0, t.c(C::GroupHighlight));
                p.stroke_round(b, 4.0, t.c(C::LyricCurBorder));
                let st = TextStyle::role(Font::LyricCurrent).no_ellipsis();
                let w = draw::text_w(&line.text, &st).min(b.w() - 16.0);
                let x = (b.cx() - w / 2.0).round();
                let y = b.t + 1.0 + 7.0;
                p.push_clip(Rect::new(b.l + 4.0, b.t, b.r - 4.0, b.b));
                skin::karaoke(
                    p,
                    &line.text,
                    Rect::new(x, y, x + w + 2.0, y + 25.0),
                    &st,
                    t.c(C::LyricCurText),
                    t.c(C::KaraokeSung),
                    self.sung,
                    Rgba::TRANSPARENT,
                );
                p.pop_clip();
                if has_tr {
                    p.text(
                        &line.translation,
                        Rect::new(b.l + 8.0, y + 25.0, b.r - 8.0, y + 41.0),
                        &TextStyle::role(Font::LyricCurrentTranslation).center(),
                        t.c(C::LyricCurTr),
                    );
                }
                continue;
            }
            let d = match self.cur {
                Some(c) => c.abs_diff(i),
                None if synced => i + 1,
                None => 1,
            };
            let hover = self.hover == Some(i) && synced;
            let (oc, tc) = if hover {
                (t.c(C::LyricHoverText), t.c(C::LyricHoverTr))
            } else if d >= 3 {
                (t.c(C::LyricFar2), t.c(C::LyricFar2Tr))
            } else if d == 2 {
                (t.c(C::LyricFar), t.c(C::LyricFarTr))
            } else {
                (t.c(C::Lyric), t.c(C::LyricTr))
            };
            let y = b.t + 1.0 + 4.0;
            let side = if hover { 60.0 } else { 8.0 };
            p.text(
                &line.text,
                Rect::new(b.l + side, y, b.r - side, y + 19.0),
                &TextStyle::role(Font::Lyric).center(),
                oc,
            );
            if has_tr {
                p.text(
                    &line.translation,
                    Rect::new(b.l + side, y + 19.0, b.r - side, y + 33.0),
                    &TextStyle::role(Font::LyricTranslation).center(),
                    tc,
                );
            }
            if hover {
                let s = Self::stamp(line.time);
                let st = TextStyle::role(Font::LyricStamp).right().no_ellipsis();
                let w = draw::text_w(&s, &st);
                let sx = b.r - 8.0 - w;
                let sy = b.t + 5.0;
                p.text(
                    &s,
                    Rect::new(sx - 2.0, sy, b.r - 8.0, sy + 14.0),
                    &st,
                    t.c(C::LyricStamp),
                );
                icons::draw(
                    p,
                    Icon::RowPlay,
                    Rect::xywh(sx - 3.0 - 10.0, sy + 2.0, 10.0, 10.0),
                    t.c(C::LyricStamp),
                );
            }
        }
        fade(
            p,
            Rect::new(r.l, r.t, r.r, r.t + 12.0),
            t.g(G::LyricsFadeTop),
        );
        fade(
            p,
            Rect::new(r.l, r.b - 44.0, r.r, r.b),
            t.g(G::LyricsFadeBottom),
        );
        p.pop_clip();
    }

    fn mouse_move(&mut self, cx: &mut Cx, x: f32, y: f32) {
        let h = if self.synced() {
            self.line_at(x, y).filter(|&i| Some(i) != self.cur)
        } else {
            None
        };
        if h != self.hover {
            self.hover = h;
            cx.invalidate();
            cx.tooltip_changed();
        }
    }

    fn mouse_leave(&mut self, cx: &mut Cx) {
        if self.hover.take().is_some() {
            cx.invalidate();
        }
    }

    fn mouse_up(&mut self, cx: &mut Cx, x: f32, y: f32, inside: bool) {
        if !inside || !self.synced() {
            return;
        }
        if let (Some(i), Some(l)) = (self.line_at(x, y), self.lyrics()) {
            self.seek_to = l.lines.get(i).map(|l| l.time);
            self.manual_until = None;
            cx.emit(EventKind::Custom(1));
        }
    }

    fn wheel(&mut self, cx: &mut Cx, notches: f32) -> bool {
        if self.lyrics().is_none() {
            return false;
        }
        self.scroll_by_hand(notches);
        cx.invalidate();
        true
    }

    fn tooltip(&self) -> Option<String> {
        let i = self.hover?;
        let l = self.lyrics()?.lines.get(i)?;
        Some(format!(
            "{} {}",
            tr("Click to jump to", "点击跳到"),
            Self::stamp(l.time)
        ))
    }

    fn wants_tick(&self) -> bool {
        // Until it lands exactly (the last tick snaps the final 0.5 DIP).
        self.scroll != self.target
    }

    fn tick(&mut self, cx: &mut Cx, dt: f32) {
        let d = self.target - self.scroll;
        if d.abs() <= 0.5 {
            self.scroll = self.target;
        } else {
            self.scroll += d * (dt * 9.0).min(1.0);
        }
        cx.invalidate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wp_core::lrc::LyricLine;

    fn lyrics(n: usize, synced: bool) -> Content {
        Content::Lines(Rc::new(Lyrics {
            synced,
            lines: (0..n)
                .map(|i| LyricLine {
                    time: if synced { i as f64 * 4.0 } else { 0.0 },
                    end: if synced { i as f64 * 4.0 + 4.0 } else { 0.0 },
                    text: format!("Made-up line {i}"),
                    ..LyricLine::default()
                })
                .collect(),
            ..Lyrics::default()
        }))
    }

    fn view(n: usize, synced: bool) -> LyricsView {
        let mut v = LyricsView::new(Rect::xywh(0.0, 0.0, 338.0, 390.0));
        v.set_content(lyrics(n, synced), 200.0);
        v
    }

    #[test]
    fn lyrics_without_times_scroll_with_the_song() {
        let mut v = view(50, false);
        v.set_position(0.0);
        assert_eq!(v.target, 0.0);
        let mut last = 0.0;
        for t in 1..=200 {
            let t = f64::from(t);
            // `changes_at` must announce every step, or it is never drawn.
            let announced = v.changes_at(t);
            let moved = v.set_position(t);
            assert!(announced || !moved, "{t}");
            assert!(v.target >= last, "{t}");
            last = v.target;
            // An estimate: nothing is marked as the current line.
            assert_eq!((v.cur, v.sung), (None, 0.0));
        }
        assert_eq!(v.target, v.max_scroll());
        // Halfway through, the middle line is in view.
        v.set_position(100.0);
        let y = v.tops[25] - v.target;
        assert!((100.0..250.0).contains(&y), "{y}");
        // Seeking back scrolls back.
        v.set_position(0.0);
        assert_eq!(v.target, 0.0);
    }

    #[test]
    fn a_hand_scroll_shifts_lyrics_without_times() {
        let mut v = view(50, false);
        v.set_position(100.0);
        v.scroll = v.target;
        v.scroll_by_hand(-2.0);
        let mine = v.scroll;
        v.set_position(101.0);
        assert_eq!(v.target, mine, "stays while the user reads");
        // Once the pause is over it goes on from there, without a jump back.
        v.manual_until = Some(Instant::now());
        v.set_position(101.0);
        assert_eq!(v.target, mine);
        v.set_position(104.0);
        let step = v.target - mine;
        assert!(step > 0.0 && step < 50.0, "{step}");
        // Another song starts at its top again.
        v.set_content(lyrics(40, false), 100.0);
        v.set_position(0.0);
        assert_eq!((v.target, v.shift), (0.0, 0.0));
    }

    #[test]
    fn short_or_unmeasured_songs_do_not_scroll() {
        let mut v = view(4, false);
        v.set_position(150.0);
        assert_eq!(v.target, 0.0);
        let mut v = LyricsView::new(Rect::xywh(0.0, 0.0, 338.0, 390.0));
        v.set_content(lyrics(50, false), 0.0);
        v.set_position(150.0);
        assert_eq!(v.target, 0.0);
    }

    #[test]
    fn timed_lyrics_still_return_to_the_current_line() {
        let mut v = view(50, true);
        v.set_position(100.0);
        assert_eq!(v.cur, Some(25));
        let auto = v.target;
        v.scroll = auto;
        v.scroll_by_hand(-2.0);
        assert_ne!(v.target, auto);
        v.manual_until = Some(Instant::now());
        v.set_position(100.5);
        assert_eq!(v.target, auto);
    }
}
