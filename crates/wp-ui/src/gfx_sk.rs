//! Text off Windows: the UI font with a CJK fallback chain, shaping, a
//! small LRU of text layouts and a cache of glyph images.
//!
//! The same public surface as the DirectWrite module it stands in for
//! ([`measure`], [`layout_with_extent`], [`ui_font`], …), built from
//! `fontdb` (which fonts are installed), HarfRust (shaping) and skrifa
//! (outlines, vertical hinting); glyph coverage is rasterised by zeno.
//!
//! Layouts are in DIPs and do not depend on the display scale: advances
//! are the font's linear ones, as DirectWrite's ideal layout uses. Glyphs
//! are rasterised at the device size, hinted vertically only, at four
//! horizontal subpixel positions; baselines sit on whole device pixels.
//!
//! Everything is created lazily on first use and lives in a thread-local:
//! call these only from the UI thread. The system fonts are listed once,
//! the first time text is measured (a few milliseconds); font files are
//! memory-mapped only when a family is used. All sizes are DIPs.
//!
//! Not done: bidirectional reordering (a right-to-left run is shaped and
//! drawn right to left, but runs stay in logical order), colour (bitmap)
//! emoji.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Mutex;
use std::thread::JoinHandle;

use harfrust::{Buffer, Feature, ShapeOptions, ShaperFont};
use skrifa::font::glyph::outline::PathSink;
use skrifa::{DrawMemory, Font, GlyphId, HintOptions, RasterTarget, ScalerFont, Tag};
use zeno::{Command, Mask, Scratch, Vector};

pub use crate::text_style::{Align, TextExtent, TextStyle, VAlign, CJK_FALLBACK};
use crate::text_style::{CJK_RANGES, UI_FONTS};

const LAYOUT_CAPACITY: usize = 256;
/// The size most text has, for fonts with an optical size axis.
const TEXT_SIZE: f32 = 12.0;
/// Horizontal glyph positions per device pixel.
const SUBPIXEL: f32 = 4.0;
/// The glyph images are dropped when they exceed this many bytes.
const ATLAS_LIMIT: usize = 6 << 20;
/// Ascent and descent (em fractions) when the font gives none.
const DEFAULT_METRICS: (f32, f32) = (1.07, 0.29);

/// One glyph of a layout, relative to the layout's origin (DIPs).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Placed {
    face: u16,
    glyph: u32,
    /// Pen position.
    x: f32,
    /// Baseline.
    y: f32,
}

/// Text laid out in a box: positioned glyphs. Shared with the layout
/// cache; draw it with [`crate::paint::Painter::text`].
#[derive(Debug)]
pub struct Layout {
    glyphs: Vec<Placed>,
    size: f32,
}

/// A rasterised glyph: 8-bit coverage, `w × h`, whose top-left pixel is
/// `(left, top)` from the pen position on the baseline (y down).
#[derive(Clone, Copy, Debug)]
pub(crate) struct GlyphImage {
    pub left: i32,
    pub top: i32,
    pub w: u32,
    pub h: u32,
    offset: usize,
}

struct Face {
    font: Font,
    upem: f32,
    /// Ascent and descent as em fractions.
    metrics: Option<(f32, f32)>,
    /// Scalers by device size (bits of the pixels per em).
    scalers: Vec<(u32, ScalerFont)>,
}

/// The faces tried for a (family, weight), resolved one by one as needed.
struct Chain {
    family: String,
    weight: u16,
    /// Family names in order: the family itself, then the CJK fallbacks.
    names: Vec<&'static str>,
    /// `None` = not looked up yet; `Some(None)` = not installed.
    faces: Vec<Option<Option<u16>>>,
}

struct LayoutEntry {
    hash: u64,
    text: String,
    style: TextStyle,
    w: f32,
    h: f32,
    layout: Rc<Layout>,
    extent: Option<TextExtent>,
    stamp: u64,
}

