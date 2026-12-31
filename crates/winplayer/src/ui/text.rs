//! UI language and number formatting.
//!
//! Every user-visible string is written inline in both languages:
//! `tr("Add", "添加")`. The language is fixed at start-up
//! ([`set_chinese`]); a change in the settings applies after a restart, as
//! in the C++ app.

use std::cell::Cell;

use wp_ui::keys::{VK_LEFT, VK_RIGHT};
use wp_ui::window::Key;

use super::model::{Command, GlobalKeys, UpdateFailure};

thread_local! {
    static ZH: Cell<bool> = const { Cell::new(false) };
}

/// Chooses the UI language for this thread (the UI thread). Call once,
/// before the screens are created.
pub fn set_chinese(on: bool) {
    ZH.with(|z| z.set(on));
}

/// True when the UI is in Chinese.
pub fn is_chinese() -> bool {
    ZH.with(Cell::get)
}

/// The English or the Chinese string.
pub fn tr(en: &'static str, zh: &'static str) -> &'static str {
    if is_chinese() {
        zh
    } else {
        en
    }
}

/// Ctrl+Left / Ctrl+Right (⌘ on macOS), in the app's own windows only:
/// another song. Held down it goes one song, not many.
pub(super) fn skip_key(k: Key) -> Option<Option<Command>> {
    if !k.ctrl || k.alt || k.shift {
        return None;
    }
    let c = match k.vk {
        VK_LEFT => Command::Prev,
        VK_RIGHT => Command::Next,
        _ => return None,
    };
    Some((!k.repeat).then_some(c))
}

/// The tooltip of Next or Previous, with its key.
pub(super) fn skip_tip(next: bool) -> String {
    let (name, arrow) = if next {
        (tr("Next", "下一首"), "\u{2192}")
    } else {
        (tr("Previous", "上一首"), "\u{2190}")
    };
    let key = if cfg!(target_os = "macos") {
        "\u{2318}"
    } else {
        "Ctrl+"
    };
    format!("{name} ({key}{arrow})")
}

/// The option of the keys that work in any application, by those in use.
pub(super) fn global_keys(k: GlobalKeys) -> &'static str {
    match k {
        GlobalKeys::Off | GlobalKeys::Alt => tr("Alt+J/K/L in any app", "Alt+J/K/L 全局快捷键"),
        GlobalKeys::CtrlAlt => tr("Ctrl+Alt+J/K/L in any app", "Ctrl+Alt+J/K/L 全局快捷键"),
        GlobalKeys::Taken => tr(
            "Alt+J/K/L are used by other apps",
            "Alt+J/K/L 已被其他程序占用",
        ),
    }
}

thread_local! {
    static LOG: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Sends [`debug_log`] lines to this file (development; `None` = off).
pub fn set_debug_log(path: Option<String>) {
    LOG.with(|l| *l.borrow_mut() = path);
}

/// Appends a line to the debug log file, if one is set.
pub fn debug_log(line: &str) {
    LOG.with(|l| {
        if let Some(path) = l.borrow().as_deref() {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let _ = writeln!(f, "{line}");
            }
        }
    });
}

/// Whether `title` starts with `text` (letters and digits, in lower case),
/// whatever its case, width or kana.
pub fn title_starts(title: &str, text: &str) -> bool {
    let title = title.trim_start().as_bytes();
    let n = text.len();
    match title.get(..n) {
        // (Most titles of a long list are answered here.)
        Some(t) if t.is_ascii() => t.eq_ignore_ascii_case(text.as_bytes()),
        _ => {
            let title = std::str::from_utf8(title).unwrap_or_default();
            let start: String = title.chars().take(n).collect();
            wp_core::text::fold_case(&start).starts_with(text)
        }
    }
}

