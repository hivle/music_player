//! The update check's download off Windows: a `curl` process (no HTTP or
//! TLS code is linked into the app). The counterpart of
//! `update::winhttp::WinHttpFetcher`, with the same rules: `https` only
//! (also across redirects), no cookies or credentials, timeouts, at most
//! [`MAX_BYTES`] (a package: the size it was announced with), the user agent
//! `WinPlayer/<version>` and nothing else, and any failure (including "curl is not installed") is just "no
//! update".
//!
//! Like on Windows nothing here runs unless the exe was built with
//! `WP_UPDATE_URL`: [`update_config`] is `None` without it, so no process
//! is ever started (and the optimiser drops the code).
//!
//! Nothing in this file is Linux-specific; it lives here until another
//! non-Windows host needs it.

use std::ffi::OsString;
use std::io::Read;
use std::process::{Command as Process, Stdio};
use std::sync::Arc;

use crate::app::UpdateConfig;
use crate::update::{self, package::MAX_PACKAGE, Fetcher, MAX_BYTES};

/// Seconds to connect, seconds for the whole transfer, bytes.
const TEXT_LIMITS: [(&str, u64); 3] = [
    ("--connect-timeout", 5),
    ("--max-time", 15),
    ("--max-filesize", MAX_BYTES as u64),
];
/// A package takes the time it takes, unless next to nothing comes for 20 s.
const PACKAGE_LIMITS: [(&str, u64); 4] = [
    ("--connect-timeout", 10),
    ("--speed-limit", 100),
    ("--speed-time", 20),
    ("--max-filesize", MAX_PACKAGE),
];

/// HTTPS GET through `curl`.
#[derive(Debug, Clone)]
pub struct CurlFetcher {
    program: OsString,
    user_agent: String,
}

impl CurlFetcher {
    /// A fetcher that identifies itself as `user_agent` and nothing else.
    pub fn new(user_agent: String) -> CurlFetcher {
        CurlFetcher {
            program: "curl".into(),
            user_agent,
        }
    }

    /// Uses `program` instead of the `curl` on `PATH`.
    pub fn with_program(mut self, program: impl Into<OsString>) -> CurlFetcher {
        self.program = program.into();
        self
    }

    /// curl's arguments for `url`; `limits` are those of the transfer.
    fn args(&self, url: &str, limits: &[(&str, u64)]) -> Vec<String> {
        let mut a: Vec<String> = [
            "-q", // no ~/.curlrc (must come first)
            "--silent",
            "--fail",
            "--globoff",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-redirs",
            "5",
        ]
        .map(String::from)
        .into();
        for (name, n) in limits {
            a.extend([(*name).to_owned(), n.to_string()]);
        }
        a.extend([
            "--user-agent".into(),
            self.user_agent.clone(),
            "--output".into(),
            "-".into(),
            "--".into(),
            url.to_owned(),
        ]);
        a
    }
}

impl CurlFetcher {
    /// The body of `url`, given to `take` as it comes. `None` if it did not
    /// come to its end or `take` had enough.
    fn get(
        &self,
        url: &str,
        limits: &[(&str, u64)],
        take: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Option<()> {
        if !update::is_https(url) {
            return None;
        }
        let mut child = Process::new(&self.program)
            .args(self.args(url, limits))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut out = child.stdout.take()?;
        let mut buffer = vec![0; 64 << 10];
        let whole = loop {
            match out.read(&mut buffer) {
                Ok(0) => break true,
                Ok(n) if take(&buffer[..n]) => {}
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                _ => break false,
            }
        };
        if !whole {
            let _ = child.kill();
        }
        let status = child.wait().ok()?;
        (whole && status.success()).then_some(())
    }
}

impl Fetcher for CurlFetcher {
    fn fetch(&self, url: &str) -> Option<Vec<u8>> {
        // (`--max-filesize` only works when the server states the length: a
        // file that is too large is not read to its end.)
        let mut body = Vec::new();
        self.get(url, &TEXT_LIMITS, &mut |piece| {
            body.extend_from_slice(piece);
            body.len() <= MAX_BYTES
        })?;
        Some(body)
    }

