//! The main window (340 × 640 by design, resizable both ways from
//! 340 × 480): title bar with the caption group, header (cover, title,
//! meta, LCD, slim lyric line), play bar, tabs or the Lyrics view bar, list
//! toolbar, the list / Lyrics view / empty state, and the bottom strip.
//! When a newer version is known, a one-line banner ([`Banner`]: "Version
//! 2.1.0 is available", an Update or Download link and a × to dismiss it) sits
//! directly under the title bar: everything below moves down by its
//! height ([`MainWin::top`]) and the list / Lyrics view give that height
//! up, so the window keeps its size. Without a notice there is no banner
//! and the layout is the design's.
//!
//! Coordinates: the design measures inside the 1px window border, so a
//! mockup box (x, y) is client (x + 1, y + 1); see [`c`].
//!
//! Width: at 340 the layout is the design's. A wider window keeps every
//! design measure and gives the extra width (the *stretch*, `x` in
//! [`MainWin::place`]) to what holds text or a track: the header's title,
//! meta and LCD, the lyric line, the seek bar, the search box, the list
//! rows and the Lyrics view. The cover, the transport buttons, Shuffle /
//! Repeat, the tabs and the playlist picker stay where they are at the
//! left; the caption group, the volume group, the Lyrics toggle, the scroll
//! bar, the status text and the size grip stay on the right gutter; the
//! empty states stay centred. Resizing only re-places widgets
//! ([`MainWin::place`]) and repaints.

use std::any::Any;
use std::rc::Rc;
use std::time::{Duration, Instant};

use wp_ui::keys::{
    VK_BACK, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_UP,
};

use wp_ui::geom::Rect;
use wp_ui::gfx::TextStyle;
use wp_ui::icons::{self, Icon, Transport};
use wp_ui::paint::Painter;
use wp_ui::seg7;
use wp_ui::skin::{self, CapKind};
use wp_ui::theme::{self, Font, C, G};
use wp_ui::widgets::*;
use wp_ui::window::{
    self, CloseBy, Cx, Event, EventKind, Handler, Hit, Key, MouseButton, PlaceEvent, Ui, Widget,
    WidgetBase, WidgetId, WinId,
};

use crate::shell::front;

use super::bars;
use super::draw::{self, Frame};
use super::input::{self, Input, InputEvent, InputKind, InputOwner};
use super::list::{List, ListOut};
use super::lyrics::{Content, LyricsView};
use super::metrics;
use super::model::*;
use super::popup::{album_sort_label, Anchor, Kind, PopupReq, PromptFor};
use super::screens::{Demo, Do, Owner, Shared, Snap};
use super::text::{self, tr};

/// Client rectangle of a mockup box (the mockup measures inside the border).
pub(super) fn c(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::xywh(x + 1.0, y + 1.0, w, h)
}

const TIMER_EDIT: usize = window::USER_TIMER_BASE + 1;

/// [`Banner`]'s events (`EventKind::Custom`).
const BANNER_OPEN: u32 = 0;
const BANNER_DISMISS: u32 = 1;
const BANNER_INSTALL: u32 = 2;
const BANNER_CANCEL: u32 = 3;

/// For so long after the banner changed under the pointer it takes no click:
/// the second one of a double click was meant for what was there before.
const BANNER_REST: Duration = Duration::from_millis(500);

/// An invisible clickable area (the header cover). Emits `Clicked`.
pub(super) struct Hotspot {
    pub base: WidgetBase,
}

impl Widget for Hotspot {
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
    fn paint(&self, _p: &mut Painter) {}
    fn mouse_up(&mut self, cx: &mut Cx, _x: f32, _y: f32, inside: bool) {
        if inside {
            cx.emit(EventKind::Clicked);
        }
    }
}

/// A name in the header that leads to its album or artist: underlined under
/// the pointer. (The window paints the text.)
struct Link {
    base: WidgetBase,
    to: Option<Command>,
}

impl Widget for Link {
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
        if self.base.hovered {
            let r = self.base.rect;
            let line = Rect::new(r.l, r.b - 2.0, r.r, r.b - 1.0);
            p.fill_rect(line, p.theme.c(C::HeaderTitle));
        }
    }
    fn mouse_up(&mut self, cx: &mut Cx, _x: f32, _y: f32, inside: bool) {
        if inside {
            cx.emit(EventKind::Clicked);
        }
    }
}

/// A part of the [`Banner`] under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BannerPart {
    Text,
    Link,
    Close,
}

/// The update banner: an info bar under the title bar with an icon, the
/// text ("Version 2.1.0 is available"), a link-style "Update" (or
/// "Download", where the program cannot update itself) and a ×. During an
/// update the text says how far it is and × cancels; if it did not work, the
/// text says why and the link is "Download". Emits
/// `Custom(BANNER_OPEN)`, `Custom(BANNER_INSTALL)`, `Custom(BANNER_CANCEL)`
/// and `Custom(BANNER_DISMISS)`. It is not a
/// Tab stop and a click on it leaves the keyboard focus where it is.
/// Invisible (so neither drawn nor hit) while there is no notice.
pub(super) struct Banner {
    pub base: WidgetBase,
    /// What is shown, as the model gave it.
    info: Option<UpdateInfo>,
    text: String,
    /// Widths of the text and of the link's label (measured when set).
    text_w: f32,
    link_w: f32,
    hover: Option<BannerPart>,
    down: Option<BannerPart>,
    /// When another state came.
    changed: Option<Instant>,
}

impl Banner {
    fn new() -> Banner {
        let mut base = WidgetBase::new(Rect::xywh(
            1.0,
            metrics::bands(0.0, 0.0).banner,
            metrics::MIN_W - 2.0,
            metrics::BANNER_H,
        ));
        base.visible = false;
        Banner {
            base,
            info: None,
            text: String::new(),
            text_w: 0.0,
            link_w: 0.0,
            hover: None,
            down: None,
            changed: None,
        }
    }

    fn font() -> TextStyle {
        TextStyle::role(Font::StatusButton)
    }

    fn step(&self) -> UpdateStep {
        self.info.as_ref().map(|u| u.step).unwrap_or_default()
    }

    /// What the link does (an event), if there is one now.
    fn link(&self) -> Option<u32> {
        let u = self.info.as_ref()?;
        match u.step {
            UpdateStep::Offer if u.install => Some(BANNER_INSTALL),
            UpdateStep::Offer | UpdateStep::Failed(_) => u.has_link.then_some(BANNER_OPEN),
            _ => None,
        }
    }

    fn link_label(&self) -> &'static str {
        match self.link() {
            Some(BANNER_INSTALL) => tr("Update", "更新"),
            _ => tr("Download", "下载"),
        }
    }

    /// Shows `u` (measures its text once).
    fn set(&mut self, u: &UpdateInfo) {
        let kind = |s| std::mem::discriminant(&s);
        if self.info.is_some() && kind(self.step()) != kind(u.step) {
            self.changed = Some(Instant::now());
            self.down = None;
        }
        self.text = banner_text(&u.version, u.step);
        self.text_w = draw::text_w(&self.text, &Self::font().no_ellipsis());
        self.info = Some(u.clone());
        self.link_w = draw::text_w(self.link_label(), &Self::font().no_ellipsis());
    }

    fn parts(&self) -> metrics::BannerParts {
        let link = self.link().is_some();
        // The bar spans the window inside its 1px border.
        metrics::banner_parts(self.base.rect.r + 1.0, link.then_some(self.link_w))
    }

    fn part_at(&self, x: f32, y: f32) -> Option<BannerPart> {
        if !self.base.rect.contains(x, y) {
            return None;
        }
        let p = self.parts();
        let within = |(l, r): (f32, f32)| x >= l && x < r;
        if within(p.close) && self.step() != UpdateStep::Restarting {
            Some(BannerPart::Close)
        } else if p.link.is_some_and(within) {
            Some(BannerPart::Link)
        } else if x >= p.icon.0 && x < p.text.1.min(p.text.0 + self.text_w) {
            Some(BannerPart::Text)
        } else {
            None
        }
    }
}

impl Widget for Banner {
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

    fn paint_bounds(&self) -> Rect {
        self.base.rect
    }

    fn paint(&self, p: &mut Painter) {
        let t = p.theme;
        let r = self.base.rect;
        let parts = self.parts();
        p.fill_rect(r, t.g(G::Notice));
        p.hline(r.l, r.r, r.t, t.c(C::NoticeBorder));
        p.hline(r.l, r.r, r.t + 1.0, t.c(C::NoticeHighlight));
        p.hline(r.l, r.r, r.b - 1.0, t.c(C::NoticeBorder));
        icons::draw(
            p,
            Icon::Info,
            Rect::xywh(parts.icon.0, r.t + 5.0, 14.0, 14.0),
            wp_ui::theme::Rgba::WHITE,
        );
        let (top, bottom) = (r.t + 1.0, r.b - 1.0);
        let font = Self::font();
        if parts.text.1 > parts.text.0 {
            p.text(
                &self.text,
                Rect::new(parts.text.0, top, parts.text.1, bottom),
                &font,
                t.c(C::NoticeText),
            );
        }
        let held = |part| self.base.pressed && self.down == Some(part) && self.hover == Some(part);
        if let Some((l, right)) = parts.link {
            let dy = if held(BannerPart::Link) { 1.0 } else { 0.0 };
            let col = t.c(C::NoticeLink);
            p.text(
                self.link_label(),
                Rect::new(l + 3.0, top + dy, right, bottom + dy),
                &font.no_ellipsis(),
                col,
            );
            if self.hover == Some(BannerPart::Link) {
                p.hline(l + 3.0, right - 3.0, r.t + 18.0 + dy, col);
            }
        }
        if self.step() == UpdateStep::Restarting {
            return; // too late to cancel
        }
        let cb = Rect::new(parts.close.0, r.t + 4.0, parts.close.1, r.t + 20.0);
        if self.hover == Some(BannerPart::Close) {
            p.fill_round(cb, 2.0, t.c(C::NoticeCloseHoverBg));
        }
        let dy = if held(BannerPart::Close) { 1.0 } else { 0.0 };
        icons::draw(
            p,
            Icon::Remove,
            Rect::xywh(cb.l + 4.0, cb.t + 4.0 + dy, 8.0, 8.0),
            t.c(if self.hover == Some(BannerPart::Close) {
                C::NoticeText
            } else {
                C::NoticeClose
            }),
        );
    }

    fn mouse_down(&mut self, cx: &mut Cx, x: f32, y: f32) {
        let resting = self.changed.is_some_and(|t| t.elapsed() < BANNER_REST);
        self.down = self.part_at(x, y).filter(|_| !resting);
        cx.invalidate();
    }

