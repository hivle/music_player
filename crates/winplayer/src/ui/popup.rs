//! Skinned popups, drawn as owned tool windows (native menus cannot take
//! the design's skin): the settings menu, the playlist picker drop-down,
//! the Up next popup, mini mode's song list, list context menus, their submenus and the small
//! name prompt (New playlist / Rename), and the question the first close
//! asks ("Keep playing in the tray, or exit?") and the one before
//! uninstalling (drawn by `uninstall.rs`). Where there
//! are no native message boxes and tray menus (Linux) also those: a
//! question or message ([`Message`]) and the tray icon's menu.
//!
//! Menus never take activation: the owner window keeps the focus and
//! forwards keys ([`PopupWin::key`]); a click elsewhere or deactivating
//! the owner closes them. The name prompt and the question are the
//! exceptions: they are activated and take the keys themselves.

use std::rc::Rc;
use std::time::Instant;

use wp_ui::keys::{
    VK_BACK, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN,
    VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
};

use wp_ui::geom::Rect;
use wp_ui::gfx::{self, TextStyle};
use wp_ui::icons::{self, Icon};
use wp_ui::paint::Painter;
use wp_ui::skin::{self, State};
use wp_ui::theme::{self, Font, Mode, Variant, C, G};
use wp_ui::window::{CloseBy, Event, Handler, Hit, Key, MouseEvent, Ui, WidgetId, WinId};

use super::clock::{ClockBody, Turned};
use super::draw::{self, Frame};
use super::input::{self, Input, InputEvent, InputKind, InputOwner};
use super::model::*;
use super::screens::{Do, Message, MessageKind, Owner, Shared, Snap, TrayAct};
use super::songs::{Did, SongList};
use super::text::{self, tr};
use super::uninstall::{Answer, UninstallBody};
use crate::shell::{edge, front};
use crate::uninstall::Plan;

/// Which popup (for the openers' pressed looks and toggling).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// Settings menu.
    Settings,
    /// The skins.
    Skins,
    /// Playlist picker drop-down.
    Picker,
    /// Up next.
    UpNext,
    /// Mini mode's song list.
    Songs,
    /// A context menu.
    Context,
    /// A submenu.
    Sub,
    /// The name prompt or the × question: takes the activation, closes
    /// itself.
    Prompt,
}

/// What the name prompt is for.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum PromptFor {
    /// A new playlist.
    NewPlaylist,
    /// A new playlist holding these rows.
    NewWith(Rows),
    /// Rename a playlist (id, current name).
    Rename(u64, String),
}

const ALBUM_SORTS: [AlbumSort; 4] = [
    AlbumSort::Artist,
    AlbumSort::Title,
    AlbumSort::Year,
    AlbumSort::RecentlyAdded,
];

/// An order of the Albums tab, in the menu and on the button that opens it.
pub(super) fn album_sort_label(s: AlbumSort) -> &'static str {
    match s {
        AlbumSort::Artist => tr("Artist", "歌手"),
        AlbumSort::Title => tr("Title", "标题"),
        AlbumSort::Year => tr("Year", "年份"),
        AlbumSort::RecentlyAdded => tr("Last added", "最近添加"),
    }
}

/// A popup to open.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum PopupReq {
    /// Settings ▾.
    Settings,
    /// The playlist picker drop-down.
    Picker,
    /// Up next (click NEXT).
    UpNext,
    /// The song list under the mini strip.
    Songs,
    /// Right click on list rows.
    Context {
        /// The rows.
        rows: Rows,
        /// The list they are in.
        kind: ListKind,
    },
    /// Right click on the picker (or a playlist in its drop-down).
    PlaylistMenu(u64),
    /// Submenu: Add to playlist.
    AddTo(Rows),
    /// The skins, under the skin button.
    Skins,
    /// Submenu: the skins.
    SkinMenu,
    /// Submenu: music folders.
    Folders,
    /// Submenu: options.
    Options,
    /// Submenu: sort a playlist.
    SortBy(u64),
    /// The order of the Albums tab (in the place of the playlist picker).
    AlbumSort,
    /// Submenu: the sleep timer.
    Sleep,
    /// Right click on the jumping bars.
    Bars,
    /// The name prompt.
    Prompt(PromptFor),
    /// The time of day the sleep timer is for.
    Clock,
    /// The first close: "Keep playing in the tray, or exit?" (or "in the
    /// background": [`text::closing`]).
    AskClose,
    /// A question or message of the host.
    Message(Message),
    /// The tray icon's menu.
    Tray,
    /// "Uninstall WinPlayer?"
    Uninstall(Rc<Plan>),
}

impl PopupReq {
    pub fn kind(&self) -> Kind {
        match self {
            PopupReq::Settings => Kind::Settings,
            PopupReq::Skins => Kind::Skins,
            PopupReq::Picker | PopupReq::AlbumSort => Kind::Picker,
            PopupReq::UpNext => Kind::UpNext,
            PopupReq::Songs => Kind::Songs,
            PopupReq::Context { .. }
            | PopupReq::PlaylistMenu(_)
            | PopupReq::Bars
            | PopupReq::Tray => Kind::Context,
            PopupReq::AddTo(_)
            | PopupReq::SkinMenu
            | PopupReq::Folders
            | PopupReq::Options
            | PopupReq::Sleep
            | PopupReq::SortBy(_) => Kind::Sub,
            PopupReq::Prompt(_)
            | PopupReq::Clock
            | PopupReq::AskClose
            | PopupReq::Message(_)
            | PopupReq::Uninstall(_) => Kind::Prompt,
        }
    }

    /// Popups whose content follows the model while open.
    fn live(&self) -> bool {
        matches!(
            self,
            PopupReq::UpNext
                | PopupReq::Picker
                | PopupReq::Folders
                | PopupReq::Options
                | PopupReq::Settings
                | PopupReq::Skins
                | PopupReq::SkinMenu
                | PopupReq::Tray
        )
    }
}

/// Where a popup opens.
#[derive(Clone, Copy, Debug)]
pub(super) struct Anchor {
    /// The window it hangs from.
    pub owner: Owner,
    /// Owner client DIPs.
    pub x: f32,
    /// Owner client DIPs.
    pub y: f32,
    /// `x` is the popup's right edge.
    pub right_aligned: bool,
    /// `y` is the popup's bottom edge.
    pub above: bool,
    /// Screen pixels instead of `x`, `y` (submenus).
    pub screen: Option<(i32, i32)>,
    /// The right edge it gets where there is no room at `screen`: a submenu
    /// goes to the other side of its menu, not over it.
    pub flip: Option<i32>,
    /// In the middle of the owner instead of at `x`, `y`.
    pub centred: bool,
}

impl Anchor {
    /// At a client point of the owner.
    pub fn at(owner: Owner, x: f32, y: f32) -> Anchor {
        Anchor {
            owner,
            x,
            y,
            right_aligned: false,
            above: false,
            screen: None,
            flip: None,
            centred: false,
        }
    }

    /// A question or message.
    pub fn message(owner: Owner) -> Anchor {
        Anchor {
            centred: true,
            ..Anchor::at(owner, 0.0, 0.0)
        }
    }

    /// The settings menu: under the caption group, right edge on the
    /// gutter (`right`: the caption group's right edge, client DIPs).
    pub fn settings(right: f32) -> Anchor {
        Anchor {
            right_aligned: true,
            ..Anchor::at(Owner::Main, right, 21.0)
        }
    }

    /// The skins: under their button, which is left of the last four.
    pub fn skins(right: f32) -> Anchor {
        Anchor::settings(right - 124.0)
    }

    /// The skins in mini mode: under their button, or above the strip where
    /// there is no room below.
    pub fn mini_skins(right: f32) -> Anchor {
        Anchor {
            right_aligned: true,
            ..Anchor::at(Owner::Mini, right, 21.0)
        }
    }

    /// The close question: under the caption group of the window that was
    /// asked to close (`right`: the group's right edge).
    pub fn ask_close(owner: Owner, right: f32) -> Anchor {
        Anchor {
            right_aligned: true,
            ..Anchor::at(owner, right, 24.0)
        }
    }

    /// The picker drop-down: under the picker (`top`: the height of the
    /// update banner, which moves the picker down).
    /// (`side`: the width of the side list, left of it.)
    pub fn picker(top: f32, side: f32) -> Anchor {
        Anchor::at(Owner::Main, 9.0 + side, 244.0 + top)
    }

    /// Up next: under the LCD (`top` as for [`Anchor::picker`]).
    pub fn up_next(top: f32) -> Anchor {
        Anchor::at(Owner::Main, 81.0, 100.0 + top)
    }

    /// The song list of the strip (which side of it is decided when it
    /// opens).
    pub fn songs() -> Anchor {
        Anchor::at(Owner::Mini, 0.0, 0.0)
    }
}

/// The left edge of a popup `w` wide that would like to be at `x`: all of it
/// between the edges of the work area, at the other side (`flip`: its right
/// edge there) if only that has room.
pub(super) fn across(x: i32, w: i32, flip: Option<i32>, (left, right): (i32, i32)) -> i32 {
    if x + w <= right {
        return x.max(left);
    }
    match flip.map(|r| r - w) {
        Some(x) if x >= left => x,
        _ => (right - w).max(left),
    }
}

/// What a menu entry does.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Act {
    /// Nothing (disabled).
    None,
    /// A model command.
    Cmd(Command),
    /// A theme choice.
    Theme(Mode),
    /// Opens a submenu.
    Sub(PopupReq),
    /// Opens the name prompt.
    Prompt(PromptFor),
    /// Asks for the time of the sleep timer.
    Clock,
    /// An entry of the tray icon's menu.
    Tray(TrayAct),
    /// Asks whether to uninstall.
    Uninstall,
}

/// The gutter mark of an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mark {
    None,
    Radio,
    Check,
    Icon(Icon),
    /// The logo of a skin.
    Logo(Mode),
}

/// A menu entry.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Entry {
    pub text: String,
    pub hint: String,
    pub mark: Mark,
    pub bold: bool,
    /// A tick at the right.
    pub chosen: bool,
    /// The accent note before the hint (picker: playing from here).
    pub note: bool,
    pub enabled: bool,
    /// × on hover (music folders).
    pub remove: Option<Command>,
    pub act: Act,
}

fn entry(text: &str, act: Act) -> Item {
    Item::Entry(Entry {
        text: text.into(),
        hint: String::new(),
        mark: Mark::None,
        bold: false,
        chosen: false,
        note: false,
        enabled: act != Act::None,
        remove: None,
        act,
    })
}

fn with(i: Item, f: impl FnOnce(&mut Entry)) -> Item {
    match i {
        Item::Entry(mut e) => {
            f(&mut e);
            Item::Entry(e)
        }
        other => other,
    }
}

/// A menu line.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Item {
    /// A bold band ("Theme").
    Header(String),
    /// The etched separator.
    Sep,
    /// An entry.
    Entry(Entry),
}

const ITEM_H: f32 = 22.0;
const SEP_H: f32 = 7.0;
const PAD: f32 = 3.0;
/// How often the clock looks how long it still is (ms).
const CLOCK_TICK: u32 = 1000;

fn item_h(i: &Item, first: bool) -> f32 {
    match i {
        Item::Header(_) => {
            if first {
                22.0
            } else {
                23.0
            }
        }
        Item::Sep => SEP_H,
        Item::Entry(_) => ITEM_H,
    }
}

