//! Updates: is a newer WinPlayer out, and, on a click, putting it in place.
//!
//! The address of a small text file is given at **build time** in the
//! `WP_UPDATE_URL` environment variable (an `https://` URL). A build without
//! it has no update check at all: no request is ever made and the menu item
//! is hidden ([`build_url`] is `None`). Nothing else in the program names a
//! host, and the request carries nothing but the user agent
//! `WinPlayer/<version>`.
//!
//! The file is line-based `key=value` text of at most [`MAX_BYTES`]:
//!
//! ```text
//! version=2.1.0
//! url=https://example.org/winplayer        (optional: the download page)
//! notes=Faster start-up                    (optional: one line)
//! windows.url=https://example.org/WinPlayer.exe    (optional, as the next
//! windows.sha256=64 hexadecimal digits              two: a package)
//! windows.size=4500000
//! ```
//!
//! with the same three lines for `linux` (the `.tar.gz`) and `appimage`.
//! Unknown keys are ignored, so older versions read it too.
//!
//! [`package`] decides whether this copy of the program can be replaced and
//! by what, `install` does it on a worker thread, and `restart` hands over to
//! the new version and takes back what does not start. See
//! `docs/ARCHITECTURE.md`, "Updating in one click".
//!
//! What is in this file is portable and pure except [`winhttp`] (Windows): the
//! controller ([`crate::app::App`]) decides when to ask (at each start,
//! then once per [`CHECK_INTERVAL`] seconds, on a worker thread, through a [`Fetcher`])
//! and what to show. Any error of the check means "no update": nothing is
//! reported.

use std::cmp::Ordering;

pub mod install;
pub mod package;
pub mod restart;
pub mod sha256;
#[cfg(target_os = "linux")]
mod unpack;

pub use package::{Kind, Package, Place};

/// The address compiled in (`WP_UPDATE_URL` at build time), unchecked.
const BUILD_URL: Option<&str> = option_env!("WP_UPDATE_URL");

/// Seconds between two checks while the app stays open.
pub const CHECK_INTERVAL: i64 = 24 * 60 * 60;
/// The largest version file accepted.
pub const MAX_BYTES: usize = 4096;
/// Longest version text accepted (characters).
const MAX_VERSION_CHARS: usize = 32;
/// Longest note kept (characters).
const MAX_NOTE_CHARS: usize = 200;

/// The update address this exe was built with, if it is a usable
/// `https://` URL. `None` = the feature is off.
pub fn build_url() -> Option<&'static str> {
    BUILD_URL.map(str::trim).filter(|u| is_https(u))
}

/// The user agent of the request: `WinPlayer/<version>`.
pub fn user_agent(version: &str) -> String {
    format!("WinPlayer/{version}")
}

/// `url` is an `https://` URL with a host and no spaces or control
/// characters (the only kind that is fetched or opened in the browser).
pub fn is_https(url: &str) -> bool {
    split_https_url(url).is_some()
}

/// The parts of an `https://host[:port]/path` URL: host, port (443 by
/// default) and the path with its query (at least `/`). `None` for anything
/// else, including a URL with a user name or password in it.
pub fn split_https_url(url: &str) -> Option<(&str, u16, &str)> {
    const SCHEME: &str = "https://";
    if url.len() <= SCHEME.len()
        || !url.is_char_boundary(SCHEME.len())
        || !url[..SCHEME.len()].eq_ignore_ascii_case(SCHEME)
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let rest = &url[SCHEME.len()..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (host, port) = match authority.rsplit_once(':') {
        // An IPv6 literal ends with ']': its colons are not a port.
        Some((h, p)) if !p.contains(']') => (h, p.parse::<u16>().ok().filter(|p| *p != 0)?),
        _ => (authority, 443),
    };
    if host.is_empty() {
        return None;
    }
    // The fragment is not sent; a query without a path gets one.
    let path = path.split('#').next().unwrap_or("");
    Some((host, port, path))
}

/// A dotted version as numbers: `2.10.0` → `[2, 10, 0]`. A leading `v` /
/// `V` is allowed; anything else that is not digits and dots is not a
/// version.
pub fn parse_version(s: &str) -> Option<Vec<u64>> {
    let s = s.trim();
    let s = s.strip_prefix(['v', 'V']).unwrap_or(s);
    if s.is_empty() || s.chars().count() > MAX_VERSION_CHARS {
        return None;
    }
    s.split('.')
        .map(|part| {
            if part.is_empty() || part.len() > 9 || !part.bytes().all(|b| b.is_ascii_digit()) {
                None
            } else {
                part.parse::<u64>().ok()
            }
        })
        .collect()
}

/// Compares two versions number by number; a missing part counts as 0
/// (`2.1` = `2.1.0`). `None` if either is not a version.
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    let (a, b) = (parse_version(a)?, parse_version(b)?);
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (
            a.get(i).copied().unwrap_or(0),
            b.get(i).copied().unwrap_or(0),
        );
        if x != y {
            return Some(x.cmp(&y));
        }
    }
    Some(Ordering::Equal)
}

