//! The tap for the bars: a small lock-free ring of the latest mono samples
//! the output callback rendered, and when they are heard.
//!
//! One writer (whoever owns the renderer: the output callback) and any
//! number of readers (the UI thread). Off by default; the writer then does
//! one relaxed load per callback. On, it does one relaxed store per sample
//! and a handful more per callback: no lock, no allocation, no waiting.
//!
//! # What is stored
//!
//! The mean of left and right, after the engine's fades and before volume
//! and mute. Rates from 72 kHz on are brought down to about 48 kHz by
//! averaging 2, 4, … frames: the bars end at 16 kHz, and this way the ring
//! covers the same time and the analysis costs the same at every rate.
//!
//! # Why a reader never gets a torn window
//!
//! Every sample is one atomic word, so a single one cannot be torn. A
//! window is a different matter: the writer may lap the reader. So the
//! writer announces what it is about to overwrite (`claim`) *before* the
//! samples and what is complete (`head`) *after* them:
//!
//! ```text
//! writer                               reader
//! claim.store(end, Relaxed)            head.load(Acquire)          (1)
//! fence(Release)                       samples.load(Relaxed) …
//! samples.store(Relaxed) …             fence(Acquire)
//! head.store(end, Release)             claim.load(Relaxed)         (2)
//! ```
//!
//! (1) pairs with the release store of `head`: every sample below the
//! `head` it returns is visible. If any load returned a sample that a later
//! callback stored, that store came after the writer's release fence and the
//! load before the reader's acquire fence, so the fences synchronise and (2)
//! sees at least that callback's `claim`. The window is good if its oldest
//! position is still within one ring length of `claim`; otherwise it is
//! read again.
//!
//! The timing ([`Anchor`]) goes through a seqlock with the same reasoning.

use std::sync::atomic::{fence, AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use crate::resample::OUT_CHANNELS;

/// Samples in the ring: 0.68 s at 48 kHz (128 KB, allocated the first time
/// the tap is turned on). It holds what the device has queued (0.1 s), the
/// delay of the device behind it (a Bluetooth headset: 0.2 s and more) and
/// the window being read.
const CAPACITY: usize = 1 << 15;
/// The oldest quarter is left alone, so that the writer does not lap a
/// reader that was interrupted for a moment.
const USABLE: i64 = (CAPACITY - CAPACITY / 4) as i64;
/// Until heard, when the backend does not say: half of the 100 ms that both
/// backends queue.
const DEFAULT_AHEAD: Duration = Duration::from_millis(50);
/// `Anchor::heard_ns` of an output without a clock (offline): what was
/// rendered last is what is heard.
const NO_CLOCK: u64 = u64::MAX;
const READ_ATTEMPTS: u32 = 4;

/// How many frames make one sample in the ring.
fn divisor(rate: u32) -> u32 {
    ((rate + 24_000) / 48_000).max(1)
}

/// The sample rate in the ring for an output running at `rate`.
pub(crate) fn tap_rate(rate: u32) -> f32 {
    rate as f32 / divisor(rate) as f32
}

fn nanos(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX / 4)
}

/// Ties a position in the ring to the time it is heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Anchor {
    /// The first sample of the latest callback…
    pos: u64,
    /// …and when it is heard, on the engine's clock (or [`NO_CLOCK`]).
    heard_ns: u64,
    /// Samples before this one belong to an earlier stream (before a
    /// pause, a device change, or the tap being off): silence now.
    from: u64,
    /// The output rate (0 = nothing written yet).
    rate: u32,
}

/// The shared part.
pub(crate) struct Tap {
    on: AtomicBool,
    /// `f32` bits.
    ring: OnceLock<Box<[AtomicU32]>>,
    /// Positions below this may have been overwritten or are being written.
    claim: AtomicU64,
    /// Positions below this are complete.
    head: AtomicU64,

    // The anchor's seqlock.
    seq: AtomicU32,
    pos: AtomicU64,
    heard_ns: AtomicU64,
    from: AtomicU64,
    rate: AtomicU32,
}