/// Height of a menu with these items.
pub(super) fn menu_height(items: &[Item]) -> f32 {
    2.0 * PAD
        + items
            .iter()
            .enumerate()
            .map(|(i, it)| item_h(it, i == 0))
            .sum::<f32>()
}

/// Up next popup content.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct UpNextBody {
    data: UpNext,
    mode: String,
}

/// The name prompt.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PromptBody {
    title: String,
    initial: String,
    what: PromptFor,
}

/// The parts of the × question that take the keyboard, in Tab order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AskPart {
    Keep,
    Exit,
    Remember,
}

/// The × question.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct AskBody {
    /// What keeping it playing would do.
    to: Background,
    remember: bool,
    focus: AskPart,
    /// A key moved the focus: show it.
    keys: bool,
}

impl AskBody {
    const W: f32 = 262.0;
    const H: f32 = 2.0 * PAD + 22.0 + 10.0 + 18.0 + 8.0 + 18.0 + 10.0 + 24.0 + 8.0;

    fn rect(part: AskPart) -> Rect {
        let buttons = PAD + 22.0 + 10.0 + 18.0 + 8.0 + 18.0 + 10.0;
        let exit = Rect::xywh(Self::W - PAD - 8.0 - 72.0, buttons, 72.0, 24.0);
        match part {
            AskPart::Exit => exit,
            AskPart::Keep => Rect::xywh(exit.l - 6.0 - 104.0, buttons, 104.0, 24.0),
            AskPart::Remember => Rect::xywh(
                PAD + 7.0,
                PAD + 22.0 + 10.0 + 18.0 + 8.0,
                Self::W - 2.0 * (PAD + 7.0),
                18.0,
            ),
        }
    }

    fn at(x: f32, y: f32) -> Option<AskPart> {
        [AskPart::Keep, AskPart::Exit, AskPart::Remember]
            .into_iter()
            .find(|&p| Self::rect(p).contains(x, y))
    }

    fn step(&mut self, back: bool) {
        use AskPart::*;
        self.focus = match (self.focus, back) {
            (Keep, false) | (Remember, true) => Exit,
            (Exit, false) | (Keep, true) => Remember,
            (Remember, false) | (Exit, true) => Keep,
        };
        self.keys = true;
    }
}

/// A question (Yes / No) or message (OK) of the host.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct MessageBody {
    msg: Message,
    /// The height of the wrapped text.
    text_h: f32,
    /// The button that has the keyboard (Yes = 0, No = 1; OK = 0).
    focus: usize,
    /// A key moved the focus: show it.
    keys: bool,
}

impl MessageBody {
    const W: f32 = 300.0;
    /// The text starts where the title does.
    const PAD_X: f32 = PAD + 8.0;

    fn new(msg: &Message) -> MessageBody {
        let laid = gfx::layout_with_extent(&msg.text, &Self::style(), Self::text_w(), 2000.0);
        let h = laid.and_then(|(_, e)| e).map_or(0.0, |e| e.height);
        MessageBody {
            msg: msg.clone(),
            text_h: h.ceil().max(18.0),
            focus: Self::default_button(msg.kind),
            keys: false,
        }
    }

    fn style() -> TextStyle {
        let mut st = TextStyle::role(Font::MenuItem).wrapping().top();
        st.line_height = 18.0;
        st
    }

    fn text_w() -> f32 {
        Self::W - 2.0 * Self::PAD_X
    }

    /// Nothing is deleted by a stray Return.
    fn default_button(kind: MessageKind) -> usize {
        match kind {
            MessageKind::Question => 1,
            MessageKind::Info | MessageKind::Warning => 0,
        }
    }

    fn labels(&self) -> &'static [(&'static str, &'static str)] {
        match self.msg.kind {
            MessageKind::Question => &[("Yes", "是"), ("No", "否")],
            MessageKind::Info | MessageKind::Warning => &[("OK", "确定")],
        }
    }

    fn height(&self) -> f32 {
        2.0 * PAD + 22.0 + 12.0 + self.text_h + 12.0 + 24.0 + 8.0
    }

    /// The buttons, at the right.
    fn button(&self, i: usize) -> Rect {
        let n = self.labels().len();
        let from_right = (n - 1 - i) as f32;
        Rect::xywh(
            Self::W - PAD - 8.0 - 72.0 - from_right * 78.0,
            self.height() - PAD - 8.0 - 24.0,
            72.0,
            24.0,
        )
    }

    fn at(&self, x: f32, y: f32) -> Option<usize> {
        (0..self.labels().len()).find(|&i| self.button(i).contains(x, y))
    }

    /// Whether button `i` means yes.
    fn is_yes(&self, i: usize) -> bool {
        self.msg.kind == MessageKind::Question && i == 0
    }
}

/// A popup's content.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Body {
    /// A menu: items, width, rounded top corners (context menus).
    Menu {
        items: Vec<Item>,
        w: f32,
        round_top: bool,
    },
    /// Up next.
    UpNext(UpNextBody),
    /// Mini mode's song list (which reads the model itself).
    Songs(Box<SongList>),
    /// The name prompt.
    Prompt(PromptBody),
    /// The time of the sleep timer.
    Clock(ClockBody),
    /// The × question.
    Ask(AskBody),
    /// A question or message of the host.
    Message(MessageBody),
    /// "Uninstall WinPlayer?"
    Uninstall(UninstallBody),
}

const UQ_ROWS: usize = 5;

impl Body {
    /// Size in DIPs.
    pub fn size(&self) -> (f32, f32) {
        match self {
            Body::Menu { items, w, .. } => (*w, menu_height(items)),
            Body::UpNext(u) => {
                let rows = u.data.rows.len().clamp(1, UQ_ROWS) as f32;
                let foot = if u.data.total > UQ_ROWS { 24.0 } else { 0.0 };
                (250.0, 2.0 * PAD + 22.0 + rows * 24.0 + foot)
            }
            Body::Songs(l) => l.size(),
            Body::Ask(_) => (AskBody::W, AskBody::H),
            Body::Message(m) => (MessageBody::W, m.height()),
            Body::Uninstall(u) => u.size(),
            Body::Clock(c) => c.size(),
            Body::Prompt(_) => (250.0, 2.0 * PAD + 22.0 + 8.0 + 22.0 + 8.0 + 24.0 + 8.0),
        }
    }
}

fn repeat_mode(p: &Player) -> String {
    let r = match p.repeat {
        Repeat::Off => tr("Repeat off", "不循环"),
        Repeat::All => tr("Repeat all", "列表循环"),
        Repeat::One => tr("Repeat one", "单曲循环"),
    };
    if p.shuffle {
        format!("{} · {r}", tr("Shuffle", "随机"))
    } else {
        r.into()
    }
}

/// The items of a list context menu.
pub(super) fn context_len(kind: ListKind) -> Vec<Item> {
    context_items(&Rows::default(), kind)
}

/// How a playlist is shown: each has its own choice.
fn view_items(p: &PlaylistEntry) -> [Item; 2] {
    let v = p.view;
    let headings = PlaylistView {
        albums: !v.albums,
        ..v
    };
    [
        entry(tr("Sort by", "排序方式"), Act::Sub(PopupReq::SortBy(p.id))),
        with(
            entry(
                tr("Album headings", "显示专辑标题"),
                Act::Cmd(Command::SetPlaylistView(p.id, headings)),
            ),
            |e| {
                e.mark = if v.headings() {
                    Mark::Check
                } else {
                    Mark::None
                };
                // (By title every song would get one.)
                e.enabled = v.sort != PlaylistSort::Title;
            },
        ),
    ]
}

fn context_items(rows: &Rows, kind: ListKind) -> Vec<Item> {
    let mut v = vec![
        with(
            entry(tr("Play", "播放"), Act::Cmd(Command::Play(rows.clone()))),
            |e| {
                e.bold = true;
                e.mark = Mark::Icon(Icon::RowPlay);
            },
        ),
        entry(
            tr("Play next", "下一首播放"),
            Act::Cmd(Command::PlayNext(rows.clone())),
        ),
        with(
            entry(
                tr("Add to playlist", "添加到歌单"),
                Act::Sub(PopupReq::AddTo(rows.clone())),
            ),
            |_| {},
        ),
        Item::Sep,
        with(
            entry(
                tr("Show in folder", "在文件夹中显示"),
                Act::Cmd(Command::ShowInFolder(rows.clone())),
            ),
            |e| e.mark = Mark::Icon(Icon::Folder),
        ),
    ];
    match kind {
        ListKind::Playlist => v.push(entry(
            tr("Remove from playlist", "从歌单移除"),
            Act::Cmd(Command::Remove(rows.clone())),
        )),
        // The history is read-only apart from "Clear history" (DESIGN.md,
        // as the C++ app).
        ListKind::History => v.push(entry(
            tr("Clear history…", "清空历史…"),
            Act::Cmd(Command::ClearHistory),
        )),
        _ => {}
    }
    v
}

fn menu(items: Vec<Item>, w: f32, round_top: bool) -> Body {
    Body::Menu {
        items,
        w,
        round_top,
    }
}

