//! What a skin has besides its colours: hills behind the header, stars, the
//! grain of wood, petals, and the shape of the knobs. All of it is drawn
//! behind the text and faint enough to read over.

use crate::geom::Rect;
use crate::paint::{Fill, Painter, Stroke};
use crate::skin::State;
use crate::theme::{Mode, Rgba, Variant, C};

const HILLS_FAR: &str =
    "M0 40 C40 18 80 26 120 34 C170 44 210 8 262 16 C300 22 320 34 340 30 L340 104 L0 104 Z";
const HILLS_NEAR: &str =
    "M0 74 C50 60 100 66 150 58 C210 46 250 36 300 34 C318 34 330 36 340 36 L340 104 L0 104 Z";
/// A pine, 16 × 26, its foot at (0, 0).
const PINE: &str = "M0 -26 L4.5 -17 L2.6 -17 L6.4 -10 L3.8 -10 L8 -3 L1.2 -3 L1.2 0 L-1.2 0 L-1.2 -3 L-8 -3 L-3.8 -10 L-6.4 -10 L-2.6 -17 L-4.5 -17 Z";
/// Where they stand: x from the right edge, y, size.
const PINES: [(f32, f32, f32); 8] = [
    (14.0, 43.0, 1.35),
    (31.0, 43.0, 0.95),
    (46.0, 43.0, 1.2),
    (62.0, 43.0, 0.75),
    (86.0, 43.0, 1.0),
    (100.0, 43.0, 0.7),
    (124.0, 43.0, 0.85),
    (4.0, 74.0, 0.8),
];
/// An upright leaf around (0, 0), 17 high, and its veins.
const LEAF_UP: &str = "M0 -9 C4.6 -5.6 6.4 -1 4.8 2.8 C3.7 5.2 1.7 6 0.6 6.2 L0.6 8.6 L-0.6 8.6 L-0.6 6.2 C-1.7 6 -3.7 5.2 -4.8 2.8 C-6.4 -1 -4.6 -5.6 0 -9 Z";
const LEAF_UP_VEINS: &str =
    "M0 -6 V8 M0 -0.6 L2.8 -3 M0 -0.6 L-2.8 -3 M0 3.2 L3.2 0.6 M0 3.2 L-3.2 0.6";