    fn mouse_move(&mut self, cx: &mut Cx, x: f32, y: f32) {
        let h = self.part_at(x, y);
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

    fn capture_lost(&mut self, cx: &mut Cx) {
        self.down = None;
        cx.invalidate();
    }

    fn mouse_up(&mut self, cx: &mut Cx, x: f32, y: f32, inside: bool) {
        let down = self.down.take();
        if inside && down.is_some() && down == self.part_at(x, y) {
            match down {
                Some(BannerPart::Link) => {
                    if let Some(e) = self.link() {
                        cx.emit(EventKind::Custom(e));
                    }
                }
                Some(BannerPart::Close) => {
                    let e = match self.step() {
                        UpdateStep::Downloading(_) => BANNER_CANCEL,
                        _ => BANNER_DISMISS,
                    };
                    cx.emit(EventKind::Custom(e));
                }
                _ => {}
            }
        }
        cx.invalidate();
    }

    fn tooltip(&self) -> Option<String> {
        let u = self.info.as_ref()?;
        match self.hover? {
            BannerPart::Link if self.link() == Some(BANNER_INSTALL) => Some(
                tr(
                    "Download it, put it in place and restart WinPlayer",
                    "下载并安装新版本，然后重启 WinPlayer",
                )
                .to_owned(),
            ),
            BannerPart::Link => Some(tr("Open the download page", "打开下载页面").to_owned()),
            BannerPart::Close if matches!(u.step, UpdateStep::Downloading(_)) => {
                Some(tr("Cancel", "取消").to_owned())
            }
            BannerPart::Close
                if matches!(
                    u.step,
                    UpdateStep::Checking | UpdateStep::Latest | UpdateStep::NoAnswer
                ) =>
            {
                Some(tr("Hide", "隐藏").to_owned())
            }
            BannerPart::Close => Some(
                tr(
                    "Hide (do not mention this version again)",
                    "隐藏（不再提示这个版本）",
                )
                .to_owned(),
            ),
            BannerPart::Text if matches!(u.step, UpdateStep::Failed(_)) => {
                Some(text::update_failed_tip(&u.version))
            }
            BannerPart::Text => banner_tooltip(
                &self.text,
                &u.notes,
                self.text_w > self.parts().text.1 - self.parts().text.0,
            ),
        }
    }
}

/// The line between the side list and the songs, to drag (sends where it goes
/// as [`EventKind::Scrolled`]).
struct Divider {
    base: WidgetBase,
    /// Where it was taken, from its left edge.
    at: f32,
}

/// Width of the [`Divider`], and where its line is in it.
const DIVIDER_W: f32 = 6.0;
const DIVIDER_LINE: f32 = 2.0;
/// It was let go, or double-clicked.
const DIVIDER_DONE: u32 = 0;
const DIVIDER_RESET: u32 = 1;

impl Widget for Divider {
    fn base(&self) -> &WidgetBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut WidgetBase {
        &mut self.base
    }
    fn slides(&self) -> bool {
        true
    }
    fn paint(&self, p: &mut Painter) {
        if self.base.hovered || self.base.pressed {
            let r = self.base.rect;
            let l = r.l + DIVIDER_LINE - 0.5;
            p.fill_rect(
                Rect::new(l, r.t, l + 2.0, r.b),
                p.theme.c(C::BtnHoverBorder),
            );
        }
    }
    fn mouse_down(&mut self, _cx: &mut Cx, x: f32, _y: f32) {
        self.at = x - self.base.rect.l;
    }
    fn mouse_move(&mut self, cx: &mut Cx, x: f32, _y: f32) {
        if self.base.pressed {
            let line = x - self.at + DIVIDER_LINE;
            cx.emit(EventKind::Scrolled(line.into()));
        }
    }
    fn mouse_up(&mut self, cx: &mut Cx, _x: f32, _y: f32, _inside: bool) {
        cx.emit(EventKind::Custom(DIVIDER_DONE));
    }
    fn capture_lost(&mut self, cx: &mut Cx) {
        cx.emit(EventKind::Custom(DIVIDER_DONE));
    }
    fn double_click(&mut self, cx: &mut Cx, _x: f32, _y: f32) {
        cx.emit(EventKind::Custom(DIVIDER_RESET));
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Default, Clone, Copy)]
struct Ids {
    caption: Option<WidgetId>,
    cover: Option<WidgetId>,
    /// The [`Link`]s: title, album, artists.
    links: [Option<WidgetId>; 6],
    lcd: Option<WidgetId>,
    lline: Option<WidgetId>,
    seek: Option<WidgetId>,
    speaker: Option<WidgetId>,
    volume: Option<WidgetId>,
    prev: Option<WidgetId>,
    play: Option<WidgetId>,
    next: Option<WidgetId>,
    shuffle: Option<WidgetId>,
    repeat: Option<WidgetId>,
    lyrics_btn: Option<WidgetId>,
    tabs: Option<WidgetId>,
    back: Option<WidgetId>,
    picker: Option<WidgetId>,
    album_back: Option<WidgetId>,
    search: Option<WidgetId>,
    side_btn: Option<WidgetId>,
    list: Option<WidgetId>,
    /// The side list.
    side: Option<WidgetId>,
    divider: Option<WidgetId>,
    lyrics: Option<WidgetId>,
    open_folder: Option<WidgetId>,
    empty_add: Option<WidgetId>,
    add: Option<WidgetId>,
    locate: Option<WidgetId>,
    /// The update banner under the title bar.
    banner: Option<WidgetId>,
}

impl Ids {
    /// The widgets that move down with the update banner and are not
    /// placed afresh by [`MainWin::place`].
    fn below_banner(&self) -> [Option<WidgetId>; 20] {
        [
            self.cover,
            self.lcd,
            self.lline,
            self.seek,
            self.speaker,
            self.volume,
            self.prev,
            self.play,
            self.next,
            self.shuffle,
            self.repeat,
            self.lyrics_btn,
            self.tabs,
            self.back,
            self.side_btn,
            self.picker,
            self.album_back,
            self.search,
            self.open_folder,
            self.empty_add,
        ]
    }
}

/// The main window's handler.
pub(super) struct MainWin {
    sh: Rc<Shared>,
    built: bool,
    ids: Ids,
    snap: Option<Rc<Snap>>,
    edit: Option<Input>,
    /// Seek knob held: the LCD shows this time.
    seek_drag: Option<f64>,
    /// Last whole second shown in the LCD.
    shown_secs: i64,
    /// Current client size (DIPs).
    w: f32,
    h: f32,
    /// Height of the update banner now (0 without one): how far
    /// everything under the title bar is moved down from the design.
    top: f32,
    /// Width of the side list (0 without).
    side_w: f32,
    /// The width it is being dragged to.
    side_drag: Option<f32>,
    /// The window before the side list opened.
    before_side: Option<BeforeSide>,
    /// The least size of the window now.
    least: (f32, f32),
    /// Left edge of the search box (mockup x): after the picker, after the
    /// album page's Back button, or on the gutter.
    search_l: f32,
    /// Room for the side list's arrow, first in the toolbar.
    side_btn_w: f32,
    /// What the slim lyric line shows (lyrics identity, line, sung step),
    /// so a tick that changes nothing allocates nothing.
    lline_key: Option<(usize, usize, u32)>,
    /// Moves the jumping bars of the LCD.
    bars: bars::Runner,
}

/// The LCD's jumping bars.
const LCD_BARS: bars::BarsOf<Lcd> = Lcd::bars_mut;

fn caption_items() -> Vec<CapItem> {
    let item = |kind, w, tip: String| CapItem {
        kind,
        w,
        tooltip: tip,
    };
    // The pin is first: at the outer end it leaves the others where the
    // design has them.
    let mut items = vec![
        item(CapKind::Pin, 26.0, pin_tooltip(false).into()),
        item(CapKind::Skin, 26.0, skin_tooltip()),
        item(CapKind::Settings, 34.0, tr("Settings", "设置").into()),
        item(CapKind::Mini, 26.0, tr("Mini mode", "迷你模式").into()),
        item(
            CapKind::Minimize,
            26.0,
            text::tray_only::minimise(false).into(),
        ),
        item(CapKind::Close, 38.0, tr("Close", "关闭").into()),
    ];
    if !front::on_top_support().0 {
        items.remove(0); // (a tiling window manager)
    }
    items
}

/// What button `i` of the caption group is.
fn caption_kind(ui: &Ui, id: WidgetId, i: u32) -> CapKind {
    let it = ui
        .get::<CaptionBar>(id)
        .and_then(|cb| cb.items.get(i as usize));
    it.map_or(CapKind::Close, |it| it.kind)
}

pub(super) fn skin_tooltip() -> String {
    let name = text::skin_name(theme::mode());
    if text::is_chinese() {
        format!("皮肤：{name}")
    } else {
        format!("Skin: {name}")
    }
}

/// The close button's tooltip: it says so when the music goes on.
pub(super) fn close_tooltip(s: &SettingsState) -> &'static str {
    text::closing::tooltip(s.background.filter(|_| s.close_to_tray))
}

/// The tabs of the strip.
fn shown_tabs(artists: bool) -> Vec<Tab> {
    let mut v = Tab::ALL.to_vec();
    v.retain(|&t| artists || t != Tab::Artists);
    v
}

fn tab_items(tabs: &[Tab]) -> Vec<(Icon, String)> {
    let icon = |t| match t {
        Tab::Playlist => Icon::Playlist,
        Tab::Albums => Icon::Albums,
        Tab::Artists => Icon::Artists,
        Tab::Songs => Icon::Songs,
        Tab::History => Icon::History,
    };
    let item = |&t: &Tab| (icon(t), tab_label(t).to_string());
    tabs.iter().map(item).collect()
}

/// What a list without rows says.
fn empty_list_text(v: &ViewState) -> &'static str {
    if !v.search.trim().is_empty() {
        return tr("No matches", "没有匹配的结果");
    }
    match v.tab {
        Tab::Playlist => tr("This playlist is empty", "这个歌单是空的"),
        Tab::History => tr("Nothing played yet", "还没有播放过歌曲"),
        Tab::Albums | Tab::Artists | Tab::Songs => tr("No songs here", "这里没有歌曲"),
    }
}

/// What the player says when it has nothing to play on.
fn no_sound_text() -> &'static str {
    tr(
        "Can't play: no working sound device",
        "无法播放：没有可用的声音设备",
    )
}

fn pin_tooltip(on: bool) -> &'static str {
    if on {
        tr("Always on top: on (click: off)", "总在最前：开（点击：关）")
    } else {
        tr("Always on top: off (click: on)", "总在最前：关（点击：开）")
    }
}

fn tab_label(t: Tab) -> &'static str {
    match t {
        Tab::Playlist => tr("Playlist", "歌单"),
        Tab::Albums => tr("Albums", "专辑"),
        Tab::Artists => tr("Artists", "歌手"),
        Tab::Songs => tr("Songs", "歌曲"),
        Tab::History => tr("History", "历史"),
    }
}

fn repeat_tip(r: Repeat) -> &'static str {
    match r {
        Repeat::Off => tr("Repeat: off (click: all)", "循环：关（点击：列表循环）"),
        Repeat::All => tr("Repeat: all (click: one song)", "循环：列表（点击：单曲）"),
        Repeat::One => tr("Repeat: one song (click: off)", "循环：单曲（点击：关）"),
    }
}

fn summary_text(s: Summary) -> String {
    match s {
        Summary::None => String::new(),
        Summary::Songs { songs, seconds } => {
            format!("{} · {}", text::songs(songs), text::duration(seconds))
        }
        Summary::Albums { albums, songs } => {
            format!("{} · {}", text::albums(albums), text::songs(songs))
        }
        Summary::Artists { artists, songs } => {
            format!("{} · {}", text::artists(artists), text::songs(songs))
        }
        Summary::Library { songs } => format!("{} · A–Z", text::songs(songs)),
        Summary::History { plays, days } if days <= 1 => {
            // 0 days: no play times known (a history from the C++ app).
            let n = if text::is_chinese() {
                format!("{} 次播放", text::count(plays))
            } else if plays == 1 {
                "1 play".to_owned()
            } else {
                format!("{} plays", text::count(plays))
            };
            if days == 1 {
                format!("{n} · {}", tr("today", "今天"))
            } else {
                n
            }
        }
        Summary::History { plays, days } => {
            if text::is_chinese() {
                format!("{} 次播放 · 最近 {days} 天", text::count(plays))
            } else {
                format!("{} plays · last {days} days", text::count(plays))
            }
        }
    }
}

/// The update banner's text.
fn banner_text(version: &str, step: UpdateStep) -> String {
    match step {
        UpdateStep::Offer if text::is_chinese() => format!("有新版本 {version}"),
        UpdateStep::Offer => format!("Version {version} is available"),
        UpdateStep::Downloading(n) => format!("{} {n}%", tr("Downloading…", "正在下载…")),
        UpdateStep::Restarting => tr("Restarting…", "正在重启…").to_owned(),
        UpdateStep::Failed(f) => text::update_failed(f, version),
        UpdateStep::Checking => tr("Checking for updates…", "正在检查更新…").to_owned(),
        UpdateStep::Latest if text::is_chinese() => format!("已是最新版本（{version}）"),
        UpdateStep::Latest => format!("You have the newest version ({version})"),
        UpdateStep::NoAnswer => tr(
            "Could not check for updates. Are you online?",
            "无法检查更新，请检查网络连接",
        )
        .to_owned(),
    }
}

/// The tooltip of the banner's text: the release's note (one line, cut if
/// it is long); the text itself when it is cut off (`clipped`) and there
/// is no note; else none.
fn banner_tooltip(text: &str, notes: &str, clipped: bool) -> Option<String> {
    let notes = notes.trim();
    if notes.is_empty() {
        return clipped.then(|| text.to_owned());
    }
    let mut tip: String = notes.chars().take(80).collect();
    if tip.len() < notes.len() {
        tip.push('…');
    }
    Some(tip)
}

fn search_placeholder(s: &Snap) -> String {
    let v = &s.view;
    // (Beside the side list the search is for that one.)
    match (v.tab, v.page().filter(|_| !v.side)) {
        (Tab::Playlist, _) => {
            let name = s.shown_playlist().map_or("", |p| p.name.as_str());
            format!("{} {name}", tr("Search in", "搜索"))
        }
        (Tab::Albums | Tab::Artists, Some(a)) => format!("{} {a}", tr("Search in", "搜索")),
        (Tab::Albums, None) => tr("Search albums", "搜索专辑").into(),
        (Tab::Artists, None) => tr("Search artists", "搜索歌手").into(),
        (Tab::Songs, _) => tr(
            "Search all songs by title, artist or album",
            "按歌名、歌手或专辑搜索全部歌曲",
        )
        .into(),
        (Tab::History, _) => tr("Search what you played", "搜索播放过的歌曲").into(),
    }
}

/// The window before the side list opened.
struct BeforeSide {
    /// Its size, and the one it got.
    size: (f32, f32),
    opened: (f32, f32),
    /// Its corner in screen pixels, and where that went.
    from: (i32, i32),
    to: (i32, i32),
}

/// Width of the playlist (or album order) picker, and the left edge of the
/// search box beside it.
const PICKER_W: f32 = 118.0;
const SEARCH_BY_PICKER: f32 = 131.0;
/// Width of the arrow that shows and hides the side list.
const SIDE_BTN_W: f32 = 16.0;

