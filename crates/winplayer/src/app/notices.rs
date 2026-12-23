//! Tray notifications and the update reminder.
//!
//! **Tray notifications** ([`Host::notify`]) are shown only while no window
//! is on screen ([`Host::ui_hidden`]):
//!
//! * a track started playing: its title, with "artist · album" under it.
//!   Armed by the engine's `TrackStarted` (so never by the paused session
//!   restore) through the one-shot [`Timer::TrackNotice`]; a skip within
//!   [`TRACK_NOTICE_DELAY_MS`] restarts the timer, so only the track that is
//!   still playing a second later is announced. Setting `tray.notify`
//!   (default off);
//! * once ever (`tray.hint_shown`), when the window is first closed to the
//!   tray: that WinPlayer is still there (a minimised window is in the
//!   window list, and needs no such hint).
//!
//! **The update reminder** exists only when the App was built with an
//! [`UpdateConfig`] (the exe: when `WP_UPDATE_URL` was set at build time,
//! see [`crate::update`]). Without one nothing below ever runs: no timer,
//! no thread, no request. With one, and while `update.check` is on, the
//! one-shot [`Timer::UpdateCheck`] fires a few seconds after
//! every [`App::start`], and again whenever the last check (`update.last`)
//! is a day old while the app stays open. The download runs on a short-lived worker thread
//! and comes back through [`Wake::Update`]. A newer version is remembered
//! (`update.seen`, `update.url`, `update.notes`) so the notice survives a
//! restart without another request, until the user dismisses that version
//! (`update.dismissed`) or installs it. The main window shows it as a banner
//! under its title bar (`ui::main_window`) and nowhere else: there is no
//! system notification for it. What its "Update" does is in `updating.rs`.

use std::sync::Arc;

use wp_audio::engine::PlayState;
use wp_core::paths;
use wp_core::track::TrackInfo;

use super::{keys, lock, track_title, unix_now, App, AppEvent, Notice, Timer, Wake};
use crate::update::{self, Fetcher, Kind, Manifest, Place, Step};

/// How long a track must stay current before it is announced.
pub const TRACK_NOTICE_DELAY_MS: u32 = 1000;
/// Delay of the first update check after start-up.
pub const UPDATE_START_DELAY_MS: u32 = 8000;

/// Turns the update reminder on (see the module docs).
#[derive(Clone)]
pub struct UpdateConfig {
    /// The `https://` address of the version file.
    pub url: String,
    /// The version running now (`CARGO_PKG_VERSION`).
    pub current: String,
    /// Downloads the file (WinHTTP in the exe, a fake in tests).
    pub fetcher: Arc<dyn Fetcher>,
    /// This copy of the program, if it can replace itself; else the banner
    /// offers the download page only.
    pub place: Option<Place>,
    /// Asks a downloaded program for its version, by running it
    /// (`update::install::version_of`; a fake in tests).
    pub version_of: VersionOf,
}

/// See [`UpdateConfig::version_of`].
pub type VersionOf = Arc<dyn Fn(&std::path::Path) -> Option<String> + Send + Sync>;

impl std::fmt::Debug for UpdateConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdateConfig")
            .field("url", &self.url)
            .field("current", &self.current)
            .field("place", &self.place)
            .finish_non_exhaustive()
    }
}

impl UpdateConfig {
    /// The exe's configuration: the address compiled in, if any, and
    /// WinHTTP.
    #[cfg(windows)]
    pub fn from_build() -> Option<UpdateConfig> {
        let current = env!("CARGO_PKG_VERSION");
        Some(UpdateConfig {
            url: update::build_url()?.to_owned(),
            current: current.to_owned(),
            fetcher: Arc::new(update::winhttp::WinHttpFetcher::new(update::user_agent(
                current,
            ))),
            place: update::install::this_place(),
            version_of: Arc::new(update::install::version_of),
        })
    }

    /// One that only tells of a newer version.
    pub fn reminder(url: String, current: String, fetcher: Arc<dyn Fetcher>) -> UpdateConfig {
        UpdateConfig {
            url,
            current,
            fetcher,
            place: None,
            version_of: Arc::new(|_| None),
        }
    }
}

/// A newer version the user has not dismissed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateNotice {
    /// The new version (`2.1.0`).
    pub version: String,
    /// The download page (`https://…`), if the version file named one.
    pub url: Option<String>,
    /// One line about the release.
    pub notes: Option<String>,
    /// The program can update itself to it ([`App::install_update`]).
    pub install: bool,
    /// How far that is.
    pub step: Step,
}

/// The notification for a track: its title, and "artist · album" under it.
pub fn track_notice(t: &TrackInfo) -> Notice {
    let artist = crate::shell::display_artist(t).trim();
    let album = t.album.trim();
    let text = match (artist.is_empty(), album.is_empty()) {
        (false, false) => format!("{artist} \u{b7} {album}"),
        (false, true) => artist.to_owned(),
        (true, _) => album.to_owned(),
    };
    Notice {
        title: track_title(t).to_owned(),
        text,
    }
}