/// A petal around (0, 0), about 8 × 6.
const PETAL: &str = "M-4 0 C-3 -4 2 -4 4 -1.6 L3 0 L4 1.6 C2 4 -3 4 -4 0 Z";
/// Five of them around (0, 0), 15 wide.
const BLOSSOM: &str = "M0 -1 C-4.2 -3.4 -3.4 -7.4 -0.9 -7.4 L0 -6.4 L0.9 -7.4 C3.4 -7.4 4.2 -3.4 0 -1 Z M1 -0.3 C2 -5 6 -5.4 6.8 -3.1 L6.1 -2 L7.3 -1.4 C8.1 1 4.6 3 1 -0.3 Z M0.6 0.8 C5.4 0.3 7 4 5.1 5.5 L3.9 5.2 L3.7 6.5 C1.6 7.9 -1.3 5.2 0.6 0.8 Z M-0.6 0.8 C1.3 5.2 -1.6 7.9 -3.7 6.5 L-3.9 5.2 L-5.1 5.5 C-7 4 -5.4 0.3 -0.6 0.8 Z M-1 -0.3 C-4.6 3 -8.1 1 -7.3 -1.4 L-6.1 -2 L-6.8 -3.1 C-6 -5.4 -2 -5 -1 -0.3 Z";
/// x from the right edge, y, size, turn (degrees), strength.
const PETALS: [(f32, f32, f32, f32, f32); 13] = [
    (14.0, 12.0, 1.5, 25.0, 0.9),
    (34.0, 34.0, 1.1, 80.0, 0.8),
    (56.0, 10.0, 1.0, 140.0, 0.7),
    (76.0, 28.0, 1.35, 15.0, 0.7),
    (22.0, 56.0, 0.9, 200.0, 0.8),
    (100.0, 6.0, 0.8, 60.0, 0.6),
    (118.0, 36.0, 1.0, 110.0, 0.5),
    (148.0, 14.0, 1.2, 330.0, 0.5),
    (176.0, 38.0, 0.8, 45.0, 0.4),
    (206.0, 8.0, 0.9, 170.0, 0.4),
    (240.0, 32.0, 0.8, 20.0, 0.3),
    (6.0, 84.0, 1.1, 300.0, 0.7),
    (60.0, 99.0, 0.9, 75.0, 0.6),
];
/// x from the right edge, y, size, strength.
const STARS: [(f32, f32, f32, f32); 22] = [
    (39.2, 75.1, 1.0, 0.72),
    (15.9, 94.6, 1.0, 0.36),
    (171.2, 36.9, 1.0, 0.44),
    (305.3, 55.0, 1.0, 0.63),
    (103.8, 80.1, 2.0, 0.33),
    (228.7, 99.7, 1.0, 0.65),
    (30.4, 60.5, 1.4, 0.27),
    (245.4, 35.0, 1.0, 0.50),
    (141.5, 6.5, 2.0, 0.27),
    (164.9, 84.0, 1.0, 0.79),
    (187.9, 14.1, 1.4, 0.31),
    (145.7, 15.8, 1.4, 0.41),
    (151.7, 99.9, 1.0, 0.79),
    (151.9, 49.3, 2.0, 0.42),
    (93.3, 47.5, 1.0, 0.31),
    (272.0, 53.6, 1.0, 0.59),
    (166.8, 34.5, 1.0, 0.52),
    (171.9, 55.3, 1.4, 0.45),
    (260.2, 77.7, 2.0, 0.57),
    (15.2, 31.3, 1.4, 0.64),
    (95.6, 49.1, 2.0, 0.64),
    (315.9, 34.7, 1.0, 0.57),
];
/// The grain of a board, 340 × 132.
const GRAIN: &str = "M0 3.0 C60 4.6 110 4.1 170 3.5 C230 2.7 280 1.4 340 3.0 M0 9.6 C60 11.7 110 10.7 170 10.1 C230 9.3 280 7.5 340 9.6 M0 16.8 C60 17.4 110 16.6 170 16.7 C230 16.8 280 16.1 340 16.8 M0 24.0 C60 25.7 110 25.8 170 24.9 C230 23.5 280 22.4 340 24.0 M0 27.7 C60 29.1 110 26.6 170 27.2 C230 28.1 280 26.4 340 27.7 M0 33.3 C60 34.8 110 31.1 170 32.2 C230 33.9 280 31.7 340 33.3 M0 37.4 C60 38.4 110 39.2 170 38.3 C230 36.8 280 36.4 340 37.4 M0 43.9 C60 44.7 110 45.2 170 44.5 C230 43.5 280 43.0 340 43.9 M0 47.7 C60 49.3 110 46.0 170 46.9 C230 48.2 280 46.1 340 47.7 M0 50.9 C60 52.9 110 49.6 170 50.3 C230 51.3 280 48.9 340 50.9 M0 55.0 C60 57.2 110 56.7 170 55.8 C230 54.5 280 52.9 340 55.0 M0 59.5 C60 61.6 110 59.6 170 59.6 C230 59.4 280 57.3 340 59.5 M0 65.6 C60 66.5 110 67.5 170 66.6 C230 65.0 280 64.7 340 65.6 M0 71.8 C60 73.9 110 73.5 170 72.6 C230 71.2 280 69.6 340 71.8 M0 76.2 C60 77.4 110 74.8 170 75.5 C230 76.7 280 75.1 340 76.2 M0 80.1 C60 80.8 110 79.2 170 79.6 C230 80.3 280 79.4 340 80.1 M0 85.9 C60 86.5 110 86.6 170 86.2 C230 85.6 280 85.2 340 85.9 M0 90.5 C60 91.6 110 91.9 170 91.2 C230 90.1 280 89.4 340 90.5 M0 95.8 C60 96.9 110 95.7 170 95.7 C230 95.8 280 94.7 340 95.8 M0 102.0 C60 102.7 110 104.1 170 103.1 C230 101.4 280 101.3 340 102.0 M0 105.3 C60 107.1 110 106.8 170 106.1 C230 104.8 280 103.5 340 105.3 M0 108.6 C60 110.4 110 108.0 170 108.3 C230 108.8 280 106.7 340 108.6 M0 114.3 C60 114.9 110 112.3 170 113.3 C230 114.9 280 113.7 340 114.3 M0 118.2 C60 120.4 110 116.9 170 117.6 C230 118.6 280 116.1 340 118.2 M0 124.7 C60 126.8 110 126.6 170 125.7 C230 124.1 280 122.6 340 124.7 M0 129.4 C60 130.5 110 129.5 170 129.4 C230 129.3 280 128.2 340 129.4";