/// A shaped glyph before it is placed on a line.
#[derive(Clone, Copy)]
struct Shaped {
    face: u16,
    glyph: u32,
    /// Byte offset of its cluster in the text.
    cluster: u32,
    adv: f32,
    dx: f32,
    dy: f32,
}

#[derive(Default)]
struct State {
    db: Option<fontdb::Database>,
    family: Option<String>,
    faces: Vec<Face>,
    face_ids: HashMap<(fontdb::ID, u16), Option<u16>>,
    chains: Vec<Chain>,
    /// Characters no chain covers → the system font that has them.
    system: HashMap<(char, bool), Option<u16>>,
    /// The system fonts found that way: tried first for the next
    /// character (text in one script needs one search, not one a letter).
    system_faces: Vec<(u16, bool)>,
    layouts: Vec<LayoutEntry>,
    clock: u64,
    buffer: Option<Buffer>,
    shaped: Vec<Shaped>,
    ellipsis: Vec<Shaped>,
    lines: Vec<Line>,
    glyphs: HashMap<(u16, u32, u32, u8), GlyphImage>,
    atlas: Vec<u8>,
    commands: Vec<Command>,
    scratch: Scratch,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

// ---------------------------------------------------------------------------
// Fonts
// ---------------------------------------------------------------------------

fn scan_fonts() -> fontdb::Database {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    db
}

/// The scan [`preload`] started.
static SCAN: Mutex<Option<JoinHandle<fontdb::Database>>> = Mutex::new(None);

/// Starts to look for the installed fonts on a thread of its own: opening
/// hundreds of files is most of a start, and the app has other things to
/// do meanwhile. Call it first thing in `main`; the first text that is
/// measured waits for the rest of it.
pub fn preload() {
    let t = std::thread::Builder::new()
        .name("fonts".into())
        .spawn(scan_fonts);
    if let (Ok(t), Ok(mut s)) = (t, SCAN.lock()) {
        *s = Some(t);
    }
}

impl State {
    fn db(&mut self) -> &mut fontdb::Database {
        self.db.get_or_insert_with(|| {
            let started = SCAN.lock().ok().and_then(|mut s| s.take());
            started
                .and_then(|t| t.join().ok())
                .unwrap_or_else(scan_fonts)
        })
    }

    fn installed(&mut self, name: &str) -> bool {
        self.db()
            .faces()
            .any(|f| f.families.iter().any(|(n, _)| n == name))
    }

    /// Installed, and (macOS) with outlines we can draw: the system's
    /// newest fonts have theirs in a table only Apple's text engine reads.
    fn usable(&mut self, name: &str) -> bool {
        self.installed(name) && (cfg!(not(target_os = "macos")) || self.query(name, 400).is_some())
    }

    fn ui_font(&mut self) -> String {
        if let Some(f) = &self.family {
            return f.clone();
        }
        let env = std::env::var("WP_FONT")
            .ok()
            .filter(|v| !v.trim().is_empty());
        let fam = match env {
            Some(v) if self.installed(&v) => v,
            _ => UI_FONTS
                .iter()
                .find(|c| self.usable(c))
                .map_or(UI_FONTS[0], |c| *c)
                .to_string(),
        };
        self.family = Some(fam.clone());
        fam
    }

