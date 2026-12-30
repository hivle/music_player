//! The question "Uninstall WinPlayer?" and what is said when it could not
//! all be done. [`UninstallBody`] is a popup's content (`popup.rs` owns the
//! window); it only draws and answers with an [`Answer`].

use std::path::Path;
use std::time::{Duration, Instant};

use wp_ui::geom::Rect;
use wp_ui::gfx::{self, TextStyle};
use wp_ui::icons::{self, Icon};
use wp_ui::keys::{VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB};
use wp_ui::paint::Painter;
use wp_ui::skin::{self, State};
use wp_ui::theme::{Font, C, G};
use wp_ui::widget::{Key, Widget, WidgetBase};

use super::draw;
use super::text::{self, tr};
use crate::uninstall::{file_name, Failure, Keep, Plan, Program, Reason, Report};

/// So long "Uninstall" takes no click: the second one of a double click in
/// the menu may land on it. (Windows lets the user have up to 0.9 s.)
const DEAF: Duration = Duration::from_millis(900);

const W: f32 = 312.0;
const PAD: f32 = 3.0;
const HEAD_H: f32 = 22.0;
const LEFT: f32 = PAD + 8.0;
const TEXT_W: f32 = W - 2.0 * LEFT;
const LINE: f32 = 18.0;
const GAP: f32 = 8.0;

/// The parts that take the keyboard, in Tab order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    Program,
    Uninstall,
    Cancel,
}

/// What a click or key means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Answer {
    /// The key is not for the question.
    Unused,
    /// Go on asking (and draw again).
    Stay,
    /// Nothing happens.
    Cancel,
    /// Uninstall, with or without the program.
    Uninstall { program: bool },
}

/// How a paragraph is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    Bold,
    Plain,
    /// The data folder's path.
    Path,
}

/// A paragraph: its text, where it is and what its tooltip says.
#[derive(Clone, Debug, PartialEq)]
struct Para {
    text: String,
    look: Look,
    r: Rect,
    tip: String,
}

/// The question.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct UninstallBody {
    paras: Vec<Para>,
    /// The tick box with its label, and the line under it.
    tick: Rect,
    note: Para,
    height: f32,
    /// The program can be removed.
    can_go: bool,
    program: bool,
    focus: Part,
    /// A key moved the focus: show it.
    keys: bool,
    pub hover: Option<Part>,
    pub down: Option<Part>,
    opened: Instant,
}

fn style(look: Look) -> TextStyle {
    let st = TextStyle::role(Font::MenuItem);
    match look {
        Look::Path => return st,
        Look::Plain => {}
        Look::Bold => return bold(),
    }
    lines(st)
}

fn bold() -> TextStyle {
    lines(TextStyle::role(Font::MenuItem).bold())
}

fn lines(st: TextStyle) -> TextStyle {
    let mut st = st.wrapping().top();
    st.line_height = LINE;
    st
}

/// The path with its middle left out, as long as `fits` allows: both ends
/// tell folders apart.
fn shorten(path: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(path) {
        return path.to_owned();
    }
    let chars: Vec<char> = path.chars().collect();
    let cut = |keep: usize| -> String {
        let tail = keep.div_ceil(2);
        let head = keep - tail;
        let mut s: String = chars[..head].iter().collect();
        s.push('…');
        s.extend(&chars[chars.len() - tail..]);
        s
    };
    // The most characters that fit.
    let (mut lo, mut hi) = (0, chars.len());
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        if fits(&cut(mid)) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    cut(lo)
}

/// Where a program goes that is thrown away.
fn trash_name() -> &'static str {
    if cfg!(windows) {
        tr("the Recycle Bin", "回收站")
    } else if cfg!(target_os = "macos") {
        tr("the Trash", "废纸篓")
    } else {
        tr("the Trash", "回收站")
    }
}

