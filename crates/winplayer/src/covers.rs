//! Album art for the UI, decoded off the UI thread.
//!
//! ```text
//! get(path, px) ──hit──► Ready(Rc<Bitmap>)   (premultiplied BGRA, LRU)
//!      │ miss: Pending (or the nearest size already decoded)
//!      ▼
//! request stack (newest first = what is on screen now; capped, the oldest
//! are dropped and become Unknown again) ──► worker thread "wp-covers":
//!     disk thumbnail hit  (<thumb_dir>/<hash>_<px>.jpg)
//!     else tags::read_cover(path) → codec: decode + downscale to the size
//!     bucket (32/64/128/256/512 px, cut to a square, never upscaled) → write the
//!     thumbnail (buckets ≤ 256 px)
//! ──► notify() (the app posts WM_APP_COVER) ──► on_decoded() on the UI
//!     thread moves results into the cache → AppEvent::CoverReady.
//! ```
//!
//! Decoding is pluggable ([`CoverCodec`]): on Windows it is WIC
//! ([`wic_codec`]), elsewhere the `image` crate (`soft_codec`, in
//! `covers_soft.rs`); tests use a fake. Thumbnail names are the C++ app's
//! (`fnv1a(path, "|size|mtime")`, `%016x_<px>.jpg` in `<data>/covers`), so
//! its thumbnails are reused. Memory: decoded pixels are kept in an LRU
//! bounded by [`MEMORY_BUDGET`].
//!
//! Threading: [`CoverCache`] lives on the UI thread (it is `!Send`; its
//! methods take `&self`, so a view model can ask from `&self` code); the
//! worker shares only the request stack and the results.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;

use wp_core::paths;
use wp_core::tags;

/// Size buckets in pixels.
pub const BUCKETS: [u32; 5] = [32, 64, 128, 256, 512];
/// Buckets up to this size get a disk thumbnail.
pub const MAX_DISK_PX: u32 = 256;
/// Bytes of decoded pixels kept in memory.
pub const MEMORY_BUDGET: usize = 48 << 20;
/// Pending requests kept; older ones are dropped.
pub const QUEUE_CAP: usize = 256;

/// A decoded cover: premultiplied BGRA, rows tightly packed (`w * 4`).
#[derive(Clone, PartialEq, Eq)]
pub struct Bitmap {
    /// Width in pixels.
    pub w: u32,
    /// Height in pixels.
    pub h: u32,
    /// `w * h * 4` bytes, premultiplied BGRA.
    pub bgra: Vec<u8>,
}

impl std::fmt::Debug for Bitmap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Bitmap({}x{})", self.w, self.h)
    }
}

impl Bitmap {
    /// Average colour as `0xRRGGBB` (un-premultiplied), sampling at most
    /// ~64×64 points; `None` if fully transparent.
    pub fn average_color(&self) -> Option<u32> {
        if self.w == 0 || self.h == 0 || self.bgra.len() < (self.w * self.h * 4) as usize {
            return None;
        }
        let (sx, sy) = ((self.w / 64).max(1), (self.h / 64).max(1));
        let (mut r, mut g, mut b, mut a) = (0u64, 0u64, 0u64, 0u64);
        for y in (0..self.h).step_by(sy as usize) {
            let row = (y * self.w * 4) as usize;
            for x in (0..self.w).step_by(sx as usize) {
                let q = &self.bgra[row + (x * 4) as usize..][..4];
                b += u64::from(q[0]);
                g += u64::from(q[1]);
                r += u64::from(q[2]);
                a += u64::from(q[3]);
            }
        }
        if a == 0 {
            return None;
        }
        let ch = |v: u64| (v * 255 / a).min(255) as u32;
        Some(ch(r) << 16 | ch(g) << 8 | ch(b))
    }
}

/// Image decoding for the worker thread.
pub trait CoverCodec {
    /// Decodes an image file's bytes, cuts it to its middle square
    /// ([`middle_square`]) and scales that down to `box_px`×`box_px` (never
    /// up), premultiplied BGRA. `None` if it is not a decodable image.
    fn decode(&mut self, bytes: &[u8], box_px: u32) -> Option<Bitmap>;
    /// Writes `bmp` as a JPEG thumbnail to `file`. False on failure.
    fn write_thumbnail(&mut self, bmp: &Bitmap, file: &str) -> bool;
}