/// Builds a popup's content from the model snapshot.
pub(super) fn build(req: &PopupReq, s: &Snap) -> Body {
    match req {
        PopupReq::Settings => {
            let mut items = vec![
                with(
                    entry(tr("Skin", "皮肤"), Act::Sub(PopupReq::SkinMenu)),
                    |e| {
                        e.mark = Mark::Icon(Icon::Skin);
                        e.hint = text::skin_name(theme::mode()).into();
                    },
                ),
                with(
                    entry(
                        tr("Music folders…", "音乐文件夹…"),
                        Act::Sub(PopupReq::Folders),
                    ),
                    |e| e.mark = Mark::Icon(Icon::Folder),
                ),
                entry(tr("Options", "选项"), Act::Sub(PopupReq::Options)),
                with(
                    entry(tr("Sleep timer", "睡眠定时"), Act::Sub(PopupReq::Sleep)),
                    |e| {
                        e.hint = match s.settings.sleep {
                            Some(t) => match (t.clock(), t.minutes_left()) {
                                (Some(clock), _) => format!("{} {clock}", tr("at", "在")),
                                (_, Some(m)) => {
                                    format!("{m} {}", tr("min left", "分钟后"))
                                }
                                _ => tr("this song", "播完本曲").into(),
                            },
                            None => String::new(),
                        }
                    },
                ),
            ];
            // Only in a build that has an update address.
            if s.settings.update_check.is_some() {
                items.push(entry(
                    tr("Check for updates", "检查更新"),
                    Act::Cmd(Command::CheckForUpdates),
                ));
            }
            items.push(entry(tr("Exit", "退出"), Act::Cmd(Command::Exit)));
            menu(items, 214.0, false)
        }
        PopupReq::Picker => {
            let mut items: Vec<Item> = s
                .playlists
                .iter()
                .map(|p| {
                    let shown = p.id == s.view.playlist;
                    with(entry(&p.name, Act::Cmd(Command::ShowPlaylist(p.id))), |e| {
                        e.bold = shown;
                        e.mark = if shown { Mark::Radio } else { Mark::None };
                        e.note = p.playing;
                        e.hint = text::count(p.songs);
                    })
                })
                .collect();
            items.push(Item::Sep);
            items.push(with(
                entry(
                    tr("New playlist…", "新建歌单…"),
                    Act::Prompt(PromptFor::NewPlaylist),
                ),
                |e| e.mark = Mark::Icon(Icon::Plus),
            ));
            items.push(entry(
                tr("Import playlists…", "导入歌单…"),
                Act::Cmd(Command::ImportPlaylist),
            ));
            // The view of the playlist on screen: each has its own.
            if let Some(p) = s.shown_playlist() {
                items.push(Item::Sep);
                items.extend(view_items(p));
            }
            menu(items, 206.0, false)
        }
        PopupReq::UpNext => Body::UpNext(UpNextBody {
            data: s.up_next.clone(),
            mode: repeat_mode(&s.player),
        }),
        // Not from the snapshot, which does not hold it: `Shared::open`.
        PopupReq::Songs => menu(Vec::new(), 0.0, false),
        PopupReq::Context { rows, kind } => menu(context_items(rows, *kind), 176.0, true),
        PopupReq::PlaylistMenu(id) => {
            let Some(p) = s.playlists.iter().find(|p| p.id == *id) else {
                return menu(Vec::new(), 176.0, true);
            };
            let name = p.name.clone();
            let items = vec![
                entry(
                    tr("Rename…", "重命名…"),
                    Act::Prompt(PromptFor::Rename(*id, name)),
                ),
                entry(tr("Sort by", "排序"), Act::Sub(PopupReq::SortBy(*id))),
                entry(
                    tr("Export…", "导出…"),
                    Act::Cmd(Command::ExportPlaylist(*id)),
                ),
                Item::Sep,
                with(
                    entry(
                        tr("New playlist…", "新建歌单…"),
                        Act::Prompt(PromptFor::NewPlaylist),
                    ),
                    |e| e.mark = Mark::Icon(Icon::Plus),
                ),
                entry(
                    tr("Import playlists…", "导入歌单…"),
                    Act::Cmd(Command::ImportPlaylist),
                ),
                Item::Sep,
                entry(tr("Delete", "删除"), Act::Cmd(Command::DeletePlaylist(*id))),
            ];
            menu(items, 176.0, true)
        }
        PopupReq::AddTo(rows) => {
            let mut items: Vec<Item> = s
                .playlists
                .iter()
                .map(|p| {
                    with(
                        entry(
                            &p.name,
                            Act::Cmd(Command::AddToPlaylist(rows.clone(), Target::Playlist(p.id))),
                        ),
                        |e| e.hint = text::count(p.songs),
                    )
                })
                .collect();
            if !items.is_empty() {
                items.push(Item::Sep);
            }
            items.push(with(
                entry(
                    tr("New playlist…", "新建歌单…"),
                    Act::Prompt(PromptFor::NewWith(rows.clone())),
                ),
                |e| e.mark = Mark::Icon(Icon::Plus),
            ));
            menu(items, 190.0, true)
        }
        PopupReq::Folders => {
            let mut items = vec![Item::Header(tr("Music folders", "音乐文件夹").into())];
            for (i, f) in s.settings.folders.iter().enumerate() {
                let shown = super::text::short_path(f, 34);
                items.push(with(entry(&shown, Act::None), |e| {
                    e.enabled = true;
                    e.mark = Mark::Icon(Icon::Folder);
                    e.remove = Some(Command::RemoveMusicFolder(i));
                }));
            }
            items.push(Item::Sep);
            items.push(with(
                entry(
                    tr("Add music folder…", "添加音乐文件夹…"),
                    Act::Cmd(Command::AddMusicFolder),
                ),
                |e| e.mark = Mark::Icon(Icon::FolderAdd),
            ));
            items.push(with(
                entry(
                    tr("Rescan library", "重新扫描音乐库"),
                    if s.settings.scanning {
                        Act::None
                    } else {
                        Act::Cmd(Command::Rescan)
                    },
                ),
                |e| {
                    if s.settings.scanning {
                        e.hint = tr("scanning…", "扫描中…").into();
                    }
                },
            ));
            menu(items, 260.0, true)
        }
        PopupReq::Options => {
            let st = &s.settings;
            let check = |on: bool| if on { Mark::Check } else { Mark::None };
            let lang = |l: Language| {
                if st.language == l {
                    Mark::Radio
                } else {
                    Mark::None
                }
            };
            // The switch is for the window the menu belongs to.
            let on_top = if s.view.mini {
                st.mini_on_top
            } else {
                st.on_top
            };
            let (top_works, over_works) = front::on_top_support();
            let edge_works = edge::supported();
            let has_keys = matches!(st.global_keys, GlobalKeys::Alt | GlobalKeys::CtrlAlt);
            let mut items = vec![
                with(
                    entry(
                        tr("Always on top", "总在最前"),
                        Act::Cmd(Command::SetOnTop(!on_top)),
                    ),
                    |e| e.mark = check(on_top),
                ),
                with(
                    entry(
                        tr(
                            "Stay over borderless full screen",
                            "在无边框全屏窗口之上显示",
                        ),
                        Act::Cmd(Command::SetOverBorderless(!st.over_borderless)),
                    ),
                    |e| e.mark = check(st.over_borderless),
                ),
                with(
                    entry(
                        tr("Hide at the screen edge", "贴边自动隐藏"),
                        Act::Cmd(Command::SetEdgeHide(!st.edge_hide)),
                    ),
                    |e| e.mark = check(st.edge_hide),
                ),
                with(
                    entry(
                        tr("Jumping bars", "跳动频谱"),
                        Act::Cmd(Command::SetBars(!st.bars)),
                    ),
                    |e| e.mark = check(st.bars),
                ),
                with(
                    entry(
                        tr("Artists tab", "歌手标签页"),
                        Act::Cmd(Command::SetArtistsTab(!st.artists_tab)),
                    ),
                    |e| e.mark = check(st.artists_tab),
                ),
                with(
                    entry(
                        tr("Side list", "侧边列表"),
                        Act::Cmd(Command::SetSideList(!st.side_list)),
                    ),
                    |e| e.mark = check(st.side_list),
                ),
                with(
                    entry(
                        text::global_keys(st.global_keys),
                        Act::Cmd(Command::SetGlobalKeys(!has_keys)),
                    ),
                    |e| e.mark = check(has_keys),
                ),
                Item::Sep,
                with(
                    entry(
                        text::closing::option(st.background.unwrap_or(Background::Tray)),
                        Act::Cmd(Command::SetCloseToTray(!st.close_to_tray)),
                    ),
                    |e| e.mark = check(st.close_to_tray),
                ),
                with(
                    entry(
                        text::tray_only::option(),
                        Act::Cmd(Command::SetTrayOnly(!st.tray_only)),
                    ),
                    |e| e.mark = check(st.tray_only),
                ),
                with(
                    entry(
                        tr("Notify on track change", "切换歌曲时通知"),
                        Act::Cmd(Command::SetNotify(!st.notify)),
                    ),
                    |e| e.mark = check(st.notify),
                ),
                with(
                    entry(
                        tr("Same loudness for every song", "所有歌曲音量一致"),
                        Act::Cmd(Command::SetSameLoudness(!st.same_loudness)),
                    ),
                    |e| e.mark = check(st.same_loudness),
                ),
                with(
                    entry(
                        tr("Resume the last song on start", "启动时继续上次的歌曲"),
                        Act::Cmd(Command::SetResume(!st.resume)),
                    ),
                    |e| e.mark = check(st.resume),
                ),
            ];
            // Only what works here: the window manager may not have the one
            // or not allow the other, closing may only be able to exit, and
            // without a tray icon the taskbar button is the only one.
            items.retain(|i| match i {
                Item::Entry(e) => match e.act {
                    Act::Cmd(Command::SetOnTop(_)) => top_works,
                    Act::Cmd(Command::SetOverBorderless(_)) => over_works,
                    Act::Cmd(Command::SetEdgeHide(_)) => edge_works,
                    Act::Cmd(Command::SetCloseToTray(_)) => st.background.is_some(),
                    Act::Cmd(Command::SetTrayOnly(_)) => st.tray_icon,
                    Act::Cmd(Command::SetGlobalKeys(_)) => cfg!(windows),
                    _ => true,
                },
                _ => true,
            });
            // Only where there is a menu bar with our icon (macOS).
            if let Some((buttons, title)) = st.menu_bar {
                items.push(with(
                    entry(
                        tr("Play buttons in the menu bar", "菜单栏播放按钮"),
                        Act::Cmd(Command::SetMenuBarButtons(!buttons)),
                    ),
                    |e| e.mark = check(buttons),
                ));
                items.push(with(
                    entry(
                        tr("Song title in the menu bar", "菜单栏显示歌名"),
                        Act::Cmd(Command::SetMenuBarTitle(!title)),
                    ),
                    |e| e.mark = check(title),
                ));
            }
            // Only in a build that has an update address.
            if let Some(on) = st.update_check {
                items.push(with(
                    entry(
                        tr("Check for updates automatically", "自动检查更新"),
                        Act::Cmd(Command::SetUpdateCheck(!on)),
                    ),
                    |e| e.mark = check(on),
                ));
            }
            items.extend([
                Item::Sep,
                with(
                    entry(
                        tr("Import playlists…", "导入歌单…"),
                        Act::Cmd(Command::ImportPlaylist),
                    ),
                    |_| {},
                ),
                Item::Header(tr("Language (after restart)", "语言（重启后生效）").into()),
                with(
                    entry(
                        tr("Automatic", "自动"),
                        Act::Cmd(Command::SetLanguage(Language::Auto)),
                    ),
                    |e| e.mark = lang(Language::Auto),
                ),
                with(
                    entry("English", Act::Cmd(Command::SetLanguage(Language::English))),
                    |e| e.mark = lang(Language::English),
                ),
                with(
                    entry("中文", Act::Cmd(Command::SetLanguage(Language::Chinese))),
                    |e| e.mark = lang(Language::Chinese),
                ),
                Item::Sep,
                entry(
                    tr("Uninstall WinPlayer…", "卸载 WinPlayer…"),
                    Act::Uninstall,
                ),
            ]);
            menu(items, 284.0, true)
        }
        PopupReq::Bars => {
            let items = vec![entry(
                tr("Hide the bars", "隐藏跳动频谱"),
                Act::Cmd(Command::SetBars(false)),
            )];
            menu(items, 150.0, true)
        }
        PopupReq::AlbumSort => {
            let now = s.settings.album_sort;
            let items = ALBUM_SORTS.map(|sort| {
                with(
                    entry(
                        album_sort_label(sort),
                        Act::Cmd(Command::SetAlbumSort(sort)),
                    ),
                    |e| e.mark = if now == sort { Mark::Radio } else { Mark::None },
                )
            });
            let mut all = vec![Item::Header(tr("Sort albums by", "专辑排序").into())];
            all.extend(items);
            menu(all, 176.0, false)
        }
        PopupReq::Skins | PopupReq::SkinMenu => {
            let mode = theme::mode();
            let shown = theme::current().variant;
            let pair = mode.pair();
            // One skin for both halves of the day, or one for each.
            let row = |v: Variant| {
                let chosen = match pair {
                    Some((light, dark)) => v == light || v == dark,
                    None => v == shown,
                };
                let act = Act::Theme(mode.picked(v));
                with(entry(text::skin_name(Mode::fixed(v)), act), |e| {
                    e.mark = Mark::Logo(Mode::fixed(v));
                    e.chosen = chosen;
                    e.bold = v == shown;
                })
            };
            let follow = Act::Theme(mode.follow_switched(shown, theme::kept()));
            let mut items = vec![
                with(entry(text::skin_name(Mode::FollowWindows), follow), |e| {
                    e.mark = Mark::Logo(Mode::FollowWindows);
                    e.chosen = pair.is_some();
                }),
                Item::Header(tr("Light mode", "浅色模式").into()),
            ];
            let (dark_skins, light_skins): (Vec<_>, Vec<_>) =
                Variant::ALL.into_iter().partition(|v| v.is_dark());
            items.extend(light_skins.into_iter().map(row));
            items.push(Item::Header(tr("Dark mode", "深色模式").into()));
            items.extend(dark_skins.into_iter().map(row));
            menu(items, 190.0, false)
        }
        PopupReq::Sleep => {
            let now = s.settings.sleep;
            let radio = |on: bool| if on { Mark::Radio } else { Mark::None };
            let mut items = vec![with(
                entry(tr("Off", "关闭"), Act::Cmd(Command::SleepOff)),
                |e| e.mark = radio(now.is_none()),
            )];
            items.extend(Sleep::MINUTES.map(|m| {
                let label = format!("{m} {}", tr("minutes", "分钟"));
                with(entry(&label, Act::Cmd(Command::SleepIn(m))), |e| {
                    e.mark = radio(matches!(now, Some(Sleep::At(set, _)) if set == m))
                })
            }));
            let clock = now.and_then(|t| t.clock());
            items.push(with(
                entry(tr("At a time…", "指定时间…"), Act::Clock),
                |e| {
                    e.mark = radio(clock.is_some());
                    e.hint = clock.unwrap_or_default();
                },
            ));
            items.push(with(
                entry(
                    tr("End of this song", "播完本曲"),
                    Act::Cmd(Command::SleepAtSongEnd),
                ),
                |e| e.mark = radio(now == Some(Sleep::SongEnd)),
            ));
            menu(items, 190.0, true)
        }
        PopupReq::SortBy(id) => {
            let Some(p) = s.playlists.iter().find(|p| p.id == *id) else {
                return menu(Vec::new(), 176.0, true);
            };
            let mut items: Vec<Item> = PlaylistSort::ALL
                .into_iter()
                .map(|sort| {
                    let label = match sort {
                        PlaylistSort::Own => tr("My order", "我的顺序"),
                        PlaylistSort::Title => tr("Title", "标题"),
                        PlaylistSort::Artist => tr("Artist", "歌手"),
                        PlaylistSort::Album => tr("Album", "专辑"),
                        PlaylistSort::Newest => tr("Last added first", "最近添加在前"),
                    };
                    let view = PlaylistView { sort, ..p.view };
                    with(
                        entry(label, Act::Cmd(Command::SetPlaylistView(p.id, view))),
                        |e| {
                            let now = p.view.sort == sort;
                            e.mark = if now { Mark::Radio } else { Mark::None };
                        },
                    )
                })
                .collect();
            items.push(Item::Sep);
            items.push(with(
                entry(
                    tr("Keep as my order", "设为我的顺序"),
                    Act::Cmd(Command::KeepPlaylistOrder(p.id)),
                ),
                |e| e.enabled = p.view.sort != PlaylistSort::Own,
            ));
            menu(items, 176.0, true)
        }
        PopupReq::AskClose => Body::Ask(AskBody {
            to: s.settings.background.unwrap_or(Background::Tray),
            remember: true,
            focus: AskPart::Keep,
            keys: false,
        }),
        PopupReq::Message(m) => Body::Message(MessageBody::new(m)),
        PopupReq::Uninstall(p) => Body::Uninstall(UninstallBody::new(p)),
        PopupReq::Clock => Body::Clock(ClockBody::new(s.settings.sleep)),
        // The entries of the menu the desktop shows (`shell::linux::tray`).
        PopupReq::Tray => {
            let playing = s.player.state == PlayState::Playing;
            let items = vec![
                entry(
                    if playing {
                        tr("Pause", "暂停")
                    } else {
                        tr("Play", "播放")
                    },
                    Act::Tray(TrayAct::PlayPause),
                ),
                entry(tr("Previous", "上一首"), Act::Tray(TrayAct::Prev)),
                entry(tr("Next", "下一首"), Act::Tray(TrayAct::Next)),
                Item::Sep,
                with(
                    entry(
                        tr("Show WinPlayer", "显示 WinPlayer"),
                        Act::Tray(TrayAct::Show),
                    ),
                    |e| e.bold = true,
                ),
                Item::Sep,
                entry(tr("Exit", "退出"), Act::Tray(TrayAct::Exit)),
            ];
            menu(items, 176.0, true)
        }
        PopupReq::Prompt(what) => {
            let (title, initial) = match what {
                PromptFor::NewPlaylist | PromptFor::NewWith(_) => (
                    tr("New playlist", "新建歌单").to_string(),
                    tr("New playlist", "新建歌单").to_string(),
                ),
                PromptFor::Rename(_, name) => {
                    (tr("Rename playlist", "重命名歌单").into(), name.clone())
                }
            };
            Body::Prompt(PromptBody {
                title,
                initial,
                what: what.clone(),
            })
        }
    }
}