/// Behind the header (`r`), under the title bar.
pub fn header(p: &mut Painter, r: Rect) {
    let variant = p.theme.variant;
    if p.theme.high_contrast.is_some() || matches!(variant, Variant::Light | Variant::Dark) {
        return;
    }
    p.push_clip(r);
    match variant {
        Variant::Forest => {
            wide(p, r, |p| {
                p.fill_path(HILLS_FAR, Rgba::hex(0xd2edb0).with_alpha(0.8));
            });
            wide(p, r, |p| {
                p.fill_path(HILLS_NEAR, Rgba::hex(0x86bf62).with_alpha(0.6));
            });
            for (x, y, k) in PINES {
                at(p, r.r - x, r.t + y, k, 0.0, |p| {
                    p.fill_path(PINE, Rgba::hex(0x5c9a48).with_alpha(0.75));
                });
            }
        }
        Variant::Black => {
            for (x, y, d, a) in STARS {
                let star = Rect::xywh(r.r - x, r.t + y, d, d);
                p.fill_ellipse(star, Rgba::WHITE.with_alpha((a * 1.4).min(1.0)));
            }
        }
        Variant::Walnut => grain(p, r, 0.0),
        Variant::Sakura => {
            for (x, y, k, turn, a) in PETALS {
                at(p, r.r - x, r.t + y, k, turn, |p| {
                    p.fill_path(PETAL, Rgba::hex(0xf08cae).with_alpha(a * 0.75));
                });
            }
        }
        Variant::Light | Variant::Dark => {}
    }
    p.pop_clip();
}

/// Behind the title bar (`r`).
pub fn title_bar(p: &mut Painter, r: Rect) {
    if p.theme.high_contrast.is_some() {
        return;
    }
    p.push_clip(r);
    match p.theme.variant {
        Variant::Walnut => grain(p, r, 104.0),
        Variant::Sakura => {
            for (x, y, k, turn) in [(172.0, 9.0, 1.1, 30.0), (190.0, 20.0, 0.8, 100.0)] {
                at(p, r.r - x, r.t + y, k, turn, |p| {
                    p.fill_path(PETAL, Rgba::hex(0xf08cae).with_alpha(0.6));
                });
            }
        }
        Variant::Forest => at(p, r.l + 124.0, r.t + 13.0, 0.8, 22.0, |p| {
            p.fill_path(LEAF_UP, Rgba::hex(0x5fa832).with_alpha(0.95));
            p.stroke_path(LEAF_UP_VEINS, Rgba::hex(0xd9f0bd), 1.0, Stroke::Round);
        }),
        _ => {}
    }
    p.pop_clip();
}

