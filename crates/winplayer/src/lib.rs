//! WinPlayer's application logic: the [`app`] controller (library, queue,
//! playlists, history, lyrics, session, settings), the background [`covers`]
//! cache and the Windows [`shell`] integration (tray, single instance, file
//! dialogs, SMTC media flyout and media keys, icons). No drawing: the UI
//! (`src/ui/`, the screens) reads the App through [`bridge::Bridge`], its
//! view model. [`update`] holds the update reminder's portable logic (inert
//! unless the exe was built with an update address), [`uninstall`] the clean
//! uninstall.

pub mod app;
pub mod bridge;
pub mod covers;
pub mod shell;
pub mod ui;
pub mod uninstall;
pub mod update;
