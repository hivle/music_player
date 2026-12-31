//! Windows shell integration, kept small (the C++ `shell.*`, `smtc.*`,
//! `app_icon.*`):
//!
//! * [`instance`]: single instance — a second launch forwards its files
//!   ("Open with", double-click in Explorer) to the running app and exits;
//! * [`tray`]: the notification-area icon (tooltip "Title – Artist", click =
//!   show the window, right click = Play/Pause, Previous, Next, Show, Exit)
//!   and its notifications ("balloons"); [`wheel`]: the mouse wheel over
//!   the icon changes the volume;
//! * [`smtc`]: the Windows media flyout + hardware media keys through
//!   `SystemMediaTransportControls`; [`media_keys`]: the `RegisterHotKey`
//!   fallback and `WM_APPCOMMAND` mapping;
//! * [`dialogs`]: file / folder dialogs, message boxes, Show in Explorer;
//! * [`icon`]: window and tray icons from the embedded `app.ico`;
//! * [`front`]: the foreground window — full-screen games that our on-top
//!   windows give way to, and clicks elsewhere (the decisions are
//!   portable);
//! * [`edge`]: "Hide at the screen edge" — where a window may hide and when
//!   it goes and comes (all of it portable).
//!
//! Off Windows, [`unix`] answers what the app asks the system at start-up
//! (Music folder, language, legacy code page), gives [`local_time`] its time
//! zone and shows a file in the file manager. On Linux, `linux` is the
//! desktop integration over D-Bus, on macOS `macos` the one over AppKit
//! (what both have in common is in `desktop`; what the Mac's menu bar shows
//! in `menubar`); `instance_unix` is the single
//! instance and `signals` SIGTERM and its like; the host is
//! `crate::app::unix`.
//!
//! The controller's sink window (`crate::app::win`) owns the tray, SMTC and
//! hotkeys and routes their messages to the [`App`](crate::app::App). The
//! pieces that do not touch Win32 (tooltip text, the forwarding payload,
//! command mapping, local time) are portable and tested on Linux.

use wp_core::track::TrackInfo;

use crate::app::Command;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod desktop;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod diag;
#[cfg(windows)]
pub mod dialogs;
pub mod edge;
pub mod front;
#[cfg(windows)]
pub mod icon;
#[cfg(windows)]
pub mod instance;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod instance_unix;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(any(target_os = "macos", all(test, target_os = "linux")))]
pub mod menubar;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod signals;
#[cfg(windows)]
pub mod smtc;
#[cfg(windows)]
pub mod tray;
#[cfg(unix)]
pub mod unix;
#[cfg(windows)]
pub mod wheel;

// Linux and macOS: the same questions, answered from the environment
// or (macOS) the system settings.
#[cfg(unix)]
pub use unix::{init_text_encoding, less_motion, music_folder, system_language_is_chinese};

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

    /// "Alt+J/K/L in any app": keys under the typing hand, the way video
    /// players have them (`MOD_ALT` hotkeys on the sink window).
    pub const GLOBAL: [(u8, Command); 3] = [
        (b'J', Command::Prev),
        (b'K', Command::PlayPause),
        (b'L', Command::Next),
    ];

    /// Their ids: `GLOBAL_BASE + index into GLOBAL`.
    pub const GLOBAL_BASE: i32 = 0x5760;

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
    utf16_max(&s, 127)
}

/// `s` as UTF-16 of at most `max` units, cut with "…" without splitting a
/// surrogate pair (the fixed-size text fields of `NOTIFYICONDATA`: `szTip`
/// 127, `szInfoTitle` 63, `szInfo` 255, each plus the terminating NUL).
pub fn utf16_max(s: &str, max: usize) -> Vec<u16> {
    let mut w: Vec<u16> = s.encode_utf16().collect();
    if w.len() > max {
        w.truncate(max.saturating_sub(1));
        if w.last().is_some_and(|&c| (0xD800..0xDC00).contains(&c)) {
            w.pop();
        }
        if max > 0 {
            w.push(0x2026);
        }
    }
    w
}

