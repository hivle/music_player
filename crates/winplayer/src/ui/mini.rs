//! Mini mode (426 × 64, on top unless switched off): cover, the LCD panel (title,
//! artist, 7-segment elapsed time, a 3px progress line that seeks on
//! click), the transport, the list button beside it (opens the songs to
//! choose from, [`super::songs`]), volume and the caption buttons (skins, back
//! to the full window, close). Right click opens the settings menu. While a
//! song plays the jumping bars stand in the artist's place, and the tooltip
//! names the artist.

use std::any::Any;
use std::rc::Rc;

use wp_core::quality::Quality;
use wp_ui::bars::{self as wp_bars, Bars};
use wp_ui::geom::Rect;
use wp_ui::gfx::TextStyle;
use wp_ui::icons::{self, Icon, Transport};
use wp_ui::keys::{VK_RETURN, VK_SPACE};
use wp_ui::paint::Painter;
use wp_ui::seg7;
use wp_ui::skin::{self, CapKind, State};
use wp_ui::theme::{Font, C, G};
use wp_ui::widgets::*;
use wp_ui::window::{
    CloseBy, Cx, Event, EventKind, Handler, Hit, Key, MouseButton, PlaceEvent, Ui, Widget,
    WidgetBase, WidgetId, WinId,
};

use super::bars;
use super::draw::{self, Frame};
use super::main_window::{c, close_tooltip, skin_tooltip};
use super::model::*;
use super::popup::{Anchor, Kind, PopupReq};
use super::screens::{Do, Owner, Shared, Snap};
use super::text::{self, tr};

/// The mini LCD: title, artist, elapsed time and progress. Emits
/// `Changed { value }` when the progress line is clicked.
struct MiniLcd {
    base: WidgetBase,
    title: String,
    /// The badge after the title.
    quality: Option<Quality>,
    artist: String,
    elapsed: String,
    progress: f32,
    /// The jumping bars, while they are shown instead of the artist.
    bars: Option<Bars>,
}

/// Width of the strip, and of the song list under it.
pub(super) const W: f32 = 426.0;

/// The button beside Next that opens and closes the song list: as tall as
/// Play, so that it is easy to hit.
struct ListButton {
    base: WidgetBase,
    /// The list is open.
    open: bool,
    /// The press that is on its way closed the list: it must not open it
    /// again.
    closed: bool,
}

const PRESSED: u32 = 1;

impl Widget for ListButton {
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
        let r = self.base.rect;
        let st = state_of(&self.base);
        let (_, dy) = skin::push_button(p, r, st, self.open, false, false);
        let down = self.open || st == State::Pressed;
        let color = p
            .theme
            .c(if down { C::BtnCheckedText } else { C::BtnGlyph });
        let (x, y) = ((r.cx() - 12.5).round(), r.cy() + dy);
        icons::draw(
            p,
            Icon::Playlist,
            Rect::xywh(x, (y - 7.0).round(), 14.0, 14.0),
            color,
        );
        icons::draw(
            p,
            Icon::DropDown,
            Rect::xywh(x + 18.0, (y - 2.0).round(), 7.0, 4.0),
            color,
        );
        if self.base.focused && self.base.show_focus {
            skin::focus_ring(p, r, 2.0, false);
        }
    }

    fn mouse_down(&mut self, cx: &mut Cx, _x: f32, _y: f32) {
        cx.emit(EventKind::Custom(PRESSED));
    }

    fn mouse_up(&mut self, cx: &mut Cx, _x: f32, _y: f32, inside: bool) {
        if inside && !self.closed {
            cx.emit(EventKind::Clicked);
        }
        self.closed = false;
    }

    fn key(&mut self, cx: &mut Cx, k: Key) -> bool {
        let used = matches!(k.vk, VK_RETURN | VK_SPACE) && !(k.ctrl || k.alt);
        if used && !k.repeat {
            cx.emit(EventKind::Clicked);
        }
        used
    }

    fn focusable(&self) -> bool {
        true
    }
}