    /// Opens a face of the database (memory-mapped), at `weight` if it is
    /// a variable font.
    fn load_face(&mut self, id: fontdb::ID, weight: u16) -> Option<u16> {
        // SAFETY: the font file is mapped read-only and shared. A font
        // changed on disk while the app runs can make reads of the mapping
        // fail; fonts are installed by replacing files, not by rewriting
        // them in place, and the parsers bounds-check every read.
        let (data, index) = unsafe { self.db().make_shared_face_data(id) }?;
        let font = Font::new(data, index)?;
        let wght = Tag::new(b"wght");
        let variable = font.axes().get_by_tag(wght).is_some();
        // Fonts drawn differently for each size (the system font of macOS)
        // start out as they are for headlines, too tight for our text.
        let opsz = Tag::new(b"opsz");
        let sized = font.axes().get_by_tag(opsz).is_some();
        let key = (id, if variable { weight } else { 0 });
        if let Some(f) = self.face_ids.get(&key) {
            return *f;
        }
        let font = if variable || sized {
            // (Axes a font does not have are passed over, and values
            // beyond an axis's ends are taken as the end.)
            font.instance_builder()
                .variations([(wght, weight as f32), (opsz, TEXT_SIZE)])
                .build()
        } else {
            font
        };
        let m = font.metrics();
        let upem = m.units_per_em.max(1) as f32;
        let metrics = m
            .h_line()
            .map(|l| (l.ascender.to_f32() / upem, -l.descender.to_f32() / upem));
        let n = u16::try_from(self.faces.len()).ok()?;
        self.faces.push(Face {
            font,
            upem,
            metrics,
            scalers: Vec::new(),
        });
        self.face_ids.insert(key, Some(n));
        Some(n)
    }

    fn query(&mut self, family: &str, weight: u16) -> Option<u16> {
        let id = self.db().query(&fontdb::Query {
            families: &[fontdb::Family::Name(family)],
            weight: fontdb::Weight(weight),
            stretch: fontdb::Stretch::Normal,
            style: fontdb::Style::Normal,
        })?;
        if let Some(f) = self.face_ids.get(&(id, 0)) {
            return *f;
        }
        if let Some(f) = self.face_ids.get(&(id, weight)) {
            return *f;
        }
        let f = if cfg!(target_os = "macos") && !self.has_outlines(id) {
            None
        } else {
            self.load_face(id, weight)
        };
        if f.is_none() {
            self.face_ids.insert((id, 0), None);
        }
        f
    }

    fn has_outlines(&mut self, id: fontdb::ID) -> bool {
        self.db()
            .with_face_data(id, |data, index| {
                skrifa::raw::FontRef::from_index(data, index).is_ok_and(|f| any_outlines(&f))
            })
            .unwrap_or(false)
    }

    fn chain(&mut self, family: Option<&'static str>, weight: u16) -> usize {
        let family = family.map_or_else(|| self.ui_font(), str::to_string);
        if let Some(i) = self
            .chains
            .iter()
            .position(|c| c.weight == weight && c.family == family)
        {
            return i;
        }
        let names: Vec<&'static str> = CJK_FALLBACK
            .iter()
            .copied()
            .filter(|c| *c != family)
            .collect();
        let faces = vec![None; names.len() + 1];
        self.chains.push(Chain {
            family,
            weight,
            names,
            faces,
        });
        self.chains.len() - 1
    }

    /// Face `i` of a chain (0 = the family itself), looked up on first use.
    fn chain_face(&mut self, chain: usize, i: usize) -> Option<u16> {
        if let Some(f) = self.chains[chain].faces[i] {
            return f;
        }
        let c = &self.chains[chain];
        let weight = c.weight;
        let f = if i == 0 {
            let family = c.family.clone();
            self.query(&family, weight)
        } else {
            let name = c.names[i - 1];
            self.query(name, weight)
        };
        self.chains[chain].faces[i] = Some(f);
        f
    }

    fn has_glyph(&self, face: u16, c: char) -> bool {
        self.faces[face as usize]
            .font
            .charmap()
            .map_unicode(c)
            .is_some_and(|g| g.to_u32() != 0)
    }