/// A popup window's handler.
pub(super) struct PopupWin {
    sh: Rc<Shared>,
    req: PopupReq,
    body: Body,
    owner: Owner,
    level: usize,
    hover: Option<usize>,
    /// Up next: over the × of the hovered row.
    over_x: bool,
    press: Option<(usize, f32)>,
    drag_to: Option<usize>,
    edit: Option<Input>,
    /// Prompt buttons: hovered / pressed (0 = OK, 1 = Cancel).
    btn_hover: Option<usize>,
    /// The × question: hovered and pressed parts.
    ask_hover: Option<AskPart>,
    ask_down: Option<AskPart>,
    done: bool,
}

impl PopupWin {
    pub fn new(sh: Rc<Shared>, req: PopupReq, body: Body, owner: Owner, level: usize) -> PopupWin {
        PopupWin {
            sh,
            req,
            body,
            owner,
            level,
            hover: None,
            over_x: false,
            press: None,
            drag_to: None,
            edit: None,
            btn_hover: None,
            ask_hover: None,
            ask_down: None,
            done: false,
        }
    }

    /// The model changed while open (Up next edits, playlists, folders).
    pub fn sync(&mut self, ui: &mut Ui, s: &Snap) {
        if let (Body::Ask(a), Some(to)) = (&mut self.body, s.settings.background) {
            // The tray came or went under the question.
            if a.to != to {
                a.to = to;
                ui.invalidate();
            }
            return;
        }
        if let Body::Songs(l) = &mut self.body {
            if self.sh.read(|m| l.sync(m)) != Some(true) {
                return;
            }
            let ((w, h), above) = (l.size(), l.above);
            let was = ui.window_rect();
            if ui.to_px(h) != was.height() {
                ui.set_size(w, h);
                if above {
                    ui.move_to(was.left, was.bottom - ui.to_px(h));
                }
            }
            ui.invalidate();
            return;
        }
        if !self.req.live() {
            return;
        }
        let body = build(&self.req, s);
        if body != self.body {
            self.body = body;
            let (w, h) = self.body.size();
            ui.set_size(w, h);
            if let Some(hv) = self.hover {
                if hv >= self.count() {
                    self.hover = None;
                }
            }
            ui.invalidate();
        }
    }

    fn count(&self) -> usize {
        match &self.body {
            Body::Menu { items, .. } => items.len(),
            Body::UpNext(u) => u.data.rows.len().min(UQ_ROWS),
            Body::Songs(_)
            | Body::Prompt(_)
            | Body::Ask(_)
            | Body::Message(_)
            | Body::Clock(_)
            | Body::Uninstall(_) => 0,
        }
    }

    /// The prompt window was activated: its EDIT takes the focus.
    pub fn activated(&mut self, ui: &mut Ui) {
        if let Body::Uninstall(u) = &mut self.body {
            u.shown();
            for tip in u.tips() {
                ui.add(tip);
            }
        }
        if let Body::Clock(_) = &self.body {
            ui.tick_after(CLOCK_TICK);
        }
        let Body::Prompt(p) = &self.body else { return };
        let (w, _) = self.body.size();
        let r = Rect::new(
            PAD + 8.0 + 6.0,
            PAD + 22.0 + 8.0 + 3.0,
            w - PAD - 8.0 - 6.0,
            PAD + 22.0 + 8.0 + 19.0,
        );
        self.edit = Input::create(ui, InputKind::Prompt, r, &p.initial);
        if let Some(ed) = &self.edit {
            ed.focus_select_all(ui);
        }
    }

    /// Shows the pointer over an item (demo).
    pub fn set_hover(&mut self, ui: &mut Ui, i: Option<usize>) {
        if let (Body::Songs(l), Some(i)) = (&mut self.body, i) {
            self.sh.read(|m| l.select(m, i));
        }
        self.hover = i;
        ui.invalidate();
    }

    /// Opens the submenu `req` from its row, hovered (demo).
    pub fn demo_open_sub(&mut self, ui: &mut Ui, req: &PopupReq) {
        let row = match &self.body {
            Body::Menu { items, .. } => items.iter().position(
                |it| matches!(it, Item::Entry(e) if matches!(&e.act, Act::Sub(r) if r == req)),
            ),
            _ => None,
        };
        if let Some(i) = row {
            self.hover = Some(i);
            self.open_sub(ui, i, req.clone());
            ui.invalidate();
        }
    }

    fn item_rects(&self) -> Vec<(f32, f32)> {
        let mut out = Vec::new();
        if let Body::Menu { items, .. } = &self.body {
            let mut y = PAD;
            for (i, it) in items.iter().enumerate() {
                let h = item_h(it, i == 0);
                out.push((y, y + h));
                y += h;
            }
        }
        out
    }

    fn entry(&self, i: usize) -> Option<&Entry> {
        match &self.body {
            Body::Menu { items, .. } => match items.get(i) {
                Some(Item::Entry(e)) => Some(e),
                _ => None,
            },
            _ => None,
        }
    }

    fn index_at(&self, ui: &Ui, x: f32, y: f32) -> Option<usize> {
        let (w, _) = ui.size();
        if x < PAD || x >= w - PAD {
            return None;
        }
        match &self.body {
            Body::Menu { .. } => self
                .item_rects()
                .iter()
                .position(|&(t, b)| y >= t && y < b)
                .filter(|&i| self.entry(i).is_some_and(|e| e.enabled)),
            Body::UpNext(u) => {
                let top = PAD + 22.0;
                if y < top {
                    return None;
                }
                let i = ((y - top) / 24.0) as usize;
                (i < u.data.rows.len().min(UQ_ROWS)).then_some(i)
            }
            Body::Songs(_)
            | Body::Prompt(_)
            | Body::Ask(_)
            | Body::Message(_)
            | Body::Clock(_)
            | Body::Uninstall(_) => None,
        }
    }

    fn remove_box(&self, ui: &Ui, i: usize) -> Rect {
        let (w, _) = ui.size();
        match &self.body {
            Body::UpNext(_) => {
                let top = PAD + 22.0 + i as f32 * 24.0;
                Rect::xywh(w - PAD - 1.0 - 6.0 - 16.0, top + 4.0, 16.0, 16.0)
            }
            _ => {
                let (t, _) = self.item_rects().get(i).copied().unwrap_or((0.0, 0.0));
                Rect::xywh(w - PAD - 1.0 - 5.0 - 16.0, t + 3.0, 16.0, 16.0)
            }
        }
    }

