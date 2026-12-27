//! WinPlayer audio: decoders, sample-rate conversion and the gapless playback
//! engine. The engine and decoders are portable and unit-tested on Linux with
//! an offline output. The device output is WASAPI on Windows and cpal (ALSA,
//! CoreAudio) elsewhere; [`output::system_output`] makes the right one. The
//! Media Foundation fallback decoder exists only on Windows.
//!
//! See `docs/ARCHITECTURE.md`.

#[cfg(not(windows))]
pub mod cpal_out;
pub mod decoder;
pub mod engine;
pub mod loudness;
pub mod output;
pub mod resample;
pub mod spectrum;
mod tap;

#[cfg(windows)]
pub mod mf;
#[cfg(windows)]
pub mod wasapi;
