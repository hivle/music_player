//! The screens of the approved design (`docs/design/`), built on `wp-ui`.
//!
//! * [`model`]: the narrow view model the screens read ([`model::ViewModel`])
//!   and the [`model::Command`]s they send back.
//! * [`fake`]: a [`model::ViewModel`] with the mockup's invented content
//!   (screens demo, screenshots, tests).
//! * [`text`]: English / Chinese strings and number formats.
//! * [`metrics`]: the main window's sizes and the arithmetic of its stretch
//!   layout (the design is 340 wide; a wider window stretches).
//! * [`Screens`]: creates and owns the main window, mini mode
//!   and every popup, and keeps them in step with the model.
//!
//! The screens never block and never reach into the player: every user
//! action becomes a [`model::Command`], delivered to
//! [`model::ViewModel::command`] from the UI thread's message loop (not from
//! inside a window procedure), after which the screens re-read the model.

pub mod fake;
pub mod metrics;
pub mod model;
pub mod text;

mod bars;
mod draw;
mod input;
mod list;
mod lyrics;
mod main_window;
mod mini;
mod popup;
mod screens;
mod songs;
mod uninstall;

pub use screens::{Demo, Left, Message, MessageKind, Screens, StartOptions, TrayAct};

/// Held by the tests that measure text: only one thread at a time should be
/// the first to ask DirectWrite for a font, which Wine does not always
/// survive.
#[cfg(test)]
static FONTS: std::sync::Mutex<()> = std::sync::Mutex::new(());
