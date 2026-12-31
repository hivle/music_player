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
/// The update check finished, or an update went on ([`Wake::Update`]).
pub const WM_APP_UPDATE: u32 = WM_APP + 11;
/// The mouse wheel turned over the tray icon, or the pointer left it (sink
/// window only; posted by the wheel hook of `shell::tray`). `wParam` = whole
/// notches as an `isize` (positive = away from the user), `lParam` = 1 when
/// the pointer has left the icon.
pub const WM_APP_TRAY_WHEEL: u32 = WM_APP + 12;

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
    /// The update check finished, or an update went on.
    Update,
}

impl Wake {
    /// Every kind.
    pub const ALL: [Wake; 7] = [
        Wake::Engine,
        Wake::Tags,
        Wake::Library,
        Wake::Covers,
        Wake::Events,
        Wake::Lyrics,
        Wake::Update,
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
            Wake::Update => WM_APP_UPDATE,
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
    /// One-shot, about a second after a track started while no window is
    /// on screen: show the tray notification for the track still playing
    /// (quick skips restart it, so only the last one is announced).
    TrackNotice,
    /// One-shot: the next update check is due (only in a build with an
    /// update address, and only while "Check for updates" is on).
    UpdateCheck,
    /// One-shot, a moment after a start that has to do with an update: this
    /// version runs, so the one before can go.
    Settled,
    /// One-shot: "You have the newest version" has been read.
    UpdateNote,
    /// One-shot: the sleep timer's minutes are over.
    Sleep,
}

impl Timer {
    /// Timer id on the sink window.
    pub fn id(self) -> usize {
        match self {
            Timer::Position => 0x5701,
            Timer::SavePlaylists => 0x5702,
            // 0x5703 is the sink's own retry timer.
            Timer::TrackNotice => 0x5704,
            Timer::UpdateCheck => 0x5705,
            Timer::Settled => 0x5706,
            Timer::UpdateNote => 0x5707,
            Timer::Sleep => 0x5708,
        }
    }

    /// The timer with this id.
    pub fn from_id(id: usize) -> Option<Timer> {
        [
            Timer::Position,
            Timer::SavePlaylists,
            Timer::TrackNotice,
            Timer::UpdateCheck,
            Timer::Settled,
            Timer::UpdateNote,
            Timer::Sleep,
        ]
        .into_iter()
        .find(|t| t.id() == id)
    }
}

/// A tray notification (the "balloon"; a toast on Windows 10 / 11): a bold
/// title line and a line of text, already in the UI language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// The title line.
    pub title: String,
    /// The text under it (may be empty).
    pub text: String,
}

/// What "keep playing in the background" does with the window on this
/// desktop, and so how the user gets it back. Everything that depends on it
/// (the close button, its question, the option and their wording) asks
/// [`Host::background`] when it needs to know: a tray may come and go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Background {
    /// The window hides; the tray icon brings it back.
    Tray,
    /// The window is minimised; the dock or window list brings it back.
    Minimise,
    /// The window hides; the Dock icon and the menu-bar icon bring it back
    /// (macOS).
    Dock,
}

/// The state of "Alt+J/K/L in any app".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GlobalKeys {
    /// Switched off.
    #[default]
    Off,
    /// Alt+J / K / L.
    Alt,
    /// Ctrl+Alt+J / K / L: another program has one of the others.
    CtrlAlt,
    /// Switched on, but other programs have those too.
    Taken,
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
    /// How the window can go and the music stay, now. `None`: not at all
    /// (there would be no way back), so closing exits.
    fn background(&self) -> Option<Background> {
        None
    }
    /// The tray icon (macOS: the menu-bar item) is there, so that the
    /// window needs no taskbar button (macOS: no Dock icon) to be found.
    /// At the start, before there can be one: whether one is about to be.
    fn tray_icon(&self) -> bool {
        false
    }
    /// No window of the app is on screen: the main and the mini window are
    /// hidden (in the tray) or minimised. Only then are tray notifications
    /// shown.
    fn ui_hidden(&self) -> bool {
        false
    }
    /// Listens for Alt+J / K / L (else with Ctrl) whichever application has
    /// the keyboard, or no more. Called from inside App calls.
    fn global_keys(&self, _on: bool) -> GlobalKeys {
        GlobalKeys::Off
    }
    /// Shows a tray notification (silently replaces the one on screen).
    /// Clicking it brings the window back.
    fn notify(&self, notice: &Notice) {
        let _ = notice;
    }
}
