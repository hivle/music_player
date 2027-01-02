//! How a skin gets its colours from the light or the dark theme. Used by
//! `build.rs`, and by the tests of the tables it makes.

use super::json::{parse_css_color, Value};

/// Hue (0..360), saturation and lightness of an 8-bit colour.
fn hsl([r, g, b]: [f32; 3]) -> [f32; 3] {
    let (r, g, b) = (r / 255.0, g / 255.0, b / 255.0);
    let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
    let (l, d) = ((hi + lo) / 2.0, hi - lo);
    if d < 1e-6 {
        return [210.0, 0.0, l];
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if hi == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if hi == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    [h * 60.0, s, l]
}

fn rgb([h, s, l]: [f32; 3]) -> [f32; 3] {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h.rem_euclid(360.0) / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r, g, b].map(|v| ((v + m) * 255.0).round().clamp(0.0, 255.0))
}

/// A skin of `tokens.json` (`skins`): the light or the dark theme with its
/// blues in other hues, and some values of its own.
pub struct Skin<'a> {
    pub base: &'a str,
    pub v: &'a Value,
}

impl Skin<'_> {
    /// `text` (a CSS colour of the base theme, of the role `role`) in this skin.
    pub fn css(&self, text: &str, role: &str) -> String {
        // The quality badges are told apart by their colours.
        if matches!(role, "hiRes" | "sq" | "hq") {
            return text.to_owned();
        }
        let Some(c) = parse_css_color(text) else {
            return text.to_owned();
        };
        let [h, s, l] = hsl([c[0], c[1], c[2]]);
        // Reds (close, muted) and yellows (folder, notice) are what they are.
        if s > 0.12 && !(130.0..=275.0).contains(&h) {
            return text.to_owned();
        }
        let lcd = role.starts_with("lcd") || role.starts_with("bars");
        let vivid = s > 0.48 && (0.16..0.88).contains(&l) && c[3] > 0.5;
        let kind = match (lcd, vivid) {
            (true, _) => "display",
            (_, true) => "accent",
            _ => "chrome",
        };
        // (Nothing said: as in the base theme.)
        let Some(r) = self.v.get(kind) else {
            return text.to_owned();
        };
        let num = |k: &str, or: f64| r.get(k).and_then(Value::as_f64).unwrap_or(or) as f32;
        let s = (s * num("sat", 1.0) + num("addSat", 0.0)).clamp(0.0, 1.0);
        // Dark parts are made darker, light ones stay readable.
        let l = if l < 0.5 {
            l * num("dark", 1.0)
        } else {
            l * num("light", 1.0)
        };
        let [r, g, b] = rgb([num("hue", f64::from(h)), s, l.clamp(0.0, 1.0)]);
        format!("rgba({r},{g},{b},{})", c[3])
    }
}
