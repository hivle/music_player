use super::*;

/// Deterministic pseudo-random numbers (xorshift64*): no `rand` crate.
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Rng {
        Rng(seed.max(1))
    }

    pub(crate) fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// Uniform in 0..1.
    pub(crate) fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }

    /// Uniform in lo..hi.
    pub(crate) fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit()
    }

    /// Uniform in 0..n.
    pub(crate) fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn rotation(deg: f32, dx: f32, dy: f32) -> Xform {
    let (s, c) = deg.to_radians().sin_cos();
    Xform {
        m11: c,
        m12: s,
        m21: -s,
        m22: c,
        dx,
        dy,
    }
}

fn scale(sx: f32, sy: f32, dx: f32, dy: f32) -> Xform {
    Xform {
        m11: sx,
        m12: 0.0,
        m21: 0.0,
        m22: sy,
        dx,
        dy,
    }
}

/// The seven-segment run's transform: x skewed by `deg` (as `seg7::SKEW_DEG`).
fn skew_x(deg: f32, dx: f32, dy: f32) -> Xform {
    Xform {
        m21: deg.to_radians().tan(),
        dx,
        dy,
        ..Xform::IDENTITY
    }
}

fn translation(dx: f32, dy: f32) -> Xform {
    Xform {
        dx,
        dy,
        ..Xform::IDENTITY
    }
}

/// A transform of every kind the painter may be given.
fn any_xform(g: &mut Rng) -> Xform {
    let (dx, dy) = (g.range(-150.0, 150.0), g.range(-150.0, 150.0));
    match g.below(8) {
        0 => Xform::IDENTITY,
        1 => translation(dx, dy),
        2 => scale(g.range(0.2, 4.0), g.range(0.2, 4.0), dx, dy),
        // Mirrored and degenerate scales.
        3 => scale(g.range(-3.0, 3.0), g.range(-3.0, 3.0), dx, dy),
        4 => rotation(g.range(-360.0, 360.0), dx, dy),
        5 => skew_x(g.range(-60.0, 60.0), dx, dy),
        6 => {
            // Rotation, then a non-uniform scale: every entry is in use.
            let r = rotation(g.range(-180.0, 180.0), 0.0, 0.0);
            let (sx, sy) = (g.range(0.3, 3.0), g.range(-3.0, 3.0));
            Xform {
                m11: r.m11 * sx,
                m12: r.m12 * sy,
                m21: r.m21 * sx,
                m22: r.m22 * sy,
                dx,
                dy,
            }
        }
        _ => Xform {
            m11: g.range(-2.0, 2.0),
            m12: g.range(-2.0, 2.0),
            m21: g.range(-2.0, 2.0),
            m22: g.range(-2.0, 2.0),
            dx,
            dy,
        },
    }
}

fn any_rect(g: &mut Rng) -> Rect {
    let (x, y) = (g.range(-250.0, 250.0), g.range(-250.0, 250.0));
    match g.below(6) {
        // A point, a hair line each way.
        0 => Rect::new(x, y, x, y),
        1 => Rect::xywh(x, y, g.range(0.0, 300.0), 0.0),
        2 => Rect::xywh(x, y, 0.0, g.range(0.0, 300.0)),
        // Inverted (negative size).
        3 => Rect::new(x, y, x - g.range(0.0, 50.0), y - g.range(0.0, 50.0)),
        _ => Rect::xywh(x, y, g.range(0.0, 300.0), g.range(0.0, 300.0)),
    }
}

fn any_clip(g: &mut Rng) -> Rect {
    Rect::xywh(
        g.range(-200.0, 200.0),
        g.range(-200.0, 200.0),
        g.range(1.0, 500.0),
        g.range(1.0, 400.0),
    )
}

/// Where `m` puts a point, in f64 (the reference for the f32 code).
fn apply64(m: &Xform, x: f64, y: f64) -> (f64, f64) {
    (
        x * m.m11 as f64 + y * m.m21 as f64 + m.dx as f64,
        x * m.m12 as f64 + y * m.m22 as f64 + m.dy as f64,
    )
}