/// `candidate` is a version later than `current`. False when either cannot
/// be read: garbage never announces an update.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    compare(candidate, current) == Some(Ordering::Greater)
}

/// What the version file says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// The newest version, without a leading `v` (`2.1.0`).
    pub version: String,
    /// The download page, only if it is an `https://` URL.
    pub url: Option<String>,
    /// One line about the release.
    pub notes: Option<String>,
    /// The packages it describes completely.
    packages: Vec<(Kind, Package)>,
}

impl Manifest {
    /// The package of this kind, if it is on the host the file itself is
    /// asked from (`site`).
    pub fn package(&self, kind: Kind, site: &str) -> Option<&Package> {
        self.packages
            .iter()
            .find(|(k, p)| *k == kind && package::same_host(&p.url, site))
            .map(|(_, p)| p)
    }
}

/// Reads the version file. `None` when it is too large, not UTF-8 or has
/// no valid `version=` line. Unknown keys, blank lines and `#` comments are
/// ignored; the first occurrence of a key wins.
pub fn parse_manifest(bytes: &[u8]) -> Option<Manifest> {
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (mut version, mut url, mut notes) = (None, None, None);
    let mut packages = Kind::ALL.map(|k| (k, package::Lines::default()));
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "version" if version.is_none() => {
                parse_version(value)?;
                let v = value.strip_prefix(['v', 'V']).unwrap_or(value);
                version = Some(v.to_owned());
            }
            "url" if url.is_none() => url = Some(value).filter(|u| is_https(u)),
            "notes" if notes.is_none() => {
                let n: String = value
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(MAX_NOTE_CHARS)
                    .collect();
                notes = Some(n).filter(|n| !n.is_empty());
            }
            key => {
                if let Some((kind, key)) = key.split_once('.') {
                    let of = packages.iter_mut().find(|(k, _)| k.name() == kind);
                    if let Some((_, lines)) = of {
                        lines.add(key, value);
                    }
                }
            }
        }
    }
    Some(Manifest {
        version: version?,
        url: url.map(str::to_owned),
        notes,
        packages: packages
            .into_iter()
            .filter_map(|(k, lines)| Some((k, lines.package()?)))
            .collect(),
    })
}

/// A check is due: none was made yet, the last one is at least
/// [`CHECK_INTERVAL`] old, or the clock went backwards past it.
pub fn due(last: Option<i64>, now: i64) -> bool {
    match last {
        None => true,
        Some(last) => now < last || now - last >= CHECK_INTERVAL,
    }
}

/// Seconds until the next check is due (0 = now).
pub fn seconds_until_due(last: Option<i64>, now: i64) -> i64 {
    match last {
        Some(last) if !due(Some(last), now) => (last + CHECK_INTERVAL - now).max(0),
        _ => 0,
    }
}

/// Downloads the version file. Called on a worker thread; must give up by
/// itself (timeouts) and return `None` on any error.
pub trait Fetcher: Send + Sync {
    /// The body of `url` (an `https://` URL), at most [`MAX_BYTES`] long.
    fn fetch(&self, url: &str) -> Option<Vec<u8>>;

    /// Gives the body of `url` to `take` piece by piece, for a package. Only
    /// `https`, also after a redirect. False if it did not come to its end,
    /// or `take` answered false (which ends it).
    fn download(&self, url: &str, take: &mut dyn FnMut(&[u8]) -> bool) -> bool {
        let _ = (url, take);
        false
    }
}

/// Why an update did not happen. Whatever it was, the version that runs is
/// still there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// No connection, or it was lost.
    Connection,
    /// The version file has no package for this program (any more).
    NotReady,
    /// Another size, hash or format than announced.
    Damaged,
    /// The disk is full.
    DiskFull,
    /// The files could not be written or exchanged.
    NoAccess,
    /// The new version does not run here.
    WontStart,
}

