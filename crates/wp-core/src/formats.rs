//! Which files count as audio. This is the single list used by folder scans,
//! playlist expansion and the file dialogs; `wp-audio` must be able to open
//! every extension listed here (natively, or through Media Foundation on
//! Windows for the ones marked below).

/// Lower-case extensions with the leading dot, sorted.
///
/// `.ac3`, `.opus` and `.wma` are decoded by Media Foundation on Windows only;
/// elsewhere such files are listed but fail to open and show as unplayable.
pub const AUDIO_EXTENSIONS: &[&str] = &[
    ".aac", ".ac3", ".aif", ".aiff", ".alac", ".flac", ".m4a", ".m4b", ".mp3", ".mp4", ".oga",
    ".ogg", ".opus", ".wav", ".wave", ".wma",
];

/// The extension of `path` (text after the last dot of the file name), as
/// written, with the leading dot; empty if there is none. Lexical: accepts
/// both `/` and `\` separators and keeps dot-files whole.
fn extension(path: &str) -> &str {
    let name = match path.rfind(['/', '\\']) {
        Some(sep) => &path[sep + 1..],
        None => path,
    };
    match name.rfind('.') {
        Some(dot) if dot > 0 => &name[dot..],
        _ => "",
    }
}

/// [`extension`] lower-cased (ASCII). The public, path-aware version is
/// `paths::extension_lower`.
pub(crate) fn extension_lower(path: &str) -> String {
    extension(path).to_ascii_lowercase()
}

/// True if `path` has one of [`AUDIO_EXTENSIONS`] (ASCII case-insensitive).
/// Runs for every file of a folder scan, so it does not allocate.
pub fn is_supported_audio(path: &str) -> bool {
    let ext = extension(path).as_bytes();
    const MAX: usize = 8; // longer than every listed extension
    if ext.len() < 2 || ext.len() > MAX {
        return false;
    }
    let mut buf = [0u8; MAX];
    let lower = &mut buf[..ext.len()];
    lower.copy_from_slice(ext);
    lower.make_ascii_lowercase();
    AUDIO_EXTENSIONS
        .binary_search_by(|e| e.as_bytes().cmp(lower))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_are_sorted_lowercase_and_unique() {
        for e in AUDIO_EXTENSIONS {
            assert!(e.len() <= 8, "is_supported_audio's buffer: {e}");
        }
        for w in AUDIO_EXTENSIONS.windows(2) {
            assert!(w[0] < w[1], "{} must sort before {}", w[0], w[1]);
        }
        for e in AUDIO_EXTENSIONS {
            assert!(e.starts_with('.') && *e == e.to_ascii_lowercase());
        }
    }

    #[test]
    fn extension_lower_is_lexical() {
        assert_eq!(extension_lower("C:\\Music\\夜曲.FLAC"), ".flac");
        assert_eq!(extension_lower("/m/a.b/song.Mp3"), ".mp3");
        assert_eq!(extension_lower("/m/a.b/song"), "");
        assert_eq!(extension_lower(".hidden"), "");
        assert_eq!(extension_lower("x."), ".");
        assert_eq!(extension_lower(""), "");
    }

    #[test]
    fn supported_audio_by_extension() {
        assert!(is_supported_audio("a.mp3"));
        assert!(is_supported_audio("D:\\歌\\b.WMA"));
        assert!(is_supported_audio("/x/c.m4a"));
        assert!(!is_supported_audio("a.txt"));
        assert!(!is_supported_audio("a.cue"));
        assert!(!is_supported_audio("mp3"));
        assert!(!is_supported_audio(""));
        assert!(!is_supported_audio("a."));
        assert!(!is_supported_audio("/m/.mp3")); // a dot-file
        assert!(!is_supported_audio("a.mp3.part"));
        assert!(!is_supported_audio("a.ｍｐ３")); // fullwidth: not ASCII
        assert!(!is_supported_audio("a.mp3\\"));
        assert!(is_supported_audio("夜曲.FlAc"));
        assert!(is_supported_audio("C:\\m.b\\x.WAVE"));
    }
}