/// Bounds in the target of `r` grown by `pad`, in f64.
fn bounds64(m: &Xform, r: &Rect, pad: f32) -> (f64, f64, f64, f64) {
    let (l, t) = ((r.l - pad) as f64, (r.t - pad) as f64);
    let (rr, b) = ((r.r + pad) as f64, (r.b + pad) as f64);
    let pts = [(l, t), (rr, t), (l, b), (rr, b)].map(|(x, y)| apply64(m, x, y));
    let fold = |f: fn(f64, f64) -> f64, i: usize| {
        pts.iter()
            .map(|p| if i == 0 { p.0 } else { p.1 })
            .reduce(f)
            .unwrap()
    };
    (
        fold(f64::min, 0),
        fold(f64::min, 1),
        fold(f64::max, 0),
        fold(f64::max, 1),
    )
}

#[test]
fn rect_basics() {
    let r = Rect::xywh(8.0, 6.0, 64.0, 64.0);
    assert_eq!(r.r, 72.0);
    assert!(r.contains(8.0, 6.0));
    assert!(!r.contains(72.0, 10.0));
    assert_eq!(r.inset(1.0), Rect::new(9.0, 7.0, 71.0, 69.0));
    assert!(r.intersects(&Rect::xywh(70.0, 60.0, 5.0, 5.0)));
    assert!(!r.intersects(&Rect::xywh(72.0, 60.0, 5.0, 5.0)));
    assert_eq!(Rect::ZERO.union(&r), r);
    assert_eq!(r.centered(10.0, 4.0), Rect::xywh(35.0, 36.0, 10.0, 4.0));
    assert!(Rect::new(5.0, 5.0, 4.0, 9.0).is_empty());
}

#[test]
fn rect_edges_are_half_open() {
    let r = Rect::new(10.0, 20.0, 30.0, 40.0);
    assert!(r.contains(10.0, 20.0));
    assert!(r.contains(29.999, 39.999));
    assert!(!r.contains(30.0, 30.0));
    assert!(!r.contains(20.0, 40.0));
    assert!(!r.contains(9.999, 30.0));
    assert!(!r.contains(f32::NAN, 30.0));
    // Touching rectangles do not overlap.
    assert!(!r.intersects(&Rect::new(30.0, 20.0, 50.0, 40.0)));
    assert!(!r.intersects(&Rect::new(10.0, 0.0, 30.0, 20.0)));
    assert!(r.intersects(&Rect::new(29.9, 39.9, 50.0, 60.0)));
    assert!(r.intersect(&Rect::new(30.0, 20.0, 50.0, 40.0)).is_empty());
    assert!(r
        .intersect(&Rect::new(100.0, 100.0, 120.0, 120.0))
        .is_empty());
    assert_eq!(
        r.intersect(&Rect::new(0.0, 25.0, 15.0, 100.0)),
        Rect::new(10.0, 25.0, 15.0, 40.0)
    );
}

#[test]
fn rect_sizes_and_unions() {
    let inverted = Rect::new(9.0, 9.0, 3.0, 2.0);
    assert_eq!((inverted.w(), inverted.h()), (0.0, 0.0));
    assert!(inverted.is_empty());
    assert!(Rect::ZERO.is_empty());
    assert!(Rect::xywh(1.0, 1.0, 5.0, 0.0).is_empty());
    let (a, b) = (
        Rect::xywh(0.0, 0.0, 4.0, 4.0),
        Rect::xywh(10.0, -2.0, 1.0, 1.0),
    );
    assert_eq!(a.union(&b), Rect::new(0.0, -2.0, 11.0, 4.0));
    assert_eq!(a.union(&b), b.union(&a));
    // An empty rectangle adds nothing, wherever it is.
    assert_eq!(a.union(&inverted), a);
    assert_eq!(inverted.union(&a), a);
    assert_eq!(a.union(&Rect::xywh(500.0, 500.0, 0.0, 9.0)), a);
    assert_eq!(a.inflate(2.0, 1.0), Rect::new(-2.0, -1.0, 6.0, 5.0));
    assert!(a.inflate(-2.0, -2.0).is_empty());
    assert!(a.inset(3.0).is_empty());
    assert_eq!(a.offset(1.5, -1.5), Rect::new(1.5, -1.5, 5.5, 2.5));
    assert_eq!((a.cx(), a.cy()), (2.0, 2.0));
    assert_eq!(Point::new(1.0, 2.0), Point { x: 1.0, y: 2.0 });
}

