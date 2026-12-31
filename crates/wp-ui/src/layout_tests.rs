use super::*;
use crate::geom::tests::Rng;

fn any_bar(g: &mut Rng) -> Rect {
    Rect::xywh(
        g.range(-50.0, 500.0),
        g.range(-50.0, 500.0),
        g.range(8.0, 600.0),
        g.range(7.0, 40.0),
    )
}

// ---- slider and seek bar ----

#[test]
fn groove_is_seven_tall_on_a_whole_dip() {
    let mut g = Rng::new(1);
    for _ in 0..500 {
        let r = any_bar(&mut g);
        let gr = groove_rect(r);
        assert_eq!((gr.l, gr.r), (r.l, r.r));
        assert_eq!(gr.h(), 7.0);
        assert_eq!(gr.t, gr.t.round());
        assert!((gr.cy() - r.cy()).abs() <= 0.5, "{r:?} {gr:?}");
    }
    // The seek bar of the design: 16 tall at y = 100.
    assert_eq!(
        groove_rect(Rect::xywh(10.0, 100.0, 300.0, 16.0)),
        Rect::new(10.0, 105.0, 310.0, 112.0)
    );
}

#[test]
fn slider_value_and_x_are_inverse() {
    let mut g = Rng::new(2);
    for _ in 0..2000 {
        let r = any_bar(&mut g);
        let v = g.unit();
        let x = knob_x(r, v);
        assert!(
            x >= r.l + 1.0 - 1e-3 && x <= r.r - 1.0 + 1e-3,
            "{r:?} {v} {x}"
        );
        assert!((value_at(r, x) - v).abs() < 1e-3, "{r:?} {v}");
        // And the other way, for a point on the groove.
        let x = g.range(r.l + 1.0, r.r - 1.0);
        assert!((knob_x(r, value_at(r, x)) - x).abs() < 1e-2, "{r:?} {x}");
    }
    let r = Rect::xywh(100.0, 0.0, 202.0, 16.0);
    assert_eq!(knob_x(r, 0.0), 101.0);
    assert_eq!(knob_x(r, 0.5), 201.0);
    assert_eq!(knob_x(r, 1.0), 301.0);
    assert_eq!(value_at(r, 101.0), 0.0);
    assert_eq!(value_at(r, 151.0), 0.25);
    assert_eq!(value_at(r, 301.0), 1.0);
}

#[test]
fn slider_clamps_outside_the_groove() {
    let r = Rect::xywh(100.0, 0.0, 202.0, 16.0);
    for x in [100.0, 100.9, 0.0, -1e9, f32::NEG_INFINITY] {
        assert_eq!(value_at(r, x), 0.0, "{x}");
    }
    for x in [301.0, 302.0, 5000.0, 1e9, f32::INFINITY] {
        assert_eq!(value_at(r, x), 1.0, "{x}");
    }
    for (v, x) in [
        (-0.5, 101.0),
        (1.5, 301.0),
        (f32::INFINITY, 301.0),
        (f32::NEG_INFINITY, 101.0),
    ] {
        assert_eq!(knob_x(r, v), x, "{v}");
    }
    // Dragging far past either end stays put at the end.
    let mut g = Rng::new(3);
    for _ in 0..1000 {
        let r = any_bar(&mut g);
        let x = g.range(-2000.0, 2000.0);
        let v = value_at(r, x);
        assert!((0.0..=1.0).contains(&v));
        if x <= r.l + 1.0 {
            assert_eq!(v, 0.0);
        }
        if x >= r.r - 1.0 {
            assert_eq!(v, 1.0);
        }
    }
}

#[test]
fn slider_value_grows_with_x() {
    let mut g = Rng::new(4);
    for _ in 0..300 {
        let r = any_bar(&mut g);
        let mut last = -1.0;
        let mut x = r.l - 5.0;
        while x < r.r + 5.0 {
            let v = value_at(r, x);
            assert!(v >= last, "{r:?} at {x}");
            last = v;
            x += 0.37;
        }
        assert_eq!(last, 1.0);
    }
}

#[test]
fn slider_too_narrow_for_a_groove_does_not_misbehave() {
    for w in [0.0, 0.5, 1.0, 2.0, 2.5, 3.0] {
        let r = Rect::xywh(10.0, 0.0, w, 16.0);
        for x in [0.0, 10.0, 10.5, 11.0, 12.0, 13.0, 99.0] {
            let v = value_at(r, x);
            assert!((0.0..=1.0).contains(&v), "width {w} at {x}: {v}");
        }
        assert!(knob_x(r, 0.5).is_finite());
    }
    // An inverted rectangle counts as zero wide.
    let v = value_at(Rect::new(50.0, 0.0, 10.0, 16.0), 30.0);
    assert!((0.0..=1.0).contains(&v));
}

// ---- tabs ----

