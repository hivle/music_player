//! A small SVG path-data reader (`M L H V C Q T A Z`, absolute and
//! relative). The design's icons are written as SVG paths in the mockup;
//! the Windows side turns these segments into Direct2D path geometries.

/// One absolute path segment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    /// Start a new figure.
    Move(f32, f32),
    /// Straight line.
    Line(f32, f32),
    /// Cubic Bézier: control 1, control 2, end.
    Cubic(f32, f32, f32, f32, f32, f32),
    /// Quadratic Bézier: control, end.
    Quad(f32, f32, f32, f32),
    /// Elliptical arc (SVG semantics).
    Arc {
        /// Radius x.
        rx: f32,
        /// Radius y.
        ry: f32,
        /// X-axis rotation in degrees.
        rot: f32,
        /// Large-arc flag.
        large: bool,
        /// Sweep flag (true = clockwise in y-down coordinates).
        sweep: bool,
        /// End x.
        x: f32,
        /// End y.
        y: f32,
    },
    /// Close the figure.
    Close,
}

struct Tok<'a> {
    s: &'a [u8],
    i: usize,
}

impl Tok<'_> {
    fn skip(&mut self) {
        while let Some(&c) = self.s.get(self.i) {
            if c == b' ' || c == b',' || c == b'\n' || c == b'\t' || c == b'\r' {
                self.i += 1;
            } else {
                break;
            }
        }
    }

    fn cmd(&mut self) -> Option<u8> {
        self.skip();
        let c = *self.s.get(self.i)?;
        if c.is_ascii_alphabetic() {
            self.i += 1;
            Some(c)
        } else {
            None
        }
    }

    fn at_number(&mut self) -> bool {
        self.skip();
        matches!(self.s.get(self.i), Some(c) if c.is_ascii_digit() || *c == b'-' || *c == b'+' || *c == b'.')
    }

    fn num(&mut self) -> Option<f32> {
        self.skip();
        let start = self.i;
        let mut seen_dot = false;
        let mut seen_e = false;
        if matches!(self.s.get(self.i), Some(b'-' | b'+')) {
            self.i += 1;
        }
        while let Some(&c) = self.s.get(self.i) {
            if c.is_ascii_digit() {
                self.i += 1;
            } else if c == b'.' && !seen_dot && !seen_e {
                seen_dot = true;
                self.i += 1;
            } else if (c == b'e' || c == b'E') && !seen_e {
                seen_e = true;
                self.i += 1;
                if matches!(self.s.get(self.i), Some(b'-' | b'+')) {
                    self.i += 1;
                }
            } else {
                break;
            }
        }
        std::str::from_utf8(&self.s[start..self.i])
            .ok()?
            .parse()
            .ok()
    }

    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let c = *self.s.get(self.i)?;
        self.i += 1;
        match c {
            b'0' => Some(false),
            b'1' => Some(true),
            _ => None,
        }
    }
}