#[test]
fn rect_union_and_intersect_properties() {
    let mut g = Rng::new(11);
    for _ in 0..2000 {
        let (a, b) = (any_clip(&mut g), any_clip(&mut g));
        let (u, i) = (a.union(&b), a.intersect(&b));
        for r in [a, b] {
            assert!(u.l <= r.l && u.t <= r.t && u.r >= r.r && u.b >= r.b);
        }
        assert_eq!(a.intersects(&b), !i.is_empty(), "{a:?} {b:?}");
        if !i.is_empty() {
            let (x, y) = (i.cx(), i.cy());
            assert!(a.contains(x, y) && b.contains(x, y));
        }
    }
}

#[test]
fn xform_apply() {
    assert_eq!(Xform::IDENTITY.apply(3.0, -4.0), (3.0, -4.0));
    assert_eq!(translation(10.0, 20.0).apply(3.0, -4.0), (13.0, 16.0));
    assert_eq!(scale(2.0, 0.5, 1.0, 1.0).apply(3.0, -4.0), (7.0, -1.0));
    let (x, y) = rotation(90.0, 0.0, 0.0).apply(1.0, 0.0);
    assert!(x.abs() < 1e-6 && (y - 1.0).abs() < 1e-6);
    // Skewing x by −5° moves the top of an 18-unit cell right.
    let (x, y) = skew_x(-5.0, 0.0, 0.0).apply(0.0, -18.0);
    assert!((x - 1.5748).abs() < 1e-3 && y == -18.0);
}

#[test]
fn culling_never_skips_what_reaches_the_clip() {
    // Any point within `pad` of the rectangle that lands inside the clip
    // means the primitive may show: it must not be culled.
    let mut g = Rng::new(0x5eed);
    let (mut kept, mut culled) = (0u32, 0u32);
    for case in 0..60_000 {
        let m = any_xform(&mut g);
        let r = any_rect(&mut g);
        let clip = any_clip(&mut g);
        let pad = [0.0, 0.0, 0.5, 1.0, 2.0, 7.5, 40.0][g.below(7)];
        let off = m.off_clip(&clip, &r, pad);
        if off {
            culled += 1;
        } else {
            kept += 1;
        }
        let (l, t) = ((r.l - pad) as f64, (r.t - pad) as f64);
        let (rr, b) = ((r.r + pad) as f64, (r.b + pad) as f64);
        // Corners, edge midpoints, the centre and a few random points.
        let mut samples = vec![
            (0.0, 0.0),
            (1.0, 0.0),
            (0.0, 1.0),
            (1.0, 1.0),
            (0.5, 0.0),
            (0.5, 1.0),
            (0.0, 0.5),
            (1.0, 0.5),
            (0.5, 0.5),
        ];
        for _ in 0..6 {
            samples.push((g.unit() as f64, g.unit() as f64));
        }
        for (u, v) in samples {
            let (x, y) = apply64(&m, l + (rr - l) * u, t + (b - t) * v);
            let inside =
                x > clip.l as f64 && x < clip.r as f64 && y > clip.t as f64 && y < clip.b as f64;
            assert!(
                !(inside && off),
                "case {case}: culled although ({x}, {y}) is in {clip:?}: {m:?} {r:?} pad {pad}"
            );
        }
        // The bounds of the padded rectangle are what is tested, with 1 DIP
        // of slack: overlapping the clip grown by just under that keeps it.
        let (x0, y0, x1, y1) = bounds64(&m, &r, pad);
        let slack = 0.99;
        let reaches = x1 + slack > clip.l as f64
            && x0 - slack < clip.r as f64
            && y1 + slack > clip.t as f64
            && y0 - slack < clip.b as f64;
        assert!(
            !(reaches && off),
            "case {case}: {m:?} {r:?} {clip:?} pad {pad}"
        );
        // ... and it does cull: clear of the clip by more than the slack.
        let clear = x1 + 1.01 < clip.l as f64
            || x0 - 1.01 > clip.r as f64
            || y1 + 1.01 < clip.t as f64
            || y0 - 1.01 > clip.b as f64;
        assert!(
            !clear || off,
            "case {case}: kept {m:?} {r:?} {clip:?} pad {pad}"
        );
    }
    // Both answers are well represented, so neither assertion is vacuous.
    assert!(
        kept > 10_000 && culled > 10_000,
        "{kept} kept, {culled} culled"
    );
}

