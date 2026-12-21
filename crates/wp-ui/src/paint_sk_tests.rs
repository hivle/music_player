//! The software painter against known pixels: fills, antialiased edges,
//! gradients, strokes, clips, transforms, bitmaps and text, and that a
//! partial repaint gives the pixels of a full one at a fractional scale.

use super::*;
use crate::geom::tests::Rng;
use crate::paint_common::Stroke;
use crate::theme::C;

const WHITE: [u8; 4] = [255, 255, 255, 255];
const BLACK: Rgba = Rgba::rgb8(0, 0, 0, 1.0);

/// A white surface of `w × h` device pixels at `scale`.
fn white(w: u32, h: u32, scale: f32) -> Surface {
    let mut s = Surface::new(w, h, scale);
    s.data_mut().fill(255);
    s
}

fn px(s: &Surface, x: u32, y: u32) -> [u8; 4] {
    let o = ((y * s.width() + x) * 4) as usize;
    s.data()[o..o + 4].try_into().unwrap()
}

/// Darkness of a pixel on the white surface: 0 = untouched, 255 = black.
fn ink(s: &Surface, x: u32, y: u32) -> u32 {
    255 - px(s, x, y)[1] as u32
}

/// Draws on a white surface with the whole of it as the clip.
fn draw(w: u32, h: u32, scale: f32, f: impl FnOnce(&mut Painter)) -> Surface {
    let mut s = white(w, h, scale);
    let mut c = Canvas::default();
    c.begin_frame();
    let all = Rect::new(0.0, 0.0, w as f32 / scale, h as f32 / scale);
    f(&mut Painter::new(&mut s, &mut c, Theme::LIGHT, all));
    s
}

/// The device rectangle holding every pixel that is not white.
fn ink_box(s: &Surface) -> Option<(u32, u32, u32, u32)> {
    let mut b: Option<(u32, u32, u32, u32)> = None;
    for y in 0..s.height() {
        for x in 0..s.width() {
            if px(s, x, y) != WHITE {
                b = Some(match b {
                    None => (x, y, x + 1, y + 1),
                    Some((l, t, r, bb)) => (l.min(x), t.min(y), r.max(x + 1), bb.max(y + 1)),
                });
            }
        }
    }
    b
}

fn total_ink(s: &Surface) -> f32 {
    let mut sum = 0u64;
    for y in 0..s.height() {
        for x in 0..s.width() {
            sum += ink(s, x, y) as u64;
        }
    }
    sum as f32 / 255.0
}

fn near(a: u32, b: u32, tol: u32) -> bool {
    a.abs_diff(b) <= tol
}

// ---- rectangles ----

#[test]
fn a_whole_pixel_rectangle_is_exactly_its_colour_in_bgra() {
    let s = draw(8, 8, 1.0, |p| {
        p.fill_rect(Rect::new(2.0, 3.0, 5.0, 6.0), Rgba::rgb8(10, 20, 30, 1.0));
    });
    for y in 0..8 {
        for x in 0..8 {
            let inside = (2..5).contains(&x) && (3..6).contains(&y);
            let want = if inside { [30, 20, 10, 255] } else { WHITE };
            assert_eq!(px(&s, x, y), want, "({x}, {y})");
        }
    }
}

#[test]
fn edges_inside_a_pixel_are_antialiased_by_area() {
    let s = draw(6, 6, 1.0, |p| {
        p.fill_rect(Rect::new(0.5, 1.0, 2.5, 2.25), BLACK);
        // Thinner than a pixel, inside one pixel.
        p.fill_rect(Rect::new(4.25, 4.25, 4.75, 4.75), BLACK);
    });
    assert!(near(ink(&s, 0, 1), 128, 1), "{}", ink(&s, 0, 1));
    assert_eq!(ink(&s, 1, 1), 255);
    assert!(near(ink(&s, 2, 1), 128, 1));
    // The bottom row is a quarter covered; its corners an eighth.
    assert!(near(ink(&s, 1, 2), 64, 1), "{}", ink(&s, 1, 2));
    assert!(near(ink(&s, 0, 2), 32, 1), "{}", ink(&s, 0, 2));
    assert_eq!(ink(&s, 1, 0), 0);
    assert_eq!(ink(&s, 3, 1), 0);
    assert!(near(ink(&s, 4, 4), 64, 1), "{}", ink(&s, 4, 4));
    assert_eq!(ink(&s, 5, 4), 0);
}

#[test]
fn translucent_fills_blend_over_what_is_there() {
    let s = draw(4, 1, 1.0, |p| {
        p.fill_rect(Rect::new(0.0, 0.0, 2.0, 1.0), Rgba::rgb8(0, 0, 255, 1.0));
        p.fill_rect(Rect::new(1.0, 0.0, 3.0, 1.0), Rgba::rgb8(255, 0, 0, 0.5));
        p.fill_rect(Rect::new(3.0, 0.0, 4.0, 1.0), Rgba::rgb8(0, 0, 0, 0.0));
    });
    assert_eq!(px(&s, 0, 0), [255, 0, 0, 255]);
    let mixed = px(&s, 1, 0);
    assert!(near(mixed[0] as u32, 128, 1) && mixed[1] == 0 && near(mixed[2] as u32, 128, 1));
    let over_white = px(&s, 2, 0);
    assert!(near(over_white[0] as u32, 128, 1) && over_white[2] == 255);
    assert_eq!(px(&s, 3, 0), WHITE);
}

#[test]
fn drawing_is_in_dips_at_the_surface_scale() {
    // A 1-DIP line at 150 %: one and a half device pixels.
    let s = draw(9, 9, 1.5, |p| {
        p.hline(0.0, 4.0, 1.0, BLACK);
        p.vline(4.0, 0.0, 6.0, BLACK);
    });
    assert_eq!(ink(&s, 2, 0), 0);
    assert!(near(ink(&s, 2, 1), 128, 1), "{}", ink(&s, 2, 1));
    assert_eq!(ink(&s, 2, 2), 255);
    assert_eq!(ink(&s, 2, 3), 0);
    // Left of DIP 4 is device 6: columns 6 and half of 7.
    assert_eq!(ink(&s, 6, 5), 255);
    assert!(near(ink(&s, 7, 5), 128, 1));
    assert_eq!(ink(&s, 8, 5), 0);
    assert_eq!(
        (ink(&s, 5, 2), ink(&s, 5, 3)),
        (255, 0),
        "the horizontal line runs to DIP 4 = device 6"
    );
}

// ---- fills ----