/// What happens to the program, or why nothing can.
fn program_note(p: &Program) -> String {
    let name = p.path().map(file_name).unwrap_or_default();
    let trash = trash_name();
    let zh = text::is_chinese();
    match p {
        Program::Installed { .. } => {
            tr("With its menu entry and icons.", "包括菜单项和图标。").into()
        }
        // (Windows may refuse to move a program that runs.)
        Program::Trash(_) if cfg!(windows) => tr(
            "Goes to the Recycle Bin, if Windows allows it.",
            "移到回收站（如果 Windows 允许）。",
        )
        .into(),
        Program::Trash(_) if zh => format!("{name} 将移到{trash}。"),
        Program::Trash(_) => format!("{name} goes to {trash}."),
        Program::Show(_) => tr(
            "Its folder will open so you can delete it.",
            "将打开所在文件夹，请自行删除程序。",
        )
        .into(),
        Program::Keep(_, why) => match why {
            Keep::Development => tr(
                "Not possible: this is a development build.",
                "无法删除：这是开发版本。",
            )
            .into(),
            Keep::Permission => tr(
                "Not possible: no permission to delete it.",
                "无法删除：没有删除权限。",
            )
            .into(),
            Keep::Copy => tr(
                "Not possible from here: move the app to the Trash.",
                "无法从这里删除：请自行将应用移到废纸篓。",
            )
            .into(),
            Keep::Gone => tr(
                "Not possible: it is not there any more.",
                "无法删除：程序已不在原处。",
            )
            .into(),
        },
    }
}

/// The names of what stays, for the tooltip.
fn names<'a>(paths: impl ExactSizeIterator<Item = &'a Path>) -> String {
    const MAX: usize = 12;
    let more = paths.len().saturating_sub(MAX);
    let mut s: Vec<String> = paths.take(MAX).map(file_name).collect();
    if more > 0 {
        s.push(and_more(more));
    }
    s.join("\n")
}

fn and_more(n: usize) -> String {
    if text::is_chinese() {
        format!("…还有 {n} 项")
    } else {
        format!("… and {n} more")
    }
}

impl UninstallBody {
    pub fn new(plan: &Plan) -> UninstallBody {
        let mut paras = Vec::new();
        let mut y = PAD + HEAD_H + 10.0;
        let mut add = |text: String, look: Look, tip: String, gap: f32| {
            let h = match look {
                Look::Path => 22.0,
                _ => gfx::layout_with_extent(&text, &style(look), TEXT_W, 2000.0)
                    .and_then(|(_, e)| e)
                    .map_or(LINE, |e| e.height.ceil().max(LINE)),
            };
            let r = Rect::xywh(LEFT, y, TEXT_W, h);
            paras.push(Para { text, look, r, tip });
            y += h + gap;
        };
        let say = |s: &str| s.to_owned();
        add(
            say(tr(
                "Your music files are never touched.",
                "您的音乐文件绝不会被改动。",
            )),
            Look::Bold,
            String::new(),
            GAP,
        );
        let what = if plan.refused {
            tr(
                "WinPlayer's data is in a folder with other things of yours, so nothing in it is deleted:",
                "WinPlayer 的数据与您的其他文件在同一文件夹中，因此其中的内容都不会被删除：",
            )
        } else {
            tr(
                "Your settings, playlists, play history and library list will be deleted from this folder:",
                "将从此处删除设置、歌单、播放历史和音乐库列表：",
            )
        };
        add(say(what), Look::Plain, String::new(), 4.0);
        let path = plan.data.to_string_lossy().into_owned();
        let room = TEXT_W - 34.0;
        let short = shorten(&path, |s| draw::text_w(s, &style(Look::Path)) <= room);
        add(short, Look::Path, path, 6.0);
        let n = plan.stays.len();
        if n > 0 {
            let s = match (text::is_chinese(), n) {
                (true, _) => format!("其中 {n} 项不是 WinPlayer 创建的，将保留。"),
                (false, 1) => say("1 other item in it is not WinPlayer's and stays."),
                (false, _) => format!("{n} other items in it are not WinPlayer's and stay."),
            };
            let tip = names(plan.stays.iter().map(|s| s.path.as_path()));
            add(s, Look::Plain, tip, GAP);
        }
        if !plan.refused {
            add(
                say(tr("This cannot be undone.", "此操作无法撤销。")),
                Look::Plain,
                String::new(),
                GAP,
            );
        }
        let tick = Rect::xywh(LEFT - 1.0, y, TEXT_W + 2.0, LINE);
        let note = Para {
            text: program_note(&plan.program),
            look: Look::Plain,
            r: Rect::new(LEFT + 21.0, tick.b, LEFT + TEXT_W, tick.b + 16.0),
            tip: plan
                .program
                .path()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
        };
        let can_go = plan.program.can_go();
        UninstallBody {
            height: note.r.b + 12.0 + 24.0 + 8.0 + PAD,
            paras,
            tick,
            note,
            can_go,
            program: can_go,
            focus: Part::Cancel,
            keys: false,
            hover: None,
            down: None,
            opened: Instant::now(),
        }
    }

