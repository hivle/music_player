//! WinPlayer portable core. No UI and no platform APIs: everything here builds
//! and is unit-tested on Linux as well as Windows.
//!
//! See `docs/ARCHITECTURE.md` for conventions and for the map from each module
//! to the C++ code it was ported from.
#![forbid(unsafe_code)]

pub mod history;
pub mod library;
pub mod lrc;
pub mod paths;
pub mod playlist;
pub mod playlist_io;
pub mod settings;
pub mod tags;
pub mod text;
pub mod track;