    fn hover_changed(&mut self, ui: &mut Ui) {
        // A submenu entry under the pointer opens its submenu; another
        // entry closes it.
        let sub = self
            .hover
            .and_then(|i| self.entry(i).map(|e| (i, e.act.clone())));
        match sub {
            Some((i, Act::Sub(req))) => self.open_sub(ui, i, req),
            _ => self.sh.send(Do::Close(self.level + 1)),
        }
    }

    fn open_sub(&self, ui: &Ui, i: usize, req: PopupReq) {
        let already = self
            .sh
            .popups
            .borrow()
            .get(self.level + 1)
            .is_some_and(|(r, w)| *r == req && w.alive());
        if already {
            return;
        }
        let (w, _) = ui.size();
        let (t, _) = self.item_rects().get(i).copied().unwrap_or((0.0, 0.0));
        let wr = ui.window_rect();
        let s = ui.scale();
        let anchor = super::popup::Anchor {
            screen: Some((
                wr.left + ((w - 2.0) * s).round() as i32,
                wr.top + ((t - PAD) * s).round() as i32,
            )),
            flip: Some(wr.left + (2.0 * s).round() as i32),
            ..Anchor::at(self.owner, 0.0, 0.0)
        };
        self.sh.send(Do::Open(req, anchor, self.level + 1));
    }

    fn activate(&mut self, ui: &mut Ui, i: usize) {
        match &self.body {
            Body::Menu { .. } => {
                let Some(e) = self.entry(i).cloned() else {
                    return;
                };
                if !e.enabled {
                    return;
                }
                match e.act {
                    Act::None => {}
                    Act::Sub(req) => self.open_sub(ui, i, req),
                    Act::Cmd(c) => {
                        self.sh.send(Do::Close(0));
                        self.sh.cmd(c);
                    }
                    // (The list stays: to try another, or pick the second.)
                    Act::Theme(m) => {
                        self.sh.send(Do::Theme(m));
                    }
                    Act::Prompt(p) => {
                        self.sh.send(Do::Close(0));
                        self.sh.send(Do::Open(
                            PopupReq::Prompt(p),
                            Anchor::at(self.owner, 45.0, 60.0),
                            0,
                        ));
                    }
                    Act::Clock => {
                        self.sh.send(Do::Close(0));
                        self.sh.send(Do::Open(
                            PopupReq::Clock,
                            Anchor::at(self.owner, 66.0, 60.0),
                            0,
                        ));
                    }
                    Act::Tray(t) => {
                        self.sh.send(Do::Close(0));
                        self.sh.send(Do::Tray(t));
                    }
                    Act::Uninstall => {
                        self.sh.send(Do::Close(0));
                        self.sh.send(Do::AskUninstall);
                    }
                }
            }
            Body::UpNext(_) => {
                self.sh.send(Do::Close(0));
                self.sh.cmd(Command::UpNextPlay(i));
            }
            Body::Songs(_)
            | Body::Prompt(_)
            | Body::Ask(_)
            | Body::Message(_)
            | Body::Clock(_)
            | Body::Uninstall(_) => {}
        }
    }

    /// Something for the song list. False if it was not.
    fn songs(&mut self, ui: &Ui, f: impl FnOnce(&mut SongList, &dyn SongSource) -> Did) -> bool {
        let Body::Songs(l) = &mut self.body else {
            return false;
        };
        // (A model that is busy, with a dialog, has nothing to choose from.)
        let did = self.sh.read(|m| {
            let was = l.clone();
            let did = f(l, m);
            if **l != *was {
                ui.invalidate();
            }
            did
        });
        if let Some(Did::Chose(key)) = did {
            self.sh.send(Do::Close(0));
            self.sh.cmd(Command::PlaySong(key));
        }
        did != Some(Did::Nothing)
    }

    /// The wheel turned over the song list, or over the strip it hangs from.
    pub fn songs_wheel(&mut self, ui: &Ui, notches: f32) -> bool {
        self.songs(ui, |l, m| {
            l.wheel(m, notches);
            Did::Used
        })
    }

    /// The message was answered (its popup closes).
    fn answer(&mut self, yes: bool) {
        if !self.done {
            self.done = true;
            self.sh.send(Do::Answer(yes));
        }
    }

    /// A key in a message. True if used.
    fn message_key(&mut self, ui: &mut Ui, k: Key) -> bool {
        let Body::Message(m) = &mut self.body else {
            return false;
        };
        if k.alt || k.ctrl {
            return false;
        }
        let n = m.labels().len();
        match k.vk {
            VK_ESCAPE => self.answer(false),
            VK_TAB | VK_LEFT | VK_RIGHT if n > 1 => {
                m.focus = match k.vk {
                    VK_LEFT => 0,
                    VK_RIGHT => 1,
                    _ => 1 - m.focus,
                };
                m.keys = true;
                ui.invalidate();
            }
            VK_RETURN | VK_SPACE if !k.repeat => {
                let yes = m.is_yes(m.focus);
                self.answer(yes);
            }
            _ => return false,
        }
        true
    }

    /// A part of the × question was clicked or pressed.
    fn ask_press(&mut self, ui: &mut Ui, part: AskPart) {
        let Body::Ask(a) = &mut self.body else { return };
        if part == AskPart::Remember {
            a.remember = !a.remember;
            ui.invalidate();
        } else if !self.done {
            self.done = true;
            let remember = a.remember;
            self.sh.send(Do::Close(0));
            self.sh.cmd(Command::CloseAnswer {
                keep: part == AskPart::Keep,
                remember,
            });
        }
    }

    /// The × question goes away unanswered: nothing is closed.
    fn ask_cancel(&mut self) {
        if !self.done {
            self.done = true;
            self.sh.send(Do::Close(0));
        }
    }

    /// A key in the × question. True if used.
    fn ask_key(&mut self, ui: &mut Ui, k: Key) -> bool {
        let Body::Ask(a) = &mut self.body else {
            return false;
        };
        let focus = a.focus;
        if k.alt || k.ctrl {
            return false;
        }
        match k.vk {
            VK_ESCAPE => self.ask_cancel(),
            VK_TAB => a.step(k.shift),
            VK_LEFT | VK_RIGHT if focus != AskPart::Remember => {
                a.focus = if k.vk == VK_LEFT {
                    AskPart::Keep
                } else {
                    AskPart::Exit
                };
                a.keys = true;
            }
            // Return on the tick means the default button, as in a dialog.
            VK_RETURN if k.repeat => {}
            VK_RETURN if focus == AskPart::Remember => self.ask_press(ui, AskPart::Keep),
            VK_RETURN => self.ask_press(ui, focus),
            VK_SPACE if !k.repeat => self.ask_press(ui, focus),
            _ => return false,
        }
        ui.invalidate();
        true
    }

    /// What a click or key in the uninstall question meant. True if used.
    fn uninstall_answer(&mut self, ui: &mut Ui, a: Answer) -> bool {
        match a {
            Answer::Unused => return false,
            Answer::Stay => ui.invalidate(),
            Answer::Cancel => self.ask_cancel(),
            Answer::Uninstall { program } => {
                if !self.done {
                    self.done = true;
                    self.sh.send(Do::Uninstall(program));
                }
            }
        }
        true
    }

    /// What a click or key at the clock meant. True if used.
    fn clock_answer(&mut self, ui: &mut Ui, a: Turned) -> bool {
        match a {
            Turned::Unused => return false,
            Turned::Stay => ui.invalidate(),
            Turned::Cancel => self.ask_cancel(),
            Turned::Set(time) => {
                if !self.done {
                    self.sh.cmd(Command::SleepAt(time));
                }
                self.ask_cancel();
            }
        }
        true
    }

    fn commit(&mut self, ui: &Ui, ok: bool) {
        if self.done {
            return;
        }
        let Body::Prompt(p) = &self.body else {
            return;
        };
        let name = self
            .edit
            .as_ref()
            .map(|e| e.text(ui).trim().to_string())
            .unwrap_or_default();
        self.done = true;
        if ok && !name.is_empty() {
            match &p.what {
                PromptFor::NewPlaylist => self.sh.cmd(Command::NewPlaylist(name)),
                PromptFor::NewWith(rows) => self
                    .sh
                    .cmd(Command::AddToPlaylist(rows.clone(), Target::New(name))),
                PromptFor::Rename(id, old) => {
                    if &name != old {
                        self.sh.cmd(Command::RenamePlaylist(*id, name));
                    }
                }
            }
        }
        self.sh.send(Do::Close(0));
    }

    /// A key forwarded by the owner window. True if used.
    pub fn key(&mut self, ui: &mut Ui, k: Key) -> bool {
        if matches!(self.body, Body::Message(_)) {
            return self.message_key(ui, k);
        }
        if k.alt {
            return false;
        }
        let n = self.count();
        if k.vk == VK_ESCAPE {
            self.sh.send(Do::Close(self.level));
            return true;
        }
        if self.songs(ui, |l, m| l.key(m, k, Instant::now())) {
            return true;
        }
        // (Tab goes through the entries like the arrows.)
        if matches!(k.vk, VK_DOWN | VK_UP | VK_TAB) {
            if n == 0 {
                return true;
            }
            let down = k.vk == VK_DOWN || (k.vk == VK_TAB && !k.shift);
            let dir: i64 = if down { 1 } else { -1 };
            let mut i = self
                .hover
                .map_or(if dir > 0 { -1 } else { n as i64 }, |h| h as i64);
            for _ in 0..n {
                i = (i + dir).rem_euclid(n as i64);
                let ok = match &self.body {
                    Body::Menu { .. } => self.entry(i as usize).is_some_and(|e| e.enabled),
                    _ => true,
                };
                if ok {
                    break;
                }
            }
            self.hover = Some(i as usize);
            ui.invalidate();
            return true;
        }
        if k.vk == VK_RETURN || (k.vk == VK_RIGHT && matches!(self.body, Body::Menu { .. })) {
            if let Some(i) = self.hover {
                let is_sub = self.entry(i).is_some_and(|e| matches!(e.act, Act::Sub(_)));
                if k.vk == VK_RETURN || is_sub {
                    self.activate(ui, i);
                }
            }
            return true;
        }
        if k.vk == VK_LEFT && self.level > 0 {
            self.sh.send(Do::Close(self.level));
            return true;
        }
        if k.vk == VK_DELETE {
            if let (Body::UpNext(_), Some(i)) = (&self.body, self.hover) {
                self.sh.cmd(Command::UpNextRemove(i));
                return true;
            }
        }
        // The rest of what a list understands: with a menu open it must not
        // seek, scroll or delete behind it.
        matches!(
            k.vk,
            VK_LEFT | VK_RIGHT | VK_DELETE | VK_BACK | VK_HOME | VK_END | VK_PRIOR | VK_NEXT
        )
    }

    // ---- painting ----