impl MainWin {
    pub fn new(sh: Rc<Shared>) -> MainWin {
        MainWin {
            sh,
            built: false,
            ids: Ids::default(),
            snap: None,
            edit: None,
            seek_drag: None,
            shown_secs: -1,
            w: metrics::MIN_W,
            h: metrics::DEFAULT_H,
            top: 0.0,
            side_w: 0.0,
            side_drag: None,
            before_side: None,
            least: (metrics::MIN_W, metrics::MIN_H),
            search_l: 131.0,
            side_btn_w: 0.0,
            lline_key: None,
            bars: bars::Runner::default(),
        }
    }

    fn build(&mut self, ui: &mut Ui) {
        let ids = &mut self.ids;
        ids.caption = Some(ui.add(CaptionBar::new(331.0, 1.0, caption_items())));
        let mut cov = Hotspot {
            base: WidgetBase::new(c(8.0, 34.0, 64.0, 64.0)),
        };
        cov.base.tooltip = tr("Go to the album", "转到专辑").into();
        ids.cover = Some(ui.add(cov));
        for id in &mut ids.links {
            *id = Some(ui.add(Link {
                base: WidgetBase::new(Rect::default()),
                to: None,
            }));
        }
        ids.lcd = Some(ui.add(Lcd::new(c(80.0, 72.0, 250.0, 26.0))));
        let mut ll = LyricLine::new(c(8.0, 104.0, 322.0, 22.0));
        ll.base.tooltip = tr("Show full lyrics", "显示完整歌词").into();
        ids.lline = Some(ui.add(ll));

        ids.seek = Some(ui.add(SeekBar::new(c(8.0, 137.0, 228.0, 20.0))));
        let mut spk = IconButton::new(c(252.0, 139.0, 16.0, 16.0), Icon::Speaker, C::Speaker);
        spk.base.tooltip = tr("Mute", "静音").into();
        ids.speaker = Some(ui.add(spk));
        ids.volume = Some(ui.add(Slider::new(c(274.0, 139.0, 56.0, 16.0), 0.7, 11.0)));

        let mut prev = RoundButton::new(c(8.0, 163.0, 24.0, 24.0), Transport::Prev, false, 10.0);
        prev.base.tooltip = text::skip_tip(false);
        ids.prev = Some(ui.add(prev));
        let mut play = RoundButton::new(c(35.0, 159.0, 32.0, 32.0), Transport::Play, true, 14.0);
        play.base.tooltip = tr("Play (Space)", "播放 (空格)").into();
        ids.play = Some(ui.add(play));
        let mut next = RoundButton::new(c(70.0, 163.0, 24.0, 24.0), Transport::Next, false, 10.0);
        next.base.tooltip = text::skip_tip(true);
        ids.next = Some(ui.add(next));

        let mut shuffle = Button::toggle(
            c(109.0, 163.0, 0.0, 24.0),
            Icon::Shuffle,
            tr("Shuffle", "随机"),
        );
        let mut repeat = Button::new(
            c(0.0, 163.0, 0.0, 24.0),
            Some(Icon::Repeat),
            tr("Repeat", "循环"),
        );
        repeat.pad = (5.0, 6.0);
        repeat.icon_box = (18.0, 16.0);
        repeat.icon_advance = 16.0;
        let mut lyrics =
            Button::toggle(c(0.0, 163.0, 0.0, 24.0), Icon::Lyrics, tr("Lyrics", "歌词"));
        lyrics.base.tooltip = tr("Full lyrics", "完整歌词").into();
        // Fit rule (tokens playBar.controlRow.fit): icon-only Shuffle /
        // Repeat when the labels do not fit in 322.
        let (sw, rw, lw) = (
            shuffle.preferred_width(),
            repeat.preferred_width(),
            lyrics.preferred_width(),
        );
        let narrow = 8.0 + 86.0 + 4.0 + 7.0 + 4.0 + sw + 4.0 + rw + 4.0 + lw > 330.0;
        let (sw, rw) = if narrow {
            shuffle.label.clear();
            repeat.label.clear();
            (28.0, 28.0)
        } else {
            (sw, rw)
        };
        shuffle.base.rect = c(109.0, 163.0, sw, 24.0);
        repeat.base.rect = c(109.0 + sw + 4.0, 163.0, rw, 24.0);
        lyrics.base.rect = c(330.0 - lw, 163.0, lw, 24.0);
        ids.shuffle = Some(ui.add(shuffle));
        ids.repeat = Some(ui.add(repeat));
        ids.lyrics_btn = Some(ui.add(lyrics));

        let tabs = tab_items(&shown_tabs(false));
        ids.tabs = Some(ui.add(Tabs::new(c(0.0, 194.0, 338.0, 24.0), tabs, 0)));
        let back = Button::new(c(8.0, 197.0, 0.0, 24.0), Some(Icon::Back), "");
        ids.back = Some(ui.add(back));

        // (Its tooltip is set with its text.)
        let picker = Combo::new(c(8.0, 221.0, 118.0, 22.0), "");
        ids.picker = Some(ui.add(picker));
        let mut ab = Button::new(
            c(8.0, 221.0, 0.0, 22.0),
            Some(Icon::Back),
            tr("Albums", "专辑"),
        );
        ab.base.tooltip = tr("Back to all albums", "返回全部专辑").into();
        let w = ab.preferred_width();
        ab.base.rect = c(8.0, 221.0, w, 22.0);
        ids.album_back = Some(ui.add(ab));
        let mut search = SearchBox::new(c(131.0, 221.0, 199.0, 22.0), "");
        search.clear_tip = tr("Clear", "清除").into();
        ids.search = Some(ui.add(search));
        let mut sb = Button::new(c(8.0, 221.0, SIDE_BTN_W, 22.0), Some(Icon::SubMenu), "");
        sb.icon_box = (5.0, 9.0);
        sb.icon_advance = 5.0;
        sb.pad = (4.0, 4.0);
        ids.side_btn = Some(ui.add(sb));

        let mut list = List::new(self.sh.clone(), c(0.0, 246.0, 338.0, 368.0));
        list.scale = ui.scale();
        ids.list = Some(ui.add(list));
        let mut side = List::new(self.sh.clone(), c(0.0, 218.0, 180.0, 396.0));
        side.scale = ui.scale();
        side.side = true;
        ids.side = Some(ui.add(side));
        ids.divider = Some(ui.add(Divider {
            base: WidgetBase::new(Rect::new(0.0, 0.0, 0.0, 0.0)),
            at: 0.0,
        }));
        ids.lyrics = Some(ui.add(LyricsView::new(c(0.0, 224.0, 338.0, 390.0))));

        let mut of = Button::new(
            c(0.0, 430.0, 0.0, 28.0),
            Some(Icon::Folder),
            tr("Open song folder", "打开歌曲所在文件夹"),
        );
        of.pad = (9.0, 12.0);
        of.gap = 6.0;
        ids.open_folder = Some(ui.add(of));
        let mut ea = Button::new(
            c(0.0, 430.0, 0.0, 28.0),
            Some(Icon::FolderAdd),
            tr("Add music folder…", "添加音乐文件夹…"),
        );
        ea.pad = (9.0, 12.0);
        ea.gap = 6.0;
        ea.default = true;
        ids.empty_add = Some(ui.add(ea));

        let mut add = Button::new(
            c(5.0, 616.0, 0.0, 20.0),
            Some(Icon::FolderAdd),
            tr("Add music folder…", "添加音乐文件夹…"),
        );
        add.style = ButtonStyle::Flat;
        add.font = TextStyle::role(Font::StatusButton).no_ellipsis();
        add.pad = (3.0, 5.0);
        add.gap = 5.0;
        add.text_role = Some(C::StatusStrong);
        add.base.tooltip = tr("Add music folder", "添加音乐文件夹").into();
        let aw = add.preferred_width();
        add.base.rect = c(5.0, 616.0, aw, 20.0);
        ids.add = Some(ui.add(add));

        let mut locate = IconButton::new(c(0.0, 617.0, 18.0, 18.0), Icon::Locate, C::StatusText);
        locate.base.tooltip = tr("Locate song (Ctrl+L)", "定位歌曲 (Ctrl+L)").into();
        ids.locate = Some(ui.add(locate));

        // The update banner: hidden until a newer version is known.
        ids.banner = Some(ui.add(Banner::new()));

        // Explorer drops play.
        ui.accept_files(true);
        self.built = true;
    }

    /// The side list was opened or folded away. It opens like a drawer: the
    /// window gets wider by it, and narrower again, and the songs keep their
    /// width.
    fn side_switched(&mut self, ui: &mut Ui, on: bool) {
        self.limit_size(ui, on);
        if ui.is_minimized() {
            return;
        }
        let (w, h) = ui.size();
        let r = ui.window_rect();
        if !on {
            let before = self.before_side.take();
            let same = |a: f32, b: f32| (a - b).abs() < 1.0;
            let size = (
                match &before {
                    Some(b) if same(w, b.opened.0) => b.size.0,
                    // (Resized since, or open since an earlier start.)
                    _ => (w - metrics::side_width(w, self.side_chosen())).max(metrics::MIN_W),
                },
                match &before {
                    Some(b) if same(h, b.opened.1) => b.size.1,
                    _ => h,
                },
            );
            let near = ui.to_px(8.0);
            let to = match (before, ui.work_area()) {
                // Where it was, if nobody has moved it.
                (Some(b), _) if b.from != b.to && (r.left, r.top) == b.to => b.from,
                // At the right edge of the screen it stays there.
                (_, Some(wa)) if (r.right - wa.right).abs() <= near && r.left > wa.left => {
                    (r.right - ui.to_px(size.0), r.top)
                }
                _ => (r.left, r.top),
            };
            if to != (r.left, r.top) {
                ui.move_to(to.0, to.1);
            }
            ui.set_size(size.0, size.1);
            return;
        }
        let mut opened = (w + metrics::side_added(w, self.side_chosen()), h);
        if let Some(wa) = ui.work_area() {
            // No room on the screen: it takes its width from the songs.
            if ui.to_px(opened.0) > wa.right - wa.left {
                opened.0 = w;
            }
        }
        self.grow(ui, opened);
    }

    /// The width the side list is dragged to, or was.
    fn side_chosen(&self) -> Option<f32> {
        let saved = || self.snap.as_ref()?.settings.side_width;
        self.side_drag.or_else(|| saved().map(|w| w as f32))
    }

    /// The window can be made no smaller than what the side list needs while
    /// it is `on` (or than the screen, if that is smaller).
    fn limit_size(&mut self, ui: &mut Ui, on: bool) {
        let (mut w, mut h) = (metrics::MIN_W, metrics::MIN_H);
        if on {
            (w, h) = metrics::SIDE_MIN;
            if let Some(wa) = ui.work_area() {
                let s = ui.scale();
                w = w.min((wa.right - wa.left) as f32 / s).max(metrics::MIN_W);
                h = h.min((wa.bottom - wa.top) as f32 / s).max(metrics::MIN_H);
            }
        }
        self.least = (w, h);
        ui.set_min_size(w, h);
    }

    /// Gives the window this size, or the least it may have, and remembers
    /// what it was.
    fn grow(&mut self, ui: &mut Ui, (w, h): (f32, f32)) {
        let (size, r, least) = (ui.size(), ui.window_rect(), self.least);
        let opened = (w.max(least.0), h.max(least.1));
        let from = (r.left, r.top);
        let mut to = from;
        // Not over the edge of the screen, if it was not there already.
        if let Some(wa) = ui.work_area() {
            if r.left >= wa.left {
                to.0 = to.0.min(wa.right - ui.to_px(opened.0)).max(wa.left);
            }
            if r.top >= wa.top && opened.1 > size.1 {
                to.1 = to.1.min(wa.bottom - ui.to_px(opened.1)).max(wa.top);
            }
        }
        self.before_side = Some(BeforeSide {
            size,
            opened,
            from,
            to,
        });
        if opened == size {
            return;
        }
        if to != from {
            ui.move_to(to.0, to.1);
        }
        ui.set_size(opened.0, opened.1);
    }

    /// The strip's button that goes to the song playing now: left of the
    /// counts, whatever their length.
    fn place_locate(&self, ui: &mut Ui) {
        let Some(id) = self.ids.locate else { return };
        let s = self.snap();
        let v = &s.view;
        ui.set_visible(id, s.now.is_some() && !v.lyrics && !v.empty_library);
        let add_r =
            (self.ids.add.and_then(|id| ui.get::<Button>(id))).map_or(0.0, |b| b.base.rect.r);
        let counts = draw::text_w(
            &summary_text(s.list.summary),
            &TextStyle::role(Font::Status),
        );
        let l = (self.w - 19.0 - counts - 5.0 - 18.0)
            .max(add_r + 2.0)
            .round();
        ui.set_rect(id, Rect::xywh(l, self.h - 22.0, 18.0, 18.0));
    }