/// Parses SVG path data into absolute segments. Returns `None` on malformed
/// data (icons are compile-time constants; tests cover all of them).
pub fn parse(d: &str) -> Option<Vec<Seg>> {
    let mut t = Tok {
        s: d.as_bytes(),
        i: 0,
    };
    let mut out = Vec::new();
    let (mut cx, mut cy) = (0.0f32, 0.0f32); // current point
    let (mut sx, mut sy) = (0.0f32, 0.0f32); // figure start
    let mut last_quad: Option<(f32, f32)> = None;
    let mut cmd = 0u8;
    loop {
        if let Some(c) = t.cmd() {
            cmd = c;
        } else if !t.at_number() {
            t.skip();
            return (t.i == t.s.len()).then_some(out);
        } else if cmd == b'M' {
            cmd = b'L'; // implicit lineto after moveto
        } else if cmd == b'm' {
            cmd = b'l';
        } else if cmd == 0 || cmd == b'Z' || cmd == b'z' {
            return None;
        }
        let rel = cmd.is_ascii_lowercase();
        let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
        let mut quad = None;
        match cmd.to_ascii_uppercase() {
            b'M' => {
                let (x, y) = (t.num()? + ox, t.num()? + oy);
                out.push(Seg::Move(x, y));
                (cx, cy, sx, sy) = (x, y, x, y);
            }
            b'L' => {
                let (x, y) = (t.num()? + ox, t.num()? + oy);
                out.push(Seg::Line(x, y));
                (cx, cy) = (x, y);
            }
            b'H' => {
                cx = t.num()? + ox;
                out.push(Seg::Line(cx, cy));
            }
            b'V' => {
                cy = t.num()? + oy;
                out.push(Seg::Line(cx, cy));
            }
            b'C' => {
                let (x1, y1, x2, y2) = (t.num()? + ox, t.num()? + oy, t.num()? + ox, t.num()? + oy);
                let (x, y) = (t.num()? + ox, t.num()? + oy);
                out.push(Seg::Cubic(x1, y1, x2, y2, x, y));
                (cx, cy) = (x, y);
            }
            b'Q' => {
                let (x1, y1, x, y) = (t.num()? + ox, t.num()? + oy, t.num()? + ox, t.num()? + oy);
                out.push(Seg::Quad(x1, y1, x, y));
                quad = Some((x1, y1));
                (cx, cy) = (x, y);
            }
            b'T' => {
                let (x1, y1) = match last_quad {
                    Some((qx, qy)) => (2.0 * cx - qx, 2.0 * cy - qy),
                    None => (cx, cy),
                };
                let (x, y) = (t.num()? + ox, t.num()? + oy);
                out.push(Seg::Quad(x1, y1, x, y));
                quad = Some((x1, y1));
                (cx, cy) = (x, y);
            }
            b'A' => {
                let (rx, ry, rot) = (t.num()?, t.num()?, t.num()?);
                let (large, sweep) = (t.flag()?, t.flag()?);
                let (x, y) = (t.num()? + ox, t.num()? + oy);
                out.push(Seg::Arc {
                    rx,
                    ry,
                    rot,
                    large,
                    sweep,
                    x,
                    y,
                });
                (cx, cy) = (x, y);
            }
            b'Z' => {
                out.push(Seg::Close);
                (cx, cy) = (sx, sy);
            }
            _ => return None,
        }
        last_quad = quad;
    }
}

/// Replaces every elliptical arc with cubic Béziers (at most 90° each), as
/// the SVG spec's centre parameterisation prescribes. Some Direct2D
/// implementations (Wine) draw `AddArc` wrongly; cubics render everywhere.
pub fn arcs_to_cubics(segs: &[Seg]) -> Vec<Seg> {
    let mut out = Vec::with_capacity(segs.len() + 4);
    let (mut cx, mut cy, mut sx, mut sy) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for &s in segs {
        match s {
            Seg::Move(x, y) => {
                (cx, cy, sx, sy) = (x, y, x, y);
                out.push(s);
            }
            Seg::Line(x, y) | Seg::Cubic(_, _, _, _, x, y) | Seg::Quad(_, _, x, y) => {
                (cx, cy) = (x, y);
                out.push(s);
            }
            Seg::Close => {
                (cx, cy) = (sx, sy);
                out.push(s);
            }
            Seg::Arc {
                rx,
                ry,
                rot,
                large,
                sweep,
                x,
                y,
            } => {
                arc_cubics(cx, cy, rx, ry, rot, large, sweep, x, y, &mut out);
                (cx, cy) = (x, y);
            }
        }
    }
    out
}

