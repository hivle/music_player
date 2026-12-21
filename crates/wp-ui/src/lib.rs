//! WinPlayer UI framework: Direct2D / DirectWrite drawing, the light and
//! dark themes from `docs/design/tokens.json`, skinned windows and widgets.
//! No player logic: the app crate builds the player on top of this.
//!
//! [`theme`], [`geom`], [`layout`], [`seg7`], [`path`], [`json`], [`keys`],
//! [`text_style`] and [`paint_common`] build on every platform so they can
//! be unit-tested on Linux; everything that touches Win32, Direct2D or
//! DirectWrite exists on Windows only.

pub mod geom;
pub mod json;
pub mod keys;
pub mod layout;
pub mod paint_common;
pub mod path;
pub mod seg7;
pub mod text_style;
pub mod theme;

#[cfg(windows)]
pub mod edit;
#[cfg(windows)]
pub mod gfx;
#[cfg(windows)]
pub mod icons;
#[cfg(windows)]
pub mod paint;
#[cfg(windows)]
pub mod skin;
#[cfg(windows)]
pub mod widgets;
#[cfg(windows)]
pub mod window;