    /// Puts the header's links over the names they are for, as
    /// [`paint_header`](Self::paint_header) draws them.
    fn place_links(&self, ui: &mut Ui) {
        let s = self.snap();
        let right = 330.0 + metrics::stretch(self.w);
        let mut links: Vec<(Rect, Command, String)> = Vec::new();
        let mut add = |l: f32, y: f32, w: f32, h: f32, to: Command, tip: String| {
            let r = (l + w).min(right);
            if r - l >= 4.0 {
                links.push((c(l, y + self.top, r - l, h), to, tip));
            }
        };
        if let Some(n) = &s.now {
            let meta = TextStyle::role(Font::HeaderMeta);
            // Where `text[at]` begins and how wide it is. (Measured to its
            // end: spaces at the end of a text have no width.)
            let span = |text: &str, at: std::ops::Range<usize>| {
                let w = draw::text_w(&text[at.clone()], &meta);
                (draw::text_w(&text[..at.end], &meta) - w, w)
            };
            if n.album_page {
                let tip = tr("Go to the album", "转到专辑");
                let w = draw::text_w(&n.title, &TextStyle::role(Font::HeaderTitle));
                add(80.0, 33.0, w, 18.0, Command::PlayingAlbum, tip.into());
                let (artist, before) = if n.artist.is_empty() {
                    (0.0, "")
                } else {
                    (draw::text_w(&n.artist, &meta), " · ")
                };
                let (x, w) = span(
                    &format!("{before}{}", n.album),
                    before.len()..before.len() + n.album.len(),
                );
                add(
                    80.0 + artist + x,
                    51.0,
                    w,
                    16.0,
                    Command::PlayingAlbum,
                    tip.into(),
                );
            }
            for at in &n.credits {
                let name = &n.artist[at.clone()];
                let (x, w) = span(&n.artist, at.clone());
                let tip = if text::is_chinese() {
                    format!("{name} 的全部歌曲")
                } else {
                    format!("All songs by {name}")
                };
                add(
                    80.0 + x,
                    51.0,
                    w,
                    16.0,
                    Command::OpenArtist(name.into()),
                    tip,
                );
            }
        }
        let mut links = links.into_iter();
        for id in self.ids.links.into_iter().flatten() {
            let link = links.next();
            ui.set_visible(id, link.is_some());
            if let Some((r, to, tip)) = link {
                ui.set_rect(id, r);
                ui.update::<Link, _>(id, |l| {
                    l.to = Some(to);
                    l.base.tooltip = tip;
                });
            }
        }
    }

    fn list_mut<R>(&self, ui: &mut Ui, f: impl FnOnce(&mut List) -> R) -> Option<R> {
        ui.update::<List, _>(self.ids.list?, f)
    }

    fn snap(&self) -> Rc<Snap> {
        self.snap.clone().unwrap_or_else(|| self.sh.snap())
    }

    /// Applies a new snapshot of the model.
    pub fn sync(&mut self, ui: &mut Ui, s: &Rc<Snap>, covers_arrived: bool) {
        if !self.built {
            self.build(ui);
        }
        let old = self.snap.replace(s.clone());
        let ids = self.ids;
        // Where things are now; `place` below moves them if the banner
        // comes or goes.
        let top = self.top;
        let v = &s.view;
        let p = &s.player;
        let idle = s.now.is_none();
        let empty = v.empty_library && !v.lyrics;

        // Header and LCD.
        self.shown_secs = -1;
        self.update_time(ui, p.position);
        if let Some(id) = ids.lcd {
            let next = s.up_next.rows.first().map(|r| r.title.clone());
            let n = s.up_next.total;
            ui.update::<Lcd, _>(id, |l| {
                l.next = next.unwrap_or_else(|| "—".into());
                l.total = if idle || p.duration <= 0.0 {
                    "/ -:--".into()
                } else {
                    format!("/ {}", text::duration(p.duration.round() as u64))
                };
                l.next_tooltip = if text::is_chinese() {
                    format!("接下来 · {n} 首")
                } else {
                    format!("Up next · {}", text::songs(n))
                };
            });
        }
        if let Some(id) = ids.caption {
            let tip = close_tooltip(&s.settings);
            let min_tip = text::tray_only::minimise(s.settings.no_button());
            let pinned = s.settings.on_top;
            let pin_changed = old.as_ref().is_some_and(|o| o.settings.on_top != pinned);
            ui.update::<CaptionBar, _>(id, |cb| {
                if let Some(it) = cb.items.last_mut() {
                    if it.tooltip != tip {
                        it.tooltip = tip.into();
                    }
                }
                let skin = skin_tooltip();
                let of = |it: &&mut CapItem| it.kind == CapKind::Skin;
                if let Some(it) = cb.items.iter_mut().find(of) {
                    if it.tooltip != skin {
                        it.tooltip = skin;
                    }
                }
                let min = |it: &&mut CapItem| it.kind == CapKind::Minimize;
                if let Some(it) = cb.items.iter_mut().find(min) {
                    if it.tooltip != min_tip {
                        it.tooltip = min_tip.into();
                    }
                }
                let kind = if pinned {
                    CapKind::Pinned
                } else {
                    CapKind::Pin
                };
                let pin = |it: &&mut CapItem| {
                    it.kind != kind && matches!(it.kind, CapKind::Pin | CapKind::Pinned)
                };
                if let Some(it) = cb.items.first_mut().filter(pin) {
                    it.kind = kind;
                    it.tooltip = pin_tooltip(pinned).into();
                }
            });
            if pin_changed {
                ui.refresh_tooltip(); // the pointer is still on it
            }
        }
        if let Some(id) = ids.lcd {
            // Nothing loaded: NEXT is not a button (no ▾, no hover).
            ui.set_enabled(id, !idle);
        }
        if let Some(id) = ids.cover {
            ui.set_visible(id, s.now.as_ref().is_some_and(|n| n.album_page));
        }
        self.lline_key = None;
        self.update_lyric_line(ui, p.position);

        // Play bar.
        if let Some(id) = ids.seek {
            let dur = p.duration;
            ui.update::<SeekBar, _>(id, |sb| {
                sb.idle = idle || dur <= 0.0;
                sb.duration = dur.max(0.0).round() as u32;
                if dur > 0.0 {
                    sb.set_value((p.position / dur) as f32);
                }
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
                b.base.tooltip = if !p.can_play {
                    tr("Play (nothing to play yet)", "播放（还没有可播放的歌曲）").into()
                } else if playing {
                    tr("Pause (Space)", "暂停 (空格)").into()
                } else {
                    tr("Play (Space)", "播放 (空格)").into()
                };
            });
        }
        if let Some(id) = ids.shuffle {
            ui.update::<Button, _>(id, |b| {
                b.checked = p.shuffle;
                let tip = if p.shuffle {
                    tr("Shuffle: on (click: off)", "随机：开（点击：关）")
                } else {
                    tr("Shuffle: off (click: on)", "随机：关（点击：开）")
                };
                b.base.tooltip = if b.label.is_empty() {
                    format!("{} ({tip})", tr("Shuffle", "随机"))
                } else {
                    tip.into()
                };
            });
        }
        if let Some(id) = ids.repeat {
            ui.update::<Button, _>(id, |b| {
                b.checked = p.repeat != Repeat::Off;
                b.icon = Some(if p.repeat == Repeat::One {
                    Icon::RepeatOne
                } else {
                    Icon::Repeat
                });
                b.base.tooltip = if b.label.is_empty() {
                    format!("{} ({})", tr("Repeat", "循环"), repeat_tip(p.repeat))
                } else {
                    repeat_tip(p.repeat).into()
                };
            });
        }
        if let Some(id) = ids.lyrics_btn {
            ui.update::<Button, _>(id, |b| {
                b.checked = v.lyrics;
                b.icon = Some(if v.lyrics {
                    Icon::LyricsOn
                } else {
                    Icon::Lyrics
                });
            });
        }

        // Tabs / view bar.
        if let Some(id) = ids.tabs {
            ui.set_visible(id, !v.lyrics);
            // (On an artist's page without an Artists tab none is selected.)
            let tabs = shown_tabs(s.settings.artists_tab);
            let at = tabs.iter().position(|&t| t == v.tab);
            ui.update::<Tabs, _>(id, |t| {
                if t.items.len() != tabs.len() {
                    t.items = tab_items(&tabs);
                }
                t.selected = at.unwrap_or(tabs.len());
            });
        }
        if let Some(id) = ids.back {
            ui.set_visible(id, v.lyrics);
            let label = format!("{} {}", tr("Back to", "返回"), tab_label(v.tab));
            ui.update::<Button, _>(id, |b| {
                b.label = label;
                b.base.tooltip = format!(
                    "{} {}",
                    tr("Back to the tab", "返回标签页"),
                    tab_label(v.tab)
                );
                let w = b.preferred_width();
                b.base.rect = c(8.0, 197.0 + top, w, 24.0);
            });
        }

        // Toolbar.
        let toolbar = !v.lyrics;
        let album_page = toolbar && v.page().is_some() && !v.side;
        // The playlist, or the order of the albums.
        let albums = v.tab == Tab::Albums && !album_page;
        let picker = toolbar && ((v.tab == Tab::Playlist && !v.side) || albums);
        if let Some(id) = ids.picker {
            ui.set_visible(id, picker);
            ui.set_enabled(id, !v.empty_library);
            let (name, playing) = if albums {
                (album_sort_label(s.settings.album_sort).to_owned(), false)
            } else {
                s.shown_playlist()
                    .map_or((String::new(), false), |p| (p.name.clone(), p.playing))
            };
            ui.update::<Combo, _>(id, |cb| {
                cb.icon = if albums { Icon::Albums } else { Icon::Playlist };
                cb.base.tooltip = if albums {
                    tr("The order of the albums", "专辑的排列顺序")
                } else {
                    tr(
                        "Playlists (right-click: rename, sort, export…)",
                        "歌单（右键：重命名、排序、导出…）",
                    )
                }
                .into();
                cb.text = name;
                cb.playing = playing;
            });
        }
        if let Some(id) = ids.album_back {
            ui.set_visible(id, album_page);
            let (label, tip) = match (v.artist.is_some(), s.settings.artists_tab) {
                (false, _) => (
                    tr("Albums", "专辑"),
                    tr("Back to all albums", "返回全部专辑"),
                ),
                (true, true) => (
                    tr("Artists", "歌手"),
                    tr("Back to all artists", "返回全部歌手"),
                ),
                (true, false) => (tr("Back", "返回"), tr("Back", "返回")),
            };
            ui.update::<Button, _>(id, |b| {
                b.label = label.into();
                b.base.tooltip = tip.into();
                b.base.rect.r = b.base.rect.l + b.preferred_width();
            });
        }
        // The side list's arrow, on the tabs that can have one.
        let side_btn = toolbar && matches!(v.tab, Tab::Playlist | Tab::Albums | Tab::Artists);
        if let Some(id) = ids.side_btn {
            ui.set_visible(id, side_btn);
            ui.set_enabled(id, !v.empty_library);
            let on = s.settings.side_list;
            ui.update::<Button, _>(id, |b| {
                b.icon = Some(if on { Icon::SubMenu } else { Icon::FoldAway });
                b.base.tooltip = if on {
                    tr("Hide the side list", "隐藏侧边列表")
                } else {
                    tr("Show the side list", "显示侧边列表")
                }
                .into();
            });
        }
        self.side_btn_w = if side_btn { SIDE_BTN_W + 5.0 } else { 0.0 };
        if let Some(id) = ids.search {
            ui.set_visible(id, toolbar);
            ui.set_enabled(id, !v.empty_library);
            let l = if picker {
                SEARCH_BY_PICKER
            } else if album_page {
                let w = ui
                    .get::<Button>(ids.album_back.unwrap_or(id))
                    .map_or(0.0, |b| b.base.rect.w());
                8.0 + w + 5.0
            } else {
                8.0
            };
            self.search_l = l;
            let ph = search_placeholder(s);
            let text = v.search.clone();
            ui.update::<SearchBox, _>(id, |sb| {
                sb.placeholder = ph;
                if sb.text != text && !sb.focused_edit {
                    sb.text = text.clone();
                }
            });
            if !toolbar {
                self.drop_edit(ui);
            } else if let Some(ed) = &self.edit {
                // `place` below moves it with the search box.
                ed.set_placeholder(ui, &search_placeholder(s));
                if ed.text(ui) != v.search && !ed.has_focus(ui) {
                    ed.set_text(ui, &v.search);
                }
            }
        }

        // Side list.
        if let Some(id) = ids.side {
            ui.set_visible(id, v.side && toolbar && !empty);
            let scale = ui.scale();
            ui.update::<List, _>(id, |l| {
                l.scale = scale;
                l.empty_text = tr("No matches", "没有匹配的结果").into();
                l.set_data(s.side.clone());
            });
        }

        if let Some(old) = &old {
            let on = s.settings.side_list;
            if old.settings.side_list != on {
                self.side_switched(ui, on);
            }
        } else if s.settings.side_list {
            // (Left open, maybe by a version without this limit.)
            self.limit_size(ui, true);
            let (size, least) = (ui.size(), self.least);
            if size.0 < least.0 || size.1 < least.1 {
                self.grow(ui, size);
                self.before_side = None;
            }
        }

        // List / Lyrics view / empty state.
        if let Some(id) = ids.list {
            ui.set_visible(id, !v.lyrics && !empty);
            let list = s.list.clone();
            let tab_changed = old
                .as_ref()
                .is_some_and(|o| o.view.tab != v.tab || o.view.page() != v.page());
            let empty_text = empty_list_text(v);
            let located = old.as_ref().is_some_and(|o| o.view.located != v.located);
            let playlist_changed = old.as_ref().is_some_and(|o| o.view.playlist != v.playlist);
            let sort = s.settings.album_sort;
            let sorted = old.as_ref().is_some_and(|o| o.settings.album_sort != sort);
            let scale = ui.scale();
            ui.update::<List, _>(id, |l| {
                l.scale = scale;
                l.empty_text = empty_text.into();
                l.set_data(list);
                if tab_changed || playlist_changed || sorted {
                    l.set_scroll_pos(0.0);
                }
                if let Some(i) = l.playing().filter(|_| located) {
                    l.reveal(i);
                }
            });
            if covers_arrived {
                ui.invalidate();
            }
        }
        if let Some(id) = ids.lyrics {
            ui.set_visible(id, v.lyrics);
            let content = match (&s.lyrics, &s.now) {
                (Some(l), _) => Content::Lines(l.clone()),
                (None, Some(n)) => Content::None(n.lrc_name.clone()),
                (None, None) => Content::None(String::new()),
            };
            let (pos, duration) = (p.position, p.duration);
            ui.update::<LyricsView, _>(id, |lv| {
                lv.set_content(content, duration);
                lv.set_position(pos);
            });
        }
        if let Some(id) = ids.open_folder {
            let on = v.lyrics && s.lyrics.is_none() && s.now.is_some();
            ui.set_visible(id, on);
        }
        if let Some(id) = ids.empty_add {
            ui.set_visible(id, empty);
        }
        // The update banner (`place` makes room for it).
        if let Some(id) = ids.banner {
            let update = s.settings.update.as_ref();
            ui.set_visible(id, update.is_some());
            if let Some(u) = update {
                if ui
                    .get::<Banner>(id)
                    .is_some_and(|b| b.info.as_ref() != Some(u))
                {
                    ui.update::<Banner, _>(id, |b| b.set(u));
                }
            }
        }

        self.place(ui);
        self.place_locate(ui);
        self.place_links(ui);
        self.update_animation(ui);
        ui.invalidate();
    }

