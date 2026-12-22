//! The screens of the approved design (`docs/design/`), built on `wp-ui`.
//!
//! * [`model`]: the narrow view model the screens read ([`model::ViewModel`])
//!   and the [`model::Command`]s they send back.
//! * [`fake`]: a [`model::ViewModel`] with the mockup's invented content
//!   (screens demo, screenshots, tests).
//! * [`text`]: English / Chinese strings and number formats.
//! * [`metrics`]: the main window's sizes and the arithmetic of its stretch
//!   layout (the design is 340 wide; a wider window stretches).
//! * [`Screens`] (Windows only): creates and owns the main window, mini mode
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

// Compiled everywhere although only the Windows screens use it so far:
// its non-Windows half is what the screens will hold there.
#[cfg_attr(not(windows), allow(dead_code, unused_macros, unused_imports))]
mod input;

#[cfg(windows)]
mod draw;
#[cfg(windows)]
mod list;
#[cfg(windows)]
mod lyrics;
#[cfg(windows)]
mod main_window;
#[cfg(windows)]
mod mini;
#[cfg(windows)]
mod popup;
#[cfg(windows)]
mod screens;

#[cfg(windows)]
pub use screens::{Demo, Screens, StartOptions};