/// Behind the mini strip (`r`).
pub fn mini(p: &mut Painter, r: Rect) {
    if p.theme.high_contrast.is_some() {
        return;
    }
    p.push_clip(r);
    match p.theme.variant {
        Variant::Forest => {
            let down = Rect::new(r.l, r.t - 14.0, r.r, r.b);
            wide(p, down, |p| {
                p.fill_path(HILLS_FAR, Rgba::hex(0xd2edb0).with_alpha(0.8));
                p.fill_path(HILLS_NEAR, Rgba::hex(0x86bf62).with_alpha(0.6));
            });
            for (x, k) in [(10.0, 0.95), (24.0, 0.7), (37.0, 0.85), (62.0, 0.6)] {
                at(p, r.r - x, r.b - 1.0, k, 0.0, |p| {
                    p.fill_path(PINE, Rgba::hex(0x5c9a48).with_alpha(0.75));
                });
            }
        }
        Variant::Black => {
            for (x, y, d, a) in STARS {
                let star = Rect::xywh(r.r - x * 1.28, r.t + y * 0.6, d, d);
                p.fill_ellipse(star, Rgba::WHITE.with_alpha((a * 1.4).min(1.0)));
            }
        }
        Variant::Walnut => cloth(p, r),
        Variant::Sakura => {
            for (x, y, k, turn, a) in PETALS {
                at(p, r.r - x * 1.7, r.t + y * 0.6, k, turn, |p| {
                    p.fill_path(PETAL, Rgba::hex(0xf08cae).with_alpha(a * 0.75));
                });
            }
        }
        Variant::Light | Variant::Dark => {}
    }
    p.pop_clip();
}

/// Behind the play bar (`r`): the cloth before the loudspeaker.
pub fn play_bar(p: &mut Painter, r: Rect) {
    if p.theme.variant != Variant::Walnut || p.theme.high_contrast.is_some() {
        return;
    }
    cloth(p, r);
}

/// Coarse threads both ways.
fn cloth(p: &mut Painter, r: Rect) {
    let mut y = r.t + 2.0;
    while y < r.b - 1.0 {
        p.hline(r.l, r.r, y, Rgba::hex(0x1e0f04).with_alpha(0.26));
        y += 2.0;
    }
    let mut x = r.l + 1.0;
    let mut i = 0;
    while x < r.r {
        // (Every fourth thread is a golden one.)
        let c = if i % 4 == 0 {
            Rgba::hex(0xf0c070).with_alpha(0.2)
        } else {
            Rgba::hex(0x1e0f04).with_alpha(0.14)
        };
        p.vline(x, r.t + 1.0, r.b - 1.0, c);
        x += 2.0;
        i += 1;
    }
}

/// Whether this is a radio: a printed dial and a needle, nothing digital.
pub fn radio(t: &crate::theme::Theme) -> bool {
    t.variant == Variant::Walnut && t.high_contrast.is_none()
}

/// The scale printed on a long groove (`r`), as far as `to`.
pub fn dial(p: &mut Painter, r: Rect, to: f32) {
    if !radio(&p.theme) || r.w() < 120.0 {
        return;
    }
    let n = (r.w() / 7.0).floor().max(1.0);
    for i in 1..n as i32 {
        let x = (r.l + r.w() * i as f32 / n).round();
        if x > to {
            break;
        }
        let long = if i % 5 == 0 { 4.0 } else { 2.0 };
        p.vline(
            x,
            r.b - 1.0 - long,
            r.b - 1.0,
            Rgba::hex(0x5a2c0c).with_alpha(0.85),
        );
    }
}

