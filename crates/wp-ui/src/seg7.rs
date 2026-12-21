//! The seven-segment display of the LCD and the mini window (geometry from
//! `tokens.json` → `sevenSegment`), and the time formats the design uses.
//!
//! Glyph cell 10 × 18 units, advance 12.6, colon advance 5, the whole run
//! skewed by −5° (the top leans right). Unlit segments are drawn in the
//! "off" colour (ghost segments).

/// One glyph of a seven-segment run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Glyph {
    /// A digit (or '-') at `x` units: bit i lit = segment polygon i.
    Digit {
        /// Left edge in units.
        x: f32,
        /// Lit-segment mask.
        lit: u8,
    },
    /// A colon at `x` units: two 2 × 2.2 squares.
    Colon {
        /// Left edge in units.
        x: f32,
    },
}

/// Units per glyph cell height.
pub const CELL_H: f32 = 18.0;
/// Advance of a digit in units.
pub const DIGIT_ADVANCE: f32 = 12.6;
/// Advance of a colon in units.
pub const COLON_ADVANCE: f32 = 5.0;
/// Horizontal skew in degrees (negative: the top leans right).
pub const SKEW_DEG: f32 = -5.0;
/// The colon squares: (x offset, y, w, h) in units.
pub const COLON_DOTS: [(f32, f32, f32, f32); 2] = [(0.2, 4.6, 2.0, 2.2), (0.2, 11.4, 2.0, 2.2)];

/// The polygons of the seven segments (a..g) in units.
pub fn segment_polygons() -> &'static [&'static [(f32, f32)]; 7] {
    &crate::theme::SEG_POLYS
}

/// Lays out `text` (digits, ':' and '-'; anything else is skipped).
/// Returns the glyphs and the total width in units (as the mockup: the
/// run starts at x = 2 and the width drops the last 0.6 of advance).
pub fn layout(text: &str) -> (Vec<Glyph>, f32) {
    let mut x = 2.0f32;
    let mut out = Vec::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            ':' => {
                out.push(Glyph::Colon { x });
                x += COLON_ADVANCE;
            }
            '-' => {
                out.push(Glyph::Digit {
                    x,
                    lit: crate::theme::SEG_DASH,
                });
                x += DIGIT_ADVANCE;
            }
            '0'..='9' => {
                let d = ch as usize - '0' as usize;
                out.push(Glyph::Digit {
                    x,
                    lit: crate::theme::SEG_DIGITS[d],
                });
                x += DIGIT_ADVANCE;
            }
            _ => {}
        }
    }
    (out, x - 0.6)
}

/// Width in DIPs of `text` drawn `height` DIPs tall.
pub fn width_for_height(text: &str, height: f32) -> f32 {
    layout(text).1 * height / CELL_H
}