impl App {
    // ---- tray notifications ------------------------------------------------

    /// "Notify on track change" (`tray.notify`, default off).
    pub fn notify_on_track_change(&self) -> bool {
        self.settings.get_bool(keys::TRAY_NOTIFY, false)
    }

    /// Sets "Notify on track change".
    pub fn set_notify_on_track_change(&mut self, on: bool) {
        if self.notify_on_track_change() == on {
            return;
        }
        self.settings.set_bool(keys::TRAY_NOTIFY, on);
        let _ = self.settings.save();
        if !on {
            self.cancel_track_notice();
        }
        self.emit(AppEvent::SettingsChanged);
    }

    /// The engine started a track: announce it in a moment if it is still
    /// the one playing then (and no window is on screen).
    pub(super) fn arm_track_notice(&mut self) {
        if self.quitting || !self.notify_on_track_change() || !self.host.ui_hidden() {
            self.cancel_track_notice();
            return;
        }
        self.track_notice = true;
        // Restarts a running timer: quick skips announce the last track.
        self.host
            .set_timer(Timer::TrackNotice, Some(TRACK_NOTICE_DELAY_MS));
    }

    pub(super) fn cancel_track_notice(&mut self) {
        if std::mem::take(&mut self.track_notice) {
            self.host.set_timer(Timer::TrackNotice, None);
        }
    }

    pub(super) fn on_track_notice_timer(&mut self) {
        self.host.set_timer(Timer::TrackNotice, None);
        if !std::mem::take(&mut self.track_notice) || self.quitting {
            return;
        }
        if !self.notify_on_track_change()
            || self.state() != PlayState::Playing
            || !self.host.ui_hidden()
        {
            return;
        }
        let id = self.queue.current_id();
        if id == self.noticed_id {
            return; // Repeat one: already announced
        }
        let Some(mut t) = self.now_playing().cloned() else {
            return;
        };
        if t.album.trim().is_empty() {
            // As the window's header shows it: the library's album for an
            // untagged file, else its folder.
            t.album = self
                .library
                .find_track(&t.path, if t.cue { t.start } else { 0.0 })
                .and_then(|i| self.library.album_of_track(i))
                .and_then(|a| self.library.albums().get(a))
                .map_or_else(
                    || paths::filename(paths::parent(&t.path)).to_owned(),
                    |a| a.title.clone(),
                );
        }
        self.noticed_id = id;
        self.host.notify(&track_notice(&t));
    }

    /// The window was just hidden to the tray by its close button (or its
    /// minimise button, with "Show only in the tray"). The first time ever,
    /// a notification says where WinPlayer went.
    pub fn note_closed_to_tray(&mut self) {
        if self.quitting || self.settings.get_bool(keys::TRAY_HINT_SHOWN, false) {
            return;
        }
        self.settings.set_bool(keys::TRAY_HINT_SHOWN, true);
        let _ = self.settings.save();
        let zh = self.is_chinese();
        let text = match (self.state() == PlayState::Playing, zh) {
            (true, false) => "WinPlayer is still playing. Click the icon to open it.",
            (false, false) => "WinPlayer is still running. Click the icon to open it.",
            (true, true) => "WinPlayer 仍在播放。点击图标可打开窗口。",
            (false, true) => "WinPlayer 仍在运行。点击图标可打开窗口。",
        };
        self.host.notify(&Notice {
            title: "WinPlayer".to_owned(),
            text: text.to_owned(),
        });
    }

    // ---- update reminder ---------------------------------------------------

    /// This build can check for updates (it has an update address). When
    /// false the feature does not exist: hide its menu item.
    pub fn update_supported(&self) -> bool {
        self.update.is_some()
    }

    /// "Check for updates" (`update.check`, default on). Meaningless when
    /// [`update_supported`](Self::update_supported) is false.
    pub fn update_check_enabled(&self) -> bool {
        self.settings.get_bool(keys::UPDATE_CHECK, true)
    }

    /// Sets "Check for updates". Turning it on checks soon if a check is
    /// due; turning it off also hides the notice.
    pub fn set_update_check(&mut self, on: bool) {
        if self.update_check_enabled() == on && self.settings.has(keys::UPDATE_CHECK) {
            return;
        }
        self.settings.set_bool(keys::UPDATE_CHECK, on);
        let _ = self.settings.save();
        self.schedule_update_check();
        if !on {
            self.cancel_update();
        }
        self.emit(AppEvent::SettingsChanged);
        self.emit(AppEvent::UpdateChanged);
    }