/// The part of a `w`×`h` picture that is shown: its largest square, from the
/// middle. (x, y, side.) Covers are drawn square everywhere; a wide one is
/// neither squeezed nor given bars.
fn middle_square(w: u32, h: u32) -> (u32, u32, u32) {
    let side = w.min(h);
    ((w - side) / 2, (h - side) / 2, side)
}

/// The size a JPEG file declares.
fn jpeg_size(b: &[u8]) -> Option<(u16, u16)> {
    let mut b = b.strip_prefix(b"\xFF\xD8")?;
    loop {
        let (&[0xFF, marker], rest) = b.split_first_chunk::<2>()? else {
            return None;
        };
        let len = u16::from_be_bytes(*rest.first_chunk()?) as usize;
        // A frame header: any but DHT, JPG and DAC, which are in between.
        if matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            let h = rest.get(3..5)?;
            let w = rest.get(5..7)?;
            return Some((
                u16::from_be_bytes([w[0], w[1]]),
                u16::from_be_bytes([h[0], h[1]]),
            ));
        }
        b = rest.get(len..)?;
    }
}

/// Builds the codec on the worker thread (so it can set up COM there first).
pub type CodecFactory = Box<dyn FnOnce() -> Option<Box<dyn CoverCodec>> + Send>;

/// What [`CoverCache::state`] knows about a cover at a size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverState {
    /// Never asked for (or dropped from the queue / evicted).
    Unknown,
    /// Being decoded.
    Pending,
    /// Decoded at this size.
    Ready,
    /// The file has no cover (or it could not be decoded).
    None,
}

/// What [`CoverCache::get`] returns.
#[derive(Debug, Clone, PartialEq)]
pub enum Cover {
    /// Decoded at this size (or, while that is pending, the nearest size
    /// already decoded — `exact` false). Draw it scaled.
    Ready {
        /// The pixels. The same `Rc` until evicted, so the UI can key its
        /// GPU bitmaps on the pointer.
        bitmap: Rc<Bitmap>,
        /// It is the requested bucket.
        exact: bool,
    },
    /// Being decoded: draw the placeholder; [`crate::app::AppEvent::CoverReady`]
    /// follows.
    Pending,
    /// No cover: draw the placeholder.
    None,
}

/// The size bucket for `px` device pixels.
pub fn bucket_for(px: u32) -> usize {
    BUCKETS
        .iter()
        .position(|&b| px <= b)
        .unwrap_or(BUCKETS.len() - 1)
}

fn fnv1a(s: &[u8], mut h: u64) -> u64 {
    for &c in s {
        h ^= u64::from(c);
        h = h.wrapping_mul(1_099_511_628_211);
    }
    h
}

/// The C++ cover cache's FNV "offset basis" — one digit short of the real
/// FNV-1a basis, kept so its thumbnail names (and files) are reused.
const FNV_BASIS: u64 = 1_469_598_103_934_665_603;

/// The disk thumbnail of `path` at bucket size `px` (the C++ app's name).
pub fn thumb_name(path: &str, size: u64, mtime: i64, px: u32) -> String {
    let tail = format!("|{size}|{mtime}");
    let h = fnv1a(tail.as_bytes(), fnv1a(path.as_bytes(), FNV_BASIS));
    format!("{h:016x}_{px}.jpg")
}

// ---------------------------------------------------------------------------
// Shared with the worker
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct Request {
    path: String,
    bucket: usize,
}

#[derive(Debug)]
struct Done {
    path: String,
    bucket: usize,
    /// `None` = no cover (or it could not be decoded).
    bitmap: Option<Bitmap>,
}

#[derive(Default)]
struct Queue {
    requests: VecDeque<Request>, // back = newest = next
    done: Vec<Done>,
    notified: bool,
    stop: bool,
}

struct Shared {
    q: Mutex<Queue>,
    cv: Condvar,
    notify: Box<dyn Fn() + Send + Sync>,
}

fn lock(m: &Mutex<Queue>) -> MutexGuard<'_, Queue> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    fn finish(&self, d: Done) {
        let notify = {
            let mut q = lock(&self.q);
            q.done.push(d);
            !std::mem::replace(&mut q.notified, true)
        };
        if notify {
            (self.notify)();
        }
    }
}

