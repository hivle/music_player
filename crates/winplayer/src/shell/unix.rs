//! What the app asks the system on Linux and macOS, the counterparts of the
//! Win32 helpers in [`super`]:
//!
//! * [`music_folder`]: the user's Music folder (`XDG_MUSIC_DIR` from
//!   `user-dirs.dirs` on Linux, else `~/Music`);
//! * [`system_language_is_chinese`]: the language of messages, from
//!   `LANGUAGE`, `LC_ALL`, `LC_MESSAGES`, `LANG`; on macOS the first of the
//!   languages in the system settings (an app started from the Finder has
//!   none of these variables);
//! * [`init_text_encoding`]: the legacy code page that goes with the locale
//!   ([`codepage_for_locale`]), for old GBK / Big5 / Shift-JIS playlists and
//!   tags; on macOS from the languages and the region in the settings;
//! * [`tz_offset`]: the local time zone (`localtime_r`), behind
//!   [`super::local_time`];
//! * [`show_in_folder`]: opens the file manager (`xdg-open` on the folder;
//!   `open -R` on macOS); [`open_url`]: the default browser.
//!
//! Each one is a thin wrapper around a function that takes the environment
//! as an argument, which is what the tests call.

use std::process::{Command, Stdio};

use wp_core::paths;

/// Looks up an environment variable. Unset, empty and non-Unicode values
/// are all `None`.
type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

// ---------------------------------------------------------------------------
// Music folder
// ---------------------------------------------------------------------------

/// The value of `XDG_MUSIC_DIR` in the text of a `user-dirs.dirs` file
/// (lines like `XDG_MUSIC_DIR="$HOME/Music"`; see xdg-user-dirs). The value
/// is quoted, absolute or starting with `$HOME/`, with `\` escaping the next
/// character; the last valid line wins. `None` if it is not set, or set to
/// the home directory itself (which is how a folder is switched off).
fn parse_user_dirs(text: &str, home: &str) -> Option<String> {
    let home = home.trim_end_matches('/');
    let mut found = None;
    for line in text.lines() {
        let Some(rest) = line.trim_start().strip_prefix("XDG_MUSIC_DIR") else {
            continue;
        };
        let Some(rest) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        let Some(rest) = rest.trim_start().strip_prefix('"') else {
            continue;
        };
        let (relative, rest) = match rest.strip_prefix("$HOME") {
            Some(r) if r.starts_with('/') || r.starts_with('"') => (true, r),
            Some(_) => continue,
            None if rest.starts_with('/') => (false, rest),
            None => continue,
        };
        let mut value = String::new();
        let mut closed = false;
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => {
                    closed = true;
                    break;
                }
                '\\' => value.extend(chars.next()),
                c => value.push(c),
            }
        }
        if !closed {
            continue;
        }
        let dir = if relative {
            format!("{home}{value}")
        } else {
            value
        };
        let dir = match dir.trim_end_matches('/') {
            "" => "/",
            d => d,
        };
        found = Some(dir.to_owned());
    }
    found.filter(|d| d != home)
}

/// Where the Music folder should be, without looking whether it exists:
/// `XDG_MUSIC_DIR` from `$XDG_CONFIG_HOME/user-dirs.dirs` (or
/// `~/.config/user-dirs.dirs`; not on macOS, which has no such file), else
/// `~/Music`. `read` returns a file's text.
fn music_folder_from(
    env: Env<'_>,
    read: &dyn Fn(&str) -> Option<String>,
    macos: bool,
) -> Option<String> {
    let home = env("HOME").filter(|h| h.starts_with('/'))?;
    let home = match home.trim_end_matches('/') {
        "" => "/",
        h => h,
    };
    if !macos {
        let config = env("XDG_CONFIG_HOME")
            .filter(|x| x.starts_with('/'))
            .unwrap_or_else(|| format!("{}/.config", home.trim_end_matches('/')));
        let file = format!("{}/user-dirs.dirs", config.trim_end_matches('/'));
        if let Some(dir) = read(&file).and_then(|text| parse_user_dirs(&text, home)) {
            return Some(dir);
        }
    }
    Some(format!("{}/Music", home.trim_end_matches('/')))
}

/// The user's Music folder, if it exists (the default library folder).
pub fn music_folder() -> Option<String> {
    let read = |file: &str| {
        let bytes = paths::read_file(file, 1 << 20).ok()?;
        String::from_utf8(bytes).ok()
    };
    music_folder_from(&process_env, &read, cfg!(target_os = "macos")).filter(|d| paths::is_dir(d))
}

