//! WinPlayer UI framework: drawing, the light and dark themes from
//! `docs/design/tokens.json`, skinned windows and widgets. No player
//! logic: the app crate builds the player on top of this.
//!
//! Two drawing backends share one public API ([`paint`], [`gfx`]):
//! Direct2D / DirectWrite on Windows (`paint.rs`, `gfx.rs`), and a
//! software one elsewhere (`paint_sk.rs`, `gfx_sk.rs`: zeno coverage
//! masks, HarfRust + skrifa for text) that draws into a BGRA pixel
//! buffer. Everything else is the same code on every platform — also
//! the logic of a window ([`ui`]: widgets, hover / press / focus,
//! tooltips, timers) — except the native windows themselves ([`window`]:
//! `window.rs` on Windows; elsewhere `window_winit.rs`, on winit and
//! softbuffer, with the X11 requests winit lacks in `window_x11.rs` and the
//! AppKit ones in `window_macos.rs`).

pub mod bars;
pub mod geom;
pub mod icons;
pub mod json;
pub mod keys;
pub mod layout;
pub mod paint_common;
pub mod path;
#[cfg(test)]
mod recolor;
pub mod seg7;
pub mod skin;
mod skin_art;
pub mod text_style;
pub mod textfield;
pub mod theme;
pub mod ui;
pub mod widget;
pub mod widgets;

#[cfg(windows)]
pub mod edit;
#[cfg(windows)]
pub mod gfx;
#[cfg(windows)]
pub mod paint;
#[cfg(windows)]
pub mod window;

#[cfg(not(windows))]
#[path = "gfx_sk.rs"]
pub mod gfx;
#[cfg(not(windows))]
#[path = "paint_sk.rs"]
pub mod paint;

#[cfg(not(windows))]
#[path = "window_winit.rs"]
pub mod window;