#[test]
fn gradients_span_the_box_and_are_sampled_at_pixel_centres() {
    let white_c = Rgba::WHITE;
    let s = draw(12, 4, 1.0, |p| {
        p.fill_rect(Rect::new(0.0, 0.0, 2.0, 4.0), Fill::Pair([BLACK, white_c]));
        p.fill_rect(
            Rect::new(2.0, 0.0, 6.0, 4.0),
            Fill::SplitH([BLACK, white_c]),
        );
        p.fill_rect(
            Rect::new(6.0, 0.0, 10.0, 4.0),
            Fill::Diag([BLACK, white_c], (1.0, 0.0)),
        );
        p.fill_rect(
            Rect::new(10.0, 0.0, 12.0, 4.0),
            Fill::Pair([BLACK, white_c]).reversed(),
        );
    });
    // Top to bottom: 1/8, 3/8, 5/8, 7/8 of the way to white.
    for (y, t) in [0.125f32, 0.375, 0.625, 0.875].iter().enumerate() {
        let want = (t * 255.0).round() as u32;
        assert!(near(255 - ink(&s, 0, y as u32), want, 1), "row {y}");
        assert!(near(ink(&s, 10, y as u32), want, 1), "reversed, row {y}");
        // A diagonal to (right, top) runs left to right.
        assert!(near(255 - ink(&s, 6 + y as u32, 2), want, 1), "column {y}");
    }
    // A hard split in the middle.
    assert_eq!((ink(&s, 2, 1), ink(&s, 3, 3)), (255, 255));
    assert_eq!((ink(&s, 4, 0), ink(&s, 5, 2)), (0, 0));
}

#[test]
fn design_gradients_reach_their_end_colours() {
    let g = Theme::LIGHT.g(crate::theme::G::Mini);
    let s = draw(4, 200, 1.0, |p| {
        p.fill_rect(Rect::new(0.0, 0.0, 4.0, 200.0), g)
    });
    let (first, last) = (g.stops[0].color, g.stops[g.stops.len() - 1].color);
    let close = |got: [u8; 4], c: Rgba| {
        let want = premul(c);
        (0..3).all(|i| near(got[i] as u32, want[i] as u32, 3))
    };
    assert!(close(px(&s, 1, 0), first), "{:?}", px(&s, 1, 0));
    assert!(close(px(&s, 1, 199), last), "{:?}", px(&s, 1, 199));
    // Rounded shapes take the same colours as rectangles.
    let r = draw(40, 40, 1.0, |p| {
        p.fill_round(
            Rect::new(0.0, 0.0, 40.0, 40.0),
            8.0,
            Fill::Pair([BLACK, Rgba::WHITE]),
        )
    });
    let q = draw(40, 40, 1.0, |p| {
        p.fill_rect(
            Rect::new(0.0, 0.0, 40.0, 40.0),
            Fill::Pair([BLACK, Rgba::WHITE]),
        )
    });
    for y in 0..40 {
        assert_eq!(px(&r, 20, y), px(&q, 20, y), "row {y}");
    }
    assert_eq!(px(&r, 0, 0), WHITE, "the corner is cut");
}

#[test]
fn round_shapes_cover_their_area() {
    let circle = draw(30, 30, 1.0, |p| {
        p.fill_ellipse(Rect::new(5.0, 5.0, 25.0, 25.0), BLACK)
    });
    let area = std::f32::consts::PI * 100.0;
    assert!(
        (total_ink(&circle) - area).abs() < area * 0.01,
        "{}",
        total_ink(&circle)
    );
    assert_eq!(ink_box(&circle), Some((5, 5, 25, 25)));
    assert_eq!(ink(&circle, 15, 15), 255);

    let round = draw(30, 30, 1.0, |p| {
        p.fill_round(Rect::new(5.0, 5.0, 25.0, 25.0), 4.0, BLACK)
    });
    let area = 400.0 - (4.0 - std::f32::consts::PI) * 16.0;
    assert!(
        (total_ink(&round) - area).abs() < area * 0.01,
        "{}",
        total_ink(&round)
    );
    assert_eq!(ink(&round, 15, 5), 255, "straight edges are whole pixels");
    assert!(ink(&round, 5, 5) < 128, "the corner is mostly cut");
    // No radius, or one larger than the box: a rectangle, a stadium.
    let square = draw(30, 30, 1.0, |p| {
        p.fill_round(Rect::new(5.0, 5.0, 25.0, 25.0), 0.0, BLACK)
    });
    assert_eq!(total_ink(&square), 400.0);
    let pill = draw(30, 30, 1.0, |p| {
        p.fill_round(Rect::new(5.0, 10.0, 25.0, 20.0), 99.0, BLACK)
    });
    let area = 100.0 + std::f32::consts::PI * 25.0;
    assert!(
        (total_ink(&pill) - area).abs() < area * 0.015,
        "{}",
        total_ink(&pill)
    );
}

// ---- strokes ----

#[test]
fn borders_are_one_dip_just_inside_the_box() {
    let s = draw(20, 20, 1.0, |p| {
        p.stroke_rect(Rect::new(2.0, 2.0, 18.0, 18.0), BLACK)
    });
    assert_eq!(ink_box(&s), Some((2, 2, 18, 18)));
    assert_eq!(
        (ink(&s, 2, 2), ink(&s, 10, 2), ink(&s, 17, 10)),
        (255, 255, 255)
    );
    assert_eq!((ink(&s, 3, 3), ink(&s, 10, 3), ink(&s, 16, 10)), (0, 0, 0));
    assert_eq!(total_ink(&s), 60.0);

    let r = draw(20, 20, 1.0, |p| {
        p.stroke_round(Rect::new(2.0, 2.0, 18.0, 18.0), 4.0, BLACK)
    });
    assert_eq!(ink_box(&r), Some((2, 2, 18, 18)));
    // Straight parts are whole pixels; the corner pixel is cut away.
    assert_eq!(
        (ink(&r, 10, 2), ink(&r, 2, 10), ink(&r, 10, 17)),
        (255, 255, 255)
    );
    assert_eq!((ink(&r, 10, 3), ink(&r, 3, 10), ink(&r, 10, 16)), (0, 0, 0));
    assert_eq!(ink(&r, 2, 2), 0);
    // The ring's area: outer rounded box minus the one a DIP inside it.
    let rounded = |side: f32, rad: f32| side * side - (4.0 - std::f32::consts::PI) * rad * rad;
    let area = rounded(16.0, 4.0) - rounded(14.0, 3.0);
    assert!(
        (total_ink(&r) - area).abs() < 1.0,
        "{} vs {area}",
        total_ink(&r)
    );
}