// ---------------------------------------------------------------------------
// Locale: language and legacy code page
// ---------------------------------------------------------------------------

/// A locale name that says nothing about the user: unset, `C` or `POSIX`
/// (with or without a codeset, as in `C.UTF-8`).
fn is_c_locale(locale: &str) -> bool {
    let name = locale.split(['.', '@']).next().unwrap_or("");
    name.is_empty() || name == "C" || name == "POSIX"
}

/// The locale of messages, by the rules of gettext: `LC_ALL`, else
/// `LC_MESSAGES`, else `LANG`; and unless that is the C locale, the first
/// entry of the `LANGUAGE` priority list comes before it. Empty if nothing
/// is set.
fn messages_locale(env: Env<'_>) -> String {
    let base = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(env)
        .unwrap_or_default();
    if is_c_locale(&base) {
        return base;
    }
    env("LANGUAGE")
        .and_then(|list| {
            list.split(':')
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or(base)
}

/// The locale of character data: `LC_ALL`, else `LC_CTYPE`, else `LANG`.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn ctype_locale(env: Env<'_>) -> String {
    ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .find_map(env)
        .unwrap_or_default()
}

/// The lower-cased parts of a locale name before its codeset and modifier:
/// `zh_TW.UTF-8@x` gives `zh`, `tw`; `zh-Hant-HK` gives `zh`, `hant`, `hk`.
fn locale_parts(locale: &str) -> impl Iterator<Item = String> + '_ {
    locale
        .split(['.', '@'])
        .next()
        .unwrap_or("")
        .split(['_', '-'])
        .map(|p| p.trim().to_ascii_lowercase())
}

/// True if the locale name's language is Chinese (`zh`, `zh_CN.UTF-8`,
/// `zh-Hant-TW`, …).
pub fn locale_is_chinese(locale: &str) -> bool {
    locale_parts(locale).next().as_deref() == Some("zh")
}

/// The Windows ANSI code page a system with this locale would have, as far
/// as `wp_core::text` cares: 936 (GBK) for Simplified Chinese, 950 (Big5)
/// for Traditional Chinese (Taiwan, Hong Kong, Macau, or the `Hant` script),
/// 932 (Shift-JIS) for Japanese, 949 for Korean, 1252 for everything else.
pub fn codepage_for_locale(locale: &str) -> u32 {
    let mut parts = locale_parts(locale);
    match parts.next().as_deref() {
        Some("zh") => {
            let mut page = 936;
            for p in parts {
                match p.as_str() {
                    "hant" | "tw" | "hk" | "mo" => return 950,
                    "hans" => return 936,
                    "cn" | "sg" | "my" => page = 936,
                    _ => {}
                }
            }
            page
        }
        Some("ja") => 932,
        Some("ko") => 949,
        _ => 1252,
    }
}

/// The code page for this environment: from the locale of character data,
/// and if that names no East Asian language, from the locale of messages
/// (a Chinese desktop with `LC_CTYPE=en_US.UTF-8` still has Chinese files).
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn codepage_from(env: Env<'_>) -> u32 {
    match codepage_for_locale(&ctype_locale(env)) {
        1252 => codepage_for_locale(&messages_locale(env)),
        page => page,
    }
}

/// The code page for the settings of a Mac: the first of the user's
/// `languages` that has one of its own decides (someone who reads Chinese
/// second has Chinese files), else the `region` of a locale like `en_CN`.
#[cfg(any(target_os = "macos", test))]
fn codepage_from_settings(languages: &[String], region: &str) -> u32 {
    let own = |l: &String| Some(codepage_for_locale(l)).filter(|&p| p != 1252);
    if let Some(page) = languages.iter().find_map(own) {
        return page;
    }
    match locale_parts(region).last().as_deref() {
        Some("cn") => 936,
        Some("tw" | "hk" | "mo") => 950,
        Some("jp") => 932,
        Some("kr") => 949,
        _ => 1252,
    }
}

/// The system's message language is Chinese (resolves "Automatic").
pub fn system_language_is_chinese() -> bool {
    #[cfg(target_os = "macos")]
    if let Some(first) = super::macos::preferred_languages().first() {
        return locale_is_chinese(first);
    }
    locale_is_chinese(&messages_locale(&process_env))
}

/// The system asks for less motion. (On Linux the desktop is asked over
/// D-Bus and answers later: `Event::LessMotion`.)
pub fn less_motion() -> bool {
    #[cfg(target_os = "macos")]
    return super::macos::less_motion();
    #[cfg(not(target_os = "macos"))]
    false
}