#[test]
fn culling_at_the_edges_has_one_dip_of_slack() {
    let clip = Rect::new(100.0, 100.0, 200.0, 150.0);
    let id = Xform::IDENTITY;
    // Touching the clip from outside: an antialiased edge may still colour
    // the first pixel inside, so it is kept; a full DIP away it is not.
    for (touching, away) in [
        (
            Rect::new(50.0, 110.0, 100.0, 120.0),
            Rect::new(50.0, 110.0, 99.0, 120.0),
        ),
        (
            Rect::new(200.0, 110.0, 250.0, 120.0),
            Rect::new(201.0, 110.0, 250.0, 120.0),
        ),
        (
            Rect::new(110.0, 50.0, 120.0, 100.0),
            Rect::new(110.0, 50.0, 120.0, 99.0),
        ),
        (
            Rect::new(110.0, 150.0, 120.0, 190.0),
            Rect::new(110.0, 151.0, 120.0, 190.0),
        ),
    ] {
        assert!(!id.off_clip(&clip, &touching, 0.0), "{touching:?}");
        assert!(id.off_clip(&clip, &away, 0.0), "{away:?}");
    }
    // Just under a DIP away is kept.
    assert!(!id.off_clip(&clip, &Rect::new(50.0, 110.0, 99.01, 120.0), 0.0));
    // Inside, covering, and crossing a corner.
    assert!(!id.off_clip(&clip, &Rect::new(120.0, 120.0, 130.0, 130.0), 0.0));
    assert!(!id.off_clip(&clip, &Rect::new(0.0, 0.0, 900.0, 900.0), 0.0));
    assert!(!id.off_clip(&clip, &Rect::new(190.0, 140.0, 300.0, 300.0), 0.0));
    // Diagonally off a corner: off on one axis is enough.
    assert!(id.off_clip(&clip, &Rect::new(0.0, 0.0, 98.0, 98.0), 0.0));
    assert!(id.off_clip(&clip, &Rect::new(0.0, 120.0, 98.0, 130.0), 0.0));
}

