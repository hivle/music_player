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
/// Smallest window with the side list open: most names fit in both lists.
pub const SIDE_MIN: (f32, f32) = (520.0, 560.0);
/// Height of the main window when none is saved, DIPs.
pub const DEFAULT_H: f32 = 640.0;
/// Largest saved width or height taken seriously, DIPs.
const MAX_SAVED: f32 = 4000.0;

/// The artist column of a Songs / History row at the design width.
const ARTIST_W: f32 = 84.0;
/// Widest the artist column grows.
const ARTIST_MAX_W: f32 = 240.0;
/// Jumping bars in the LCD at the design width, and at most.
const LCD_BARS: usize = 11;
const LCD_BARS_MAX: usize = 20;
/// Widest box of a line in the Lyrics view.
const LYRIC_MAX_W: f32 = 520.0;

/// A list narrower than this shows no artists beside the titles.
pub const ARTIST_LIST_W: f32 = 290.0;

/// What the side list and the songs beside it have at least.
const SIDE_LEAST: f32 = 150.0;
const SONGS_LEAST: f32 = 240.0;

/// Width of the side list (with the line at its right) in a window `w` wide:
/// as `chosen` with the mouse, or two fifths, but no less and no more than
/// names need.
pub fn side_width(w: f32, chosen: Option<f32>) -> f32 {
    match chosen {
        Some(c) => c.min(w - SONGS_LEAST).max(SIDE_LEAST).round(),
        None => (w * 0.4).round().clamp(SIDE_LEAST, 280.0),
    }
}

/// Width of the side list that opens beside songs `w` wide, which keep that
/// width: the [`side_width`] of the window with both.
pub fn side_added(w: f32, chosen: Option<f32>) -> f32 {
    match chosen {
        Some(c) => c.max(SIDE_LEAST).round(),
        None => (w * 2.0 / 3.0).round().clamp(SIDE_LEAST, 280.0),
    }
}

/// Height of the update banner (the info bar under the title bar), DIPs,
/// with its top and bottom lines.
pub const BANNER_H: f32 = 24.0;

/// Height the update banner takes in the main window: [`BANNER_H`] while
/// there is a notice to show, nothing otherwise.
pub fn banner_height(notice: bool) -> f32 {
    if notice {
        BANNER_H
    } else {
        0.0
    }
}

/// Client y of the main window's bands, top to bottom (the 1px window
/// border included, so the title bar starts at 1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bands {
    /// The update banner (its height is the `banner` given to [`bands`]).
    pub banner: f32,
    /// Header (cover, title, LCD, lyric line), 104 tall.
    pub header: f32,
    /// Play bar, 62 tall.
    pub play_bar: f32,
    /// Tabs (24 tall) or the Lyrics view bar (30 tall).
    pub tabs: f32,
    /// List toolbar, 28 tall.
    pub toolbar: f32,
    /// The list (1 under the toolbar's edge line).
    pub list: f32,
    /// The Lyrics view (1 under the view bar).
    pub lyrics: f32,
    /// The bottom strip, 24 tall: the list and the Lyrics view end here.
    pub strip: f32,
}

/// The bands of a main window `h` high whose update banner is `banner`
/// high (see [`banner_height`]). Everything under the title bar moves down
/// by the banner; the bottom strip stays, so the list and the Lyrics view
/// absorb it (never below nothing: `strip` is at least their top).
pub fn bands(h: f32, banner: f32) -> Bands {
    let banner_top = 29.0;
    let header = banner_top + banner.max(0.0);
    let list = header + 218.0;
    let lyrics = header + 196.0;
    Bands {
        banner: banner_top,
        header,
        play_bar: header + 104.0,
        tabs: header + 166.0,
        toolbar: header + 190.0,
        list,
        lyrics,
        strip: (h - 25.0).max(list),
    }
}

/// Where the parts of the update banner go across a client width `w`
/// (client x, left and right edge of each).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BannerParts {
    /// The info icon, 14 wide.
    pub icon: (f32, f32),
    /// The text; it ellipsizes inside this.
    pub text: (f32, f32),
    /// The "Download" link's box (its text plus 3 each side), if there is
    /// a link.
    pub link: Option<(f32, f32)>,
    /// The × box, 16 wide, on the right gutter.
    pub close: (f32, f32),
}