#[test]
fn centred_strokes_straddle_the_outline() {
    // Width 2 about the edge of 4..16: from 3 to 5 and from 15 to 17.
    let s = draw(20, 20, 1.0, |p| {
        p.stroke_round_centered(Rect::new(4.0, 4.0, 16.0, 16.0), 0.0, BLACK, 2.0)
    });
    assert_eq!(ink_box(&s), Some((3, 3, 17, 17)));
    assert_eq!(
        (ink(&s, 3, 3), ink(&s, 4, 10), ink(&s, 16, 10)),
        (255, 255, 255)
    );
    assert_eq!((ink(&s, 5, 10), ink(&s, 10, 10), ink(&s, 2, 10)), (0, 0, 0));
    // A 1-DIP stroke on a whole-pixel outline is half on each side.
    let h = draw(20, 20, 1.0, |p| {
        p.stroke_round_centered(Rect::new(4.0, 4.0, 16.0, 16.0), 3.0, BLACK, 1.0)
    });
    assert!(near(ink(&h, 3, 10), 128, 1) && near(ink(&h, 4, 10), 128, 1));
    // … and exact on a half-pixel one.
    let e = draw(20, 20, 1.0, |p| {
        p.stroke_round_centered(Rect::new(4.5, 4.5, 15.5, 15.5), 3.0, BLACK, 1.0)
    });
    assert_eq!(
        (ink(&e, 4, 10), ink(&e, 3, 10), ink(&e, 5, 10)),
        (255, 0, 0)
    );

    // The ellipse's outer edge is the box.
    let o = draw(24, 24, 1.0, |p| {
        p.stroke_ellipse(Rect::new(2.0, 2.0, 22.0, 22.0), BLACK, 2.0)
    });
    assert_eq!(ink_box(&o), Some((2, 2, 22, 22)));
    // (The top of the curve leaves a sliver of the first row uncovered.)
    assert!(ink(&o, 12, 2) > 235 && ink(&o, 12, 3) == 255 && ink(&o, 12, 4) < 20);
    let area = std::f32::consts::PI * (100.0 - 64.0);
    assert!(
        (total_ink(&o) - area).abs() < area * 0.02,
        "{}",
        total_ink(&o)
    );
}

#[test]
fn three_coloured_borders_split_at_the_corners() {
    let (red, green, blue) = (
        Rgba::rgb8(255, 0, 0, 1.0),
        Rgba::rgb8(0, 255, 0, 1.0),
        Rgba::rgb8(0, 0, 255, 1.0),
    );
    let s = draw(20, 20, 1.0, |p| {
        p.stroke_round_tsb(Rect::new(2.0, 2.0, 18.0, 18.0), 3.0, red, green, blue)
    });
    assert_eq!(px(&s, 10, 2), [0, 0, 255, 255], "top is red (B G R A)");
    assert_eq!(px(&s, 2, 10), [0, 255, 0, 255]);
    assert_eq!(px(&s, 17, 10), [0, 255, 0, 255]);
    assert_eq!(px(&s, 10, 17), [255, 0, 0, 255]);
    assert_eq!(px(&s, 10, 10), WHITE);
}

#[test]
fn lines_are_centred_with_flat_or_round_ends() {
    let flat = draw(20, 12, 1.0, |p| {
        p.line((4.0, 6.0), (14.0, 6.0), BLACK, 3.0, Stroke::Plain)
    });
    assert!(
        (total_ink(&flat) - 30.0).abs() < 0.1,
        "{}",
        total_ink(&flat)
    );
    assert_eq!(ink_box(&flat), Some((4, 4, 14, 8)));
    assert_eq!((ink(&flat, 8, 5), ink(&flat, 8, 6)), (255, 255));
    assert!(near(ink(&flat, 8, 4), 128, 1) && near(ink(&flat, 8, 7), 128, 1));

    let round = draw(20, 12, 1.0, |p| {
        p.line((4.0, 6.0), (14.0, 6.0), BLACK, 4.0, Stroke::Round)
    });
    let area = 40.0 + std::f32::consts::PI * 4.0;
    assert!(
        (total_ink(&round) - area).abs() < 0.6,
        "{}",
        total_ink(&round)
    );
    assert_eq!(ink_box(&round), Some((2, 4, 16, 8)));

    // A diagonal keeps its width; a dot is a round stroke of no length.
    let diag = draw(20, 20, 1.0, |p| {
        p.line((4.0, 4.0), (16.0, 16.0), BLACK, 2.0, Stroke::Plain)
    });
    let area = 2.0 * (2.0f32 * 144.0).sqrt();
    assert!(
        (total_ink(&diag) - area).abs() < 0.8,
        "{}",
        total_ink(&diag)
    );
    let dot = draw(12, 12, 1.0, |p| {
        p.line((6.0, 6.0), (6.0, 6.0), BLACK, 6.0, Stroke::Round)
    });
    let area = std::f32::consts::PI * 9.0;
    assert!(
        (total_ink(&dot) - area).abs() < area * 0.03,
        "{}",
        total_ink(&dot)
    );
    let none = draw(12, 12, 1.0, |p| {
        p.line((6.0, 6.0), (6.0, 6.0), BLACK, 6.0, Stroke::Plain)
    });
    assert_eq!(ink_box(&none), None);
}

#[test]
fn the_focus_rectangle_is_dotted_all_the_way_round() {
    let s = draw(14, 10, 1.0, |p| {
        p.focus_rect(Rect::new(1.0, 1.0, 12.0, 8.0), BLACK)
    });
    assert_eq!(ink_box(&s), Some((1, 1, 12, 8)));
    // Every other pixel of the outline, none inside, none adjacent.
    let on = |x: u32, y: u32| ink(&s, x, y) == 255;
    let mut dots = 0;
    for y in 0..10 {
        for x in 0..14 {
            let edge = (1..12).contains(&x)
                && (1..8).contains(&y)
                && (x == 1 || x == 11 || y == 1 || y == 7);
            assert!(edge || !on(x, y), "({x}, {y}) is not on the outline");
            if on(x, y) {
                dots += 1;
                assert!(
                    !on(x + 1, y) && !on(x, y + 1),
                    "two dots touch at ({x}, {y})"
                );
            }
        }
    }
    // The outline is 32 pixels long.
    assert!((14..=17).contains(&dots), "{dots} dots");
    assert!(on(1, 1));
}

// ---- paths ----

const SQUARE: &str = "M2 2 H10 V10 H2 Z";
const FRAME: &str = "M2 2 H12 V12 H2 Z M5 5 H9 V9 H5 Z";
const SAME_WAY: &str = "M2 2 H12 V12 H2 Z M5 5 V9 H9 V5 Z M5 5 H9 V9 H5 Z";
const ELL: &str = "M3 3 H9 V9";
const ARC: &str = "M2 8 A6 6 0 0 1 14 8 Z";
const TRIANGLE: [(f32, f32); 3] = [(2.0, 2.0), (10.0, 2.0), (2.0, 10.0)];

#[test]
fn paths_fill_by_the_winding_or_the_even_odd_rule() {
    let s = draw(14, 14, 1.0, |p| p.fill_path(SQUARE, BLACK));
    assert_eq!(total_ink(&s), 64.0);
    assert_eq!(ink_box(&s), Some((2, 2, 10, 10)));
    // A hole wound the other way is a hole under both rules …
    let w = draw(14, 14, 1.0, |p| p.fill_path(FRAME, BLACK));
    let e = draw(14, 14, 1.0, |p| p.fill_path_evenodd(FRAME, BLACK));
    assert_eq!(total_ink(&e), 84.0);
    // … (this one is wound the same way: filled by winding, not by parity)
    assert_eq!(total_ink(&w), 100.0);
    assert_eq!((ink(&w, 7, 7), ink(&e, 7, 7)), (255, 0));
    // Two inner squares, one each way: winding fills where they cancel.
    let both = draw(14, 14, 1.0, |p| p.fill_path_evenodd(SAME_WAY, BLACK));
    assert_eq!(total_ink(&both), 100.0);

    let t = draw(12, 12, 1.0, |p| p.fill_polygon(&TRIANGLE, BLACK));
    assert!((total_ink(&t) - 32.0).abs() < 0.5, "{}", total_ink(&t));
    assert_eq!((ink(&t, 3, 3), ink(&t, 9, 9)), (255, 0));

    // An SVG arc: the upper half disc of radius 6.
    let a = draw(16, 16, 1.0, |p| p.fill_path(ARC, BLACK));
    let area = std::f32::consts::PI * 18.0;
    assert!(
        (total_ink(&a) - area).abs() < area * 0.03,
        "{}",
        total_ink(&a)
    );
    assert_eq!((ink(&a, 8, 3), ink(&a, 8, 9)), (255, 0));
}

