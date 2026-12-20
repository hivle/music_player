//! UI language and number formatting.
//!
//! Every user-visible string is written inline in both languages:
//! `tr("Add", "添加")`. The language is fixed at start-up
//! ([`set_chinese`]); a change in the settings applies after a restart, as
//! in the C++ app.

use std::cell::Cell;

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

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(tr("Play", "播放"), "Play");
    }
}