/// Elapsed time for the LCD: `mm:ss` with a leading zero (`01:23`), or
/// `h:mm:ss` from one hour on.
pub fn lcd_time(seconds: u32) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Durations in lists and the LCD total: `m:ss` (`3:47`), `h:mm:ss` from one
/// hour on.
pub fn duration(seconds: u32) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Parses `m:ss` / `h:mm:ss` back to seconds.
pub fn parse_duration(s: &str) -> Option<u32> {
    let mut total = 0u32;
    let mut parts = 0;
    for p in s.trim().split(':') {
        if p.is_empty() || p.len() > 3 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        total = total.checked_mul(60)?.checked_add(p.parse::<u32>().ok()?)?;
        parts += 1;
    }
    (2..=3).contains(&parts).then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(lcd_time(83), "01:23");
        assert_eq!(lcd_time(3725), "1:02:05");
        assert_eq!(duration(227), "3:47");
        assert_eq!(duration(0), "0:00");
        assert_eq!(parse_duration("3:47"), Some(227));
        assert_eq!(parse_duration("54:08"), Some(3248));
        assert_eq!(parse_duration("1:00:00"), Some(3600));
        assert_eq!(parse_duration("3"), None);
        assert_eq!(parse_duration("a:bc"), None);
    }

    #[test]
    fn layout_matches_the_mockup() {
        let (g, w) = layout("01:23");
        assert_eq!(g.len(), 5);
        assert_eq!(
            g[2],
            Glyph::Colon {
                x: 2.0 + 2.0 * DIGIT_ADVANCE
            }
        );
        // 2 + 4 × 12.6 + 5 − 0.6
        assert!((w - 56.8).abs() < 1e-4);
        assert!((width_for_height("01:23", 15.0) - 47.333).abs() < 0.01);
        let (g, _) = layout("--:--");
        assert!(matches!(g[0], Glyph::Digit { lit, .. } if lit.count_ones() == 1));
        assert_eq!(segment_polygons().len(), 7);
    }

    #[test]
    fn digits_light_the_usual_segments() {
        // a = bit 0 … g = bit 6, as on every seven-segment display.
        let usual = [0x3f, 0x06, 0x5b, 0x4f, 0x66, 0x6d, 0x7d, 0x07, 0x7f, 0x6f];
        let (glyphs, _) = layout("0123456789");
        assert_eq!(glyphs.len(), 10);
        for (d, g) in glyphs.iter().enumerate() {
            let Glyph::Digit { x, lit } = *g else {
                panic!("digit {d} is {g:?}");
            };
            assert_eq!(lit, usual[d], "digit {d}");
            assert!((x - (2.0 + d as f32 * DIGIT_ADVANCE)).abs() < 1e-3);
        }
        // The dash is the middle bar only.
        let (g, _) = layout("-");
        assert_eq!(g[0], Glyph::Digit { x: 2.0, lit: 0x40 });
        // No two digits look alike.
        for a in 0..10 {
            for b in 0..a {
                assert_ne!(usual[a], usual[b]);
            }
        }
    }

    #[test]
    fn segments_stay_inside_the_glyph_cell() {
        for (i, poly) in segment_polygons().iter().enumerate() {
            assert!(poly.len() >= 4, "segment {i}");
            for &(x, y) in poly.iter() {
                assert!((0.0..=10.0).contains(&x), "segment {i}: x {x}");
                assert!((0.0..=CELL_H).contains(&y), "segment {i}: y {y}");
            }
        }
        // The cell leaves room before the next digit; the colon dots fit
        // in the colon's advance and the cell's height.
        const { assert!(DIGIT_ADVANCE > 10.0) };
        for (x, y, w, h) in COLON_DOTS {
            assert!(x >= 0.0 && x + w <= COLON_ADVANCE);
            assert!(y >= 0.0 && y + h <= CELL_H);
        }
    }

    #[test]
    fn layout_skips_what_it_cannot_show() {
        assert_eq!(layout(""), (vec![], 1.4));
        assert_eq!(layout("abc /時間\u{1F3B5}").0, vec![]);
        // Only the glyphs advance the pen.
        assert_eq!(layout(" 1 2 "), layout("12"));
        assert_eq!(layout("1h02m"), layout("102"));
        // Full-width digits are not digits here.
        assert_eq!(layout("１２").0, vec![]);
    }

    #[test]
    fn layout_widths() {
        let mut g = crate::geom::tests::Rng::new(21);
        for _ in 0..500 {
            let text: String = (0..g.below(12))
                .map(|_| b"0123456789:-"[g.below(12)] as char)
                .collect();
            let (glyphs, w) = layout(&text);
            assert_eq!(glyphs.len(), text.len());
            let colons = text.matches(':').count() as f32;
            let digits = text.len() as f32 - colons;
            let want = 2.0 + digits * DIGIT_ADVANCE + colons * COLON_ADVANCE - 0.6;
            assert!((w - want).abs() < 1e-3, "{text:?}");
            // Glyphs are in order, left to right, without overlap.
            let xs: Vec<f32> = glyphs
                .iter()
                .map(|g| match *g {
                    Glyph::Digit { x, .. } | Glyph::Colon { x } => x,
                })
                .collect();
            assert!(xs.windows(2).all(|p| p[1] >= p[0] + COLON_ADVANCE - 1e-3));
            // Drawn 15 tall (the LCD) and 36 tall: proportional.
            assert!((width_for_height(&text, 15.0) - w * 15.0 / 18.0).abs() < 1e-3);
            assert!((width_for_height(&text, 36.0) - 2.0 * w).abs() < 1e-3);
        }
        assert_eq!(width_for_height("12:34", 0.0), 0.0);
    }

    #[test]
    fn time_formats_at_the_boundaries() {
        for (s, lcd, dur) in [
            (0, "00:00", "0:00"),
            (9, "00:09", "0:09"),
            (59, "00:59", "0:59"),
            (60, "01:00", "1:00"),
            (599, "09:59", "9:59"),
            (600, "10:00", "10:00"),
            (3599, "59:59", "59:59"),
            (3600, "1:00:00", "1:00:00"),
            (3661, "1:01:01", "1:01:01"),
            (35_999, "9:59:59", "9:59:59"),
            (36_000, "10:00:00", "10:00:00"),
            (359_999, "99:59:59", "99:59:59"),
            (360_000, "100:00:00", "100:00:00"),
            (u32::MAX, "1193046:28:15", "1193046:28:15"),
        ] {
            assert_eq!(lcd_time(s), lcd, "{s}");
            assert_eq!(duration(s), dur, "{s}");
        }
        // Every time the LCD shows can be drawn in full.
        for s in [0, 59, 3599, 3600, 86_399] {
            let t = lcd_time(s);
            assert_eq!(layout(&t).0.len(), t.len());
        }
    }

    #[test]
    fn durations_round_trip() {
        let mut g = crate::geom::tests::Rng::new(22);
        let mut values = vec![0, 1, 59, 60, 61, 3599, 3600, 3601, 86_400, 3_599_999];
        values.extend((0..2000).map(|_| g.below(3_600_000) as u32));
        for s in values {
            assert_eq!(parse_duration(&duration(s)), Some(s), "{s}");
            assert_eq!(parse_duration(&lcd_time(s)), Some(s), "{s}");
        }
        assert_eq!(parse_duration("  3:47\t"), Some(227));
        assert_eq!(parse_duration("999:59:59"), Some(999 * 3600 + 3599));
    }

    #[test]
    fn parse_duration_rejects_what_is_not_a_time() {
        for bad in [
            "",
            " ",
            ":",
            "::",
            "3:",
            ":47",
            "1::2",
            "1:2:3:4",
            "347",
            "3.47",
            "3:47.5",
            "-3:47",
            "+3:47",
            "3 :47",
            "3: 47",
            "1e3:00",
            "0x1:00",
            "1000:00",
            "１:００",
            "3:47 pm",
            "3:47\n1:00",
        ] {
            assert_eq!(parse_duration(bad), None, "{bad:?}");
        }
    }
}
