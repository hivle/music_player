//! The approved design's Playlist screen, drawn with wp-ui: static content
//! from `docs/design/mockup/data.js` (invented albums and songs), live
//! hover / press / toggle states, the skin button and theme switching.
//!
//!     ui-demo [--theme light|dark|system] [--mini] [--pos x,y]
//!             [--sung f] [--sweep | --sweep-to f]
//!
//! No player logic: nothing plays. For efficiency checks, `--sweep` runs
//! the lyric line's karaoke sweep at the frame rate for ever (as a playing
//! app does), `--sweep-to f` sweeps from 0 to `f` and stops, and `--sung f`
//! starts with that fraction sung (compare the two in screenshots).

#[cfg(not(windows))]
fn main() {
    eprintln!("ui-demo runs on Windows only (cross-build with --target x86_64-pc-windows-gnu)");
}

#[cfg(windows)]
fn main() {
    app::main();
}

#[cfg(windows)]
mod app {
    use std::any::Any;
    use std::cell::RefCell;

    use windows::Foundation::Numerics::Matrix3x2;
    use wp_ui::geom::Rect;
    use wp_ui::gfx::{self, TextStyle};
    use wp_ui::icons::{self, Icon, Transport};
    use wp_ui::paint::{Fill, Painter};
    use wp_ui::seg7;
    use wp_ui::skin::{self, CapKind, RowState};
    use wp_ui::theme::{self, Font, Mode, Rgba, C, G};
    use wp_ui::widgets::*;
    use wp_ui::window::{
        self, Event, EventKind, Handler, Hit, Resize, Ui, WidgetId, Window, WindowOptions,
    };

    // ---- content (same as data.js) ----

    #[derive(Clone, Copy)]
    enum Motif {
        Moon,
        Square,
        Tri,
    }

    struct Album {
        title: &'static str,
        artist: &'static str,
        year: u16,
        colors: [u32; 2],
        motif: Motif,
        tracks: &'static [(&'static str, &'static str)],
    }