/// `m:ss` (`h:mm:ss` from an hour), as in the list's time column.
pub fn duration(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// `1,204` (thousands separators, English style; Chinese uses the same).
pub fn count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "1 song" / "13 songs" / "13 首".
pub fn songs(n: usize) -> String {
    if is_chinese() {
        format!("{} 首", count(n))
    } else if n == 1 {
        "1 song".to_string()
    } else {
        format!("{} songs", count(n))
    }
}

/// "3 plays" / "播放 3 次", on a line of the History tab.
pub fn plays(n: u32) -> String {
    if is_chinese() {
        format!("播放 {} 次", count(n as usize))
    } else if n == 1 {
        "1 play".to_string()
    } else {
        format!("{} plays", count(n as usize))
    }
}

/// "1 artist" / "13 artists" / "13 位歌手".
pub fn artists(n: usize) -> String {
    if is_chinese() {
        format!("{} 位歌手", count(n))
    } else if n == 1 {
        "1 artist".to_string()
    } else {
        format!("{} artists", count(n))
    }
}

/// "1 album" / "13 albums" / "13 张专辑".
pub fn albums(n: usize) -> String {
    if is_chinese() {
        format!("{} 张专辑", count(n))
    } else if n == 1 {
        "1 album".to_string()
    } else {
        format!("{} albums", count(n))
    }
}

/// How the app speaks of a window that is only in the tray (on a Mac: in the
/// menu bar, and not in the Dock).
pub mod tray_only {
    use super::tr;

    const MAC: bool = cfg!(target_os = "macos");

    /// The entry of the Options menu.
    pub fn option() -> &'static str {
        if MAC {
            tr("Show only in the menu bar", "只在菜单栏显示")
        } else {
            tr("Show only in the tray", "只在托盘显示")
        }
    }

    /// The minimise button's tooltip; `on` = there is nothing to minimise
    /// to but the tray.
    pub fn minimise(on: bool) -> &'static str {
        match (on, MAC) {
            (false, _) => tr("Minimise", "最小化"),
            (true, false) => tr("Minimise to the tray", "最小化到托盘"),
            (true, true) => tr(
                "Hide (the menu bar brings it back)",
                "隐藏（可从菜单栏打开）",
            ),
        }
    }
}

/// How the app speaks of closing the window while the music goes on, which
/// depends on where the window goes ([`Background`]).
pub mod closing {
    use super::tr;
    use crate::app::Background;

    /// What the first close asks.
    pub fn question(to: Background) -> &'static str {
        match to {
            Background::Tray => tr(
                "Keep playing in the tray, or exit?",
                "在托盘中继续播放，还是退出？",
            ),
            Background::Minimise | Background::Dock => tr(
                "Keep playing in the background, or exit?",
                "在后台继续播放，还是退出？",
            ),
        }
    }

    /// The question's button for going on.
    pub fn keep(to: Background) -> &'static str {
        match to {
            Background::Tray => tr("Keep in tray", "留在托盘"),
            Background::Minimise | Background::Dock => tr("Keep playing", "继续播放"),
        }
    }

    /// The entry of the Options menu.
    pub fn option(to: Background) -> &'static str {
        match to {
            Background::Tray => tr("Close button minimises to tray", "关闭按钮最小化到托盘"),
            Background::Minimise => tr("Close button minimises the window", "关闭按钮最小化窗口"),
            Background::Dock => tr("Close button hides the window", "关闭按钮隐藏窗口"),
        }
    }

    /// The close button's tooltip; `to` = the music goes on.
    pub fn tooltip(to: Option<Background>) -> &'static str {
        match to {
            Some(Background::Tray) => tr(
                "Close to the tray (keeps playing)",
                "关闭到托盘（继续播放）",
            ),
            Some(Background::Minimise) => tr(
                "Close: minimise (keeps playing)",
                "关闭：最小化（继续播放）",
            ),
            Some(Background::Dock) => {
                tr("Close the window (keeps playing)", "关闭窗口（继续播放）")
            }
            None => tr("Close", "关闭"),
        }
    }
}

/// A folder path short enough for a menu row: the drive, `…` and the last
/// two folders (`D:\…\Music\Jazz`), so the end, which tells folders apart,
/// stays visible. Paths of at most `max` characters are unchanged.
pub fn short_path(path: &str, max: usize) -> String {
    if path.chars().count() <= max {
        return path.to_owned();
    }
    let sep = if path.contains('\\') { '\\' } else { '/' };
    let parts: Vec<&str> = path
        .trim_end_matches(['\\', '/'])
        .split(['\\', '/'])
        .collect();
    if parts.len() < 4 {
        return path.to_owned();
    }
    let n = parts.len();
    let tail = format!("{}{sep}{}", parts[n - 2], parts[n - 1]);
    let short = format!("{}{sep}…{sep}{tail}", parts[0]);
    if short.chars().count() <= max {
        short
    } else {
        format!("…{sep}{}", parts[n - 1])
    }
}

/// The banner's line when an update did not work. Short: it has to fit
/// beside "Download" in the narrowest window.
pub fn update_failed(why: UpdateFailure, version: &str) -> String {
    use UpdateFailure::*;
    match why {
        Connection => tr("The download did not finish", "下载没有完成").to_owned(),
        NotReady => tr("The update is not ready yet", "更新尚未就绪").to_owned(),
        Damaged => tr("The downloaded file is damaged", "下载的文件已损坏").to_owned(),
        DiskFull => tr("Not enough space on the disk", "磁盘空间不足").to_owned(),
        NoAccess => tr("The program could not be replaced", "无法替换程序文件").to_owned(),
        WontStart if is_chinese() => format!("新版本 {version} 无法运行"),
        WontStart => format!("Version {version} does not start"),
    }
}

