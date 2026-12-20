//! WinPlayer's application logic: the [`app`] controller (library, queue,
//! playlists, history, lyrics, session, settings), the background [`covers`]
//! cache and the Windows [`shell`] integration (tray, single instance, file
//! dialogs, SMTC media flyout and media keys, icons). No drawing: the UI
//! (`src/ui/`) calls [`app::AppHandle`] and subscribes to [`app::AppEvent`]s.

pub mod app;
pub mod covers;
pub mod shell;