    const ALBUMS: [Album; 4] = [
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
    const PLAYLIST: &str = "Chill 放松";
    const NOW_ALBUM: usize = 0;
    const NOW_TRACK: usize = 1;
    const DURATION: u32 = 227; // 3:47
    const POSITION: u32 = 83; // 1:23

    /// Window client coordinates of a mockup box (the mockup measures inside
    /// the 1px window border).
    fn c(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::xywh(x + 1.0, y + 1.0, w, h)
    }

    // ---- cover art (data.js coverSVG: diagonal gradient + motif) ----

    const TRI: &str = "M50 24 L78 74 L22 74 Z";

    fn cover(p: &mut Painter, a: &Album, r: Rect) {
        p.fill_rect(
            r,
            Fill::Diag(
                [Rgba::hex(a.colors[0]), Rgba::hex(a.colors[1])],
                (0.35, 1.0),
            ),
        );
        let w = Rgba::WHITE.with_alpha(0.38);
        p.push_clip(r);
        p.save_transform(
            Matrix3x2::scale(r.w() / 100.0, r.h() / 100.0) * Matrix3x2::translation(r.l, r.t),
        );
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

    struct PlaylistModel {
        rows: Vec<Row>,
    }

    impl PlaylistModel {
        fn new() -> PlaylistModel {
            let mut rows = Vec::new();
            for (ai, a) in ALBUMS.iter().enumerate() {
                rows.push(Row::Header(ai, ai > 0));
                for ti in 0..a.tracks.len() {
                    rows.push(Row::Track(ai, ti));
                }
            }
            PlaylistModel { rows }
        }

        fn index_of(&self, ai: usize, ti: usize) -> Option<usize> {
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

    // ---- the main window ----

    #[derive(Default)]
    struct Ids {
        caption: Option<WidgetId>,
        lcd: Option<WidgetId>,
        lyric: Option<WidgetId>,
        seek: Option<WidgetId>,
        speaker: Option<WidgetId>,
        volume: Option<WidgetId>,
        prev: Option<WidgetId>,
        play: Option<WidgetId>,
        next: Option<WidgetId>,
        shuffle: Option<WidgetId>,
        repeat: Option<WidgetId>,
        lyrics: Option<WidgetId>,
        tabs: Option<WidgetId>,
        picker: Option<WidgetId>,
        search: Option<WidgetId>,
        list: Option<WidgetId>,
        add: Option<WidgetId>,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Repeat {
        Off,
        All,
        One,
    }

    struct Main {
        ids: Ids,
        playing: bool,
        repeat: Repeat,
        muted: bool,
        volume: f32,
        built: bool,
        edit: Option<wp_ui::edit::NativeEdit>,
        /// Fraction sung at start.
        sung: f32,
        /// Karaoke sweep: (steps of 1/200 done, stop after this many).
        sweep: Option<(u32, Option<u32>)>,
    }

    const LYRIC: &str = "灯塔在远方眨眼睛";
    const LYRIC_TR: &str = "The lighthouse blinks far away";

    thread_local! {
        static WINDOWS: RefCell<(Option<Window>, Option<Window>)> = const { RefCell::new((None, None)) };
    }

    fn caption_items(mini: bool) -> Vec<CapItem> {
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

    impl Main {
        fn build(&mut self, ui: &mut Ui) {
            let ids = &mut self.ids;
            ids.caption = Some(ui.add(CaptionBar::new(331.0, 1.0, caption_items(false))));

            let mut lcd = Lcd::new(c(80.0, 72.0, 250.0, 26.0));
            lcd.elapsed = seg7::lcd_time(POSITION);
            lcd.next = ALBUMS[NOW_ALBUM].tracks[NOW_TRACK + 1].0.to_string();
            lcd.total = format!("/ {}", seg7::duration(DURATION));
            lcd.next_tooltip = "Up next · 11 songs".into();
            ids.lcd = Some(ui.add(lcd));

            let mut ll = LyricLine::new(c(8.0, 104.0, 322.0, 22.0));
            ll.mode = LyricLineMode::Lyric {
                line: LYRIC.into(),
                translation: LYRIC_TR.into(),
                sung: self.sung,
            };
            ids.lyric = Some(ui.add(ll));

            let mut seek = SeekBar::new(c(8.0, 137.0, 228.0, 20.0));
            seek.value = POSITION as f32 / DURATION as f32;
            seek.duration = DURATION;
            ids.seek = Some(ui.add(seek));
            let mut spk = IconButton::new(c(252.0, 139.0, 16.0, 16.0), Icon::Speaker, C::Speaker);
            spk.base.tooltip = "Mute".into();
            ids.speaker = Some(ui.add(spk));
            let mut vol = Slider::new(c(274.0, 139.0, 56.0, 16.0), self.volume, 11.0);
            vol.base.tooltip = "Volume 70%".into();
            ids.volume = Some(ui.add(vol));

            let mut prev =
                RoundButton::new(c(8.0, 163.0, 24.0, 24.0), Transport::Prev, false, 10.0);
            prev.base.tooltip = "Previous".into();
            ids.prev = Some(ui.add(prev));
            let mut play =
                RoundButton::new(c(35.0, 159.0, 32.0, 32.0), Transport::Pause, true, 14.0);
            play.base.tooltip = "Pause".into();
            ids.play = Some(ui.add(play));
            let mut next =
                RoundButton::new(c(70.0, 163.0, 24.0, 24.0), Transport::Next, false, 10.0);
            next.base.tooltip = "Next".into();
            ids.next = Some(ui.add(next));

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
            ids.shuffle = Some(ui.add(shuffle));
            ids.repeat = Some(ui.add(repeat));
            ids.lyrics = Some(ui.add(lyrics));

            let tabs = vec![
                (Icon::Playlist, "Playlist".to_string()),
                (Icon::Albums, "Albums".to_string()),
                (Icon::Songs, "Songs".to_string()),
                (Icon::History, "History".to_string()),
            ];
            ids.tabs = Some(ui.add(Tabs::new(c(0.0, 194.0, 338.0, 24.0), tabs, 0)));
            let mut picker = Combo::new(c(8.0, 221.0, 118.0, 22.0), PLAYLIST);
            picker.playing = true;
            ids.picker = Some(ui.add(picker));
            ids.search = Some(ui.add(SearchBox::new(
                c(131.0, 221.0, 199.0, 22.0),
                &format!("Search in {PLAYLIST}"),
            )));

            let model = PlaylistModel::new();
            let playing = model.index_of(NOW_ALBUM, NOW_TRACK);
            let selected = model.index_of(1, 1);
            let hover = model.index_of(1, 3);
            let mut list = ListView::new(c(0.0, 246.0, 338.0, 368.0), model);
            list.playing = playing;
            list.selected = selected;
            list.hover = hover; // the mockup shows Letters Home hovered
            list.set_scroll_extent(368.0 * 336.0 / 150.0); // thumb as drawn in the mockup
            ids.list = Some(ui.add(list));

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
            ids.add = Some(ui.add(add));
            self.built = true;
        }

        fn refresh_caption_tooltips(&self, ui: &mut Ui) {
            if let Some(id) = self.ids.caption {
                ui.update::<CaptionBar, _>(id, |cb| cb.items[0].tooltip = theme::skin_tooltip());
                ui.refresh_tooltip();
            }
        }
    }

    fn header_texts(p: &mut Painter) {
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

    impl Handler for Main {
        fn layout(&mut self, ui: &mut Ui, _w: f32, h: f32) {
            if !self.built {
                self.build(ui);
            }
            // Height-only resize: the list and the bottom strip follow the
            // bottom edge.
            let list_h = (h - 1.0 - 246.0 - 24.0 - 1.0).max(0.0);
            if let Some(id) = self.ids.list {
                ui.set_rect(id, c(0.0, 246.0, 338.0, list_h));
                ui.update::<ListView, _>(id, |l| {
                    l.set_scroll(l.scroll());
                    l.set_scroll_extent(368.0 * 336.0 / 150.0);
                });
            }
            if let Some(id) = self.ids.add {
                let r = ui
                    .get::<Button>(id)
                    .map(|b| b.base.rect)
                    .unwrap_or_default();
                ui.set_rect(id, Rect::xywh(r.l, h - 1.0 - 22.0, r.w(), 20.0));
            }
        }

        fn paint(&mut self, ui: &Ui, p: &mut Painter) {
            let (_, h) = ui.size();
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

        fn paint_over(&mut self, ui: &Ui, p: &mut Painter) {
            let (w, h) = ui.size();
            skin::window_border(p, w, h);
        }

        fn hit_test(&mut self, ui: &Ui, x: f32, y: f32) -> Option<Hit> {
            let (w, h) = ui.size();
            if x >= w - 16.0 && y >= h - 16.0 {
                return Some(Hit::Grip);
            }
            None
        }

        fn event(&mut self, ui: &mut Ui, e: Event) {
            let ids = &self.ids;
            match e.kind {
                EventKind::Custom(i) if Some(e.id) == ids.caption => match i {
                    0 => {
                        window::flip_theme();
                        self.refresh_caption_tooltips(ui);
                    }
                    1 => {
                        let id = e.id;
                        ui.update::<CaptionBar, _>(id, |cb| {
                            cb.latched = if cb.latched.is_some() { None } else { Some(1) }
                        });
                    }
                    2 => open_mini(ui),
                    3 => ui.minimize(),
                    _ => ui.close(),
                },
                EventKind::Clicked if Some(e.id) == ids.play => {
                    self.playing = !self.playing;
                    let playing = self.playing;
                    ui.update::<RoundButton, _>(e.id, |b| {
                        b.glyph = if playing {
                            Transport::Pause
                        } else {
                            Transport::Play
                        };
                        b.base.tooltip = if playing {
                            "Pause".into()
                        } else {
                            "Play".into()
                        };
                    });
                }
                EventKind::Toggled(on) if Some(e.id) == ids.shuffle => {
                    ui.update::<Button, _>(e.id, |b| {
                        b.base.tooltip = if on {
                            "Shuffle: on".into()
                        } else {
                            "Shuffle: off".into()
                        }
                    });
                }
                EventKind::Clicked if Some(e.id) == ids.repeat => {
                    self.repeat = match self.repeat {
                        Repeat::Off => Repeat::All,
                        Repeat::All => Repeat::One,
                        Repeat::One => Repeat::Off,
                    };
                    let r = self.repeat;
                    ui.update::<Button, _>(e.id, |b| {
                        b.checked = r != Repeat::Off;
                        b.icon = Some(if r == Repeat::One {
                            Icon::RepeatOne
                        } else {
                            Icon::Repeat
                        });
                        b.base.tooltip = match r {
                            Repeat::Off => "Repeat: off (click: all)",
                            Repeat::All => "Repeat: all (click: one song)",
                            Repeat::One => "Repeat: one song (click: off)",
                        }
                        .into();
                    });
                    ui.refresh_tooltip();
                }
                EventKind::Clicked if Some(e.id) == ids.speaker => {
                    self.muted = !self.muted;
                    let m = self.muted;
                    ui.update::<IconButton, _>(e.id, |b| {
                        b.icon = if m { Icon::SpeakerMuted } else { Icon::Speaker };
                        b.base.tooltip = if m { "Unmute".into() } else { "Mute".into() };
                    });
                    if let Some(v) = ids.volume {
                        ui.update::<Slider, _>(v, |s| s.muted = m);
                    }
                }
                EventKind::Changed { value, .. } if Some(e.id) == ids.volume => {
                    self.volume = value;
                    ui.update::<Slider, _>(e.id, |s| {
                        s.base.tooltip = format!("Volume {}%", (value * 100.0).round())
                    });
                    ui.refresh_tooltip();
                }
                EventKind::Changed { value, dragging } if Some(e.id) == ids.seek => {
                    let secs = if dragging {
                        (value * DURATION as f32).round() as u32
                    } else {
                        POSITION
                    };
                    if let Some(l) = ids.lcd {
                        ui.update::<Lcd, _>(l, |l| l.elapsed = seg7::lcd_time(secs));
                    }
                }
                EventKind::Clicked if Some(e.id) == ids.search => {
                    // A native EDIT over the field for typing (IME, caret,
                    // clipboard); removed again when it loses focus empty.
                    if self.edit.is_none() {
                        let r = ui
                            .get::<SearchBox>(e.id)
                            .map(|s| s.edit_rect())
                            .unwrap_or_default();
                        self.edit =
                            wp_ui::edit::NativeEdit::create(ui.hwnd(), 1001, r, ui.dpi(), 12.0);
                        ui.update::<SearchBox, _>(e.id, |s| s.focused_edit = true);
                    }
                    if let Some(ed) = &self.edit {
                        // SAFETY: focuses our own child window.
                        unsafe {
                            let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(
                                ed.hwnd(),
                            ));
                        }
                    }
                }
                EventKind::Clicked if Some(e.id) == ids.lcd => {
                    ui.update::<Lcd, _>(e.id, |l| l.open = !l.open);
                }
                EventKind::RowActivated(i) if Some(e.id) == ids.list => {
                    ui.update::<ListView, _>(e.id, |l| l.playing = Some(i));
                }
                _ => {}
            }
        }

        fn context_menu(
            &mut self,
            _ui: &mut Ui,
            _screen: (i32, i32),
            _at: Option<(f32, f32)>,
            _w: Option<WidgetId>,
        ) -> bool {
            true // the settings menu popup is the app's (not part of this demo)
        }

        fn tick(&mut self, ui: &mut Ui, _dt: f32) {
            let Some((step, stop)) = self.sweep else {
                return ui.stop_animation();
            };
            let step = if stop.is_none() && step >= 200 {
                0
            } else {
                step + 1
            };
            self.sweep = (stop != Some(step)).then_some((step, stop));
            // As the app does it: a new mode with the next 1/200 sung.
            let mode = LyricLineMode::Lyric {
                line: LYRIC.into(),
                translation: LYRIC_TR.into(),
                sung: step as f32 / 200.0,
            };
            if let Some(id) = self.ids.lyric {
                ui.update::<LyricLine, _>(id, |ll| ll.mode = mode);
            }
        }

        fn timer(&mut self, ui: &mut Ui, id: usize) {
            if id == window::USER_TIMER_BASE + 1 {
                ui.kill_timer(id);
                if self.edit.as_ref().is_some_and(|e| e.text().is_empty()) {
                    self.edit = None;
                    if let Some(s) = self.ids.search {
                        ui.update::<SearchBox, _>(s, |s| s.focused_edit = false);
                    }
                }
            }
        }

        fn message(
            &mut self,
            ui: &mut Ui,
            msg: u32,
            wp: windows::Win32::Foundation::WPARAM,
            lp: windows::Win32::Foundation::LPARAM,
        ) -> Option<windows::Win32::Foundation::LRESULT> {
            use windows::Win32::UI::WindowsAndMessaging::{WM_COMMAND, WM_CTLCOLOREDIT};
            const EN_CHANGE: usize = 0x0300;
            const EN_KILLFOCUS: usize = 0x0200;
            let theme = ui.theme();
            let ed = self.edit.as_mut()?;
            match msg {
                WM_CTLCOLOREDIT => ed.ctl_color(wp, lp, &theme),
                WM_COMMAND if wp.0 & 0xFFFF == 1001 => {
                    let text = ed.text();
                    let code = wp.0 >> 16;
                    if code == EN_CHANGE {
                        if let Some(id) = self.ids.search {
                            ui.update::<SearchBox, _>(id, |s| s.text = text);
                        }
                    } else if code == EN_KILLFOCUS && text.is_empty() {
                        // Not from inside the EDIT's own notification.
                        ui.set_timer(window::USER_TIMER_BASE + 1, 1);
                    }
                    Some(windows::Win32::Foundation::LRESULT(0))
                }
                _ => None,
            }
        }

        fn key(&mut self, ui: &mut Ui, key: window::Key) -> bool {
            if key.vk == b'T' as u16 && key.ctrl {
                window::flip_theme();
                self.refresh_caption_tooltips(ui);
                return true;
            }
            false
        }
    }

    // ---- the mini window ----

    struct Mini {
        built: bool,
    }

    impl Handler for Mini {
        fn layout(&mut self, ui: &mut Ui, _w: f32, _h: f32) {
            if self.built {
                return;
            }
            self.built = true;
            ui.add(CaptionBar::new(359.0 - 6.0, 1.0, caption_items(true)));
            ui.add(RoundButton::new(
                c(194.0, 18.0, 26.0, 26.0),
                Transport::Prev,
                false,
                11.0,
            ));
            ui.add(RoundButton::new(
                c(224.0, 14.0, 34.0, 34.0),
                Transport::Pause,
                true,
                15.0,
            ));
            ui.add(RoundButton::new(
                c(262.0, 18.0, 26.0, 26.0),
                Transport::Next,
                false,
                11.0,
            ));
            let mut spk = IconButton::new(c(292.0, 23.0, 16.0, 16.0), Icon::Speaker, C::Speaker);
            spk.base.tooltip = "Mute".into();
            ui.add(spk);
            ui.add(Slider::new(c(311.0, 23.0, 40.0, 16.0), 0.7, 11.0));
        }

        fn paint(&mut self, ui: &Ui, p: &mut Painter) {
            let (w, h) = ui.size();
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

        fn paint_over(&mut self, ui: &Ui, p: &mut Painter) {
            let (w, h) = ui.size();
            skin::window_border(p, w, h);
        }

        fn destroyed(&mut self, _ui: &mut Ui) {
            // Closing the mini window quits unless it hands back to the full one.
            let main_visible = WINDOWS.with(|ws| {
                ws.borrow()
                    .0
                    .as_ref()
                    .is_some_and(|m| m.alive() && m.visible())
            });
            if !main_visible {
                window::quit(0);
            }
        }

        fn event(&mut self, ui: &mut Ui, e: Event) {
            if let EventKind::Custom(i) = e.kind {
                if i == 0 {
                    back_to_full(ui);
                } else {
                    ui.close();
                }
            }
        }
    }

    fn open_mini(main_ui: &mut Ui) {
        let opts = WindowOptions {
            title: "WinPlayer".into(),
            size: (360.0, 64.0),
            topmost: true,
            ..WindowOptions::default()
        };
        if let Some(w) = Window::create(opts, Mini { built: false }) {
            w.show(true);
            main_ui.hide();
            WINDOWS.with(|ws| ws.borrow_mut().1 = Some(w));
        }
    }

    fn back_to_full(mini_ui: &mut Ui) {
        let main = WINDOWS.with(|ws| ws.borrow().0.clone());
        match main {
            Some(m) if m.alive() => {
                m.show(true);
                WINDOWS.with(|ws| ws.borrow_mut().1 = None);
                mini_ui.hide();
                mini_ui.close(); // posted: safe from inside our own handler
            }
            _ => {}
        }
    }

    fn arg_value(args: &[String], name: &str) -> Option<String> {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1).cloned())
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().collect();
        window::init();
        if let Some(t) = arg_value(&args, "--theme") {
            window::set_theme_mode(Mode::from_setting(&t));
        }
        let mini = args.iter().any(|a| a == "--mini");
        let pos = arg_value(&args, "--pos").and_then(|p| {
            let (x, y) = p.split_once(',')?;
            Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
        });
        let fraction = |name| {
            arg_value(&args, name)
                .and_then(|v| v.parse::<f32>().ok())
                .map(|v| v.clamp(0.0, 1.0))
        };
        let sung = fraction("--sung");
        let sweep = match fraction("--sweep-to") {
            Some(to) => Some((0, Some((to * 200.0).round() as u32))),
            None => args.iter().any(|a| a == "--sweep").then_some((0, None)),
        };
        if mini {
            let opts = WindowOptions {
                title: "WinPlayer".into(),
                size: (360.0, 64.0),
                pos,
                topmost: true,
                ..WindowOptions::default()
            };
            let Some(w) = Window::create(opts, Mini { built: false }) else {
                return;
            };
            w.show(true);
            WINDOWS.with(|ws| ws.borrow_mut().1 = Some(w));
        } else {
            let opts = WindowOptions {
                title: "WinPlayer".into(),
                size: (340.0, 640.0),
                pos,
                resize: Resize::Vertical,
                min_size: (340.0, 480.0),
                quit_on_close: true,
                ..WindowOptions::default()
            };
            let handler = Main {
                ids: Ids::default(),
                playing: true,
                repeat: Repeat::All,
                muted: false,
                volume: 0.7,
                built: false,
                edit: None,
                sung: sung.unwrap_or(0.45),
                sweep,
            };
            let Some(w) = Window::create(opts, handler) else {
                return;
            };
            w.show(true);
            if sweep.is_some() {
                w.with::<Main, _>(|_, ui| ui.start_animation());
            }
            WINDOWS.with(|ws| ws.borrow_mut().0 = Some(w));
        }
        let code = window::run();
        gfx::shutdown();
        std::process::exit(code);
    }
}
