//! Drawing on a Direct2D render target in DIPs with theme colours.
//!
//! [`Canvas`] caches device resources of one render target (one solid
//! brush recoloured per use, gradient brushes keyed by their stops, bitmaps)
//! and is reset when the target is lost. [`Painter`] is what widgets draw
//! with during a frame: rectangles, rounded rectangles, 1px lines, ellipses,
//! SVG-path icons, polygons, text (with the design's 1px text drop) and
//! bitmaps.
//!
//! Path and polygon geometries are device independent and cached per
//! thread for the life of the process.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::core::Interface;
use windows::Foundation::Numerics::{Matrix3x2, Vector2};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

use crate::geom::Rect;
use crate::gfx::{self, TextStyle};
use crate::path::{self, Seg};
use crate::theme::{Gradient, GradientStop, Rgba, Theme};

/// How a shape is filled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fill {
    /// One colour.
    Solid(Rgba),
    /// A design gradient across the shape's box.
    Grad(Gradient),
    /// Two-stop vertical gradient across the box (icon gradients).
    Pair([Rgba; 2]),
    /// Hard left/right split at 50 % (the skin T-shirt).
    SplitH([Rgba; 2]),
    /// Two-stop gradient from the box's top-left corner to the point at
    /// (fx, fy) fractions of the box (SVG `x2` / `y2` in bounding-box units).
    Diag([Rgba; 2], (f32, f32)),
}

impl From<Rgba> for Fill {
    fn from(c: Rgba) -> Fill {
        Fill::Solid(c)
    }
}

impl From<Gradient> for Fill {
    fn from(g: Gradient) -> Fill {
        Fill::Grad(g)
    }
}

impl Fill {
    /// The same fill, reversed top ↔ bottom ("pressed = face reversed").
    pub fn reversed(self) -> Fill {
        match self {
            Fill::Pair([a, b]) => Fill::Pair([b, a]),
            Fill::Grad(g) => Fill::Grad(reverse_gradient(g)),
            other => other,
        }
    }

    /// The same fill with every colour moved `k` of the way to white.
    pub fn brightened(self, k: f32) -> Fill {
        match self {
            Fill::Solid(c) => Fill::Solid(c.brighten(k)),
            Fill::Pair([a, b]) => Fill::Pair([a.brighten(k), b.brighten(k)]),
            Fill::SplitH([a, b]) => Fill::SplitH([a.brighten(k), b.brighten(k)]),
            Fill::Grad(g) => Fill::Grad(map_gradient(g, |c| c.brighten(k))),
            Fill::Diag([a, b], v) => Fill::Diag([a.brighten(k), b.brighten(k)], v),
        }
    }
}

thread_local! {
    /// Derived gradients (reversed / brightened design gradients) are leaked
    /// once per distinct gradient; the set is small and fixed by the design.
    static DERIVED: RefCell<HashMap<u64, &'static [GradientStop]>> = RefCell::new(HashMap::new());
}

fn derived(key: u64, make: impl FnOnce() -> Vec<GradientStop>) -> &'static [GradientStop] {
    DERIVED.with(|d| {
        let mut d = d.borrow_mut();
        if let Some(s) = d.get(&key) {
            return *s;
        }
        let s: &'static [GradientStop] = Box::leak(make().into_boxed_slice());
        if d.len() < 512 {
            d.insert(key, s);
        }
        s
    })
}

fn stops_key(stops: &[GradientStop], salt: u64) -> u64 {
    let mut h = 0xcbf29ce484222325u64 ^ salt;
    for s in stops {
        for v in [s.offset.to_bits(), s.color.key()] {
            h ^= v as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    h
}

fn reverse_gradient(g: Gradient) -> Gradient {
    let key = stops_key(g.stops, 1);
    let stops = derived(key, || {
        g.stops
            .iter()
            .rev()
            .map(|s| GradientStop {
                offset: 1.0 - s.offset,
                color: s.color,
            })
            .collect()
    });
    Gradient {
        horizontal: g.horizontal,
        stops,
    }
}

fn map_gradient(g: Gradient, f: impl Fn(Rgba) -> Rgba) -> Gradient {
    let probe = f(Rgba::rgb8(10, 20, 30, 1.0)).key() as u64;
    let key = stops_key(g.stops, 2 ^ probe << 8);
    let stops = derived(key, || {
        g.stops
            .iter()
            .map(|s| GradientStop {
                offset: s.offset,
                color: f(s.color),
            })
            .collect()
    });
    Gradient {
        horizontal: g.horizontal,
        stops,
    }
}

fn d2c(c: Rgba) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
}

fn d2r(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.l,
        top: r.t,
        right: r.r,
        bottom: r.b,
    }
}

fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { x, y }
}

/// Device resources of one render target.
#[derive(Default)]
pub struct Canvas {
    solid: Option<ID2D1SolidColorBrush>,
    grads: HashMap<u64, ID2D1LinearGradientBrush>,
    bitmaps: HashMap<u64, (ID2D1Bitmap, u32)>,
    frame: u32,
    /// The painter's transform stack, kept here so its capacity is reused
    /// from frame to frame (no allocation per frame).
    stack: Vec<Matrix3x2>,
    /// The painter's saved clips (target coordinates), reused likewise.
    clip_stack: Vec<Rect>,
}

impl Canvas {
    /// Drops every device resource (target lost, DPI changed).
    pub fn reset(&mut self) {
        *self = Canvas::default();
    }

    /// Called once per frame before drawing: trims caches that grew
    /// unusually large (animated colours, many covers).
    pub fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        if self.grads.len() > 256 {
            self.grads.clear();
        }
        if self.bitmaps.len() > 160 {
            let frame = self.frame;
            self.bitmaps
                .retain(|_, (_, used)| frame.wrapping_sub(*used) < 4);
        }
    }

    /// Forgets one cached bitmap (its pixels changed).
    pub fn forget_bitmap(&mut self, id: u64) {
        self.bitmaps.remove(&id);
    }
}

/// Paths and polygons, cached per thread.
#[derive(Default)]
struct GeoCache {
    paths: HashMap<(usize, usize, bool), Option<(ID2D1PathGeometry, Rect)>>,
}

thread_local! {
    static GEO: RefCell<GeoCache> = RefCell::new(GeoCache::default());
}

fn build_geometry(
    segs: impl FnOnce(&ID2D1GeometrySink),
    even_odd: bool,
) -> Option<(ID2D1PathGeometry, Rect)> {
    let f = gfx::d2d()?;
    // SAFETY: COM calls on live objects; the sink is closed before use.
    unsafe {
        let geo = f.CreatePathGeometry().ok()?;
        let sink = geo.Open().ok()?;
        sink.SetFillMode(if even_odd {
            D2D1_FILL_MODE_ALTERNATE
        } else {
            D2D1_FILL_MODE_WINDING
        });
        segs(&sink);
        sink.Close().ok()?;
        let b = geo.GetBounds(None).ok()?;
        Some((geo, Rect::new(b.left, b.top, b.right, b.bottom)))
    }
}

/// `flat` = curves flattened to lines (for strokes).
fn path_geometry(d: &'static str, even_odd: bool, flat: bool) -> Option<(ID2D1PathGeometry, Rect)> {
    let key = (
        d.as_ptr() as usize,
        d.len() | (flat as usize) << 48,
        even_odd,
    );
    if let Some(g) = GEO.with(|c| c.borrow().paths.get(&key).cloned()) {
        return g;
    }
    let segs = path::parse(d).map(|s| {
        if flat {
            path::flatten(&s, 10)
        } else {
            path::arcs_to_cubics(&s)
        }
    });
    debug_assert!(segs.is_some(), "bad icon path {d:?}");
    let g = segs.and_then(|segs| {
        build_geometry(
            |sink| {
                let mut open = false;
                // SAFETY: COM calls on the live sink, in a valid figure order.
                unsafe {
                    for s in segs {
                        match s {
                            Seg::Move(x, y) => {
                                if open {
                                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                                }
                                sink.BeginFigure(v2(x, y), D2D1_FIGURE_BEGIN_FILLED);
                                open = true;
                            }
                            Seg::Line(x, y) => sink.AddLine(v2(x, y)),
                            Seg::Cubic(a, b, c, d2, x, y) => sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                                point1: v2(a, b),
                                point2: v2(c, d2),
                                point3: v2(x, y),
                            }),
                            Seg::Quad(a, b, x, y) => {
                                sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT {
                                    point1: v2(a, b),
                                    point2: v2(x, y),
                                })
                            }
                            Seg::Arc {
                                rx,
                                ry,
                                rot,
                                large,
                                sweep,
                                x,
                                y,
                            } => sink.AddArc(&D2D1_ARC_SEGMENT {
                                point: v2(x, y),
                                size: D2D_SIZE_F {
                                    width: rx,
                                    height: ry,
                                },
                                rotationAngle: rot,
                                sweepDirection: if sweep {
                                    D2D1_SWEEP_DIRECTION_CLOCKWISE
                                } else {
                                    D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE
                                },
                                arcSize: if large {
                                    D2D1_ARC_SIZE_LARGE
                                } else {
                                    D2D1_ARC_SIZE_SMALL
                                },
                            }),
                            Seg::Close => {
                                if open {
                                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                                    open = false;
                                }
                            }
                        }
                    }
                    if open {
                        sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    }
                }
            },
            even_odd,
        )
    });
    GEO.with(|c| c.borrow_mut().paths.insert(key, g.clone()));
    g
}