    /// Any installed font with `c`: one with outlines if there is one.
    fn system_face(&mut self, c: char, bold: bool) -> Option<u16> {
        if let Some(f) = self.system.get(&(c, bold)) {
            return *f;
        }
        if let Some(&(f, _)) = self
            .system_faces
            .iter()
            .find(|(f, b)| *b == bold && self.has_glyph(*f, c))
        {
            if self.system.len() < 4096 {
                self.system.insert((c, bold), Some(f));
            }
            return Some(f);
        }
        // Best first: a font with outlines (not a colour-bitmap one), a
        // Noto Sans face before others and last-resort fonts last, then
        // the weight nearest the one asked for.
        let mut found: Option<(fontdb::ID, (bool, u8, u16))> = None;
        let db = &*self.db();
        for info in db.faces() {
            if info.style != fontdb::Style::Normal {
                continue;
            }
            let family = info.families.first().map_or("", |f| f.0.as_str());
            let rank = if family.starts_with("Noto Sans") {
                3
            } else if family.starts_with("Noto") {
                2
            } else if family.contains("Unifont") || family.contains("Last Resort") {
                0
            } else {
                1
            };
            let near = 1000
                - info
                    .weight
                    .0
                    .abs_diff(if bold { 700 } else { 400 })
                    .min(1000);
            if found.is_some_and(|(_, best)| best >= (true, rank, near)) {
                continue;
            }
            let has = db
                .with_face_data(info.id, |data, index| {
                    let font = skrifa::raw::FontRef::from_index(data, index).ok()?;
                    let glyph = skrifa::charmap::Charmap::new(&font).map(c)?;
                    (glyph.to_u32() != 0).then_some(any_outlines(&font))
                })
                .flatten();
            if let Some(outlines) = has {
                let score = (outlines, rank, near);
                if found.is_none_or(|(_, best)| score > best) {
                    found = Some((info.id, score));
                }
            }
        }
        let weight = if bold { 700 } else { 400 };
        let f = found.and_then(|(id, _)| match self.face_ids.get(&(id, 0)) {
            Some(f) => *f,
            None => self.load_face(id, weight),
        });
        if self.system.len() < 4096 {
            self.system.insert((c, bold), f);
        }
        if let Some(f) = f {
            if !self.system_faces.contains(&(f, bold)) && self.system_faces.len() < 64 {
                self.system_faces.push((f, bold));
            }
        }
        f
    }

    /// The face that draws `c`: the chain's own family if it has it; else,
    /// for CJK, the first fallback family with it and then any system
    /// font, and for everything else a system font first (the fallback
    /// families are there for CJK); else the chain's first face (its
    /// missing-glyph box).
    fn face_for(&mut self, chain: usize, c: char) -> Option<u16> {
        let primary = self.chain_face(chain, 0);
        if let Some(f) = primary.filter(|f| self.has_glyph(*f, c)) {
            return Some(f);
        }
        let bold = self.chains[chain].weight >= 600;
        let cjk = CJK_RANGES
            .iter()
            .any(|&(a, b)| (a..=b).contains(&(c as u32)));
        if !cjk {
            if let Some(f) = self.system_face(c, bold) {
                return Some(f);
            }
        }
        let n = self.chains[chain].faces.len();
        let mut first = primary;
        for i in 1..n {
            if let Some(f) = self.chain_face(chain, i) {
                if self.has_glyph(f, c) {
                    return Some(f);
                }
                first = first.or(Some(f));
            }
        }
        if cjk {
            if let Some(f) = self.system_face(c, bold) {
                return Some(f);
            }
        }
        first
    }

    /// Ascent and descent of a chain's primary face (em fractions).
    fn line_metrics(&mut self, chain: usize) -> (f32, f32) {
        self.chain_face(chain, 0)
            .and_then(|f| self.faces[f as usize].metrics)
            .unwrap_or(DEFAULT_METRICS)
    }
}

/// Whether a font family is installed.
pub fn family_installed(name: &str) -> bool {
    with(|s| s.installed(name))
}

/// The UI font family: `WP_FONT` if set and installed, else the first
/// installed of [`UI_FONTS`].
pub fn ui_font() -> String {
    with(|s| s.ui_font())
}

/// Overrides the UI font (`None` = automatic). Clears the text caches.
pub fn set_ui_font(family: Option<&str>) {
    with(|s| {
        s.family = family.map(str::to_string);
        s.chains.clear();
        s.layouts.clear();
    });
}

// ---------------------------------------------------------------------------
// Shaping and line layout
// ---------------------------------------------------------------------------

/// Whether the font has outlines of a kind skrifa reads.
fn any_outlines(font: &skrifa::raw::FontRef) -> bool {
    [b"glyf", b"CFF ", b"CFF2"]
        .iter()
        .any(|t| font.table_data(Tag::new(t)).is_some())
}

/// Characters that stay in the run of the character before them.
fn joins_previous(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF
        | 0x200C..=0x200D | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F | 0xE0100..=0xE01EF
        | 0x1F3FB..=0x1F3FF)
}