    fn paint_menu(&self, p: &mut Painter, items: &[Item], w: f32, h: f32, round_top: bool) {
        let t = p.theme;
        let r = Rect::new(0.0, 0.0, w, h);
        skin::menu_body(p, r, round_top, false);
        // The gutter line stops at headers (they cover it).
        let mut y = PAD;
        let mut seg_top = PAD;
        let gutter = |p: &mut Painter, a: f32, b: f32| {
            if b > a {
                p.vline(29.0, a, b, t.c(C::MenuGutterDark));
                p.vline(30.0, a, b, t.c(C::MenuGutterLight));
            }
        };
        for (i, it) in items.iter().enumerate() {
            let ih = item_h(it, i == 0);
            if let Item::Header(_) = it {
                gutter(p, seg_top, y);
                seg_top = y + ih;
            }
            y += ih;
        }
        gutter(p, seg_top, h - PAD);
        let mut y = PAD;
        for (i, it) in items.iter().enumerate() {
            let ih = item_h(it, i == 0);
            match it {
                Item::Header(text) => {
                    let top = if i == 0 { y } else { y + 1.0 };
                    let band = Rect::new(PAD, top, w - PAD, top + 21.0);
                    p.fill_rect(band, t.g(G::MenuHead));
                    if i > 0 {
                        p.hline(band.l, band.r, band.t, t.c(C::MenuGutterDark));
                    }
                    p.hline(band.l, band.r, band.b - 1.0, t.c(C::MenuGutterDark));
                    p.text_drop(
                        text,
                        Rect::new(band.l + 8.0, band.t, band.r - 6.0, band.b - 1.0),
                        &TextStyle::role(Font::MenuHeader),
                        t.c(C::MenuHeadText),
                        t.c(C::TextDrop),
                    );
                }
                Item::Sep => {
                    p.hline(PAD + 32.0, w - PAD, y + 2.0, t.c(C::MenuGutterDark));
                    p.hline(PAD + 32.0, w - PAD, y + 3.0, t.c(C::MenuGutterLight));
                }
                Item::Entry(e) => {
                    let box_r = Rect::new(PAD, y, w - PAD, y + ih);
                    let hov = self.hover == Some(i) && e.enabled;
                    if hov {
                        skin::menu_hover(p, box_r);
                    }
                    let gut = Rect::new(PAD + 1.0, y, PAD + 29.0, y + ih);
                    let fg = if e.enabled {
                        t.c(C::MenuText)
                    } else {
                        t.c(C::Text3)
                    };
                    match e.mark {
                        Mark::None => {}
                        Mark::Radio => {
                            icons::draw(p, Icon::Radio, gut.centered(16.0, 16.0), t.c(C::RadioDot))
                        }
                        Mark::Check => draw::check(p, gut.centered(16.0, 16.0), fg),
                        Mark::Logo(m) => skin::skin_logo(p, gut, m),
                        Mark::Icon(ic) => {
                            let (iw, ihh) = ic.size();
                            icons::draw(p, ic, gut.centered(iw, ihh), fg);
                        }
                    }
                    let mut right = w - PAD - 1.0 - 8.0;
                    if e.chosen {
                        let b = Rect::xywh(right - 14.0, (box_r.cy() - 8.0).round(), 16.0, 16.0);
                        draw::check(p, b, fg);
                        right -= 18.0;
                    }
                    let sub = matches!(e.act, Act::Sub(_));
                    if sub {
                        icons::draw(
                            p,
                            Icon::SubMenu,
                            Rect::xywh(right - 2.0, (box_r.cy() - 3.5).round(), 4.0, 7.0),
                            fg,
                        );
                        right -= 10.0;
                    }
                    if hov && e.remove.is_some() {
                        let b = self.remove_box_menu(w, y);
                        x_button(p, b, self.over_x);
                        right = b.l - 4.0;
                    } else if !e.hint.is_empty() {
                        let hs = TextStyle::role(Font::MenuHint).right().no_ellipsis();
                        let hw = draw::text_w(&e.hint, &hs);
                        p.text(
                            &e.hint,
                            Rect::new(right - hw - 2.0, y, right, y + ih),
                            &hs,
                            t.c(C::MenuText2),
                        );
                        right -= hw + 5.0;
                        if e.note {
                            icons::draw(
                                p,
                                Icon::NoteMark,
                                Rect::xywh(right - 10.0, (box_r.cy() - 6.0).round(), 10.0, 12.0),
                                t.c(C::PlayingText),
                            );
                            right -= 10.0 + 4.0;
                        }
                    }
                    let st = if e.bold {
                        TextStyle::role(Font::MenuItem).bold()
                    } else {
                        TextStyle::role(Font::MenuItem)
                    };
                    p.text(&e.text, Rect::new(40.0, y, right - 4.0, y + ih), &st, fg);
                }
            }
            y += ih;
        }
    }

    fn remove_box_menu(&self, w: f32, y: f32) -> Rect {
        Rect::xywh(w - PAD - 1.0 - 5.0 - 16.0, y + 3.0, 16.0, 16.0)
    }

    fn paint_up_next(&self, p: &mut Painter, u: &UpNextBody, w: f32, h: f32, scale: f32) {
        let t = p.theme;
        skin::menu_body(p, Rect::new(0.0, 0.0, w, h), false, false);
        let head = Rect::new(PAD, PAD, w - PAD, PAD + 22.0);
        p.fill_rect(head, t.g(G::MenuHead));
        p.hline(head.l, head.r, head.b - 1.0, t.c(C::MenuGutterDark));
        let bold = TextStyle::role(Font::MenuItem).bold().no_ellipsis();
        let lab = tr("Up next", "接下来");
        let lw = draw::text_w(lab, &bold);
        p.text_drop(
            lab,
            Rect::new(head.l + 6.0, head.t, head.l + 6.0 + lw + 2.0, head.b - 1.0),
            &bold,
            t.c(C::MenuHeadText),
            t.c(C::TextDrop),
        );
        let src = if u.data.source.is_empty() {
            u.mode.clone()
        } else {
            format!("{} {} · {}", tr("from", "来自"), u.data.source, u.mode)
        };
        p.text(
            &src,
            Rect::new(head.l + 6.0 + lw + 6.0, head.t, head.r - 6.0, head.b - 1.0),
            &TextStyle::role(Font::MenuHint).right(),
            t.c(C::MenuText2),
        );
        if u.data.rows.is_empty() {
            p.text(
                tr("Nothing after this song", "这是最后一首"),
                Rect::new(PAD + 10.0, head.b, w - PAD - 6.0, head.b + 24.0),
                &TextStyle::role(Font::MenuItem),
                t.c(C::MenuText2),
            );
        }
        for (i, row) in u.data.rows.iter().take(UQ_ROWS).enumerate() {
            let top = head.b + i as f32 * 24.0;
            let r = Rect::new(PAD, top, w - PAD, top + 24.0);
            let hov = self.hover == Some(i) && self.drag_to.is_none();
            if hov {
                skin::menu_hover(p, r);
            }
            let num = TextStyle::role(Font::RowNumber).right().no_ellipsis();
            p.text(
                &(i + 1).to_string(),
                Rect::new(r.l + 1.0 + 4.0, top, r.l + 1.0 + 4.0 + 14.0, top + 24.0),
                &num,
                t.c(C::MenuText2),
            );
            let cov = Rect::xywh(r.l + 1.0 + 4.0 + 14.0 + 6.0, top + 4.0, 16.0, 16.0);
            draw::cover(p, &self.sh, row.cover, cov, scale, Frame::Flat);
            let x0 = cov.r + 6.0;
            let right = if hov {
                let b = Rect::xywh(r.r - 1.0 - 6.0 - 16.0, top + 4.0, 16.0, 16.0);
                x_button(p, b, self.over_x);
                b.l - 6.0
            } else {
                let tm = text::duration(row.seconds as u64);
                let ts = TextStyle::role(Font::RowTime).right().no_ellipsis();
                let tw = draw::text_w(&tm, &ts);
                p.text(
                    &tm,
                    Rect::new(r.r - 1.0 - 6.0 - tw - 2.0, top, r.r - 1.0 - 6.0, top + 24.0),
                    &ts,
                    t.c(C::MenuText2),
                );
                r.r - 1.0 - 6.0 - tw - 6.0
            };
            let st = TextStyle::role(Font::MenuItem);
            let tw = draw::text_w(&row.title, &st);
            let room = right - x0;
            p.text(
                &row.title,
                Rect::new(x0, top, right, top + 24.0),
                &st,
                t.c(C::MenuText),
            );
            let aw = room - tw - 4.0;
            if aw >= 40.0 && !row.artist.is_empty() {
                p.text(
                    &row.artist,
                    Rect::new(x0 + tw + 4.0, top + 0.5, right, top + 24.5),
                    &TextStyle::role(Font::MenuHint),
                    t.c(C::MenuText2),
                );
            }
        }
        if let Some(at) = self.drag_to {
            let y = head.b + at as f32 * 24.0;
            p.fill_rect(
                Rect::new(PAD + 4.0, y - 1.0, w - PAD - 4.0, y + 1.0),
                draw::accent(p),
            );
        }
        if u.data.total > UQ_ROWS {
            let top = h - PAD - 22.0;
            p.hline(PAD, w - PAD, top - 1.0, t.c(C::MenuGutterDark));
            let more = u.data.total - UQ_ROWS;
            let s = if text::is_chinese() {
                format!("还有 {more} 首 · 拖动可调整顺序")
            } else {
                format!("+ {more} more · drag to reorder")
            };
            p.text(
                &s,
                Rect::new(PAD + 6.0, top, w - PAD - 6.0, top + 22.0),
                &TextStyle::role(Font::MenuHint),
                t.c(C::MenuText2),
            );
        }
    }

    fn prompt_buttons(&self, w: f32) -> [Rect; 2] {
        let y = PAD + 22.0 + 8.0 + 22.0 + 8.0;
        let cancel = Rect::xywh(w - PAD - 8.0 - 72.0, y, 72.0, 24.0);
        let ok = Rect::xywh(cancel.l - 6.0 - 72.0, y, 72.0, 24.0);
        [ok, cancel]
    }

    fn paint_prompt(&self, p: &mut Painter, pb: &PromptBody, w: f32, h: f32) {
        let t = p.theme;
        skin::menu_body(p, Rect::new(0.0, 0.0, w, h), true, false);
        let head = Rect::new(PAD, PAD, w - PAD, PAD + 22.0);
        p.fill_rect(head, t.g(G::MenuHead));
        p.hline(head.l, head.r, head.b - 1.0, t.c(C::MenuGutterDark));
        p.text_drop(
            &pb.title,
            Rect::new(head.l + 8.0, head.t, head.r - 6.0, head.b - 1.0),
            &TextStyle::role(Font::MenuHeader),
            t.c(C::MenuHeadText),
            t.c(C::TextDrop),
        );
        let field = Rect::new(PAD + 8.0, head.b + 8.0, w - PAD - 8.0, head.b + 30.0);
        skin::field(p, field, true, 2.0);
        if self.edit.is_none() {
            p.text(
                &pb.initial,
                Rect::new(field.l + 6.0, field.t, field.r - 6.0, field.b),
                &TextStyle::role(Font::Base),
                t.c(C::Text),
            );
        }
        let labels = [tr("OK", "确定"), tr("Cancel", "取消")];
        for (i, r) in self.prompt_buttons(w).into_iter().enumerate() {
            let st = if self.btn_hover == Some(i) {
                if self.press.is_some() {
                    State::Pressed
                } else {
                    State::Hover
                }
            } else {
                State::Normal
            };
            let (fg, dy) = skin::push_button(p, r, st, false, false, i == 0);
            p.text_drop(
                labels[i],
                r.offset(0.0, dy),
                &TextStyle::role(Font::Button).center(),
                fg,
                t.c(C::TextDrop),
            );
        }
    }
}