#[test]
fn tabs_fill_the_strip_evenly() {
    let mut g = Rng::new(5);
    for _ in 0..600 {
        let n = 1 + g.below(8);
        let strip = Rect::xywh(
            g.range(0.0, 40.0).round(),
            g.range(0.0, 200.0).round(),
            g.range(120.0, 900.0).round(),
            24.0,
        );
        let selected = g.below(n);
        let rects: Vec<Rect> = (0..n).map(|i| tab_rect(strip, n, i, selected)).collect();
        assert_eq!(rects[0].l, strip.l + 8.0);
        assert_eq!(rects[n - 1].r, strip.r - 8.0);
        let widths: Vec<f32> = rects.iter().map(Rect::w).collect();
        let (lo, hi) = widths
            .iter()
            .fold((f32::MAX, f32::MIN), |(lo, hi), &w| (lo.min(w), hi.max(w)));
        assert!(hi - lo <= 1.0, "equal widths to the pixel: {widths:?}");
        for (i, r) in rects.iter().enumerate() {
            assert_eq!((r.l, r.r), (r.l.round(), r.r.round()), "whole DIPs");
            assert!(r.w() > 0.0);
            if i == selected {
                assert_eq!((r.t, r.b), (strip.b - 23.0, strip.b));
            } else {
                assert_eq!((r.t, r.b), (strip.b - 21.0, strip.b - 1.0));
            }
            if i > 0 {
                let gap = r.l - rects[i - 1].r;
                assert!((1.0..=3.0).contains(&gap), "gap {gap} in {strip:?} × {n}");
            }
        }
    }
    // The main window of the design: 4 tabs in 760.
    let strip = Rect::xywh(0.0, 100.0, 760.0, 24.0);
    assert_eq!(
        tab_rect(strip, 4, 0, 0),
        Rect::new(8.0, 101.0, 193.0, 124.0)
    );
    assert_eq!(
        tab_rect(strip, 4, 1, 0),
        Rect::new(195.0, 103.0, 379.0, 123.0)
    );
    assert_eq!(
        tab_rect(strip, 4, 3, 0),
        Rect::new(568.0, 103.0, 752.0, 123.0)
    );
}

#[test]
fn tab_hit_testing_matches_the_rectangles() {
    let mut g = Rng::new(6);
    for _ in 0..200 {
        let n = 1 + g.below(6);
        let strip = Rect::xywh(
            g.range(0.0, 30.0).round(),
            50.0,
            g.range(150.0, 700.0).round(),
            24.0,
        );
        let selected = g.below(n);
        let mut seen = vec![false; n];
        let mut x = strip.l - 3.0;
        while x < strip.r + 3.0 {
            for y in [
                strip.b - 24.0,
                strip.b - 23.0,
                strip.b - 22.0,
                strip.b - 12.0,
                strip.b - 1.5,
                strip.b - 0.5,
                strip.b,
            ] {
                let hit = tab_at(strip, n, selected, x, y);
                let want = (0..n).find(|&i| tab_rect(strip, n, i, selected).contains(x, y));
                assert_eq!(hit, want);
                if let Some(i) = hit {
                    seen[i] = true;
                }
            }
            x += 0.5;
        }
        assert!(seen.iter().all(|&s| s), "every tab can be hit: {seen:?}");
    }
    let strip = Rect::xywh(0.0, 100.0, 760.0, 24.0);
    // The margins, the gap between tabs, above and below the strip.
    for (x, y) in [
        (7.9, 110.0),
        (752.0, 110.0),
        (193.5, 110.0),
        (100.0, 100.5),
        (100.0, 124.0),
    ] {
        assert_eq!(tab_at(strip, 4, 0, x, y), None, "({x}, {y})");
    }
    assert_eq!(tab_at(strip, 4, 0, 8.0, 110.0), Some(0));
    assert_eq!(tab_at(strip, 4, 0, 751.9, 110.0), Some(3));
    // Only the selected tab reaches the two rows above and the bottom line.
    assert_eq!(tab_at(strip, 4, 0, 100.0, 101.5), Some(0));
    assert_eq!(tab_at(strip, 4, 1, 100.0, 101.5), None);
    assert_eq!(tab_at(strip, 4, 0, 100.0, 123.5), Some(0));
    assert_eq!(tab_at(strip, 4, 1, 100.0, 123.5), None);
}

#[test]
fn tabs_without_items_or_room() {
    let strip = Rect::xywh(0.0, 0.0, 300.0, 24.0);
    assert_eq!(tab_at(strip, 0, 0, 50.0, 10.0), None);
    // No tab is selected when the index is out of range.
    assert_eq!(tab_rect(strip, 2, 0, 9).h(), 20.0);
    assert_eq!(tab_rect(strip, 2, 1, 9).h(), 20.0);
    // A strip narrower than its margins: nothing to hit, no panic.
    let tiny = Rect::xywh(0.0, 0.0, 10.0, 24.0);
    for x in [0.0, 5.0, 9.0] {
        assert_eq!(tab_at(tiny, 3, 0, x, 10.0), None);
    }
    assert!(tab_rect(tiny, 3, 2, 0).is_empty());
}

// ---- list rows ----

fn tops_of(heights: &[f32]) -> Vec<f32> {
    let mut tops = vec![99.0; 3]; // stale content is replaced
    row_tops(heights.iter().copied(), &mut tops);
    tops
}

#[test]
fn row_tops_accumulate() {
    assert_eq!(tops_of(&[]), [0.0]);
    assert_eq!(tops_of(&[22.0]), [0.0, 22.0]);
    assert_eq!(
        tops_of(&[22.0, 22.0, 30.0, 22.0]),
        [0.0, 22.0, 44.0, 74.0, 96.0]
    );
    // 20 000 rows of 22: exact in f32 (the library size the app targets).
    let tops = tops_of(&vec![22.0; 20_000]);
    assert_eq!(tops.len(), 20_001);
    assert_eq!(tops[20_000], 440_000.0);
    assert_eq!(tops[12_345], 12_345.0 * 22.0);
}

#[test]
fn row_at_finds_uniform_rows() {
    let tops = tops_of(&[22.0; 5]);
    for (cy, want) in [
        (0.0, Some(0)),
        (21.99, Some(0)),
        (22.0, Some(1)),
        (43.9, Some(1)),
        (88.0, Some(4)),
        (109.99, Some(4)),
        (110.0, None),
        (500.0, None),
        (-0.01, None),
        (-500.0, None),
        (f32::NAN, None),
        (f32::INFINITY, None),
    ] {
        let got = row_at(&tops, 5, cy);
        if cy.is_nan() {
            // No row either way; must not panic.
            assert!(got.is_none() || got < Some(5));
        } else {
            assert_eq!(got, want, "{cy}");
        }
    }
    assert_eq!(row_at(&tops_of(&[]), 0, 0.0), None);
    assert_eq!(row_at(&[], 0, 0.0), None);
}

