//! macOS desktop integration, the counterpart of `shell::linux` with the
//! same surface ([`Desktop`]), so that the host (`crate::app::unix`) is one:
//!
//! | job | framework | module |
//! |---|---|---|
//! | menu-bar item, its menu, the title and the buttons beside it | AppKit `NSStatusItem` | `status` |
//! | the app's menu bar, Command+Q / W / M / H | AppKit `NSMenu` | `menu` |
//! | notifications | UserNotifications | `notify` |
//! | media keys, Control Center's Now Playing | MediaPlayer | `media` |
//! | file dialogs | AppKit `NSOpenPanel`, `NSSavePanel` | `panel` |
//! | files opened from the Finder, the Dock icon, logging out | the application delegate | `wp_ui::window::mac` |
//! | dark / light | winit | `wp_ui::window` |
//! | language, region | Foundation `NSLocale` | here |
//! | update check download | a `curl` process | [`fetch`] |
//!
//! AppKit belongs to the main thread, and so does [`Desktop`]: it is made,
//! used and dropped there, and its events come from there (those of
//! notifications and media keys possibly from others). On any other thread
//! (a unit test) it is inert. Nothing here waits or polls: AppKit calls.
//!
//! Volume by the wheel over the menu-bar item is left out: a status item's
//! button is AppKit's own view, and does not pass scroll events on.

use std::rc::Rc;
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSArray, NSLocale, NSString, NSURL};

use wp_ui::window::mac::{self, AppRequest};

use crate::app::Command;

#[path = "../linux/fetch.rs"]
pub mod fetch;
mod media;
mod menu;
mod notify;
mod panel;
mod status;

pub use super::menubar::Look;

pub use super::desktop::{
    file_uri, path_from_uri, safe_file_name, ColorScheme, DialogKind, DialogRequest, DialogResult,
    Event, Filter, NowPlaying, TrackMeta,
};

/// Where the parts send their events.
type Emit = Arc<dyn Fn(Event) + Send + Sync>;

fn tr(zh: bool, en: &str, cn: &str) -> Retained<NSString> {
    NSString::from_str(if zh { cn } else { en })
}

/// Writes every Objective-C exception to the log as it is thrown. One that
/// nobody catches ends the process, with its reason at best in a crash
/// report; one that AppKit catches would not be seen at all.
pub(crate) fn log_exceptions() {
    use objc2::ffi::objc_setExceptionPreprocessor;
    use objc2::runtime::AnyObject;
    use objc2_foundation::NSException;
    use std::sync::OnceLock;

    type Pre = unsafe extern "C" fn(*mut AnyObject) -> *mut AnyObject;
    /// Foundation's own, which records the call stack.
    static BEFORE: OnceLock<Pre> = OnceLock::new();

    unsafe extern "C" fn thrown(e: *mut AnyObject) -> *mut AnyObject {
        let e = match BEFORE.get() {
            // SAFETY: the function that was there, with its argument.
            Some(f) => unsafe { f(e) },
            None => e,
        };
        // SAFETY: the object being thrown, or null; it lives until the
        // throw is over.
        let x = unsafe { e.as_ref() }.and_then(|e| e.downcast_ref::<NSException>());
        match x {
            Some(x) => super::diag::step(format_args!(
                "EXCEPTION {}: {:?}\n{}",
                x.name(),
                x.reason().map(|r| r.to_string()),
                std::backtrace::Backtrace::force_capture()
            )),
            None => super::diag::step("EXCEPTION that is no NSException"),
        }
        e
    }
    // SAFETY: a function of the asked signature that lives as long as the
    // process and throws nothing itself. It is set before other threads
    // exist, so none can throw before `BEFORE` is.
    let before = unsafe { objc_setExceptionPreprocessor(thrown) };
    let _ = BEFORE.set(before);
}

/// The languages the user has chosen in the system settings, best first
/// (`zh-Hans-CN`, `en-GB`).
pub fn preferred_languages() -> Vec<String> {
    NSLocale::preferredLanguages()
        .iter()
        .map(|l| l.to_string())
        .collect()
}

/// System Settings → Accessibility → Display → Reduce motion.
pub fn less_motion() -> bool {
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// The locale of the region settings (`en_CN`: English in China).
pub fn region_locale() -> String {
    NSLocale::currentLocale().localeIdentifier().to_string()
}

/// What [`Desktop::start`] sets up.
#[derive(Debug, Clone)]
pub struct Config {
    /// Show the menu-bar item.
    pub tray: bool,
    /// Offer media keys and Now Playing.
    pub media: bool,
    /// The UI language is Chinese.
    pub chinese: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            tray: true,
            media: true,
            chinese: false,
        }
    }
}

struct Parts {
    mtm: MainThreadMarker,
    menu: menu::MenuBar,
    status: Option<Rc<status::Status>>,
    media: Option<media::Media>,
    notes: Option<notify::Notes>,
    panel: panel::Panels,
}

/// The desktop integration of one app instance. Dropping it removes the
/// menu-bar item and the media controls.
pub struct Desktop {
    parts: Option<Parts>,
}

impl std::fmt::Debug for Desktop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Desktop")
            .field("has_tray", &self.has_tray())
            .finish_non_exhaustive()
    }
}

