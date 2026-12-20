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
}