#[test]
fn a_gradient_on_a_path_spans_its_bounding_box() {
    let s = draw(14, 14, 1.0, |p| {
        p.fill_path(SQUARE, Fill::Pair([BLACK, Rgba::WHITE]))
    });
    // Eight rows from y = 2: the first is 1/16 of the way to white.
    assert!(near(255 - ink(&s, 5, 2), 16, 1), "{}", ink(&s, 5, 2));
    assert!(near(255 - ink(&s, 5, 9), 239, 1), "{}", ink(&s, 5, 9));
}

#[test]
fn path_strokes_have_mitred_or_round_corners() {
    let plain = draw(14, 14, 1.0, |p| {
        p.stroke_path(ELL, BLACK, 2.0, Stroke::Plain)
    });
    // Two legs of 6 × 2, sharing the mitred 2 × 2 corner, flat ends.
    assert_eq!(total_ink(&plain), 24.0 + 4.0 - 4.0 + 0.0 - 0.0);
    assert_eq!(ink_box(&plain), Some((3, 2, 10, 9)));
    assert_eq!(ink(&plain, 9, 2), 255, "the corner is square");

    let round = draw(14, 14, 1.0, |p| {
        p.stroke_path(ELL, BLACK, 2.0, Stroke::Round)
    });
    // Round ends stick out by half the width; the corner is rounded off.
    assert_eq!(ink_box(&round), Some((2, 2, 10, 10)));
    assert!(ink(&round, 9, 2) < 255 && ink(&round, 9, 2) > 0);
    let joined = draw(14, 14, 1.0, |p| p.stroke_path_join_round(ELL, BLACK, 2.0));
    assert_eq!(joined.data(), round.data());
    // No width, no ink.
    let none = draw(14, 14, 1.0, |p| {
        p.stroke_path(ELL, BLACK, 0.0, Stroke::Plain)
    });
    assert_eq!(ink_box(&none), None);
}

// ---- clips and transforms ----

#[test]
fn clips_are_whole_device_pixels_and_nest() {
    let s = draw(10, 6, 1.0, |p| {
        // Pixels whose centre is inside 1.2..3.6: 1, 2 and 3.
        p.push_clip(Rect::new(1.2, 0.0, 3.6, 6.0));
        assert_eq!(p.clip(), Rect::new(1.2, 0.0, 3.6, 6.0));
        assert!(p.visible(&Rect::new(3.0, 0.0, 9.0, 1.0)));
        assert!(!p.visible(&Rect::new(4.0, 0.0, 9.0, 1.0)));
        p.fill_rect(Rect::new(0.0, 0.0, 10.0, 1.0), BLACK);
        p.push_clip(Rect::new(2.0, 0.0, 9.0, 6.0));
        p.fill_rect(Rect::new(0.0, 1.0, 10.0, 2.0), BLACK);
        // An empty or outside clip draws nothing.
        p.push_clip(Rect::new(7.0, 0.0, 9.0, 6.0));
        p.fill_rect(Rect::new(0.0, 2.0, 10.0, 3.0), BLACK);
        p.fill_ellipse(Rect::new(0.0, 0.0, 10.0, 6.0), BLACK);
        p.text(
            "W",
            Rect::new(0.0, 0.0, 10.0, 6.0),
            &TextStyle::new(8.0),
            BLACK,
        );
        p.pop_clip();
        p.pop_clip();
        p.pop_clip();
        p.fill_rect(Rect::new(0.0, 3.0, 10.0, 4.0), BLACK);
        // More pops than pushes are ignored.
        p.pop_clip();
    });
    let row = |y: u32| (0..10).map(|x| ink(&s, x, y) == 255).collect::<Vec<_>>();
    let span = |l: usize, r: usize| (0..10).map(|x| (l..r).contains(&x)).collect::<Vec<_>>();
    assert_eq!(row(0), span(1, 4));
    assert_eq!(row(1), span(2, 4));
    assert_eq!(row(2), span(0, 0));
    assert_eq!(row(3), span(0, 10));
}

#[test]
fn a_clip_cuts_shapes_text_and_bitmaps_without_changing_what_shows() {
    let scene = |p: &mut Painter| {
        p.fill_ellipse(
            Rect::new(1.0, 1.0, 39.0, 29.0),
            Fill::Pair([BLACK, Rgba::WHITE]),
        );
        p.stroke_round(Rect::new(3.0, 3.0, 37.0, 27.0), 6.0, BLACK);
        p.text(
            "Clip 剪",
            Rect::new(4.0, 6.0, 40.0, 22.0),
            &TextStyle::new(12.0),
            BLACK,
        );
        p.bitmap(7, 2, 2, &CHECKER, Rect::new(22.0, 14.0, 34.0, 26.0), 0.8);
    };
    let full = draw(40, 30, 1.0, scene);
    let cut = draw(40, 30, 1.0, |p| {
        p.push_clip(Rect::new(9.0, 5.0, 31.0, 21.0));
        scene(p);
        p.pop_clip();
    });
    for y in 0..30 {
        for x in 0..40 {
            let inside = (9..31).contains(&x) && (5..21).contains(&y);
            let want = if inside { px(&full, x, y) } else { WHITE };
            assert_eq!(px(&cut, x, y), want, "({x}, {y})");
        }
    }
}