    /// It is on screen now.
    pub fn shown(&mut self) {
        self.opened = Instant::now();
    }

    pub fn size(&self) -> (f32, f32) {
        (W, self.height)
    }

    /// The tooltips: a full path, the names of what stays, the program.
    pub fn tips(&self) -> Vec<Tip> {
        (self.paras.iter().chain([&self.note]))
            .filter(|p| !p.tip.is_empty() && p.tip != p.text)
            .map(|p| Tip::new(p.r, &p.tip))
            .collect()
    }

    fn rect(&self, part: Part) -> Rect {
        let cancel = Rect::xywh(
            W - PAD - 8.0 - 76.0,
            self.height - PAD - 8.0 - 24.0,
            76.0,
            24.0,
        );
        match part {
            Part::Program => self.tick,
            Part::Cancel => cancel,
            Part::Uninstall => Rect::xywh(cancel.l - 6.0 - 84.0, cancel.t, 84.0, 24.0),
        }
    }

    pub fn at(&self, x: f32, y: f32) -> Option<Part> {
        let hit = |p: &Part| self.rect(*p).contains(x, y);
        self.parts().iter().copied().find(hit)
    }

    /// The mouse button went down there.
    pub fn press_at(&mut self, x: f32, y: f32) {
        let early = self.opened.elapsed() < DEAF;
        let part = self.at(x, y);
        self.down = part.filter(|p| *p != Part::Uninstall || !early);
    }

