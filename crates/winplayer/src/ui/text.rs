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
        if i > 0 && (s.len() - i) % 3 == 0 {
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

#[cfg(test)]
mod tests {
    use super::*;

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