/// A meter in `r`: its needle at `level` (0..=1).
pub fn meter(p: &mut Painter, r: Rect, level: f32) {
    let (ink, red) = (p.theme.c(C::BarsOn), p.theme.c(C::BarsCap));
    let faint = p.theme.c(C::BarsOff);
    // The arc goes from side to side; what it turns around is below.
    let half = 42f32.to_radians();
    let radius = (r.w() / 2.0 - 2.0) / half.sin();
    let (cx, cy) = (r.cx(), r.t + 2.0 + radius);
    let on = |v: f32, radius: f32| {
        let a = (v * 2.0 - 1.0) * half;
        (cx + a.sin() * radius, cy - a.cos() * radius)
    };
    p.push_clip(r);
    const N: i32 = 16;
    for i in 0..N {
        let (a, b) = (i as f32 / N as f32, (i + 1) as f32 / N as f32);
        let (c, w) = if a >= 0.75 { (red, 1.6) } else { (faint, 1.0) };
        p.line(on(a, radius), on(b, radius), c, w, Stroke::Plain);
    }
    for i in 0..=8 {
        let v = i as f32 / 8.0;
        let long = if i % 2 == 0 { 3.5 } else { 2.0 };
        let c = if v >= 0.75 { red } else { ink };
        p.line(on(v, radius), on(v, radius - long), c, 0.9, Stroke::Plain);
    }
    let v = level.clamp(0.0, 1.0) * 0.96 + 0.02;
    p.line((cx, cy), on(v, radius - 0.5), ink, 1.3, Stroke::Round);
    p.pop_clip();
}

/// The knob of a slider, if the skin has one of its own: around (cx, cy),
/// `d` across.
pub fn knob(p: &mut Painter, cx: f32, cy: f32, d: f32, state: State) -> bool {
    let active = state != State::Normal;
    if p.theme.high_contrast.is_some() {
        return false;
    }
    let k = d / 13.0;
    match p.theme.variant {
        Variant::Forest => {
            // Its middle is the place. At rest it leans a little; held, it
            // stands upright.
            let lean = if state == State::Pressed { 0.0 } else { 22.0 };
            at(p, cx, cy, k * 1.05, lean, |p| {
                let c = if active { 0xa9e060 } else { 0x86c93f };
                p.stroke_path(LEAF_UP, Rgba::hex(0x376b1b), 2.0, Stroke::Round);
                p.fill_path(LEAF_UP, Rgba::hex(c));
                p.stroke_path(LEAF_UP_VEINS, Rgba::hex(0x3f7a20), 0.9, Stroke::Round);
            });
            true
        }
        Variant::Sakura => {
            at(p, cx, cy, k * 1.12, 0.0, |p| {
                let c = if active { 0xffd3e0 } else { 0xffb7cd };
                p.stroke_path(BLOSSOM, Rgba::hex(0xb23564), 1.6, Stroke::Round);
                p.fill_path(BLOSSOM, Rgba::hex(c));
                p.fill_ellipse(Rect::new(-1.8, -1.8, 1.8, 1.8), Rgba::hex(0xf5c542));
            });
            true
        }
        // The needle of the dial.
        Variant::Walnut if d >= 13.0 => {
            let w = if active { 2.5 } else { 2.0 };
            let needle = Rect::new(cx - w, cy - 9.0, cx + w, cy + 9.0);
            p.fill_round(needle.inflate(1.0, 1.0), w + 1.0, Rgba::hex(0x2a0c06));
            let red = if active {
                [0xff7a5c, 0xe03420]
            } else {
                [0xf2543a, 0xb81f12]
            };
            p.fill_round(needle, w, Fill::Pair(red.map(Rgba::hex)));
            true
        }
        // A brass button.
        Variant::Walnut => {
            let round = |r: f32| Rect::new(cx - r, cy - r, cx + r, cy + r);
            let r = d / 2.0 + 0.5;
            p.fill_ellipse(round(r), Rgba::hex(0x3a2008));
            let (top, low) = if active {
                (0xfff3c0, 0xc98f30)
            } else {
                (0xffe6a0, 0xa8701e)
            };
            p.fill_ellipse(round(r - 1.0), Fill::Pair([Rgba::hex(top), Rgba::hex(low)]));
            p.fill_ellipse(round(r - 3.0), Fill::Pair([Rgba::hex(low), Rgba::hex(top)]));
            true
        }
        _ => false,
    }
}