#[test]
fn transforms_move_scale_and_skew_and_restore() {
    let s = draw(24, 16, 1.0, |p| {
        p.translate(3.0, 1.0);
        p.save_transform(Xform::scale(2.0, 3.0));
        // (1..3, 1..2) scaled is (2..6, 3..6), moved is (5..9, 4..7).
        p.fill_rect(Rect::new(1.0, 1.0, 3.0, 2.0), BLACK);
        assert_eq!(p.clip(), Rect::new(-1.5, -1.0 / 3.0, 10.5, 5.0));
        p.restore();
        p.restore();
        p.fill_rect(Rect::new(20.0, 0.0, 21.0, 1.0), BLACK);
        // More restores than saves are ignored.
        p.restore();
        p.fill_rect(Rect::new(22.0, 0.0, 23.0, 1.0), BLACK);
    });
    for y in 0..16 {
        for x in 0..24 {
            let rect = (5..9).contains(&x) && (4..7).contains(&y);
            let dots = y == 0 && (x == 20 || x == 22);
            assert_eq!(ink(&s, x, y) == 255, rect || dots, "({x}, {y})");
        }
    }

    // A skewed square is a parallelogram of the same area, leaning left
    // as it goes down for a negative x angle.
    let k = draw(30, 16, 1.0, |p| {
        p.save_transform(Xform::skew(-45.0, 0.0) * Xform::translation(14.0, 2.0));
        p.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), BLACK);
        p.restore();
    });
    assert!((total_ink(&k) - 100.0).abs() < 0.5, "{}", total_ink(&k));
    assert_eq!(ink_box(&k), Some((4, 2, 24, 12)));
    assert_eq!((ink(&k, 18, 3), ink(&k, 8, 3)), (255, 0));
    assert_eq!((ink(&k, 8, 10), ink(&k, 18, 10)), (255, 0));

    // A rotated shape keeps its area; icons scale about their box.
    let r = draw(30, 30, 1.0, |p| {
        p.save_transform(Xform::rotation_around(30.0, 15.0, 15.0));
        p.fill_round(Rect::new(8.0, 10.0, 22.0, 20.0), 2.0, BLACK);
        p.restore();
    });
    let area = 140.0 - (4.0 - std::f32::consts::PI) * 4.0;
    assert!((total_ink(&r) - area).abs() < 1.0, "{}", total_ink(&r));
    let z = draw(30, 30, 1.0, |p| {
        p.save_transform(Xform::scale(2.0, 2.0) * Xform::translation(2.0, 2.0));
        p.fill_path(SQUARE, BLACK);
        p.stroke_path(ELL, Rgba::rgb8(0, 0, 0, 0.0), 1.0, Stroke::Plain);
        p.restore();
    });
    assert_eq!(ink_box(&z), Some((6, 6, 22, 22)));
    assert_eq!(total_ink(&z), 256.0);
}

// ---- bitmaps ----

/// 2 × 2 premultiplied BGRA: blue, green / red, half-transparent black.
const CHECKER: [u8; 16] = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 0, 0, 0, 128];

#[test]
fn bitmaps_are_copied_blended_and_scaled() {
    let s = draw(12, 6, 1.0, |p| {
        p.bitmap(1, 2, 2, &CHECKER, Rect::new(1.0, 1.0, 3.0, 3.0), 1.0);
        p.bitmap(1, 2, 2, &CHECKER, Rect::new(4.0, 1.0, 6.0, 3.0), 0.5);
        p.bitmap(1, 2, 2, &CHECKER, Rect::new(7.0, 1.0, 11.0, 5.0), 1.0);
        // Too little data, an empty image or an empty box: nothing.
        p.bitmap(2, 2, 2, &CHECKER[..12], Rect::new(0.0, 0.0, 2.0, 2.0), 1.0);
        p.bitmap(3, 0, 2, &CHECKER, Rect::new(0.0, 0.0, 2.0, 2.0), 1.0);
        p.bitmap(4, 2, 2, &CHECKER, Rect::new(0.0, 0.0, 0.0, 2.0), 1.0);
    });
    assert_eq!(px(&s, 1, 1), [255, 0, 0, 255]);
    assert_eq!(px(&s, 2, 1), [0, 255, 0, 255]);
    assert_eq!(px(&s, 1, 2), [0, 0, 255, 255]);
    // Half-transparent black over white.
    assert!(near(px(&s, 2, 2)[0] as u32, 127, 1));
    // At half opacity over white: blue stays, the rest goes half-way.
    let half = px(&s, 4, 1);
    assert!(half[0] == 255 && near(half[1] as u32, 127, 1) && near(half[2] as u32, 127, 1));
    assert_eq!(px(&s, 0, 0), WHITE);
    // Doubled, bilinear: the corners keep their colour, the middle mixes.
    assert_eq!(px(&s, 7, 1), [255, 0, 0, 255]);
    assert_eq!(px(&s, 10, 1), [0, 255, 0, 255]);
    assert_eq!(px(&s, 7, 4), [0, 0, 255, 255]);
    let mid = px(&s, 8, 1);
    assert!(
        near(mid[0] as u32, 191, 2) && near(mid[1] as u32, 64, 2),
        "{mid:?}"
    );
}

#[test]
fn a_bitmap_is_cached_until_forgotten() {
    let mut s = white(4, 2, 1.0);
    let mut c = Canvas::default();
    let all = Rect::new(0.0, 0.0, 4.0, 2.0);
    let red = [0u8, 0, 255, 255];
    let green = [0u8, 255, 0, 255];
    let dest = Rect::new(0.0, 0.0, 1.0, 1.0);
    c.begin_frame();
    Painter::new(&mut s, &mut c, Theme::LIGHT, all).bitmap(5, 1, 1, &red, dest, 1.0);
    assert_eq!(px(&s, 0, 0), red);
    // The same id draws the cached pixels, whatever is passed …
    c.begin_frame();
    Painter::new(&mut s, &mut c, Theme::LIGHT, all).bitmap(5, 1, 1, &green, dest, 1.0);
    assert_eq!(px(&s, 0, 0), red);
    // … until the image is forgotten, or everything is.
    c.forget_bitmap(5);
    c.begin_frame();
    Painter::new(&mut s, &mut c, Theme::LIGHT, all).bitmap(5, 1, 1, &green, dest, 1.0);
    assert_eq!(px(&s, 0, 0), green);
    c.reset();
    Painter::new(&mut s, &mut c, Theme::LIGHT, all).bitmap(5, 1, 1, &red, dest, 1.0);
    assert_eq!(px(&s, 0, 0), red);
    // Many images: the cache is trimmed to those still drawn.
    for frame in 0..8u64 {
        c.begin_frame();
        let mut p = Painter::new(&mut s, &mut c, Theme::LIGHT, all);
        for i in 0..100 {
            p.bitmap(1000 + frame * 100 + i, 1, 1, &red, dest, 1.0);
        }
    }
    assert!(c.bitmaps.len() <= 500, "{} bitmaps kept", c.bitmaps.len());
}

// ---- text ----

/// False (with a note) on a machine with no font at all: nothing to test.
fn have_fonts() -> bool {
    let ok = gfx::measure("Text", &TextStyle::new(12.0)).0 > 0.0;
    if !ok {
        eprintln!("SKIPPED: no font is installed");
    }
    ok
}