    /// Width of the seek bar (DIPs): the design's 228 plus the stretch.
    fn seek_w(&self) -> f32 {
        228.0 + metrics::stretch(self.w)
    }

    /// Height of the update banner now (0 without one).
    pub fn top(&self) -> f32 {
        self.top
    }

    /// Client y of the bands for the window as it is.
    fn bands(&self) -> metrics::Bands {
        metrics::bands(self.h, self.top)
    }

    /// Moves what follows the window size and the update banner: the
    /// right-anchored and the stretching widgets for the width, the list,
    /// the Lyrics view and the bottom strip for the height, and everything
    /// under the title bar when the banner comes or goes.
    fn place(&mut self, ui: &mut Ui) {
        let (w, h) = ui.size();
        let w = w.max(metrics::MIN_W);
        self.w = w;
        self.h = h;
        let ids = self.ids;
        let notice = self
            .snap
            .as_ref()
            .is_some_and(|s| s.settings.update.is_some());
        let bars = self.snap.as_ref().is_some_and(|s| s.settings.bars);
        let top = metrics::banner_height(notice);
        if top != self.top {
            let dy = top - self.top;
            self.top = top;
            for id in ids.below_banner().into_iter().flatten() {
                if let Some(r) = ui.rect(id) {
                    ui.set_rect(id, r.offset(0.0, dy));
                }
            }
            // The bands are painted by the window.
            ui.invalidate();
        }
        let bands = self.bands();
        if let (true, Some(id)) = (notice, ids.banner) {
            ui.set_rect(
                id,
                Rect::new(1.0, bands.banner, w - 1.0, bands.banner + top),
            );
        }
        // A mockup box, moved down by the banner.
        let c = |x: f32, y: f32, w: f32, h: f32| c(x, y + top, w, h);
        // Extra width over the design, and the right gutter (mockup x 330).
        let x = metrics::stretch(w);
        let gutter = 330.0 + x;

        // The side list, under the tabs; the toolbar and the list beside it.
        let there = self.snap.as_ref().is_some_and(|s| {
            let v = &s.view;
            v.side && !v.lyrics && !v.empty_library
        });
        let side = if there {
            metrics::side_width(w, self.side_chosen())
        } else {
            0.0
        };
        if side != self.side_w {
            self.side_w = side;
            ui.invalidate();
        }
        if let Some(id) = ids.side {
            ui.set_rect(id, Rect::new(1.0, bands.toolbar, side, bands.strip));
            ui.update::<List, _>(id, |l| l.update_sb());
        }
        if let Some(id) = ids.divider {
            ui.set_visible(id, side > 0.0);
            let l = side - DIVIDER_LINE;
            let r = Rect::new(l, bands.toolbar, l + DIVIDER_W, bands.strip);
            ui.set_rect(id, r);
        }
        // What the toolbar has before its other parts.
        let lead = side + self.side_btn_w;
        // With little room beside it, the picker is its icon and arrow.
        let picker = if side > 0.0 && w - side < 300.0 {
            46.0
        } else {
            PICKER_W
        };
        if let Some(id) = ids.picker {
            ui.set_rect(id, c(8.0 + lead, 221.0, picker, 22.0));
        }
        if let Some(id) = ids.tabs {
            // (Five of them can use more than the design's width.)
            let five = ui.get::<Tabs>(id).is_some_and(|t| t.items.len() > 4);
            let tabs = if five { (w - 2.0).min(430.0) } else { 338.0 };
            ui.set_rect(id, c(0.0, 194.0, tabs, 24.0));
        }

        // Right-anchored: caption group, volume group, Lyrics toggle.
        if let Some(id) = ids.caption {
            let r = ui.get::<CaptionBar>(id).map(|b| b.base.rect);
            if let Some(r) = r {
                ui.set_rect(id, Rect::new(w - 9.0 - r.w(), r.t, w - 9.0, r.b));
            }
        }
        if let Some(id) = ids.speaker {
            ui.set_rect(id, c(252.0 + x, 139.0, 16.0, 16.0));
        }
        if let Some(id) = ids.volume {
            ui.set_rect(id, c(274.0 + x, 139.0, 56.0, 16.0));
        }
        if let Some(id) = ids.lyrics_btn {
            let lw = ui.get::<Button>(id).map_or(0.0, |b| b.base.rect.w());
            ui.set_rect(id, c(gutter - lw, 163.0, lw, 24.0));
        }

        // Stretching: LCD, lyric line, seek bar, search box.
        if let Some(id) = ids.lcd {
            ui.update::<Lcd, _>(id, |l| {
                l.base.rect = c(80.0, 72.0, 250.0 + x, 26.0);
                l.next_room_max = 102.0 + x;
                l.set_bars(if bars { metrics::lcd_bars(x) } else { 0 });
            });
        }
        if let Some(id) = ids.lline {
            ui.set_rect(id, c(8.0, 104.0, 322.0 + x, 22.0));
        }
        if let Some(id) = ids.seek {
            ui.set_rect(id, c(8.0, 137.0, 228.0 + x, 20.0));
        }
        if let Some(id) = ids.side_btn {
            ui.set_rect(id, c(8.0 + side, 221.0, SIDE_BTN_W, 22.0));
        }
        if let Some(id) = ids.album_back {
            let w = ui.get::<Button>(id).map_or(0.0, |b| b.base.rect.w());
            ui.set_rect(id, c(8.0 + lead, 221.0, w, 22.0));
        }
        if let Some(id) = ids.search {
            let mut l = self.search_l + lead;
            if self.search_l == SEARCH_BY_PICKER {
                l -= PICKER_W - picker;
            }
            ui.set_rect(id, c(l, 221.0, gutter - l, 22.0));
            if let Some(ed) = &mut self.edit {
                let r = ui.get::<SearchBox>(id).map(|s| s.edit_rect());
                if let Some(r) = r {
                    let dpi = ui.dpi();
                    ed.set_rect(ui, r, dpi);
                }
            }
        }

        let (list_top, lyrics_top) = (bands.list, bands.lyrics);
        if let Some(id) = ids.list {
            ui.set_rect(id, Rect::new(1.0 + side, list_top, w - 1.0, bands.strip));
            ui.update::<List, _>(id, |l| l.update_sb());
        }
        if let Some(id) = ids.lyrics {
            ui.set_rect(
                id,
                Rect::new(1.0, lyrics_top, w - 1.0, bands.strip.max(lyrics_top)),
            );
            ui.update::<LyricsView, _>(id, |l| l.resized());
        }
        // Empty-state and no-lyrics buttons: centred.
        let cx = (w / 2.0).round();
        for (id, top) in [
            (
                ids.open_folder,
                lyrics_top + 84.0 + 36.0 + 12.0 + 18.0 + 6.0 + 34.0 + 16.0,
            ),
            (
                ids.empty_add,
                list_top + 58.0 + 40.0 + 12.0 + 18.0 + 6.0 + 34.0 + 16.0,
            ),
        ] {
            if let Some(id) = id {
                ui.update::<Button, _>(id, |b| {
                    let bw = b.preferred_width();
                    b.base.rect = Rect::xywh((cx - bw / 2.0).round(), top, bw, 28.0);
                });
            }
        }
        if let Some(id) = ids.add {
            let r = ui
                .get::<Button>(id)
                .map(|b| b.base.rect)
                .unwrap_or_default();
            ui.set_rect(id, Rect::xywh(r.l, h - 1.0 - 22.0, r.w(), 20.0));
        }
    }

    /// LCD, seek bar, lyric line and Lyrics view for a position.
    fn update_time(&mut self, ui: &mut Ui, pos: f64) {
        let s = self.snap();
        let idle = s.now.is_none();
        let shown = self.seek_drag.unwrap_or(pos);
        let secs = if idle {
            -1
        } else {
            shown.max(0.0).floor() as i64
        };
        if secs != self.shown_secs {
            self.shown_secs = secs;
            if let Some(id) = self.ids.lcd {
                ui.update::<Lcd, _>(id, |l| {
                    l.elapsed = if secs < 0 {
                        "--:--".into()
                    } else {
                        seg7::lcd_time(secs as u32)
                    };
                });
            }
        }
    }

    fn update_lyric_line(&mut self, ui: &mut Ui, pos: f64) {
        let s = self.snap();
        let Some(id) = self.ids.lline else { return };
        // Cheap key first: ticks mostly change nothing here.
        let key = match (&s.now, &s.lyrics) {
            (Some(_), Some(l)) if !s.view.lyrics && l.synced && !l.lines.is_empty() => {
                let cur = l.line_at(pos);
                let sung = cur.map_or(0.0, |i| l.progress(i, pos));
                (
                    Rc::as_ptr(l) as usize,
                    cur.unwrap_or(0),
                    (sung * 200.0).round() as u32,
                )
            }
            (_, l) => (
                l.as_ref().map_or(0, |l| Rc::as_ptr(l) as usize),
                usize::MAX,
                u32::from(s.view.lyrics),
            ),
        };
        // (Not a line's number: what is shown instead of the lyrics.)
        let key = if s.player.no_sound {
            (0, usize::MAX, 2)
        } else {
            key
        };
        if self.lline_key == Some(key) {
            return;
        }
        self.lline_key = Some(key);
        let mode = match (&s.now, &s.lyrics) {
            (None, _) => LyricLineMode::Hidden,
            _ if s.player.no_sound => LyricLineMode::NoSound(no_sound_text().into()),
            (Some(n), _) if s.view.lyrics => LyricLineMode::From {
                pre: tr("Playing from ", "来自 ").into(),
                playlist: n.from.clone(),
                rest: if n.count > 0 {
                    if text::is_chinese() {
                        format!(" · 第 {} 首，共 {} 首", n.index, n.count)
                    } else {
                        format!(" · {} of {}", n.index, n.count)
                    }
                } else {
                    String::new()
                },
            },
            (Some(_), None) => LyricLineMode::NoLyrics(
                tr(
                    "No lyrics (.lrc) next to this file",
                    "这个文件旁没有歌词（.lrc）",
                )
                .into(),
            ),
            (Some(_), Some(l)) if l.lines.is_empty() => LyricLineMode::NoLyrics(
                tr(
                    "No lyrics (.lrc) next to this file",
                    "这个文件旁没有歌词（.lrc）",
                )
                .into(),
            ),
            // No way to tell which line is sung: say so rather than stay
            // on the first one.
            (Some(_), Some(l)) if !l.synced => LyricLineMode::NoLyrics(
                tr(
                    "These lyrics aren't synced. Click to read.",
                    "此歌词不同步，点击查看",
                )
                .into(),
            ),
            (Some(_), Some(l)) => {
                let cur = l.line_at(pos);
                let line = &l.lines[cur.unwrap_or(0)];
                let sung = cur.map_or(0.0, |i| l.progress(i, pos));
                LyricLineMode::Lyric {
                    line: line.text.clone(),
                    translation: line.translation.clone(),
                    sung: (sung * 200.0).round() / 200.0,
                }
            }
        };
        let changed = ui.get::<LyricLine>(id).is_some_and(|ll| ll.mode != mode);
        if changed {
            let tip = !matches!(
                mode,
                LyricLineMode::From { .. } | LyricLineMode::NoSound(_) | LyricLineMode::Hidden
            );
            ui.update::<LyricLine, _>(id, |ll| {
                ll.mode = mode;
                ll.base.tooltip = if tip {
                    tr("Show full lyrics", "显示完整歌词").into()
                } else {
                    String::new()
                };
            });
        }
    }