/// Ideographs and kana: a line may break before or after each.
fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x2E80..=0x2FDF | 0x3040..=0x30FF | 0x3100..=0x312F | 0x31A0..=0x31FF
        | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F)
}

fn is_space(c: char) -> bool {
    c == ' ' || c == '\t' || c == '\u{3000}'
}

#[derive(Clone, Copy, Default)]
struct Line {
    start: usize,
    end: usize,
    /// Width without trailing spaces.
    ink: f32,
    /// Width with them.
    full: f32,
    /// The line was cut and ends in the ellipsis.
    trimmed: bool,
}

impl State {
    /// Shapes `text[range]` with one face, appending to `out`.
    fn shape_run(
        &mut self,
        text: &str,
        start: usize,
        end: usize,
        face: u16,
        st: &TextStyle,
        out: &mut Vec<Shaped>,
    ) {
        let mut buf = self.buffer.take().unwrap_or_default();
        buf.clear();
        buf.push_str(&text[start..end]);
        buf.guess_segment_properties();
        let f = &self.faces[face as usize];
        let scale = st.size / f.upem;
        let tnum = [Feature::new(Tag::new(b"tnum"), 1, ..)];
        let features: &[Feature] = if st.tabular { &tnum } else { &[] };
        let shaper = ShaperFont::new(&f.font);
        if harfrust::shape(&shaper, &mut buf, ShapeOptions::new().features(features)).is_ok() {
            let first = out.len();
            for (info, pos) in buf.glyph_infos().iter().zip(buf.glyph_positions()) {
                out.push(Shaped {
                    face,
                    glyph: info.glyph_id,
                    cluster: start as u32 + info.cluster,
                    adv: pos.x_advance as f32 * scale,
                    dx: pos.x_offset as f32 * scale,
                    dy: pos.y_offset as f32 * scale,
                });
            }
            if st.letter_spacing != 0.0 {
                // After every character: on the last glyph of each cluster.
                for i in first..out.len() {
                    if i + 1 == out.len() || out[i + 1].cluster != out[i].cluster {
                        out[i].adv += st.letter_spacing;
                    }
                }
            }
        }
        self.buffer = Some(buf);
    }

    /// Splits `text` into runs by face and shapes them into `out`.
    fn shape(&mut self, text: &str, chain: usize, st: &TextStyle, out: &mut Vec<Shaped>) {
        let mut run: Option<(usize, u16)> = None;
        for (i, c) in text.char_indices() {
            let face = match run {
                Some((_, f)) if joins_previous(c) || c == '\n' => Some(f),
                _ => self.face_for(chain, c),
            };
            let Some(face) = face else { continue };
            match run {
                Some((_, f)) if f == face => {}
                Some((s, f)) => {
                    self.shape_run(text, s, i, f, st, out);
                    run = Some((i, face));
                }
                None => run = Some((i, face)),
            }
        }
        if let Some((s, f)) = run {
            self.shape_run(text, s, text.len(), f, st, out);
        }
    }

