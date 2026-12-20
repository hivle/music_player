//! Windows shell integration, kept small (the C++ `shell.*`, `smtc.*`,
//! `app_icon.*`):
//!
//! * [`instance`]: single instance — a second launch forwards its files
//!   ("Open with", double-click in Explorer) to the running app and exits;
//! * [`tray`]: the notification-area icon (tooltip "Title – Artist", click =
//!   show the window, right click = Play/Pause, Previous, Next, Show, Exit);
//! * [`smtc`]: the Windows media flyout + hardware media keys through
//!   `SystemMediaTransportControls`; [`media_keys`]: the `RegisterHotKey`
//!   fallback and `WM_APPCOMMAND` mapping;
//! * [`dialogs`]: file / folder dialogs, message boxes, Show in Explorer;
//! * [`icon`]: window and tray icons from the embedded `app.ico`.
//!
//! The controller's sink window (`crate::app::win`) owns the tray, SMTC and
//! hotkeys and routes their messages to the [`App`](crate::app::App). The
//! pieces that do not touch Win32 (tooltip text, the forwarding payload,
//! command mapping, local time) are portable and tested on Linux.

use wp_core::track::TrackInfo;

use crate::app::Command;

#[cfg(windows)]
pub mod dialogs;
#[cfg(windows)]
pub mod icon;
#[cfg(windows)]
pub mod instance;
#[cfg(windows)]
pub mod smtc;
#[cfg(windows)]
pub mod tray;

/// Media-key mapping (portable part; hotkeys are registered by the sink).
pub mod media_keys {
    use crate::app::Command;

    /// `VK_MEDIA_NEXT_TRACK`, `VK_MEDIA_PREV_TRACK`, `VK_MEDIA_STOP`,
    /// `VK_MEDIA_PLAY_PAUSE` and what they do (the `RegisterHotKey`
    /// fallback when SMTC is unavailable).
    pub const KEYS: [(u16, Command); 4] = [
        (0xB3, Command::PlayPause),
        (0xB0, Command::Next),
        (0xB1, Command::Prev),
        (0xB2, Command::Stop),
    ];

    /// Hotkey ids on the sink window: `HOTKEY_BASE + index into KEYS`.
    pub const HOTKEY_BASE: i32 = 0x5750;

    /// The command of a `WM_APPCOMMAND` (`GET_APPCOMMAND_LPARAM(lParam)`:
    /// `(HIWORD(lParam) & !0xF000)`). Volume keys are left to the system.
    pub fn from_appcommand(lparam: isize) -> Option<Command> {
        let cmd = ((lparam as usize >> 16) & 0xFFFF & !0xF000) as u16;
        match cmd {
            14 => Some(Command::PlayPause), // APPCOMMAND_MEDIA_PLAY_PAUSE
            46 => Some(Command::Play),      // APPCOMMAND_MEDIA_PLAY
            47 => Some(Command::Pause),     // APPCOMMAND_MEDIA_PAUSE
            13 => Some(Command::Stop),      // APPCOMMAND_MEDIA_STOP
            11 => Some(Command::Next),      // APPCOMMAND_MEDIA_NEXTTRACK
            12 => Some(Command::Prev),      // APPCOMMAND_MEDIA_PREVIOUSTRACK
            _ => None,
        }
    }
}

/// Title for the tray tooltip and the media flyout: the title tag, else the
/// file name.
pub fn display_title(t: &TrackInfo) -> String {
    crate::app::track_title(t).to_owned()
}

/// The artist shown with a title (track artist, else album artist).
pub fn display_artist(t: &TrackInfo) -> &str {
    if t.artist.trim().is_empty() {
        &t.album_artist
    } else {
        &t.artist
    }
}

/// The tray tooltip: "Title – Artist" (or "WinPlayer" when idle), as
/// UTF-16 of at most 127 units (`NOTIFYICONDATA::szTip`), cut with "…"
/// without splitting a surrogate pair.
pub fn tooltip_for(t: Option<&TrackInfo>) -> Vec<u16> {
    let Some(t) = t else {
        return "WinPlayer".encode_utf16().collect();
    };
    let mut s = display_title(t);
    let artist = display_artist(t);
    if !artist.trim().is_empty() {
        s.push_str(" \u{2013} ");
        s.push_str(artist);
    }
    let mut w: Vec<u16> = s.encode_utf16().collect();
    const MAX: usize = 127;
    if w.len() > MAX {
        w.truncate(MAX - 1);
        if w.last().is_some_and(|&c| (0xD800..0xDC00).contains(&c)) {
            w.pop();
        }
        w.push(0x2026);
    }
    w
}