    /// What can be used.
    fn parts(&self) -> &'static [Part] {
        if self.can_go {
            &[Part::Program, Part::Uninstall, Part::Cancel]
        } else {
            &[Part::Uninstall, Part::Cancel]
        }
    }

    /// A part was clicked or pressed.
    pub fn press(&mut self, part: Part) -> Answer {
        match part {
            Part::Program => {
                self.program = !self.program;
                Answer::Stay
            }
            Part::Cancel => Answer::Cancel,
            Part::Uninstall => Answer::Uninstall {
                program: self.program,
            },
        }
    }

    pub fn key(&mut self, k: Key) -> Answer {
        if k.alt || k.ctrl {
            return Answer::Unused;
        }
        let go = |b: &mut Self, to: Part| {
            b.focus = to;
            b.keys = true;
            Answer::Stay
        };
        match k.vk {
            VK_ESCAPE => Answer::Cancel,
            VK_TAB => {
                let parts = self.parts();
                let n = parts.len();
                let i = parts.iter().position(|&p| p == self.focus).unwrap_or(0);
                let to = if k.shift { i + n - 1 } else { i + 1 };
                go(self, parts[to % n])
            }
            VK_LEFT if self.focus == Part::Cancel => go(self, Part::Uninstall),
            VK_RIGHT if self.focus == Part::Uninstall => go(self, Part::Cancel),
            VK_RETURN | VK_SPACE if k.repeat => Answer::Stay,
            // Return on the tick means the default button, as in a dialog.
            VK_RETURN if self.focus == Part::Program => Answer::Cancel,
            VK_RETURN | VK_SPACE => self.press(self.focus),
            _ => Answer::Unused,
        }
    }

    pub fn paint(&self, p: &mut Painter) {
        let t = p.theme;
        skin::menu_body(p, Rect::new(0.0, 0.0, W, self.height), true, false);
        let head = Rect::new(PAD, PAD, W - PAD, PAD + HEAD_H);
        p.fill_rect(head, t.g(G::MenuHead));
        p.hline(head.l, head.r, head.b - 1.0, t.c(C::MenuGutterDark));
        p.text_drop(
            tr("Uninstall WinPlayer", "卸载 WinPlayer"),
            Rect::new(head.l + 8.0, head.t, head.r - 6.0, head.b - 1.0),
            &TextStyle::role(Font::MenuHeader),
            t.c(C::MenuHeadText),
            t.c(C::TextDrop),
        );
        for a in &self.paras {
            let mut r = a.r;
            if a.look == Look::Path {
                skin::field(p, r, false, 2.0);
                let (iw, ih) = Icon::Folder.size();
                let icon = Rect::xywh(r.l + 6.0, r.t, 18.0, r.h()).centered(iw, ih);
                icons::draw(p, Icon::Folder, icon, t.c(C::MenuText2));
                r = Rect::new(r.l + 28.0, r.t, r.r, r.b);
            }
            p.text(&a.text, r, &style(a.look), t.c(C::MenuText));
        }

        let label = if self.can_go { C::MenuText } else { C::Text3 };
        let square = Rect::xywh(self.tick.l + 1.0, self.tick.t + 2.0, 14.0, 14.0);
        skin::field(p, square, self.hover == Some(Part::Program), 1.0);
        if self.program {
            draw::check(p, square.centered(16.0, 16.0), t.c(C::MenuText));
        }
        p.text(
            tr("Also remove the program", "同时删除程序"),
            Rect::new(square.r + 6.0, self.tick.t, self.tick.r, self.tick.b),
            &TextStyle::role(Font::MenuItem),
            t.c(label),
        );
        p.text(
            &self.note.text,
            self.note.r,
            &TextStyle::role(Font::MenuHint),
            t.c(C::MenuText2),
        );
        if self.keys && self.focus == Part::Program {
            skin::focus_ring(p, self.tick, 0.0, false);
        }
        for (part, label) in [
            (Part::Uninstall, tr("Uninstall", "卸载")),
            (Part::Cancel, tr("Cancel", "取消")),
        ] {
            let r = self.rect(part);
            let st = match (self.hover == Some(part), self.down) {
                (true, Some(down)) if down == part => State::Pressed,
                (true, None) => State::Hover,
                _ => State::Normal,
            };
            let (fg, dy) = skin::push_button(p, r, st, false, false, part == Part::Cancel);
            p.text_drop(
                label,
                r.offset(0.0, dy),
                &TextStyle::role(Font::Button).center(),
                fg,
                t.c(C::TextDrop),
            );
            if self.keys && self.focus == part {
                skin::focus_ring(p, r, 3.0, false);
            }
        }
    }
}

/// An area with a tooltip and nothing else.
#[derive(Debug)]
pub(super) struct Tip {
    base: WidgetBase,
}

impl Tip {
    fn new(r: Rect, text: &str) -> Tip {
        let mut base = WidgetBase::new(r);
        base.tooltip = text.to_owned();
        Tip { base }
    }
}