    fn update_animation(&mut self, ui: &mut Ui) {
        let p = self.sh.player_now().unwrap_or(self.snap().player);
        self.schedule(ui, &p);
    }

    /// Plans the next tick while playing: the frame rate only while the
    /// jumping bars or a karaoke sweep are moving; otherwise one tick when
    /// the next second, seek-bar pixel or lyric line is due (a few wake-ups
    /// a second).
    fn schedule(&mut self, ui: &mut Ui, p: &Player) {
        let s = self.snap();
        if self.bars.wants(&s, p) {
            // They move at every frame, and all else with them.
            ui.start_animation();
            return;
        }
        if let Some(id) = self.ids.lcd {
            self.bars.rest(ui, &self.sh, id, LCD_BARS);
        }
        if p.state != PlayState::Playing || s.now.is_none() {
            ui.stop_animation();
            return;
        }
        let pos = p.position.max(0.0);
        // Next whole second (LCD).
        let mut due = 1.0 - pos.fract();
        // Next seek-bar step (the knob moves in whole DIPs of the bar).
        if p.duration > 0.0 {
            // When a step takes longer than half a second (most songs)
            // the knob moves with the clock, in the same frame.
            let step = p.duration / f64::from(self.seek_w());
            if step < 0.5 {
                let f = (pos / step + 0.5).fract();
                due = due.min((1.0 - f) * step);
            }
        }
        if let Some(l) = s.lyrics.as_ref().filter(|l| l.synced) {
            let cur = l.line_at(pos);
            if cur.is_some_and(|i| l.progress(i, pos) < 1.0) {
                // A line is being sung: the sweep moves every frame.
                ui.start_animation();
                return;
            }
            let next = cur.map_or(0, |i| i + 1);
            if let Some(nl) = l.lines.get(next) {
                due = due.min(nl.time - pos);
            }
        }
        // A little after the change, so the tick sees it.
        let ms = ((due.max(0.0) + 0.004) * 1000.0).ceil() as u32;
        ui.tick_after(ms);
    }

    /// Pressed looks of the popup openers.
    pub fn set_openers(&mut self, ui: &mut Ui, open: Option<Kind>) {
        let ids = self.ids;
        if let Some(id) = ids.caption {
            ui.update::<CaptionBar, _>(id, |cb| {
                let of = match open {
                    Some(Kind::Settings) => Some(CapKind::Settings),
                    Some(Kind::Skins) => Some(CapKind::Skin),
                    _ => None,
                };
                cb.latched = cb.items.iter().position(|i| Some(i.kind) == of);
            });
        }
        if let Some(id) = ids.picker {
            ui.update::<Combo, _>(id, |cb| cb.open = open == Some(Kind::Picker));
        }
        if let Some(id) = ids.lcd {
            ui.update::<Lcd, _>(id, |l| l.open = open == Some(Kind::UpNext));
        }
    }

    fn toggle_popup(&self, kind: Kind, req: PopupReq, anchor: Anchor) {
        if self.sh.popup_open() == Some(kind) {
            self.sh.send(Do::Close(0));
        } else if !self.sh.just_closed(kind) {
            self.sh.send(Do::Open(req, anchor, 0));
        }
    }

    fn focus_search(&mut self, ui: &mut Ui) {
        let Some(sid) = self.ids.search else { return };
        let visible = ui
            .get::<SearchBox>(sid)
            .is_some_and(|s| s.base.visible && s.base.enabled);
        if !visible {
            return;
        }
        if self.edit.is_none() {
            // (The box's own text: it may just have been emptied.)
            let (r, text) = ui
                .get::<SearchBox>(sid)
                .map(|s| (s.edit_rect(), s.text.clone()))
                .unwrap_or_default();
            let s = self.snap();
            self.edit = Input::create(ui, InputKind::Search, r, &text);
            if let Some(ed) = &self.edit {
                ed.set_placeholder(ui, &search_placeholder(&s));
            }
            ui.update::<SearchBox, _>(sid, |s| s.focused_edit = true);
        }
        if let Some(ed) = &self.edit {
            ed.focus_select_all(ui);
        }
    }

    /// Empties the search box and shows the whole list again.
    fn clear_search(&mut self, ui: &mut Ui) {
        if let Some(ed) = &self.edit {
            ed.set_text(ui, "");
        }
        if let Some(id) = self.ids.search {
            ui.update::<SearchBox, _>(id, |s| s.text.clear());
        }
        self.sh.cmd(Command::Search(String::new()));
    }

    /// The search box has the keyboard.
    pub fn is_typing(&self, ui: &Ui) -> bool {
        ui.active() && self.edit.as_ref().is_some_and(|e| e.has_focus(ui))
    }

    fn drop_edit(&mut self, ui: &mut Ui) {
        if let Some(ed) = self.edit.take() {
            ed.close(ui);
        }
        if let Some(sid) = self.ids.search {
            ui.update::<SearchBox, _>(sid, |s| s.focused_edit = false);
        }
    }

    fn focus_list(&mut self, ui: &mut Ui) {
        ui.focus_window();
        if let Some(id) = self.ids.list {
            ui.set_focus(Some(id));
        }
    }

    fn list_out(&mut self, ui: &mut Ui) {
        let outs = self
            .list_mut(ui, |l| std::mem::take(&mut l.out))
            .unwrap_or_default();
        for o in outs {
            match o {
                ListOut::Clicked => {
                    if let Some(id) = self.ids.list {
                        ui.set_focus(Some(id));
                    }
                }
                ListOut::Play(r) => self.sh.cmd(Command::Play(r)),
                ListOut::OpenAlbum(r) => self.sh.cmd(Command::OpenAlbum(r)),
                ListOut::Playlist(_) => {}
                ListOut::Move(r, to) => self.sh.cmd(Command::Move(r, to)),
                ListOut::Delete(r) => self.delete_rows(r),
            }
        }
    }

    /// The search is for the side list, not for the songs beside it.
    fn searches_side(&self) -> bool {
        let s = self.snap();
        s.view.side && s.view.tab != Tab::Playlist
    }

    fn side_out(&mut self, ui: &mut Ui) {
        let Some(id) = self.ids.side else { return };
        let outs = ui.update::<List, _>(id, |l| std::mem::take(&mut l.out));
        for o in outs.unwrap_or_default() {
            match o {
                ListOut::Clicked => ui.set_focus(Some(id)),
                ListOut::Play(r) => self.sh.cmd(Command::Play(r)),
                ListOut::OpenAlbum(r) => self.sh.cmd(Command::OpenAlbum(r)),
                ListOut::Playlist(0) => {
                    let ask = PopupReq::Prompt(PromptFor::NewPlaylist);
                    let anchor = Anchor::at(Owner::Main, 45.0, 60.0);
                    self.sh.send(Do::Open(ask, anchor, 0));
                }
                ListOut::Playlist(id) => {
                    self.drop_edit(ui);
                    self.sh.cmd(Command::ShowPlaylist(id));
                }
                ListOut::Move(..) | ListOut::Delete(_) => {}
            }
        }
    }

    /// The menu of a row of the side list.
    fn side_menu_at(&mut self, ui: &mut Ui, x: f32, y: f32) {
        let Some(id) = self.ids.side else { return };
        let data = self.snap().side.clone();
        let row = ui.get::<List>(id).and_then(|l| l.row_at(y));
        match row.and_then(|i| Some((i, data.rows.get(i)?))) {
            Some((_, Row::Playlist(e))) if e.id != 0 => {
                let anchor = Anchor::at(Owner::Main, x, y);
                self.sh
                    .send(Do::Open(PopupReq::PlaylistMenu(e.id), anchor, 0));
            }
            Some((i, Row::Album { .. })) => {
                let rows = Rows {
                    list: data.id,
                    rows: vec![i],
                };
                self.open_context(rows, data.kind, x, y, y);
            }
            _ => {}
        }
    }

    fn delete_rows(&self, r: Rows) {
        let kind = self.snap().list.kind;
        // Only playlists: the history is read-only apart from "Clear history".
        if kind == ListKind::Playlist && !r.rows.is_empty() {
            self.sh.cmd(Command::Remove(r));
        }
    }

    /// Whether the point is on the LCD's jumping bars.
    fn over_bars(&self, ui: &Ui, x: f32, y: f32) -> bool {
        let lcd = self.ids.lcd.and_then(|id| ui.get::<Lcd>(id));
        let bars = lcd.and_then(|l| l.bars());
        bars.is_some_and(|b| b.rect().inflate(3.0, 3.0).contains(x, y))
    }

    fn context_menu_at(&mut self, ui: &mut Ui, x: f32, y: f32) {
        let Some(rows) = self.list_mut(ui, |l| l.context_at(y)).flatten() else {
            return;
        };
        self.open_context(rows, self.snap().list.kind, x, y, y);
    }

    /// Opens the row menu at the pointer (`x`, `y`): below it, or above
    /// with its bottom at `y_above` when it would cross the status strip.
    fn open_context(&self, rows: Rows, kind: ListKind, x: f32, y: f32, y_above: f32) {
        let items = super::popup::context_len(kind);
        let h = super::popup::menu_height(&items);
        let below = y + 15.0 + h <= self.h - 25.0;
        let anchor = Anchor {
            owner: Owner::Main,
            x,
            y: if below { y } else { y_above },
            right_aligned: false,
            above: !below,
            screen: None,
            flip: None,
            centred: false,
        };
        self.sh
            .send(Do::Open(PopupReq::Context { rows, kind }, anchor, 0));
    }

    /// Demo: the context menu on a row.
    pub fn demo_context(&mut self, ui: &mut Ui, row: usize) {
        let Some(id) = self.ids.list else { return };
        let y = ui
            .get::<List>(id)
            .and_then(|l| l.row_top(row))
            .unwrap_or(self.bands().list);
        let Some(rows) = self.list_mut(ui, |l| l.context_at(y + 5.0)).flatten() else {
            return;
        };
        ui.set_focus(Some(id));
        // The mockup's pointer is in the row; opening upward, the menu
        // ends just above the row.
        self.open_context(rows, self.snap().list.kind, 132.0, y + 13.0, y - 1.0);
    }

    /// Demo states without a pointer.
    pub fn demo(&mut self, ui: &mut Ui, d: Demo) {
        match d {
            Demo::HoverRow(i) => {
                self.list_mut(ui, |l| l.set_hover(Some(i)));
            }
            Demo::Select(rows) => {
                self.list_mut(ui, |l| l.select(&rows));
            }
            Demo::ScrollTo(i) => {
                self.list_mut(ui, |l| l.scroll_to(i));
            }
            Demo::HoverLyric(i) => {
                if let Some(id) = self.ids.lyrics {
                    ui.update::<LyricsView, _>(id, |l| l.set_hover(Some(i)));
                }
            }
            Demo::FocusList => {
                if let Some(id) = self.ids.list {
                    ui.set_focus(Some(id));
                }
            }
            _ => {}
        }
        ui.invalidate();
    }

    fn paint_header(&self, p: &mut Painter, s: &Snap, scale: f32) {
        let t = p.theme;
        // Title and meta: from the cover to the right gutter.
        let tw = 250.0 + metrics::stretch(self.w);
        let drop = t.c(C::TextDrop);
        // Mockup boxes, moved down by the update banner.
        let top = self.top;
        let c = |x: f32, y: f32, w: f32, h: f32| c(x, y + top, w, h);
        let cov = c(8.0, 34.0, 64.0, 64.0);
        match &s.now {
            Some(n) => {
                draw::cover(p, &self.sh, n.cover, cov, scale, Frame::Raised);
                p.text_drop(
                    &n.title,
                    c(80.0, 33.0, tw, 18.0),
                    &TextStyle::role(Font::HeaderTitle),
                    t.c(C::HeaderTitle),
                    drop,
                );
                let meta = TextStyle::role(Font::HeaderMeta);
                let mut rest = String::new();
                if !n.album.is_empty() {
                    rest.push_str(" · ");
                    rest.push_str(&n.album);
                }
                if n.year > 0 {
                    rest.push_str(&format!(" · {}", n.year));
                }
                if n.artist.is_empty() {
                    rest = rest.trim_start_matches(" · ").to_owned();
                }
                let w = draw::text_w(&n.artist, &meta).min(tw);
                p.text_drop(
                    &n.artist,
                    c(80.0, 51.0, w + 1.0, 16.0),
                    &meta,
                    t.c(C::HeaderMetaStrong),
                    drop,
                );
                p.text_drop(
                    &rest,
                    c(80.0 + w, 51.0, tw - w, 16.0),
                    &meta,
                    t.c(C::HeaderMeta),
                    drop,
                );
            }
            None => {
                skin::cover_frame(p, cov, true);
                skin::cover_placeholder(p, cov);
                skin::cover_inner(p, cov);
                p.text_drop(
                    tr("Nothing playing", "没有在播放"),
                    c(80.0, 33.0, tw, 18.0),
                    &TextStyle::role(Font::HeaderTitle),
                    t.c(C::HeaderTitle),
                    drop,
                );
                p.text_drop(
                    if s.view.empty_library {
                        tr("Add a music folder to start", "添加一个音乐文件夹开始")
                    } else {
                        tr("Double-click a song to play", "双击歌曲开始播放")
                    },
                    c(80.0, 51.0, tw, 16.0),
                    &TextStyle::role(Font::HeaderMeta),
                    t.c(C::HeaderMeta),
                    drop,
                );
            }
        }
    }

