//! Drawing off Windows: the same [`Painter`] as the Direct2D one, on a
//! pixel buffer.
//!
//! A [`Surface`] is the render target: premultiplied BGRA pixels (the byte
//! order a window buffer and the cover thumbnails use) at `scale` device
//! pixels per DIP. [`Canvas`] holds what a target caches between frames
//! (scaled bitmaps, scratch buffers). [`Painter`] is what widgets draw
//! with during a frame, in DIPs, with the conventions of the Direct2D
//! painter: shapes are antialiased, a stroke is centred on its outline,
//! clips are axis-aligned and aliased (whole device pixels), gradients
//! span the shape's box and are sampled at pixel centres.
//!
//! How it draws: axis-aligned rectangles, glyphs and bitmaps are blended
//! by the code here, clipped by hand; every other shape is rasterised by
//! zeno (exact-area coverage) into a mask and blended the same way. A mask starts
//! at the shape's own bounds, never at the clip's, so painting part of a
//! frame gives exactly the pixels a full paint gives.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use zeno::{Cap, Command, Fill as FillRule, Join, Mask, Scratch, Vector};

use crate::geom::{Rect, Xform};
use crate::gfx::{self, TextStyle};
use crate::layout;
use crate::path::{self, Seg};
use crate::theme::{GradientStop, Rgba, Theme};

pub use crate::paint_common::{Fill, Stroke};

/// How much text coverage is strengthened for black text (see
/// `span_text`); scaled down to nothing as the text gets lighter.
const TEXT_CONTRAST: f32 = 0.5;

/// A circle's quarter as one cubic: control distance per radius.
const KAPPA: f32 = 0.552_284_8;

// ---------------------------------------------------------------------------
// Pixels
// ---------------------------------------------------------------------------

/// The pixels a [`Painter`] draws on: premultiplied BGRA, 4 bytes a pixel,
/// rows top to bottom with no padding.
#[derive(Clone, Debug, Default)]
pub struct Surface {
    w: u32,
    h: u32,
    scale: f32,
    px: Vec<u8>,
}

impl Surface {
    /// A transparent surface of `w × h` device pixels at `scale` pixels
    /// per DIP.
    pub fn new(w: u32, h: u32, scale: f32) -> Surface {
        Surface {
            w,
            h,
            scale: if scale > 0.0 { scale } else { 1.0 },
            px: vec![0; w as usize * h as usize * 4],
        }
    }

    /// Changes the size or scale; the pixels become transparent.
    pub fn resize(&mut self, w: u32, h: u32, scale: f32) {
        *self = Surface::new(w, h, scale);
    }

    /// Width in device pixels.
    pub fn width(&self) -> u32 {
        self.w
    }

    /// Height in device pixels.
    pub fn height(&self) -> u32 {
        self.h
    }

    /// Device pixels per DIP.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// The pixels: `width × height × 4` bytes, B G R A premultiplied.
    pub fn data(&self) -> &[u8] {
        &self.px
    }

    /// The pixels, to write (a window copying them in or out).
    pub fn data_mut(&mut self) -> &mut [u8] {
        &mut self.px
    }
}

/// Whole device pixels `[l, r) × [t, b)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IRect {
    l: i32,
    t: i32,
    r: i32,
    b: i32,
}

impl IRect {
    fn intersect(self, o: IRect) -> IRect {
        IRect {
            l: self.l.max(o.l),
            t: self.t.max(o.t),
            r: self.r.min(o.r),
            b: self.b.min(o.b),
        }
    }

    fn is_empty(self) -> bool {
        self.r <= self.l || self.b <= self.t
    }
}

/// `a × b / 255`, rounded.
#[inline(always)]
fn mul255(a: u32, b: u32) -> u32 {
    let t = a * b + 128;
    (t + (t >> 8)) >> 8
}

/// Premultiplied B G R A bytes of a colour.
fn premul(c: Rgba) -> [u8; 4] {
    let a = c.a.clamp(0.0, 1.0);
    let q = |v: f32| (v.clamp(0.0, 1.0) * a * 255.0 + 0.5) as u8;
    [q(c.b), q(c.g), q(c.r), (a * 255.0 + 0.5) as u8]
}

/// Source-over of one premultiplied colour at `cov` / 255 coverage.
#[inline(always)]
fn blend(d: &mut [u8], s: [u8; 4], cov: u32) {
    let sa = mul255(s[3] as u32, cov);
    if sa == 255 {
        d.copy_from_slice(&s);
        return;
    }
    let inv = 255 - sa;
    for i in 0..4 {
        d[i] = (mul255(s[i] as u32, cov) + mul255(d[i] as u32, inv)) as u8;
    }
}

/// One colour over a row of pixels at uniform coverage.
fn span_const(row: &mut [u8], cov: u32, s: [u8; 4]) {
    if cov == 0 || s[3] == 0 {
        return;
    }
    if cov == 255 && s[3] == 255 {
        for d in row.chunks_exact_mut(4) {
            d.copy_from_slice(&s);
        }
        return;
    }
    // The same source for every pixel: scale it once.
    let sc = [
        mul255(s[0] as u32, cov),
        mul255(s[1] as u32, cov),
        mul255(s[2] as u32, cov),
        mul255(s[3] as u32, cov),
    ];
    let inv = 255 - sc[3];
    for d in row.chunks_exact_mut(4) {
        for i in 0..4 {
            d[i] = (sc[i] + mul255(d[i] as u32, inv)) as u8;
        }
    }
}

/// One colour over a row of pixels through per-pixel coverage.
fn span_mask(row: &mut [u8], covs: &[u8], s: [u8; 4]) {
    if s[3] == 0 {
        return;
    }
    for (d, &c) in row.chunks_exact_mut(4).zip(covs) {
        if c != 0 {
            blend(d, s, c as u32);
        }
    }
}

/// Text over a row of pixels: coverage is raised by `boost` / 256 of
/// `c × (255 − c) / 255` first (half-covered pixels gain most), which
/// keeps thin dark strokes from washing out.
fn span_text(row: &mut [u8], covs: &[u8], s: [u8; 4], boost: u32) {
    for (d, &c) in row.chunks_exact_mut(4).zip(covs) {
        if c != 0 {
            let c = c as u32;
            blend(d, s, c + ((mul255(c, 255 - c) * boost) >> 8));
        }
    }
}