impl Widget for Tip {
    fn base(&self) -> &WidgetBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut WidgetBase {
        &mut self.base
    }
    fn paint(&self, _p: &mut Painter) {}
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn reason(r: &Reason) -> String {
    match r {
        Reason::Permission => tr("no permission", "没有权限").into(),
        Reason::ReadOnlyDisk => tr("the disk is read-only", "磁盘为只读").into(),
        Reason::InUse => tr("in use by another program", "正被其他程序使用").into(),
        Reason::Changed => tr("something else is there now", "内容已改变").into(),
        Reason::Other(s) => s.clone(),
    }
}

/// The folder that holds all of them, if there are several.
fn common_folder(failed: &[Failure]) -> Option<&Path> {
    let dir = failed.first().filter(|_| failed.len() > 1)?.path.parent()?;
    dir.ancestors()
        .find(|d| failed.iter().all(|f| f.path != *d && f.path.starts_with(d)))
        .filter(|d| d.parent().is_some())
}

/// A path that may go on in the next line after any of its folders.
fn wrapped(path: &Path) -> String {
    let mut s = String::new();
    for c in path.to_string_lossy().chars() {
        s.push(c);
        if matches!(c, '/' | '\\') {
            s.push('\u{200B}');
        }
    }
    s
}

/// What to tell the user before exiting (`None` = nothing: all is gone).
pub(super) fn report_text(r: &Report) -> Option<String> {
    const MAX: usize = 6;
    if r.busy {
        return Some(
            tr(
                "WinPlayer is running a second time. Close the other one, then try again. \
                 Nothing has been deleted.",
                "另一个 WinPlayer 正在运行。请先关闭它，然后重试。尚未删除任何内容。",
            )
            .into(),
        );
    }
    let mut parts: Vec<String> = Vec::new();
    if !r.failed.is_empty() {
        // Several: their folder once, then the names in it.
        let dir = common_folder(&r.failed);
        let mut s = vec![match (&dir, text::is_chinese()) {
            (None, _) => tr("This could not be deleted:", "以下内容无法删除：").to_owned(),
            (Some(d), true) => format!("{} 中的以下内容无法删除：", wrapped(d)),
            (Some(d), false) => format!("In {} this could not be deleted:", wrapped(d)),
        }];
        let line = |f: &Failure| {
            let inside = dir.and_then(|d| f.path.strip_prefix(d).ok());
            let (p, why) = (wrapped(inside.unwrap_or(&f.path)), reason(&f.reason));
            if text::is_chinese() {
                format!("{p}（{why}）")
            } else {
                format!("{p} ({why})")
            }
        };
        s.extend(r.failed.iter().take(MAX).map(line));
        if r.failed.len() > MAX {
            s.push(and_more(r.failed.len() - MAX));
        }
        parts.push(s.join("\n"));
    }
    if let Some(p) = &r.by_hand {
        parts.push(format!(
            "{}\n{}",
            tr(
                "The program is still there. Click OK to close WinPlayer, then delete this file:",
                "程序文件仍在。请单击“确定”关闭 WinPlayer，然后删除此文件：",
            ),
            wrapped(p)
        ));
    }
    (!parts.is_empty()).then(|| {
        if r.by_hand.is_none() {
            parts.push(tr("WinPlayer closes now.", "WinPlayer 即将关闭。").into());
        }
        parts.join("\n\n")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uninstall::Stay;
    use std::path::PathBuf;

    fn key(vk: u16, shift: bool) -> Key {
        Key {
            vk,
            ctrl: false,
            shift,
            alt: false,
            repeat: false,
        }
    }

    fn plan(program: Program) -> Plan {
        Plan {
            data: "/home/someone/.config/winplayer".into(),
            program,
            ..Plan::default()
        }
    }

    #[test]
    fn the_question() {
        super::super::on_text_thread(the_question_body);
    }

    fn the_question_body() {
        let mut b = UninstallBody::new(&plan(Program::Trash("/opt/x/WinPlayer".into())));
        // Return and Esc change nothing, from the start and from the tick.
        assert_eq!(b.key(key(VK_RETURN, false)), Answer::Cancel);
        assert_eq!(b.key(key(VK_ESCAPE, false)), Answer::Cancel);
        assert_eq!(b.key(key(VK_TAB, false)), Answer::Stay);
        assert_eq!(b.focus, Part::Program);
        assert_eq!(b.key(key(VK_RETURN, false)), Answer::Cancel);
        // Space on the tick switches it; the program goes by default.
        assert!(b.program);
        assert_eq!(b.key(key(VK_SPACE, false)), Answer::Stay);
        assert!(!b.program);
        assert_eq!(b.key(key(VK_TAB, false)), Answer::Stay);
        assert_eq!(
            b.key(key(VK_SPACE, false)),
            Answer::Uninstall { program: false }
        );
        assert_eq!(b.key(key(VK_RIGHT, false)), Answer::Stay);
        assert_eq!(b.key(key(VK_RETURN, false)), Answer::Cancel);
        assert_eq!(b.key(key(b'A'.into(), false)), Answer::Unused);

        // The mouse, inside the popup.
        let (w, h) = b.size();
        for p in [Part::Program, Part::Uninstall, Part::Cancel] {
            let r = b.rect(p);
            assert!(r.l >= PAD && r.r <= w - PAD && r.b <= h - PAD, "{p:?}");
            assert_eq!(b.at(r.cx(), r.cy()), Some(p));
        }
        assert_eq!(b.at(w / 2.0, 12.0), None);
        // The second click of a double click in the menu does not count.
        let r = b.rect(Part::Uninstall);
        b.opened = Instant::now();
        b.press_at(r.cx(), r.cy());
        assert_eq!(b.down, None);
        let long_ago = Instant::now().checked_sub(DEAF);
        b.opened = long_ago.expect("the computer runs for a second");
        b.press_at(r.cx(), r.cy());
        assert_eq!(b.down, Some(Part::Uninstall));

        // A program that stays: the tick is off and cannot be used.
        let mut b = UninstallBody::new(&plan(Program::Keep("/usr/bin/x".into(), Keep::Permission)));
        assert!(!b.program);
        let r = b.rect(Part::Program);
        assert_eq!(b.at(r.cx(), r.cy()), None);
        assert_eq!(b.key(key(VK_TAB, false)), Answer::Stay);
        assert_eq!(b.focus, Part::Uninstall);
        assert_eq!(b.press(b.focus), Answer::Uninstall { program: false });

        // The longest case fits the smallest window (340 x 480), in both
        // languages; the full path and the strangers are in tooltips.
        for zh in [false, true] {
            text::set_chinese(zh);
            let long = format!("/home/someone/{}/winplayer", "很长的文件夹名/".repeat(20));
            let mut p = plan(Program::Show("/opt/WinPlayer.AppImage".into()));
            p.data = long.clone().into();
            p.stays = (0..20)
                .map(|i| Stay {
                    path: PathBuf::from(format!("/x/{i}.txt")),
                    link: false,
                })
                .collect();
            let b = UninstallBody::new(&p);
            let (w, h) = b.size();
            assert!(w <= 340.0 && h <= 480.0 - 30.0, "{w} x {h}");
            let tips: Vec<String> = b.tips().iter().filter_map(Widget::tooltip).collect();
            assert_eq!(tips[0], long);
            assert!(tips[1].starts_with("0.txt\n1.txt\n") && tips[1].contains('8'));
            assert_eq!(tips[2], "/opt/WinPlayer.AppImage");
            let shown = &b.paras[2].text;
            assert!(shown.contains('…') && shown.ends_with("winplayer"));
        }
        text::set_chinese(false);
    }

    #[test]
    fn paths_are_shortened_in_the_middle() {
        let max = |n: usize| move |s: &str| s.chars().count() <= n;
        assert_eq!(shorten("/a/b", max(10)), "/a/b");
        assert_eq!(shorten("/home/me/x/winplayer", max(11)), "/home…layer");
        assert_eq!(shorten("/音乐/播放器/数据/音乐", max(6)), "/音…/音乐");
        assert_eq!(shorten("/abc", max(0)), "…");
    }

    #[test]
    fn what_is_told_afterwards() {
        assert_eq!(report_text(&Report::default()), None);
        let busy = report_text(&Report::busy()).unwrap();
        assert!(busy.contains("Nothing has been deleted"));
        let mut r = Report {
            failed: (0..8)
                .map(|i| Failure {
                    path: format!("/a/d/{i}").into(),
                    reason: Reason::Permission,
                })
                .collect(),
            by_hand: Some("/opt/WinPlayer".into()),
            busy: false,
        };
        let report_text = |r: &Report| {
            let s = super::report_text(r).unwrap();
            assert!(s.contains("/\u{200B}"));
            s.replace('\u{200B}', "")
        };
        let s = report_text(&r);
        assert!(s.starts_with("In /a/d this could not"), "{s}");
        assert!(
            s.contains("\n5 (no permission)\n… and 2 more\n\nThe program"),
            "{s}"
        );
        assert!(s.ends_with("/opt/WinPlayer"), "{s}");
        let one = |path: &str| Failure {
            path: path.into(),
            reason: Reason::InUse,
        };
        r.failed = vec![one("/a/d/x")];
        assert!(report_text(&r).contains(":\n/a/d/x (in use"));
        // Not one folder: full paths. A folder and what is in it: from above.
        r.failed = vec![one("/a/d/x"), one("/b")];
        assert!(report_text(&r).contains(":\n/a/d/x (in use"));
        r.failed = vec![one("/a/d/x"), one("/a/d")];
        assert!(report_text(&r).starts_with("In /a this"));
    }
}
