//! Mini mode (360 × 64, always on top): cover, the LCD panel (title,
//! artist, 7-segment elapsed time, a 3px progress line that seeks on
//! click), the transport, volume and the two caption buttons (back to the
//! full window, close). Right click opens the settings menu.

use std::any::Any;
use std::rc::Rc;

use wp_ui::geom::Rect;
use wp_ui::gfx::TextStyle;
use wp_ui::icons::{Icon, Transport};
use wp_ui::paint::Painter;
use wp_ui::seg7;
use wp_ui::skin::{self, CapKind};
use wp_ui::theme::{Font, C, G};
use wp_ui::widgets::*;
use wp_ui::window::{Cx, Event, EventKind, Handler, Hit, Key, Ui, Widget, WidgetBase, WidgetId};

use super::draw::{self, Frame};
use super::main_window::c;
use super::model::*;
use super::popup::{Anchor, Kind, PopupReq};
use super::screens::{Do, Owner, Shared, Snap};
use super::text::tr;

/// The mini LCD: title, artist, elapsed time and progress. Emits
/// `Changed { value }` when the progress line is clicked.
struct MiniLcd {
    base: WidgetBase,
    title: String,
    artist: String,
    elapsed: String,
    progress: f32,
}

impl MiniLcd {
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
        let (l, r) = (lcd.l + 1.0 + 8.0, lcd.r - 1.0 - 7.0);
        let top = lcd.t + 1.0 + 5.0;
        p.text(
            &self.title,
            Rect::new(l, top, r, top + 16.0),
            &TextStyle::role(Font::MiniTitle),
            t.c(C::LcdText),
        );
        let segw = seg7::width_for_height(&self.elapsed, 11.0);
        p.text(
            &self.artist,
            Rect::new(l, top + 16.0, r - segw - 6.0, top + 31.0),
            &TextStyle::role(Font::MiniArtist),
            t.c(C::LcdText2),
        );
        skin::seven_seg(
            p,
            r - segw,
            top + 18.0,
            11.0,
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
}

impl MiniWin {
    pub fn new(sh: Rc<Shared>) -> MiniWin {
        MiniWin {
            sh,
            built: false,
            ids: Ids::default(),
            snap: None,
            secs: -1,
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
            359.0 - 6.0,
            1.0,
            vec![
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
            artist: String::new(),
            elapsed: "--:--".into(),
            progress: 0.0,
        }));
        let mut prev = RoundButton::new(c(194.0, 18.0, 26.0, 26.0), Transport::Prev, false, 11.0);
        prev.base.tooltip = tr("Previous", "上一首").into();
        ids.prev = Some(ui.add(prev));
        ids.play = Some(ui.add(RoundButton::new(
            c(224.0, 14.0, 34.0, 34.0),
            Transport::Play,
            true,
            15.0,
        )));
        let mut next = RoundButton::new(c(262.0, 18.0, 26.0, 26.0), Transport::Next, false, 11.0);
        next.base.tooltip = tr("Next", "下一首").into();
        ids.next = Some(ui.add(next));
        ids.speaker = Some(ui.add(IconButton::new(
            c(292.0, 23.0, 16.0, 16.0),
            Icon::Speaker,
            C::Speaker,
        )));
        ids.volume = Some(ui.add(Slider::new(c(311.0, 23.0, 40.0, 16.0), 0.7, 11.0)));
        // Explorer drops play, as on the main window (the C++ app's mini
        // mode was the main window).
        // SAFETY: registers our own window for Explorer drops.
        unsafe { windows::Win32::UI::Shell::DragAcceptFiles(ui.hwnd(), true) };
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
                Some(n) => (n.title.clone(), n.artist.clone()),
                None => (tr("Nothing playing", "没有在播放").into(), String::new()),
            };
            ui.update::<MiniLcd, _>(id, |l| {
                l.title = title;
                l.artist = artist;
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
                    tr("Pause", "暂停").into()
                } else {
                    tr("Play", "播放").into()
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

    /// While playing, one tick when the next second or progress pixel is
    /// due (nothing in mini mode moves continuously).
    fn schedule(&self, ui: &mut Ui, p: &Player, loaded: bool) {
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
        p.fill_rect(Rect::new(1.0, 1.0, w - 1.0, h - 1.0), t.g(G::Mini));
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
            EventKind::Custom(0) if is(ids.caption) => self.sh.cmd(Command::SetMini(false)),
            EventKind::Custom(_) if is(ids.caption) => self.sh.cmd(Command::Close),
            EventKind::Changed { value, .. } if is(ids.lcd) => {
                if s.player.duration > 0.0 {
                    self.sh.cmd(Command::Seek(value as f64 * s.player.duration));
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
        _ui: &mut Ui,
        _screen: (i32, i32),
        at: Option<(f32, f32)>,
        _widget: Option<WidgetId>,
    ) -> bool {
        let (x, y) = at.unwrap_or((8.0, 40.0));
        self.sh.send(Do::Open(
            PopupReq::Settings,
            Anchor::at(Owner::Mini, x, y),
            0,
        ));
        true
    }

    fn tick(&mut self, ui: &mut Ui, _dt: f32) {
        let Some(p) = self.sh.player_now() else {
            ui.tick_after(100);
            return;
        };
        self.update_time(ui, p.position);
        let loaded = self.snap().now.is_some();
        self.schedule(ui, &p, loaded);
    }

    fn close(&mut self, _ui: &mut Ui) -> bool {
        self.sh.cmd(Command::Close);
        false
    }

    fn key(&mut self, _ui: &mut Ui, k: Key) -> bool {
        if self.sh.popup_open().is_some() && self.sh.popup_key(k) {
            return true;
        }
        if k.ctrl || k.alt {
            return false;
        }
        use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_LEFT, VK_RIGHT, VK_SPACE};
        if k.vk == VK_SPACE.0 {
            self.sh.cmd(Command::PlayPause);
        } else if k.vk == VK_LEFT.0 {
            self.sh.cmd(Command::SeekBy(-5.0));
        } else if k.vk == VK_RIGHT.0 {
            self.sh.cmd(Command::SeekBy(5.0));
        } else if k.vk == VK_ESCAPE.0 {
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

    fn message(
        &mut self,
        ui: &mut Ui,
        msg: u32,
        wp: windows::Win32::Foundation::WPARAM,
        lp: windows::Win32::Foundation::LPARAM,
    ) -> Option<windows::Win32::Foundation::LRESULT> {
        use windows::Win32::UI::WindowsAndMessaging::{
            WA_INACTIVE, WM_ACTIVATE, WM_DROPFILES, WM_LBUTTONDOWN, WM_NCLBUTTONDOWN,
            WM_NCRBUTTONDOWN, WM_NCRBUTTONUP, WM_RBUTTONDOWN, WM_RBUTTONUP,
        };
        match msg {
            WM_DROPFILES => {
                let paths = super::main_window::dropped_paths(wp);
                if !paths.is_empty() {
                    self.sh.cmd(Command::OpenPaths(paths));
                }
                return Some(windows::Win32::Foundation::LRESULT(0));
            }
            WM_NCRBUTTONDOWN => {
                if self.sh.popup_open().is_some_and(|k| k != Kind::Prompt) {
                    self.sh.close_popups(0, true);
                }
                return Some(windows::Win32::Foundation::LRESULT(0));
            }
            WM_RBUTTONUP | WM_NCRBUTTONUP => {
                super::screens::post_context_menu(ui.hwnd(), lp, msg == WM_NCRBUTTONUP);
                return Some(windows::Win32::Foundation::LRESULT(0));
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_NCLBUTTONDOWN => {
                if self.sh.popup_open().is_some_and(|k| k != Kind::Prompt) {
                    self.sh.close_popups(0, true);
                }
            }
            WM_ACTIVATE if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE => {
                let to = windows::Win32::Foundation::HWND(lp.0 as _);
                if !self.sh.is_popup(to) && self.sh.popup_open().is_some_and(|k| k != Kind::Prompt)
                {
                    self.sh.close_popups(0, true);
                }
            }
            _ => {}
        }
        None
    }
}