    fn build(
        &mut self,
        text: &str,
        st: &TextStyle,
        max_w: f32,
        max_h: f32,
    ) -> (Layout, TextExtent) {
        let chain = self.chain(st.family, st.weight);
        let mut shaped = std::mem::take(&mut self.shaped);
        let mut lines = std::mem::take(&mut self.lines);
        shaped.clear();
        lines.clear();
        self.shape(text, chain, st, &mut shaped);

        let char_at = |g: &Shaped| text[g.cluster as usize..].chars().next().unwrap_or(' ');
        // Lines: at '\n', and when wrapping at the last opportunity before
        // the glyph that does not fit (a word wider than the box overflows).
        let (mut start, mut x, mut ink) = (0usize, 0.0f32, 0.0f32);
        let mut brk: Option<(usize, f32, f32)> = None; // (glyph after it, ink, full)
        let mut i = 0;
        while i < shaped.len() {
            let g = shaped[i];
            let c = char_at(&g);
            if c == '\n' {
                lines.push(Line {
                    start,
                    end: i,
                    ink,
                    full: x,
                    trimmed: false,
                });
                (start, x, ink, brk) = (i + 1, 0.0, 0.0, None);
                i += 1;
                continue;
            }
            let space = is_space(c);
            if st.wrap && !space && x + g.adv > max_w + 0.01 {
                if let Some((b, bink, bfull)) = brk.filter(|(b, ..)| *b > start) {
                    lines.push(Line {
                        start,
                        end: b,
                        ink: bink,
                        full: bfull,
                        trimmed: false,
                    });
                    (start, x, ink, brk) = (b, 0.0, 0.0, None);
                    i = b;
                    continue;
                }
            }
            x += g.adv;
            if !space {
                ink = x;
            }
            let last_of_cluster = shaped.get(i + 1).is_none_or(|n| n.cluster != g.cluster);
            if st.wrap && last_of_cluster {
                let next_cjk = shaped.get(i + 1).is_some_and(|n| is_cjk(char_at(n)));
                if space || c == '-' || is_cjk(c) || next_cjk {
                    brk = Some((i + 1, ink, x));
                }
            }
            i += 1;
        }
        lines.push(Line {
            start,
            end: shaped.len(),
            ink,
            full: x,
            trimmed: false,
        });

        // "…" on lines wider than the box.
        let mut ell = std::mem::take(&mut self.ellipsis);
        ell.clear();
        if st.ellipsis && lines.iter().any(|l| l.ink > max_w + 0.01) {
            self.shape("\u{2026}", chain, st, &mut ell);
            let ell_w: f32 = ell.iter().map(|g| g.adv).sum();
            for l in lines.iter_mut().filter(|l| l.ink > max_w + 0.01) {
                let (mut w, mut end) = (0.0f32, l.start);
                let mut k = l.start;
                while k < l.end {
                    // A whole cluster at a time.
                    let mut n = k;
                    let mut cw = 0.0;
                    while n < l.end && shaped[n].cluster == shaped[k].cluster {
                        cw += shaped[n].adv;
                        n += 1;
                    }
                    if w + cw + ell_w > max_w + 0.01 {
                        break;
                    }
                    w += cw;
                    end = n;
                    k = n;
                }
                l.end = end;
                l.ink = w + ell_w;
                l.full = l.ink;
                l.trimmed = true;
            }
        }

        let (a, d) = self.line_metrics(chain);
        let lh = st.line_box();
        let base = (lh - (a + d) * st.size) / 2.0 + a * st.size;
        let height = lines.len() as f32 * lh;
        let top = match st.valign {
            VAlign::Top => 0.0,
            VAlign::Center => (max_h - height) / 2.0,
            VAlign::Bottom => max_h - height,
        };
        let mut glyphs = Vec::with_capacity(shaped.len() + ell.len());
        let (mut left, mut width) = (f32::MAX, 0.0f32);
        for (n, l) in lines.iter().enumerate() {
            let lx = match st.align {
                Align::Start => 0.0,
                Align::Center => (max_w - l.ink) / 2.0,
                Align::End => max_w - l.ink,
            };
            left = left.min(lx);
            width = width.max(l.full);
            let y = top + n as f32 * lh + base;
            let mut pen = lx;
            let tail = if l.trimmed { &ell[..] } else { &[] };
            for g in shaped[l.start..l.end].iter().chain(tail) {
                glyphs.push(Placed {
                    face: g.face,
                    glyph: g.glyph,
                    x: pen + g.dx,
                    y: y - g.dy,
                });
                pen += g.adv;
            }
        }
        self.shaped = shaped;
        self.lines = lines;
        self.ellipsis = ell;
        let extent = TextExtent {
            left: if left == f32::MAX { 0.0 } else { left },
            top,
            width,
            height,
        };
        (
            Layout {
                glyphs,
                size: st.size,
            },
            extent,
        )
    }
}

