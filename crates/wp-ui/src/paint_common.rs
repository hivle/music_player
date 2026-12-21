//! What shapes are filled and stroked with: the part of [`crate::paint`]
//! that does not depend on the drawing backend.

use std::cell::RefCell;
use std::collections::HashMap;

use crate::theme::{Gradient, GradientStop, Rgba};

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

/// A hash of gradient stops and `salt`: the key of gradient caches (the
/// derived gradients here, a backend's gradient brushes).
pub fn stops_key(stops: &[GradientStop], salt: u64) -> u64 {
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

/// Stroke shape for paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stroke {
    /// Flat caps, miter joins (SVG default).
    Plain,
    /// Round caps and joins.
    Round,
}
