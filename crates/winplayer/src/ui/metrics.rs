//! Sizes of the main window and the arithmetic of its stretch layout.
//!
//! The design is 340 DIPs wide; that is the minimum. A wider window keeps
//! every design measure and hands the extra width (the *stretch*) to the
//! parts that hold text: nothing here depends on Windows, so it is tested
//! on every platform.

/// Design (and minimum) width of the main window, DIPs.
pub const MIN_W: f32 = 340.0;
/// Minimum height of the main window, DIPs.
pub const MIN_H: f32 = 480.0;
/// Height of the main window when none is saved, DIPs.
pub const DEFAULT_H: f32 = 640.0;
/// Largest saved width or height taken seriously, DIPs.
const MAX_SAVED: f32 = 4000.0;

/// The artist column of a Songs / History row at the design width.
const ARTIST_W: f32 = 84.0;
/// Widest the artist column grows.
const ARTIST_MAX_W: f32 = 240.0;
/// Widest box of a line in the Lyrics view.
const LYRIC_MAX_W: f32 = 520.0;

/// Extra width over the design for a client width `w` (never negative).
pub fn stretch(w: f32) -> f32 {
    (w - MIN_W).max(0.0)
}

/// The width to start with for a saved `window.main.w` (`None` = no such
/// key: a settings file of an older version or of the C++ app). Anything
/// that is not a usable width gives the design width.
pub fn start_width(saved: Option<f64>) -> f32 {
    match saved.map(|w| w as f32) {
        Some(w) if w.is_finite() && w <= MAX_SAVED => w.round().max(MIN_W),
        _ => MIN_W,
    }
}

/// The height to start with for a saved `window.main.h`; `None` when it
/// is missing or not a usable height (the caller then uses
/// [`DEFAULT_H`]).
pub fn start_height(saved: Option<f64>) -> Option<f32> {
    saved
        .map(|h| h as f32)
        .filter(|h| h.is_finite() && *h >= MIN_H && *h <= MAX_SAVED)
}

/// Width of the artist column of a Songs / History row whose list is
/// `stretch` wider than the design: it takes two fifths of the extra
/// width (the title takes the rest), up to a limit.
pub fn artist_column(stretch: f32) -> f32 {
    (ARTIST_W + (stretch.max(0.0) * 0.4).round()).min(ARTIST_MAX_W)
}

/// Width of a line's box in a Lyrics view `view_w` wide: 8 of margin each
/// side, up to a limit (the lines stay a centred column in a wide window).
pub fn lyric_line(view_w: f32) -> f32 {
    (view_w - 16.0).clamp(0.0, LYRIC_MAX_W)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stretch_is_zero_at_and_below_the_design_width() {
        assert_eq!(stretch(340.0), 0.0);
        assert_eq!(stretch(300.0), 0.0);
        assert_eq!(stretch(500.0), 160.0);
    }

    #[test]
    fn start_width_defaults_to_the_design_width() {
        // No key: an older settings file, or the C++ app's.
        assert_eq!(start_width(None), 340.0);
        assert_eq!(start_width(Some(f64::NAN)), 340.0);
        assert_eq!(start_width(Some(f64::INFINITY)), 340.0);
        assert_eq!(start_width(Some(1e9)), 340.0);
    }

    #[test]
    fn start_width_clamps_to_the_minimum() {
        assert_eq!(start_width(Some(0.0)), 340.0);
        assert_eq!(start_width(Some(-50.0)), 340.0);
        assert_eq!(start_width(Some(339.6)), 340.0);
        assert_eq!(start_width(Some(340.0)), 340.0);
        assert_eq!(start_width(Some(512.4)), 512.0);
        assert_eq!(start_width(Some(4000.0)), 4000.0);
    }

    #[test]
    fn start_height_keeps_the_old_rule() {
        assert_eq!(start_height(None), None);
        assert_eq!(start_height(Some(479.0)), None);
        assert_eq!(start_height(Some(480.0)), Some(480.0));
        assert_eq!(start_height(Some(4001.0)), None);
        assert_eq!(start_height(Some(f64::NAN)), None);
    }

    #[test]
    fn width_survives_a_settings_round_trip() {
        use wp_core::settings::Settings;
        let dir = std::env::temp_dir().join(format!("wp-metrics-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.ini");
        let path = file.to_str().unwrap();

        // An old file without the key still loads and gives the default.
        std::fs::write(&file, "window.main.h=700\nwindow.main.x=10\n").unwrap();
        let mut st = Settings::new();
        st.load(path).unwrap();
        let saved = st
            .has("window.main.w")
            .then(|| st.get_double("window.main.w", 0.0));
        assert_eq!(start_width(saved), 340.0);
        assert_eq!(
            start_height(Some(st.get_double("window.main.h", 0.0))),
            Some(700.0)
        );

        // Saving the width keeps the other keys and reads back.
        st.set_double("window.main.w", 512.0);
        st.save().unwrap();
        let mut again = Settings::new();
        again.load(path).unwrap();
        assert_eq!(again.get_int("window.main.x", 0), 10);
        assert_eq!(again.get_double("window.main.h", 0.0), 700.0);
        let saved = again
            .has("window.main.w")
            .then(|| again.get_double("window.main.w", 0.0));
        assert_eq!(start_width(saved), 512.0);

        // A hand-edited, too small value is clamped.
        again.set("window.main.w", "120");
        assert_eq!(
            start_width(Some(again.get_double("window.main.w", 0.0))),
            340.0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn artist_column_grows_with_the_list() {
        assert_eq!(artist_column(0.0), 84.0);
        assert_eq!(artist_column(-3.0), 84.0);
        assert_eq!(artist_column(160.0), 148.0);
        assert_eq!(artist_column(460.0), 240.0);
        // The title always gets the larger share of the extra width.
        for s in [10.0f32, 100.0, 300.0, 1000.0] {
            assert!(artist_column(s) - 84.0 <= s * 0.5);
        }
    }

    #[test]
    fn lyric_line_is_the_design_width_at_340() {
        // The view is 338 wide at the design width: 322, as the mockup.
        assert_eq!(lyric_line(338.0), 322.0);
        assert_eq!(lyric_line(498.0), 482.0);
        assert_eq!(lyric_line(798.0), 520.0);
        assert_eq!(lyric_line(4.0), 0.0);
    }
}