impl Desktop {
    /// Sets everything up and returns. Call on the main thread, after
    /// `wp_ui::window::init` and before the event loop runs (a file the app
    /// was started with comes right at its beginning). `on_event` must not
    /// block: queue the event for the UI thread.
    pub fn start(config: Config, on_event: impl Fn(Event) + Send + Sync + 'static) -> Desktop {
        let Some(mtm) = MainThreadMarker::new() else {
            return Desktop { parts: None };
        };
        let emit: Emit = Arc::new(on_event);
        let zh = config.chinese;
        let target = menu::Target::new(mtm, emit.clone());
        let parts = Parts {
            mtm,
            menu: menu::MenuBar::install(mtm, target.clone(), zh),
            status: config.tray.then(|| {
                let emit = emit.clone();
                status::Status::new(mtm, target, zh, move || emit(Event::TrayChanged(false)))
            }),
            media: config.media.then(|| media::Media::new(&emit)),
            notes: notify::Notes::new(&emit),
            panel: panel::Panels::new(emit.clone()),
        };
        mac::set_app_handler(move |r| match r {
            AppRequest::Open(paths) => {
                emit(Event::Open(paths));
                emit(Event::Command(Command::ShowWindow));
            }
            AppRequest::Reopen => emit(Event::Command(Command::ShowWindow)),
            AppRequest::Quit => emit(Event::Command(Command::Exit)),
        });
        Desktop { parts: Some(parts) }
    }

    /// The menu-bar item is there: closing the window may hide it. (Should
    /// the item not fit beside a notch, the Dock icon is still a way back.)
    pub fn has_tray(&self) -> bool {
        (self.parts.as_ref())
            .and_then(|p| p.status.as_ref())
            .is_some_and(|s| s.is_there())
    }

    /// Whether the system is in dark mode. (The window backend follows it
    /// by itself: there is no [`Event::ColorScheme`].)
    pub fn color_scheme(&self) -> ColorScheme {
        if wp_ui::window::system_prefers_dark() {
            ColorScheme::Dark
        } else {
            ColorScheme::Light
        }
    }

    /// The now-playing track, play state, position or volume may have
    /// changed. Call it as often as you like; only real changes are passed
    /// on.
    pub fn set_now_playing(&self, now: &NowPlaying) {
        let Some(p) = &self.parts else { return };
        if let Some(s) = &p.status {
            s.update(now);
        }
        if let Some(m) = &p.media {
            m.update(now, false);
        }
    }

    /// What the user wants to see beside the menu-bar icon. Takes effect
    /// with the next [`set_now_playing`](Self::set_now_playing).
    pub fn set_menu_bar(&self, look: Look) {
        if let Some(s) = self.parts.as_ref().and_then(|p| p.status.as_ref()) {
            s.set_look(look);
        }
    }

    /// Playback jumped (the user seeked). The new position comes with the
    /// next [`set_now_playing`](Self::set_now_playing), which sees the jump.
    pub fn seeked(&self, _position: f64) {
        if let Some(m) = self.parts.as_ref().and_then(|p| p.media.as_ref()) {
            m.jumped();
        }
    }

    /// The UI language changed.
    pub fn set_language(&self, chinese: bool) {
        let Some(p) = &self.parts else { return };
        p.menu.set_language(p.mtm, chinese);
        if let Some(s) = &p.status {
            s.set_language(chinese);
        }
    }

    /// Shows a notification, replacing the previous one. A click on it
    /// sends [`Command::ShowWindow`]. The first one makes the system ask the
    /// user for permission. Dropped without it, and when the program does
    /// not run from its app bundle (the system identifies apps by that).
    pub fn notify(&self, title: &str, text: &str) {
        if let Some(n) = self.parts.as_ref().and_then(|p| p.notes.as_ref()) {
            n.notify(title, text);
        }
    }

    /// Opens a file dialog; the answer arrives as [`Event::Dialog`] with
    /// `token`. False (and no event) if a dialog is already open.
    pub fn show_dialog(&self, token: u32, request: DialogRequest) -> bool {
        self.parts
            .as_ref()
            .is_some_and(|p| p.panel.show(p.mtm, token, request))
    }

    /// Shows `path` selected in the Finder.
    pub fn show_in_folder(&self, path: &str, fallback: impl FnOnce() + Send + 'static) {
        if self.parts.is_none() {
            return fallback();
        }
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        NSWorkspace::sharedWorkspace()
            .activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
    }

    /// Removes the menu-bar item and the media controls; no event is sent
    /// for the system's requests to the app after this. Idempotent (also on
    /// drop).
    pub fn shutdown(&mut self) {
        if self.parts.take().is_some() {
            mac::clear_app_handler();
        }
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
static SCRIPT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
fn script_lock() -> std::sync::MutexGuard<'static, ()> {
    SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_locale_is_known() {
        assert!(!preferred_languages().is_empty());
        assert!(!region_locale().is_empty());
    }

    #[test]
    fn off_the_main_thread_everything_is_inert() {
        let mut d = Desktop::start(Config::default(), |_| {});
        assert!(!d.has_tray());
        d.set_now_playing(&NowPlaying::default());
        d.seeked(1.0);
        d.set_language(true);
        d.notify("a", "b");
        assert!(!d.show_dialog(1, DialogRequest::pick_folder(None, false)));
        let (tx, rx) = std::sync::mpsc::channel();
        d.show_in_folder("/", move || tx.send(()).unwrap());
        rx.recv().unwrap();
        d.shutdown();
        d.shutdown();
    }
}