/// Tells `wp_core::text` the legacy code page that goes with the locale, so
/// old GBK / Big5 / Shift-JIS playlists and tags decode right.
pub fn init_text_encoding() {
    #[cfg(target_os = "macos")]
    let page = codepage_from_settings(
        &super::macos::preferred_languages(),
        &super::macos::region_locale(),
    );
    #[cfg(not(target_os = "macos"))]
    let page = codepage_from(&process_env);
    wp_core::text::set_system_codepage(page);
}

// ---------------------------------------------------------------------------
// Local time
// ---------------------------------------------------------------------------

/// Seconds east of UTC in the local time zone at the instant `unix`, with
/// the zone's rules for that date (daylight saving time included). `None` if
/// the C library cannot convert the time.
pub fn tz_offset(unix: i64) -> Option<i64> {
    let t = libc::time_t::try_from(unix).ok()?;
    // SAFETY: an all-zero `tm` is a valid value (integers and a null
    // pointer).
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are to live locals; `localtime_r` writes only
    // into `tm` and is thread-safe.
    let r = unsafe { libc::localtime_r(&t, &mut tm) };
    if r.is_null() {
        return None;
    }
    // (`tm_gmtoff` is a C `long`: 32 bits on some targets.)
    #[allow(clippy::useless_conversion)]
    let off = i64::from(tm.tm_gmtoff);
    // No zone is more than a day from UTC; anything else is a broken answer.
    (-86_400..=86_400).contains(&off).then_some(off)
}

// ---------------------------------------------------------------------------
// Show in folder
// ---------------------------------------------------------------------------

/// What a path is, for [`reveal_command`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Dir,
    Missing,
}

/// The program and arguments that show `path` in the file manager.
///
/// macOS: `open -R <path>` reveals and selects it in the Finder. Elsewhere
/// `xdg-open` can only open a folder: the folder of a file, or the folder
/// itself. A path that is gone opens its folder if `parent_is_dir`, as the
/// Windows app does. `None` if there is nothing to show.
fn reveal_command(
    path: &str,
    kind: Kind,
    parent_is_dir: bool,
    macos: bool,
) -> Option<(&'static str, Vec<String>)> {
    if path.is_empty() || !path.starts_with('/') {
        return None; // never an option or a URL
    }
    let parent = || match paths::parent(path) {
        "" => "/".to_owned(),
        p => p.to_owned(),
    };
    let opener = if macos { "open" } else { "xdg-open" };
    match kind {
        Kind::Missing if parent_is_dir => Some((opener, vec![parent()])),
        Kind::Missing => None,
        _ if macos => Some(("open", vec!["-R".to_owned(), path.to_owned()])),
        Kind::Dir => Some(("xdg-open", vec![path.to_owned()])),
        Kind::File => Some(("xdg-open", vec![parent()])),
    }
}

/// Starts `program` detached from our input and output, without a shell and
/// without waiting for it. True if it started.
fn spawn_detached(program: &str, args: &[String]) -> bool {
    let child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        return false;
    };
    // Collect its exit status when it ends, so it does not stay a zombie.
    // (These helpers hand over to the file manager and exit at once.)
    let _ = std::thread::Builder::new()
        .name("wp-open".into())
        .spawn(move || {
            let _ = child.wait();
        });
    true
}

/// Opens a web page in the default browser. Only an `https://` URL is
/// handed over (anything else could name a program or a file). Does not
/// block. True if a program was started.
pub fn open_url(url: &str) -> bool {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    crate::update::is_https(url) && spawn_detached(opener, &[url.to_owned()])
}

