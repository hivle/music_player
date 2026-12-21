//! Plain geometry in DIPs (1/96 inch): points and rectangles.

/// A point in DIPs.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Point {
    /// Horizontal position.
    pub x: f32,
    /// Vertical position.
    pub y: f32,
}

impl Point {
    /// A point.
    pub const fn new(x: f32, y: f32) -> Point {
        Point { x, y }
    }
}

/// An axis-aligned rectangle in DIPs: left/top inclusive, right/bottom
/// exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    /// Left edge.
    pub l: f32,
    /// Top edge.
    pub t: f32,
    /// Right edge.
    pub r: f32,
    /// Bottom edge.
    pub b: f32,
}

impl Rect {
    /// From edges.
    pub const fn new(l: f32, t: f32, r: f32, b: f32) -> Rect {
        Rect { l, t, r, b }
    }

    /// From position and size.
    pub const fn xywh(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect {
            l: x,
            t: y,
            r: x + w,
            b: y + h,
        }
    }

    /// The empty rectangle at the origin.
    pub const ZERO: Rect = Rect::new(0.0, 0.0, 0.0, 0.0);

    /// Width (never negative).
    pub fn w(&self) -> f32 {
        (self.r - self.l).max(0.0)
    }

    /// Height (never negative).
    pub fn h(&self) -> f32 {
        (self.b - self.t).max(0.0)
    }

    /// Horizontal centre.
    pub fn cx(&self) -> f32 {
        (self.l + self.r) * 0.5
    }

    /// Vertical centre.
    pub fn cy(&self) -> f32 {
        (self.t + self.b) * 0.5
    }

    /// True if the rectangle has no area.
    pub fn is_empty(&self) -> bool {
        self.r <= self.l || self.b <= self.t
    }

    /// Whether the point lies inside.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.l && x < self.r && y >= self.t && y < self.b
    }

    /// Whether the two rectangles overlap.
    pub fn intersects(&self, o: &Rect) -> bool {
        self.l < o.r && o.l < self.r && self.t < o.b && o.t < self.b
    }

    /// The overlap of two rectangles (may be empty).
    pub fn intersect(&self, o: &Rect) -> Rect {
        Rect::new(
            self.l.max(o.l),
            self.t.max(o.t),
            self.r.min(o.r),
            self.b.min(o.b),
        )
    }

    /// The smallest rectangle holding both (an empty one is ignored).
    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        Rect::new(
            self.l.min(o.l),
            self.t.min(o.t),
            self.r.max(o.r),
            self.b.max(o.b),
        )
    }

    /// Grown by `dx` / `dy` on each side (negative shrinks).
    pub fn inflate(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.l - dx, self.t - dy, self.r + dx, self.b + dy)
    }

    /// Shrunk by `d` on every side.
    pub fn inset(&self, d: f32) -> Rect {
        self.inflate(-d, -d)
    }

    /// Moved by `dx` / `dy`.
    pub fn offset(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.l + dx, self.t + dy, self.r + dx, self.b + dy)
    }

    /// A `w × h` rectangle centred in this one.
    pub fn centered(&self, w: f32, h: f32) -> Rect {
        Rect::xywh(self.cx() - w * 0.5, self.cy() - h * 0.5, w, h)
    }
}

/// A 2-D affine transform (row vectors, as Direct2D's `Matrix3x2`):
/// `x' = x·m11 + y·m21 + dx`, `y' = x·m12 + y·m22 + dy`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Xform {
    /// x scale.
    pub m11: f32,
    /// y added per x (skew / rotation).
    pub m12: f32,
    /// x added per y (skew / rotation).
    pub m21: f32,
    /// y scale.
    pub m22: f32,
    /// x translation.
    pub dx: f32,
    /// y translation.
    pub dy: f32,
}

impl Xform {
    /// The transform that changes nothing.
    pub const IDENTITY: Xform = Xform {
        m11: 1.0,
        m12: 0.0,
        m21: 0.0,
        m22: 1.0,
        dx: 0.0,
        dy: 0.0,
    };

    /// Moves by `(x, y)`.
    pub const fn translation(x: f32, y: f32) -> Xform {
        Xform {
            m11: 1.0,
            m12: 0.0,
            m21: 0.0,
            m22: 1.0,
            dx: x,
            dy: y,
        }
    }

    /// Scales by `sx` and `sy` about the origin.
    pub const fn scale(sx: f32, sy: f32) -> Xform {
        Xform {
            m11: sx,
            m12: 0.0,
            m21: 0.0,
            m22: sy,
            dx: 0.0,
            dy: 0.0,
        }
    }

    /// Rotates by `deg` degrees about the origin (positive turns the x
    /// axis towards the y axis: clockwise on screen).
    pub fn rotation(deg: f32) -> Xform {
        Xform::rotation_around(deg, 0.0, 0.0)
    }