    fn download(&self, url: &str, take: &mut dyn FnMut(&[u8]) -> bool) -> bool {
        self.get(url, &PACKAGE_LIMITS, take).is_some()
    }
}

/// The exe's update configuration: the address compiled in, if any, and
/// curl. `None` (the feature is off) unless `WP_UPDATE_URL` was set at
/// build time.
pub fn update_config() -> Option<UpdateConfig> {
    let current = env!("CARGO_PKG_VERSION");
    Some(UpdateConfig {
        url: update::build_url()?.to_owned(),
        current: current.to_owned(),
        fetcher: Arc::new(CurlFetcher::new(update::user_agent(current))),
        place: update::install::this_place(),
        version_of: Arc::new(update::install::version_of),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(name: &str, body: &str) -> (CurlFetcher, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("wp-fetch-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("curl");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        (
            CurlFetcher::new("WinPlayer/9.9".into()).with_program(&p),
            dir,
        )
    }

    const URL: &str = "https://example.invalid/version.txt";

    #[test]
    fn arguments() {
        let a = CurlFetcher::new("WinPlayer/2.0.0".into()).args(URL, &TEXT_LIMITS);
        assert_eq!(a[0], "-q");
        assert_eq!(a[a.len() - 2..], ["--", URL]);
        let pair = |k: &str, v: &str| a.windows(2).any(|w| w[0] == k && w[1] == v);
        assert!(pair("--proto", "=https"));
        assert!(pair("--proto-redir", "=https"));
        assert!(pair("--user-agent", "WinPlayer/2.0.0"));
        assert!(pair("--max-filesize", "4096"));
        assert!(pair("--max-time", "15"));
        assert!(a.contains(&"--fail".to_owned()));
    }

    #[test]
    fn the_body_is_returned() {
        let _one = super::super::script_lock();
        let (f, dir) = fake("ok", "printf 'version=2.1.0\\n'");
        assert_eq!(f.fetch(URL).as_deref(), Some(&b"version=2.1.0\n"[..]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_arguments_reach_curl() {
        let _one = super::super::script_lock();
        let (f, dir) = fake(
            "args",
            "for a; do last=$a; done\n[ \"$1\" = -q ] && printf '%s' \"$last\"",
        );
        assert_eq!(f.fetch(URL).as_deref(), Some(URL.as_bytes()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn failures_are_silent() {
        let _one = super::super::script_lock();
        // Not https: curl is not even started.
        let (f, dir) = fake("never", "printf x");
        assert_eq!(f.fetch("http://example.invalid/v"), None);
        assert_eq!(f.fetch("https://user:pw@example.invalid/v"), None);
        assert_eq!(f.fetch("file:///etc/passwd"), None);
        let _ = std::fs::remove_dir_all(dir);
        // curl fails (HTTP error, no network, timeout).
        let (f, dir) = fake("fail", "printf partial; exit 22");
        assert_eq!(f.fetch(URL), None);
        let _ = std::fs::remove_dir_all(dir);
        // curl is not installed.
        let f = CurlFetcher::new("x".into()).with_program("/no/such/curl");
        assert_eq!(f.fetch(URL), None);
    }

    #[test]
    fn a_package_comes_in_pieces() {
        let _one = super::super::script_lock();
        let a = CurlFetcher::new("x".into()).args(URL, &PACKAGE_LIMITS);
        assert!(a.windows(2).any(|w| w == ["--max-filesize", "67108864"]));
        assert!(a.windows(2).any(|w| w == ["--proto-redir", "=https"]));
        assert!(!a.contains(&"--max-time".to_owned()));
        let (f, dir) = fake("package", "head -c 300000 /dev/zero");
        let mut got = 0;
        assert!(f.download(URL, &mut |p| {
            got += p.len();
            true
        }));
        assert_eq!(got, 300_000);
        assert!(!f.download("http://example.invalid/x", &mut |_| true));
        let _ = std::fs::remove_dir_all(dir);
        // The connection was lost.
        let (f, dir) = fake("lost", "head -c 1000 /dev/zero; exit 18");
        assert!(!f.download(URL, &mut |_| true));
        let _ = std::fs::remove_dir_all(dir);
        // Cancelled: curl goes too.
        let (f, dir) = fake("endless", "exec cat /dev/zero");
        let mut pieces = 0;
        assert!(!f.download(URL, &mut |_| {
            pieces += 1;
            pieces < 3
        }));
        assert_eq!(pieces, 3);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_large_file_is_refused_without_reading_it_all() {
        let _one = super::super::script_lock();
        let (f, dir) = fake("big", "head -c 4096 /dev/zero");
        assert_eq!(f.fetch(URL).map(|b| b.len()), Some(4096));
        let _ = std::fs::remove_dir_all(dir);
        // An endless body: the read stops at the cap and curl is killed.
        let (f, dir) = fake("huge", "exec cat /dev/zero");
        let t = std::time::Instant::now();
        assert_eq!(f.fetch(URL), None);
        assert!(t.elapsed() < std::time::Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn off_without_a_build_address() {
        // The test build has no WP_UPDATE_URL.
        if update::build_url().is_none() {
            assert!(update_config().is_none());
        }
    }
}
