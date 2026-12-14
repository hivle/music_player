//! WinPlayer audio: decoders, sample-rate conversion and the gapless playback
//! engine. The engine and decoders are portable and unit-tested on Linux with
//! an offline output; the WASAPI output and the Media Foundation fallback
//! decoder exist only on Windows.
//!
//! See `docs/ARCHITECTURE.md`.

pub mod decoder;
pub mod engine;
pub mod output;
pub mod resample;

#[cfg(windows)]
pub mod mf;
#[cfg(windows)]
pub mod wasapi;