fn worker(shared: Arc<Shared>, factory: CodecFactory, thumb_dir: Option<String>) {
    let mut codec = std::panic::catch_unwind(std::panic::AssertUnwindSafe(factory))
        .ok()
        .flatten();
    loop {
        let req = {
            let mut q = lock(&shared.q);
            loop {
                if q.stop {
                    return;
                }
                if let Some(r) = q.requests.pop_back() {
                    break r;
                }
                q = shared.cv.wait(q).unwrap_or_else(|e| e.into_inner());
            }
        };
        let bitmap = match codec.as_mut() {
            Some(c) => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                load(c.as_mut(), &req, thumb_dir.as_deref())
            }))
            .ok()
            .flatten(),
            None => None,
        };
        shared.finish(Done {
            path: req.path,
            bucket: req.bucket,
            bitmap,
        });
    }
}

fn load(codec: &mut dyn CoverCodec, req: &Request, thumb_dir: Option<&str>) -> Option<Bitmap> {
    let px = BUCKETS[req.bucket];
    let thumb = thumb_dir.filter(|_| px <= MAX_DISK_PX).and_then(|dir| {
        let st = paths::file_stat(&req.path)?;
        Some(paths::join(
            dir,
            &thumb_name(&req.path, st.size, st.mtime, px),
        ))
    });
    if let Some(t) = &thumb {
        if let Ok(bytes) = paths::read_file(t, 4 << 20) {
            // (Up to 2.1.12 a wide cover had a wide thumbnail.)
            let square = jpeg_size(&bytes).is_none_or(|(w, h)| w == h);
            if let Some(b) = codec.decode(&bytes, px).filter(|_| square) {
                return Some(b);
            }
            let _ = std::fs::remove_file(t); // rebuilt below
        }
    }
    let cover = tags::read_cover(&req.path)?;
    let bmp = codec.decode(&cover.bytes, px)?;
    if let Some(t) = &thumb {
        let tmp = format!("{t}.tmp");
        if codec.write_thumbnail(&bmp, &tmp) {
            if std::fs::rename(&tmp, t).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }
    Some(bmp)
}

// ---------------------------------------------------------------------------
// UI-thread cache
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone)]
enum Slot {
    #[default]
    Unknown,
    Pending,
    Ready {
        bmp: Rc<Bitmap>,
        used: u64,
    },
}

#[derive(Debug, Default)]
struct Entry {
    slots: [Slot; BUCKETS.len()],
    none: bool,
    avg: Option<u32>,
}

#[derive(Debug, Default)]
struct Ui {
    entries: HashMap<String, Entry>,
    clock: u64,
    mem: usize,
}

impl Ui {
    fn evict(&mut self, budget: usize) {
        while self.mem > budget {
            let mut oldest: Option<(u64, &str, usize)> = None;
            for (p, e) in &self.entries {
                for (b, s) in e.slots.iter().enumerate() {
                    if let Slot::Ready { used, .. } = s {
                        if oldest.is_none_or(|o| *used < o.0) {
                            oldest = Some((*used, p.as_str(), b));
                        }
                    }
                }
            }
            let Some((_, p, b)) = oldest else {
                self.mem = 0;
                return;
            };
            let p = p.to_owned();
            if let Some(e) = self.entries.get_mut(&p) {
                if let Slot::Ready { bmp, .. } = std::mem::take(&mut e.slots[b]) {
                    self.mem = self.mem.saturating_sub(bmp.bgra.len());
                }
            }
        }
    }
}

/// The cover cache (UI thread). See the module docs.
pub struct CoverCache {
    ui: RefCell<Ui>,
    shared: Option<Arc<Shared>>,
    worker: Option<JoinHandle<()>>,
    budget: usize,
}

impl std::fmt::Debug for CoverCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoverCache")
            .field("entries", &self.ui.borrow().entries.len())
            .field("enabled", &self.shared.is_some())
            .finish()
    }
}

impl CoverCache {
    /// A cache that never has covers (no codec).
    pub fn disabled() -> CoverCache {
        CoverCache {
            ui: RefCell::new(Ui::default()),
            shared: None,
            worker: None,
            budget: MEMORY_BUDGET,
        }
    }