#[test]
fn row_at_with_mixed_and_zero_heights() {
    // Headers 30, rows 22, a collapsed (0) row.
    let heights = [30.0, 22.0, 22.0, 0.0, 30.0, 22.0];
    let tops = tops_of(&heights);
    assert_eq!(row_at(&tops, 6, 29.9), Some(0));
    assert_eq!(row_at(&tops, 6, 30.0), Some(1));
    assert_eq!(row_at(&tops, 6, 73.9), Some(2));
    // The collapsed row is never under the pointer.
    assert_eq!(row_at(&tops, 6, 74.0), Some(4));
    assert_eq!(row_at(&tops, 6, 125.9), Some(5));
    assert_eq!(row_at(&tops, 6, 126.0), None);

    let mut g = Rng::new(7);
    for _ in 0..300 {
        let n = g.below(40);
        let heights: Vec<f32> = (0..n)
            .map(|_| [0.0, 18.0, 22.0, 22.0, 30.5, 44.0][g.below(6)])
            .collect();
        let tops = tops_of(&heights);
        let content = tops[n];
        for _ in 0..50 {
            let cy = g.range(-40.0, content + 40.0);
            match row_at(&tops, n, cy) {
                Some(i) => {
                    assert!(tops[i] <= cy && cy < tops[i + 1], "{cy} in row {i}");
                    assert!(heights[i] > 0.0);
                }
                None => assert!(cy < 0.0 || cy >= content, "{cy} of {content}"),
            }
        }
    }
}

#[test]
fn row_at_ignores_rows_the_model_no_longer_has() {
    // The model shrank and the tops are stale: never a row past the end.
    let tops = tops_of(&[22.0; 5]);
    assert_eq!(row_at(&tops, 3, 50.0), Some(2));
    assert_eq!(row_at(&tops, 3, 70.0), None);
    assert_eq!(row_at(&tops, 0, 10.0), None);
}

#[test]
fn scroll_is_kept_within_the_content() {
    assert_eq!(clamp_scroll(-10.0, 1000.0, 300.0), 0.0);
    assert_eq!(clamp_scroll(0.0, 1000.0, 300.0), 0.0);
    assert_eq!(clamp_scroll(123.5, 1000.0, 300.0), 123.5);
    assert_eq!(clamp_scroll(700.0, 1000.0, 300.0), 700.0);
    assert_eq!(clamp_scroll(700.1, 1000.0, 300.0), 700.0);
    assert_eq!(clamp_scroll(f32::INFINITY, 1000.0, 300.0), 700.0);
    assert_eq!(clamp_scroll(f32::NEG_INFINITY, 1000.0, 300.0), 0.0);
    // Content shorter than the view, or empty: no scrolling.
    assert_eq!(clamp_scroll(50.0, 200.0, 300.0), 0.0);
    assert_eq!(clamp_scroll(50.0, 300.0, 300.0), 0.0);
    assert_eq!(clamp_scroll(50.0, 0.0, 300.0), 0.0);
    assert_eq!(clamp_scroll(50.0, 0.0, 0.0), 0.0);
    // A view with no height shows nothing but may scroll anywhere.
    assert_eq!(clamp_scroll(5000.0, 1000.0, 0.0), 1000.0);
}

#[test]
fn scrolling_a_row_into_view() {
    let tops = tops_of(&[22.0; 100]);
    let page = 220.0;
    // Already visible: nothing to do (also when it touches an edge).
    assert_eq!(scroll_to_show(&tops, 5, 0.0, page), None);
    assert_eq!(scroll_to_show(&tops, 0, 0.0, page), None);
    assert_eq!(scroll_to_show(&tops, 9, 0.0, page), None);
    // Below: its bottom meets the bottom of the view.
    assert_eq!(scroll_to_show(&tops, 10, 0.0, page), Some(22.0));
    assert_eq!(scroll_to_show(&tops, 99, 0.0, page), Some(2200.0 - 220.0));
    // Above, or cut by the top edge: its top meets the top of the view.
    assert_eq!(scroll_to_show(&tops, 3, 500.0, page), Some(66.0));
    assert_eq!(scroll_to_show(&tops, 22, 490.0, page), Some(484.0));
    // Cut by the bottom edge.
    assert_eq!(scroll_to_show(&tops, 32, 490.0, page), Some(726.0 - 220.0));
    // No such row.
    assert_eq!(scroll_to_show(&tops, 100, 0.0, page), None);
    assert_eq!(scroll_to_show(&tops, usize::MAX, 0.0, page), None);
    assert_eq!(scroll_to_show(&[], 0, 0.0, page), None);
    assert_eq!(scroll_to_show(&[0.0], 0, 0.0, page), None);
    // A row taller than the view: its top wins once it is above.
    let tall = tops_of(&[22.0, 500.0, 22.0]);
    assert_eq!(scroll_to_show(&tall, 1, 0.0, page), Some(522.0 - 220.0));
    assert_eq!(scroll_to_show(&tall, 1, 400.0, page), Some(22.0));

    let mut g = Rng::new(8);
    for _ in 0..2000 {
        let n = 1 + g.below(60);
        let heights: Vec<f32> = (0..n).map(|_| [22.0, 30.0, 44.0][g.below(3)]).collect();
        let tops = tops_of(&heights);
        let page = g.range(44.0, 400.0);
        let scroll = clamp_scroll(g.range(-50.0, tops[n]), tops[n], page);
        let i = g.below(n);
        let after = match scroll_to_show(&tops, i, scroll, page) {
            Some(y) => clamp_scroll(y, tops[n], page),
            None => scroll,
        };
        assert!(tops[i] >= after - 1e-3, "row {i} top is visible");
        assert!(
            tops[i + 1] <= after + page + 1e-3,
            "row {i} bottom is visible"
        );
        // Showing it again changes nothing.
        assert_eq!(scroll_to_show(&tops, i, after, page), None);
    }
}