/// A crescent in the logo's box of 18.
const MOON: &str = "M8.07 3.03 A6.3 6.3 0 1 0 14.97 9.93 A5.0 5.0 0 1 1 8.07 3.03 Z";
/// The rays of the left half of a sun.
const RAYS: &str = "M9 2.2 V3.6 M9 14.4 V15.8 M2.2 9 H3.6 M4.2 4.2 L5.2 5.2 M4.2 13.8 L5.2 12.8";
/// The shine on the silver disc: two wedges across its middle.
const SHINE: &str = "M9 9 L3.6 2.6 L7.4 0.9 Z M9 9 L14.4 15.4 L10.6 17.1 Z";
const DIAL: &str = "M3.7 10.6 L5.3 10.3 M4.6 6.7 L6 7.6 M7.3 4.1 L7.9 5.6 M10.7 4.1 L10.1 5.6 M13.4 6.7 L12 7.6 M14.3 10.6 L12.7 10.3";

/// The logo of a skin, 18 × 18 in the middle of `r`: a badge in its colours.
pub fn logo(p: &mut Painter, r: Rect, skin: Mode) {
    let r = r.centered(18.0, 18.0);
    let hex = Rgba::hex;
    let disc = |d: f32| Rect::new(9.0 - d, 9.0 - d, 9.0 + d, 9.0 + d);
    let silver = Fill::Diag([hex(0xfdfdfe), hex(0x9aa0a8)], (1.0, 1.0));
    let night = Fill::Pair([hex(0x41568f), hex(0x121a36)]);
    let round = |p: &mut Painter, rim: u32, face: Fill| {
        p.fill_ellipse(disc(9.0), hex(rim));
        p.fill_ellipse(disc(8.1), face);
    };
    p.translate(r.l, r.t);
    let system = skin.pair().is_some();
    let variant = match skin {
        Mode::Dark => Variant::Dark,
        Mode::Skin(v) => v,
        _ => Variant::Light,
    };
    match variant {
        // Half a sun by day, half a moon by night.
        _ if system => {
            round(p, 0x27406e, Fill::Pair([hex(0x9bdcff), hex(0x4aa5ee)]));
            p.push_clip(Rect::new(0.0, 0.0, 9.0, 18.0));
            p.stroke_path(RAYS, hex(0xfff3a8), 1.4, Stroke::Round);
            p.fill_ellipse(disc(4.0), Fill::Pair([hex(0xfff0a0), hex(0xffc928)]));
            p.pop_clip();
            p.push_clip(Rect::new(9.0, 0.0, 18.0, 18.0));
            p.fill_ellipse(disc(9.0), hex(0x0a1024));
            p.fill_ellipse(disc(8.1), Fill::Pair([hex(0x34477e), hex(0x10172f)]));
            p.fill_ellipse(disc(4.0), Fill::Pair([hex(0xffffff), hex(0xc9d2e6)]));
            for (x, y, d) in [(10.0, 7.0, 1.6), (10.6, 10.0, 1.2)] {
                p.fill_ellipse(Rect::xywh(x, y, d, d), hex(0x9aa7c4));
            }
            for (x, y, d) in [(13.6, 4.6, 1.2), (14.2, 11.6, 1.0)] {
                p.fill_ellipse(Rect::xywh(x, y, d, d), Rgba::WHITE);
            }
            p.pop_clip();
        }
        // A silver disc.
        Variant::Light => {
            round(p, 0x5e656e, silver);
            p.fill_path(SHINE, Rgba::WHITE.with_alpha(0.85));
            p.stroke_ellipse(disc(5.6), hex(0x6b727b).with_alpha(0.35), 0.7);
            p.fill_ellipse(disc(3.5), hex(0x5e656e));
            p.fill_ellipse(disc(2.8), Fill::Pair([hex(0x86c4ff), hex(0x2472d6)]));
            p.fill_ellipse(disc(1.0), Rgba::WHITE);
        }
        // A crescent over the night.
        Variant::Dark => {
            round(p, 0x0a1024, night);
            p.fill_path(MOON, Fill::Pair([hex(0xfffbe0), hex(0xf0d98a)]));
            for (x, y, d) in [(11.4, 6.0, 1.7), (9.4, 8.6, 1.0), (13.4, 8.8, 1.1)] {
                p.fill_ellipse(Rect::xywh(x, y, d, d), Rgba::WHITE);
            }
        }
        // The leaf of the sliders.
        Variant::Forest => {
            round(p, 0x2b651c, Fill::Pair([hex(0xf3fcd9), hex(0xb4e37c)]));
            at(p, 9.0, 9.2, 0.84, 0.0, |p| {
                p.fill_path(LEAF_UP, Fill::Pair([hex(0x6cba34), hex(0x37811f)]));
                p.stroke_path(LEAF_UP_VEINS, hex(0xe9f9c4), 1.0, Stroke::Round);
            });
        }
        // The sun behind the moon.
        Variant::Black => {
            p.fill_ellipse(disc(9.0), hex(0x000000));
            for (d, a) in [(8.6, 0.16), (8.0, 0.24), (7.3, 0.35)] {
                p.fill_ellipse(disc(d), Rgba::WHITE.with_alpha(a));
            }
            p.fill_ellipse(disc(6.6), Rgba::WHITE);
            p.fill_ellipse(Rect::new(3.1, 3.5, 14.3, 14.7), hex(0x050505));
            for (d, a) in [(2.6, 0.35), (1.6, 1.0)] {
                let (x, y) = (13.4, 4.6);
                p.fill_ellipse(
                    Rect::new(x - d, y - d, x + d, y + d),
                    Rgba::WHITE.with_alpha(a),
                );
            }
        }
        // A lit tuning dial in its wooden ring.
        Variant::Walnut => {
            round(p, 0x2c1709, Fill::Pair([hex(0xa9683a), hex(0x5a3318)]));
            p.fill_ellipse(disc(6.5), hex(0x2c1709));
            p.fill_ellipse(disc(5.9), Fill::Pair([hex(0xffe9b0), hex(0xf5a93c)]));
            p.stroke_path(DIAL, hex(0x5a3318), 1.0, Stroke::Round);
            p.line((9.0, 10.8), (11.6, 6.4), hex(0xc62a1a), 1.4, Stroke::Round);
            p.fill_ellipse(Rect::new(7.6, 9.4, 10.4, 12.2), hex(0x4a2a14));
        }
        Variant::Sakura => {
            round(p, 0xc9557f, Fill::Pair([hex(0xfff4f8), hex(0xfbc3d5)]));
            at(p, 9.0, 9.4, 0.98, 0.0, |p| {
                p.fill_path(BLOSSOM, Fill::Pair([hex(0xff8db1), hex(0xe2447c)]));
                p.fill_ellipse(Rect::new(-1.6, -1.6, 1.6, 1.6), hex(0xffe27a));
            });
        }
    }
    p.restore();
}