    /// Rotates by `deg` degrees about `(cx, cy)`.
    pub fn rotation_around(deg: f32, cx: f32, cy: f32) -> Xform {
        let (sin, cos) = deg.to_radians().sin_cos();
        Xform {
            m11: cos,
            m12: sin,
            m21: -sin,
            m22: cos,
            dx: cx * (1.0 - cos) + cy * sin,
            dy: cy * (1.0 - cos) - cx * sin,
        }
    }

    /// Skews about the origin: x grows by `tan(deg_x)` per y and y by
    /// `tan(deg_y)` per x (CSS `skew`).
    pub fn skew(deg_x: f32, deg_y: f32) -> Xform {
        Xform {
            m11: 1.0,
            m12: deg_y.to_radians().tan(),
            m21: deg_x.to_radians().tan(),
            m22: 1.0,
            dx: 0.0,
            dy: 0.0,
        }
    }

    /// This transform followed by `next` (a point goes through `self`
    /// first). The same as `self * next`.
    pub fn then(&self, next: &Xform) -> Xform {
        let (a, b) = (self, next);
        Xform {
            m11: a.m11 * b.m11 + a.m12 * b.m21,
            m12: a.m11 * b.m12 + a.m12 * b.m22,
            m21: a.m21 * b.m11 + a.m22 * b.m21,
            m22: a.m21 * b.m12 + a.m22 * b.m22,
            dx: a.dx * b.m11 + a.dy * b.m21 + b.dx,
            dy: a.dx * b.m12 + a.dy * b.m22 + b.dy,
        }
    }

    /// Where a point lands.
    pub fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        (
            x * self.m11 + y * self.m21 + self.dx,
            x * self.m12 + y * self.m22 + self.dy,
        )
    }

    /// `clip` (target coordinates) in the coordinates this transform maps
    /// from. Exact for translation and scale; skew is ignored.
    pub fn clip_local(&self, clip: &Rect) -> Rect {
        let sx = if self.m11 != 0.0 { self.m11 } else { 1.0 };
        let sy = if self.m22 != 0.0 { self.m22 } else { 1.0 };
        Rect::new(
            (clip.l - self.dx) / sx,
            (clip.t - self.dy) / sy,
            (clip.r - self.dx) / sx,
            (clip.b - self.dy) / sy,
        )
    }

    /// True if nothing drawn within `pad` of `r` (coordinates this
    /// transform maps from; any transform, skew and rotation included)
    /// can reach `clip` (target coordinates). The bounds of the padded
    /// rectangle go through the whole matrix and get 1 DIP of slack for
    /// antialiased edges. A bound that is not a number never culls.
    pub fn off_clip(&self, clip: &Rect, r: &Rect, pad: f32) -> bool {
        let m = self;
        let (l, t, rr, b) = (r.l - pad, r.t - pad, r.r + pad, r.b + pad);
        let x = [l * m.m11, rr * m.m11, t * m.m21, b * m.m21];
        let y = [l * m.m12, rr * m.m12, t * m.m22, b * m.m22];
        let (x0, x1) = (
            x[0].min(x[1]) + x[2].min(x[3]),
            x[0].max(x[1]) + x[2].max(x[3]),
        );
        let (y0, y1) = (
            y[0].min(y[1]) + y[2].min(y[3]),
            y[0].max(y[1]) + y[2].max(y[3]),
        );
        let c = clip;
        x1 + m.dx + 1.0 <= c.l
            || x0 + m.dx - 1.0 >= c.r
            || y1 + m.dy + 1.0 <= c.t
            || y0 + m.dy - 1.0 >= c.b
    }

    /// The clip in force after clipping to `r` (coordinates this transform
    /// maps from, axis-aligned) inside `clip` (target coordinates): their
    /// overlap, or an empty rectangle at the corner of `clip` when `r` is
    /// empty, inverted or outside it.
    pub fn narrowed_clip(&self, clip: &Rect, r: &Rect) -> Rect {
        let to_target = |x: f32, y: f32| (x * self.m11 + self.dx, y * self.m22 + self.dy);
        let (l, t) = to_target(r.l, r.t);
        let (rr, b) = to_target(r.r, r.b);
        let c = clip;
        let eff = Rect::new(
            l.min(rr).max(c.l),
            t.min(b).max(c.t),
            l.max(rr).min(c.r),
            t.max(b).min(c.b),
        );
        if eff.r <= eff.l || eff.b <= eff.t || r.r <= r.l || r.b <= r.t {
            return Rect::new(c.l, c.t, c.l, c.t);
        }
        eff
    }
}

impl Default for Xform {
    fn default() -> Xform {
        Xform::IDENTITY
    }
}

/// `a * b` is `a` followed by `b` (row vectors), as Direct2D multiplies.
impl std::ops::Mul for Xform {
    type Output = Xform;
    fn mul(self, next: Xform) -> Xform {
        self.then(&next)
    }
}

#[cfg(test)]
#[path = "geom_tests.rs"]
pub(crate) mod tests;