/// More about it, as a tooltip.
pub fn update_failed_tip(version: &str) -> String {
    if is_chinese() {
        format!("版本 {version} 没有安装，当前版本继续使用")
    } else {
        format!("Version {version} was not installed; this version goes on")
    }
}

/// What a skin is called.
pub fn skin_name(m: wp_ui::theme::Mode) -> &'static str {
    use wp_ui::theme::{Mode, Variant};
    match m {
        Mode::Light | Mode::Skin(Variant::Light) => tr("Chrome", "亮银"),
        Mode::Dark | Mode::Skin(Variant::Dark) => tr("Midnight", "午夜"),
        Mode::FollowWindows | Mode::Follow(..) if cfg!(windows) => {
            tr("Follow Windows", "跟随 Windows")
        }
        Mode::FollowWindows | Mode::Follow(..) => tr("Follow the system", "跟随系统"),
        Mode::Skin(Variant::Forest) => tr("Evergreen", "常青"),
        Mode::Skin(Variant::Black) => tr("Obsidian", "黑曜石"),
        Mode::Skin(Variant::Walnut) => tr("Old Radio", "老收音机"),
        Mode::Skin(Variant::Sakura) => tr("Cherry Blossom", "樱花"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wp_ui::keys::VK_SPACE;

    #[test]
    fn ctrl_and_an_arrow_skip_one_song() {
        let k = |vk| Key {
            vk,
            ctrl: true,
            shift: false,
            alt: false,
            repeat: false,
        };
        assert_eq!(skip_key(k(VK_RIGHT)), Some(Some(Command::Next)));
        assert_eq!(skip_key(k(VK_LEFT)), Some(Some(Command::Prev)));
        // Held down: taken, but no second song.
        let held = Key {
            repeat: true,
            ..k(VK_RIGHT)
        };
        assert_eq!(skip_key(held), Some(None));
        // Without Ctrl the arrows seek; with others they are not ours.
        for other in [
            Key {
                ctrl: false,
                ..k(VK_RIGHT)
            },
            Key {
                shift: true,
                ..k(VK_RIGHT)
            },
            Key {
                alt: true,
                ..k(VK_RIGHT)
            },
            k(VK_SPACE),
        ] {
            assert_eq!(skip_key(other), None);
        }
    }

    #[test]
    fn a_title_starts_with_what_was_typed() {
        for title in ["Paper Lanterns", "  paper boats", "ＰＡＰＥＲ", "Paper紙"] {
            assert!(title_starts(title, "paper"), "{title}");
        }
        for title in ["Pap", "A paper", "", "纸飞机", "Рaper"] {
            assert!(!title_starts(title, "paper"), "{title}");
        }
        assert!(title_starts("7 Seconds", "7 s"));
        assert!(title_starts("Éa", "") && !title_starts("Éa", "z"));
        // A letter cut in the middle by the byte count.
        assert!(!title_starts("ab纸", "abc"));
    }

    #[test]
    fn short_paths() {
        assert_eq!(short_path("D:\\Music", 36), "D:\\Music");
        assert_eq!(
            short_path("Z:\\tmp\\claude\\home-user-music\\scratch\\e2e\\music", 36),
            "Z:\\…\\e2e\\music"
        );
        assert_eq!(
            short_path(
                "C:\\Users\\someone\\Music\\a very long folder name here\\纸飞机与灯塔 合集",
                36
            ),
            "…\\纸飞机与灯塔 合集"
        );
        assert_eq!(
            short_path("/home/u/a/b/c/d/e/f/g/h/i/music/jazz", 20),
            "/…/music/jazz"
        );
    }

    #[test]
    fn formats() {
        assert_eq!(duration(227), "3:47");
        assert_eq!(duration(3248), "54:08");
        assert_eq!(duration(3725), "1:02:05");
        assert_eq!(count(7), "7");
        assert_eq!(count(1204), "1,204");
        assert_eq!(count(1234567), "1,234,567");
        assert_eq!(songs(1), "1 song");
        assert_eq!(songs(13), "13 songs");
        assert_eq!(albums(1), "1 album");
        assert_eq!(albums(1204), "1,204 albums");
        assert_eq!(tr("Play", "播放"), "Play");
    }
}
