//! WinPlayer portable core. No UI and no platform APIs: everything here builds
//! and is unit-tested on Linux as well as Windows.
//!
//! See `docs/ARCHITECTURE.md` for conventions and for the map from each module
//! to the C++ code it was ported from.
//!
//! The cargo features (`lrc`, `playlist`, `tags`, `library`; all on by
//! default) exist so a module group can be built and tested on its own:
//! `cargo test -p wp-core --no-default-features --features lrc`.
#![forbid(unsafe_code)]

mod alac;
pub mod artists;
pub mod formats;
mod ogg;
pub mod paths;
mod pinyin;
pub mod quality;
pub mod settings;
pub mod text;
pub mod track;

#[cfg(feature = "lrc")]
pub mod lrc;

#[cfg(feature = "playlist")]
pub mod history;
#[cfg(feature = "playlist")]
pub mod playlist;
#[cfg(feature = "playlist")]
pub mod playlist_io;

#[cfg(feature = "tags")]
pub mod tags;

#[cfg(feature = "library")]
pub mod library;