// ---- scroll bar ----

const BAR: Rect = Rect::new(285.0, 10.0, 300.0, 310.0);

#[test]
fn thumb_exists_only_when_there_is_something_to_scroll() {
    assert_eq!(scroll_thumb(BAR, 100.0, 300.0, 0.0), None);
    assert_eq!(scroll_thumb(BAR, 300.0, 300.0, 0.0), None);
    assert_eq!(scroll_thumb(BAR, 0.0, 0.0, 0.0), None);
    assert_eq!(scroll_thumb(BAR, 100.0, 0.0, 0.0), None);
    assert_eq!(scroll_thumb(BAR, 100.0, -5.0, 0.0), None);
    assert!(scroll_thumb(BAR, 300.1, 300.0, 0.0).is_some());
    assert_eq!(sb_part_at(BAR, 100.0, 300.0, 0.0, 150.0), None);
    assert_eq!(sb_part_at(BAR, 300.0, 300.0, 0.0, 12.0), None);
    assert_eq!(sb_drag(BAR, 100.0, 300.0, 7.0, 0.0, 150.0), 7.0);
}

#[test]
fn thumb_size_and_position() {
    // Track: 300 − 2 × 15 arrows − 2 = 268, from y = 26.
    let th = scroll_thumb(BAR, 600.0, 300.0, 0.0).unwrap();
    assert_eq!(th, Rect::new(286.0, 26.0, 300.0, 160.0));
    let th = scroll_thumb(BAR, 600.0, 300.0, 300.0).unwrap();
    assert_eq!(th, Rect::new(286.0, 160.0, 300.0, 294.0));
    let th = scroll_thumb(BAR, 600.0, 300.0, 150.0).unwrap();
    assert_eq!((th.t, th.b), (93.0, 227.0));
    // A huge list: the thumb keeps its 18-DIP minimum.
    let th = scroll_thumb(BAR, 440_000.0, 300.0, 0.0).unwrap();
    assert_eq!(th.h(), 18.0);
    let th = scroll_thumb(BAR, 440_000.0, 300.0, 439_700.0).unwrap();
    assert_eq!((th.t, th.b), (276.0, 294.0));
    // Out-of-range positions are clamped to the ends.
    assert_eq!(
        scroll_thumb(BAR, 600.0, 300.0, -50.0),
        scroll_thumb(BAR, 600.0, 300.0, 0.0)
    );
    assert_eq!(
        scroll_thumb(BAR, 600.0, 300.0, 9999.0),
        scroll_thumb(BAR, 600.0, 300.0, 300.0)
    );
}

#[test]
fn thumb_stays_on_the_track_and_follows_the_position() {
    let mut g = Rng::new(9);
    for _ in 0..3000 {
        let bar = Rect::xywh(
            g.range(0.0, 500.0).round(),
            g.range(0.0, 200.0).round(),
            15.0,
            g.range(0.0, 900.0).round(),
        );
        let page = g.range(1.0, 900.0);
        let total = page + g.range(0.001, 50_000.0);
        let max = total - page;
        let (track_t, track_b) = (
            bar.t + SB_ARROW + 1.0,
            (bar.b - SB_ARROW - 1.0).max(bar.t + SB_ARROW + 1.0),
        );
        let mut last_t = f32::MIN;
        for k in 0..=10 {
            let pos = max * k as f32 / 10.0;
            let th = scroll_thumb(bar, total, page, pos).unwrap();
            assert!(th.t >= track_t && th.b <= track_b, "{th:?} on {bar:?}");
            assert!(th.t >= last_t, "moves down with the position");
            last_t = th.t;
            assert_eq!((th.l, th.r), (bar.l + 1.0, bar.r));
            let track_h = track_b - track_t;
            assert!(th.h() >= 18.0_f32.min(track_h) && th.h() <= track_h);
            if k == 0 {
                assert_eq!(th.t, track_t);
            }
            if k == 10 {
                assert_eq!(th.b, track_b);
            }
        }
    }
}

#[test]
fn scroll_bar_too_short_for_a_track() {
    // Only the arrows fit (or not even those): an empty thumb, no panic.
    for h in [0.0, 10.0, 30.0, 32.0, 33.0, 40.0] {
        let bar = Rect::xywh(0.0, 0.0, 15.0, h);
        let th = scroll_thumb(bar, 1000.0, 100.0, 450.0).unwrap();
        assert!(th.h() <= (h - 32.0).max(0.0), "{h}: {th:?}");
        for y in [-1.0, 0.0, 5.0, 16.0, 31.0, 50.0] {
            let _ = sb_part_at(bar, 1000.0, 100.0, 450.0, y);
            let p = sb_drag(bar, 1000.0, 100.0, 450.0, 3.0, y);
            assert!((0.0..=900.0).contains(&p), "{h} {y}: {p}");
        }
    }
}

#[test]
fn scroll_bar_parts() {
    let (total, page, pos) = (600.0, 300.0, 150.0); // thumb 93..227
    for (y, part) in [
        (10.0, SbPart::Up),
        (24.9, SbPart::Up),
        (25.0, SbPart::Track),
        (92.9, SbPart::Track),
        (93.0, SbPart::Thumb),
        (226.9, SbPart::Thumb),
        (227.0, SbPart::Track),
        (294.9, SbPart::Track),
        (295.0, SbPart::Down),
        (309.9, SbPart::Down),
        // Captured pointer outside the bar.
        (-100.0, SbPart::Up),
        (5000.0, SbPart::Down),
    ] {
        assert_eq!(sb_part_at(BAR, total, page, pos, y), Some(part), "{y}");
    }
}