    fn paint_empty(&self, p: &mut Painter) {
        let t = p.theme;
        let bands = self.bands();
        let r = Rect::new(1.0, bands.list, self.w - 1.0, self.h - 1.0 - 24.0);
        p.fill_rect(r, t.c(C::ListBg));
        // A centred column of the design's width (the text wraps as there).
        let cx = (self.w / 2.0).round();
        let top = bands.list + 58.0;
        icons::draw(
            p,
            Icon::FolderAdd,
            Rect::xywh(cx - 20.0, top, 40.0, 40.0),
            wp_ui::theme::Rgba::WHITE,
        );
        let y = top + 40.0 + 12.0;
        p.text(
            tr("No music yet", "还没有音乐"),
            Rect::new(cx - 143.0, y, cx + 143.0, y + 18.0),
            &TextStyle::role(Font::EmptyTitle).center(),
            t.c(C::EmptyTitle),
        );
        p.text(
            tr(
                "Choose the folder where your music files are. WinPlayer only reads files on this PC.",
                "选择存放音乐文件的文件夹。WinPlayer 只读取这台电脑上的文件。",
            ),
            Rect::new(cx - 143.0, y + 24.0, cx + 143.0, y + 24.0 + 34.0),
            &TextStyle::role(Font::EmptyText).center().wrapping().top(),
            t.c(C::EmptyText),
        );
    }
}

impl MainWin {
    /// A button went down in the window, or it was deactivated towards
    /// `other`: menus close (not the name prompt, which closes itself).
    fn close_menus(&self) {
        if self.sh.popup_open().is_some_and(|k| k != Kind::Prompt) {
            self.sh.close_popups(0, true);
        }
    }
}

impl InputOwner for MainWin {
    fn input(&mut self) -> (&mut Option<Input>, InputKind) {
        (&mut self.edit, InputKind::Search)
    }

    #[cfg(windows)]
    fn menu_key(&mut self, ui: &mut Ui, k: Key) -> bool {
        self.key_first(ui, k)
    }

    fn input_event(&mut self, ui: &mut Ui, e: InputEvent) {
        match e {
            InputEvent::Key(vk) => {
                if vk == VK_ESCAPE {
                    if let Some(ed) = &self.edit {
                        ed.set_text(ui, "");
                    }
                    self.sh.cmd(Command::Search(String::new()));
                    self.drop_edit(ui);
                    self.focus_list(ui);
                } else if vk == VK_RETURN {
                    // Play the first song (album) found.
                    let s = self.snap();
                    let found = if self.searches_side() {
                        &s.side
                    } else {
                        &s.list
                    };
                    let first = found.rows.iter().position(|r| !r.is_header());
                    let id = found.id;
                    if let Some(i) = first {
                        self.sh.cmd(Command::Play(Rows {
                            list: id,
                            rows: vec![i],
                        }));
                    }
                } else if self.searches_side() {
                    ui.focus_window();
                    ui.set_focus(self.ids.side);
                } else {
                    self.focus_list(ui);
                }
            }
            InputEvent::Changed => {
                let Some(text) = self.edit.as_ref().map(|e| e.text(ui)) else {
                    return;
                };
                if let Some(id) = self.ids.search {
                    ui.update::<SearchBox, _>(id, |s| s.text = text.clone());
                }
                if text != self.snap().view.search {
                    self.sh.cmd(Command::Search(text));
                }
            }
            InputEvent::FocusLost => {
                self.sh.edge_look();
                if self.edit.as_ref().is_some_and(|e| e.text(ui).is_empty()) {
                    ui.set_timer(TIMER_EDIT, 1);
                }
            }
        }
    }
}

impl Handler for MainWin {
    fn layout(&mut self, ui: &mut Ui, _w: f32, _h: f32) {
        if !self.built {
            let s = self.sh.snap();
            self.sync(ui, &s, false);
        }
        self.place(ui);
        self.place_locate(ui);
        self.place_links(ui);
    }

