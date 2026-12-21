//! The update check's download off Windows: a `curl` process (no HTTP or
//! TLS code is linked into the app). The counterpart of
//! `update::winhttp::WinHttpFetcher`, with the same rules: `https` only
//! (also across redirects), no cookies or credentials, timeouts, at most
//! [`MAX_BYTES`], the user agent `WinPlayer/<version>` and nothing else,
//! and any failure (including "curl is not installed") is just "no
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
use crate::update::{self, Fetcher, MAX_BYTES};

/// Seconds to connect.
const CONNECT_TIMEOUT: u32 = 5;
/// Seconds for the whole transfer.
const TOTAL_TIMEOUT: u32 = 15;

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

    /// curl's arguments for `url`.
    pub fn args(&self, url: &str) -> Vec<String> {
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
        a.extend([
            "--connect-timeout".into(),
            CONNECT_TIMEOUT.to_string(),
            "--max-time".into(),
            TOTAL_TIMEOUT.to_string(),
            "--max-filesize".into(),
            MAX_BYTES.to_string(),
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

impl Fetcher for CurlFetcher {
    fn fetch(&self, url: &str) -> Option<Vec<u8>> {
        if !update::is_https(url) {
            return None;
        }
        let mut child = Process::new(&self.program)
            .args(self.args(url))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        // One byte more than allowed, to notice a file that is too large
        // without reading it all (`--max-filesize` only works when the
        // server states the length).
        let mut body = Vec::new();
        let read = child
            .stdout
            .take()
            .map(|out| out.take(MAX_BYTES as u64 + 1).read_to_end(&mut body));
        if body.len() > MAX_BYTES {
            let _ = child.kill();
        }
        let status = child.wait().ok()?;
        (matches!(read, Some(Ok(_))) && status.success() && body.len() <= MAX_BYTES).then_some(body)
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
        let a = CurlFetcher::new("WinPlayer/2.0.0".into()).args(URL);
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
        let _one = crate::shell::linux::conn::lock(&crate::shell::linux::SCRIPT_LOCK);
        let (f, dir) = fake("ok", "printf 'version=2.1.0\\n'");
        assert_eq!(f.fetch(URL).as_deref(), Some(&b"version=2.1.0\n"[..]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_arguments_reach_curl() {
        let _one = crate::shell::linux::conn::lock(&crate::shell::linux::SCRIPT_LOCK);
        let (f, dir) = fake(
            "args",
            "for a; do last=$a; done\n[ \"$1\" = -q ] && printf '%s' \"$last\"",
        );
        assert_eq!(f.fetch(URL).as_deref(), Some(URL.as_bytes()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn failures_are_silent() {
        let _one = crate::shell::linux::conn::lock(&crate::shell::linux::SCRIPT_LOCK);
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
    fn a_large_file_is_refused_without_reading_it_all() {
        let _one = crate::shell::linux::conn::lock(&crate::shell::linux::SCRIPT_LOCK);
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