impl Tap {
    pub(crate) fn new() -> Self {
        Tap {
            on: AtomicBool::new(false),
            ring: OnceLock::new(),
            claim: AtomicU64::new(0),
            head: AtomicU64::new(0),
            seq: AtomicU32::new(0),
            pos: AtomicU64::new(0),
            heard_ns: AtomicU64::new(0),
            from: AtomicU64::new(0),
            rate: AtomicU32::new(0),
        }
    }

    pub(crate) fn set_on(&self, on: bool) {
        if on {
            self.ring
                .get_or_init(|| (0..CAPACITY).map(|_| AtomicU32::new(0)).collect());
        }
        self.on.store(on, Ordering::Relaxed);
    }

    #[inline]
    pub(crate) fn on(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    fn publish_anchor(&self, a: Anchor) {
        let s = self.seq.load(Ordering::Relaxed);
        self.seq.store(s.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        self.pos.store(a.pos, Ordering::Relaxed);
        self.heard_ns.store(a.heard_ns, Ordering::Relaxed);
        self.from.store(a.from, Ordering::Relaxed);
        self.rate.store(a.rate, Ordering::Relaxed);
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    fn anchor(&self) -> Option<Anchor> {
        for _ in 0..64 {
            let s = self.seq.load(Ordering::Acquire);
            if s & 1 == 0 {
                let a = Anchor {
                    pos: self.pos.load(Ordering::Relaxed),
                    heard_ns: self.heard_ns.load(Ordering::Relaxed),
                    from: self.from.load(Ordering::Relaxed),
                    rate: self.rate.load(Ordering::Relaxed),
                };
                fence(Ordering::Acquire);
                if self.seq.load(Ordering::Relaxed) == s {
                    return Some(a);
                }
            }
            std::hint::spin_loop();
        }
        None // the writer was interrupted halfway: this frame shows silence
    }

    /// Fills `out` with the samples around the one heard at `now_ns`:
    /// centred on it when the callback is that far ahead of the speakers,
    /// otherwise ending with the newest. True if they may be anything but
    /// silence. `rate` is the output rate now.
    pub(crate) fn read(&self, now_ns: u64, rate: u32, out: &mut [f32]) -> bool {
        self.window(now_ns, rate, out).unwrap_or_else(|| {
            out.fill(0.0);
            false
        })
    }

    /// `None`: silence.
    fn window(&self, now_ns: u64, rate: u32, out: &mut [f32]) -> Option<bool> {
        if !self.on() {
            return None;
        }
        let ring = self.ring.get()?;
        let len = out.len() as i64;
        for _ in 0..READ_ATTEMPTS {
            let a = self.anchor()?;
            if a.rate != rate || rate == 0 {
                return None; // nothing written at this rate yet
            }
            // Positions count samples since the engine started: i64 is
            // enough for longer than any computer lasts.
            let head = self.head.load(Ordering::Acquire) as i64;
            let end = if a.heard_ns == NO_CLOCK {
                head
            } else {
                let dt = (now_ns as i64).saturating_sub(a.heard_ns as i64);
                let heard = a.pos as i64 + (dt as f64 * 1e-9 * f64::from(tap_rate(rate))) as i64;
                // A callback a little late, or a device a little further
                // behind than it says: the newest samples stay. (Silence
                // let in from the right would be a hard edge in the middle
                // of the window, and that raises every bar.) Later than
                // that, the stream has ended or hangs.
                if heard > head + len / 2 {
                    return None;
                }
                (heard + len / 2).min(head)
            };
            let end = end.max(head - USABLE + len);
            let start = end - len;
            // What the ring has of the window.
            let first = start.max(a.from as i64).max(head - USABLE);
            let last = end.min(head);
            if first >= last {
                return None;
            }
            let (lead, rest) = out.split_at_mut((first - start) as usize);
            let (body, tail) = rest.split_at_mut((last - first) as usize);
            lead.fill(0.0);
            tail.fill(0.0);
            for (o, p) in body.iter_mut().zip(first as usize..) {
                *o = f32::from_bits(ring[p % CAPACITY].load(Ordering::Relaxed));
            }
            fence(Ordering::Acquire);
            let claim = self.claim.load(Ordering::Relaxed) as i64;
            if first >= claim - CAPACITY as i64 {
                return Some(true);
            }
        }
        None
    }
}

/// The writer's own state, in the renderer.
#[derive(Debug, Default)]
pub(crate) struct TapWriter {
    /// The previous callback of this stream wrote too.
    live: bool,
    /// Frames summed for the next sample.
    sum: f32,
    summed: u32,
    /// When the next frame is heard, if the backend said.
    next_heard: Option<u64>,
}

impl TapWriter {
    /// The stream ends, or the tap is off: what comes next does not follow
    /// on what is in the ring.
    #[inline]
    pub(crate) fn interrupt(&mut self) {
        self.live = false;
        self.next_heard = None;
    }

    /// The next frame rendered will be heard `ahead` from `now_ns`.
    pub(crate) fn set_ahead(&mut self, now_ns: u64, ahead: Duration) {
        self.next_heard = Some(now_ns.saturating_add(nanos(ahead)));
    }

    /// Appends a callback's stereo frames. `now_ns`: the time, or `None`
    /// for an output without a clock. Real-time safe.
    pub(crate) fn write(&mut self, tap: &Tap, out: &[f32], rate: u32, now_ns: Option<u64>) {
        let Some(ring) = tap.ring.get() else {
            return;
        };
        let div = divisor(rate) as usize;
        let head = tap.head.load(Ordering::Relaxed);
        let from = if self.live {
            tap.from.load(Ordering::Relaxed)
        } else {
            self.live = true;
            self.sum = 0.0;
            self.summed = 0;
            head
        };
        // Only the end of a callback longer than the ring matters (no
        // device asks for that much).
        let keep = CAPACITY / 2 * div * OUT_CHANNELS;
        let skipped = out.len().saturating_sub(keep);
        let kept = &out[skipped..];
        let span = |samples: usize| {
            (samples / OUT_CHANNELS) as u64 * 1_000_000_000 / u64::from(rate.max(1))
        };
        let heard_ns = match now_ns {
            None => NO_CLOCK,
            Some(now) => {
                let first = self
                    .next_heard
                    .unwrap_or_else(|| now.saturating_add(nanos(DEFAULT_AHEAD)));
                // A second render for the same device period follows on.
                if self.next_heard.is_some() {
                    self.next_heard = Some(first.saturating_add(span(out.len())));
                }
                first.saturating_add(span(skipped))
            }
        };

        let count = (self.summed as usize + kept.len() / OUT_CHANNELS) / div;
        let end = head + count as u64;
        tap.claim.store(end, Ordering::Relaxed);
        fence(Ordering::Release);
        let mut p = head as usize;
        if div == 1 {
            for f in kept.chunks_exact(OUT_CHANNELS) {
                let v = (f[0] + f[1]) * 0.5;
                ring[p % CAPACITY].store(v.to_bits(), Ordering::Relaxed);
                p += 1;
            }
        } else {
            let scale = 0.5 / div as f32;
            for f in kept.chunks_exact(OUT_CHANNELS) {
                self.sum += f[0] + f[1];
                self.summed += 1;
                if self.summed as usize == div {
                    ring[p % CAPACITY].store((self.sum * scale).to_bits(), Ordering::Relaxed);
                    p += 1;
                    self.sum = 0.0;
                    self.summed = 0;
                }
            }
        }
        debug_assert_eq!(p as u64, end);
        tap.head.store(end, Ordering::Release);
        tap.publish_anchor(Anchor {
            pos: head,
            heard_ns,
            from,
            rate,
        });
    }
}

#[cfg(test)]
#[path = "tap_tests.rs"]
mod tests;