#[test]
fn dragging_the_thumb() {
    let (total, page) = (600.0, 300.0); // thumb 134 tall, travel 134
                                        // Grabbed 10 below its top at pos 0 (thumb top 26): no movement yet.
    assert_eq!(sb_drag(BAR, total, page, 0.0, 10.0, 36.0), 0.0);
    // Half way down the travel, the bottom, and beyond both ends.
    assert_eq!(sb_drag(BAR, total, page, 0.0, 10.0, 36.0 + 67.0), 150.0);
    assert_eq!(sb_drag(BAR, total, page, 0.0, 10.0, 36.0 + 134.0), 300.0);
    assert_eq!(sb_drag(BAR, total, page, 0.0, 10.0, 9000.0), 300.0);
    assert_eq!(sb_drag(BAR, total, page, 0.0, 10.0, -9000.0), 0.0);

    // Holding the thumb where it is keeps the position (to the rounding
    // of the thumb to whole DIPs), wherever it is and however it was held.
    let mut g = Rng::new(10);
    for _ in 0..2000 {
        let bar = Rect::xywh(
            0.0,
            g.range(0.0, 50.0).round(),
            15.0,
            g.range(120.0, 800.0).round(),
        );
        let page = bar.h();
        let total = page * g.range(1.05, 40.0);
        let max = total - page;
        let pos = g.range(0.0, max);
        let th = scroll_thumb(bar, total, page, pos).unwrap();
        let grab = g.range(0.0, th.h());
        let travel = bar.h() - 32.0 - th.h();
        let got = sb_drag(bar, total, page, pos, grab, th.t + grab);
        // The thumb is rounded to a whole DIP: half a DIP of travel.
        let tolerance = max / travel.max(1.0) * 0.51 + 1e-2;
        assert!(
            (got - pos).abs() <= tolerance,
            "{pos} → {got} (±{tolerance})"
        );
        assert!((0.0..=max).contains(&got));
    }
}

// ---- karaoke sweep ----

const LINE: Rect = Rect::new(8.0, 300.0, 308.0, 322.0);

#[test]
fn sweep_cut_positions() {
    // Text from x = 18, 200 wide.
    assert_eq!(sweep_cut(18.0, 200.0, 0.25), 68.0);
    assert_eq!(sweep_cut(18.0, 200.0, 1.0), 218.0);
    // Past the end is the end.
    assert_eq!(sweep_cut(18.0, 200.0, 1.5), 218.0);
    assert_eq!(sweep_cut(18.0, 200.0, f32::INFINITY), 218.0);
    // Nothing sung: no overlay, which would start 1 left of the text.
    assert_eq!(sweep_cut(18.0, 200.0, 0.0), 17.0);
    assert_eq!(sweep_cut(18.0, 200.0, -0.3), 17.0);
    assert_eq!(sweep_cut(18.0, 200.0, f32::NAN), 17.0);
    // The first sliver of sweep is at the text's left edge.
    assert_eq!(sweep_cut(18.0, 200.0, f32::MIN_POSITIVE), 18.0);
    // Empty text (nothing measured).
    assert_eq!(sweep_cut(18.0, 0.0, 0.7), 18.0);
}

#[test]
fn sweep_step_forward() {
    let s = sweep_strip(LINE, 18.0, 200.0, 0.25, 0.26);
    assert_eq!(s, Rect::new(67.0, 300.0, 71.0, 322.0));
    // A big jump (seek) is one wide strip.
    let s = sweep_strip(LINE, 18.0, 200.0, 0.1, 0.9);
    assert_eq!(s, Rect::new(37.0, 300.0, 199.0, 322.0));
}

#[test]
fn sweep_step_backward_is_the_same_strip() {
    let fwd = sweep_strip(LINE, 18.0, 200.0, 0.25, 0.75);
    let back = sweep_strip(LINE, 18.0, 200.0, 0.75, 0.25);
    assert_eq!(fwd, back);
    assert_eq!(back, Rect::new(67.0, 300.0, 169.0, 322.0));
}

#[test]
fn sweep_step_that_moves_nothing_repaints_nothing() {
    for (a, b) in [
        (0.4, 0.4),
        (0.0, 0.0),
        (1.0, 1.0),
        // Both past the end, or both before the start.
        (1.0, 1.7),
        (2.0, 1.0),
        (0.0, -1.0),
        (-0.5, -0.1),
    ] {
        let s = sweep_strip(LINE, 18.0, 200.0, a, b);
        assert!(s.is_empty(), "{a} → {b}: {s:?}");
        assert_eq!(s, Rect::default());
    }
    // Empty text: every step with something sung is the same cut.
    assert!(sweep_strip(LINE, 18.0, 0.0, 0.2, 0.9).is_empty());
}

#[test]
fn sweep_first_and_last_steps() {
    // First step of a line: from "no overlay" (1 left of the text).
    let s = sweep_strip(LINE, 18.0, 200.0, 0.0, 0.01);
    assert_eq!(s, Rect::new(16.0, 300.0, 21.0, 322.0));
    // Last step: up to the right end of the text.
    let s = sweep_strip(LINE, 18.0, 200.0, 0.99, 1.0);
    assert_eq!(s, Rect::new(215.0, 300.0, 219.0, 322.0));
    // Straight from nothing to all of it, and back (line restarts).
    let all = Rect::new(16.0, 300.0, 219.0, 322.0);
    assert_eq!(sweep_strip(LINE, 18.0, 200.0, 0.0, 1.0), all);
    assert_eq!(sweep_strip(LINE, 18.0, 200.0, 1.0, 0.0), all);
    assert_eq!(sweep_strip(LINE, 18.0, 200.0, 5.0, -5.0), all);
    // Empty text: starting to sing only removes / adds the overlay's edge.
    assert_eq!(
        sweep_strip(LINE, 18.0, 0.0, 0.0, 0.5),
        Rect::new(16.0, 300.0, 19.0, 322.0)
    );
}