/// A question or message: a band, the text and the buttons.
fn paint_message(p: &mut Painter, m: &MessageBody, hover: Option<usize>, down: Option<usize>) {
    let t = p.theme;
    let (w, h) = (MessageBody::W, m.height());
    skin::menu_body(p, Rect::new(0.0, 0.0, w, h), true, false);
    let head = Rect::new(PAD, PAD, w - PAD, PAD + 22.0);
    p.fill_rect(head, t.g(G::MenuHead));
    p.hline(head.l, head.r, head.b - 1.0, t.c(C::MenuGutterDark));
    p.text_drop(
        "WinPlayer",
        Rect::new(head.l + 8.0, head.t, head.r - 6.0, head.b - 1.0),
        &TextStyle::role(Font::MenuHeader),
        t.c(C::MenuHeadText),
        t.c(C::TextDrop),
    );
    let (l, top) = (MessageBody::PAD_X, head.b + 12.0);
    p.text(
        &m.msg.text,
        Rect::new(l, top, l + MessageBody::text_w(), top + m.text_h),
        &MessageBody::style(),
        t.c(C::MenuText),
    );
    for (i, (en, zh)) in m.labels().iter().enumerate() {
        let r = m.button(i);
        let st = match (hover == Some(i), down) {
            (true, Some(d)) if d == i => State::Pressed,
            (true, None) => State::Hover,
            _ => State::Normal,
        };
        let default = i == MessageBody::default_button(m.msg.kind);
        let (fg, dy) = skin::push_button(p, r, st, false, false, default);
        p.text_drop(
            tr(en, zh),
            r.offset(0.0, dy),
            &TextStyle::role(Font::Button).center(),
            fg,
            t.c(C::TextDrop),
        );
        if m.keys && m.focus == i {
            skin::focus_ring(p, r, 3.0, false);
        }
    }
}

/// The × question: a band, the question, the tick and the two buttons.
fn paint_ask(p: &mut Painter, a: &AskBody, hover: Option<AskPart>, press: Option<AskPart>) {
    let t = p.theme;
    let (w, h) = (AskBody::W, AskBody::H);
    skin::menu_body(p, Rect::new(0.0, 0.0, w, h), true, false);
    let head = Rect::new(PAD, PAD, w - PAD, PAD + 22.0);
    p.fill_rect(head, t.g(G::MenuHead));
    p.hline(head.l, head.r, head.b - 1.0, t.c(C::MenuGutterDark));
    p.text_drop(
        tr("Close WinPlayer", "关闭 WinPlayer"),
        Rect::new(head.l + 8.0, head.t, head.r - 6.0, head.b - 1.0),
        &TextStyle::role(Font::MenuHeader),
        t.c(C::MenuHeadText),
        t.c(C::TextDrop),
    );
    p.text(
        text::closing::question(a.to),
        Rect::new(PAD + 8.0, head.b + 10.0, w - PAD - 8.0, head.b + 28.0),
        &TextStyle::role(Font::MenuItem),
        t.c(C::MenuText),
    );
    let tick = AskBody::rect(AskPart::Remember);
    let square = Rect::xywh(tick.l + 1.0, tick.t + 2.0, 14.0, 14.0);
    skin::field(p, square, hover == Some(AskPart::Remember), 1.0);
    if a.remember {
        draw::check(p, square.centered(16.0, 16.0), t.c(C::MenuText));
    }
    p.text(
        tr("Remember my choice", "记住我的选择"),
        Rect::new(square.r + 6.0, tick.t, tick.r, tick.b),
        &TextStyle::role(Font::MenuItem),
        t.c(C::MenuText),
    );
    if a.keys && a.focus == AskPart::Remember {
        skin::focus_ring(p, tick, 0.0, false);
    }
    for (part, label) in [
        (AskPart::Keep, text::closing::keep(a.to)),
        (AskPart::Exit, tr("Exit", "退出")),
    ] {
        let r = AskBody::rect(part);
        let st = match (hover == Some(part), press) {
            (true, Some(down)) if down == part => State::Pressed,
            (true, None) => State::Hover,
            _ => State::Normal,
        };
        let (fg, dy) = skin::push_button(p, r, st, false, false, part == AskPart::Keep);
        p.text_drop(
            label,
            r.offset(0.0, dy),
            &TextStyle::role(Font::Button).center(),
            fg,
            t.c(C::TextDrop),
        );
        if a.keys && a.focus == part {
            skin::focus_ring(p, r, 3.0, false);
        }
    }
}

/// The small × button (remove from Up next / folders).
fn x_button(p: &mut Painter, b: Rect, hot: bool) {
    let t = p.theme;
    p.fill_round(b, 2.0, if hot { t.g(G::BtnHover) } else { t.g(G::Btn) });
    p.stroke_round(
        b,
        2.0,
        if hot {
            t.c(C::BtnHoverBorder)
        } else {
            t.c(C::BtnBorder)
        },
    );
    icons::draw(p, Icon::Remove, b.centered(8.0, 8.0), t.c(C::BtnGlyph));
}

impl InputOwner for PopupWin {
    fn input(&mut self) -> (&mut Option<Input>, InputKind) {
        (&mut self.edit, InputKind::Prompt)
    }

    fn input_event(&mut self, ui: &mut Ui, e: InputEvent) {
        if let InputEvent::Key(vk) = e {
            self.commit(ui, vk == VK_RETURN);
        }
    }
}

impl Handler for PopupWin {
    fn paint(&mut self, ui: &Ui, p: &mut Painter) {
        let (w, h) = ui.size();
        match &self.body {
            Body::Menu {
                items, round_top, ..
            } => {
                let items = items.clone();
                self.paint_menu(p, &items, w, h, *round_top);
            }
            Body::UpNext(u) => {
                let u = u.clone();
                self.paint_up_next(p, &u, w, h, ui.scale());
            }
            Body::Songs(l) => l.paint(p),
            Body::Ask(a) => paint_ask(p, a, self.ask_hover, self.ask_down),
            Body::Uninstall(u) => u.paint(p),
            Body::Clock(c) => c.paint(p),
            Body::Message(m) => paint_message(p, m, self.btn_hover, self.press.map(|d| d.0)),
            Body::Prompt(pb) => {
                let pb = pb.clone();
                self.paint_prompt(p, &pb, w, h);
            }
        }
    }

    fn tick(&mut self, ui: &mut Ui, _dt: f32) {
        if let Body::Clock(c) = &mut self.body {
            if c.passed() {
                ui.invalidate();
            }
            ui.tick_after(CLOCK_TICK);
        }
    }

    fn hit_test(&mut self, _ui: &Ui, _x: f32, _y: f32) -> Option<Hit> {
        Some(Hit::Client)
    }

    fn wheel(&mut self, ui: &mut Ui, x: f32, _y: f32, notches: f32) -> bool {
        if let Body::Clock(c) = &mut self.body {
            c.wheel(x, notches);
            ui.invalidate();
            return true;
        }
        self.songs_wheel(ui, notches)
    }

    fn mouse(&mut self, ui: &mut Ui, m: MouseEvent) -> bool {
        if self.songs(ui, |l, model| l.mouse(model, m)) {
            return matches!(m, MouseEvent::Down(..) | MouseEvent::Double(..));
        }
        if let Body::Ask(_) = &self.body {
            match m {
                MouseEvent::Move(x, y) => {
                    let h = AskBody::at(x, y);
                    if h != self.ask_hover {
                        self.ask_hover = h;
                        ui.invalidate();
                    }
                }
                MouseEvent::Down(x, y) | MouseEvent::Double(x, y) => {
                    self.ask_down = AskBody::at(x, y);
                    ui.invalidate();
                    return true;
                }
                MouseEvent::Up(x, y) => {
                    let down = self.ask_down.take();
                    ui.invalidate();
                    if let Some(part) = down.filter(|&d| AskBody::at(x, y) == Some(d)) {
                        self.ask_press(ui, part);
                    }
                }
                MouseEvent::Leave => {
                    if self.ask_hover.take().is_some() {
                        ui.invalidate();
                    }
                }
            }
            return false;
        }
        if let Body::Uninstall(u) = &mut self.body {
            let mut answer = Answer::Unused;
            match m {
                MouseEvent::Move(x, y) if u.at(x, y) != u.hover => u.hover = u.at(x, y),
                MouseEvent::Move(..) => return false,
                MouseEvent::Down(x, y) | MouseEvent::Double(x, y) => u.press_at(x, y),
                MouseEvent::Up(x, y) => {
                    if let Some(part) = u.down.take().filter(|&d| u.at(x, y) == Some(d)) {
                        answer = u.press(part);
                    }
                }
                MouseEvent::Leave => u.hover = None,
            }
            ui.invalidate();
            self.uninstall_answer(ui, answer);
            return matches!(m, MouseEvent::Down(..) | MouseEvent::Double(..));
        }
        if let Body::Clock(c) = &mut self.body {
            let mut answer = Turned::Stay;
            match m {
                MouseEvent::Move(x, y) => {
                    if !c.moved(x, y) {
                        return false;
                    }
                }
                MouseEvent::Down(x, y) | MouseEvent::Double(x, y) => c.press_at(x, y),
                MouseEvent::Up(x, y) => answer = c.release_at(x, y),
                MouseEvent::Leave => c.left(),
            }
            self.clock_answer(ui, answer);
            return matches!(m, MouseEvent::Down(..) | MouseEvent::Double(..));
        }
        if let Body::Message(b) = &self.body {
            match m {
                MouseEvent::Move(x, y) => {
                    let h = b.at(x, y);
                    if h != self.btn_hover {
                        self.btn_hover = h;
                        ui.invalidate();
                    }
                }
                MouseEvent::Down(x, y) | MouseEvent::Double(x, y) => {
                    self.press = b.at(x, y).map(|i| (i, y));
                    ui.invalidate();
                    return true;
                }
                MouseEvent::Up(x, y) => {
                    let hit = self.press.filter(|d| b.at(x, y) == Some(d.0));
                    let yes = hit.map(|d| b.is_yes(d.0));
                    self.press = None;
                    ui.invalidate();
                    if let Some(yes) = yes {
                        self.answer(yes);
                    }
                }
                MouseEvent::Leave => {
                    if self.btn_hover.take().is_some() {
                        ui.invalidate();
                    }
                }
            }
            return false;
        }
        if let Body::Prompt(_) = &self.body {
            let (w, _) = ui.size();
            let btns = self.prompt_buttons(w);
            return match m {
                MouseEvent::Move(x, y) => {
                    let h = btns.iter().position(|b| b.contains(x, y));
                    if h != self.btn_hover {
                        self.btn_hover = h;
                        ui.invalidate();
                    }
                    false
                }
                MouseEvent::Down(x, y) => {
                    self.press = btns.iter().position(|b| b.contains(x, y)).map(|i| (i, y));
                    ui.invalidate();
                    true
                }
                MouseEvent::Up(x, y) => {
                    if let Some((i, _)) = self.press.take() {
                        if btns[i].contains(x, y) {
                            self.commit(ui, i == 0);
                        }
                    }
                    ui.invalidate();
                    false
                }
                MouseEvent::Leave => {
                    if self.btn_hover.take().is_some() {
                        ui.invalidate();
                    }
                    false
                }
                MouseEvent::Double(..) => false,
            };
        }
        match m {
            MouseEvent::Move(x, y) => {
                if let (Some((from, y0)), Body::UpNext(u)) = (self.press, &self.body) {
                    if (y - y0).abs() > 4.0 || self.drag_to.is_some() {
                        let n = u.data.rows.len().min(UQ_ROWS);
                        let at = (((y - PAD - 22.0) / 24.0) + 0.5)
                            .floor()
                            .clamp(0.0, n as f32) as usize;
                        let _ = from;
                        if self.drag_to != Some(at) {
                            self.drag_to = Some(at);
                            ui.invalidate();
                        }
                        return true;
                    }
                }
                let h = self.index_at(ui, x, y);
                let over_x = h.is_some_and(|i| {
                    let b = match &self.body {
                        Body::UpNext(_) => self.remove_box(ui, i),
                        _ => {
                            let (w, _) = ui.size();
                            let t = self.item_rects().get(i).map_or(0.0, |r| r.0);
                            self.remove_box_menu(w, t)
                        }
                    };
                    b.inflate(1.0, 1.0).contains(x, y)
                });
                if h != self.hover || over_x != self.over_x {
                    let changed = h != self.hover;
                    self.hover = h;
                    self.over_x = over_x;
                    ui.invalidate();
                    if changed && h.is_some() {
                        self.hover_changed(ui);
                    }
                }
                false
            }
            MouseEvent::Leave => {
                // Keep the hover on an entry whose submenu is open.
                let keep = self
                    .hover
                    .and_then(|i| self.entry(i))
                    .is_some_and(|e| matches!(e.act, Act::Sub(_)));
                if !keep && self.hover.take().is_some() {
                    ui.invalidate();
                }
                self.over_x = false;
                false
            }
            MouseEvent::Down(x, y) => {
                if let Some(i) = self.index_at(ui, x, y) {
                    self.press = Some((i, y));
                }
                true
            }
            MouseEvent::Double(x, y) => {
                if let (Body::UpNext(_), Some(i)) = (&self.body, self.index_at(ui, x, y)) {
                    self.press = None;
                    self.activate(ui, i);
                }
                true
            }
            MouseEvent::Up(x, y) => {
                let press = self.press.take();
                if let Some(to) = self.drag_to.take() {
                    if let Some((from, _)) = press {
                        let to = if to > from { to - 1 } else { to };
                        if to != from {
                            self.sh.cmd(Command::UpNextMove(from, to));
                        }
                    }
                    ui.invalidate();
                    return false;
                }
                let Some(i) = self.index_at(ui, x, y) else {
                    return false;
                };
                if press.map(|p| p.0) != Some(i) {
                    return false;
                }
                if self.over_x {
                    match &self.body {
                        Body::UpNext(_) => self.sh.cmd(Command::UpNextRemove(i)),
                        _ => {
                            if let Some(c) = self.entry(i).and_then(|e| e.remove.clone()) {
                                self.sh.cmd(c);
                            }
                        }
                    }
                    return false;
                }
                if let Body::Menu { .. } = &self.body {
                    self.activate(ui, i);
                }
                false
            }
        }
    }