/// The strip's jumping bars.
const BARS: bars::BarsOf<MiniLcd> = |l| l.bars.as_mut();
const BARS_N: usize = 14;
const BARS_ROWS: usize = 4;
const BARS_H: f32 = 12.0;
/// Height of the elapsed time's digits, and the gap before them.
const TIME_H: f32 = 11.0;
const TIME_GAP: f32 = 6.0;

impl MiniLcd {
    /// The top of the title line and the left and right edge of the text.
    fn text_box(&self) -> (f32, f32, f32) {
        let r = self.base.rect;
        (r.t + 1.0 + 5.0, r.l + 1.0 + 8.0, r.r - 1.0 - 7.0)
    }

    /// The artist's place is taken: the tooltip names them.
    fn names_artist(&self) -> bool {
        self.bars.is_some() && !self.artist.is_empty()
    }

    /// How many bars fit beside the elapsed time of a song this long.
    fn bars_beside(&self, seconds: u32) -> usize {
        let (_, l, r) = self.text_box();
        let time = seg7::width_for_height(&seg7::lcd_time(seconds), TIME_H);
        wp_bars::fitting(r - time - TIME_GAP - l, BARS_N)
    }

    /// Shows this many jumping bars, or the artist (0).
    fn show_bars(&mut self, n: usize) {
        // They stand on the line the digits stand on.
        let (top, l, _) = self.text_box();
        let bottom = top + 18.0 + TIME_H;
        let place = Rect::new(l, bottom - BARS_H, l + wp_bars::width(n), bottom);
        self.bars = (n > 0).then(|| Bars::new(place, n, BARS_ROWS));
    }

    fn prog_rect(&self) -> Rect {
        let r = self.base.rect;
        let (l, rr) = (r.l + 1.0 + 8.0, r.r - 1.0 - 7.0);
        Rect::new(l, r.b - 1.0 - 6.0 - 3.0, rr, r.b - 1.0 - 6.0)
    }
}