#[test]
fn sweep_strip_covers_both_cuts() {
    let mut g = Rng::new(12);
    for _ in 0..5000 {
        let line = Rect::xywh(
            g.range(0.0, 100.0),
            g.range(0.0, 500.0),
            g.range(50.0, 800.0),
            22.0,
        );
        let left = line.l + 10.0;
        let w = g.range(0.0, 1200.0); // may overflow the line
        let (a, b) = (g.range(-0.2, 1.2), g.range(-0.2, 1.2));
        let s = sweep_strip(line, left, w, a, b);
        let (ca, cb) = (sweep_cut(left, w, a), sweep_cut(left, w, b));
        if ca == cb {
            assert!(s.is_empty());
            continue;
        }
        // Everything between the cuts and a DIP beyond, the full height.
        assert_eq!((s.t, s.b), (line.t, line.b));
        assert_eq!(s.l, ca.min(cb) - 1.0);
        assert_eq!(s.r, ca.max(cb) + 1.0);
        assert!(s.w() >= 2.0);
        // Never left of where an overlay can start.
        assert!(s.l >= left - 2.0);
        assert!(s.r <= left + w + 1.0 + 1e-3);
        // Consecutive steps leave no gap: a → m → b covers a → b.
        let m = g.range(a.min(b), a.max(b));
        let (s1, s2) = (
            sweep_strip(line, left, w, a, m),
            sweep_strip(line, left, w, m, b),
        );
        let joined = s1.union(&s2);
        assert!(joined.l <= s.l && joined.r >= s.r, "{a} → {m} → {b}");
    }
}

// ---- repaint areas ----

#[test]
fn dirty_area_uses_the_reported_part_only_when_nothing_else_changed() {
    let bounds = Rect::new(6.0, 298.0, 310.0, 324.0);
    let part = Rect::new(67.0, 300.0, 71.0, 322.0);
    assert_eq!(dirty_area(bounds, bounds, true, Some(part)), part);
    // Not reported: all of it.
    assert_eq!(dirty_area(bounds, bounds, true, None), bounds);
    // Visibility or enabled state changed: all of it.
    assert_eq!(dirty_area(bounds, bounds, false, Some(part)), bounds);
    // Moved or resized: old and new bounds.
    let moved = bounds.offset(0.0, 40.0);
    assert_eq!(
        dirty_area(bounds, moved, true, Some(part)),
        Rect::new(6.0, 298.0, 310.0, 364.0)
    );
    assert_eq!(dirty_area(bounds, moved, true, None), bounds.union(&moved));
    assert_eq!(dirty_area(bounds, moved, false, None), bounds.union(&moved));
}

#[test]
fn dirty_area_is_clipped_to_the_widget() {
    let bounds = Rect::new(6.0, 298.0, 310.0, 324.0);
    // A strip of overflowing text is cut at the widget's bounds.
    let part = Rect::new(250.0, 300.0, 900.0, 322.0);
    assert_eq!(
        dirty_area(bounds, bounds, true, Some(part)),
        Rect::new(250.0, 300.0, 310.0, 322.0)
    );
    // Entirely outside, or nothing changed: nothing to repaint.
    let outside = Rect::new(400.0, 300.0, 500.0, 322.0);
    assert!(dirty_area(bounds, bounds, true, Some(outside)).is_empty());
    assert!(dirty_area(bounds, bounds, true, Some(Rect::default())).is_empty());
    // ... but "nothing changed" does not hide a move.
    let moved = bounds.offset(5.0, 0.0);
    assert!(!dirty_area(bounds, moved, true, Some(Rect::default())).is_empty());
    let mut g = Rng::new(13);
    for _ in 0..2000 {
        let b = Rect::xywh(
            g.range(0.0, 300.0),
            g.range(0.0, 300.0),
            g.range(1.0, 300.0),
            g.range(1.0, 60.0),
        );
        let part = Rect::xywh(
            g.range(-100.0, 500.0),
            g.range(-100.0, 500.0),
            g.range(0.0, 300.0),
            g.range(0.0, 60.0),
        );
        let d = dirty_area(b, b, true, Some(part));
        if !d.is_empty() {
            assert!(d.l >= b.l && d.t >= b.t && d.r <= b.r && d.b <= b.b);
            assert!(d.l >= part.l && d.r <= part.r);
        }
    }
}

#[test]
fn text_ink_bounds() {
    let r = Rect::new(10.0, 20.0, 110.0, 36.0);
    // Text inside its box: the box.
    assert_eq!(ink_bounds(r, 0.0, 1.0, 60.0, 14.0), r);
    assert_eq!(ink_bounds(r, 40.0, 0.0, 60.0, 16.0), r);
    // No ellipsis and too long: the overflow counts.
    assert_eq!(
        ink_bounds(r, 0.0, 0.0, 250.0, 16.0),
        Rect::new(10.0, 20.0, 260.0, 36.0)
    );
    // Centred text wider than the box overflows both ways.
    assert_eq!(
        ink_bounds(r, -30.0, 0.0, 160.0, 16.0),
        Rect::new(-20.0, 20.0, 140.0, 36.0)
    );
    // Right-aligned and too long: to the left.
    assert_eq!(ink_bounds(r, -80.0, 0.0, 180.0, 16.0).l, -70.0);
    // A line box taller than a short box, centred: above and below.
    assert_eq!(
        ink_bounds(r, 0.0, -3.0, 50.0, 22.0),
        Rect::new(10.0, 17.0, 110.0, 39.0)
    );
    // Wrapped text running out of the bottom.
    assert_eq!(ink_bounds(r, 0.0, 0.0, 100.0, 64.0).b, 84.0);
    let mut g = Rng::new(14);
    for _ in 0..1000 {
        let r = Rect::xywh(
            g.range(-50.0, 300.0),
            g.range(-50.0, 300.0),
            g.range(0.0, 300.0),
            g.range(0.0, 60.0),
        );
        let (l, t, w, h) = (
            g.range(-200.0, 200.0),
            g.range(-30.0, 30.0),
            g.range(0.0, 600.0),
            g.range(0.0, 90.0),
        );
        let ink = ink_bounds(r, l, t, w, h);
        let text = Rect::xywh(r.l + l, r.t + t, w, h);
        for part in [r, text] {
            assert!(ink.l <= part.l && ink.t <= part.t && ink.r >= part.r && ink.b >= part.b);
        }
    }
}

