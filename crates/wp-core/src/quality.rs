//! How good the sound of a file is, as the badge after its title says it.
//!
//! There is no official scale; these are the names music services use:
//! *SQ* for lossless files (FLAC, ALAC, WAV ...), which hold every bit of
//! their source, *Hi-Res* for lossless with more than a CD has (16 bits,
//! 44.1 or 48 kHz), and *HQ* for compressed files of a high bit rate. Others
//! have no badge.
//!
//! It says what the file is, not where it came from: an MP3 saved as FLAC
//! is a lossless copy of an MP3.

use crate::paths;
use crate::track::{TrackInfo, TrackState};

/// A badge, from good to best.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Quality {
    /// Compressed, as good as MP3 at about 256 to 320 kbps.
    High,
    /// Nothing left out.
    Lossless,
    /// Lossless, and finer than a CD.
    HiRes,
}

/// From this on, in kbps of MP3, a compressed file is [`Quality::High`]
/// (the "V0" setting of MP3 is about 245 on average).
const HIGH_KBPS: i64 = 220;

/// The format of the song, and what 100 kbps of it are worth in MP3 (0 =
/// lossless). `None` if its name does not tell and its tags are not read.
fn format(t: &TrackInfo) -> Option<(&'static str, i64)> {
    // Only lossless files have bits per sample.
    let exact = t.bits >= 8;
    Some(match paths::extension_lower(&t.path).as_str() {
        ".flac" => ("FLAC", 0),
        // (Without: one of the compressed kinds, or not read yet.)
        ".wav" | ".wave" if exact => ("WAV", 0),
        ".aif" | ".aiff" if exact => ("AIFF", 0),
        ".alac" => ("ALAC", 0),
        ".m4a" | ".m4b" | ".mp4" | ".ogg" | ".oga" if t.state == TrackState::Unloaded => {
            return None
        }
        ".m4a" | ".m4b" | ".mp4" if exact => ("ALAC", 0),
        ".m4a" | ".m4b" | ".mp4" | ".aac" => ("AAC", 130),
        ".ogg" | ".oga" if exact => ("FLAC", 0),
        ".ogg" | ".oga" => ("OGG", 130),
        ".opus" => ("Opus", 170),
        ".mp3" => ("MP3", 100),
        ".wma" => ("WMA", 100),
        ".ac3" => ("AC3", 70),
        _ => return None,
    })
}

/// The badge of a song; `None` for an ordinary file, or one not known yet.
pub fn of(t: &TrackInfo) -> Option<Quality> {
    match format(t)?.1 {
        0 if t.bits > 16 || t.sample_rate > 48_000 => Some(Quality::HiRes),
        0 => Some(Quality::Lossless),
        worth => (i64::from(t.bitrate) * worth / 100 >= HIGH_KBPS).then_some(Quality::High),
    }
}

/// "FLAC · 16-bit · 44.1 kHz · 912 kbps": what is known of it.
pub fn details(t: &TrackInfo) -> String {
    let mut parts = Vec::new();
    if let Some((name, _)) = format(t) {
        parts.push(name.to_owned());
    }
    if t.bits > 0 {
        parts.push(format!("{}-bit", t.bits));
    }
    if t.sample_rate > 0 {
        parts.push(format!("{} kHz", f64::from(t.sample_rate) / 1000.0));
    }
    if t.bitrate > 0 {
        parts.push(format!("{} kbps", t.bitrate));
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(path: &str, bitrate: i32, sample_rate: i32, bits: i32) -> TrackInfo {
        TrackInfo {
            path: path.into(),
            bitrate,
            sample_rate,
            bits,
            state: TrackState::Loaded,
            ..TrackInfo::default()
        }
    }

    #[test]
    fn lossless_and_finer_than_a_cd() {
        for path in ["/m/a.FLAC", "a.wav", "a.aiff", "a.m4a", "a.ogg"] {
            assert_eq!(of(&song(path, 900, 44_100, 16)), Some(Quality::Lossless));
            assert_eq!(of(&song(path, 0, 48_000, 16)), Some(Quality::Lossless));
            assert_eq!(of(&song(path, 1500, 44_100, 24)), Some(Quality::HiRes));
            assert_eq!(of(&song(path, 3000, 96_000, 16)), Some(Quality::HiRes));
        }
        // Compressed WAV: its tags have no bits, or few.
        assert_eq!(of(&song("a.wav", 350, 44_100, 4)), None);
        assert_eq!(of(&song("a.wav", 0, 0, 0)), None);
    }

    #[test]
    fn compressed_by_bit_rate_and_format() {
        let high = |path: &str, kbps| match of(&song(path, kbps, 44_100, 0)) {
            None => false,
            q => {
                assert_eq!(q, Some(Quality::High), "{path} {kbps}");
                true
            }
        };
        assert!(high("a.mp3", 320) && high("a.mp3", 256) && high("a.mp3", 245));
        assert!(!high("a.mp3", 192) && !high("a.mp3", 0) && !high("a.mp3", -5));
        assert!(high("a.m4a", 256) && !high("a.m4a", 128)); // AAC
        assert!(high("a.ogg", 192) && !high("a.ogg", 160));
        assert!(high("a.opus", 160) && !high("a.opus", 96));
        assert!(high("a.mp3", i32::MAX));
        // A high sample rate does not make a compressed file Hi-Res.
        assert!(high("a.m4a", 320));
        assert_eq!(of(&song("a.aac", 320, 96_000, 0)), Some(Quality::High));
    }

    #[test]
    fn says_nothing_it_does_not_know() {
        assert_eq!(of(&TrackInfo::default()), None);
        assert_eq!(of(&song("a.xyz", 320, 44_100, 0)), None);
        // AAC or ALAC? The tags will tell.
        let mut t = song("a.m4a", 900, 44_100, 0);
        t.state = TrackState::Unloaded;
        assert_eq!(of(&t), None);
    }

    #[test]
    fn the_details() {
        let d = |path, kbps, hz, bits| details(&song(path, kbps, hz, bits));
        assert_eq!(
            d("a.flac", 912, 44_100, 16),
            "FLAC · 16-bit · 44.1 kHz · 912 kbps"
        );
        assert_eq!(d("a.mp3", 320, 48_000, 0), "MP3 · 48 kHz · 320 kbps");
        assert_eq!(d("a.mp3", 0, 0, 0), "MP3");
    }
}