/// Lays the update banner out: the icon on the left gutter, the × on the
/// right one, the link (`link_w` = width of its text, `None` = no link)
/// left of the ×, and the text in what is left. The link and the × keep
/// their size at any width; only the text gives way.
pub fn banner_parts(w: f32, link_w: Option<f32>) -> BannerParts {
    let w = w.max(MIN_W);
    let close_r = w - 9.0;
    let close = (close_r - 16.0, close_r);
    let link = link_w.map(|lw| {
        let r = close.0 - 6.0;
        (r - lw.max(0.0).ceil() - 6.0, r)
    });
    let text_l = 28.0;
    let text_r = link.map_or(close.0, |l| l.0) - 10.0;
    BannerParts {
        icon: (9.0, 23.0),
        text: (text_l, text_r.max(text_l)),
        link,
        close,
    }
}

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

/// How many jumping bars stand in the LCD of a window `stretch` wider than
/// the design: they take a quarter of the extra width (NEXT takes the
/// rest), up to a limit.
pub fn lcd_bars(stretch: f32) -> usize {
    let more = (stretch.max(0.0) * 0.25 / 4.0) as usize;
    (LCD_BARS + more).min(LCD_BARS_MAX)
}

/// Width of a line's box in a Lyrics view `view_w` wide: 8 of margin each
/// side, up to a limit (the lines stay a centred column in a wide window).
pub fn lyric_line(view_w: f32) -> f32 {
    (view_w - 16.0).clamp(0.0, LYRIC_MAX_W)
}