// ---- DPI ----

#[test]
fn dips_to_pixels_round_to_nearest() {
    // 100 %, 125 %, 150 %, 175 %, 200 %.
    for (dips, want) in [
        (0.0, [0, 0, 0, 0, 0]),
        (1.0, [1, 1, 2, 2, 2]),
        (3.0, [3, 4, 5, 5, 6]),
        (12.0, [12, 15, 18, 21, 24]),
        (20.0, [20, 25, 30, 35, 40]),
        (22.0, [22, 28, 33, 39, 44]),
        (0.5, [1, 1, 1, 1, 1]),
        (0.4, [0, 1, 1, 1, 1]),
        (760.0, [760, 950, 1140, 1330, 1520]),
        (-3.0, [-3, -4, -5, -5, -6]),
    ] {
        let got = [96, 120, 144, 168, 192].map(|dpi| to_px(dips, dpi));
        assert_eq!(got, want, "{dips} DIPs");
    }
    // Whole DIPs are exact at whole scales; rounding is within half a pixel.
    let mut g = Rng::new(15);
    for _ in 0..2000 {
        let dips = g.range(-2000.0, 2000.0);
        let dpi = [96, 120, 144, 168, 192, 240, 288, 384][g.below(8)];
        let exact = dips as f64 * dpi as f64 / 96.0;
        assert!(
            (to_px(dips, dpi) as f64 - exact).abs() <= 0.5 + 1e-3,
            "{dips} at {dpi}"
        );
        let whole = dips.round();
        assert_eq!(to_px(whole, 96), whole as i32);
        assert_eq!(to_px(whole, 192), whole as i32 * 2);
        assert_eq!(to_px(whole, 288), whole as i32 * 3);
    }
    // Nonsense in, no panic out.
    assert_eq!(to_px(f32::NAN, 96), 0);
    assert_eq!(to_px(1e30, 96), i32::MAX);
    assert_eq!(to_px(5.0, 0), 0);
}

#[test]
fn invalidated_pixels_cover_the_dip_rectangle() {
    assert_eq!(
        px_rect(Rect::new(10.0, 20.0, 30.0, 40.0), 1.0),
        [9, 19, 31, 41]
    );
    assert_eq!(
        px_rect(Rect::new(10.0, 20.0, 30.0, 40.0), 1.5),
        [14, 29, 46, 61]
    );
    assert_eq!(
        px_rect(Rect::new(10.5, 20.5, 30.5, 40.5), 1.25),
        [12, 24, 40, 52]
    );
    assert_eq!(
        px_rect(Rect::new(-0.5, -0.5, 0.5, 0.5), 2.0),
        [-2, -2, 2, 2]
    );
    let mut g = Rng::new(16);
    for _ in 0..3000 {
        let r = Rect::xywh(
            g.range(-20.0, 2000.0),
            g.range(-20.0, 1200.0),
            g.range(0.01, 800.0),
            g.range(0.01, 400.0),
        );
        let s = [1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0][g.below(7)];
        let [l, t, rr, b] = px_rect(r, s);
        // A pixel of margin each side, and never more than two.
        for (edge, px, sign) in [
            (r.l, l, -1.0),
            (r.t, t, -1.0),
            (r.r, rr, 1.0),
            (r.b, b, 1.0),
        ] {
            let out = (px as f32 - edge * s) * sign;
            assert!(
                (1.0 - 1e-2..=2.0 + 1e-2).contains(&out),
                "{r:?} × {s}: {out}"
            );
        }
    }
}

// ---- tooltip ----

#[test]
fn tooltip_size_follows_the_text_and_the_dpi() {
    let at = TipAnchor::Below { x: 0, y: 0 };
    // 50 wide text: 7 padding + 1 border each side.
    let b = tip_box(50.0, at, 96);
    assert_eq!((b.w, b.h, b.corner), (66, 22, 6));
    // A fractional width is rounded up before scaling.
    assert_eq!(tip_box(50.2, at, 96).w, 67);
    assert_eq!(tip_box(49.01, at, 96).w, 66);
    // 125 %, 150 %, 175 %, 200 %.
    let sizes = [120, 144, 168, 192].map(|dpi| {
        let b = tip_box(50.0, at, dpi);
        (b.w, b.h, b.corner)
    });
    assert_eq!(
        sizes,
        [(83, 28, 8), (99, 33, 10), (116, 39, 10), (132, 44, 12)]
    );
    // Empty text is still a box; the corner never vanishes.
    assert_eq!(tip_box(0.0, at, 96).w, 16);
    assert_eq!(tip_box(0.0, at, 24).corner, 2);
    assert_eq!(tip_box(0.0, at, 1).corner, 2);
}