#[test]
fn culling_of_zero_size_and_inverted_rectangles() {
    let clip = Rect::new(0.0, 0.0, 100.0, 100.0);
    let id = Xform::IDENTITY;
    // A point and hair lines inside the clip (a line's span has no area).
    assert!(!id.off_clip(&clip, &Rect::new(50.0, 50.0, 50.0, 50.0), 0.0));
    assert!(!id.off_clip(&clip, &Rect::new(10.0, 50.0, 90.0, 50.0), 1.0));
    assert!(!id.off_clip(&clip, &Rect::new(50.0, -500.0, 50.0, 500.0), 1.0));
    // On the clip's edge, and outside.
    assert!(!id.off_clip(&clip, &Rect::new(100.0, 50.0, 100.0, 50.0), 0.0));
    assert!(id.off_clip(&clip, &Rect::new(101.0, 50.0, 101.0, 50.0), 0.0));
    assert!(id.off_clip(&clip, &Rect::new(150.0, 10.0, 150.0, 90.0), 1.0));
    // Inverted: the span between its edges is what counts.
    assert!(!id.off_clip(&clip, &Rect::new(60.0, 60.0, 40.0, 40.0), 0.0));
    assert!(id.off_clip(&clip, &Rect::new(260.0, 60.0, 240.0, 40.0), 0.0));
    assert!(!id.off_clip(&clip, &Rect::new(140.0, 60.0, -40.0, 40.0), 0.0));
    // An empty clip culls what is not on it.
    let none = Rect::new(10.0, 10.0, 10.0, 10.0);
    assert!(id.off_clip(&none, &Rect::new(50.0, 50.0, 60.0, 60.0), 0.0));
    assert!(!id.off_clip(&none, &Rect::new(0.0, 0.0, 60.0, 60.0), 0.0));
}

#[test]
fn culling_counts_stroke_widths() {
    let clip = Rect::new(100.0, 0.0, 200.0, 100.0);
    let id = Xform::IDENTITY;
    // A 12-wide stroke centred on a rectangle whose edge is 5 left of the
    // clip reaches 1 DIP into it (the painter pads by the whole width).
    let r = Rect::new(20.0, 20.0, 95.0, 80.0);
    assert!(id.off_clip(&clip, &r, 0.0));
    assert!(!id.off_clip(&clip, &r, 12.0));
    // Far enough away the stroke is culled too.
    assert!(id.off_clip(&clip, &r.offset(-20.0, 0.0), 12.0));
    // A miter join reaches 5 widths (limit 10): bounds 14 away, width 3.
    let path = Rect::new(20.0, 20.0, 86.0, 80.0);
    assert!(id.off_clip(&clip, &path, 3.0));
    assert!(!id.off_clip(&clip, &path, 3.0 * 5.0));
    // The pad is in local units: at 2× it reaches twice as far.
    let x2 = scale(2.0, 2.0, 0.0, 0.0);
    let r = Rect::new(10.0, 10.0, 46.0, 40.0); // right edge at 92
    assert!(x2.off_clip(&clip, &r, 0.0));
    assert!(x2.off_clip(&clip, &r, 3.0));
    assert!(!x2.off_clip(&clip, &r, 4.0));
    // A negative pad (never passed by the painter) only shrinks the test.
    assert!(!id.off_clip(&clip, &Rect::new(90.0, 10.0, 210.0, 90.0), -5.0));
}

