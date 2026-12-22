//! What the app says about itself in the file named by `WP_LOG` on Linux
//! and macOS, for a start on a machine nobody sits at: each step of the
//! start with its time, a panic or an Objective-C exception where it
//! happens, and what became of the windows (a few looks in the first
//! seconds, then none). Without `WP_LOG` nothing is set up and nothing
//! wakes.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

struct Log {
    file: File,
    since: Instant,
}

static LOG: OnceLock<Log> = OnceLock::new();

/// Seconds after [`watch_windows`] at which the windows are described.
const LOOKS: [u64; 4] = [0, 1, 5, 15];

/// Opens the log, if `WP_LOG` names one. First thing in `main`.
pub fn start() {
    let Some(path) = std::env::var_os("WP_LOG").filter(|p| !p.is_empty()) else {
        return;
    };
    let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) else {
        eprintln!("WinPlayer: cannot write the log {}", path.to_string_lossy());
        return;
    };
    let since = Instant::now();
    if LOG.set(Log { file, since }).is_err() {
        return;
    }
    crate::ui::text::set_debug_log(path.into_string().ok());
    step(format_args!(
        "WinPlayer {} {}-{}, process {}, started as {:?} in {:?}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::process::id(),
        std::env::current_exe().unwrap_or_default(),
        std::env::current_dir().unwrap_or_default(),
    ));
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        step(format_args!(
            "PANIC on thread {:?}: {p}\n{}",
            std::thread::current().name().unwrap_or("?"),
            std::backtrace::Backtrace::force_capture()
        ));
        before(p);
    }));
    #[cfg(target_os = "macos")]
    super::macos::log_exceptions();
}

/// Whether there is a log.
pub fn on() -> bool {
    LOG.get().is_some()
}

/// Writes a line with the milliseconds since the start. From any thread;
/// costs nothing without a log if `what` is a `format_args!`.
pub fn step(what: impl std::fmt::Display) {
    if let Some(l) = LOG.get() {
        // (In one write, so that lines of two threads do not mix.)
        let line = format!("[{} ms] {what}\n", l.since.elapsed().as_millis());
        let _ = (&l.file).write_all(line.as_bytes());
    }
}

/// Describes the windows when the event loop has begun, and a few times
/// after that.
pub fn watch_windows() {
    if !on() {
        return;
    }
    step(format_args!("UI font: {:?}", wp_ui::gfx::ui_font()));
    let begun: Arc<OnceLock<()>> = Arc::default();
    let b = Arc::clone(&begun);
    wp_ui::window::post(move || {
        let _ = b.set(());
        step("the event loop runs");
    });
    let _ = std::thread::Builder::new()
        .name("wp-diag".into())
        .spawn(move || {
            let mut at = 0;
            for look in LOOKS {
                std::thread::sleep(Duration::from_secs(look - at));
                at = look;
                let asked = Instant::now();
                wp_ui::window::post(move || {
                    step(format_args!(
                        "windows after {look} s (asked {} ms ago):\n{}",
                        asked.elapsed().as_millis(),
                        wp_ui::window::describe()
                    ));
                });
            }
            if begun.get().is_none() {
                step(format_args!("the event loop has not begun after {at} s"));
            }
        });
}