#[test]
fn tooltip_anchors() {
    // Below-right of the pointer: the top-left corner is the point.
    let b = tip_box(50.0, TipAnchor::Below { x: 412, y: 320 }, 96);
    assert_eq!((b.x, b.y), (412, 320));
    let b = tip_box(50.0, TipAnchor::Below { x: -1200, y: -40 }, 144);
    assert_eq!((b.x, b.y), (-1200, -40));
    // Above the widget: centred on the pointer, bottom edge on the line.
    let b = tip_box(
        50.0,
        TipAnchor::Above {
            cx: 500,
            bottom: 300,
        },
        96,
    );
    assert_eq!((b.x, b.y, b.w, b.h), (467, 278, 66, 22));
    let b = tip_box(
        50.0,
        TipAnchor::Above {
            cx: 500,
            bottom: 300,
        },
        144,
    );
    assert_eq!((b.x, b.y, b.w, b.h), (451, 267, 99, 33));
    // An odd width leans half a pixel left; the bottom is exact.
    let b = tip_box(51.0, TipAnchor::Above { cx: 0, bottom: 0 }, 96);
    assert_eq!((b.x, b.x + b.w, b.y + b.h), (-33, 34, 0));
    let mut g = Rng::new(17);
    for _ in 0..1000 {
        let (cx, bottom) = (g.below(4000) as i32 - 2000, g.below(3000) as i32 - 1000);
        let dpi = [96, 120, 144, 192][g.below(4)];
        let b = tip_box(g.range(0.0, 400.0), TipAnchor::Above { cx, bottom }, dpi);
        assert_eq!(b.y + b.h, bottom);
        let centre2 = 2 * b.x + b.w;
        assert!((centre2 - 2 * cx).abs() <= 1, "centred on the pointer");
    }
}

#[test]
fn tooltip_stays_on_the_screen_and_off_the_pointer() {
    let area = PxRect {
        left: -800,
        top: 30,
        right: 1920,
        bottom: 1040,
    };
    let mut g = Rng::new(23);
    for _ in 0..4000 {
        let dpi = [96, 120, 144, 192][g.below(4)];
        let px = |d: f32| (d * dpi as f32 / 96.0).round() as i32;
        let (mx, my) = (g.below(2720) as i32 - 800, g.below(1010) as i32 + 30);
        let below = TipAnchor::Below {
            x: mx + px(12.0),
            y: my + px(20.0),
        };
        assert_eq!(below.point(dpi), (mx, my));
        // (Over a slider: up to 18 high, the pointer in it.)
        let above = TipAnchor::Above {
            cx: mx,
            bottom: my - px(6.0) - px(3.0),
        };
        for anchor in [below, above] {
            let was = tip_box(g.range(0.0, 500.0), anchor, dpi);
            let b = was.within(Some(area), anchor, dpi);
            assert_eq!((b.w, b.h), (was.w, was.h));
            assert!(b.x >= area.left && b.x + b.w <= area.right, "{b:?}");
            assert!(b.y >= area.top && b.y + b.h <= area.bottom, "{b:?}");
            assert!(b.y > my || b.y + b.h <= my, "over the pointer: {b:?} {my}");
            // Where there is room it is where it was.
            if was.x >= area.left && was.x + was.w <= area.right {
                assert_eq!(b.x, was.x);
            }
            if was.y >= area.top && was.y + was.h <= area.bottom {
                assert_eq!(b.y, was.y);
            }
            assert_eq!(was.within(None, anchor, dpi), was);
        }
    }
    // Wider than the screen: its beginning is what is seen.
    let at = TipAnchor::Below { x: 100, y: 100 };
    assert_eq!(tip_box(5000.0, at, 96).within(Some(area), at, 96).x, -800);
}

#[test]
fn tooltip_is_positioned_only_when_something_changed() {
    let at = |x: i32, y: i32| tip_box(50.0, TipAnchor::Below { x, y }, 96);
    let mut shown = TipShown::default();
    // First show: place it and give it its region.
    assert_eq!(shown.place(true, at(100, 100)), (true, true));
    assert_eq!(shown.placed, Some((100, 100, 66, 22)));
    assert_eq!(shown.shape, Some((66, 22, 6)));
    // The same again (pointer moved along the other axis): nothing.
    assert_eq!(shown.place(false, at(100, 100)), (false, false));
    assert_eq!(shown.place(false, at(100, 100)), (false, false));
    // Following the pointer: moved, same region.
    assert_eq!(shown.place(false, at(101, 100)), (true, false));
    assert_eq!(shown.place(false, at(101, 99)), (true, false));
    assert_eq!(shown.place(false, at(101, 99)), (false, false));
    // New text of the same width in the same place: repainted and placed
    // again (the caller invalidates), same region.
    assert_eq!(shown.place(true, at(101, 99)), (true, false));
}

#[test]
fn tooltip_region_follows_its_size() {
    let below = TipAnchor::Below { x: 10, y: 10 };
    let mut shown = TipShown::default();
    shown.place(true, tip_box(50.0, below, 96));
    // Wider text: moved (the size is part of the placement) and reshaped.
    assert_eq!(shown.place(true, tip_box(80.0, below, 96)), (true, true));
    // A size change alone is noticed without the caller saying so.
    assert_eq!(shown.place(false, tip_box(50.0, below, 96)), (true, true));
    // Another DPI: new size and corner.
    assert_eq!(shown.place(true, tip_box(50.0, below, 144)), (true, true));
    assert_eq!(shown.shape, Some((99, 33, 10)));
    // Same pixels, different corner only.
    let mut b = tip_box(50.0, below, 144);
    b.corner = 12;
    assert_eq!(shown.place(false, b), (false, true));
}

#[test]
fn tooltip_hidden_and_shown_again() {
    let b = tip_box(
        50.0,
        TipAnchor::Above {
            cx: 300,
            bottom: 200,
        },
        96,
    );
    let mut shown = TipShown::default();
    shown.place(true, b);
    shown.hidden();
    assert_eq!(shown.placed, None);
    // The region is still the right one: only positioned (and shown).
    assert_eq!(shown.place(true, b), (true, false));
    // Even if the caller did not flag a change, a hidden tip is placed.
    shown.hidden();
    assert_eq!(shown.place(false, b), (true, false));
    // A region that could not be set is retried at the next show.
    shown.region_failed();
    assert_eq!(shown.place(false, b), (false, true));
    assert_eq!(shown.place(false, b), (false, false));
}