#[test]
fn culling_under_rotation_skew_and_mirroring() {
    let clip = Rect::new(0.0, 0.0, 100.0, 100.0);
    // Rotated 90° about the origin, x → y and y → −x: a rectangle far to
    // the right lands below the clip; one far above lands to the right.
    let quarter = rotation(90.0, 0.0, 0.0);
    assert!(quarter.off_clip(&clip, &Rect::new(300.0, 10.0, 320.0, 20.0), 0.0));
    assert!(!quarter.off_clip(&clip, &Rect::new(40.0, -60.0, 60.0, -40.0), 0.0));
    assert!(quarter.off_clip(&clip, &Rect::new(40.0, 40.0, 60.0, 60.0), 0.0));
    // 45°: a square turned into a diamond whose corner reaches the clip.
    let diamond = rotation(45.0, -10.0, 50.0);
    let sq = Rect::new(0.0, -10.0, 20.0, 10.0);
    assert!(!diamond.off_clip(&clip, &sq, 0.0));
    assert!(Xform {
        dx: -30.0,
        ..diamond
    }
    .off_clip(&clip, &sq, 0.0));
    // Skewed as the seven-segment run is (steeper): x' = x − y. What is
    // right of the clip untransformed leans into it, and the other way.
    let lean = skew_x(-45.0, 0.0, 0.0);
    let right = Rect::new(110.0, 60.0, 130.0, 90.0);
    assert!(Xform::IDENTITY.off_clip(&clip, &right, 0.0));
    assert!(!lean.off_clip(&clip, &right, 0.0));
    let inside = Rect::new(10.0, 60.0, 30.0, 90.0);
    assert!(!Xform::IDENTITY.off_clip(&clip, &inside, 0.0));
    assert!(lean.off_clip(&clip, &inside, 0.0));
    let lean_back = skew_x(45.0, 0.0, 0.0);
    // x' = x + y: at y = 40..60 the glyph spans x' = 10..40: visible.
    assert!(!lean_back.off_clip(&clip, &Rect::new(-30.0, 40.0, -20.0, 60.0), 0.0));
    assert!(lean_back.off_clip(&clip, &Rect::new(-90.0, 40.0, -70.0, 60.0), 0.0));
    // Mirrored in x about x = 100: left and right swap.
    let mirror = scale(-1.0, 1.0, 100.0, 0.0);
    assert!(!mirror.off_clip(&clip, &Rect::new(10.0, 10.0, 20.0, 20.0), 0.0));
    assert!(mirror.off_clip(&clip, &Rect::new(-50.0, 10.0, -10.0, 20.0), 0.0));
    assert!(!mirror.off_clip(&clip, &Rect::new(-50.0, 10.0, 0.5, 20.0), 0.0));
    // Collapsed to a line (scale 0): on the clip it is kept, off it culled.
    let flat = scale(0.0, 1.0, 50.0, 0.0);
    assert!(!flat.off_clip(&clip, &Rect::new(-900.0, 10.0, 900.0, 20.0), 0.0));
    assert!(Xform { dx: 150.0, ..flat }.off_clip(
        &clip,
        &Rect::new(-900.0, 10.0, 900.0, 20.0),
        0.0
    ));
}

#[test]
fn culling_with_nan_and_infinity() {
    let clip = Rect::new(0.0, 0.0, 100.0, 100.0);
    let far = Rect::new(500.0, 500.0, 600.0, 600.0);
    let id = Xform::IDENTITY;
    assert!(id.off_clip(&clip, &far, 0.0));
    assert!(!id.off_clip(&clip, &far, f32::NAN));
    // A matrix that is not a number: draw and let Direct2D decide.
    let nan = f32::NAN;
    let m = Xform {
        m11: nan,
        m21: nan,
        m12: nan,
        m22: nan,
        ..id
    };
    assert!(!m.off_clip(&clip, &far, 0.0));
    let m = Xform {
        dx: nan,
        dy: nan,
        ..id
    };
    assert!(!m.off_clip(&clip, &far, 0.0));
    let all_nan = Rect::new(nan, nan, nan, nan);
    assert!(!id.off_clip(&clip, &all_nan, 0.0));
    // An infinite scale puts everything off the clip.
    assert!(scale(f32::INFINITY, 1.0, 0.0, 0.0).off_clip(
        &clip,
        &Rect::new(1.0, 1.0, 2.0, 2.0),
        0.0
    ));
    // An unbounded rectangle covers the clip.
    let all = Rect::new(
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
        f32::INFINITY,
        f32::INFINITY,
    );
    assert!(!id.off_clip(&clip, &all, 0.0));
    assert!(!rotation(30.0, 0.0, 0.0).off_clip(&clip, &all, 0.0));
}