/// How far an update is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Step {
    /// Not begun.
    #[default]
    Offer,
    /// Being downloaded and checked: so many percent.
    Downloading(u8),
    /// It is in place; the program restarts.
    Restarting,
    /// It did not work.
    Failed(Failure),
    /// The user asked whether there is one; no answer yet.
    Checking,
    /// There is none: this is the newest version.
    Latest,
    /// Nobody answered that question.
    NoAnswer,
}

/// The download through WinHTTP (ships with Windows; no extra dependency).
#[cfg(windows)]
pub mod winhttp {
    use std::ffi::c_void;

    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
        WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
        WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
        WINHTTP_DISABLE_AUTHENTICATION, WINHTTP_DISABLE_COOKIES, WINHTTP_FLAG_SECURE,
        WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_OPTION_REDIRECT_POLICY,
        WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_STATUS_CODE,
    };

    use super::{split_https_url, Fetcher, MAX_BYTES};

    /// Every step (resolve, connect, send, receive) gives up after this.
    const TIMEOUT_MS: i32 = 5000;
    /// The same for a package, which nobody waits for in vain: it can be
    /// cancelled.
    const DOWNLOAD_TIMEOUT_MS: i32 = 20_000;

    /// Closes a WinHTTP handle when dropped.
    struct Handle(*mut c_void);

    impl Handle {
        fn new(h: *mut c_void) -> Option<Handle> {
            (!h.is_null()).then_some(Handle(h))
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: a handle WinHTTP gave us, closed once.
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }

    /// HTTPS GET with 5 s timeouts, no cookies, no credentials, and no
    /// redirect from https to http.
    #[derive(Debug, Clone)]
    pub struct WinHttpFetcher {
        user_agent: String,
    }

    impl WinHttpFetcher {
        /// A fetcher that identifies itself as `user_agent` and nothing
        /// else.
        pub fn new(user_agent: String) -> WinHttpFetcher {
            WinHttpFetcher { user_agent }
        }
    }

    impl Fetcher for WinHttpFetcher {
        fn fetch(&self, url: &str) -> Option<Vec<u8>> {
            let mut body = Vec::new();
            // One byte more than allowed is read, to notice a file that is
            // too large without reading it all.
            self.get(url, TIMEOUT_MS, &mut [0; MAX_BYTES + 1], &mut |piece| {
                body.extend_from_slice(piece);
                body.len() <= MAX_BYTES
            })?;
            Some(body)
        }

        fn download(&self, url: &str, take: &mut dyn FnMut(&[u8]) -> bool) -> bool {
            let mut buffer = vec![0; 64 << 10];
            self.get(url, DOWNLOAD_TIMEOUT_MS, &mut buffer, take)
                .is_some()
        }
    }

    impl WinHttpFetcher {
        /// The body, given to `take` as it comes. `None` if it did not come
        /// to its end.
        fn get(
            &self,
            url: &str,
            timeout: i32,
            buffer: &mut [u8],
            take: &mut dyn FnMut(&[u8]) -> bool,
        ) -> Option<()> {
            let (host, port, path) = split_https_url(url)?;
            let agent = HSTRING::from(self.user_agent.as_str());
            let host = HSTRING::from(host);
            let path = HSTRING::from(if path.is_empty() { "/" } else { path });
            // SAFETY: synchronous WinHTTP calls on handles owned here (closed
            // by `Handle`); every string outlives the call it is passed to
            // and every out-pointer is a live local of the stated size.
            unsafe {
                let session = Handle::new(WinHttpOpen(
                    &agent,
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    0,
                ))
                .or_else(|| {
                    Handle::new(WinHttpOpen(
                        &agent,
                        WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                        PCWSTR::null(),
                        PCWSTR::null(),
                        0,
                    ))
                })?;
                WinHttpSetTimeouts(session.0, timeout, timeout, timeout, timeout).ok()?;
                let connect = Handle::new(WinHttpConnect(session.0, &host, port, 0))?;
                let request = Handle::new(WinHttpOpenRequest(
                    connect.0,
                    w!("GET"),
                    &path,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    std::ptr::null(),
                    WINHTTP_FLAG_SECURE,
                ))?;
                let policy = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP.to_ne_bytes();
                WinHttpSetOption(
                    Some(request.0 as *const c_void),
                    WINHTTP_OPTION_REDIRECT_POLICY,
                    Some(&policy),
                )
                .ok()?;
                let off = (WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION).to_ne_bytes();
                WinHttpSetOption(
                    Some(request.0 as *const c_void),
                    WINHTTP_OPTION_DISABLE_FEATURE,
                    Some(&off),
                )
                .ok()?;
                WinHttpSendRequest(request.0, None, None, 0, 0, 0).ok()?;
                WinHttpReceiveResponse(request.0, std::ptr::null_mut()).ok()?;
                let mut status = 0u32;
                let mut len = std::mem::size_of::<u32>() as u32;
                WinHttpQueryHeaders(
                    request.0,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    PCWSTR::null(),
                    Some(std::ptr::from_mut(&mut status).cast()),
                    &mut len,
                    std::ptr::null_mut(),
                )
                .ok()?;
                if status != 200 {
                    return None;
                }
                loop {
                    let mut got = 0u32;
                    WinHttpReadData(
                        request.0,
                        buffer.as_mut_ptr().cast(),
                        buffer.len() as u32,
                        &mut got,
                    )
                    .ok()?;
                    if got == 0 {
                        return Some(());
                    }
                    if !take(&buffer[..got as usize]) {
                        return None;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_number_by_number() {
        assert!(is_newer("2.10.0", "2.9.9"));
        assert!(!is_newer("2.9.9", "2.10.0"));
        assert!(is_newer("2.0.1", "2.0.0"));
        assert!(is_newer("3", "2.99.99"));
        assert!(is_newer("10.0", "9.9.9"));
        assert!(!is_newer("2.0.0", "2.0.0"));
        // Shorter and longer forms: missing parts are 0.
        assert_eq!(compare("2.1", "2.1.0"), Some(Ordering::Equal));
        assert_eq!(compare("2", "2.0.0.0"), Some(Ordering::Equal));
        assert!(is_newer("2.0.0.1", "2.0.0"));
        assert!(is_newer("2.1", "2.0.9"));
        assert!(!is_newer("2", "2.0.1"));
        // A leading v, spaces, leading zeros.
        assert!(is_newer("v2.1.0", "2.0.0"));
        assert!(is_newer(" V2.1 ", "v2.0.5"));
        assert_eq!(compare("2.01.0", "2.1"), Some(Ordering::Equal));
        assert_eq!(parse_version("v2.10.0"), Some(vec![2, 10, 0]));
    }

    #[test]
    fn garbage_is_never_an_update() {
        for bad in [
            "",
            " ",
            "v",
            "latest",
            "2.x",
            "2..1",
            ".2",
            "2.",
            "2.1-beta",
            "2.1.0 final",
            "-1",
            "+3",
            "２.１",
            "1e9",
            "99999999999999999999",
            "1.2.3.4.5.6.7.8.9.10.11.12.13.14.15.16.17",
            "<html>",
        ] {
            assert_eq!(parse_version(bad), None, "{bad:?}");
            assert!(!is_newer(bad, "2.0.0"), "{bad:?}");
            assert!(!is_newer("9.9.9", bad), "{bad:?}");
        }
    }

    #[test]
    fn manifest_lines() {
        let m = parse_manifest(
            b"# WinPlayer\r\nversion = v2.1.0\r\nurl=https://example.org/get?x=1\r\n\
              notes=Faster start-up\r\nother=ignored\r\nnot a pair\r\n",
        )
        .unwrap();
        assert_eq!(m.version, "2.1.0");
        assert_eq!(m.url.as_deref(), Some("https://example.org/get?x=1"));
        assert_eq!(m.notes.as_deref(), Some("Faster start-up"));
        // Only the version is required; a BOM is fine.
        let m = parse_manifest("\u{feff}version=3".as_bytes()).unwrap();
        assert_eq!((m.version.as_str(), m.url, m.notes), ("3", None, None));
        // The first of a repeated key wins.
        let m = parse_manifest(b"version=2.1\nversion=9.9\n").unwrap();
        assert_eq!(m.version, "2.1");
        // A download page that is not https is dropped, not opened.
        for bad in [
            "http://example.org/",
            "file:///C:/x.exe",
            "javascript:alert(1)",
            "https://",
            "https://user@example.org/",
            "example.org",
        ] {
            let m = parse_manifest(format!("version=2.1\nurl={bad}\n").as_bytes()).unwrap();
            assert_eq!(m.url, None, "{bad}");
        }
        // Notes: one line, no control characters, bounded.
        let long = format!("version=2.1\nnotes=a\u{7}b{}\n", "x".repeat(400));
        let m = parse_manifest(long.as_bytes()).unwrap();
        let n = m.notes.unwrap();
        assert!(n.starts_with("abx") && n.chars().count() == 200, "{n}");
    }

    #[test]
    fn packages_in_the_version_file() {
        let site = "https://example.org/version.txt";
        let hash = "0123456789abcdef".repeat(4);
        let text = format!(
            "version=2.2.0\nurl=https://example.org/get\n\
             windows.url=https://example.org/dl/WinPlayer.exe\n\
             windows.sha256={hash}\nwindows.size=4500000\n\
             linux.file=WinPlayer-linux-x86_64.tar.gz\n\
             linux.sha256={hash}\nlinux.size=5000000\n\
             appimage.url=https://elsewhere.example.net/WinPlayer.AppImage\n\
             appimage.sha256={hash}\nappimage.size=1\n\
             macos.url=https://example.org/x\nwindows.new.key=1\n"
        );
        let m = parse_manifest(text.as_bytes()).unwrap();
        assert_eq!(m.version, "2.2.0");
        assert_eq!(m.url.as_deref(), Some("https://example.org/get"));
        let p = m.package(Kind::Windows, site).unwrap();
        assert_eq!(p.url, "https://example.org/dl/WinPlayer.exe");
        assert_eq!((p.size, p.sha256[1]), (4_500_000, 0x23));
        // Not (yet) given an address; on another host.
        assert_eq!(m.package(Kind::Linux, site), None);
        assert_eq!(m.package(Kind::AppImage, site), None);
        // A file without packages is as good as ever.
        let m = parse_manifest(b"version=2.2\n").unwrap();
        assert_eq!(m.package(Kind::Windows, site), None);
    }

    #[test]
    fn malformed_manifests_are_rejected() {
        for bad in [
            &b""[..],
            b"\n\n",
            b"hello",
            b"version=\n",
            b"version=latest\n",
            b"Version=2.1\n",
            b"url=https://example.org/\n",
            b"<!DOCTYPE html><html><body>404</body></html>",
            b"version=2.1\xff\n",
            // A bad first version is not rescued by a later one.
            b"version=x\nversion=2.1\n",
        ] {
            assert_eq!(
                parse_manifest(bad),
                None,
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
        let mut big = b"version=2.1\n".to_vec();
        big.resize(MAX_BYTES, b'#');
        assert!(parse_manifest(&big).is_some());
        big.push(b'#');
        assert_eq!(parse_manifest(&big), None);
    }

    #[test]
    fn at_most_one_check_a_day() {
        let now = 1_800_000_000;
        assert!(due(None, now));
        assert!(!due(Some(now), now));
        assert!(!due(Some(now - 60), now));
        assert!(!due(Some(now - CHECK_INTERVAL + 1), now));
        assert!(due(Some(now - CHECK_INTERVAL), now));
        assert!(due(Some(now - 10 * CHECK_INTERVAL), now));
        // The clock was set back: do not wait for years.
        assert!(due(Some(now + 1), now));
        assert_eq!(seconds_until_due(None, now), 0);
        assert_eq!(seconds_until_due(Some(now - 60), now), CHECK_INTERVAL - 60);
        assert_eq!(seconds_until_due(Some(now - CHECK_INTERVAL), now), 0);
        assert_eq!(seconds_until_due(Some(now + 5), now), 0);
    }

    #[test]
    fn https_urls_only() {
        assert_eq!(
            split_https_url("https://example.org/a/version.txt"),
            Some(("example.org", 443, "/a/version.txt"))
        );
        assert_eq!(
            split_https_url("HTTPS://example.org:8443/v.txt?x=1#top"),
            Some(("example.org", 8443, "/v.txt?x=1"))
        );
        assert_eq!(
            split_https_url("https://example.org"),
            Some(("example.org", 443, ""))
        );
        assert_eq!(
            split_https_url("https://[::1]/v"),
            Some(("[::1]", 443, "/v"))
        );
        for bad in [
            "",
            "https://",
            "https:///path",
            "http://example.org/",
            "ftp://example.org/",
            "https://example.org/a b",
            "https://example.org/\n",
            "https://user:pw@example.org/",
            "https://example.org:0/",
            "https://example.org:99999/",
            "https://example.org:x/",
            "https://:443/",
            " https://example.org/",
            "héttps://example.org/",
        ] {
            assert_eq!(split_https_url(bad), None, "{bad:?}");
            assert!(!is_https(bad));
        }
        assert_eq!(user_agent("2.0.0"), "WinPlayer/2.0.0");
        // The build address is used only if it is https.
        if let Some(u) = build_url() {
            assert!(is_https(u));
        }
    }
}