/// The single-instance forwarding payload (`WM_COPYDATA`, `dwData` =
/// [`COPYDATA_MAGIC`]): NUL-terminated UTF-16 absolute paths, as the C++ app
/// sent them (so either version can hand files to the other).
pub const COPYDATA_MAGIC: usize = 0x5750_4C31; // "WPL1"

/// Builds the payload from paths (already absolute; empty ones skipped).
pub fn encode_paths(paths_in: &[String]) -> Vec<u16> {
    let mut out = Vec::new();
    for p in paths_in.iter().filter(|p| !p.is_empty()) {
        out.extend(p.encode_utf16());
        out.push(0);
    }
    out
}

/// Splits a payload into paths (empty items dropped; a missing final NUL is
/// tolerated). A path that is not valid Unicode is skipped, never stored
/// lossily (it would name another file).
pub fn decode_paths(units: &[u16]) -> Vec<String> {
    units
        .split(|&c| c == 0)
        .filter(|s| !s.is_empty())
        .filter_map(|s| String::from_utf16(s).ok())
        .collect()
}

/// A local date and time (for the History tab's day headers and clock
/// times).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    /// Year.
    pub year: i32,
    /// 1..=12.
    pub month: u32,
    /// 1..=31.
    pub day: u32,
    /// 0..=23.
    pub hour: u32,
    /// 0..=59.
    pub minute: u32,
    /// 0 = Sunday … 6 = Saturday.
    pub weekday: u32,
}

impl LocalTime {
    /// Days since 1970-01-01 of this date (to compare days: "Today",
    /// "Yesterday").
    pub fn day_number(&self) -> i64 {
        days_from_civil(self.year, self.month, self.day)
    }
}

fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Converts unix seconds shifted by `offset_seconds` (local − UTC) into a
/// calendar date (proleptic Gregorian).
pub fn civil_time(unix: i64, offset_seconds: i64) -> LocalTime {
    let t = unix + offset_seconds;
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = (yoe + era * 400 + i64::from(month <= 2)) as i32;
    LocalTime {
        year,
        month,
        day,
        hour: (secs / 3600) as u32,
        minute: (secs / 60 % 60) as u32,
        weekday: (days + 4).rem_euclid(7) as u32,
    }
}

/// Unix seconds in the local time zone (Windows: the current zone rules for
/// that date; elsewhere UTC).
pub fn local_time(unix: i64) -> LocalTime {
    #[cfg(windows)]
    {
        if let Some(off) = win_tz_offset(unix) {
            return civil_time(unix, off);
        }
    }
    civil_time(unix, 0)
}

#[cfg(windows)]
fn win_tz_offset(unix: i64) -> Option<i64> {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let ticks = (unix.checked_add(11_644_473_600)?).checked_mul(10_000_000)?;
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    // SAFETY: live in/out structs.
    unsafe {
        FileTimeToSystemTime(&ft, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
    }
    let as_secs = |s: &SYSTEMTIME| {
        days_from_civil(i32::from(s.wYear), u32::from(s.wMonth), u32::from(s.wDay)) * 86_400
            + i64::from(s.wHour) * 3600
            + i64::from(s.wMinute) * 60
            + i64::from(s.wSecond)
    };
    Some(as_secs(&local) - as_secs(&utc))
}

/// The Windows Music folder (`FOLDERID_Music`), if it exists.
#[cfg(windows)]
pub fn music_folder() -> Option<String> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Music, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    // SAFETY: the returned string is freed with CoTaskMemFree after copying.
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Music, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.filter(|d| wp_core::paths::is_dir(d))
    }
}

/// The Windows display language is Chinese (resolves "Automatic").
#[cfg(windows)]
pub fn system_language_is_chinese() -> bool {
    use windows::Win32::Globalization::GetUserDefaultUILanguage;
    // SAFETY: plain call.
    let lang = unsafe { GetUserDefaultUILanguage() };
    lang & 0x3FF == 0x04 // LANG_CHINESE
}