fn hash_text(t: &str) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for b in t.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Cached layout for (text, style, box). Small LRU: repeated draws of the
/// same string cost no allocation.
pub fn layout(text: &str, st: &TextStyle, max_w: f32, max_h: f32) -> Option<Rc<Layout>> {
    layout_with_extent(text, st, max_w, max_h).map(|(l, _)| l)
}

/// [`layout`] together with where its text lies (measured once, when the
/// layout is made).
pub fn layout_with_extent(
    text: &str,
    st: &TextStyle,
    max_w: f32,
    max_h: f32,
) -> Option<(Rc<Layout>, Option<TextExtent>)> {
    let (w, h) = (max_w.max(0.0), max_h.max(0.0));
    let hash = hash_text(text);
    with(|s| {
        s.clock += 1;
        let clock = s.clock;
        if let Some(e) = s
            .layouts
            .iter_mut()
            .find(|e| e.hash == hash && e.w == w && e.h == h && e.style == *st && e.text == text)
        {
            e.stamp = clock;
            return Some((e.layout.clone(), e.extent));
        }
        let (lay, extent) = s.build(text, st, w, h);
        let lay = Rc::new(lay);
        let e = LayoutEntry {
            hash,
            text: text.to_string(),
            style: *st,
            w,
            h,
            layout: lay.clone(),
            extent: Some(extent),
            stamp: clock,
        };
        if s.layouts.len() < LAYOUT_CAPACITY {
            s.layouts.push(e);
        } else if let Some(victim) = s.layouts.iter_mut().min_by_key(|e| e.stamp) {
            *victim = e;
        }
        Some((lay, Some(extent)))
    })
}

/// Size of the laid-out text (width includes trailing whitespace).
pub fn measure(text: &str, st: &TextStyle) -> (f32, f32) {
    if text.is_empty() {
        return (0.0, 0.0);
    }
    let mut st = *st;
    st.wrap = false;
    match layout_with_extent(text, &st, 100_000.0, 100_000.0) {
        Some((_, Some(e))) => (e.width, e.height),
        _ => (0.0, 0.0),
    }
}

/// Releases every cached object: fonts, layouts, glyph images.
pub fn shutdown() {
    with(|s| *s = State::default());
}

// ---------------------------------------------------------------------------
// Glyph images
// ---------------------------------------------------------------------------

/// Glyph outlines → zeno commands, y down, moved right by `dx`.
struct Sink<'a> {
    out: &'a mut Vec<Command>,
    dx: f32,
}

impl Sink<'_> {
    fn p(&self, x: f32, y: f32) -> Vector {
        Vector::new(x + self.dx, -y)
    }
}

impl PathSink for Sink<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.p(x, y);
        self.out.push(Command::MoveTo(p));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.p(x, y);
        self.out.push(Command::LineTo(p));
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let (c, p) = (self.p(cx, cy), self.p(x, y));
        self.out.push(Command::QuadTo(c, p));
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        let (a, b, p) = (self.p(ax, ay), self.p(bx, by), self.p(x, y));
        self.out.push(Command::CurveTo(a, b, p));
    }
    fn close(&mut self) {
        self.out.push(Command::Close);
    }
}