/// Replaces curves with `steps` straight segments each (arcs first become
/// cubics). Used for stroked icon paths: some Direct2D implementations
/// (Wine) stroke curves as chords.
pub fn flatten(segs: &[Seg], steps: usize) -> Vec<Seg> {
    let steps = steps.max(1);
    let mut out = Vec::new();
    let (mut cx, mut cy, mut sx, mut sy) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for s in arcs_to_cubics(segs) {
        match s {
            Seg::Move(x, y) => {
                (cx, cy, sx, sy) = (x, y, x, y);
                out.push(s);
            }
            Seg::Line(x, y) => {
                (cx, cy) = (x, y);
                out.push(s);
            }
            Seg::Cubic(x1, y1, x2, y2, x, y) => {
                for i in 1..=steps {
                    let t = i as f32 / steps as f32;
                    let u = 1.0 - t;
                    let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
                    out.push(Seg::Line(
                        a * cx + b * x1 + c * x2 + d * x,
                        a * cy + b * y1 + c * y2 + d * y,
                    ));
                }
                (cx, cy) = (x, y);
            }
            Seg::Quad(x1, y1, x, y) => {
                for i in 1..=steps {
                    let t = i as f32 / steps as f32;
                    let u = 1.0 - t;
                    let (a, b, c) = (u * u, 2.0 * u * t, t * t);
                    out.push(Seg::Line(a * cx + b * x1 + c * x, a * cy + b * y1 + c * y));
                }
                (cx, cy) = (x, y);
            }
            Seg::Close => {
                (cx, cy) = (sx, sy);
                out.push(s);
            }
            Seg::Arc { .. } => unreachable!("arcs_to_cubics removed every arc"),
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn arc_cubics(
    x1: f32,
    y1: f32,
    rx: f32,
    ry: f32,
    rot: f32,
    large: bool,
    sweep: bool,
    x2: f32,
    y2: f32,
    out: &mut Vec<Seg>,
) {
    let (x1d, y1d, x2d, y2d) = (x1 as f64, y1 as f64, x2 as f64, y2 as f64);
    let (mut rx, mut ry) = ((rx as f64).abs(), (ry as f64).abs());
    if (x1d == x2d && y1d == y2d) || rx == 0.0 || ry == 0.0 {
        out.push(Seg::Line(x2, y2));
        return;
    }
    let phi = (rot as f64).to_radians();
    let (sp, cp) = phi.sin_cos();
    let (dx, dy) = ((x1d - x2d) / 2.0, (y1d - y2d) / 2.0);
    let x1p = cp * dx + sp * dy;
    let y1p = -sp * dx + cp * dy;
    let lambda = x1p * x1p / (rx * rx) + y1p * y1p / (ry * ry);
    if lambda > 1.0 {
        rx *= lambda.sqrt();
        ry *= lambda.sqrt();
    }
    let num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
    let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
    let mut sq = if den > 0.0 {
        (num / den).max(0.0).sqrt()
    } else {
        0.0
    };
    if large == sweep {
        sq = -sq;
    }
    let cxp = sq * rx * y1p / ry;
    let cyp = -sq * ry * x1p / rx;
    let cx = cp * cxp - sp * cyp + (x1d + x2d) / 2.0;
    let cy = sp * cxp + cp * cyp + (y1d + y2d) / 2.0;
    let angle = |ux: f64, uy: f64, vx: f64, vy: f64| {
        let a = (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
        if a.is_nan() {
            0.0
        } else {
            a
        }
    };
    let t1 = angle(1.0, 0.0, (x1p - cxp) / rx, (y1p - cyp) / ry);
    let mut dt = angle(
        (x1p - cxp) / rx,
        (y1p - cyp) / ry,
        (-x1p - cxp) / rx,
        (-y1p - cyp) / ry,
    );
    if !sweep && dt > 0.0 {
        dt -= std::f64::consts::TAU;
    } else if sweep && dt < 0.0 {
        dt += std::f64::consts::TAU;
    }
    let n = (dt.abs() / std::f64::consts::FRAC_PI_2).ceil().max(1.0) as usize;
    let d = dt / n as f64;
    let k = 4.0 / 3.0 * (d / 4.0).tan();
    let map = |ux: f64, uy: f64| -> (f32, f32) {
        (
            (cx + rx * cp * ux - ry * sp * uy) as f32,
            (cy + rx * sp * ux + ry * cp * uy) as f32,
        )
    };
    for i in 0..n {
        let a = t1 + d * i as f64;
        let b = a + d;
        let (sa, ca) = a.sin_cos();
        let (sb, cb) = b.sin_cos();
        let p1 = map(ca - k * sa, sa + k * ca);
        let p2 = map(cb + k * sb, sb - k * cb);
        let p3 = if i + 1 == n { (x2, y2) } else { map(cb, sb) };
        out.push(Seg::Cubic(p1.0, p1.1, p2.0, p2.1, p3.0, p3.1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arcs_become_cubics() {
        // Quarter circle of radius 2 from (2,0) to (0,2), clockwise in y-down.
        let p = arcs_to_cubics(&parse("M2 0 A2 2 0 0 1 0 2").unwrap());
        assert_eq!(p.len(), 2);
        let Seg::Cubic(x1, y1, x2, y2, x, y) = p[1] else {
            panic!("{p:?}")
        };
        assert_eq!((x, y), (0.0, 2.0));
        let k = 4.0 / 3.0 * (std::f32::consts::FRAC_PI_8).tan() * 2.0;
        assert!(
            (x1 - 2.0).abs() < 1e-4 && (y1 - k).abs() < 1e-4,
            "{x1} {y1}"
        );
        assert!(
            (x2 - k).abs() < 1e-4 && (y2 - 2.0).abs() < 1e-4,
            "{x2} {y2}"
        );
        // The speaker wave: a 3-radius arc bulging to the right.
        let p = arcs_to_cubics(&parse("M10.2 5.8 A3 3 0 0 1 10.2 10.2").unwrap());
        let Seg::Cubic(x1, ..) = p[1] else {
            panic!("{p:?}")
        };
        assert!(x1 > 10.2);
        // Half circle splits into two quarters; zero radius is a line.
        assert_eq!(
            arcs_to_cubics(&parse("M0 0 A1 1 0 1 1 2 0").unwrap()).len(),
            3
        );
        assert_eq!(
            arcs_to_cubics(&parse("M0 0 A0 1 0 0 1 2 0").unwrap())[1],
            Seg::Line(2.0, 0.0)
        );
    }

    #[test]
    fn flattening_keeps_end_points() {
        let p = flatten(&parse("M0 0 C0 1 1 1 1 0 Q2 -1 3 0 L4 0").unwrap(), 8);
        assert_eq!(p.len(), 1 + 8 + 8 + 1);
        assert_eq!(p[8], Seg::Line(1.0, 0.0));
        assert_eq!(p[16], Seg::Line(3.0, 0.0));
        assert!(p.iter().all(|s| matches!(s, Seg::Move(..) | Seg::Line(..))));
    }

    #[test]
    fn absolute_and_relative() {
        let p = parse("M1 2 H5 V6 L7,8 Z m1 1 l2 0").unwrap();
        assert_eq!(
            p,
            vec![
                Seg::Move(1.0, 2.0),
                Seg::Line(5.0, 2.0),
                Seg::Line(5.0, 6.0),
                Seg::Line(7.0, 8.0),
                Seg::Close,
                Seg::Move(2.0, 3.0),
                Seg::Line(4.0, 3.0),
            ]
        );
    }

    #[test]
    fn curves_arcs_and_implicit_commands() {
        let p = parse("M2 8 V6.8 A2.3 2.3 0 0 1 4.3 4.5 H11").unwrap();
        assert!(matches!(p[2], Seg::Arc { sweep: true, large: false, x, .. } if x == 4.3));
        let p = parse("M10 58 Q30 38 50 58 T90 58 V100 H10 Z").unwrap();
        assert_eq!(p[2], Seg::Quad(70.0, 78.0, 90.0, 58.0));
        let p = parse("M0 0 1 1 2 2").unwrap();
        assert_eq!(p[2], Seg::Line(2.0, 2.0));
        let p = parse("M6.3 1 C6.8 3 9.8 3.4 9.3 6.8 C8.8 5 7.6 4.6 6.3 4.6 Z").unwrap();
        assert_eq!(p.len(), 4);
        assert!(parse("M1").is_none());
        assert!(parse("X1 2").is_none());
        assert!(parse("1 2").is_none());
        assert_eq!(parse("M.5-.5").unwrap(), vec![Seg::Move(0.5, -0.5)]);
    }
}