    /// Starts the worker. `factory` builds the codec on it; `thumb_dir`
    /// (created if missing) holds disk thumbnails (`None` = no disk cache);
    /// `notify` is called from the worker, at most once until
    /// [`on_decoded`](Self::on_decoded) runs, when results are waiting.
    pub fn new(
        factory: CodecFactory,
        thumb_dir: Option<String>,
        notify: Box<dyn Fn() + Send + Sync>,
    ) -> CoverCache {
        let thumb_dir = thumb_dir.filter(|d| paths::create_dirs(d).is_ok());
        let shared = Arc::new(Shared {
            q: Mutex::new(Queue::default()),
            cv: Condvar::new(),
            notify,
        });
        let s2 = Arc::clone(&shared);
        let worker = std::thread::Builder::new()
            .name("wp-covers".into())
            .spawn(move || worker(s2, factory, thumb_dir))
            .ok();
        CoverCache {
            ui: RefCell::new(Ui::default()),
            shared: worker.as_ref().map(|_| shared),
            worker,
            budget: MEMORY_BUDGET,
        }
    }

    /// Sets the memory budget in bytes (tests).
    pub fn set_budget(&mut self, bytes: usize) {
        self.budget = bytes;
    }

    /// The cover of the audio file `path` for drawing at `px` device pixels.
    /// A miss queues a decode (newest requests first) and returns the
    /// nearest size already decoded, or [`Cover::Pending`].
    pub fn get(&self, path: &str, px: u32) -> Cover {
        if path.is_empty() {
            return Cover::None;
        }
        let b = bucket_for(px);
        let mut ui = self.ui.borrow_mut();
        ui.clock += 1;
        let clock = ui.clock;
        let e = ui.entries.entry(path.to_owned()).or_default();
        if e.none {
            return Cover::None;
        }
        if let Slot::Ready { bmp, used } = &mut e.slots[b] {
            *used = clock;
            return Cover::Ready {
                bitmap: Rc::clone(bmp),
                exact: true,
            };
        }
        let Some(shared) = &self.shared else {
            return Cover::None;
        };
        let was_pending = matches!(e.slots[b], Slot::Pending);
        e.slots[b] = Slot::Pending;
        // Meanwhile: the nearest ready size, larger first.
        let near = (b + 1..BUCKETS.len())
            .chain((0..b).rev())
            .find_map(|k| match &mut e.slots[k] {
                Slot::Ready { bmp, used } => {
                    *used = clock;
                    Some(Rc::clone(bmp))
                }
                _ => None,
            });
        drop(ui);
        self.enqueue(shared, path, b, was_pending);
        match near {
            Some(bitmap) => Cover::Ready {
                bitmap,
                exact: false,
            },
            None => Cover::Pending,
        }
    }

    fn enqueue(&self, shared: &Shared, path: &str, b: usize, was_pending: bool) {
        let mut dropped = Vec::new();
        {
            let mut q = lock(&shared.q);
            if was_pending {
                // Already queued: move it to the front (it is on screen).
                if let Some(i) = q
                    .requests
                    .iter()
                    .position(|r| r.bucket == b && r.path == path)
                {
                    if let Some(r) = q.requests.remove(i) {
                        q.requests.push_back(r);
                    }
                    return;
                }
                // Being decoded right now, or decoded and waiting for
                // on_decoded(): nothing to do.
                return;
            }
            q.requests.push_back(Request {
                path: path.to_owned(),
                bucket: b,
            });
            while q.requests.len() > QUEUE_CAP {
                if let Some(r) = q.requests.pop_front() {
                    dropped.push(r);
                }
            }
        }
        shared.cv.notify_one();
        if !dropped.is_empty() {
            let mut ui = self.ui.borrow_mut();
            for r in dropped {
                if let Some(e) = ui.entries.get_mut(&r.path) {
                    if matches!(e.slots[r.bucket], Slot::Pending) {
                        e.slots[r.bucket] = Slot::Unknown;
                    }
                }
            }
        }
    }

    /// What is known about `path` at `px` (does not queue anything).
    pub fn state(&self, path: &str, px: u32) -> CoverState {
        let ui = self.ui.borrow();
        match ui.entries.get(path) {
            None => CoverState::Unknown,
            Some(e) if e.none => CoverState::None,
            Some(e) => match e.slots[bucket_for(px)] {
                Slot::Unknown => CoverState::Unknown,
                Slot::Pending => CoverState::Pending,
                Slot::Ready { .. } => CoverState::Ready,
            },
        }
    }