fn polygon_geometry(pts: &'static [(f32, f32)]) -> Option<(ID2D1PathGeometry, Rect)> {
    let key = (pts.as_ptr() as usize, pts.len(), false);
    if let Some(g) = GEO.with(|c| c.borrow().paths.get(&key).cloned()) {
        return g;
    }
    let g = build_geometry(
        |sink| {
            // SAFETY: COM calls on the live sink, one closed figure.
            unsafe {
                if let Some((&(x0, y0), rest)) = pts.split_first() {
                    sink.BeginFigure(v2(x0, y0), D2D1_FIGURE_BEGIN_FILLED);
                    for &(x, y) in rest {
                        sink.AddLine(v2(x, y));
                    }
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                }
            }
        },
        false,
    );
    GEO.with(|c| c.borrow_mut().paths.insert(key, g.clone()));
    g
}

/// Stroke shape for paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stroke {
    /// Flat caps, miter joins (SVG default).
    Plain,
    /// Round caps and joins.
    Round,
}

/// Draws one frame on a render target.
pub struct Painter<'a> {
    rt: &'a ID2D1RenderTarget,
    canvas: &'a mut Canvas,
    /// The theme of this frame.
    pub theme: Theme,
    clip: Rect,
    current: Matrix3x2,
}

impl<'a> Painter<'a> {
    /// A painter for a frame; `clip` = the area being repainted (DIPs).
    pub fn new(
        rt: &'a ID2D1RenderTarget,
        canvas: &'a mut Canvas,
        theme: Theme,
        clip: Rect,
    ) -> Painter<'a> {
        canvas.stack.clear();
        canvas.clip_stack.clear();
        Painter {
            rt,
            canvas,
            theme,
            clip,
            current: Matrix3x2::identity(),
        }
    }

    /// The render target.
    pub fn target(&self) -> &ID2D1RenderTarget {
        self.rt
    }

    /// The area being drawn (the repainted area within the pushed clips),
    /// in the current coordinates (translation and scale transforms).
    pub fn clip(&self) -> Rect {
        let m = &self.current;
        let sx = if m.m11 != 0.0 { m.m11 } else { 1.0 };
        let sy = if m.m22 != 0.0 { m.m22 } else { 1.0 };
        Rect::new(
            (self.clip.l - m.m31) / sx,
            (self.clip.t - m.m32) / sy,
            (self.clip.r - m.m31) / sx,
            (self.clip.b - m.m32) / sy,
        )
    }

    /// True if `r` (current coordinates) needs drawing this frame.
    pub fn visible(&self, r: &Rect) -> bool {
        self.clip().intersects(r)
    }

    /// True if nothing drawn within `pad` of `r` (current coordinates, any
    /// transform) can reach the area being painted, so the Direct2D call
    /// can be left out: a call costs the same however little of it shows,
    /// and most paint code draws everything on every frame.
    fn off_clip(&self, r: &Rect, pad: f32) -> bool {
        let m = &self.current;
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
        let c = &self.clip;
        // 1 DIP of slack for antialiased edges. (Any NaN: not culled.)
        x1 + m.m31 + 1.0 <= c.l
            || x0 + m.m31 - 1.0 >= c.r
            || y1 + m.m32 + 1.0 <= c.t
            || y0 + m.m32 - 1.0 >= c.b
    }

    fn apply_transform(&self) {
        // SAFETY: plain state change on the live target.
        unsafe { self.rt.SetTransform(&self.current) };
    }

    /// Prepends a transform (local → current) until [`Painter::restore`].
    pub fn save_transform(&mut self, local: Matrix3x2) {
        self.canvas.stack.push(self.current);
        self.current = local * self.current;
        self.apply_transform();
    }

    /// Moves the origin until [`Painter::restore`].
    pub fn translate(&mut self, dx: f32, dy: f32) {
        self.save_transform(Matrix3x2::translation(dx, dy));
    }

    /// Undoes the last `save_transform` / `translate`.
    pub fn restore(&mut self) {
        if let Some(m) = self.canvas.stack.pop() {
            self.current = m;
            self.apply_transform();
        }
    }

    /// Clips drawing to `r` (axis-aligned, current coordinates) until
    /// [`Painter::pop_clip`].
    pub fn push_clip(&mut self, r: Rect) {
        // Intersect with the clip in force (target coordinates): an empty
        // or disjoint clip becomes an empty rectangle inside it, which
        // every Direct2D implementation handles (inverted or disjoint ones
        // are not handled alike), and `visible` sees the narrower area.
        let m = self.current;
        let to_target = |x: f32, y: f32| (x * m.m11 + m.m31, y * m.m22 + m.m32);
        let (l, t) = to_target(r.l, r.t);
        let (rr, b) = to_target(r.r, r.b);
        let c = self.clip;
        let mut eff = Rect::new(
            l.min(rr).max(c.l),
            t.min(b).max(c.t),
            l.max(rr).min(c.r),
            t.max(b).min(c.b),
        );
        if eff.r <= eff.l || eff.b <= eff.t || r.r <= r.l || r.b <= r.t {
            eff = Rect::new(c.l, c.t, c.l, c.t);
        }
        self.canvas.clip_stack.push(c);
        self.clip = eff;
        let local = self.clip();
        // SAFETY: balanced with pop_clip (and with end of frame in Drop).
        unsafe {
            self.rt
                .PushAxisAlignedClip(&d2r(local), D2D1_ANTIALIAS_MODE_ALIASED)
        };
    }

    /// Removes the last clip.
    pub fn pop_clip(&mut self) {
        if let Some(c) = self.canvas.clip_stack.pop() {
            // SAFETY: a clip was pushed.
            unsafe { self.rt.PopAxisAlignedClip() };
            self.clip = c;
        }
    }

    fn solid(&mut self, c: Rgba) -> Option<ID2D1Brush> {
        if self.canvas.solid.is_none() {
            // SAFETY: creates a brush on the live target.
            self.canvas.solid = unsafe { self.rt.CreateSolidColorBrush(&d2c(c), None) }.ok();
        }
        let b = self.canvas.solid.as_ref()?;
        // SAFETY: recolours our own brush; it is not in use by another call.
        unsafe { b.SetColor(&d2c(c)) };
        b.cast().ok()
    }

    fn linear(
        &mut self,
        stops: &[GradientStop],
        key: u64,
        p0: (f32, f32),
        p1: (f32, f32),
    ) -> Option<ID2D1Brush> {
        if !self.canvas.grads.contains_key(&key) {
            let d2stops: Vec<D2D1_GRADIENT_STOP> = stops
                .iter()
                .map(|s| D2D1_GRADIENT_STOP {
                    position: s.offset,
                    color: d2c(s.color),
                })
                .collect();
            // SAFETY: creates resources on the live target from local data.
            let brush = unsafe {
                let coll = self
                    .rt
                    .CreateGradientStopCollection(&d2stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
                    .ok()?;
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: v2(p0.0, p0.1),
                    endPoint: v2(p1.0, p1.1),
                };
                self.rt
                    .CreateLinearGradientBrush(&props, None, &coll)
                    .ok()?
            };
            self.canvas.grads.insert(key, brush);
        }
        let b = self.canvas.grads.get(&key)?;
        // SAFETY: repositions our own brush before use.
        unsafe {
            b.SetStartPoint(v2(p0.0, p0.1));
            b.SetEndPoint(v2(p1.0, p1.1));
        }
        b.cast().ok()
    }

    /// A brush for `fill` spread over `area`.
    pub fn brush(&mut self, fill: Fill, area: Rect) -> Option<ID2D1Brush> {
        match fill {
            Fill::Solid(c) => self.solid(c),
            Fill::Grad(g) => {
                if g.stops.len() == 1 {
                    return self.solid(g.stops[0].color);
                }
                let key = stops_key(g.stops, g.horizontal as u64);
                let (p0, p1) = if g.horizontal {
                    ((area.l, area.t), (area.r, area.t))
                } else {
                    ((area.l, area.t), (area.l, area.b))
                };
                self.linear(g.stops, key, p0, p1)
            }
            Fill::Pair([a, b]) => {
                let stops = [
                    GradientStop {
                        offset: 0.0,
                        color: a,
                    },
                    GradientStop {
                        offset: 1.0,
                        color: b,
                    },
                ];
                self.linear(
                    &stops,
                    stops_key(&stops, 7),
                    (area.l, area.t),
                    (area.l, area.b),
                )
            }
            Fill::Diag([a, b], (fx, fy)) => {
                let stops = [
                    GradientStop {
                        offset: 0.0,
                        color: a,
                    },
                    GradientStop {
                        offset: 1.0,
                        color: b,
                    },
                ];
                self.linear(
                    &stops,
                    stops_key(&stops, 11),
                    (area.l, area.t),
                    (area.l + fx * area.w(), area.t + fy * area.h()),
                )
            }
            Fill::SplitH([a, b]) => {
                let stops = [
                    GradientStop {
                        offset: 0.0,
                        color: a,
                    },
                    GradientStop {
                        offset: 0.5,
                        color: a,
                    },
                    GradientStop {
                        offset: 0.5,
                        color: b,
                    },
                    GradientStop {
                        offset: 1.0,
                        color: b,
                    },
                ];
                self.linear(
                    &stops,
                    stops_key(&stops, 9),
                    (area.l, area.t),
                    (area.r, area.t),
                )
            }
        }
    }

    fn skip(fill: &Fill) -> bool {
        matches!(fill, Fill::Solid(c) if c.a <= 0.0)
    }

    /// Fills a rectangle.
    pub fn fill_rect(&mut self, r: Rect, fill: impl Into<Fill>) {
        let fill = fill.into();
        if r.is_empty() || Self::skip(&fill) || self.off_clip(&r, 0.0) {
            return;
        }
        if let Some(b) = self.brush(fill, r) {
            // SAFETY: draws with a live brush on the live target.
            unsafe { self.rt.FillRectangle(&d2r(r), &b) };
        }
    }

    /// Fills a rounded rectangle (radius in DIPs; 0 = square).
    pub fn fill_round(&mut self, r: Rect, radius: f32, fill: impl Into<Fill>) {
        let fill = fill.into();
        if radius <= 0.0 {
            return self.fill_rect(r, fill);
        }
        if r.is_empty() || Self::skip(&fill) || self.off_clip(&r, 0.0) {
            return;
        }
        if let Some(b) = self.brush(fill, r) {
            let rr = D2D1_ROUNDED_RECT {
                rect: d2r(r),
                radiusX: radius,
                radiusY: radius,
            };
            // SAFETY: draws with a live brush on the live target.
            unsafe { self.rt.FillRoundedRectangle(&rr, &b) };
        }
    }

    /// A 1-DIP border just inside `r` (CSS `border: 1px solid`).
    pub fn stroke_rect(&mut self, r: Rect, color: Rgba) {
        if r.is_empty() || color.a <= 0.0 {
            return;
        }
        self.fill_rect(Rect::new(r.l, r.t, r.r, r.t + 1.0), color);
        self.fill_rect(Rect::new(r.l, r.b - 1.0, r.r, r.b), color);
        self.fill_rect(Rect::new(r.l, r.t + 1.0, r.l + 1.0, r.b - 1.0), color);
        self.fill_rect(Rect::new(r.r - 1.0, r.t + 1.0, r.r, r.b - 1.0), color);
    }

    /// A 1-DIP rounded border just inside `r` (outer radius `radius`).
    pub fn stroke_round(&mut self, r: Rect, radius: f32, color: Rgba) {
        if radius <= 0.0 {
            return self.stroke_rect(r, color);
        }
        if r.is_empty() || color.a <= 0.0 || self.off_clip(&r, 0.0) {
            return;
        }
        if let Some(b) = self.solid(color) {
            let rr = D2D1_ROUNDED_RECT {
                rect: d2r(r.inset(0.5)),
                radiusX: radius - 0.5,
                radiusY: radius - 0.5,
            };
            // SAFETY: draws with a live brush on the live target.
            unsafe { self.rt.DrawRoundedRectangle(&rr, &b, 1.0, None) };
        }
    }

    /// Strokes the outline of `r` (centred on it, like SVG), `width` wide.
    pub fn stroke_round_centered(&mut self, r: Rect, radius: f32, color: Rgba, width: f32) {
        if color.a <= 0.0 || self.off_clip(&r, width) {
            return;
        }
        if let Some(b) = self.solid(color) {
            // SAFETY: draws with a live brush on the live target.
            unsafe {
                if radius > 0.0 {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: d2r(r),
                        radiusX: radius,
                        radiusY: radius,
                    };
                    self.rt.DrawRoundedRectangle(&rr, &b, width, None);
                } else {
                    self.rt.DrawRectangle(&d2r(r), &b, width, None);
                }
            }
        }
    }

    /// Rounded border with different colours top / sides / bottom (CSS
    /// `border-color: top sides bottom`), drawn as three clipped strokes.
    pub fn stroke_round_tsb(&mut self, r: Rect, radius: f32, top: Rgba, sides: Rgba, bottom: Rgba) {
        let mid = r.cy();
        self.push_clip(Rect::new(r.l, r.t, r.r, r.t + radius.max(1.0)));
        self.stroke_round(r, radius, top);
        self.pop_clip();
        self.push_clip(Rect::new(
            r.l,
            r.t + radius.max(1.0),
            r.r,
            r.b - radius.max(1.0),
        ));
        self.stroke_round(r, radius, sides);
        self.pop_clip();
        self.push_clip(Rect::new(r.l, (r.b - radius.max(1.0)).max(mid), r.r, r.b));
        self.stroke_round(r, radius, bottom);
        self.pop_clip();
    }

    /// Horizontal 1-DIP line from `x0` to `x1` with its top at `y`.
    pub fn hline(&mut self, x0: f32, x1: f32, y: f32, color: Rgba) {
        self.fill_rect(Rect::new(x0, y, x1, y + 1.0), color);
    }

    /// Vertical 1-DIP line from `y0` to `y1` with its left at `x`.
    pub fn vline(&mut self, x: f32, y0: f32, y1: f32, color: Rgba) {
        self.fill_rect(Rect::new(x, y0, x + 1.0, y1), color);
    }

    /// The design's etched separator: 1px dark + 1px light beside it.
    pub fn etched_v(&mut self, x: f32, y0: f32, y1: f32) {
        let (d, l) = (
            self.theme.c(crate::theme::C::EtchDark),
            self.theme.c(crate::theme::C::EtchLight),
        );
        self.vline(x, y0, y1, d);
        self.vline(x + 1.0, y0, y1, l);
    }

    /// The design's etched separator, horizontal.
    pub fn etched_h(&mut self, x0: f32, x1: f32, y: f32) {
        let (d, l) = (
            self.theme.c(crate::theme::C::EtchDark),
            self.theme.c(crate::theme::C::EtchLight),
        );
        self.hline(x0, x1, y, d);
        self.hline(x0, x1, y + 1.0, l);
    }

    /// Fills an ellipse inscribed in `r`.
    pub fn fill_ellipse(&mut self, r: Rect, fill: impl Into<Fill>) {
        let fill = fill.into();
        if r.is_empty() || Self::skip(&fill) || self.off_clip(&r, 0.0) {
            return;
        }
        if let Some(b) = self.brush(fill, r) {
            let e = D2D1_ELLIPSE {
                point: v2(r.cx(), r.cy()),
                radiusX: r.w() * 0.5,
                radiusY: r.h() * 0.5,
            };
            // SAFETY: draws with a live brush on the live target.
            unsafe { self.rt.FillEllipse(&e, &b) };
        }
    }

    /// Strokes an ellipse whose outer edge is `r`.
    pub fn stroke_ellipse(&mut self, r: Rect, color: Rgba, width: f32) {
        if r.is_empty() || color.a <= 0.0 || self.off_clip(&r, 0.0) {
            return;
        }
        if let Some(b) = self.solid(color) {
            let e = D2D1_ELLIPSE {
                point: v2(r.cx(), r.cy()),
                radiusX: (r.w() - width) * 0.5,
                radiusY: (r.h() - width) * 0.5,
            };
            // SAFETY: draws with a live brush on the live target.
            unsafe { self.rt.DrawEllipse(&e, &b, width, None) };
        }
    }

    /// A straight line between two points (centre line), `width` DIPs.
    pub fn line(
        &mut self,
        from: (f32, f32),
        to: (f32, f32),
        color: Rgba,
        width: f32,
        stroke: Stroke,
    ) {
        let ((x0, y0), (x1, y1)) = (from, to);
        let span = Rect::new(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1));
        if color.a <= 0.0 || self.off_clip(&span, width) {
            return;
        }
        let style = if stroke == Stroke::Round {
            gfx::round_stroke()
        } else {
            None
        };
        if let Some(b) = self.solid(color) {
            // SAFETY: draws with live objects on the live target.
            unsafe {
                self.rt
                    .DrawLine(v2(x0, y0), v2(x1, y1), &b, width, style.as_ref())
            };
        }
    }

    /// A dotted 1px rectangle just inside `r` (keyboard focus).
    pub fn focus_rect(&mut self, r: Rect, color: Rgba) {
        if self.off_clip(&r, 0.0) {
            return;
        }
        let Some(style) = gfx::dot_stroke() else {
            return;
        };
        if let Some(b) = self.solid(color) {
            // SAFETY: draws with live objects on the live target.
            unsafe { self.rt.DrawRectangle(&d2r(r.inset(0.5)), &b, 1.0, &style) };
        }
    }

    /// Fills SVG path data (in the current coordinates). A gradient spans
    /// the path's bounding box, as SVG's objectBoundingBox does.
    pub fn fill_path(&mut self, d: &'static str, fill: impl Into<Fill>) {
        self.fill_path_rule(d, fill, false);
    }

    /// Fills SVG path data with the even-odd rule.
    pub fn fill_path_evenodd(&mut self, d: &'static str, fill: impl Into<Fill>) {
        self.fill_path_rule(d, fill, true);
    }

    fn fill_path_rule(&mut self, d: &'static str, fill: impl Into<Fill>, even_odd: bool) {
        let fill = fill.into();
        if Self::skip(&fill) {
            return;
        }
        let Some((geo, bounds)) = path_geometry(d, even_odd, false) else {
            return;
        };
        if self.off_clip(&bounds, 0.0) {
            return;
        }
        if let Some(b) = self.brush(fill, bounds) {
            // SAFETY: draws with live objects on the live target.
            unsafe { self.rt.FillGeometry(&geo, &b, None) };
        }
    }

    /// Strokes SVG path data.
    pub fn stroke_path(&mut self, d: &'static str, color: Rgba, width: f32, stroke: Stroke) {
        if color.a <= 0.0 {
            return;
        }
        let Some((geo, bounds)) = path_geometry(d, false, true) else {
            return;
        };
        // A miter join reaches up to 5 widths from the path (limit 10).
        if self.off_clip(&bounds, width * 5.0) {
            return;
        }
        let style = if stroke == Stroke::Round {
            gfx::round_stroke()
        } else {
            None
        };
        if let Some(b) = self.solid(color) {
            // SAFETY: draws with live objects on the live target.
            unsafe { self.rt.DrawGeometry(&geo, &b, width, style.as_ref()) };
        }
    }

    /// Strokes SVG path data with round joins but flat caps (SVG
    /// `stroke-linejoin="round"`).
    pub fn stroke_path_join_round(&mut self, d: &'static str, color: Rgba, width: f32) {
        self.stroke_path(d, color, width, Stroke::Round);
    }

    /// Fills a polygon given as static points.
    pub fn fill_polygon(&mut self, pts: &'static [(f32, f32)], fill: impl Into<Fill>) {
        let fill = fill.into();
        if Self::skip(&fill) {
            return;
        }
        let Some((geo, bounds)) = polygon_geometry(pts) else {
            return;
        };
        if self.off_clip(&bounds, 0.0) {
            return;
        }
        if let Some(b) = self.brush(fill, bounds) {
            // SAFETY: draws with live objects on the live target.
            unsafe { self.rt.FillGeometry(&geo, &b, None) };
        }
    }

    /// Draws text inside `r` with `style` (ellipsis / alignment per style).
    pub fn text(&mut self, s: &str, r: Rect, style: &TextStyle, color: Rgba) {
        if s.is_empty() || color.a <= 0.0 || r.w() <= 0.0 {
            return;
        }
        let Some((lay, extent)) = gfx::layout_with_extent(s, style, r.w(), r.h()) else {
            return;
        };
        if let Some(e) = extent {
            // The text may overflow its box (no ellipsis, a short box);
            // glyphs may overhang their line box by a fraction of the size.
            let (l, t) = (r.l + e.left, r.t + e.top);
            let ink = Rect::new(
                l.min(r.l),
                t.min(r.t),
                (l + e.width).max(r.r),
                (t + e.height).max(r.b),
            );
            if self.off_clip(&ink, style.size.max(style.line_box())) {
                return;
            }
        }
        if let Some(b) = self.solid(color) {
            // SAFETY: draws with live objects on the live target.
            unsafe {
                self.rt
                    .DrawTextLayout(v2(r.l, r.t), &lay, &b, D2D1_DRAW_TEXT_OPTIONS_NONE)
            };
        }
    }

    /// Chrome text: first in `drop` 1px lower, then in `color`.
    pub fn text_drop(&mut self, s: &str, r: Rect, style: &TextStyle, color: Rgba, drop: Rgba) {
        if drop.a > 0.0 {
            self.text(s, r.offset(0.0, 1.0), style, drop);
        }
        self.text(s, r, style, color);
    }

    /// Draws premultiplied BGRA pixels (`w × h`, tightly packed) scaled into
    /// `dest`. `id` identifies the image for the per-target cache; call
    /// [`Canvas::forget_bitmap`] when its pixels change.
    pub fn bitmap(&mut self, id: u64, w: u32, h: u32, bgra: &[u8], dest: Rect, opacity: f32) {
        if w == 0 || h == 0 || bgra.len() < (w * h * 4) as usize {
            return;
        }
        let frame = self.canvas.frame;
        if self.off_clip(&dest, 0.0) {
            // Still in use: keep it in the cache.
            if let Some((_, used)) = self.canvas.bitmaps.get_mut(&id) {
                *used = frame;
            }
            return;
        }
        if !self.canvas.bitmaps.contains_key(&id) {
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            // SAFETY: `bgra` holds w*h*4 bytes (checked above) and outlives the call.
            let bmp = unsafe {
                self.rt.CreateBitmap(
                    D2D_SIZE_U {
                        width: w,
                        height: h,
                    },
                    Some(bgra.as_ptr().cast()),
                    w * 4,
                    &props,
                )
            };
            let Ok(bmp) = bmp else { return };
            self.canvas.bitmaps.insert(id, (bmp, frame));
        }
        if let Some((bmp, used)) = self.canvas.bitmaps.get_mut(&id) {
            *used = frame;
            // SAFETY: draws a live bitmap on the live target.
            unsafe {
                self.rt.DrawBitmap(
                    &*bmp,
                    Some(&d2r(dest)),
                    opacity,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                )
            };
        }
    }
}

impl Drop for Painter<'_> {
    fn drop(&mut self) {
        while !self.canvas.clip_stack.is_empty() {
            self.pop_clip();
        }
        if !self.canvas.stack.is_empty() {
            self.current = self.canvas.stack[0];
            self.canvas.stack.clear();
            self.apply_transform();
        }
    }
}