    fn paint(&mut self, ui: &Ui, p: &mut Painter) {
        // A step of the jumping bars: all of it lies on the LCD.
        if let Some(r) = self.ids.lcd.and_then(|id| ui.rect(id)) {
            let (r, a) = (r.inset(2.0), p.clip());
            if a.l >= r.l + 4.0 && a.r <= r.r - 4.0 && a.t >= r.t && a.b <= r.b {
                return;
            }
        }
        let (w, h) = ui.size();
        let s = self.snap();
        let t = p.theme;
        let v = &s.view;
        // The bands span the window inside its border.
        let bw = w - 2.0;
        skin::title_bar(p, c(0.0, 0.0, bw, 28.0));
        skin::brand(p, 9.0, 6.0, "WinPlayer");
        // Everything below is moved down by the update banner (a widget).
        let top = self.top;
        skin::header(p, c(0.0, 28.0 + top, bw, 104.0));
        self.paint_header(p, &s, ui.scale());
        skin::play_bar(p, c(0.0, 132.0 + top, bw, 62.0));
        // Between the seek bar and the volume group.
        skin::vsep(p, 244.0 + metrics::stretch(w), 140.0 + top, 156.0 + top);
        skin::vsep(p, 102.0, 165.0 + top, 187.0 + top);
        if v.lyrics {
            // View bar: Back to <tab>.
            let r = c(0.0, 194.0 + top, bw, 30.0);
            p.fill_rect(r, t.g(G::ViewBar));
            p.hline(r.l, r.r, r.t, t.c(C::Highlight));
            p.hline(r.l, r.r, r.b - 1.0, t.c(C::ToolbarBottom));
        } else {
            // The tabs keep their design width at the left; their strip
            // runs on to the right edge.
            if bw > 338.0 {
                skin::tab_strip(p, c(338.0, 194.0 + top, bw - 338.0, 24.0));
            }
            let side = self.side_w;
            skin::toolbar(p, c(side, 218.0 + top, bw - side, 28.0));
            if side > 0.0 {
                let line = Rect::new(side, 219.0 + top, side + 1.0, h - 25.0);
                p.fill_rect(line, t.c(C::ToolbarBottom));
            }
            if v.empty_library {
                self.paint_empty(p);
            }
        }
        let strip = Rect::new(1.0, h - 1.0 - 24.0, w - 1.0, h - 1.0);
        skin::status_strip(p, strip);
        let right = if v.lyrics {
            match (&s.lyrics, &s.now) {
                (Some(l), Some(n)) => {
                    let name = if l.source == "embedded" {
                        tr("From the song file", "来自歌曲文件").to_owned()
                    } else {
                        std::path::Path::new(&l.source)
                            .file_name()
                            .map(|f| f.to_string_lossy().into_owned())
                            .filter(|f| !f.is_empty())
                            .unwrap_or_else(|| n.lrc_name.clone())
                    };
                    if l.synced {
                        format!("{name} · {}", tr("synced", "同步"))
                    } else {
                        format!("{name} · {}", tr("not synced", "不同步"))
                    }
                }
                _ => tr("No .lrc file", "没有 .lrc 文件").into(),
            }
        } else if v.empty_library {
            text::songs(0)
        } else {
            summary_text(s.list.summary)
        };
        let add_r = self
            .ids
            .add
            .and_then(|id| ui.get::<Button>(id))
            .map_or(100.0, |b| b.base.rect.r);
        p.text_drop(
            &right,
            Rect::new(add_r + 8.0, strip.t + 1.0, strip.r - 18.0, strip.b),
            &TextStyle::role(Font::Status).right(),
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
        // Below the header the window does not drag.
        if y >= 132.0 + self.top {
            return Some(Hit::Client);
        }
        None
    }

    fn event(&mut self, ui: &mut Ui, e: Event) {
        if input::event(self, ui, &e) {
            return;
        }
        let ids = self.ids;
        let s = self.snap();
        let is = |w: Option<WidgetId>| w == Some(e.id);
        match e.kind {
            EventKind::Custom(i) if is(ids.caption) => match caption_kind(ui, e.id, i) {
                CapKind::Pin | CapKind::Pinned => {
                    self.sh.cmd(Command::SetOnTop(!s.settings.on_top))
                }
                CapKind::Skin => {
                    self.toggle_popup(Kind::Skins, PopupReq::Skins, Anchor::skins(self.w - 9.0))
                }
                CapKind::Settings => self.toggle_popup(
                    Kind::Settings,
                    PopupReq::Settings,
                    Anchor::settings(self.w - 9.0),
                ),
                CapKind::Mini => self.sh.cmd(Command::SetMini(true)),
                CapKind::Minimize if s.settings.no_button() => self.sh.send(Do::Minimise),
                CapKind::Minimize => {
                    ui.minimize();
                    self.sh.cmd(Command::Minimized);
                }
                _ => self.sh.send(Do::CloseButton),
            },
            EventKind::Custom(_) if is(ids.list) => self.list_out(ui),
            EventKind::Custom(_) if is(ids.side) => self.side_out(ui),
            EventKind::Custom(1) if is(ids.lyrics) => {
                let t = ui.get::<LyricsView>(e.id).and_then(|l| l.seek_to);
                if let Some(t) = t {
                    self.sh.cmd(Command::Seek(t));
                }
            }
            EventKind::Clicked if is(ids.cover) => {
                self.drop_edit(ui);
                self.sh.cmd(Command::PlayingAlbum);
            }
            EventKind::Clicked if ids.links.contains(&Some(e.id)) => {
                if let Some(to) = ui.get::<Link>(e.id).and_then(|l| l.to.clone()) {
                    self.drop_edit(ui);
                    self.sh.cmd(to);
                }
            }
            EventKind::Clicked if is(ids.lline) => {
                if s.now.is_some() {
                    self.sh.cmd(Command::SetLyrics(true));
                }
            }
            EventKind::Clicked if is(ids.lcd) => {
                if s.now.is_some() {
                    self.toggle_popup(Kind::UpNext, PopupReq::UpNext, Anchor::up_next(self.top));
                }
            }
            EventKind::Changed { value, dragging } if is(ids.seek) => {
                let dur = s.player.duration;
                if dragging {
                    self.seek_drag = Some(value as f64 * dur);
                    self.update_time(ui, s.player.position);
                } else {
                    self.seek_drag = None;
                    self.sh.cmd(Command::Seek(value as f64 * dur));
                }
            }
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
            EventKind::Clicked if is(ids.prev) => self.sh.cmd(Command::Prev),
            EventKind::Clicked if is(ids.play) => self.sh.cmd(Command::PlayPause),
            EventKind::Clicked if is(ids.next) => self.sh.cmd(Command::Next),
            EventKind::Toggled(on) if is(ids.shuffle) => self.sh.cmd(Command::SetShuffle(on)),
            EventKind::Scrolled(x) if is(ids.divider) => {
                let w = metrics::side_width(ui.size().0, Some(x as f32));
                if self.side_drag.replace(w) != Some(w) {
                    self.place(ui);
                }
            }
            EventKind::Custom(DIVIDER_RESET) if is(ids.divider) => {
                self.side_drag = None;
                self.sh.cmd(Command::SetSideWidth(None));
            }
            EventKind::Custom(_) if is(ids.divider) => {
                if let Some(w) = self.side_drag.take() {
                    self.sh.cmd(Command::SetSideWidth(Some(w as u32)));
                }
            }
            EventKind::Clicked if is(ids.side_btn) => {
                self.sh.cmd(Command::SetSideList(!s.settings.side_list));
            }
            EventKind::Clicked if is(ids.repeat) => {
                self.sh.cmd(Command::SetRepeat(s.player.repeat.next()));
            }
            EventKind::Toggled(on) if is(ids.lyrics_btn) => self.sh.cmd(Command::SetLyrics(on)),
            EventKind::Clicked if is(ids.back) => self.sh.cmd(Command::SetLyrics(false)),
            EventKind::Selected(i) if is(ids.tabs) => {
                self.drop_edit(ui);
                let tabs = shown_tabs(s.settings.artists_tab);
                if let Some(&t) = tabs.get(i) {
                    self.sh.cmd(Command::SetTab(t));
                }
            }
            EventKind::Clicked if is(ids.picker) => {
                let req = match self.snap().view.tab {
                    Tab::Albums => PopupReq::AlbumSort,
                    _ => PopupReq::Picker,
                };
                self.toggle_popup(
                    Kind::Picker,
                    req,
                    Anchor::picker(self.top, self.side_w + self.side_btn_w),
                );
            }
            EventKind::Clicked if is(ids.album_back) => self.sh.cmd(Command::CloseAlbum),
            EventKind::Clicked if is(ids.search) => self.focus_search(ui),
            EventKind::Custom(SEARCH_CLEAR) if is(ids.search) => {
                self.clear_search(ui);
                self.focus_search(ui); // to type anew
            }
            EventKind::Clicked if is(ids.add) || is(ids.empty_add) => {
                self.sh.cmd(Command::AddMusicFolder);
            }
            EventKind::Clicked if is(ids.locate) => self.sh.cmd(Command::Locate),
            EventKind::Clicked if is(ids.open_folder) => self.sh.cmd(Command::OpenSongFolder),
            EventKind::Custom(BANNER_OPEN) if is(ids.banner) => {
                self.sh.cmd(Command::OpenUpdate);
            }
            EventKind::Custom(BANNER_INSTALL) if is(ids.banner) => {
                self.sh.cmd(Command::InstallUpdate);
            }
            EventKind::Custom(BANNER_CANCEL) if is(ids.banner) => {
                self.sh.cmd(Command::CancelUpdate);
            }
            EventKind::Custom(BANNER_DISMISS) if is(ids.banner) => {
                self.sh.cmd(Command::DismissUpdate);
            }
            _ => {}
        }
    }

    fn context_menu(
        &mut self,
        ui: &mut Ui,
        _screen: (i32, i32),
        at: Option<(f32, f32)>,
        widget: Option<WidgetId>,
    ) -> bool {
        let (x, y) = at.unwrap_or((40.0, 60.0));
        if widget.is_some() && widget == self.ids.list {
            self.context_menu_at(ui, x, y);
        } else if widget.is_some() && widget == self.ids.side {
            self.side_menu_at(ui, x, y);
        } else if widget.is_some() && widget == self.ids.picker {
            let v = &self.snap().view;
            let req = match v.tab {
                Tab::Albums => PopupReq::AlbumSort,
                _ => PopupReq::PlaylistMenu(v.playlist),
            };
            let anchor = Anchor::at(Owner::Main, x, y);
            self.sh.send(Do::Open(req, anchor, 0));
        } else if at.is_some() && self.over_bars(ui, x, y) {
            let anchor = Anchor::at(Owner::Main, x, y);
            self.sh.send(Do::Open(PopupReq::Bars, anchor, 0));
        } else if y < 132.0 + self.top
            && widget.is_none_or(|w| Some(w) == self.ids.cover || self.ids.links.contains(&Some(w)))
        {
            let anchor = Anchor::at(Owner::Main, x, y);
            self.sh.send(Do::Open(PopupReq::Settings, anchor, 0));
        }
        true
    }

    fn tick(&mut self, ui: &mut Ui, dt: f32) {
        let Some(p) = self.sh.player_now() else {
            // The model is busy (a dialog): look again shortly.
            ui.tick_after(100);
            return;
        };
        self.update_time(ui, p.position);
        if let Some(id) = self.ids.seek {
            if p.duration > 0.0 {
                let v = (p.position / p.duration) as f32;
                let sw = self.seek_w();
                let px_now = ui.get::<SeekBar>(id).map(|s| (s.value * sw).round());
                if px_now != Some((v * sw).round()) {
                    ui.update::<SeekBar, _>(id, |s| s.set_value(v));
                }
            }
        }
        let s = self.snap();
        if let Some(id) = self.ids.lcd.filter(|_| self.bars.wants(&s, &p)) {
            self.bars.step(ui, &self.sh, id, LCD_BARS, dt);
        }
        if !s.view.lyrics {
            self.update_lyric_line(ui, p.position);
        }
        if s.view.lyrics {
            if let Some(id) = self.ids.lyrics {
                if ui
                    .get::<LyricsView>(id)
                    .is_some_and(|lv| lv.changes_at(p.position))
                {
                    // Mostly just the sweep: repaint the current line only.
                    let area = ui
                        .update_quiet::<LyricsView, _>(id, |lv| lv.advance(p.position))
                        .flatten();
                    if let Some(r) = area {
                        ui.invalidate_rect(r);
                    }
                }
            }
        }
        self.schedule(ui, &p);
    }

    fn animation(&mut self, ui: &mut Ui, running: bool) {
        // Hidden or minimised, too: the bars come back from rest.
        if let Some(id) = self.ids.lcd.filter(|_| !running) {
            self.bars.rest(ui, &self.sh, id, LCD_BARS);
        }
    }

    fn theme_changed(&mut self, ui: &mut Ui) {
        if let Some(id) = self.ids.caption {
            ui.update::<CaptionBar, _>(id, |cb| {
                if let Some(it) = cb.items.iter_mut().find(|i| i.kind == CapKind::Skin) {
                    it.tooltip = skin_tooltip();
                }
            });
        }
    }

    fn close(&mut self, _ui: &mut Ui, by: CloseBy) -> bool {
        self.sh.send(Do::closing(by));
        false
    }

    fn key_first(&mut self, _ui: &mut Ui, k: Key) -> bool {
        self.sh.popup_open().is_some() && self.sh.popup_key(k)
    }

    fn key(&mut self, ui: &mut Ui, k: Key) -> bool {
        if self.sh.popup_open().is_some() {
            if self.sh.popup_key(k) {
                return true;
            }
            if k.vk == VK_ESCAPE {
                self.sh.close_popups(0, false);
                return true;
            }
        }
        if input::key(self, ui, k) {
            return true;
        }
        let s = self.snap();
        let v = &s.view;
        if k.ctrl && k.vk == u16::from(b'F') {
            self.focus_search(ui);
            return true;
        }
        if k.ctrl && k.vk == u16::from(b'L') {
            self.sh.cmd(Command::Locate);
            return true;
        }
        if k.ctrl && k.vk == u16::from(b'T') {
            self.sh.send(Do::FlipTheme);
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
        if k.vk == VK_SPACE {
            self.sh.cmd(Command::PlayPause);
        } else if k.vk == VK_LEFT {
            self.sh.cmd(Command::SeekBy(-5.0));
        } else if k.vk == VK_RIGHT {
            self.sh.cmd(Command::SeekBy(5.0));
        } else if k.vk == VK_UP {
            self.sh.cmd(Command::VolumeBy(0.05));
        } else if k.vk == VK_DOWN {
            self.sh.cmd(Command::VolumeBy(-0.05));
        } else if k.vk == VK_RETURN && !v.lyrics {
            let rows = self.list_mut(ui, |l| l.focus_or_selection());
            if let Some(r) = rows.filter(|r| !r.rows.is_empty()) {
                self.sh.cmd(Command::Play(r));
            }
        } else if k.vk == VK_DELETE && !v.lyrics {
            if let Some(r) = self.list_mut(ui, |l| l.selection()) {
                self.delete_rows(r);
            }
        } else if k.vk == VK_ESCAPE {
            if v.lyrics {
                self.sh.cmd(Command::SetLyrics(false));
            } else if !v.search.is_empty() {
                self.sh.cmd(Command::Search(String::new()));
                if let Some(ed) = &self.edit {
                    ed.set_text(ui, "");
                }
            } else if v.page().is_some() && !v.side {
                self.sh.cmd(Command::CloseAlbum);
            }
        } else if k.vk == VK_BACK && v.page().is_some() && !v.lyrics && !v.side {
            self.sh.cmd(Command::CloseAlbum);
        } else {
            return false;
        }
        true
    }

    fn timer(&mut self, ui: &mut Ui, id: usize) {
        if self.sh.edge_timer(Owner::Main, ui, id) {
            return;
        }
        if id == TIMER_EDIT {
            ui.kill_timer(id);
            if self.edit.as_ref().is_some_and(|e| e.text(ui).is_empty()) {
                self.drop_edit(ui);
            }
        }
    }

    fn button_down(&mut self, _ui: &mut Ui, _button: MouseButton) {
        // (A drag begins where the window belongs, not in mid-slide.)
        self.sh.edge_now(Owner::Main);
        self.close_menus();
    }

    fn activation(&mut self, _ui: &mut Ui, active: bool, other: Option<WinId>) {
        self.sh.activation();
        if active && other.is_none() {
            self.sh.edge_activated(Owner::Main);
        } else {
            self.sh.edge_look();
        }
        if !active && !self.sh.is_popup(other) {
            self.close_menus();
        }
    }

    fn place(&mut self, _ui: &mut Ui, e: PlaceEvent) -> bool {
        self.sh.window_place(Owner::Main, e)
    }

    fn files_dropped(&mut self, _ui: &mut Ui, paths: Vec<String>) {
        self.sh.cmd(Command::OpenPaths(paths));
    }

    input::native_messages!();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The banner in this state: its text, what its link does, what its ×
    /// does (or that there is none).
    fn banner(install: bool, step: UpdateStep) -> (Banner, String, Option<u32>) {
        let mut b = Banner::new();
        b.set(&UpdateInfo {
            version: "2.2.0".into(),
            has_link: true,
            install,
            step,
            ..UpdateInfo::default()
        });
        let (text, link) = (b.text.clone(), b.link());
        (b, text, link)
    }

    #[test]
    fn what_the_banner_offers() {
        super::super::on_text_thread(what_the_banner_offers_body);
    }

    fn what_the_banner_offers_body() {
        use UpdateStep::*;
        let (b, text, link) = banner(true, Offer);
        assert_eq!(text, "Version 2.2.0 is available");
        assert_eq!((link, b.link_label()), (Some(BANNER_INSTALL), "Update"));
        let (b, _, link) = banner(false, Offer);
        assert_eq!((link, b.link_label()), (Some(BANNER_OPEN), "Download"));
        let (b, text, link) = banner(true, Downloading(60));
        assert_eq!((text.as_str(), link), ("Downloading… 60%", None));
        let parts = b.parts();
        assert_eq!(parts.link, None);
        let close = |b: &Banner| b.part_at(b.parts().close.0 + 2.0, b.base.rect.t + 9.0);
        assert_eq!(close(&b), Some(BannerPart::Close));
        let (b, text, link) = banner(true, Restarting);
        assert_eq!((text.as_str(), link), ("Restarting…", None));
        assert_eq!(close(&b), None, "too late to cancel");
        for f in [
            UpdateFailure::Connection,
            UpdateFailure::NotReady,
            UpdateFailure::Damaged,
            UpdateFailure::DiskFull,
            UpdateFailure::NoAccess,
            UpdateFailure::WontStart,
        ] {
            let (b, text, link) = banner(true, Failed(f));
            assert_eq!((link, b.link_label()), (Some(BANNER_OPEN), "Download"));
            let room = b.parts().text;
            assert!(b.text_w <= room.1 - room.0, "{text:?} is cut off at 340");
        }
    }

    /// The second click of a double click is not for what came after the
    /// first.
    #[test]
    fn a_banner_that_changed_rests() {
        super::super::on_text_thread(a_banner_that_changed_rests_body);
    }

    fn a_banner_that_changed_rests_body() {
        let (mut b, ..) = banner(true, UpdateStep::Offer);
        assert!(b.changed.is_none());
        let mut u = b.info.clone().unwrap();
        u.step = UpdateStep::Downloading(0);
        b.set(&u);
        let since = b.changed.expect("another state");
        u.step = UpdateStep::Downloading(1);
        b.set(&u);
        assert_eq!(b.changed, Some(since), "only more of the same");
    }

    #[test]
    fn counts_and_empty_lists_in_words() {
        let line = |albums, songs| summary_text(Summary::Albums { albums, songs });
        assert_eq!(line(1, 1), "1 album · 1 song");
        assert_eq!(line(12, 134), "12 albums · 134 songs");

        let mut v = ViewState::default();
        let mut said = |tab, search: &str| {
            v.tab = tab;
            v.search = search.into();
            empty_list_text(&v)
        };
        assert_eq!(said(Tab::Playlist, ""), "This playlist is empty");
        assert_eq!(said(Tab::History, ""), "Nothing played yet");
        for tab in Tab::ALL {
            assert_eq!(said(tab, "zzz"), "No matches");
        }
    }

    #[test]
    fn the_close_button_says_what_it_does() {
        let mut s = SettingsState {
            background: Some(Background::Minimise),
            ..SettingsState::default()
        };
        assert_eq!(close_tooltip(&s), "Close");
        s.close_to_tray = true;
        assert_eq!(close_tooltip(&s), "Close: minimise (keeps playing)");
        s.background = Some(Background::Tray);
        assert_eq!(close_tooltip(&s), "Close to the tray (keeps playing)");
        s.background = None;
        assert_eq!(close_tooltip(&s), "Close");
    }

    #[test]
    fn the_minimise_button_says_where_it_goes() {
        let mut s = SettingsState {
            tray_icon: true,
            ..SettingsState::default()
        };
        let tip = |s: &SettingsState| text::tray_only::minimise(s.no_button());
        assert_eq!(tip(&s), "Minimise");
        s.tray_only = true;
        assert_ne!(tip(&s), "Minimise");
        // The tray is gone: there is a taskbar button again.
        s.tray_icon = false;
        assert_eq!(tip(&s), "Minimise");
    }
}
