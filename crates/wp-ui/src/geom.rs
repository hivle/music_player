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

#[cfg(test)]
mod tests {
    use super::*;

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
}