    /// Average colour (`0xRRGGBB`) of a decoded cover of `path` (any size),
    /// for tinting backgrounds; `None` until one is decoded.
    pub fn average_color(&self, path: &str) -> Option<u32> {
        self.ui.borrow().entries.get(path).and_then(|e| e.avg)
    }

    /// UI thread, when the worker's notify fired: moves results into the
    /// cache. Returns true if any cover became ready (or known to be absent).
    pub fn on_decoded(&self) -> bool {
        let Some(shared) = &self.shared else {
            return false;
        };
        let done = {
            let mut q = lock(&shared.q);
            q.notified = false;
            std::mem::take(&mut q.done)
        };
        let mut changed = false;
        let mut ui = self.ui.borrow_mut();
        for d in done {
            ui.clock += 1;
            let clock = ui.clock;
            let mut added = 0;
            {
                let e = ui.entries.entry(d.path).or_default();
                match d.bitmap {
                    Some(bmp) => {
                        // The average comes from the largest decoded size.
                        let bigger_ready = e.slots[d.bucket + 1..]
                            .iter()
                            .any(|s| matches!(s, Slot::Ready { .. }));
                        if e.avg.is_none() || !bigger_ready {
                            e.avg = bmp.average_color().or(e.avg);
                        }
                        added = bmp.bgra.len();
                        if let Slot::Ready { bmp: old, .. } = &e.slots[d.bucket] {
                            added = added.saturating_sub(old.bgra.len());
                        }
                        e.slots[d.bucket] = Slot::Ready {
                            bmp: Rc::new(bmp),
                            used: clock,
                        };
                    }
                    None => {
                        e.none = true;
                        e.slots = Default::default();
                    }
                }
            }
            ui.mem += added;
            changed = true;
        }
        let budget = self.budget;
        ui.evict(budget);
        changed
    }

    /// Forgets everything known about `path` (its file changed).
    pub fn invalidate(&self, path: &str) {
        let mut ui = self.ui.borrow_mut();
        if let Some(e) = ui.entries.remove(path) {
            let freed: usize = e
                .slots
                .iter()
                .map(|s| match s {
                    Slot::Ready { bmp, .. } => bmp.bgra.len(),
                    _ => 0,
                })
                .sum();
            ui.mem = ui.mem.saturating_sub(freed);
        }
    }

    /// Bytes of pixels held.
    pub fn memory(&self) -> usize {
        self.ui.borrow().mem
    }

    /// Stops and joins the worker (after the file it is decoding).
    /// Idempotent; also done on drop.
    pub fn shutdown(&mut self) {
        if let Some(s) = &self.shared {
            let mut q = lock(&s.q);
            q.stop = true;
            q.requests.clear();
        }
        if let Some(s) = &self.shared {
            s.cv.notify_all();
        }
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

impl Drop for CoverCache {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ---------------------------------------------------------------------------
// WIC codec (Windows)
// ---------------------------------------------------------------------------

/// The Windows Imaging Component codec: any format WIC reads (JPEG, PNG,
/// BMP, GIF, WebP with the codec installed), high-quality cubic downscale
/// (Fant on older systems), JPEG thumbnails at quality 0.9.
#[cfg(windows)]
pub mod wic_codec {
    use super::{Bitmap, CodecFactory, CoverCodec};
    use windows::core::{Interface, GUID, PCWSTR};
    use windows::Win32::Foundation::GENERIC_WRITE;
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_DISABLE_OLE1DDE,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
    };

    struct Wic {
        f: IWICImagingFactory,
    }

    /// A factory for [`super::CoverCache::new`]: enters the MTA and lowers
    /// the worker to background priority, then creates the WIC factory.
    pub fn factory() -> CodecFactory {
        Box::new(|| {
            // SAFETY: plain calls on the current (worker) thread.
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED | COINIT_DISABLE_OLE1DDE);
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
            }
            // SAFETY: COM is initialised on this thread.
            let f: IWICImagingFactory =
                unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                    .ok()?;
            Some(Box::new(Wic { f }) as Box<dyn CoverCodec>)
        })
    }