#[test]
fn clip_in_local_coordinates() {
    let clip = Rect::new(100.0, 50.0, 300.0, 250.0);
    assert_eq!(Xform::IDENTITY.clip_local(&clip), clip);
    assert_eq!(
        translation(100.0, 50.0).clip_local(&clip),
        Rect::new(0.0, 0.0, 200.0, 200.0)
    );
    assert_eq!(
        scale(2.0, 4.0, 100.0, 50.0).clip_local(&clip),
        Rect::new(0.0, 0.0, 100.0, 50.0)
    );
    // A zero scale is treated as 1 rather than dividing by zero.
    let r = scale(0.0, 0.0, 100.0, 50.0).clip_local(&clip);
    assert_eq!(r, Rect::new(0.0, 0.0, 200.0, 200.0));
    // Round trip: the local clip maps back onto the clip.
    let mut g = Rng::new(3);
    for _ in 0..500 {
        let m = scale(
            g.range(0.25, 4.0),
            g.range(0.25, 4.0),
            g.range(-99.0, 99.0),
            g.range(-99.0, 99.0),
        );
        let c = any_clip(&mut g);
        let l = m.clip_local(&c);
        let (x0, y0) = m.apply(l.l, l.t);
        let (x1, y1) = m.apply(l.r, l.b);
        for (got, want) in [(x0, c.l), (y0, c.t), (x1, c.r), (y1, c.b)] {
            assert!((got - want).abs() < 1e-2, "{m:?} {c:?}");
        }
    }
}

#[test]
fn pushed_clips_only_narrow() {
    let clip = Rect::new(10.0, 10.0, 110.0, 60.0);
    let id = Xform::IDENTITY;
    let empty = Rect::new(10.0, 10.0, 10.0, 10.0);
    // Inside, overlapping, covering.
    assert_eq!(
        id.narrowed_clip(&clip, &Rect::new(20.0, 20.0, 30.0, 30.0)),
        Rect::new(20.0, 20.0, 30.0, 30.0)
    );
    assert_eq!(
        id.narrowed_clip(&clip, &Rect::new(0.0, 0.0, 30.0, 300.0)),
        Rect::new(10.0, 10.0, 30.0, 60.0)
    );
    assert_eq!(
        id.narrowed_clip(&clip, &Rect::new(-9.0, -9.0, 999.0, 999.0)),
        clip
    );
    // Disjoint, touching, empty and inverted: an empty rectangle inside
    // the clip, never an inverted or outside one.
    for r in [
        Rect::new(200.0, 20.0, 300.0, 30.0),
        Rect::new(110.0, 20.0, 150.0, 30.0),
        Rect::new(20.0, 20.0, 20.0, 30.0),
        Rect::new(30.0, 30.0, 20.0, 20.0),
        Rect::new(20.0, 60.0, 30.0, 90.0),
    ] {
        assert_eq!(id.narrowed_clip(&clip, &r), empty, "{r:?}");
    }
    // In local coordinates: translated and scaled.
    let m = scale(2.0, 2.0, 10.0, 10.0);
    assert_eq!(
        m.narrowed_clip(&clip, &Rect::new(5.0, 5.0, 100.0, 10.0)),
        Rect::new(20.0, 20.0, 110.0, 30.0)
    );
    // Mirrored: the edges are put back in order.
    let mirror = scale(-1.0, 1.0, 120.0, 0.0);
    assert_eq!(
        mirror.narrowed_clip(&clip, &Rect::new(20.0, 20.0, 40.0, 30.0)),
        Rect::new(80.0, 20.0, 100.0, 30.0)
    );
    let mut g = Rng::new(77);
    for _ in 0..3000 {
        let c = any_clip(&mut g);
        let m = scale(
            g.range(-3.0, 3.0),
            g.range(-3.0, 3.0),
            g.range(-99.0, 99.0),
            g.range(-99.0, 99.0),
        );
        let r = any_rect(&mut g);
        let n = m.narrowed_clip(&c, &r);
        assert!(
            n.l >= c.l && n.t >= c.t && n.r <= c.r && n.b <= c.b,
            "{n:?} in {c:?}"
        );
        assert!(n.l <= n.r && n.t <= n.b, "{n:?}");
        if r.is_empty() {
            assert!(n.is_empty());
        }
        // Nothing culled against the narrowed clip was visible in it.
        if !n.is_empty() {
            assert!(!m.off_clip(&n, &r, 0.0));
        }
    }
}
