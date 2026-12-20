//! System Media Transport Controls: the Windows media flyout (volume / lock
//! screen overlay) shows the now-playing title, artist, album and play
//! state; its buttons and the hardware media keys post [`WM_APP_SMTC`]
//! (`wParam` = [`Command::code`]) to the sink window.
//!
//! Typed WinRT through the `windows` crate:
//! `ISystemMediaTransportControlsInterop::GetForWindow` →
//! `Windows::Media::SystemMediaTransportControls`. Any failure leaves it
//! inactive (the sink then registers media-key hotkeys). UI thread, except
//! the button handler, which only posts a message.
//!
//! [`WM_APP_SMTC`]: crate::app::WM_APP_SMTC

use windows::core::HSTRING;
use windows::Foundation::TypedEventHandler;
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
    SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use wp_audio::engine::PlayState;
use wp_core::track::TrackInfo;

use crate::app::{Command, WM_APP_SMTC};

/// The media flyout session of one window.
pub struct Smtc {
    smtc: SystemMediaTransportControls,
    token: i64,
    enabled: bool,
    status: MediaPlaybackStatus,
    meta: Option<(String, String, String)>,
}

impl std::fmt::Debug for Smtc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Smtc")
            .field("enabled", &self.enabled)
            .field("status", &self.status.0)
            .finish()
    }
}

fn command_of(b: SystemMediaTransportControlsButton) -> Option<Command> {
    match b {
        SystemMediaTransportControlsButton::Play => Some(Command::Play),
        SystemMediaTransportControlsButton::Pause => Some(Command::Pause),
        SystemMediaTransportControlsButton::Stop => Some(Command::Stop),
        SystemMediaTransportControlsButton::Next => Some(Command::Next),
        SystemMediaTransportControlsButton::Previous => Some(Command::Prev),
        _ => None,
    }
}

impl Smtc {
    /// Gets the controls for `window` (a top-level window; COM / WinRT
    /// initialised on this thread); button presses are posted to `notify`.
    pub fn new(window: HWND, notify: HWND) -> windows::core::Result<Smtc> {
        let interop = windows::core::factory::<
            SystemMediaTransportControls,
            ISystemMediaTransportControlsInterop,
        >()?;
        // SAFETY: a live window handle.
        let smtc: SystemMediaTransportControls = unsafe { interop.GetForWindow(window)? };
        smtc.SetIsPlayEnabled(true)?;
        smtc.SetIsPauseEnabled(true)?;
        smtc.SetIsNextEnabled(true)?;
        smtc.SetIsPreviousEnabled(true)?;
        smtc.SetIsStopEnabled(true)?;
        smtc.SetIsEnabled(false)?; // until a track is loaded
        smtc.SetPlaybackStatus(MediaPlaybackStatus::Closed)?;
        smtc.DisplayUpdater()?.SetType(MediaPlaybackType::Music)?;
        let target = notify.0 as isize;
        let handler = TypedEventHandler::<
            SystemMediaTransportControls,
            SystemMediaTransportControlsButtonPressedEventArgs,
        >::new(move |_, args| {
            if let Some(a) = args.as_ref() {
                if let Some(c) = command_of(a.Button()?) {
                    // SAFETY: posting to a window handle is safe from any
                    // thread (a stale handle just fails).
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(target as *mut _)),
                            WM_APP_SMTC,
                            WPARAM(c.code()),
                            LPARAM(0),
                        );
                    }
                }
            }
            Ok(())
        });
        let token = smtc.ButtonPressed(&handler)?;
        Ok(Smtc {
            smtc,
            token,
            enabled: false,
            status: MediaPlaybackStatus::Closed,
            meta: None,
        })
    }

    /// Pushes the now-playing state (`None` = nothing loaded: the flyout
    /// session is hidden). Only what changed is sent.
    pub fn update(&mut self, track: Option<&TrackInfo>, state: PlayState) {
        let enabled = track.is_some();
        if enabled != self.enabled && self.smtc.SetIsEnabled(enabled).is_ok() {
            self.enabled = enabled;
        }
        match track {
            Some(t) => {
                let meta = (
                    super::display_title(t),
                    super::display_artist(t).to_owned(),
                    t.album.clone(),
                );
                if self.meta.as_ref() != Some(&meta) {
                    let _ = self.push_meta(&meta);
                    self.meta = Some(meta);
                }
            }
            None => {
                if self.meta.take().is_some() {
                    if let Ok(u) = self.smtc.DisplayUpdater() {
                        let _ = u.ClearAll();
                        let _ = u.Update();
                    }
                }
            }
        }
        let status = match (track, state) {
            (None, _) => MediaPlaybackStatus::Closed,
            (_, PlayState::Playing) => MediaPlaybackStatus::Playing,
            (_, PlayState::Paused) => MediaPlaybackStatus::Paused,
            (_, PlayState::Stopped) => MediaPlaybackStatus::Stopped,
        };
        if status != self.status && self.smtc.SetPlaybackStatus(status).is_ok() {
            self.status = status;
        }
    }

    fn push_meta(
        &self,
        (title, artist, album): &(String, String, String),
    ) -> windows::core::Result<()> {
        let u = self.smtc.DisplayUpdater()?;
        u.SetType(MediaPlaybackType::Music)?;
        let m = u.MusicProperties()?;
        m.SetTitle(&HSTRING::from(title.as_str()))?;
        m.SetArtist(&HSTRING::from(artist.as_str()))?;
        m.SetAlbumTitle(&HSTRING::from(album.as_str()))?;
        u.Update()
    }
}

impl Drop for Smtc {
    fn drop(&mut self) {
        let _ = self.smtc.SetPlaybackStatus(MediaPlaybackStatus::Closed);
        let _ = self.smtc.SetIsEnabled(false);
        let _ = self.smtc.RemoveButtonPressed(self.token);
    }
}