    impl Wic {
        fn scaled(
            &self,
            src: &IWICBitmapSource,
            box_px: u32,
        ) -> windows::core::Result<(IWICBitmapSource, u32, u32)> {
            let (mut sw, mut sh) = (0u32, 0u32);
            // SAFETY: out-parameters are live locals.
            unsafe { src.GetSize(&mut sw, &mut sh)? };
            if sw == 0 || sh == 0 {
                return Err(windows::core::Error::from_hresult(
                    windows::Win32::Foundation::E_FAIL,
                ));
            }
            let (x, y, side) = super::middle_square(sw, sh);
            let mut src = src.clone();
            if (sw, sh) != (side, side) {
                let part = WICRect {
                    X: x as i32,
                    Y: y as i32,
                    Width: side as i32,
                    Height: side as i32,
                };
                // SAFETY: COM calls on live interfaces.
                src = unsafe {
                    let clip = self.f.CreateBitmapClipper()?;
                    clip.Initialize(&src, &part)?;
                    clip.cast()?
                };
            }
            let (tw, th) = (side.min(box_px), side.min(box_px));
            if tw == side {
                return Ok((src, tw, th));
            }
            // SAFETY: COM calls on live interfaces.
            unsafe {
                let sc = self.f.CreateBitmapScaler()?;
                if sc
                    .Initialize(&src, tw, th, WICBitmapInterpolationModeHighQualityCubic)
                    .is_err()
                {
                    sc.Initialize(&src, tw, th, WICBitmapInterpolationModeFant)?;
                }
                Ok((sc.cast()?, tw, th))
            }
        }

        fn decode_inner(&self, bytes: &[u8], box_px: u32) -> windows::core::Result<Bitmap> {
            // SAFETY: COM calls on live interfaces; `bytes` outlives the
            // stream (everything is copied out before returning).
            unsafe {
                let stream = self.f.CreateStream()?;
                stream.InitializeFromMemory(bytes)?;
                let dec = self.f.CreateDecoderFromStream(
                    &stream,
                    std::ptr::null(),
                    WICDecodeMetadataCacheOnDemand,
                )?;
                let frame: IWICBitmapSource = dec.GetFrame(0)?.cast()?;
                let (src, w, h) = self.scaled(&frame, box_px)?;
                let conv = self.f.CreateFormatConverter()?;
                conv.Initialize(
                    &src,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeMedianCut,
                )?;
                let mut bgra = vec![0u8; (w * h * 4) as usize];
                conv.CopyPixels(std::ptr::null(), w * 4, &mut bgra)?;
                Ok(Bitmap { w, h, bgra })
            }
        }

        fn write_inner(&self, bmp: &Bitmap, file: &str) -> windows::core::Result<()> {
            let wide = wp_core::text::to_wide(file);
            // SAFETY: COM calls on live interfaces; `wide` and `bmp` outlive
            // the calls that read them.
            unsafe {
                let src = self.f.CreateBitmapFromMemory(
                    bmp.w,
                    bmp.h,
                    &GUID_WICPixelFormat32bppPBGRA,
                    bmp.w * 4,
                    &bmp.bgra,
                )?;
                // JPEG has no alpha: flatten to 24bpp BGR (covers are opaque).
                let conv = self.f.CreateFormatConverter()?;
                conv.Initialize(
                    &src,
                    &GUID_WICPixelFormat24bppBGR,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeMedianCut,
                )?;
                let stream = self.f.CreateStream()?;
                stream.InitializeFromFilename(PCWSTR(wide.as_ptr()), GENERIC_WRITE.0)?;
                let enc = self
                    .f
                    .CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())?;
                enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
                let mut frame = None;
                let mut props = None;
                enc.CreateNewFrame(&mut frame, &mut props)?;
                let frame = frame.ok_or_else(|| {
                    windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL)
                })?;
                frame.Initialize(props.as_ref())?;
                frame.SetSize(bmp.w, bmp.h)?;
                let mut fmt: GUID = GUID_WICPixelFormat24bppBGR;
                frame.SetPixelFormat(&mut fmt)?;
                frame.WriteSource(&conv, std::ptr::null())?;
                frame.Commit()?;
                enc.Commit()?;
            }
            Ok(())
        }
    }

    impl CoverCodec for Wic {
        fn decode(&mut self, bytes: &[u8], box_px: u32) -> Option<Bitmap> {
            self.decode_inner(bytes, box_px).ok()
        }

        fn write_thumbnail(&mut self, bmp: &Bitmap, file: &str) -> bool {
            self.write_inner(bmp, file).is_ok()
        }
    }
}