/// Tells `wp_core::text` the system's legacy ANSI code page (the manifest
/// makes `GetACP()` UTF-8, so it is read from the system locale, as the C++
/// app did) — old GBK / Big5 / Shift-JIS playlists and tags then decode
/// right.
#[cfg(windows)]
pub fn init_text_encoding() {
    use windows::Win32::Globalization::{
        GetLocaleInfoW, LOCALE_IDEFAULTANSICODEPAGE, LOCALE_RETURN_NUMBER, LOCALE_SYSTEM_DEFAULT,
    };
    let mut buf = [0u16; 2];
    // SAFETY: with LOCALE_RETURN_NUMBER the API writes one u32 into the
    // two-unit buffer.
    let n = unsafe {
        GetLocaleInfoW(
            LOCALE_SYSTEM_DEFAULT,
            LOCALE_IDEFAULTANSICODEPAGE | LOCALE_RETURN_NUMBER,
            Some(&mut buf),
        )
    };
    if n > 0 {
        let cp = u32::from(buf[0]) | u32::from(buf[1]) << 16;
        wp_core::text::set_system_codepage(cp);
    }
}

/// A [`Command`] by its `WPARAM` code (SMTC posts these).
pub fn command_from_code(code: usize) -> Option<Command> {
    Command::from_code(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_text() {
        assert_eq!(String::from_utf16(&tooltip_for(None)).unwrap(), "WinPlayer");
        let mut t = TrackInfo {
            path: "/m/夜航.flac".into(),
            ..TrackInfo::default()
        };
        assert_eq!(String::from_utf16(&tooltip_for(Some(&t))).unwrap(), "夜航");
        t.title = "Night Flight".into();
        t.album_artist = "林雨".into();
        assert_eq!(
            String::from_utf16(&tooltip_for(Some(&t))).unwrap(),
            "Night Flight \u{2013} 林雨"
        );
        t.title = "𝄞".repeat(100); // surrogate pairs
        let w = tooltip_for(Some(&t));
        assert!(w.len() <= 127);
        assert_eq!(*w.last().unwrap(), 0x2026);
        assert!(String::from_utf16(&w).is_ok());
    }

    #[test]
    fn copydata_payload() {
        let p = vec![
            "C:\\Music\\a.mp3".to_owned(),
            String::new(),
            "D:\\歌\\b.flac".to_owned(),
        ];
        let w = encode_paths(&p);
        assert_eq!(w.iter().filter(|&&c| c == 0).count(), 2);
        assert_eq!(decode_paths(&w), ["C:\\Music\\a.mp3", "D:\\歌\\b.flac"]);
        assert_eq!(decode_paths(&w[..w.len() - 1]).len(), 2);
        assert!(decode_paths(&[]).is_empty());
        // An unpaired surrogate: that path is skipped, the others kept.
        let mut bad: Vec<u16> = "C:\\x".encode_utf16().collect();
        bad.push(0xD800);
        bad.push(0);
        bad.extend(encode_paths(&p));
        assert_eq!(decode_paths(&bad), ["C:\\Music\\a.mp3", "D:\\歌\\b.flac"]);
    }

    #[test]
    fn appcommands_and_codes() {
        let lp = |cmd: isize| cmd << 16;
        assert_eq!(
            media_keys::from_appcommand(lp(14)),
            Some(Command::PlayPause)
        );
        assert_eq!(
            media_keys::from_appcommand(lp(11) | (0x8000 << 16)),
            Some(Command::Next)
        );
        assert_eq!(media_keys::from_appcommand(lp(10)), None); // volume up: system
        for c in [Command::Exit, Command::Play, Command::CycleRepeat] {
            assert_eq!(command_from_code(c.code()), Some(c));
        }
        assert_eq!(command_from_code(999), None);
    }

    #[test]
    fn civil_dates() {
        let t = civil_time(0, 0);
        assert_eq!(
            (t.year, t.month, t.day, t.hour, t.weekday),
            (1970, 1, 1, 0, 4)
        );
        let t = civil_time(1_766_224_800, 8 * 3600); // 2025-12-20 10:00 UTC
        assert_eq!(
            (t.year, t.month, t.day, t.hour, t.minute),
            (2025, 12, 20, 18, 0)
        );
        assert_eq!(t.weekday, 6);
        assert_eq!(t.day_number(), 1_766_224_800 / 86_400);
        let leap = civil_time(951_782_400, 0); // 2000-02-29
        assert_eq!((leap.year, leap.month, leap.day), (2000, 2, 29));
        let before = civil_time(-1, 0);
        assert_eq!(
            (before.year, before.month, before.day, before.hour),
            (1969, 12, 31, 23)
        );
    }
}