#[test]
fn text_is_drawn_where_its_layout_says() {
    if !have_fonts() {
        return;
    }
    let st = TextStyle::new(12.0);
    let (w, h) = gfx::measure("Invented", &st);
    assert_eq!(h, 16.0);
    let r = Rect::new(10.0, 6.0, 110.0, 22.0);
    let left = draw(120, 30, 1.0, |p| p.text("Invented", r, &st, BLACK));
    let (l, t, rr, b) = ink_box(&left).expect("text was drawn");
    assert!((9..=12).contains(&l), "starts at the left of its box: {l}");
    assert!((rr as f32 - (10.0 + w)).abs() < 2.5, "{rr} vs {}", 10.0 + w);
    assert!(
        t >= 6 && b <= 22 && b - t >= 7,
        "inside its line box: {t}..{b}"
    );
    let right = draw(120, 30, 1.0, |p| p.text("Invented", r, &st.right(), BLACK));
    let (l2, _, r2, _) = ink_box(&right).unwrap();
    assert!(
        (109..=111).contains(&r2),
        "ends at the right of its box: {r2}"
    );
    assert!((l2 as f32 - (110.0 - w)).abs() < 2.5);
    let mid = draw(120, 30, 1.0, |p| p.text("Invented", r, &st.center(), BLACK));
    let (l3, _, r3, _) = ink_box(&mid).unwrap();
    assert!(((l3 + r3) as f32 / 2.0 - 60.0).abs() < 1.5, "{l3}..{r3}");
    // Bold is heavier; a larger size is larger.
    assert!(
        total_ink(&draw(120, 30, 1.0, |p| p.text(
            "Invented",
            r,
            &st.bold(),
            BLACK
        ))) > total_ink(&left) * 1.1
    );
    // Nothing for no text, no colour or no box.
    let none = draw(120, 30, 1.0, |p| {
        p.text("", r, &st, BLACK);
        p.text("Invented", r, &st, BLACK.with_alpha(0.0));
        p.text("Invented", Rect::new(10.0, 6.0, 10.0, 22.0), &st, BLACK);
    });
    assert_eq!(ink_box(&none), None);
}

#[test]
fn text_is_trimmed_wrapped_and_dropped() {
    if !have_fonts() {
        return;
    }
    let st = TextStyle::new(12.0);
    let long = "An invented title that does not fit in its box";
    let r = Rect::new(4.0, 4.0, 84.0, 20.0);
    let cut = draw(200, 60, 1.0, |p| p.text(long, r, &st, BLACK));
    let (_, _, right, _) = ink_box(&cut).unwrap();
    assert!(right <= 85, "trimmed text stays in its box: {right}");
    assert!(right >= 70, "… and fills it: {right}");
    let over = draw(200, 60, 1.0, |p| p.text(long, r, &st.no_ellipsis(), BLACK));
    assert!(ink_box(&over).unwrap().2 > 150, "untrimmed text overflows");

    // Wrapped: several lines, each inside the box's width.
    let wrap = st.wrapping().top();
    let wr = Rect::new(4.0, 4.0, 84.0, 60.0);
    let (lay, e) = gfx::layout_with_extent(long, &wrap, 80.0, 56.0).unwrap();
    let e = e.unwrap();
    assert!(e.height >= 48.0 && e.height % 16.0 == 0.0, "{e:?}");
    // (The width counts the space a line was broken at.)
    assert!(e.width <= 85.0 && e.top == 0.0 && e.left == 0.0, "{e:?}");
    drop(lay);
    let wrapped = draw(200, 70, 1.0, |p| p.text(long, wr, &wrap, BLACK));
    let (l, t, rr, b) = ink_box(&wrapped).unwrap();
    assert!(l >= 3 && rr <= 85 && t >= 4, "{l} {t} {rr} {b}");
    assert!(
        b as f32 > 4.0 + e.height - 12.0,
        "the last line is drawn: {b}"
    );
    // A hard line break.
    let two = gfx::layout_with_extent("one\ntwo", &st.top(), 80.0, 56.0)
        .unwrap()
        .1
        .unwrap();
    assert_eq!(two.height, 32.0);

    // The drop is the same text one DIP lower.
    let plain = draw(100, 30, 1.0, |p| p.text("Drop", r, &st, BLACK));
    let dropped = draw(100, 30, 1.0, |p| {
        p.text_drop("Drop", r, &st, BLACK, Rgba::rgb8(255, 0, 0, 1.0))
    });
    let (pb, db) = (ink_box(&plain).unwrap(), ink_box(&dropped).unwrap());
    assert_eq!((db.0, db.1, db.2, db.3), (pb.0, pb.1, pb.2, pb.3 + 1));
    let no_drop = draw(100, 30, 1.0, |p| {
        p.text_drop("Drop", r, &st, BLACK, Rgba::TRANSPARENT)
    });
    assert_eq!(no_drop.data(), plain.data());
}

#[test]
fn text_styles_change_the_layout() {
    if !have_fonts() {
        return;
    }
    let st = TextStyle::new(12.0);
    let w = |s: &str, st: &TextStyle| gfx::measure(s, st).0;
    let spaced = TextStyle {
        letter_spacing: 2.0,
        ..st
    };
    let plain = w("NEXT", &st);
    assert!(
        (w("NEXT", &spaced) - plain - 8.0).abs() < 0.01,
        "2 DIPs after each of 4"
    );
    // Tabular figures: every digit as wide as every other.
    let tab = st.tabular();
    assert!((w("1111", &tab) - w("0000", &tab)).abs() < 0.01);
    assert!((w("1:11", &tab) - w("0:08", &tab)).abs() < 0.01);
    // Line height: the box of one line.
    let tall = TextStyle {
        line_height: 22.0,
        ..st
    };
    assert_eq!(gfx::measure("x", &tall).1, 22.0);
    assert_eq!(gfx::measure("x", &TextStyle::new(20.0)).1, 28.0);
    // The same string at another size or weight is another width.
    assert!(w("Invented", &TextStyle::new(13.0)) > w("Invented", &st));
    assert!(w("Invented", &st.bold()) > w("Invented", &st));
    // An unknown family falls back rather than drawing nothing.
    let odd = TextStyle {
        family: Some("No Such Family 123"),
        ..st
    };
    assert!(w("Invented", &odd) > 0.0);
    assert!(!gfx::family_installed("No Such Family 123"));
    assert!(gfx::family_installed(&gfx::ui_font()) || gfx::ui_font() == "Segoe UI");
}

#[test]
fn text_scales_with_the_surface_and_stays_sharp() {
    if !have_fonts() {
        return;
    }
    let st = TextStyle::new(12.0);
    let r = Rect::new(4.0, 2.0, 100.0, 18.0);
    let one = draw(110, 22, 1.0, |p| p.text("Hill", r, &st, BLACK));
    let big = draw(165, 33, 1.5, |p| p.text("Hill", r, &st, BLACK));
    let (a, b) = (ink_box(&one).unwrap(), ink_box(&big).unwrap());
    let (wa, wb) = ((a.2 - a.0) as f32, (b.2 - b.0) as f32);
    assert!((wb / wa - 1.5).abs() < 0.2, "{wa} → {wb}");
    assert!((b.0 as f32 - a.0 as f32 * 1.5).abs() <= 2.0);
    // Vertical hinting: the baseline is a whole row, so the feet of
    // "Hill" end in a row of full ink above an empty one.
    for s in [&one, &big] {
        let (l, _, rr, bottom) = ink_box(s).unwrap();
        let strongest = (l..rr).map(|x| ink(s, x, bottom - 1)).max().unwrap();
        assert!(strongest > 200, "soft baseline: {strongest}");
    }
    // White text on black gets no extra weight; black on white does.
    let cov = |s: &Surface| total_ink(s);
    let mut dark = Surface::new(110, 22, 1.0);
    for p in dark.data_mut().chunks_exact_mut(4) {
        p.copy_from_slice(&[0, 0, 0, 255]);
    }
    let mut c = Canvas::default();
    Painter::new(
        &mut dark,
        &mut c,
        Theme::DARK,
        Rect::new(0.0, 0.0, 110.0, 22.0),
    )
    .text("Hill", r, &st, Rgba::WHITE);
    let lit = (110.0 * 22.0) - cov(&dark);
    assert!(cov(&one) > lit, "{} vs {lit}", cov(&one));
    assert!(cov(&one) < lit * 1.35);
}

