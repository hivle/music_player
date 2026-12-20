//! What the controller needs from its platform: a way for worker threads to
//! wake the UI thread ([`Waker`]) and UI-thread timers ([`Host`]).
//!
//! On Windows both are the controller's hidden "sink" window
//! (`WinPlayer.AppSink`, see [`crate::app::win`]): a wake is a `PostMessageW`
//! of one of the `WM_APP_*` ids below, a timer is `SetTimer` on that window.
//! Tests use channel-backed fakes and call [`App::process_wake`] /
//! [`App::on_timer`] themselves.
//!
//! [`App::process_wake`]: crate::app::App::process_wake
//! [`App::on_timer`]: crate::app::App::on_timer

/// `WM_APP` (0x8000).
pub const WM_APP: u32 = 0x8000;

/// Engine events are waiting in the controller's inbox ([`Wake::Engine`]).
pub const WM_APP_ENGINE: u32 = WM_APP + 1;
/// The tag loader has results ([`Wake::Tags`]).
pub const WM_APP_TAGS: u32 = WM_APP + 2;
/// Notification-area icon callback (`Shell_NotifyIcon` `uCallbackMessage`,
/// `NOTIFYICON_VERSION_4`: `LOWORD(lParam)` = event, `wParam` = anchor).
pub const WM_APP_TRAY: u32 = WM_APP + 3;
/// The cover cache has decoded covers ([`Wake::Covers`]).
pub const WM_APP_COVER: u32 = WM_APP + 4;
/// An SMTC button (media flyout or hardware key); `wParam` = [`Command`]
/// code ([`Command::code`]). Posted from a system thread.
///
/// [`Command`]: crate::app::Command
/// [`Command::code`]: crate::app::Command::code
pub const WM_APP_SMTC: u32 = WM_APP + 5;
/// The library scan has results ([`Wake::Library`]).
pub const WM_APP_LIBRARY: u32 = WM_APP + 6;
/// Paths forwarded by a second instance are ready to open.
pub const WM_APP_OPEN: u32 = WM_APP + 7;
/// [`AppEvent`]s are queued: deliver them to the subscribers
/// ([`Wake::Events`]).
///
/// [`AppEvent`]: crate::app::AppEvent
pub const WM_APP_EVENTS: u32 = WM_APP + 8;
/// Lyrics for the now-playing track were loaded ([`Wake::Lyrics`]).
pub const WM_APP_LYRICS: u32 = WM_APP + 9;
/// Re-deliver wakes that arrived while the App was borrowed (sink window
/// only; see `app::win`).
pub const WM_APP_RETRY: u32 = WM_APP + 10;

/// Why a worker thread woke the UI thread. Each kind is coalesced: one wake
/// is posted until the UI thread has processed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Wake {
    /// Engine events are queued.
    Engine,
    /// Tag loader results.
    Tags,
    /// Library scan results.
    Library,
    /// Decoded covers.
    Covers,
    /// App events to deliver.
    Events,
    /// Lyrics loaded.
    Lyrics,
}

impl Wake {
    /// Every kind.
    pub const ALL: [Wake; 6] = [
        Wake::Engine,
        Wake::Tags,
        Wake::Library,
        Wake::Covers,
        Wake::Events,
        Wake::Lyrics,
    ];

    pub(crate) fn index(self) -> usize {
        self as usize
    }

    /// The window message that carries this wake on Windows.
    pub fn message(self) -> u32 {
        match self {
            Wake::Engine => WM_APP_ENGINE,
            Wake::Tags => WM_APP_TAGS,
            Wake::Library => WM_APP_LIBRARY,
            Wake::Covers => WM_APP_COVER,
            Wake::Events => WM_APP_EVENTS,
            Wake::Lyrics => WM_APP_LYRICS,
        }
    }

    /// The wake a window message carries.
    pub fn from_message(msg: u32) -> Option<Wake> {
        Wake::ALL.into_iter().find(|w| w.message() == msg)
    }
}

/// Wakes the UI thread. Called from any thread; must not block.
pub trait Waker: Send + Sync {
    /// Ask the UI thread to call `App::process_wake(w)` soon.
    fn wake(&self, w: Wake);
}

/// The controller's UI-thread timers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Timer {
    /// Position ticks (periodic) while playing and the UI is visible.
    Position,
    /// One-shot, 2 s after a playlist / history edit: save the dirty lists.
    SavePlaylists,
}

impl Timer {
    /// Timer id on the sink window.
    pub fn id(self) -> usize {
        match self {
            Timer::Position => 0x5701,
            Timer::SavePlaylists => 0x5702,
        }
    }

    /// The timer with this id.
    pub fn from_id(id: usize) -> Option<Timer> {
        [Timer::Position, Timer::SavePlaylists]
            .into_iter()
            .find(|t| t.id() == id)
    }
}

/// UI-thread services. The controller calls these only on the UI thread.
pub trait Host {
    /// A waker for worker threads (cloned into engine / scanner callbacks).
    fn waker(&self) -> std::sync::Arc<dyn Waker>;
    /// Starts (`Some(period)`, restarting it if running) or stops (`None`)
    /// a timer. When it fires the platform calls `App::on_timer(timer)`;
    /// one-shot timers are stopped by the controller itself.
    fn set_timer(&self, timer: Timer, period_ms: Option<u32>);
    /// The now-playing track or the play state may have changed: update the
    /// tray tooltip and the media flyout (SMTC). Called often; compare with
    /// what was last shown. `track` is `None` when nothing is loaded.
    fn now_playing(
        &self,
        track: Option<&wp_core::track::TrackInfo>,
        state: wp_audio::engine::PlayState,
    ) {
        let _ = (track, state);
    }
    /// The notification-area icon exists (close-to-tray can hide the
    /// window).
    fn has_tray(&self) -> bool {
        false
    }
}