impl State {
    fn glyph(&mut self, face: u16, glyph: u32, ppem: f32, bin: u8) -> GlyphImage {
        let key = (face, glyph, ppem.to_bits(), bin);
        if let Some(g) = self.glyphs.get(&key) {
            return *g;
        }
        let f = &mut self.faces[face as usize];
        let bits = ppem.to_bits();
        let si = match f.scalers.iter().position(|(b, _)| *b == bits) {
            Some(i) => i,
            None => {
                if f.scalers.len() >= 16 {
                    f.scalers.clear();
                }
                // The font's own hints where it has them, else the
                // automatic hinter; either way only vertically, so glyphs
                // keep their linear widths at every subpixel position.
                let scaler = if cfg!(target_os = "macos") {
                    // No text is hinted there, and the hinter closes the
                    // gap under the dots of the system font's bold "i".
                    ScalerFont::force_unhinted(f.font.clone(), Some(ppem))
                } else {
                    let options = HintOptions::auto_fallback()
                        .with_target(RasterTarget::Light)
                        .with_preserve_linear_metrics(true);
                    ScalerFont::hinted(f.font.clone(), ppem, options)
                };
                f.scalers.push((bits, scaler));
                f.scalers.len() - 1
            }
        };
        self.commands.clear();
        let mut sink = Sink {
            out: &mut self.commands,
            dx: bin as f32 / SUBPIXEL,
        };
        let drawn = f.scalers[si]
            .1
            .outline(GlyphId::new(glyph))
            .is_some_and(|o| o.draw(DrawMemory::Scratch, &mut sink).is_ok());
        let mut img = GlyphImage {
            left: 0,
            top: 0,
            w: 0,
            h: 0,
            offset: self.atlas.len(),
        };
        if drawn && !self.commands.is_empty() {
            let mut mask = Mask::with_scratch(&self.commands[..], &mut self.scratch);
            let (mut w, mut h) = (0u32, 0u32);
            mask.inspect(|_, mw, mh| (w, h) = (mw, mh));
            if w > 0 && h > 0 && w < 4096 && h < 4096 {
                self.atlas.resize(img.offset + (w * h) as usize, 0);
                let p = mask.render_into(&mut self.atlas[img.offset..], None);
                img = GlyphImage {
                    left: p.left,
                    top: p.top,
                    w: p.width,
                    h: p.height,
                    offset: img.offset,
                };
            }
        }
        self.glyphs.insert(key, img);
        img
    }
}

/// Calls `blit(image, coverage, x, y)` for every visible glyph of `lay`
/// with the device pixel its image's top-left goes to. The layout's origin
/// is at device `(ox, oy)`; `sx` / `sy` are device pixels per DIP.
pub(crate) fn draw_layout(
    lay: &Layout,
    (ox, oy): (f32, f32),
    (sx, sy): (f32, f32),
    mut blit: impl FnMut(&GlyphImage, &[u8], i32, i32),
) {
    let ppem = lay.size * sy;
    if !(ppem.is_finite() && ppem > 0.5 && ppem < 2000.0) {
        return;
    }
    with(|s| {
        if s.atlas.len() > ATLAS_LIMIT || s.glyphs.len() > 16384 {
            s.atlas.clear();
            s.glyphs.clear();
        }
        for g in &lay.glyphs {
            // Quarter-pixel pen positions, whole-pixel baselines.
            let q = ((ox + g.x * sx) * SUBPIXEL).round();
            let px = (q / SUBPIXEL).floor();
            let bin = (q - px * SUBPIXEL) as u8;
            let py = (oy + g.y * sy).round();
            if !(px.abs() < 1.0e7 && py.abs() < 1.0e7) {
                continue;
            }
            let img = s.glyph(g.face, g.glyph, ppem, bin.min(3));
            if img.w == 0 {
                continue;
            }
            let data = &s.atlas[img.offset..img.offset + (img.w * img.h) as usize];
            blit(&img, data, px as i32 + img.left, py as i32 + img.top);
        }
    });
}