/// Longest notification title (`NOTIFYICONDATA::szInfoTitle`).
pub const NOTICE_TITLE_MAX: usize = 63;
/// Longest notification text (`NOTIFYICONDATA::szInfo`).
pub const NOTICE_TEXT_MAX: usize = 255;

/// The two text fields of a tray notification, cut to fit. The shell shows
/// nothing when the text is empty, so a notice with only a title is shown
/// as text.
pub fn notice_fields(n: &crate::app::Notice) -> (Vec<u16>, Vec<u16>) {
    if n.text.trim().is_empty() {
        (Vec::new(), utf16_max(&n.title, NOTICE_TEXT_MAX))
    } else {
        (
            utf16_max(&n.title, NOTICE_TITLE_MAX),
            utf16_max(&n.text, NOTICE_TEXT_MAX),
        )
    }
}

/// The tray tooltip while the wheel changes the volume: "Volume 70%".
pub fn volume_tip(volume: f32, muted: bool, chinese: bool) -> Vec<u16> {
    let pct = (volume.clamp(0.0, 1.0) * 100.0).round() as u32;
    let s = match (chinese, muted) {
        (false, false) => format!("Volume {pct}%"),
        (false, true) => format!("Volume {pct}% (muted)"),
        (true, false) => format!("音量 {pct}%"),
        (true, true) => format!("音量 {pct}%（静音）"),
    };
    s.encode_utf16().collect()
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

/// Unix seconds in the local time zone, by the zone's rules for that date
/// (UTC if the system cannot say).
pub fn local_time(unix: i64) -> LocalTime {
    #[cfg(windows)]
    {
        if let Some(off) = win_tz_offset(unix) {
            return civil_time(unix, off);
        }
    }
    #[cfg(unix)]
    {
        if let Some(off) = unix::tz_offset(unix) {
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

/// Windows' "Show animations in Windows" (Settings → Accessibility) is off.
#[cfg(windows)]
pub fn less_motion() -> bool {
    use windows::core::BOOL;
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let mut on = BOOL::from(true);
    // SAFETY: the call writes one BOOL into the local it is given.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut on as *mut BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_ok() && !on.as_bool()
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
    fn notification_text_fits_the_shell_fields() {
        let notice = |title: &str, text: &str| crate::app::Notice {
            title: title.into(),
            text: text.into(),
        };
        let s = |w: &[u16]| String::from_utf16(w).unwrap();
        let (title, text) = notice_fields(&notice("纸飞机", "The Invented · Lanterns"));
        assert_eq!(
            (s(&title), s(&text)),
            ("纸飞机".to_owned(), "The Invented · Lanterns".to_owned())
        );
        // The shell shows nothing for an empty text: a bare title is the
        // text.
        let (title, text) = notice_fields(&notice("Untitled Demo", "  "));
        assert_eq!(
            (s(&title), s(&text)),
            (String::new(), "Untitled Demo".into())
        );
        // Long strings are cut to 63 / 255 units with "…", never inside a
        // surrogate pair, whatever the offset.
        for pad in 0..3 {
            let long = format!("{}{}", "a".repeat(pad), "𝄞".repeat(300));
            let (title, text) = notice_fields(&notice(&long, &long));
            assert!(title.len() <= NOTICE_TITLE_MAX && title.len() >= NOTICE_TITLE_MAX - 1);
            assert!(text.len() <= NOTICE_TEXT_MAX && text.len() >= NOTICE_TEXT_MAX - 1);
            for w in [&title, &text] {
                assert_eq!(*w.last().unwrap(), 0x2026);
                assert!(String::from_utf16(w).is_ok(), "pad {pad}");
            }
        }
        // Exactly at the limit: unchanged.
        let exact = "é".repeat(NOTICE_TITLE_MAX);
        let (title, _) = notice_fields(&notice(&exact, "x"));
        assert_eq!(s(&title), exact);
        assert_eq!(utf16_max("abc", 0), Vec::<u16>::new());
        assert_eq!(s(&utf16_max("abc", 2)), "a…");

        assert_eq!(s(&volume_tip(0.7, false, false)), "Volume 70%");
        assert_eq!(s(&volume_tip(0.049, true, false)), "Volume 5% (muted)");
        assert_eq!(s(&volume_tip(1.5, false, true)), "音量 100%");
        assert_eq!(s(&volume_tip(0.0, true, true)), "音量 0%（静音）");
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

    fn tip(t: &TrackInfo) -> String {
        String::from_utf16(&tooltip_for(Some(t))).unwrap()
    }

    #[test]
    fn tooltip_lengths_and_artists() {
        let titled = |title: &str, artist: &str, album_artist: &str| TrackInfo {
            path: "/m/file name.flac".into(),
            title: title.into(),
            artist: artist.into(),
            album_artist: album_artist.into(),
            ..TrackInfo::default()
        };
        // The track's artist comes first; the album artist only stands in.
        assert_eq!(
            tip(&titled("Song", "Singer", "Band")),
            "Song \u{2013} Singer"
        );
        assert_eq!(tip(&titled("Song", "  ", "Band")), "Song \u{2013} Band");
        // No artist at all: no dash. A blank title: the file name.
        assert_eq!(tip(&titled("Song", "", " ")), "Song");
        assert_eq!(tip(&titled("   ", "", "")), "file name");
        assert_eq!(tip(&titled("", "Singer", "")), "file name \u{2013} Singer");
        assert_eq!(display_artist(&titled("x", "", "")), "");
        // Exactly 127 units fit; one more is cut to 126 + "…".
        for (len, cut) in [(126, false), (127, false), (128, true), (400, true)] {
            let w = tooltip_for(Some(&titled(&"é".repeat(len), "", "")));
            assert_eq!(w.len(), len.min(127), "{len}");
            assert_eq!(*w.last().unwrap() == 0x2026, cut, "{len}");
            assert!(!w.contains(&0), "no NUL inside the text");
        }
        // The cut falls on either half of a surrogate pair: never a lone half.
        for pad in 0..4 {
            let title = format!("{}{}", "a".repeat(pad), "🎵".repeat(80));
            let w = tooltip_for(Some(&titled(&title, "Artist", "")));
            assert!(w.len() <= 127 && w.len() >= 126, "{pad}: {}", w.len());
            let s = String::from_utf16(&w).expect("no lone surrogate");
            assert!(s.ends_with('…'));
            assert!(title.starts_with(s.trim_end_matches('…')));
        }
        // A long title pushes the artist out, never the other way round.
        let w = tip(&titled(&"长".repeat(130), "Artist", ""));
        assert_eq!(w.chars().count(), 127);
        assert!(!w.contains("Artist"));
    }

    #[test]
    fn forwarded_paths_survive_the_round_trip() {
        let paths = vec![
            "C:\\Users\\某人\\Music\\夜航 (Live) 🎵.flac".to_owned(),
            "\\\\server\\share\\a b\\c.mp3".to_owned(),
            "D:\\x".to_owned(),
            "relative\\or odd,;=&name.ogg".to_owned(),
            " leading and trailing ".to_owned(),
        ];
        let w = encode_paths(&paths);
        assert_eq!(*w.last().unwrap(), 0);
        assert_eq!(decode_paths(&w), paths);
        // Nothing to forward: an empty payload, which decodes to nothing.
        assert!(encode_paths(&[]).is_empty());
        assert!(encode_paths(&[String::new(), String::new()]).is_empty());
        assert!(decode_paths(&[0, 0, 0]).is_empty());
        // Runs of NULs (the C++ sender padded) do not make empty paths.
        let padded: Vec<u16> = [0u16, 0]
            .into_iter()
            .chain("a.mp3".encode_utf16())
            .chain([0, 0, 0])
            .chain("b.mp3".encode_utf16())
            .collect();
        assert_eq!(decode_paths(&padded), ["a.mp3", "b.mp3"]);
        // A payload cut in the middle of a surrogate pair loses only that
        // path.
        let mut cut = encode_paths(&["ok.mp3".to_owned(), "🎵.mp3".to_owned()]);
        cut.truncate(8); // "ok.mp3\0" + the high half
        assert_eq!(decode_paths(&cut), ["ok.mp3"]);
        // Many long paths.
        let many: Vec<String> = (0..500)
            .map(|i| format!("C:\\音乐\\{}\\{i}.flac", "深".repeat(100)))
            .collect();
        assert_eq!(decode_paths(&encode_paths(&many)), many);
    }

    #[test]
    fn every_command_and_message_has_its_own_number() {
        // Command codes (SMTC posts them as WPARAM).
        let mut seen = Vec::new();
        let mut code = 0;
        while let Some(c) = command_from_code(code) {
            assert_eq!(c.code(), code, "{c:?}");
            assert!(!seen.contains(&c), "{c:?} twice");
            seen.push(c);
            code += 1;
        }
        assert_eq!(seen.len(), 15);
        for c in [
            Command::PlayPause,
            Command::Stop,
            Command::Next,
            Command::Prev,
            Command::SeekForward,
            Command::SeekBack,
            Command::VolumeUp,
            Command::VolumeDown,
            Command::Mute,
            Command::ToggleShuffle,
            Command::ShowWindow,
            Command::Exit,
        ] {
            assert!(seen.contains(&c), "{c:?}");
        }
        assert_eq!(command_from_code(usize::MAX), None);

        // Wake messages and timer ids on the sink window.
        use crate::app::{
            Timer, Wake, WM_APP, WM_APP_OPEN, WM_APP_RETRY, WM_APP_SMTC, WM_APP_TRAY,
        };
        let mut msgs: Vec<u32> = Wake::ALL.iter().map(|w| w.message()).collect();
        for w in Wake::ALL {
            assert_eq!(Wake::from_message(w.message()), Some(w));
        }
        msgs.extend([WM_APP_TRAY, WM_APP_SMTC, WM_APP_OPEN, WM_APP_RETRY]);
        let n = msgs.len();
        msgs.sort_unstable();
        msgs.dedup();
        assert_eq!(msgs.len(), n, "two meanings for one message");
        assert!(msgs.iter().all(|m| (WM_APP + 1..0xC000).contains(m)));
        for m in [0, WM_APP, WM_APP_TRAY, WM_APP_SMTC, WM_APP_OPEN, 0x0113] {
            assert_eq!(Wake::from_message(m), None, "{m:#x}");
        }
        for t in [Timer::Position, Timer::SavePlaylists] {
            assert_eq!(Timer::from_id(t.id()), Some(t));
        }
        assert_ne!(Timer::Position.id(), Timer::SavePlaylists.id());
        assert_eq!(Timer::from_id(0), None);
        assert_eq!(Timer::from_id(0x5703), None); // the sink's retry timer

        // Media keys: four different keys, four different commands.
        let keys = media_keys::KEYS;
        for (i, (vk, c)) in keys.iter().enumerate() {
            assert!((0xB0..=0xB3).contains(vk));
            assert!(keys[i + 1..].iter().all(|(v, d)| v != vk && d != c));
        }
        // WM_APPCOMMAND: the device bits (key, mouse, OEM) are not part of
        // the command; the low word of lParam is not looked at.
        for (cmd, want) in [
            (14, Some(Command::PlayPause)),
            (46, Some(Command::Play)),
            (47, Some(Command::Pause)),
            (13, Some(Command::Stop)),
            (11, Some(Command::Next)),
            (12, Some(Command::Prev)),
            (8, None),  // volume mute: the system's
            (9, None),  // volume down
            (10, None), // volume up
            (0, None),
            (48, None), // record
        ] {
            for device in [0isize, 0x1000, 0x8000, 0xF000] {
                for keys in [0isize, 0x0008, 0xFFFF] {
                    let lp = ((cmd | device) << 16) | keys;
                    assert_eq!(media_keys::from_appcommand(lp), want, "{cmd} {device:#x}");
                }
            }
        }
    }

    #[test]
    fn calendar_days_are_continuous() {
        // Every day from 1968 to 2101: the date moves on by one day, the
        // weekday by one, and day_number() counts them.
        let start = -731; // 1968-01-01
        let mut prev = civil_time(start * 86_400, 0);
        assert_eq!(
            (prev.year, prev.month, prev.day, prev.weekday),
            (1968, 1, 1, 1)
        );
        let month_days = |y: i32, m: u32| match m {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            _ if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
            _ => 28,
        };
        for d in start + 1..=start + 133 * 366 {
            // Any time of that day gives the same date.
            let t = civil_time(d * 86_400 + 86_399, 0);
            assert_eq!(
                t,
                LocalTime {
                    hour: 23,
                    minute: 59,
                    ..civil_time(d * 86_400, 0)
                }
            );
            assert_eq!(t.day_number(), d);
            assert_eq!(t.weekday, (prev.weekday + 1) % 7);
            let next_day = if prev.day < month_days(prev.year, prev.month) {
                (prev.year, prev.month, prev.day + 1)
            } else if prev.month < 12 {
                (prev.year, prev.month + 1, 1)
            } else {
                (prev.year + 1, 1, 1)
            };
            assert_eq!((t.year, t.month, t.day), next_day);
            prev = t;
        }
        assert!(prev.year >= 2101);
        // 1900 and 2100 are not leap years; 2000 and 2024 are.
        assert_eq!(
            days_from_civil(1900, 3, 1) - days_from_civil(1900, 2, 28),
            1
        );
        assert_eq!(
            days_from_civil(2100, 3, 1) - days_from_civil(2100, 2, 28),
            1
        );
        assert_eq!(
            days_from_civil(2000, 3, 1) - days_from_civil(2000, 2, 28),
            2
        );
        assert_eq!(
            days_from_civil(2024, 3, 1) - days_from_civil(2024, 2, 28),
            2
        );
        assert_eq!(days_from_civil(1970, 1, 1), 0);
    }

    #[test]
    fn time_zone_offsets_move_the_date() {
        // 2026-03-01 00:30 UTC.
        let t = 1_772_325_000;
        let utc = civil_time(t, 0);
        assert_eq!(
            (utc.year, utc.month, utc.day, utc.hour, utc.minute),
            (2026, 3, 1, 0, 30)
        );
        assert_eq!(utc.weekday, 0); // a Sunday
                                    // West of Greenwich it is still the last day of February.
        let west = civil_time(t, -5 * 3600);
        assert_eq!(
            (west.month, west.day, west.hour, west.minute),
            (2, 28, 19, 30)
        );
        assert_eq!(west.weekday, 6);
        assert_eq!(utc.day_number() - west.day_number(), 1);
        // Offsets with minutes, and across the year's end.
        let east = civil_time(t, 5 * 3600 + 45 * 60);
        assert_eq!((east.day, east.hour, east.minute), (1, 6, 15));
        let nye = civil_time(1_767_225_599, 14 * 3600); // 2025-12-31 23:59:59 UTC, +14
        assert_eq!((nye.year, nye.month, nye.day, nye.hour), (2026, 1, 1, 13));
        let back = civil_time(1_767_225_600, -12 * 3600); // 2026-01-01 00:00 UTC, −12
        assert_eq!(
            (back.year, back.month, back.day, back.hour),
            (2025, 12, 31, 12)
        );
        // Two plays 30 minutes apart around local midnight are on
        // different days ("Yesterday" / "Today").
        let off = 8 * 3600;
        let before = civil_time(1_766_246_100 - 1800, off); // 23:45 local
        let after = civil_time(1_766_246_100, off); // 00:15 local
        assert_eq!(
            (before.hour, before.minute, after.hour, after.minute),
            (23, 25, 23, 55)
        );
        let midnight = 1_766_246_400; // 2025-12-20 16:00 UTC = 21st 00:00 at +8
        assert_eq!(
            civil_time(midnight - 1, off).day_number() + 1,
            civil_time(midnight, off).day_number()
        );
        // local_time is a calendar date for the same instant: within a day
        // of UTC wherever the test runs (the zones themselves are tested in
        // `unix::tests`).
        let l = local_time(t);
        assert!((l.day_number() - utc.day_number()).abs() <= 1);
        // Far-away times do not panic.
        for t in [
            i64::MIN / 4,
            -62_135_596_800,
            0,
            253_402_300_799,
            i64::MAX / 4,
        ] {
            let c = civil_time(t, 0);
            assert!((1..=12).contains(&c.month) && (1..=31).contains(&c.day));
            let _ = local_time(t);
        }
    }
}