/// A colour per pixel over a row, through coverage (`covs`, else `cov`).
fn span_colors(row: &mut [u8], covs: Option<&[u8]>, cov: u32, colors: &[[u8; 4]]) {
    match covs {
        Some(covs) => {
            for ((d, &c), s) in row.chunks_exact_mut(4).zip(covs).zip(colors) {
                if c != 0 {
                    blend(d, *s, c as u32);
                }
            }
        }
        None => {
            if cov == 0 {
                return;
            }
            for (d, s) in row.chunks_exact_mut(4).zip(colors) {
                blend(d, *s, cov);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Paint sources
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Stops {
    Static(&'static [GradientStop]),
    Inline([GradientStop; 4], usize),
}

impl Stops {
    fn get(&self) -> &[GradientStop] {
        match self {
            Stops::Static(s) => s,
            Stops::Inline(s, n) => &s[..*n],
        }
    }
}

/// What a shape is filled with, in device coordinates.
#[derive(Clone, Copy)]
enum Src {
    Solid([u8; 4]),
    /// `t = ((x, y) − p0) · d`, with `d` = the gradient vector over its
    /// squared length.
    Linear {
        stops: Stops,
        p0: (f32, f32),
        d: (f32, f32),
    },
}

/// The colour at `t` along stops (clamped at both ends), straight alpha.
fn sample(stops: &[GradientStop], t: f32) -> Rgba {
    match stops {
        [] => Rgba::TRANSPARENT,
        [one] => one.color,
        _ => {
            if t.is_nan() || t <= stops[0].offset {
                return stops[0].color;
            }
            for w in stops.windows(2) {
                if t <= w[1].offset {
                    let span = w[1].offset - w[0].offset;
                    if span <= 0.0 {
                        // A hard stop: the colour after it.
                        continue;
                    }
                    return w[0].color.mix(w[1].color, (t - w[0].offset) / span);
                }
            }
            stops[stops.len() - 1].color
        }
    }
}

// ---------------------------------------------------------------------------
// Canvas
// ---------------------------------------------------------------------------

struct Scaled {
    w: u32,
    h: u32,
    px: Vec<u8>,
    used: u32,
}

/// What one render target caches between frames.
#[derive(Default)]
pub struct Canvas {
    /// Bitmaps scaled to the size they are drawn at: (id, w, h).
    bitmaps: HashMap<(u64, u32, u32), Scaled>,
    frame: u32,
    /// The painter's transform stack, kept here so its capacity is reused
    /// from frame to frame (no allocation per frame).
    stack: Vec<Xform>,
    /// The painter's saved clips (target DIPs and device pixels).
    clip_stack: Vec<(Rect, IRect)>,
    /// Reused path storage.
    builder: PathBuilder,
    /// Coverage of the shape being filled.
    mask: Vec<u8>,
    /// The rasteriser's working memory.
    scratch: Scratch,
    /// A row of gradient colours.
    colors: Vec<[u8; 4]>,
}

impl Canvas {
    /// Drops every cached resource (target replaced, scale changed).
    pub fn reset(&mut self) {
        *self = Canvas::default();
    }

    /// Called once per frame before drawing: trims caches that grew
    /// unusually large (many covers).
    pub fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        if self.bitmaps.len() > 160 {
            let frame = self.frame;
            self.bitmaps.retain(|_, b| frame.wrapping_sub(b.used) < 4);
        }
    }

    /// Forgets one cached bitmap (its pixels changed).
    pub fn forget_bitmap(&mut self, id: u64) {
        self.bitmaps.retain(|k, _| k.0 != id);
    }
}

/// A parsed path with its bounds, and its strokes by (width, round).
struct Geo {
    segs: Vec<Seg>,
    bounds: Rect,
    strokes: Vec<(u32, bool, Rc<Vec<Command>>)>,
}

/// (address, length, flattened) → the parsed path; `None` if it is bad.
type GeoCache = HashMap<(usize, usize, bool), Option<Rc<RefCell<Geo>>>>;

thread_local! {
    /// Paths and polygons by address, for the life of the process: they
    /// are `'static` data. The flag is "flattened" (stroked paths).
    static GEO: RefCell<GeoCache> = RefCell::new(HashMap::new());
}

fn segs_bounds(segs: &[Seg]) -> Rect {
    let mut b = Rect::new(f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for s in path::flatten(segs, 16) {
        if let Seg::Move(x, y) | Seg::Line(x, y) = s {
            b = Rect::new(b.l.min(x), b.t.min(y), b.r.max(x), b.b.max(y));
        }
    }
    if b.l > b.r {
        Rect::default()
    } else {
        b
    }
}

/// `flat` = curves flattened to lines (for strokes, as the Direct2D
/// painter strokes them).
fn path_geo(d: &'static str, flat: bool) -> Option<Rc<RefCell<Geo>>> {
    let key = (d.as_ptr() as usize, d.len(), flat);
    if let Some(g) = GEO.with(|c| c.borrow().get(&key).cloned()) {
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
    let g = segs.map(|segs| {
        let bounds = segs_bounds(&segs);
        Rc::new(RefCell::new(Geo {
            segs,
            bounds,
            strokes: Vec::new(),
        }))
    });
    GEO.with(|c| c.borrow_mut().insert(key, g.clone()));
    g
}

fn polygon_geo(pts: &'static [(f32, f32)]) -> Option<Rc<RefCell<Geo>>> {
    let key = (pts.as_ptr() as usize, pts.len(), false);
    if let Some(g) = GEO.with(|c| c.borrow().get(&key).cloned()) {
        return g;
    }
    let mut segs = Vec::with_capacity(pts.len() + 1);
    for (i, &(x, y)) in pts.iter().enumerate() {
        segs.push(if i == 0 {
            Seg::Move(x, y)
        } else {
            Seg::Line(x, y)
        });
    }
    segs.push(Seg::Close);
    let g = (pts.len() > 2).then(|| {
        let bounds = segs_bounds(&segs);
        Rc::new(RefCell::new(Geo {
            segs,
            bounds,
            strokes: Vec::new(),
        }))
    });
    GEO.with(|c| c.borrow_mut().insert(key, g.clone()));
    g
}

/// The longest line handed to the rasteriser, in pixels: it works in
/// 24.8 fixed point and multiplies a line's extents, so longer lines are
/// cut into pieces here.
const LONG: f32 = 2048.0;

/// The path of one fill, in device coordinates.
#[derive(Default)]
struct PathBuilder {
    cmds: Vec<Command>,
    start: (f32, f32),
    last: (f32, f32),
}

impl PathBuilder {
    fn clear(&mut self) {
        self.cmds.clear();
        self.start = (0.0, 0.0);
        self.last = (0.0, 0.0);
    }

    fn move_to(&mut self, x: f32, y: f32) {
        self.cmds.push(Command::MoveTo(Vector::new(x, y)));
        self.start = (x, y);
        self.last = (x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let (x0, y0) = self.last;
        let n = ((x - x0).abs().max((y - y0).abs()) / LONG).ceil();
        if n > 1.0 && n < 4096.0 {
            for i in 1..n as u32 {
                let t = i as f32 / n;
                self.cmds.push(Command::LineTo(Vector::new(
                    x0 + (x - x0) * t,
                    y0 + (y - y0) * t,
                )));
            }
        }
        self.cmds.push(Command::LineTo(Vector::new(x, y)));
        self.last = (x, y);
    }

    /// Whether a curve from the last point through these stays short.
    fn short(&self, pts: &[(f32, f32)]) -> bool {
        let (x0, y0) = self.last;
        pts.iter()
            .all(|p| (p.0 - x0).abs() <= LONG && (p.1 - y0).abs() <= LONG)
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        // The same curve as a cubic.
        let (x0, y0) = self.last;
        let k = 2.0 / 3.0;
        self.cubic_to(
            x0 + (x1 - x0) * k,
            y0 + (y1 - y0) * k,
            x + (x1 - x) * k,
            y + (y1 - y) * k,
            x,
            y,
        );
    }

    fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        if self.short(&[(x1, y1), (x2, y2), (x, y)]) {
            self.cmds.push(Command::CurveTo(
                Vector::new(x1, y1),
                Vector::new(x2, y2),
                Vector::new(x, y),
            ));
            self.last = (x, y);
            return;
        }
        // A huge curve: as lines (which are cut to length).
        let (x0, y0) = self.last;
        const STEPS: u32 = 64;
        for i in 1..=STEPS {
            let t = i as f32 / STEPS as f32;
            let u = 1.0 - t;
            let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            self.line_to(
                a * x0 + b * x1 + c * x2 + d * x,
                a * y0 + b * y1 + c * y2 + d * y,
            );
        }
    }

    fn close(&mut self) {
        if self.last != self.start {
            let (x, y) = self.start;
            self.line_to(x, y);
        }
        self.cmds.push(Command::Close);
    }

    /// Appends commands (a stroke's outline) through `m`.
    fn extend(&mut self, cmds: &[Command], m: &Xform) {
        let p = |v: &Vector| m.apply(v.x, v.y);
        for c in cmds {
            match c {
                Command::MoveTo(a) => {
                    let a = p(a);
                    self.move_to(a.0, a.1);
                }
                Command::LineTo(a) => {
                    let a = p(a);
                    self.line_to(a.0, a.1);
                }
                Command::QuadTo(a, b) => {
                    let (a, b) = (p(a), p(b));
                    self.quad_to(a.0, a.1, b.0, b.1);
                }
                Command::CurveTo(a, b, c) => {
                    let (a, b, c) = (p(a), p(b), p(c));
                    self.cubic_to(a.0, a.1, b.0, b.1, c.0, c.1);
                }
                Command::Close => self.close(),
            }
        }
    }

    /// The box around every point (control points included); `None` for
    /// an empty path, and for one with a point that is not a number or is
    /// absurdly far away (the rasteriser works in fixed point).
    fn bounds(&self) -> Option<(f32, f32, f32, f32)> {
        const FAR: f32 = 1.0e6;
        let mut b = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        let mut ok = true;
        let mut add = |p: &Vector| {
            ok &= p.x.abs() <= FAR && p.y.abs() <= FAR;
            b = (b.0.min(p.x), b.1.min(p.y), b.2.max(p.x), b.3.max(p.y));
        };
        for c in &self.cmds {
            match c {
                Command::MoveTo(p) | Command::LineTo(p) => add(p),
                Command::QuadTo(a, p) => {
                    add(a);
                    add(p);
                }
                Command::CurveTo(a, c, p) => {
                    add(a);
                    add(c);
                    add(p);
                }
                Command::Close => {}
            }
        }
        (ok && b.0 <= b.2 && b.1 <= b.3).then_some(b)
    }
}

/// Appends segments to a path through `m`.
fn push_segs(pb: &mut PathBuilder, segs: &[Seg], m: &Xform) {
    for s in segs {
        match *s {
            Seg::Move(x, y) => {
                let (x, y) = m.apply(x, y);
                pb.move_to(x, y);
            }
            Seg::Line(x, y) => {
                let (x, y) = m.apply(x, y);
                pb.line_to(x, y);
            }
            Seg::Cubic(a, b, c, d, x, y) => {
                let ((a, b), (c, d), (x, y)) = (m.apply(a, b), m.apply(c, d), m.apply(x, y));
                pb.cubic_to(a, b, c, d, x, y);
            }
            Seg::Quad(a, b, x, y) => {
                let ((a, b), (x, y)) = (m.apply(a, b), m.apply(x, y));
                pb.quad_to(a, b, x, y);
            }
            // Arcs were made cubics when the path was parsed.
            Seg::Arc { x, y, .. } => {
                let (x, y) = m.apply(x, y);
                pb.line_to(x, y);
            }
            Seg::Close => pb.close(),
        }
    }
}

/// Appends a rounded rectangle (radius 0 = square corners) through `m`.
fn push_round(pb: &mut PathBuilder, r: Rect, radius: f32, m: &Xform) {
    let rad = radius.min(r.w() * 0.5).min(r.h() * 0.5).max(0.0);
    let mv = |pb: &mut PathBuilder, x: f32, y: f32| {
        let (x, y) = m.apply(x, y);
        pb.move_to(x, y);
    };
    let ln = |pb: &mut PathBuilder, x: f32, y: f32| {
        let (x, y) = m.apply(x, y);
        pb.line_to(x, y);
    };
    if rad <= 0.0 {
        mv(pb, r.l, r.t);
        ln(pb, r.r, r.t);
        ln(pb, r.r, r.b);
        ln(pb, r.l, r.b);
        pb.close();
        return;
    }
    let k = rad * (1.0 - KAPPA);
    let cu = |pb: &mut PathBuilder, a: (f32, f32), b: (f32, f32), c: (f32, f32)| {
        let (a, b, c) = (m.apply(a.0, a.1), m.apply(b.0, b.1), m.apply(c.0, c.1));
        pb.cubic_to(a.0, a.1, b.0, b.1, c.0, c.1);
    };
    mv(pb, r.l + rad, r.t);
    ln(pb, r.r - rad, r.t);
    cu(pb, (r.r - k, r.t), (r.r, r.t + k), (r.r, r.t + rad));
    ln(pb, r.r, r.b - rad);
    cu(pb, (r.r, r.b - k), (r.r - k, r.b), (r.r - rad, r.b));
    ln(pb, r.l + rad, r.b);
    cu(pb, (r.l + k, r.b), (r.l, r.b - k), (r.l, r.b - rad));
    ln(pb, r.l, r.t + rad);
    cu(pb, (r.l, r.t + k), (r.l + k, r.t), (r.l + rad, r.t));
    pb.close();
}

/// Appends the ellipse inscribed in `r` through `m`.
fn push_ellipse(pb: &mut PathBuilder, r: Rect, m: &Xform) {
    let (cx, cy, rx, ry) = (r.cx(), r.cy(), r.w() * 0.5, r.h() * 0.5);
    let (kx, ky) = (rx * KAPPA, ry * KAPPA);
    let cu = |pb: &mut PathBuilder, a: (f32, f32), b: (f32, f32), c: (f32, f32)| {
        let (a, b, c) = (m.apply(a.0, a.1), m.apply(b.0, b.1), m.apply(c.0, c.1));
        pb.cubic_to(a.0, a.1, b.0, b.1, c.0, c.1);
    };
    let (x, y) = m.apply(cx + rx, cy);
    pb.move_to(x, y);
    cu(pb, (cx + rx, cy + ky), (cx + kx, cy + ry), (cx, cy + ry));
    cu(pb, (cx - kx, cy + ry), (cx - rx, cy + ky), (cx - rx, cy));
    cu(pb, (cx - rx, cy - ky), (cx - kx, cy - ry), (cx, cy - ry));
    cu(pb, (cx + kx, cy - ry), (cx + rx, cy - ky), (cx + rx, cy));
    pb.close();
}

// ---------------------------------------------------------------------------
// Painter
// ---------------------------------------------------------------------------

/// Draws one frame on a surface.
pub struct Painter<'a> {
    surf: &'a mut Surface,
    canvas: &'a mut Canvas,
    /// The theme of this frame.
    pub theme: Theme,
    /// The area being drawn, target DIPs.
    clip: Rect,
    /// The same in device pixels: nothing outside it is written.
    dclip: IRect,
    current: Xform,
    /// `current` followed by the surface scale: local → device pixels.
    dev: Xform,
}

impl<'a> Painter<'a> {
    /// A painter for a frame; `clip` = the area being repainted (DIPs).
    /// Nothing outside it is drawn: its edges are taken to the nearest
    /// device pixel.
    pub fn new(
        surf: &'a mut Surface,
        canvas: &'a mut Canvas,
        theme: Theme,
        clip: Rect,
    ) -> Painter<'a> {
        canvas.stack.clear();
        canvas.clip_stack.clear();
        let s = surf.scale;
        let all = IRect {
            l: 0,
            t: 0,
            r: surf.w as i32,
            b: surf.h as i32,
        };
        let dclip = Self::device_clip(&clip, s).intersect(all);
        Painter {
            surf,
            canvas,
            theme,
            clip,
            dclip,
            current: Xform::IDENTITY,
            dev: Xform::scale(s, s),
        }
    }

    /// The device pixels of an aliased clip: those whose centre is inside.
    fn device_clip(clip: &Rect, s: f32) -> IRect {
        let e = |v: f32| (v * s - 0.5).ceil().clamp(-1.0e9, 1.0e9) as i32;
        IRect {
            l: e(clip.l),
            t: e(clip.t),
            r: e(clip.r),
            b: e(clip.b),
        }
    }

    /// Device pixels per DIP of the surface.
    pub fn scale(&self) -> f32 {
        self.surf.scale
    }

    /// The area being drawn (the repainted area within the pushed clips),
    /// in the current coordinates (translation and scale transforms).
    pub fn clip(&self) -> Rect {
        self.current.clip_local(&self.clip)
    }

    /// True if `r` (current coordinates) needs drawing this frame.
    pub fn visible(&self, r: &Rect) -> bool {
        self.clip().intersects(r)
    }

    /// True if nothing drawn within `pad` of `r` (current coordinates, any
    /// transform) can reach the area being painted.
    fn off_clip(&self, r: &Rect, pad: f32) -> bool {
        self.dclip.is_empty() || self.current.off_clip(&self.clip, r, pad)
    }

    fn set_transform(&mut self, m: Xform) {
        let s = self.surf.scale;
        self.current = m;
        self.dev = m * Xform::scale(s, s);
    }

    /// Prepends a transform (local → current) until [`Painter::restore`].
    pub fn save_transform(&mut self, local: Xform) {
        self.canvas.stack.push(self.current);
        self.set_transform(local * self.current);
    }

    /// Moves the origin until [`Painter::restore`].
    pub fn translate(&mut self, dx: f32, dy: f32) {
        self.save_transform(Xform::translation(dx, dy));
    }

    /// Undoes the last `save_transform` / `translate`.
    pub fn restore(&mut self) {
        if let Some(m) = self.canvas.stack.pop() {
            self.set_transform(m);
        }
    }

    /// Clips drawing to `r` (axis-aligned, current coordinates) until
    /// [`Painter::pop_clip`].
    pub fn push_clip(&mut self, r: Rect) {
        let c = self.clip;
        let eff = self.current.narrowed_clip(&c, &r);
        self.canvas.clip_stack.push((c, self.dclip));
        self.clip = eff;
        self.dclip = self
            .dclip
            .intersect(Self::device_clip(&eff, self.surf.scale));
    }

    /// Removes the last clip.
    pub fn pop_clip(&mut self) {
        if let Some((c, d)) = self.canvas.clip_stack.pop() {
            self.clip = c;
            self.dclip = d;
        }
    }

    fn axis_aligned(&self) -> bool {
        self.dev.m12 == 0.0 && self.dev.m21 == 0.0
    }

    /// The paint source of `fill` spread over `area` (current coordinates).
    fn source(&self, fill: Fill, area: Rect) -> Src {
        let two = |a: Rgba, b: Rgba| {
            let s = |offset, color| GradientStop { offset, color };
            Stops::Inline([s(0.0, a), s(1.0, b), s(1.0, b), s(1.0, b)], 2)
        };
        let (stops, p0, p1) = match fill {
            Fill::Solid(c) => return Src::Solid(premul(c)),
            Fill::Grad(g) => {
                if g.stops.len() == 1 {
                    return Src::Solid(premul(g.stops[0].color));
                }
                let p1 = if g.horizontal {
                    (area.r, area.t)
                } else {
                    (area.l, area.b)
                };
                (Stops::Static(g.stops), (area.l, area.t), p1)
            }
            Fill::Pair([a, b]) => (two(a, b), (area.l, area.t), (area.l, area.b)),
            Fill::Diag([a, b], (fx, fy)) => (
                two(a, b),
                (area.l, area.t),
                (area.l + fx * area.w(), area.t + fy * area.h()),
            ),
            Fill::SplitH([a, b]) => {
                let s = |offset, color| GradientStop { offset, color };
                (
                    Stops::Inline([s(0.0, a), s(0.5, a), s(0.5, b), s(1.0, b)], 4),
                    (area.l, area.t),
                    (area.r, area.t),
                )
            }
        };
        let (p0, p1) = (self.dev.apply(p0.0, p0.1), self.dev.apply(p1.0, p1.1));
        let (vx, vy) = (p1.0 - p0.0, p1.1 - p0.1);
        let len2 = vx * vx + vy * vy;
        if len2 <= 1e-12 {
            // No extent: the last colour, as a clamped gradient gives.
            let s = stops.get();
            return Src::Solid(premul(s[s.len() - 1].color));
        }
        Src::Linear {
            stops,
            p0,
            d: (vx / len2, vy / len2),
        }
    }

    fn skip(fill: &Fill) -> bool {
        matches!(fill, Fill::Solid(c) if c.a <= 0.0)
    }

    /// Blends `src` over the device pixels `area` (already inside the
    /// clip) through coverage: the mask if given (`(data, stride, x0, y0)`
    /// = its bytes and the device pixel of its first one), else a
    /// rectangle's edge coverage `(left, right, top, bottom)` in 0..=255
    /// for the first / last column and row of `area`.
    fn composite(
        &mut self,
        area: IRect,
        mask: Option<(&[u8], usize, i32, i32)>,
        edges: (u32, u32, u32, u32),
        src: &Src,
    ) {
        if area.is_empty() {
            return;
        }
        let stride = self.surf.w as usize * 4;
        let n = (area.r - area.l) as usize;
        let (el, er, et, eb) = edges;
        // A gradient is constant along rows (vertical), the same on every
        // row (horizontal) or neither.
        enum Kind {
            Solid([u8; 4]),
            PerRow,
            Lut,
            PerPixel,
        }
        let kind = match src {
            Src::Solid(c) => Kind::Solid(*c),
            Src::Linear { d, .. } if d.0 == 0.0 => Kind::PerRow,
            Src::Linear { d, .. } if d.1 == 0.0 => Kind::Lut,
            Src::Linear { .. } => Kind::PerPixel,
        };
        let mut colors = std::mem::take(&mut self.canvas.colors);
        let fill_colors = |colors: &mut Vec<[u8; 4]>, y: i32| {
            if let Src::Linear { stops, p0, d } = src {
                let stops = stops.get();
                let ty = (y as f32 + 0.5 - p0.1) * d.1;
                colors.clear();
                colors.extend((area.l..area.r).map(|x| {
                    let t = (x as f32 + 0.5 - p0.0) * d.0 + ty;
                    premul(sample(stops, t))
                }));
            }
        };
        if matches!(kind, Kind::Lut) {
            fill_colors(&mut colors, area.t);
        }
        for y in area.t..area.b {
            let o = y as usize * stride + area.l as usize * 4;
            let row = &mut self.surf.px[o..o + n * 4];
            let covs = mask.map(|(data, mstride, mx, my)| {
                let mo = (y - my) as usize * mstride + (area.l - mx) as usize;
                &data[mo..mo + n]
            });
            let mut cy = 255;
            if y == area.t {
                cy = mul255(cy, et);
            }
            if y == area.b - 1 {
                cy = mul255(cy, eb);
            }
            let row_color = match kind {
                Kind::Solid(c) => Some(c),
                Kind::PerRow => match src {
                    Src::Linear { stops, p0, d } => {
                        Some(premul(sample(stops.get(), (y as f32 + 0.5 - p0.1) * d.1)))
                    }
                    Src::Solid(c) => Some(*c),
                },
                Kind::Lut => None,
                Kind::PerPixel => {
                    fill_colors(&mut colors, y);
                    None
                }
            };
            match (row_color, covs) {
                (Some(c), Some(covs)) => span_mask(row, covs, c),
                (None, Some(covs)) => span_colors(row, Some(covs), 255, &colors),
                (c, None) => {
                    // Left column, middle, right column.
                    let one = |row: &mut [u8], i: usize, cov: u32, c: Option<[u8; 4]>| match c {
                        Some(c) => span_const(row, cov, c),
                        None => span_colors(row, None, cov, &colors[i..]),
                    };
                    if n == 1 {
                        let cx = mul255(el, er);
                        one(row, 0, mul255(cx, cy), c);
                    } else {
                        let (first, rest) = row.split_at_mut(4);
                        let (mid, last) = rest.split_at_mut((n - 2) * 4);
                        one(first, 0, mul255(el, cy), c);
                        one(mid, 1, cy, c);
                        one(last, n - 1, mul255(er, cy), c);
                    }
                }
            }
        }
        self.canvas.colors = colors;
    }

    /// Fills the device rectangle `(x0, y0, x1, y1)`, antialiasing edges
    /// that fall inside a pixel.
    fn fill_device_rect(&mut self, (x0, y0, x1, y1): (f32, f32, f32, f32), src: &Src) {
        if !(x0 < x1 && y0 < y1) {
            return;
        }
        let c = self.dclip;
        // Clipped in pixels first: the numbers stay small.
        let (cl, ct, cr, cb) = (c.l as f32, c.t as f32, c.r as f32, c.b as f32);
        let (x0, y0, x1, y1) = (x0.max(cl), y0.max(ct), x1.min(cr), y1.min(cb));
        if !(x0 < x1 && y0 < y1) {
            return;
        }
        let area = IRect {
            l: x0.floor() as i32,
            t: y0.floor() as i32,
            r: x1.ceil() as i32,
            b: y1.ceil() as i32,
        };
        // Coverage of the first and last column and row.
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        // One column or row: all its coverage is in the first edge.
        let part = |lo: f32, hi: f32, first: i32, last: i32| {
            if last - first == 1 {
                (q(hi - lo), 255)
            } else {
                (q(first as f32 + 1.0 - lo), q(hi - (last as f32 - 1.0)))
            }
        };
        let (el, er) = part(x0, x1, area.l, area.r);
        let (et, eb) = part(y0, y1, area.t, area.b);
        self.composite(area, None, (el, er, et, eb), src);
    }

    /// Fills the path built by `build` (device coordinates).
    fn fill_shape(&mut self, rule: FillRule, src: &Src, build: impl FnOnce(&mut PathBuilder)) {
        let mut pb = std::mem::take(&mut self.canvas.builder);
        pb.clear();
        build(&mut pb);
        self.fill_device_path(&pb, rule, src);
        self.canvas.builder = pb;
    }

    /// Fills a path given in device coordinates.
    fn fill_device_path(&mut self, path: &PathBuilder, rule: FillRule, src: &Src) {
        let Some((l, t, r, b)) = path.bounds() else {
            return;
        };
        // The mask covers the shape within the surface, whatever the clip:
        // its origin must not depend on what is being repainted, or a
        // partial repaint could round an edge differently.
        let all = IRect {
            l: (l.floor() as i32 - 1).max(0),
            t: (t.floor() as i32 - 1).max(0),
            r: (r.ceil() as i32 + 1).min(self.surf.w as i32),
            b: (b.ceil() as i32 + 1).min(self.surf.h as i32),
        };
        let area = all.intersect(self.dclip);
        if area.is_empty() {
            return;
        }
        let (mw, mh) = ((all.r - all.l) as u32, (all.b - all.t) as u32);
        let mut mask = std::mem::take(&mut self.canvas.mask);
        mask.clear();
        mask.resize(mw as usize * mh as usize, 0);
        Mask::with_scratch(&path.cmds[..], &mut self.canvas.scratch)
            .style(rule)
            .offset(Vector::new(-(all.l as f32), -(all.t as f32)))
            .size(mw, mh)
            .render_into(&mut mask, None);
        self.composite(
            area,
            Some((&mask, mw as usize, all.l, all.t)),
            (255, 255, 255, 255),
            src,
        );
        self.canvas.mask = mask;
    }

    /// Fills a rectangle.
    pub fn fill_rect(&mut self, r: Rect, fill: impl Into<Fill>) {
        let fill = fill.into();
        if r.is_empty() || Self::skip(&fill) || self.off_clip(&r, 0.0) {
            return;
        }
        let src = self.source(fill, r);
        if self.axis_aligned() {
            let (x0, y0) = self.dev.apply(r.l, r.t);
            let (x1, y1) = self.dev.apply(r.r, r.b);
            self.fill_device_rect((x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)), &src);
        } else {
            let m = self.dev;
            self.fill_shape(FillRule::NonZero, &src, |pb| push_round(pb, r, 0.0, &m));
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
        let src = self.source(fill, r);
        let m = self.dev;
        self.fill_shape(FillRule::NonZero, &src, |pb| push_round(pb, r, radius, &m));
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

    /// The band `width` wide centred on the outline of `r` (radius 0 =
    /// mitred corners), as one even-odd shape.
    fn ring(&mut self, r: Rect, radius: f32, color: Rgba, width: f32) {
        let h = width * 0.5;
        let (outer, inner) = (r.inflate(h, h), r.inset(h));
        let (ro, ri) = if radius > 0.0 {
            (radius + h, (radius - h).max(0.0))
        } else {
            (0.0, 0.0)
        };
        let m = self.dev;
        let src = Src::Solid(premul(color));
        self.fill_shape(FillRule::EvenOdd, &src, |pb| {
            push_round(pb, outer, ro, &m);
            if !inner.is_empty() {
                push_round(pb, inner, ri, &m);
            }
        });
    }

    /// A 1-DIP rounded border just inside `r` (outer radius `radius`).
    pub fn stroke_round(&mut self, r: Rect, radius: f32, color: Rgba) {
        if radius <= 0.0 {
            return self.stroke_rect(r, color);
        }
        if r.is_empty() || color.a <= 0.0 || self.off_clip(&r, 0.0) {
            return;
        }
        self.ring(r.inset(0.5), radius - 0.5, color, 1.0);
    }

    /// Strokes the outline of `r` (centred on it, like SVG), `width` wide.
    pub fn stroke_round_centered(&mut self, r: Rect, radius: f32, color: Rgba, width: f32) {
        if color.a <= 0.0 || width <= 0.0 || self.off_clip(&r, width) {
            return;
        }
        self.ring(r, radius.max(0.0), color, width);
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
        let src = self.source(fill, r);
        let m = self.dev;
        self.fill_shape(FillRule::NonZero, &src, |pb| push_ellipse(pb, r, &m));
    }

    /// Strokes an ellipse whose outer edge is `r`.
    pub fn stroke_ellipse(&mut self, r: Rect, color: Rgba, width: f32) {
        if r.is_empty() || color.a <= 0.0 || self.off_clip(&r, 0.0) {
            return;
        }
        let m = self.dev;
        let inner = r.inset(width);
        let src = Src::Solid(premul(color));
        self.fill_shape(FillRule::EvenOdd, &src, |pb| {
            push_ellipse(pb, r, &m);
            if !inner.is_empty() {
                push_ellipse(pb, inner, &m);
            }
        });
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
        if color.a <= 0.0 || width <= 0.0 || self.off_clip(&span, width) {
            return;
        }
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len = (dx * dx + dy * dy).sqrt();
        let round = stroke == Stroke::Round;
        if len <= 0.0 && !round {
            return;
        }
        let h = width * 0.5;
        // Along the line and across it, half a width long.
        let (ux, uy) = if len > 0.0 {
            (dx / len * h, dy / len * h)
        } else {
            (h, 0.0)
        };
        let (nx, ny) = (-uy, ux);
        let m = self.dev;
        let src = Src::Solid(premul(color));
        self.fill_shape(FillRule::NonZero, &src, |pb| {
            let p = |x: f32, y: f32| m.apply(x, y);
            let (a, b) = (p(x0 + nx, y0 + ny), p(x1 + nx, y1 + ny));
            let (c, d) = (p(x1 - nx, y1 - ny), p(x0 - nx, y0 - ny));
            pb.move_to(a.0, a.1);
            pb.line_to(b.0, b.1);
            if round {
                // A quarter circle about (cx, cy) from direction s to e.
                let quarter =
                    |pb: &mut PathBuilder, cx: f32, cy: f32, s: (f32, f32), e: (f32, f32)| {
                        let c1 = p(cx + s.0 + e.0 * KAPPA, cy + s.1 + e.1 * KAPPA);
                        let c2 = p(cx + e.0 + s.0 * KAPPA, cy + e.1 + s.1 * KAPPA);
                        let to = p(cx + e.0, cy + e.1);
                        pb.cubic_to(c1.0, c1.1, c2.0, c2.1, to.0, to.1);
                    };
                quarter(pb, x1, y1, (nx, ny), (ux, uy));
                quarter(pb, x1, y1, (ux, uy), (-nx, -ny));
                pb.line_to(d.0, d.1);
                quarter(pb, x0, y0, (-nx, -ny), (-ux, -uy));
                quarter(pb, x0, y0, (-ux, -uy), (nx, ny));
            } else {
                pb.line_to(c.0, c.1);
                pb.line_to(d.0, d.1);
            }
            pb.close();
        });
    }

    /// A dotted 1px rectangle just inside `r` (keyboard focus): every
    /// other DIP of its outline, starting at the top-left corner.
    pub fn focus_rect(&mut self, r: Rect, color: Rgba) {
        if r.is_empty() || color.a <= 0.0 || self.off_clip(&r, 0.0) {
            return;
        }
        let (w, h) = (r.w().floor() as i32, r.h().floor() as i32);
        for i in (0..w).step_by(2) {
            let x = r.l + i as f32;
            self.fill_rect(Rect::xywh(x, r.t, 1.0, 1.0), color);
            // The phase runs on round the outline.
            let xb = r.l + (i + (h + 1) % 2) as f32;
            if xb + 1.0 <= r.r {
                self.fill_rect(Rect::xywh(xb, r.b - 1.0, 1.0, 1.0), color);
            }
        }
        for i in (2..h - 1).step_by(2) {
            let y = r.t + i as f32;
            self.fill_rect(Rect::xywh(r.l, y, 1.0, 1.0), color);
            let yr = r.t + (i + (w + 1) % 2) as f32;
            if yr + 1.0 < r.b {
                self.fill_rect(Rect::xywh(r.r - 1.0, yr, 1.0, 1.0), color);
            }
        }
    }

    /// Fills SVG path data (in the current coordinates). A gradient spans
    /// the path's bounding box, as SVG's objectBoundingBox does.
    pub fn fill_path(&mut self, d: &'static str, fill: impl Into<Fill>) {
        self.fill_path_rule(d, fill, FillRule::NonZero);
    }

    /// Fills SVG path data with the even-odd rule.
    pub fn fill_path_evenodd(&mut self, d: &'static str, fill: impl Into<Fill>) {
        self.fill_path_rule(d, fill, FillRule::EvenOdd);
    }

    fn fill_path_rule(&mut self, d: &'static str, fill: impl Into<Fill>, rule: FillRule) {
        let fill = fill.into();
        if Self::skip(&fill) {
            return;
        }
        let Some(geo) = path_geo(d, false) else {
            return;
        };
        self.fill_geo(&geo, fill, rule);
    }

    fn fill_geo(&mut self, geo: &Rc<RefCell<Geo>>, fill: Fill, rule: FillRule) {
        let geo = geo.borrow();
        if self.off_clip(&geo.bounds, 0.0) {
            return;
        }
        let src = self.source(fill, geo.bounds);
        let m = self.dev;
        self.fill_shape(rule, &src, |pb| push_segs(pb, &geo.segs, &m));
    }

    /// Strokes SVG path data.
    pub fn stroke_path(&mut self, d: &'static str, color: Rgba, width: f32, stroke: Stroke) {
        if color.a <= 0.0 || width <= 0.0 {
            return;
        }
        let Some(geo) = path_geo(d, true) else {
            return;
        };
        // A miter join reaches up to 5 widths from the path (limit 10).
        if self.off_clip(&geo.borrow().bounds, width * 5.0) {
            return;
        }
        let round = stroke == Stroke::Round;
        let key = (width.to_bits(), round);
        let cached = geo
            .borrow()
            .strokes
            .iter()
            .find(|(w, r, _)| (*w, *r) == key)
            .map(|(_, _, p)| p.clone());
        let outline = match cached {
            Some(p) => p,
            None => {
                // Stroked once, in the path's own coordinates.
                let mut local = PathBuilder::default();
                push_segs(&mut local, &geo.borrow().segs, &Xform::IDENTITY);
                let mut st = zeno::Stroke::new(width);
                st.miter_limit(10.0);
                if round {
                    st.join(Join::Round).cap(Cap::Round);
                } else {
                    st.join(Join::Miter).cap(Cap::Butt);
                }
                let mut out = Vec::new();
                self.canvas
                    .scratch
                    .apply(&local.cmds[..], st, None, &mut out);
                let p = Rc::new(out);
                let mut g = geo.borrow_mut();
                if g.strokes.len() >= 8 {
                    g.strokes.clear();
                }
                g.strokes.push((key.0, key.1, p.clone()));
                p
            }
        };
        let m = self.dev;
        let src = Src::Solid(premul(color));
        self.fill_shape(FillRule::NonZero, &src, |pb| pb.extend(&outline, &m));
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
        let Some(geo) = polygon_geo(pts) else {
            return;
        };
        self.fill_geo(&geo, fill, FillRule::NonZero);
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
            let ink = layout::ink_bounds(r, e.left, e.top, e.width, e.height);
            if self.off_clip(&ink, style.size.max(style.line_box())) {
                return;
            }
        }
        let c = premul(color);
        if c[3] == 0 {
            return;
        }
        // The darker the text, the more its partly covered pixels are
        // strengthened (none for white text).
        let lum = 0.2126 * color.r + 0.7152 * color.g + 0.0722 * color.b;
        let boost = (TEXT_CONTRAST * (1.0 - lum.clamp(0.0, 1.0)) * 256.0) as u32;
        let clip = self.dclip;
        let stride = self.surf.w as usize * 4;
        let px = &mut self.surf.px;
        let origin = self.dev.apply(r.l, r.t);
        let scale = (self.dev.m11.abs(), self.dev.m22.abs());
        gfx::draw_layout(&lay, origin, scale, |img, data, x, y| {
            let g = IRect {
                l: x,
                t: y,
                r: x + img.w as i32,
                b: y + img.h as i32,
            };
            let a = g.intersect(clip);
            if a.is_empty() {
                return;
            }
            let n = (a.r - a.l) as usize;
            for yy in a.t..a.b {
                let o = yy as usize * stride + a.l as usize * 4;
                let mo = (yy - g.t) as usize * img.w as usize + (a.l - g.l) as usize;
                span_text(&mut px[o..o + n * 4], &data[mo..mo + n], c, boost);
            }
        });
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
        if w == 0 || h == 0 || bgra.len() < (w as usize * h as usize * 4) || dest.is_empty() {
            return;
        }
        let frame = self.canvas.frame;
        // Whole device pixels: the image is resampled to that size once.
        let (x0, y0) = self.dev.apply(dest.l, dest.t);
        let (x1, y1) = self.dev.apply(dest.r, dest.b);
        let (x0, y0, x1, y1) = (x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1));
        if !(x0.abs() < 1.0e7 && y0.abs() < 1.0e7 && x1.abs() < 1.0e7 && y1.abs() < 1.0e7) {
            return;
        }
        let g = IRect {
            l: x0.round() as i32,
            t: y0.round() as i32,
            r: (x1.round() as i32).max(x0.round() as i32 + 1),
            b: (y1.round() as i32).max(y0.round() as i32 + 1),
        };
        let (dw, dh) = ((g.r - g.l) as u32, (g.b - g.t) as u32);
        if dw > 16384 || dh > 16384 {
            return;
        }
        let key = (id, dw, dh);
        if self.off_clip(&dest, 0.0) {
            // Still in use: keep it in the cache.
            if let Some(b) = self.canvas.bitmaps.get_mut(&key) {
                b.used = frame;
            }
            return;
        }
        let scaled = self.canvas.bitmaps.entry(key).or_insert_with(|| Scaled {
            w: dw,
            h: dh,
            px: resample(w, h, bgra, dw, dh),
            used: frame,
        });
        scaled.used = frame;
        let a = g.intersect(self.dclip);
        let op = (opacity.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        if a.is_empty() || op == 0 {
            return;
        }
        let stride = self.surf.w as usize * 4;
        let n = (a.r - a.l) as usize;
        for y in a.t..a.b {
            let o = y as usize * stride + a.l as usize * 4;
            let so = ((y - g.t) as usize * scaled.w as usize + (a.l - g.l) as usize) * 4;
            let row = &mut self.surf.px[o..o + n * 4];
            let src = &scaled.px[so..so + n * 4];
            for (d, s) in row.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                blend(d, [s[0], s[1], s[2], s[3]], op);
            }
        }
        debug_assert_eq!(scaled.h, dh);
    }
}

/// Bilinear resampling of premultiplied pixels to `dw × dh` (edges
/// clamped), as Direct2D's linear interpolation mode.
fn resample(w: u32, h: u32, src: &[u8], dw: u32, dh: u32) -> Vec<u8> {
    let (w, h, dw, dh) = (w as usize, h as usize, dw as usize, dh as usize);
    if (w, h) == (dw, dh) {
        return src[..w * h * 4].to_vec();
    }
    let mut out = vec![0u8; dw * dh * 4];
    // Source position of a destination pixel centre, as index + weight/256.
    let pos = |i: usize, d: usize, s: usize| {
        let f = ((i as f32 + 0.5) * s as f32 / d as f32 - 0.5).clamp(0.0, (s - 1) as f32);
        let i0 = f.floor() as usize;
        (i0, (i0 + 1).min(s - 1), ((f - i0 as f32) * 256.0) as u32)
    };
    for y in 0..dh {
        let (y0, y1, fy) = pos(y, dh, h);
        for x in 0..dw {
            let (x0, x1, fx) = pos(x, dw, w);
            let o = (y * dw + x) * 4;
            for c in 0..4 {
                let p = |xx: usize, yy: usize| src[(yy * w + xx) * 4 + c] as u32;
                let top = p(x0, y0) * (256 - fx) + p(x1, y0) * fx;
                let bot = p(x0, y1) * (256 - fx) + p(x1, y1) * fx;
                out[o + c] = ((top * (256 - fy) + bot * fy + (1 << 15)) >> 16) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
#[path = "paint_sk_tests.rs"]
mod tests;