    /// The newer version to tell the user about, if any: found by a check
    /// (now or in an earlier run), newer than this one, not dismissed.
    pub fn update_notice(&self) -> Option<UpdateNotice> {
        let cfg = self.update.as_ref()?;
        if !self.update_check_enabled() {
            return None;
        }
        let seen = self.settings.get(keys::UPDATE_SEEN)?;
        if !update::is_newer(seen, &cfg.current)
            || self.settings.get(keys::UPDATE_DISMISSED) == Some(seen)
        {
            return None;
        }
        let nonempty = |k| self.settings.get(k).filter(|v| !v.is_empty());
        Some(UpdateNotice {
            version: seen.to_owned(),
            url: nonempty(keys::UPDATE_URL)
                .filter(|u| update::is_https(u))
                .map(str::to_owned),
            notes: nonempty(keys::UPDATE_NOTES).map(str::to_owned),
            install: cfg.place.as_ref().is_some_and(|p| {
                let kinds = self.settings.get_or(keys::UPDATE_PACKAGES, "");
                kinds.split(' ').any(|k| Kind::from_name(k) == Some(p.kind))
            }),
            step: self.updating.step(),
        })
    }

    /// The × on the notice: do not mention this version again
    /// (`update.dismissed`).
    pub fn dismiss_update(&mut self) {
        let Some(n) = self.update_notice() else {
            return;
        };
        self.settings.set(keys::UPDATE_DISMISSED, &n.version);
        let _ = self.settings.save();
        self.emit(AppEvent::UpdateChanged);
    }

    fn update_last(&self) -> Option<i64> {
        self.settings
            .get(keys::UPDATE_LAST)
            .and_then(|v| v.trim().parse().ok())
    }

    /// (Re)arms [`Timer::UpdateCheck`] for when the next check is due, or
    /// stops it when the feature is off.
    pub(super) fn schedule_update_check(&mut self) {
        let on = self.update.is_some() && self.update_check_enabled() && !self.quitting;
        if !on {
            if std::mem::take(&mut self.update_timer) {
                self.host.set_timer(Timer::UpdateCheck, None);
            }
            return;
        }
        let wait = if self.update_asked {
            update::seconds_until_due(self.update_last(), unix_now())
        } else {
            0
        };
        let ms = (wait.clamp(0, update::CHECK_INTERVAL) as u64 * 1000)
            .max(u64::from(UPDATE_START_DELAY_MS)) as u32;
        self.update_timer = true;
        self.host.set_timer(Timer::UpdateCheck, Some(ms));
    }

    pub(super) fn on_update_timer(&mut self) {
        self.host.set_timer(Timer::UpdateCheck, None);
        self.update_timer = false;
        let Some(cfg) = self.update.clone() else {
            return;
        };
        if self.quitting || !self.update_check_enabled() {
            return;
        }
        let now = unix_now();
        let due = !self.update_asked || update::due(self.update_last(), now);
        if due && !self.update_running {
            self.update_asked = true;
            // Recorded before the request: a failing check is not repeated
            // until tomorrow or the next start either.
            self.settings.set(keys::UPDATE_LAST, &now.to_string());
            let _ = self.settings.save();
            let ib = Arc::clone(&self.inbox);
            let spawned = std::thread::Builder::new()
                .name("wp-update".into())
                .spawn(move || {
                    let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        cfg.fetcher
                            .fetch(&cfg.url)
                            .and_then(|body| update::parse_manifest(&body))
                    }))
                    .ok()
                    .flatten();
                    *lock(&ib.update) = Some(found);
                    ib.wake(Wake::Update);
                });
            self.update_running = spawned.is_ok();
        }
        // The app may stay open for days: one timer for the next day.
        self.schedule_update_check();
    }

    pub(super) fn on_update_result(&mut self) {
        let Some(found) = lock(&self.inbox.update).take() else {
            return;
        };
        self.update_running = false;
        let Some(cfg) = self.update.clone() else {
            return;
        };
        // No answer or an unreadable one: say nothing, keep what is known.
        let Some(found) = found else {
            return;
        };
        let packages: Vec<&str> = Kind::ALL
            .into_iter()
            .filter(|k| found.package(*k, &cfg.url).is_some())
            .map(Kind::name)
            .collect();
        let Manifest {
            version,
            url,
            notes,
            ..
        } = found;
        let had = self.update_notice();
        self.forget_update_failure(&version);
        if update::is_newer(&version, &cfg.current) {
            self.settings
                .set(keys::UPDATE_PACKAGES, &packages.join(" "));
            self.settings.set(keys::UPDATE_SEEN, &version);
            self.settings
                .set(keys::UPDATE_URL, url.as_deref().unwrap_or(""));
            self.settings
                .set(keys::UPDATE_NOTES, notes.as_deref().unwrap_or(""));
        } else {
            // Up to date (or the release was withdrawn).
            for k in [
                keys::UPDATE_SEEN,
                keys::UPDATE_URL,
                keys::UPDATE_NOTES,
                keys::UPDATE_PACKAGES,
            ] {
                self.settings.remove(k);
            }
            self.cancel_update();
        }
        let _ = self.settings.save();
        // Shown inside the window only: an update is never a notification.
        if self.update_notice() != had {
            self.emit(AppEvent::UpdateChanged);
        }
    }
}