// ---- culling and partial repaints ----

const ICON: &str = "M2 12 C8 0 14 0 20 12 C26 24 32 24 38 12 A6 6 0 0 1 50 12 L56 4";
const STAR: [(f32, f32); 5] = [
    (15.0, 0.0),
    (24.0, 27.0),
    (0.5, 10.0),
    (29.5, 10.0),
    (6.0, 27.0),
];

/// A bit of everything the painter draws, on and across pixel boundaries.
fn everything(p: &mut Painter) {
    let t = p.theme;
    let two = [Rgba::hex(0x2b6cb0), Rgba::hex(0xf2c6dd)];
    p.fill_rect(
        Rect::new(0.0, 0.0, 200.0, 120.0),
        t.g(crate::theme::G::Mini),
    );
    crate::skin::drop_shadow(
        p,
        Rect::xywh(8.0, 8.0, 50.0, 22.0),
        4.0,
        0.0,
        2.0,
        6.0,
        BLACK,
    );
    crate::skin::push_button(
        p,
        Rect::xywh(8.0, 8.0, 50.0, 22.0),
        crate::skin::State::Hover,
        true,
        false,
        true,
    );
    crate::skin::round_button(
        p,
        Rect::xywh(64.0, 4.0, 32.0, 32.0),
        crate::skin::State::Normal,
        true,
        crate::icons::Transport::Play,
        14.0,
    );
    crate::skin::inset_shadow(
        p,
        Rect::xywh(100.5, 6.0, 40.0, 24.0),
        BLACK.with_alpha(0.5),
        1.0,
        4.0,
    );
    p.fill_round(
        Rect::xywh(146.0, 6.5, 48.5, 23.0),
        7.0,
        Fill::Diag(two, (1.0, 1.0)),
    );
    p.stroke_round_tsb(
        Rect::xywh(146.0, 6.0, 48.0, 24.0),
        7.0,
        two[0],
        BLACK,
        two[1],
    );
    p.fill_ellipse(Rect::xywh(8.3, 40.2, 30.0, 20.0), Fill::Pair(two));
    p.stroke_ellipse(Rect::xywh(44.0, 40.0, 24.0, 20.0), BLACK, 1.5);
    p.stroke_round_centered(Rect::xywh(74.5, 40.5, 30.0, 19.0), 5.0, two[0], 1.0);
    p.focus_rect(Rect::xywh(110.0, 40.0, 31.0, 20.0), BLACK);
    p.line((146.0, 42.0), (194.0, 58.0), BLACK, 2.5, Stroke::Round);
    p.etched_h(146.0, 194.0, 60.0);
    p.etched_v(143.0, 40.0, 60.0);
    p.fill_rect(Rect::xywh(100.0, 34.0, 40.0, 3.0), Fill::SplitH(two));
    p.translate(8.0, 66.0);
    p.fill_polygon(&STAR, Fill::Pair(two));
    p.translate(34.0, 2.0);
    p.stroke_path(ICON, BLACK, 1.5, Stroke::Plain);
    p.fill_path_evenodd(FRAME, two[0]);
    p.restore();
    p.restore();
    p.save_transform(
        Xform::skew(-10.0, 0.0) * Xform::scale(1.3, 1.3) * Xform::translation(110.0, 68.0),
    );
    p.fill_rect(Rect::xywh(0.0, 0.0, 12.0, 18.0), two[0]);
    p.stroke_path(ICON, two[1], 1.0, Stroke::Round);
    p.restore();
    crate::icons::draw(
        p,
        crate::icons::Icon::Gear,
        Rect::xywh(170.0, 68.0, 24.0, 24.0),
        BLACK,
    );
    p.push_clip(Rect::xywh(10.0, 96.5, 120.0, 14.0));
    p.text_drop(
        "Clipped 灯塔在远方 text, trimmed at the end of its box",
        Rect::xywh(8.0, 96.0, 140.0, 16.0),
        &TextStyle::new(12.0).bold(),
        t.c(C::HeaderTitle),
        Rgba::WHITE.with_alpha(0.6),
    );
    p.pop_clip();
    p.text(
        "wrapped text over two lines",
        Rect::xywh(136.0, 92.0, 60.0, 28.0),
        &TextStyle::new(11.0).wrapping().center(),
        BLACK,
    );
    p.bitmap(77, 2, 2, &CHECKER, Rect::xywh(150.5, 70.0, 15.0, 15.0), 0.7);
}

#[test]
fn painting_any_part_gives_the_pixels_of_a_full_paint_at_any_scale() {
    for scale in [1.0f32, 1.25, 1.5, 2.0] {
        let (w, h) = ((200.0 * scale) as u32, (120.0 * scale) as u32);
        let frame = |s: &mut Surface, c: &mut Canvas, clip: Rect| {
            c.begin_frame();
            let mut p = Painter::new(s, c, Theme::LIGHT, clip);
            p.fill_rect(clip, Rgba::WHITE);
            everything(&mut p);
        };
        let all = Rect::new(0.0, 0.0, 200.0, 120.0);
        let (mut full, mut fc) = (Surface::new(w, h, scale), Canvas::default());
        frame(&mut full, &mut fc, all);
        let (mut part, mut pc) = (Surface::new(w, h, scale), Canvas::default());
        frame(&mut part, &mut pc, all);
        assert!(
            full.data() == part.data(),
            "two full paints differ at {scale}"
        );
        let drawn = full.data().chunks(4).filter(|p| *p != WHITE).count();
        assert!(drawn > (w * h / 2) as usize, "only {drawn} pixels drawn");

        let mut g = Rng::new(7);
        for i in 0..300 {
            // What a window invalidates: whole device pixels, as DIPs.
            let (pw, ph) = match i % 3 {
                0 => (1 + g.below(8), 1 + g.below(h as usize)),
                1 => (1 + g.below(w as usize), 1 + g.below(8)),
                _ => (1 + g.below(80), 1 + g.below(60)),
            };
            let (x, y) = (g.below(w as usize), g.below(h as usize));
            let clip = Rect::new(
                x as f32 / scale,
                y as f32 / scale,
                (x + pw).min(w as usize) as f32 / scale,
                (y + ph).min(h as usize) as f32 / scale,
            );
            frame(&mut part, &mut pc, clip);
            if let Some(i) = full
                .data()
                .chunks(4)
                .zip(part.data().chunks(4))
                .position(|(a, b)| a != b)
            {
                panic!(
                    "at {scale}: repainting {clip:?} changed pixel ({}, {})",
                    i as u32 % w,
                    i as u32 / w
                );
            }
        }
    }
}