impl Widget for MiniLcd {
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
        let lcd = self.base.rect;
        skin::lcd_panel(p, lcd);
        let (top, l, r) = self.text_box();
        if let Some(b) = &self.bars {
            b.paint(p);
            // Between a step of the bars and what is beside them is more
            // than a pixel's margin.
            let (c, a) = (p.clip(), b.rect().inflate(2.5, 1.0));
            if c.l >= a.l && c.r <= a.r && c.t >= a.t + 1.0 && c.b <= a.b {
                return;
            }
        }
        let st = TextStyle::role(Font::MiniTitle);
        let title_r = r - draw::badge_w(self.quality);
        let title = Rect::new(l, top, title_r, top + 16.0);
        p.text(&self.title, title, &st, t.c(C::LcdText));
        let end = (l + draw::text_w(&self.title, &st).ceil()).min(title_r);
        draw::badge(p, self.quality, end, title.cy(), Some(t.c(C::LcdText2)));
        let segw = seg7::width_for_height(&self.elapsed, TIME_H);
        if self.bars.is_none() {
            p.text(
                &self.artist,
                Rect::new(l, top + 16.0, r - segw - TIME_GAP, top + 31.0),
                &TextStyle::role(Font::MiniArtist),
                t.c(C::LcdText2),
            );
        }
        skin::seven_seg(
            p,
            r - segw,
            top + 18.0,
            TIME_H,
            &self.elapsed,
            t.c(C::LcdSegOn),
            t.c(C::LcdSegOff),
        );
        let prog = self.prog_rect();
        p.fill_rect(prog, t.c(C::LcdProgressTrack));
        p.fill_rect(
            Rect::new(
                prog.l,
                prog.t,
                prog.l + prog.w() * self.progress.clamp(0.0, 1.0),
                prog.b,
            ),
            t.c(C::LcdProgress),
        );
    }

    fn hit_test(&self, x: f32, y: f32) -> bool {
        self.prog_rect().inflate(0.0, 4.0).contains(x, y)
    }

    fn tip_only(&self, x: f32, y: f32) -> bool {
        self.names_artist() && self.base.rect.contains(x, y) && !self.hit_test(x, y)
    }

    fn tooltip(&self) -> Option<String> {
        self.names_artist()
            .then(|| format!("{} \u{2013} {}", self.title, self.artist))
    }

    fn mouse_up(&mut self, cx: &mut Cx, x: f32, _y: f32, inside: bool) {
        if inside {
            let pr = self.prog_rect();
            let v = ((x - pr.l) / pr.w().max(1.0)).clamp(0.0, 1.0);
            cx.emit(EventKind::Changed {
                value: v,
                dragging: false,
            });
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Ids {
    caption: Option<WidgetId>,
    lcd: Option<WidgetId>,
    list: Option<WidgetId>,
    prev: Option<WidgetId>,
    play: Option<WidgetId>,
    next: Option<WidgetId>,
    speaker: Option<WidgetId>,
    volume: Option<WidgetId>,
}

/// The mini window's handler.
pub(super) struct MiniWin {
    sh: Rc<Shared>,
    built: bool,
    ids: Ids,
    snap: Option<Rc<Snap>>,
    secs: i64,
    /// Moves the jumping bars.
    bars: bars::Runner,
}

impl MiniWin {
    pub fn new(sh: Rc<Shared>) -> MiniWin {
        MiniWin {
            sh,
            built: false,
            ids: Ids::default(),
            snap: None,
            secs: -1,
            bars: bars::Runner::default(),
        }
    }

    fn build(&mut self, ui: &mut Ui) {
        let item = |kind, w, tip: &str| CapItem {
            kind,
            w,
            tooltip: tip.to_string(),
        };
        let ids = &mut self.ids;
        ids.caption = Some(ui.add(CaptionBar::new(
            W - 1.0 - 6.0,
            1.0,
            vec![
                item(CapKind::Skin, 26.0, &skin_tooltip()),
                item(
                    CapKind::Full,
                    26.0,
                    tr("Back to full window", "返回完整窗口"),
                ),
                item(CapKind::Close, 32.0, tr("Close", "关闭")),
            ],
        )));
        ids.lcd = Some(ui.add(MiniLcd {
            base: WidgetBase::new(c(63.0, 7.0, 124.0, 48.0)),
            title: String::new(),
            quality: None,
            artist: String::new(),
            elapsed: "--:--".into(),
            progress: 0.0,
            bars: None,
        }));
        let mut prev = RoundButton::new(c(194.0, 18.0, 26.0, 26.0), Transport::Prev, false, 11.0);
        prev.base.tooltip = text::skip_tip(false);
        ids.prev = Some(ui.add(prev));
        ids.play = Some(ui.add(RoundButton::new(
            c(224.0, 14.0, 34.0, 34.0),
            Transport::Play,
            true,
            15.0,
        )));
        let mut next = RoundButton::new(c(262.0, 18.0, 26.0, 26.0), Transport::Next, false, 11.0);
        next.base.tooltip = text::skip_tip(true);
        ids.next = Some(ui.add(next));
        let mut list = WidgetBase::new(c(295.0, 14.0, 34.0, 34.0));
        list.tooltip = tr("Choose a song", "选择歌曲").into();
        ids.list = Some(ui.add(ListButton {
            base: list,
            open: false,
            closed: false,
        }));
        ids.speaker = Some(ui.add(IconButton::new(
            c(335.0, 23.0, 16.0, 16.0),
            Icon::Speaker,
            C::Speaker,
        )));
        ids.volume = Some(ui.add(Slider::new(c(353.0, 23.0, 66.0, 16.0), 0.7, 11.0)));
        // Explorer drops play, as on the main window (the C++ app's mini
        // mode was the main window).
        ui.accept_files(true);
        self.built = true;
    }

    fn snap(&self) -> Rc<Snap> {
        self.snap.clone().unwrap_or_else(|| self.sh.snap())
    }

    /// Applies a new snapshot.
    pub fn sync(&mut self, ui: &mut Ui, s: &Rc<Snap>) {
        if !self.built {
            self.build(ui);
        }
        self.snap = Some(s.clone());
        let ids = self.ids;
        let p = &s.player;
        if let Some(id) = ids.lcd {
            let (title, artist) = match &s.now {
                Some(n) if p.no_sound => (
                    tr("No sound device", "没有声音设备").into(),
                    n.title.clone(),
                ),
                Some(n) => (n.title.clone(), n.artist.clone()),
                None => (tr("Nothing playing", "没有在播放").into(), String::new()),
            };
            ui.update::<MiniLcd, _>(id, |l| {
                l.title = title;
                l.quality = s
                    .now
                    .as_ref()
                    .filter(|_| !p.no_sound)
                    .and_then(|n| n.quality);
                l.artist = artist;
            });
            self.show_bars(ui, s, p);
        }
        if let Some(id) = ids.caption {
            let tip = close_tooltip(&s.settings);
            ui.update::<CaptionBar, _>(id, |cb| {
                if let Some(it) = cb.items.last_mut().filter(|it| it.tooltip != tip) {
                    it.tooltip = tip.into();
                }
                let skin = skin_tooltip();
                let of = |it: &&mut wp_ui::widgets::CapItem| it.kind == CapKind::Skin;
                if let Some(it) = cb.items.iter_mut().find(of) {
                    if it.tooltip != skin {
                        it.tooltip = skin;
                    }
                }
            });
        }
        self.secs = -1;
        self.update_time(ui, p.position);
        for id in [ids.prev, ids.next].into_iter().flatten() {
            ui.set_enabled(id, p.can_play);
        }
        if let Some(id) = ids.play {
            let playing = p.state == PlayState::Playing;
            ui.set_enabled(id, p.can_play);
            ui.update::<RoundButton, _>(id, |b| {
                b.glyph = if playing {
                    Transport::Pause
                } else {
                    Transport::Play
                };
                b.base.tooltip = if playing {
                    tr("Pause (Space)", "暂停 (空格)").into()
                } else {
                    tr("Play (Space)", "播放 (空格)").into()
                };
            });
        }
        if let Some(id) = ids.speaker {
            ui.update::<IconButton, _>(id, |b| {
                b.icon = if p.muted {
                    Icon::SpeakerMuted
                } else {
                    Icon::Speaker
                };
                b.base.tooltip = if p.muted {
                    tr("Unmute", "取消静音").into()
                } else {
                    tr("Mute", "静音").into()
                };
            });
        }
        if let Some(id) = ids.volume {
            ui.update::<Slider, _>(id, |sl| {
                sl.set_value(p.volume);
                sl.muted = p.muted;
                sl.base.tooltip =
                    format!("{} {}%", tr("Volume", "音量"), (p.volume * 100.0).round());
            });
        }
        let live = self.sh.player_now().unwrap_or(*p);
        self.schedule(ui, &live, s.now.is_some());
        ui.invalidate();
    }

    /// The list and skin buttons stay pressed while their menus are open.
    pub fn set_openers(&mut self, ui: &mut Ui, open: Option<Kind>) {
        if let Some(id) = self.ids.caption {
            let latched = (open == Some(Kind::Skins)).then_some(0);
            if ui
                .get::<CaptionBar>(id)
                .is_some_and(|b| b.latched != latched)
            {
                ui.update::<CaptionBar, _>(id, |b| b.latched = latched);
            }
        }
        let open = open == Some(Kind::Songs);
        let Some(id) = self.ids.list else { return };
        if ui.get::<ListButton>(id).is_some_and(|l| l.open != open) {
            ui.update::<ListButton, _>(id, |l| l.open = open);
        }
    }

    /// Opens the song list.
    fn open_list(&self) {
        self.sh.send(Do::Open(PopupReq::Songs, Anchor::songs(), 0));
    }

    /// The jumping bars stand in the artist's place while they move.
    fn show_bars(&self, ui: &mut Ui, s: &Snap, p: &Player) {
        let on = self.bars.wants(s, p);
        let Some(id) = self.ids.lcd else { return };
        let Some(lcd) = ui.get::<MiniLcd>(id) else {
            return;
        };
        let n = if on {
            lcd.bars_beside(p.duration.max(0.0) as u32)
        } else {
            0
        };
        if lcd.bars.as_ref().map_or(0, Bars::count) != n {
            ui.update::<MiniLcd, _>(id, |l| l.show_bars(n));
            ui.refresh_tooltip();
        }
    }

    /// While playing, a tick at every frame for the jumping bars; without
    /// them one when the next second or progress pixel is due (nothing else
    /// in mini mode moves continuously).
    fn schedule(&mut self, ui: &mut Ui, p: &Player, loaded: bool) {
        let s = self.snap();
        self.show_bars(ui, &s, p);
        if self.bars.wants(&s, p) {
            ui.start_animation();
            return;
        }
        if let Some(id) = self.ids.lcd {
            self.bars.rest(ui, &self.sh, id, BARS);
        }
        if p.state != PlayState::Playing || !loaded {
            ui.stop_animation();
            return;
        }
        let pos = p.position.max(0.0);
        let mut due = 1.0 - pos.fract();
        if p.duration > 0.0 {
            // When a step takes longer than half a second (most songs)
            // the knob moves with the clock, in the same frame.
            let step = p.duration / 109.0;
            if step < 0.5 {
                let f = (pos / step + 0.5).fract();
                due = due.min((1.0 - f) * step);
            }
        }
        ui.tick_after(((due.max(0.0) + 0.004) * 1000.0).ceil() as u32);
    }

    fn update_time(&mut self, ui: &mut Ui, pos: f64) {
        let s = self.snap();
        let idle = s.now.is_none();
        let secs = if idle {
            -1
        } else {
            pos.max(0.0).floor() as i64
        };
        let prog = if s.player.duration > 0.0 {
            (pos / s.player.duration) as f32
        } else {
            0.0
        };
        let Some(id) = self.ids.lcd else { return };
        let px_changed = ui
            .get::<MiniLcd>(id)
            .is_some_and(|l| (l.progress * 109.0).round() != (prog * 109.0).round());
        if secs != self.secs || px_changed {
            self.secs = secs;
            ui.update::<MiniLcd, _>(id, |l| {
                l.elapsed = if secs < 0 {
                    "--:--".into()
                } else {
                    seg7::lcd_time(secs as u32)
                };
                l.progress = prog;
            });
        }
    }
}

impl Handler for MiniWin {
    fn layout(&mut self, ui: &mut Ui, _w: f32, _h: f32) {
        if !self.built {
            let s = self.sh.snap();
            self.sync(ui, &s);
        }
    }

    fn paint(&mut self, ui: &Ui, p: &mut Painter) {
        let (w, h) = ui.size();
        let t = p.theme;
        let strip = Rect::new(1.0, 1.0, w - 1.0, h - 1.0);
        p.fill_rect(strip, t.g(G::Mini));
        skin::mini_art(p, strip);
        p.hline(1.0, w - 1.0, 1.0, t.c(C::Highlight));
        let cov = c(7.0, 7.0, 48.0, 48.0);
        let s = self.snap();
        match &s.now {
            Some(n) => draw::cover(p, &self.sh, n.cover, cov, ui.scale(), Frame::Raised),
            None => {
                skin::cover_frame(p, cov, true);
                skin::cover_placeholder(p, cov);
                skin::cover_inner(p, cov);
            }
        }
    }

    fn paint_over(&mut self, ui: &Ui, p: &mut Painter) {
        let (w, h) = ui.size();
        skin::window_border(p, w, h);
    }

    fn hit_test(&mut self, _ui: &Ui, _x: f32, _y: f32) -> Option<Hit> {
        None
    }

    fn event(&mut self, ui: &mut Ui, e: Event) {
        let ids = self.ids;
        let s = self.snap();
        let is = |w: Option<WidgetId>| w == Some(e.id);
        match e.kind {
            EventKind::Custom(0) if is(ids.caption) => {
                if self.sh.popup_open() == Some(Kind::Skins) {
                    self.sh.send(Do::Close(0));
                } else if !self.sh.just_closed(Kind::Skins) {
                    let at = Anchor::mini_skins(W - 7.0);
                    self.sh.send(Do::Open(PopupReq::Skins, at, 0));
                }
            }
            EventKind::Custom(1) if is(ids.caption) => self.sh.cmd(Command::SetMini(false)),
            EventKind::Custom(_) if is(ids.caption) => {
                self.sh.send(Do::CloseButton);
            }
            EventKind::Changed { value, .. } if is(ids.lcd) => {
                if s.player.duration > 0.0 {
                    self.sh.cmd(Command::Seek(value as f64 * s.player.duration));
                }
            }
            EventKind::Custom(PRESSED) if is(ids.list) => {
                let closed = self.sh.just_closed(Kind::Songs);
                ui.update::<ListButton, _>(e.id, |l| l.closed = closed);
            }
            // (The second press of a double click closes no menu by itself.)
            EventKind::Clicked if is(ids.list) => {
                if self.sh.popup_open() == Some(Kind::Songs) {
                    self.sh.send(Do::Close(0));
                } else {
                    self.open_list();
                }
            }
            EventKind::Clicked if is(ids.prev) => self.sh.cmd(Command::Prev),
            EventKind::Clicked if is(ids.play) => self.sh.cmd(Command::PlayPause),
            EventKind::Clicked if is(ids.next) => self.sh.cmd(Command::Next),
            EventKind::Clicked if is(ids.speaker) => {
                self.sh.cmd(Command::SetMuted(!s.player.muted));
            }
            EventKind::Changed { value, .. } if is(ids.speaker) => {
                self.sh.cmd(Command::VolumeBy(0.05 * value));
            }
            EventKind::Changed { value, .. } if is(ids.volume) => {
                ui.update::<Slider, _>(e.id, |sl| {
                    sl.base.tooltip =
                        format!("{} {}%", tr("Volume", "音量"), (value * 100.0).round())
                });
                ui.refresh_tooltip();
                self.sh.cmd(Command::SetVolume(value));
            }
            _ => {}
        }
    }

    fn context_menu(
        &mut self,
        ui: &mut Ui,
        _screen: (i32, i32),
        at: Option<(f32, f32)>,
        _widget: Option<WidgetId>,
    ) -> bool {
        let (x, y) = at.unwrap_or((8.0, 40.0));
        let lcd = self.ids.lcd.and_then(|id| ui.get::<MiniLcd>(id));
        let bars = lcd.and_then(|l| l.bars.as_ref()).map(Bars::rect);
        let over = at.is_some() && bars.is_some_and(|r| r.inflate(3.0, 2.0).contains(x, y));
        self.sh.send(Do::Open(
            if over {
                PopupReq::Bars
            } else {
                PopupReq::Settings
            },
            Anchor::at(Owner::Mini, x, y),
            0,
        ));
        true
    }

    fn tick(&mut self, ui: &mut Ui, dt: f32) {
        let Some(p) = self.sh.player_now() else {
            ui.tick_after(100);
            return;
        };
        self.update_time(ui, p.position);
        let s = self.snap();
        if let Some(id) = self.ids.lcd.filter(|_| self.bars.wants(&s, &p)) {
            self.bars.step(ui, &self.sh, id, BARS, dt);
        }
        let loaded = s.now.is_some();
        self.schedule(ui, &p, loaded);
    }

    fn timer(&mut self, ui: &mut Ui, id: usize) {
        self.sh.edge_timer(Owner::Mini, ui, id);
    }

    fn animation(&mut self, ui: &mut Ui, running: bool) {
        // Hidden or minimised, too: the bars come back from rest.
        if let Some(id) = self.ids.lcd.filter(|_| !running) {
            self.bars.rest(ui, &self.sh, id, BARS);
        }
    }

    fn theme_changed(&mut self, ui: &mut Ui) {
        if let Some(id) = self.ids.caption {
            ui.update::<CaptionBar, _>(id, |cb| cb.items[0].tooltip = skin_tooltip());
        }
    }

    fn close(&mut self, _ui: &mut Ui, by: CloseBy) -> bool {
        self.sh.send(Do::closing(by));
        false
    }

    fn key_first(&mut self, _ui: &mut Ui, k: Key) -> bool {
        self.sh.popup_open().is_some() && self.sh.popup_key(k)
    }

    fn key(&mut self, _ui: &mut Ui, k: Key) -> bool {
        if self.sh.popup_open().is_some() && self.sh.popup_key(k) {
            return true;
        }
        if let Some(c) = text::skip_key(k) {
            if let Some(c) = c {
                self.sh.cmd(c);
            }
            return true;
        }
        if k.ctrl || k.alt {
            return false;
        }
        use wp_ui::keys::{VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RIGHT};
        if k.vk == VK_DOWN {
            self.open_list();
        } else if k.vk == VK_SPACE {
            self.sh.cmd(Command::PlayPause);
        } else if k.vk == VK_LEFT {
            self.sh.cmd(Command::SeekBy(-5.0));
        } else if k.vk == VK_RIGHT {
            self.sh.cmd(Command::SeekBy(5.0));
        } else if k.vk == VK_ESCAPE {
            if self.sh.popup_open().is_some() {
                self.sh.close_popups(0, false);
            } else {
                self.sh.cmd(Command::SetMini(false));
            }
        } else {
            return false;
        }
        true
    }

    fn button_down(&mut self, _ui: &mut Ui, _button: MouseButton) {
        // (A drag begins where the window belongs, not in mid-slide.)
        self.sh.edge_now(Owner::Mini);
        self.close_menus();
    }

    fn wheel(&mut self, _ui: &mut Ui, _x: f32, _y: f32, notches: f32) -> bool {
        self.sh.songs_wheel(notches)
    }

    fn activation(&mut self, _ui: &mut Ui, active: bool, other: Option<WinId>) {
        self.sh.activation();
        if active && other.is_none() {
            self.sh.edge_activated(Owner::Mini);
        } else {
            self.sh.edge_look();
        }
        if !active && !self.sh.is_popup(other) {
            self.close_menus();
        }
    }

    fn place(&mut self, _ui: &mut Ui, e: PlaceEvent) -> bool {
        self.sh.window_place(Owner::Mini, e)
    }

    fn files_dropped(&mut self, _ui: &mut Ui, paths: Vec<String>) {
        self.sh.cmd(Command::OpenPaths(paths));
    }
}

impl MiniWin {
    /// A button went down in the window, or it was deactivated towards a
    /// window that is not a popup: menus close (not the name prompt, which
    /// closes itself).
    fn close_menus(&self) {
        if self.sh.popup_open().is_some_and(|k| k != Kind::Prompt) {
            self.sh.close_popups(0, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bars_never_touch_the_time() {
        let mut lcd = MiniLcd {
            base: WidgetBase::new(c(63.0, 7.0, 124.0, 48.0)),
            title: String::new(),
            quality: None,
            artist: String::new(),
            elapsed: String::new(),
            progress: 0.0,
            bars: None,
        };
        let (_, _, r) = lcd.text_box();
        for (seconds, full) in [(0, true), (227, true), (7800, true), (43_800, false)] {
            let n = lcd.bars_beside(seconds);
            assert_eq!(n == BARS_N, full, "{seconds}: {n}");
            lcd.show_bars(n);
            let bars = lcd.bars.as_ref().map(Bars::rect).expect("on");
            let time = seg7::width_for_height(&seg7::lcd_time(seconds), TIME_H);
            assert!(bars.r + TIME_GAP <= r - time, "{seconds}");
            assert!(n >= 10, "{seconds}: {n}");
        }
        lcd.show_bars(0);
        assert!(lcd.bars.is_none());
    }
}
