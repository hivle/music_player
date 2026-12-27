//! Prints how loud files are, the gain they are played with and how long it
//! took to find out:
//!
//! ```text
//! cargo run --release -p wp-audio --example loudness -- FILE...
//! ```
//!
//! To compare with `ffmpeg -i FILE -af ebur128 -f null -`: that takes a mono
//! file for one speaker (3 LU less; `ebur128=dualmono=true` does not), and
//! mixes more than two channels in its own way.

use std::path::Path;
use std::time::Instant;

fn main() {
    #[cfg(windows)]
    wp_audio::mf::register();
    for file in std::env::args().skip(1) {
        let start = Instant::now();
        match wp_audio::loudness::measure(Path::new(&file), 0.0, 0.0, &mut || true) {
            Ok(l) => println!(
                "{:7.2} LUFS  peak {:7.4}  gain {:+6.2} dB  {:6.0} ms  {file}",
                l.lufs.unwrap_or(f32::NEG_INFINITY),
                l.peak,
                l.gain_db(),
                start.elapsed().as_secs_f64() * 1000.0
            ),
            Err(e) => println!("{e}: {file}"),
        }
    }
}