    fn activation(&mut self, _ui: &mut Ui, active: bool, other: Option<WinId>) {
        if active {
            return;
        }
        if matches!(self.req, PopupReq::Message(_)) {
            // As a message box: it waits for its answer.
        } else if self.req.kind() == Kind::Prompt {
            // Clicked away: cancel (after this call).
            if !self.done {
                self.done = true;
                self.sh.send(Do::Close(0));
            }
        } else if !self.sh.is_popup(other)
            && (other.is_none() || self.sh.owner_id(self.owner) != other)
        {
            // A click activated the menu (focus): closing it is up to
            // the window that takes over, unless that is not ours.
            self.sh.send(Do::Close(0));
        }
    }

    fn context_menu(
        &mut self,
        ui: &mut Ui,
        screen: (i32, i32),
        at: Option<(f32, f32)>,
        _widget: Option<WidgetId>,
    ) -> bool {
        // Right click on a playlist of the picker: its menu (Rename,
        // Delete …). Nothing anywhere else, and never the system menu.
        if self.req != PopupReq::Picker {
            return true;
        }
        let Some((x, y)) = at else { return true };
        let id = self.index_at(ui, x, y).and_then(|i| match self.entry(i) {
            Some(Entry {
                act: Act::Cmd(Command::ShowPlaylist(id)),
                ..
            }) => Some(*id),
            _ => None,
        });
        if let Some(id) = id {
            let anchor = Anchor {
                screen: Some(screen),
                ..Anchor::at(self.owner, 0.0, 0.0)
            };
            self.sh
                .send(Do::Open(PopupReq::PlaylistMenu(id), anchor, self.level + 1));
        }
        true
    }

    input::native_messages!();

    fn key(&mut self, ui: &mut Ui, k: Key) -> bool {
        if matches!(self.body, Body::Ask(_)) {
            return self.ask_key(ui, k);
        }
        if let Body::Uninstall(u) = &mut self.body {
            let answer = u.key(k);
            return self.uninstall_answer(ui, answer);
        }
        if let Body::Clock(c) = &mut self.body {
            let answer = c.key(k);
            return self.clock_answer(ui, answer);
        }
        if matches!(self.body, Body::Prompt(_)) {
            if k.vk == VK_RETURN || k.vk == VK_ESCAPE {
                self.commit(ui, k.vk == VK_RETURN);
                return true;
            }
            return false;
        }
        PopupWin::key(self, ui, k)
    }

    fn event(&mut self, ui: &mut Ui, e: Event) {
        // Its only widget is the name prompt's text field.
        input::event(self, ui, &e);
    }

    /// (Alt+F4 with a prompt or question open closes that, and nothing
    /// else.)
    fn close(&mut self, ui: &mut Ui, _by: CloseBy) -> bool {
        match &self.body {
            Body::Message(_) => self.answer(false),
            Body::Ask(_) | Body::Uninstall(_) | Body::Clock(_) => self.ask_cancel(),
            Body::Prompt(_) => self.commit(ui, false),
            Body::Menu { .. } | Body::UpNext(_) | Body::Songs(_) => self.sh.send(Do::Close(0)),
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(kind: MessageKind, text: &str) -> MessageBody {
        MessageBody::new(&Message {
            kind,
            text: text.into(),
        })
    }

    #[test]
    fn a_submenu_goes_to_the_other_side_of_its_menu_at_the_edge() {
        let wa = (0, 1000);
        // Room at the right; then only at the left of the menu (600 to 900).
        assert_eq!(across(500, 200, Some(302), wa), 500);
        assert_eq!(across(898, 200, Some(602), wa), 402);
        // A monitor to the left of the first one.
        assert_eq!(across(-102, 200, Some(-398), (-1000, 0)), -598);
        // No room at either side, or nothing to go around: kept on it.
        assert_eq!(across(898, 700, Some(602), wa), 300);
        assert_eq!(across(898, 200, None, wa), 800);
        assert_eq!(across(-50, 200, None, wa), 0);
        assert_eq!(across(300, 1200, Some(100), wa), 0);
    }

    #[test]
    fn the_buttons_and_the_size_of_messages() {
        super::super::on_text_thread(the_buttons_and_the_size_of_messages_body);
    }

    fn the_buttons_and_the_size_of_messages_body() {
        let m = message(MessageKind::Question, "Delete it?");
        assert_eq!(m.labels().len(), 2);
        assert_eq!(m.focus, 1);
        assert!(m.is_yes(0) && !m.is_yes(1));
        let (yes, no) = (m.button(0), m.button(1));
        assert!(yes.r < no.l && no.r < MessageBody::W && no.b < m.height());
        assert_eq!(m.at(yes.cx(), yes.cy()), Some(0));
        assert_eq!(m.at(no.cx(), no.cy()), Some(1));
        assert_eq!(m.at(2.0, 2.0), None);

        // A message has one, and grows with its text.
        let one = message(MessageKind::Info, "Short.");
        assert_eq!(one.labels().len(), 1);
        assert!(!one.is_yes(0));
        let two = message(MessageKind::Warning, "First line.\nSecond line.");
        assert_eq!(two.height(), one.height() + 18.0);
        let long = message(MessageKind::Info, &"many words in one line ".repeat(12));
        assert!(long.height() > two.height());
    }

    #[test]
    fn the_menu_bar_options_are_offered_only_where_it_is() {
        let options = |menu_bar| {
            let mut s = Snap::read(&super::super::fake::FakeModel::new());
            s.settings.menu_bar = menu_bar;
            let Body::Menu { items, .. } = build(&PopupReq::Options, &s) else {
                panic!("not a menu");
            };
            // What a click does, and whether there is a check mark now.
            let of = |i| match i {
                Item::Entry(e) => match e.act {
                    Act::Cmd(Command::SetMenuBarButtons(on)) => {
                        Some(("buttons", on, e.mark == Mark::Check))
                    }
                    Act::Cmd(Command::SetMenuBarTitle(on)) => {
                        Some(("title", on, e.mark == Mark::Check))
                    }
                    _ => None,
                },
                _ => None,
            };
            items.into_iter().filter_map(of).collect::<Vec<_>>()
        };
        assert!(options(None).is_empty());
        assert_eq!(
            options(Some((true, false))),
            [("buttons", false, true), ("title", true, false)]
        );
    }

    #[test]
    fn uninstalling_is_the_last_option_and_only_asks() {
        let s = Snap::read(&super::super::fake::FakeModel::new());
        let Body::Menu { items, .. } = build(&PopupReq::Options, &s) else {
            panic!("not a menu");
        };
        let [.., Item::Sep, Item::Entry(e)] = items.as_slice() else {
            panic!("not set apart");
        };
        assert_eq!(e.act, Act::Uninstall);
        assert!(e.enabled && e.text.ends_with('…'));
        let ask = PopupReq::Uninstall(Rc::default());
        assert_eq!(ask.kind(), Kind::Prompt);
    }

    #[test]
    fn only_in_the_tray_is_offered_where_there_is_one() {
        let entry = |tray_icon, tray_only| {
            let mut s = Snap::read(&super::super::fake::FakeModel::new());
            s.settings.tray_icon = tray_icon;
            s.settings.tray_only = tray_only;
            let Body::Menu { items, .. } = build(&PopupReq::Options, &s) else {
                panic!("not a menu");
            };
            let is = |i: &Item, want: fn(&Command) -> bool| matches!(i, Item::Entry(e) if matches!(&e.act, Act::Cmd(c) if want(c)));
            let at = |want| items.iter().position(|i| is(i, want));
            let close = at(|c| matches!(c, Command::SetCloseToTray(_))).expect("there");
            at(|c| matches!(c, Command::SetTrayOnly(_))).map(|i| {
                assert_eq!(i, close + 1, "by the other tray option");
                let Item::Entry(e) = &items[i] else {
                    unreachable!()
                };
                (e.act.clone(), e.mark == Mark::Check)
            })
        };
        let act = |on| Act::Cmd(Command::SetTrayOnly(on));
        assert_eq!(entry(true, false), Some((act(true), false)));
        assert_eq!(entry(true, true), Some((act(false), true)));
        assert_eq!(entry(false, true), None);
    }

    #[test]
    fn messages_and_the_tray_menu_are_not_menus_of_the_window() {
        let m = PopupReq::Message(Message {
            kind: MessageKind::Info,
            text: String::new(),
        });
        // It takes the keyboard, as the other prompts do.
        assert_eq!(m.kind(), Kind::Prompt);
        assert_eq!(PopupReq::Tray.kind(), Kind::Context);
    }
}