/// How far the lit digits glow (0 = not) and how much.
pub fn glow(p: &Painter) -> f32 {
    match p.theme.variant {
        _ if p.theme.high_contrast.is_some() => 0.0,
        Variant::Black => 0.24,
        _ => 0.0,
    }
}

/// Draws in a box 340 wide as wide as `r`.
fn wide(p: &mut Painter, r: Rect, f: impl FnOnce(&mut Painter)) {
    p.save_transform(
        crate::geom::Xform::scale(r.w() / 340.0, 1.0) * crate::geom::Xform::translation(r.l, r.t),
    );
    f(p);
    p.restore();
}

fn at(p: &mut Painter, x: f32, y: f32, k: f32, turn: f32, f: impl FnOnce(&mut Painter)) {
    use crate::geom::Xform;
    p.save_transform(Xform::rotation(turn) * Xform::scale(k, k) * Xform::translation(x, y));
    f(p);
    p.restore();
}

/// The grain, from `down` on, over all of `r`.
fn grain(p: &mut Painter, r: Rect, down: f32) {
    let mut x = r.l;
    while x < r.r {
        p.translate(x, r.t - down);
        p.stroke_path(
            GRAIN,
            Rgba::hex(0x2a1407).with_alpha(0.42),
            1.0,
            Stroke::Round,
        );
        p.restore();
        x += 340.0;
    }
}