#[test]
fn what_is_off_the_clip_or_the_surface_is_left_out() {
    // Shapes reaching past every edge of a small surface: no panic, and
    // the part inside is what a larger surface shows there.
    let big = draw(260, 180, 1.0, |p| {
        p.translate(30.0, 30.0);
        everything(p);
        p.restore();
    });
    let small = draw(100, 60, 1.0, |p| {
        p.translate(-40.0, -20.0);
        everything(p);
        p.restore();
    });
    for y in 0..60 {
        for x in 0..100 {
            // (A gradient may round one step differently at another place.)
            let (a, b) = (px(&small, x, y), px(&big, x + 70, y + 50));
            assert!(
                (0..4).all(|i| a[i].abs_diff(b[i]) <= 2),
                "({x}, {y}): {a:?} vs {b:?}"
            );
        }
    }
    // An empty clip, a clip off the surface, a huge shape, bad numbers.
    let mut s = white(20, 20, 1.0);
    let mut c = Canvas::default();
    for clip in [
        Rect::new(5.0, 5.0, 5.0, 9.0),
        Rect::new(-50.0, -50.0, -10.0, -10.0),
        Rect::new(30.0, 0.0, 90.0, 20.0),
    ] {
        everything(&mut Painter::new(&mut s, &mut c, Theme::LIGHT, clip));
    }
    assert_eq!(ink_box(&s), None);
    let mut p = Painter::new(
        &mut s,
        &mut c,
        Theme::LIGHT,
        Rect::new(0.0, 0.0, 20.0, 20.0),
    );
    p.fill_round(
        Rect::new(-1.0e7, -1.0e7, 1.0e7, 1.0e7),
        3.0e6,
        BLACK.with_alpha(0.0),
    );
    p.fill_ellipse(Rect::new(f32::NAN, 0.0, 5.0, 5.0), BLACK);
    p.fill_rect(
        Rect::new(0.0, f32::NEG_INFINITY, 1.0, f32::INFINITY),
        BLACK.with_alpha(0.0),
    );
    p.line((f32::NAN, 0.0), (5.0, 5.0), BLACK, 1.0, Stroke::Round);
    p.stroke_round_centered(Rect::new(2.0, 2.0, 8.0, 8.0), 2.0, BLACK, f32::NAN);
    p.save_transform(Xform::scale(0.0, 0.0));
    p.fill_ellipse(Rect::new(0.0, 0.0, 5.0, 5.0), BLACK);
    p.text(
        "x",
        Rect::new(0.0, 0.0, 5.0, 5.0),
        &TextStyle::new(12.0),
        BLACK,
    );
    p.restore();
    // Too far for the rasteriser's fixed point: left out, not garbled.
    p.fill_ellipse(Rect::new(-1.0e7, -1.0e7, 1.0e7, 1.0e7), BLACK);
    assert_eq!(ink_box(&s), None);
}

#[test]
fn a_surface_reports_its_size_and_resizes() {
    let mut s = Surface::new(3, 2, 1.5);
    assert_eq!((s.width(), s.height(), s.scale()), (3, 2, 1.5));
    assert_eq!(s.data().len(), 24);
    assert!(s.data().iter().all(|b| *b == 0), "transparent at first");
    s.resize(5, 4, 0.0);
    assert_eq!((s.width(), s.height(), s.scale()), (5, 4, 1.0));
    assert_eq!(s.data_mut().len(), 80);
    // No pixels: drawing is a no-op.
    let mut empty = Surface::new(0, 0, 1.0);
    let mut c = Canvas::default();
    everything(&mut Painter::new(
        &mut empty,
        &mut c,
        Theme::LIGHT,
        Rect::new(0.0, 0.0, 9.0, 9.0),
    ));
}

#[test]
fn no_shape_however_odd_makes_the_painter_panic() {
    let mut s = white(64, 48, 1.5);
    let mut c = Canvas::default();
    let mut g = Rng::new(99);
    let num = |g: &mut Rng| match g.below(12) {
        0 => 0.0,
        1 => g.range(-1.0e9, 1.0e9),
        2 => g.range(-0.01, 0.01),
        3 => g.range(-40000.0, 40000.0),
        _ => g.range(-30.0, 90.0),
    };
    for i in 0..1500 {
        let clip = Rect::new(0.0, 0.0, 43.0, 32.0);
        let mut p = Painter::new(&mut s, &mut c, Theme::LIGHT, clip);
        let m = match g.below(6) {
            0 => Xform::scale(num(&mut g), num(&mut g)),
            1 => Xform::skew(g.range(-89.0, 89.0), g.range(-89.0, 89.0)),
            2 => Xform::rotation(num(&mut g)) * Xform::translation(num(&mut g), num(&mut g)),
            _ => Xform::translation(g.range(-20.0, 40.0), g.range(-20.0, 40.0)),
        };
        p.save_transform(m);
        let r = Rect::new(num(&mut g), num(&mut g), num(&mut g), num(&mut g));
        let (w, rad) = (num(&mut g).abs() % 50.0, num(&mut g));
        let col = BLACK.with_alpha(0.3);
        match i % 9 {
            0 => p.fill_rect(r, Fill::Diag([col, BLACK], (num(&mut g), num(&mut g)))),
            1 => p.fill_round(r, rad, Fill::Pair([col, BLACK])),
            2 => p.fill_ellipse(r, col),
            3 => p.stroke_ellipse(r, col, w),
            4 => p.stroke_round_centered(r, rad, col, w),
            5 => p.line((r.l, r.t), (r.r, r.b), col, w, Stroke::Round),
            6 => p.stroke_path(ICON, col, w, Stroke::Plain),
            7 => p.text("Ag 灯", r, &TextStyle::new(w), col),
            _ => p.bitmap(i as u64, 2, 2, &CHECKER, r, 0.5),
        }
        p.push_clip(r);
        p.fill_path_evenodd(FRAME, col);
        p.stroke_round(r, rad, col);
        p.focus_rect(Rect::new(1.0, 1.0, 9.0, 9.0), col);
    }
}

#[test]
fn characters_the_ui_font_lacks_come_from_other_fonts() {
    if !have_fonts() {
        return;
    }
    let st = TextStyle::new(12.0);
    // Whatever is installed: every string has a width, twice the text is
    // twice as wide, and a second look-up is the same (and cached).
    for t in [
        "灯塔",
        "かな",
        "한글",
        "ไทย",
        "שלום",
        "مرحبا",
        "∮⌘",
        "\u{10FFFD}",
    ] {
        let w = gfx::measure(t, &st).0;
        assert!(w > 0.0, "{t}");
        let twice = gfx::measure(&format!("{t}{t}"), &st).0;
        assert!(twice > w * 1.5 && twice < w * 2.5, "{t}: {w} then {twice}");
        assert_eq!(gfx::measure(t, &st).0, w);
    }
    // CJK sits on the baseline of the Latin text beside it: mixed text is
    // one line of the usual height, and drawn inside its line box.
    assert_eq!(gfx::measure("Chill 放松 mix", &st).1, 16.0);
    let s = draw(120, 20, 1.0, |p| {
        p.text("Chill 放松", Rect::new(2.0, 2.0, 118.0, 18.0), &st, BLACK)
    });
    let (_, t, _, b) = ink_box(&s).unwrap();
    assert!(t >= 2 && b <= 18, "{t}..{b}");
}