// ---------------------------------------------------------------------------
// Portable codec (everywhere else)
// ---------------------------------------------------------------------------

#[cfg(not(windows))]
#[path = "covers_soft.rs"]
pub mod soft_codec;

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// A codec for tests: "images" are `BM` + `WPFAKE <w> <h> <rrggbb>` padded
/// to 32 bytes (`BM` so that `tags::read_cover` accepts the file as a BMP);
/// thumbnails are written in the same format.
#[cfg(test)]
pub(crate) mod fake {
    use super::{Bitmap, CodecFactory, CoverCodec};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    pub fn image(w: u32, h: u32, rgb: u32) -> Vec<u8> {
        let mut v = format!("BMWPFAKE {w} {h} {rgb:06x} ").into_bytes();
        v.resize(32.max(v.len()), b' ');
        v
    }

    pub struct Fake {
        pub decodes: Arc<AtomicUsize>,
    }

    pub fn factory(decodes: Arc<AtomicUsize>) -> CodecFactory {
        Box::new(move || Some(Box::new(Fake { decodes }) as Box<dyn CoverCodec>))
    }

    impl CoverCodec for Fake {
        fn decode(&mut self, bytes: &[u8], box_px: u32) -> Option<Bitmap> {
            self.decodes.fetch_add(1, Ordering::SeqCst);
            let s = std::str::from_utf8(bytes).ok()?;
            let mut f = s.strip_prefix("BMWPFAKE ")?.split_whitespace();
            let w: u32 = f.next()?.parse().ok()?;
            let h: u32 = f.next()?.parse().ok()?;
            let rgb = u32::from_str_radix(f.next()?, 16).ok()?;
            let to = super::middle_square(w, h).2.min(box_px).max(1);
            let (w, h) = (to, to);
            let px = [
                (rgb & 0xff) as u8,
                (rgb >> 8 & 0xff) as u8,
                (rgb >> 16) as u8,
                255,
            ];
            Some(Bitmap {
                w,
                h,
                bgra: px
                    .iter()
                    .copied()
                    .cycle()
                    .take((w * h * 4) as usize)
                    .collect(),
            })
        }