/// Lyrics without times: about which of `n` lines is sung `pos` seconds
/// into a song of `duration` seconds, taking them as evenly spread. 0 while
/// the length is unknown.
pub fn plain_line(pos: f64, duration: f64, n: usize) -> usize {
    if n == 0 || duration.is_nan() || duration <= 0.0 {
        return 0;
    }
    // The cast saturates (and NaN becomes 0).
    ((pos / duration * n as f64) as usize).min(n - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_lyrics_follow_the_position() {
        assert_eq!(plain_line(0.0, 200.0, 50), 0);
        assert_eq!(plain_line(3.9, 200.0, 50), 0);
        assert_eq!(plain_line(4.0, 200.0, 50), 1);
        assert_eq!(plain_line(100.0, 200.0, 50), 25);
        // The end, and past it.
        assert_eq!(plain_line(200.0, 200.0, 50), 49);
        assert_eq!(plain_line(1e9, 200.0, 50), 49);
        // Nothing to go by.
        assert_eq!(plain_line(60.0, 0.0, 50), 0);
        assert_eq!(plain_line(60.0, -1.0, 50), 0);
        assert_eq!(plain_line(60.0, f64::NAN, 50), 0);
        assert_eq!(plain_line(f64::NAN, 200.0, 50), 0);
        assert_eq!(plain_line(-5.0, 200.0, 50), 0);
        assert_eq!(plain_line(5.0, 200.0, 0), 0);
    }

    #[test]
    fn the_bars_get_a_little_of_a_wider_lcd() {
        assert_eq!(lcd_bars(0.0), 11);
        assert_eq!(lcd_bars(-20.0), 11);
        assert_eq!(lcd_bars(15.0), 11);
        assert_eq!(lcd_bars(16.0), 12);
        assert_eq!(lcd_bars(144.0), 20);
        assert_eq!(lcd_bars(3000.0), 20);
        for x in 0..600 {
            let (bars, x) = (lcd_bars(x as f32), x as f32);
            let more = wp_ui::bars::width(bars) - wp_ui::bars::width(11);
            assert!(more <= x * 0.25, "NEXT gets three quarters: {x} {more}");
        }
    }

    #[test]
    fn the_side_list_leaves_room_for_the_songs() {
        let sizes = (side_added(MIN_W, None), side_width(567.0, None));
        assert_eq!(sizes, (227.0, 227.0));
        for w in MIN_W as i32..3000 {
            let w = w as f32;
            for chosen in [None, Some(10.0), Some(200.0), Some(700.0)] {
                assert!(w - side_width(w, chosen) >= 190.0, "{w}");
                // Opened and folded away, a window is as it was.
                let by = side_added(w, chosen);
                assert_eq!(side_width(w + by, chosen), by, "{w}");
            }
        }
        // Dragged too far to either side.
        assert_eq!(side_width(SIDE_MIN.0, Some(0.0)), 150.0);
        assert_eq!(side_width(SIDE_MIN.0, Some(500.0)), 280.0);
    }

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
    fn no_banner_is_the_design_layout() {
        assert_eq!(banner_height(false), 0.0);
        assert_eq!(banner_height(true), BANNER_H);
        // Mockup y + 1 (the window border): 28, 132, 194, 218, 246 / 224,
        // and the strip at 614 of 640.
        assert_eq!(
            bands(640.0, banner_height(false)),
            Bands {
                banner: 29.0,
                header: 29.0,
                play_bar: 133.0,
                tabs: 195.0,
                toolbar: 219.0,
                list: 247.0,
                lyrics: 225.0,
                strip: 615.0,
            }
        );
    }

    #[test]
    fn the_banner_moves_everything_but_the_strip() {
        for h in [MIN_H, DEFAULT_H, 900.0] {
            let (a, b) = (bands(h, 0.0), bands(h, BANNER_H));
            assert_eq!(b.banner, a.banner, "the banner sits under the title bar");
            assert_eq!(b.header, a.banner + BANNER_H);
            for (with, without) in [
                (b.header, a.header),
                (b.play_bar, a.play_bar),
                (b.tabs, a.tabs),
                (b.toolbar, a.toolbar),
                (b.list, a.list),
                (b.lyrics, a.lyrics),
            ] {
                assert_eq!(with, without + BANNER_H);
            }
            // The window does not grow: the list and the Lyrics view give
            // up the banner's height.
            assert_eq!(b.strip, a.strip);
            assert_eq!(b.strip - b.list, a.strip - a.list - BANNER_H);
            assert_eq!(b.strip - b.lyrics, a.strip - a.lyrics - BANNER_H);
        }
    }

    #[test]
    fn the_list_keeps_rows_at_the_minimum_height_with_the_banner() {
        let b = bands(MIN_H, BANNER_H);
        // 480 high: 184 of list (eight 22px rows), as 208 without.
        assert_eq!(b.strip - b.list, 184.0);
        assert_eq!(bands(MIN_H, 0.0).strip - bands(MIN_H, 0.0).list, 208.0);
        // A window squeezed below the minimum never gets a negative list.
        let tiny = bands(100.0, BANNER_H);
        assert_eq!(tiny.strip, tiny.list);
        // A nonsense banner height is no banner.
        assert_eq!(bands(640.0, -5.0), bands(640.0, 0.0));
    }

    #[test]
    fn banner_parts_at_the_design_width() {
        let p = banner_parts(340.0, Some(52.0));
        assert_eq!(p.icon, (9.0, 23.0));
        // × on the gutter (mockup x 330), link 6 left of it, text 10 left
        // of the link.
        assert_eq!(p.close, (315.0, 331.0));
        assert_eq!(p.link, Some((251.0, 309.0)));
        assert_eq!(p.text, (28.0, 241.0));
        // No download page: the text runs up to the ×.
        let p = banner_parts(340.0, None);
        assert_eq!(p.link, None);
        assert_eq!(p.text, (28.0, 305.0));
    }

    #[test]
    fn banner_link_and_close_stay_on_the_right_at_any_width() {
        for w in [340.0f32, 341.0, 520.0, 1200.0] {
            let p = banner_parts(w, Some(52.4));
            let link = p.link.unwrap();
            assert_eq!(p.close, (w - 25.0, w - 9.0));
            assert_eq!(link.1, w - 31.0);
            assert_eq!(link.1 - link.0, 59.0, "the link is never squeezed");
            assert_eq!(p.text.0, 28.0);
            assert_eq!(p.text.1, link.0 - 10.0, "the text takes the rest");
            assert!(p.icon.1 < p.text.0 && p.text.1 < link.0 && link.1 < p.close.0);
        }
        // Below the minimum width the layout is the minimum's.
        assert_eq!(
            banner_parts(200.0, Some(52.0)),
            banner_parts(340.0, Some(52.0))
        );
        // A link too wide for the window leaves the text empty, not
        // inverted.
        let p = banner_parts(340.0, Some(400.0));
        assert_eq!(p.text, (28.0, 28.0));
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