/// Shows `path` in the file manager: selected in the Finder on macOS; on
/// Linux its folder is opened (`xdg-open` cannot select a file — the
/// `org.freedesktop.FileManager1` call that can is tried first by the D-Bus
/// shell, and this is its fallback). If the file is gone, its folder is
/// opened. Does not block. True if a program was started.
pub fn show_in_folder(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let path = paths::absolute(path);
    let kind = if paths::is_dir(&path) {
        Kind::Dir
    } else if paths::exists(&path) {
        Kind::File
    } else {
        Kind::Missing
    };
    let parent_is_dir = kind != Kind::Missing || paths::is_dir(paths::parent(&path));
    match reveal_command(&path, kind, parent_is_dir, cfg!(target_os = "macos")) {
        Some((program, args)) => spawn_detached(program, &args),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_owned())
                .filter(|v| !v.is_empty())
        }
    }

    #[test]
    fn user_dirs_file() {
        let h = "/home/u";
        let p = |text: &str| parse_user_dirs(text, h);
        assert_eq!(
            p("XDG_MUSIC_DIR=\"$HOME/Music\"\n").as_deref(),
            Some("/home/u/Music")
        );
        // The file xdg-user-dirs-update writes, localised.
        let file = "# This file is written by xdg-user-dirs-update\n\
                    # If you want to change or add directories, just edit the line\n\
                    XDG_DESKTOP_DIR=\"$HOME/桌面\"\n\
                    XDG_DOWNLOAD_DIR=\"$HOME/下载\"\n\
                    XDG_MUSIC_DIR=\"$HOME/音乐\"\n\
                    XDG_PICTURES_DIR=\"$HOME/图片\"\n";
        assert_eq!(p(file).as_deref(), Some("/home/u/音乐"));
        // Absolute, with spaces around the tokens, CRLF, trailing slash.
        assert_eq!(
            p("  XDG_MUSIC_DIR = \"/mnt/big disk/Music/\"  \r\n").as_deref(),
            Some("/mnt/big disk/Music")
        );
        // Escapes: a backslash takes the next character as it is.
        assert_eq!(
            p(r#"XDG_MUSIC_DIR="$HOME/My \"Best\" \\ \$ongs""#).as_deref(),
            Some(r#"/home/u/My "Best" \ $ongs"#)
        );
        // The last line wins; comments and other keys are not it.
        assert_eq!(
            p("XDG_MUSIC_DIR=\"$HOME/A\"\n#XDG_MUSIC_DIR=\"$HOME/C\"\nXDG_MUSIC_DIR=\"$HOME/B\"\n")
                .as_deref(),
            Some("/home/u/B")
        );
        assert_eq!(p("XDG_MUSIC_DIRS=\"$HOME/A\"\n"), None);
        assert_eq!(p("XDG_VIDEOS_DIR=\"$HOME/Videos\"\n"), None);
        // Switched off (the home directory itself): no folder, rather than
        // scanning all of home.
        assert_eq!(p("XDG_MUSIC_DIR=\"$HOME/\"\n"), None);
        assert_eq!(p("XDG_MUSIC_DIR=\"$HOME\"\n"), None);
        assert_eq!(p("XDG_MUSIC_DIR=\"/home/u\"\n"), None);
        assert_eq!(p("XDG_MUSIC_DIR=\"/home/u/\"\n"), None);
        // Malformed lines are skipped (and do not hide an earlier good one).
        for bad in [
            "XDG_MUSIC_DIR=$HOME/Music",
            "XDG_MUSIC_DIR=\"$HOME/Music",
            "XDG_MUSIC_DIR=\"Music\"",
            "XDG_MUSIC_DIR=\"~/Music\"",
            "XDG_MUSIC_DIR=\"$HOMEDIR/Music\"",
            "XDG_MUSIC_DIR=\"$USER/Music\"",
            "XDG_MUSIC_DIR \"$HOME/Music\"",
            "XDG_MUSIC_DIR=",
            "XDG_MUSIC_DIR",
            "",
        ] {
            assert_eq!(p(bad), None, "{bad}");
            let two = format!("XDG_MUSIC_DIR=\"$HOME/Good\"\n{bad}\n");
            assert_eq!(p(&two).as_deref(), Some("/home/u/Good"), "{bad}");
        }
        // The root as the music folder, and a home with a trailing slash.
        assert_eq!(p("XDG_MUSIC_DIR=\"/\"").as_deref(), Some("/"));
        assert_eq!(
            parse_user_dirs("XDG_MUSIC_DIR=\"$HOME/M\"", "/home/u/").as_deref(),
            Some("/home/u/M")
        );
    }

    #[test]
    fn music_folder_location() {
        let files = [
            (
                "/home/u/.config/user-dirs.dirs",
                "XDG_MUSIC_DIR=\"$HOME/音乐\"\n",
            ),
            ("/x/cfg/user-dirs.dirs", "XDG_MUSIC_DIR=\"/srv/music\"\n"),
            (
                "/home/off/.config/user-dirs.dirs",
                "XDG_MUSIC_DIR=\"$HOME/\"\n",
            ),
        ];
        let read = |name: &str| {
            files
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, text)| (*text).to_owned())
        };
        let at =
            |vars: &[(&str, &str)], macos: bool| music_folder_from(&env_of(vars), &read, macos);
        assert_eq!(
            at(&[("HOME", "/home/u")], false).as_deref(),
            Some("/home/u/音乐")
        );
        assert_eq!(
            at(&[("HOME", "/home/u/")], false).as_deref(),
            Some("/home/u/音乐")
        );
        // XDG_CONFIG_HOME moves the file; a relative one is ignored.
        assert_eq!(
            at(&[("HOME", "/home/u"), ("XDG_CONFIG_HOME", "/x/cfg")], false).as_deref(),
            Some("/srv/music")
        );
        assert_eq!(
            at(&[("HOME", "/home/u"), ("XDG_CONFIG_HOME", "x/cfg")], false).as_deref(),
            Some("/home/u/音乐")
        );
        // No file, or the folder switched off: ~/Music.
        assert_eq!(
            at(&[("HOME", "/home/v")], false).as_deref(),
            Some("/home/v/Music")
        );
        assert_eq!(
            at(&[("HOME", "/home/off")], false).as_deref(),
            Some("/home/off/Music")
        );
        assert_eq!(
            at(&[("HOME", "/home/u"), ("XDG_CONFIG_HOME", "/empty")], false).as_deref(),
            Some("/home/u/Music")
        );
        // macOS has no user-dirs file.
        assert_eq!(
            at(&[("HOME", "/home/u")], true).as_deref(),
            Some("/home/u/Music")
        );
        assert_eq!(
            at(&[("HOME", "/Users/u"), ("XDG_CONFIG_HOME", "/x/cfg")], true).as_deref(),
            Some("/Users/u/Music")
        );
        assert_eq!(at(&[("HOME", "/")], false).as_deref(), Some("/Music"));
        // No usable home: nothing.
        assert_eq!(at(&[], false), None);
        assert_eq!(at(&[("HOME", "")], false), None);
        assert_eq!(at(&[("HOME", "relative")], true), None);
        // The real thing does not panic, and gives a folder that exists.
        if let Some(dir) = music_folder() {
            assert!(paths::is_dir(&dir));
        }
    }

    #[test]
    fn code_page_of_a_macs_settings() {
        let page = |languages: &[&str], region| {
            let l: Vec<String> = languages.iter().map(|l| (*l).to_owned()).collect();
            codepage_from_settings(&l, region)
        };
        assert_eq!(page(&["zh-Hans-CN", "en-CN"], "zh_CN"), 936);
        assert_eq!(page(&["en-CN", "zh-Hans-CN"], "en_CN"), 936);
        assert_eq!(page(&["en-GB", "zh-Hant-HK"], "en_GB"), 950);
        assert_eq!(page(&["ja-JP"], "ja_JP"), 932);
        assert_eq!(page(&["en-US"], "en_US"), 1252);
        // The region alone.
        assert_eq!(page(&["en-CN"], "en_CN"), 936);
        assert_eq!(page(&["en-TW"], "en_TW@calendar=roc"), 950);
        assert_eq!(page(&["fr-FR"], "fr_JP"), 932);
        assert_eq!(page(&["en"], "en_KR"), 949);
        assert_eq!(page(&[], ""), 1252);
    }

    /// The Mac app offers to open what the player can play there, and no
    /// more.
    #[test]
    fn the_mac_apps_document_types() {
        let plist = include_str!("../../../../packaging/macos/Info.plist");
        let (_, types) = plist.split_once("CFBundleDocumentTypes").unwrap();
        let mut found: Vec<&str> = Vec::new();
        for list in types.split("CFBundleTypeExtensions").skip(1) {
            let list = list.split("</array>").next().unwrap();
            found.extend(
                (list.split("<string>").skip(1)).filter_map(|s| s.split("</string>").next()),
            );
        }
        let mut wanted: Vec<&str> = wp_core::formats::AUDIO_EXTENSIONS
            .iter()
            .map(|e| &e[1..])
            // (Decoded by Windows only.)
            .filter(|e| !["ac3", "opus", "wma"].contains(e))
            .collect();
        wanted.extend(["m3u", "m3u8", "cue"]);
        assert_eq!(found, wanted);
    }

    #[test]
    fn message_language() {
        let lang = |vars: &[(&str, &str)]| messages_locale(&env_of(vars));
        let chinese = |vars: &[(&str, &str)]| locale_is_chinese(&lang(vars));
        assert_eq!(lang(&[]), "");
        assert!(!chinese(&[]));
        assert!(chinese(&[("LANG", "zh_CN.UTF-8")]));
        assert!(chinese(&[("LANG", "zh_TW.Big5")]));
        assert!(!chinese(&[("LANG", "en_US.UTF-8")]));
        // LC_ALL over LC_MESSAGES over LANG.
        assert!(chinese(&[
            ("LANG", "en_US.UTF-8"),
            ("LC_MESSAGES", "zh_CN")
        ]));
        assert!(!chinese(&[
            ("LANG", "zh_CN.UTF-8"),
            ("LC_MESSAGES", "en_GB.UTF-8")
        ]));
        assert!(!chinese(&[
            ("LC_ALL", "ja_JP.UTF-8"),
            ("LC_MESSAGES", "zh_CN"),
            ("LANG", "zh_CN")
        ]));
        assert!(chinese(&[("LC_ALL", "zh_HK"), ("LANG", "en_US")]));
        // An empty variable counts as unset.
        assert!(chinese(&[("LC_ALL", ""), ("LANG", "zh_SG.UTF-8")]));
        // Other categories do not decide the language of messages.
        assert!(!chinese(&[("LC_CTYPE", "zh_CN.UTF-8"), ("LANG", "en_US")]));
        // LANGUAGE (a priority list) comes first...
        assert!(chinese(&[
            ("LANG", "en_US.UTF-8"),
            ("LANGUAGE", "zh_CN:en")
        ]));
        assert!(!chinese(&[("LANG", "zh_CN.UTF-8"), ("LANGUAGE", "en:zh")]));
        assert!(chinese(&[("LC_ALL", "de_DE"), ("LANGUAGE", ":zh_TW:de")]));
        assert_eq!(lang(&[("LANG", "de_DE"), ("LANGUAGE", "::")]), "de_DE");
        // ...but not in the C locale, as gettext has it.
        for c in ["C", "POSIX", "C.UTF-8"] {
            assert!(!chinese(&[("LANG", c), ("LANGUAGE", "zh_CN")]), "{c}");
        }
        assert!(!chinese(&[("LANGUAGE", "zh_CN")]));
        assert!(!chinese(&[
            ("LC_ALL", "C"),
            ("LANG", "zh_CN.UTF-8"),
            ("LANGUAGE", "zh_CN")
        ]));

        for (name, yes) in [
            ("zh", true),
            ("zh_CN", true),
            ("ZH_cn.utf8", true),
            ("zh-Hans-CN", true),
            ("zh_TW.UTF-8@stroke", true),
            ("zh.UTF-8", true),
            ("zh@pinyin", true),
            ("zha_CN", false), // Zhuang
            ("zu_ZA", false),
            ("en_US", false),
            ("ja_JP", false),
            ("C", false),
            ("", false),
            ("_zh", false),
            (".zh", false),
        ] {
            assert_eq!(locale_is_chinese(name), yes, "{name}");
        }
        let _ = system_language_is_chinese(); // whatever this machine says
    }

    #[test]
    fn code_pages() {
        for (name, page) in [
            ("zh_CN.UTF-8", 936),
            ("zh_CN", 936),
            ("zh_CN.GB18030", 936),
            ("zh_SG.UTF-8", 936),
            ("zh", 936),
            ("zh.UTF-8", 936),
            ("zh-Hans", 936),
            ("zh_Hans_HK", 936),
            ("zh_TW.UTF-8", 950),
            ("zh_TW.Big5", 950),
            ("zh_HK.UTF-8", 950),
            ("zh_HK.big5hkscs", 950),
            ("zh_MO", 950),
            ("zh-Hant", 950),
            ("zh_Hant_CN", 950),
            ("zh-TW", 950),
            ("ZH_tw", 950),
            ("ja_JP.UTF-8", 932),
            ("ja_JP.eucJP", 932),
            ("ja", 932),
            ("ko_KR.UTF-8", 949),
            ("ko", 949),
            ("en_US.UTF-8", 1252),
            ("de_DE@euro", 1252),
            ("ru_RU.KOI8-R", 1252),
            ("C", 1252),
            ("POSIX", 1252),
            ("C.UTF-8", 1252),
            ("", 1252),
            ("jam_JM", 1252),
            ("kok_IN", 1252),
            ("tw", 1252),
            ("en_TW", 1252),
            ("..", 1252),
            ("@@", 1252),
            ("__", 1252),
        ] {
            assert_eq!(codepage_for_locale(name), page, "{name}");
        }
        let page = |vars: &[(&str, &str)]| codepage_from(&env_of(vars));
        assert_eq!(page(&[]), 1252);
        assert_eq!(page(&[("LANG", "zh_CN.UTF-8")]), 936);
        assert_eq!(page(&[("LANG", "ja_JP.UTF-8")]), 932);
        // LC_ALL over LC_CTYPE over LANG.
        assert_eq!(page(&[("LANG", "en_US"), ("LC_CTYPE", "zh_TW.UTF-8")]), 950);
        assert_eq!(page(&[("LANG", "zh_CN"), ("LC_CTYPE", "ko_KR")]), 949);
        assert_eq!(
            page(&[
                ("LC_ALL", "ja_JP"),
                ("LC_CTYPE", "zh_TW"),
                ("LANG", "zh_CN")
            ]),
            932
        );
        // A Western character locale with Chinese messages: still Chinese
        // files.
        assert_eq!(
            page(&[("LANG", "en_US.UTF-8"), ("LC_MESSAGES", "zh_CN.UTF-8")]),
            936
        );
        assert_eq!(
            page(&[("LANG", "en_US.UTF-8"), ("LANGUAGE", "zh_TW:en")]),
            950
        );
        assert_eq!(page(&[("LC_ALL", "C"), ("LANGUAGE", "zh_TW")]), 1252);
        assert_eq!(
            page(&[("LC_ALL", "en_US.UTF-8"), ("LC_MESSAGES", "zh_CN")]),
            1252
        );
    }

    /// The offsets, one per line, for the times in `WP_TEST_TZ_TIMES`: what
    /// the test below runs in a child process with `TZ` set (changing `TZ`
    /// in a process with other threads is not safe).
    fn print_offsets(times: &str) {
        for t in times.split(',') {
            let t: i64 = t.parse().unwrap();
            let l = super::super::local_time(t);
            println!(
                "WPTZ {t} {:?} {} {} {} {} {}",
                tz_offset(t),
                l.year,
                l.month,
                l.day,
                l.hour,
                l.minute
            );
        }
    }

    /// `(offset, year, month, day, hour, minute)` per time, in zone `tz`.
    fn in_zone(tz: &str, times: &[i64]) -> Vec<(String, [i64; 5])> {
        let name = module_path!()
            .split_once("::")
            .map(|(_, m)| format!("{m}::local_time_follows_the_time_zone"))
            .unwrap();
        let list: Vec<String> = times.iter().map(i64::to_string).collect();
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--nocapture", "--test-threads=1"])
            .env("TZ", tz)
            .env("WP_TEST_TZ_TIMES", list.join(","))
            .output()
            .unwrap();
        assert!(out.status.success(), "{tz}: {out:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        let rows: Vec<(String, [i64; 5])> = text
            .lines()
            .filter_map(|l| l.split_once("WPTZ "))
            .map(|(_, l)| {
                let f: Vec<&str> = l.split(' ').collect();
                let n = |i: usize| f[i].parse::<i64>().unwrap();
                (f[1].to_owned(), [n(2), n(3), n(4), n(5), n(6)])
            })
            .collect();
        assert_eq!(rows.len(), times.len(), "{tz}: {text}");
        rows
    }

    #[test]
    fn local_time_follows_the_time_zone() {
        if let Ok(times) = std::env::var("WP_TEST_TZ_TIMES") {
            print_offsets(&times);
            return;
        }
        // POSIX zone strings, which need no zone files. (In them the sign is
        // reversed: "CST-8" is eight hours east of Greenwich.)
        let winter = 1_766_246_100; // 2025-12-20 15:55 UTC
        let summer = 1_751_371_200; // 2025-07-01 12:00 UTC
        let row = |off: i64, date: [i64; 5]| (format!("Some({off})"), date);

        assert_eq!(
            in_zone("UTC0", &[winter, summer, 0]),
            [
                row(0, [2025, 12, 20, 15, 55]),
                row(0, [2025, 7, 1, 12, 0]),
                row(0, [1970, 1, 1, 0, 0]),
            ]
        );
        // East: the History day changes at local midnight (16:00 UTC).
        assert_eq!(
            in_zone("CST-8", &[winter, winter + 300, summer]),
            [
                row(28_800, [2025, 12, 20, 23, 55]),
                row(28_800, [2025, 12, 21, 0, 0]),
                row(28_800, [2025, 7, 1, 20, 0]),
            ]
        );
        // West, with daylight saving time by the date asked about, not by
        // today's.
        assert_eq!(
            in_zone("EST5EDT,M3.2.0,M11.1.0", &[winter, summer]),
            [
                row(-18_000, [2025, 12, 20, 10, 55]),
                row(-14_400, [2025, 7, 1, 8, 0]),
            ]
        );
        // The southern hemisphere has it the other way round.
        assert_eq!(
            in_zone("AEST-10AEDT,M10.1.0,M4.1.0/3", &[winter, summer]),
            [
                row(39_600, [2025, 12, 21, 2, 55]),
                row(36_000, [2025, 7, 1, 22, 0]),
            ]
        );
        // Offsets with minutes.
        assert_eq!(
            in_zone("NPT-5:45", &[winter]),
            [row(20_700, [2025, 12, 20, 21, 40])]
        );
        assert_eq!(
            in_zone("NST3:30", &[winter]),
            [row(-12_600, [2025, 12, 20, 12, 25])]
        );
    }

    #[test]
    fn local_time_here() {
        // Whatever zone the tests run in: at most 14 hours from UTC, and
        // local_time agrees with it.
        for t in [0, 951_782_400, 1_766_246_100, 1_751_371_200, 4_102_444_800] {
            let off = tz_offset(t).expect("a time zone");
            assert!(off.abs() <= 14 * 3600, "{t}: {off}");
            assert_eq!(
                super::super::local_time(t),
                super::super::civil_time(t, off)
            );
        }
        // Times no calendar reaches: no panic (UTC is the fallback).
        for t in [i64::MIN, i64::MIN / 4, i64::MAX / 4, i64::MAX] {
            let _ = tz_offset(t);
        }
    }

    #[test]
    fn show_in_folder_commands() {
        let cmd = |path: &str, kind, parent_ok, macos| {
            reveal_command(path, kind, parent_ok, macos)
                .map(|(program, args)| format!("{program} {}", args.join("|")))
        };
        // Linux: the folder of a file; a folder itself.
        assert_eq!(
            cmd("/m/专辑 one/01 - a b.flac", Kind::File, true, false).as_deref(),
            Some("xdg-open /m/专辑 one")
        );
        assert_eq!(
            cmd("/m/Music", Kind::Dir, true, false).as_deref(),
            Some("xdg-open /m/Music")
        );
        assert_eq!(
            cmd("/song.mp3", Kind::File, true, false).as_deref(),
            Some("xdg-open /")
        );
        assert_eq!(
            cmd("/", Kind::Dir, true, false).as_deref(),
            Some("xdg-open /")
        );
        // macOS: the item is selected in the Finder.
        assert_eq!(
            cmd("/Users/u/Music/a b.mp3", Kind::File, true, true).as_deref(),
            Some("open -R|/Users/u/Music/a b.mp3")
        );
        assert_eq!(
            cmd("/Users/u/Music", Kind::Dir, true, true).as_deref(),
            Some("open -R|/Users/u/Music")
        );
        // The file is gone: its folder, if that is still there.
        assert_eq!(
            cmd("/m/gone.mp3", Kind::Missing, true, false).as_deref(),
            Some("xdg-open /m")
        );
        assert_eq!(
            cmd("/m/gone.mp3", Kind::Missing, true, true).as_deref(),
            Some("open /m")
        );
        assert_eq!(cmd("/m/x/gone.mp3", Kind::Missing, false, false), None);
        assert_eq!(cmd("/m/x/gone.mp3", Kind::Missing, false, true), None);
        // Nothing that could be read as an option, a URL or a relative
        // path is ever handed over; one argument per path, no shell.
        for bad in ["", "-R", "--help", "relative/a.mp3", "https://x/y", "~/a"] {
            for kind in [Kind::File, Kind::Dir, Kind::Missing] {
                assert_eq!(cmd(bad, kind, true, false), None, "{bad}");
                assert_eq!(cmd(bad, kind, true, true), None, "{bad}");
            }
        }
        let odd = "/m/$(touch x); `y` 'z' \"w\" & *.mp3";
        let (_, args) = reveal_command(odd, Kind::File, true, true).unwrap();
        assert_eq!(args, ["-R", odd]);
        // Nothing to show: nothing is started.
        assert!(!show_in_folder(""));
        assert!(!show_in_folder(
            "/wp-test-no-such-dir-5f3a/nor-this/file.mp3"
        ));
    }

    #[test]
    fn helper_programs_do_not_block() {
        // A program that is not there: false, at once.
        assert!(!spawn_detached("/wp-test-no-such-program-5f3a", &[]));
        // One that runs for a while: we do not wait for it.
        let start = std::time::Instant::now();
        assert!(spawn_detached("sleep", &["2".to_owned()]));
        assert!(start.elapsed() < std::time::Duration::from_millis(1500));
    }
}