        fn write_thumbnail(&mut self, bmp: &Bitmap, file: &str) -> bool {
            let rgb =
                u32::from(bmp.bgra[2]) << 16 | u32::from(bmp.bgra[1]) << 8 | u32::from(bmp.bgra[0]);
            std::fs::write(file, image(bmp.w, bmp.h, rgb)).is_ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testutil::TempDir;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    fn cache(thumbs: Option<String>) -> (CoverCache, mpsc::Receiver<()>, Arc<AtomicUsize>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let n = Arc::new(AtomicUsize::new(0));
        let c = CoverCache::new(
            fake::factory(Arc::clone(&n)),
            thumbs,
            Box::new(move || {
                let _ = tx.lock().unwrap().send(());
            }),
        );
        (c, rx, n)
    }

    fn wait(c: &CoverCache, rx: &mpsc::Receiver<()>) {
        rx.recv_timeout(Duration::from_secs(10)).expect("notify");
        assert!(c.on_decoded());
    }

    #[test]
    fn buckets_and_names() {
        assert_eq!(bucket_for(1), 0);
        assert_eq!(bucket_for(32), 0);
        assert_eq!(bucket_for(33), 1);
        assert_eq!(bucket_for(300), 4);
        assert_eq!(bucket_for(5000), 4);
        // Same scheme as the C++ cover cache.
        let n = thumb_name("C:\\Music\\a.mp3", 1234, 1_700_000_000, 128);
        assert!(n.ends_with("_128.jpg") && n.len() == 16 + 8);
        assert_ne!(n, thumb_name("C:\\Music\\a.mp3", 1235, 1_700_000_000, 128));
        // fnv1a with the C++ constant (see FNV_BASIS).
        assert_eq!(fnv1a(b"", FNV_BASIS), 1_469_598_103_934_665_603);
        assert_eq!(fnv1a(b"a", 0xcbf2_9ce4_8422_2325), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn decodes_folder_cover_and_writes_thumbnail() {
        let tmp = TempDir::new("covers_basic");
        let album = paths::join(&tmp.0, "album");
        paths::create_dirs(&album).unwrap();
        let song = paths::join(&album, "01.mp3");
        std::fs::write(&song, b"no tags").unwrap();
        std::fs::write(
            paths::join(&album, "cover.jpg"),
            fake::image(600, 600, 0x336699),
        )
        .unwrap();
        let thumbs = paths::join(&tmp.0, "covers");

        let (c, rx, n) = cache(Some(thumbs.clone()));
        assert_eq!(c.get(&song, 100), Cover::Pending);
        assert_eq!(c.state(&song, 100), CoverState::Pending);
        assert_eq!(c.get(&song, 100), Cover::Pending); // not queued twice
        wait(&c, &rx);
        let Cover::Ready {
            bitmap,
            exact: true,
        } = c.get(&song, 100)
        else {
            panic!("not ready");
        };
        assert_eq!((bitmap.w, bitmap.h), (128, 128));
        assert_eq!(&bitmap.bgra[..4], &[0x99, 0x66, 0x33, 255]);
        assert_eq!(c.average_color(&song), Some(0x336699));
        assert_eq!(c.memory(), 128 * 128 * 4);

        // While another size is pending, the nearest ready one is offered.
        match c.get(&song, 30) {
            Cover::Ready {
                bitmap,
                exact: false,
            } => assert_eq!(bitmap.w, 128),
            other => panic!("{other:?}"),
        }
        wait(&c, &rx);
        assert_eq!(c.state(&song, 30), CoverState::Ready);

        // A thumbnail was written; a new cache decodes it, not the cover.
        let st = paths::file_stat(&song).unwrap();
        let t = paths::join(&thumbs, &thumb_name(&song, st.size, st.mtime, 128));
        assert!(paths::is_file(&t));
        std::fs::remove_file(paths::join(&album, "cover.jpg")).unwrap();
        drop(c);
        let (c2, rx2, n2) = cache(Some(thumbs));
        assert_eq!(c2.get(&song, 128), Cover::Pending);
        wait(&c2, &rx2);
        assert!(matches!(
            c2.get(&song, 128),
            Cover::Ready { exact: true, .. }
        ));
        assert_eq!(n2.load(Ordering::SeqCst), 1);
        // 512 px is never written to disk: the cover is gone, so none.
        assert_eq!(
            c2.get(&song, 512),
            Cover::Ready {
                bitmap: match c2.get(&song, 128) {
                    Cover::Ready { bitmap, .. } => bitmap,
                    _ => unreachable!(),
                },
                exact: false
            }
        );
        wait(&c2, &rx2);
        assert_eq!(c2.state(&song, 512), CoverState::None);
        assert_eq!(c2.get(&song, 128), Cover::None);
        assert!(n.load(Ordering::SeqCst) >= 2);
    }

    #[test]
    fn no_cover_and_lru() {
        let tmp = TempDir::new("covers_lru");
        let (mut c, rx, _) = cache(None);
        let none = paths::join(&tmp.0, "bare.mp3");
        std::fs::write(&none, b"x").unwrap();
        assert_eq!(c.get(&none, 64), Cover::Pending);
        wait(&c, &rx);
        assert_eq!(c.get(&none, 64), Cover::None);
        assert_eq!(c.get("", 64), Cover::None);

        c.set_budget(2 * 64 * 64 * 4);
        let mut songs = Vec::new();
        for i in 0..3 {
            let d = paths::join(&tmp.0, &format!("a{i}"));
            paths::create_dirs(&d).unwrap();
            std::fs::write(paths::join(&d, "folder.png"), fake::image(64, 64, 0x10 * i)).unwrap();
            let s = paths::join(&d, "s.mp3");
            std::fs::write(&s, b"x").unwrap();
            assert_eq!(c.get(&s, 64), Cover::Pending);
            wait(&c, &rx);
            songs.push(s);
        }
        // The least recently used one was evicted.
        assert!(c.memory() <= 2 * 64 * 64 * 4);
        assert_eq!(c.state(&songs[0], 64), CoverState::Unknown);
        assert_eq!(c.state(&songs[2], 64), CoverState::Ready);
        c.invalidate(&songs[2]);
        assert_eq!(c.state(&songs[2], 64), CoverState::Unknown);
        c.shutdown();
        c.shutdown();
    }

    #[test]
    fn disabled_cache_has_nothing() {
        let c = CoverCache::disabled();
        assert_eq!(c.get("/x.mp3", 64), Cover::None);
        assert!(!c.on_decoded());
    }
}
