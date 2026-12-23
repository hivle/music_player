//! The playlist model: an ordered list of [`TrackInfo`] rows with stable ids,
//! editing (add, remove, drag-and-drop moves, sort, dedupe), tag and state
//! updates, a search filter, and the playing cursor with navigation in every
//! [`PlayMode`].
//!
//! Single-threaded by design (the UI thread owns every playlist); the only
//! shared state is the process-wide id counter.
//!
//! # Ids
//!
//! Every row gets an id when it enters a playlist, from one process-wide
//! counter, so ids are unique across all playlists of the session and never
//! 0. Rows keep their id through moves and sorts; [`Playlist::index_of`] is
//! O(1).
//!
//! # Navigation
//!
//! Missing and unplayable rows are skipped. [`Playlist::peek_next`] is pure
//! and returns exactly what [`Playlist::advance`]`(mode, false)` would.
//!
//! * `Sequential`: the next row; `None` at the end.
//! * `RepeatAll`: wraps around.
//! * `RepeatOne`: automatic advance repeats the current row; the user's
//!   next / previous move to the neighbours (wrapping).
//! * `Shuffle`: a stored permutation of all rows. Every playable row is
//!   played once per cycle; each new cycle is a fresh permutation that does
//!   not start with the row that ended the last one. Rows added mid-cycle are
//!   placed at random positions after the cursor (so they are played in this
//!   cycle), removed rows drop out, and picking a row by hand moves it next to
//!   the cursor, so nothing is lost or repeated. Sorting and moving rows does
//!   not disturb the cycle, and sequential play keeps it in step.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::hash::{BuildHasher, BuildHasherDefault, Hasher};
use std::ops::Index;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use crate::paths;
use crate::playlist_io::{extinf_seconds, windows_case_key, PlaylistEntry};
use crate::text;
use crate::track::{TagFields, TrackInfo, TrackState};

#[cfg(test)]
#[path = "playlist_tests.rs"]
mod tests;

const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;

/// The next row id; ids start at 1 (0 means "none" in [`TrackInfo::id`]).
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, AtomicOrdering::Relaxed)
}

// ---------------------------------------------------------------------------
// Public enums
// ---------------------------------------------------------------------------

/// How the player moves on when a track ends (or the user presses next).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlayMode {
    /// 顺序: in order, stop at the end.
    Sequential = 0,
    /// 列表循环: in order, wrapping around.
    RepeatAll = 1,
    /// 单曲循环: repeat the current track.
    RepeatOne = 2,
    /// 随机: shuffle.
    Shuffle = 3,
}

impl PlayMode {
    /// Every mode, in the order the play-mode button cycles through them.
    pub const ALL: [PlayMode; 4] = [
        PlayMode::Sequential,
        PlayMode::RepeatAll,
        PlayMode::RepeatOne,
        PlayMode::Shuffle,
    ];

    /// `"Sequential"`, `"RepeatAll"`, `"RepeatOne"` or `"Shuffle"`.
    pub fn name(self) -> &'static str {
        match self {
            PlayMode::Sequential => "Sequential",
            PlayMode::RepeatAll => "RepeatAll",
            PlayMode::RepeatOne => "RepeatOne",
            PlayMode::Shuffle => "Shuffle",
        }
    }

    /// The number stored in the `playback.mode` setting (0..=3).
    pub fn index(self) -> i32 {
        self as i32
    }

    /// The mode for a `playback.mode` setting value; `None` if out of range.
    pub fn from_index(index: i32) -> Option<PlayMode> {
        usize::try_from(index)
            .ok()
            .and_then(|i| PlayMode::ALL.get(i).copied())
    }

    /// The mode after this one on the play-mode button (Shuffle wraps to
    /// Sequential).
    pub fn next(self) -> PlayMode {
        PlayMode::ALL[(self as usize + 1) % PlayMode::ALL.len()]
    }
}

/// What [`Playlist::sort`] orders by. Text keys compare case-folded and
/// digit-aware ([`text::natural_compare`]); ties fall back as noted, then to
/// the path, then the CUE start, and equal rows keep their order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SortKey {
    /// Title (the file name when there is none), then album, track number.
    Title,
    /// Artist, then album, track number.
    Artist,
    /// Album, then track number.
    Album,
    /// Path, then CUE start.
    Path,
    /// Duration.
    Duration,
    /// Track number, then album.
    TrackNo,
    /// A random order (the `descending` flag is ignored).
    Random,
    /// The current order reversed (the `descending` flag is ignored).
    Reverse,
}

// ---------------------------------------------------------------------------
// Internals: random numbers, id table
// ---------------------------------------------------------------------------

/// splitmix64: tiny, fast, good enough for shuffling a playlist.
fn next_random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(GOLDEN);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Uniform enough in `[0, n)` for `n > 0` (modulo bias ~ n / 2^64).
fn random_below(state: &mut u64, n: usize) -> usize {
    (next_random(state) % n as u64) as usize
}

fn shuffle_slice<T>(v: &mut [T], rng: &mut u64) {
    for i in (2..=v.len()).rev() {
        v.swap(i - 1, random_below(rng, i));
    }
}

/// A seed that differs between playlists and between runs.
fn new_seed() -> u64 {
    static INSTANCES: AtomicU64 = AtomicU64::new(0);
    let instance = INSTANCES.fetch_add(1, AtomicOrdering::Relaxed);
    // RandomState carries per-process random keys.
    let mut seed = std::collections::hash_map::RandomState::new().hash_one(instance);
    if let Ok(t) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        seed ^= t.as_nanos() as u64;
    }
    next_random(&mut seed)
}

/// Hasher for row ids: they are already unique integers, so a multiply
/// (Fibonacci hashing) spreads them well and costs nothing.
#[derive(Default)]
struct IdHasher(u64);

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(8) ^ u64::from(b)).wrapping_mul(GOLDEN);
        }
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = n.wrapping_mul(GOLDEN);
    }
}

type IdMap = HashMap<u64, usize, BuildHasherDefault<IdHasher>>;

/// Read-only view used by the navigation helpers (borrows disjoint from the
/// shuffle state).
#[derive(Clone, Copy)]
struct Rows<'a> {
    items: &'a [TrackInfo],
    index: &'a IdMap,
}

impl Rows<'_> {
    fn playable_id(self, id: u64) -> bool {
        self.index
            .get(&id)
            .is_some_and(|&i| self.items[i].playable())
    }

    fn any_playable(self) -> bool {
        self.items.iter().any(TrackInfo::playable)
    }
}

/// Position of `id` in `order`, trying `hint` first. `None` for id 0.
fn find_in(order: &[u64], hint: usize, id: u64) -> Option<usize> {
    if id == 0 {
        return None;
    }
    if order.get(hint) == Some(&id) {
        return Some(hint);
    }
    order.iter().position(|&x| x == id)
}

/// A fresh random permutation of all ids whose first playable entry is not
/// `avoid` (unless nothing else is playable).
fn make_cycle(rows: Rows<'_>, rng: &mut u64, avoid: u64, out: &mut Vec<u64>) {
    out.clear();
    out.extend(rows.items.iter().map(|t| t.id));
    shuffle_slice(out, rng);
    if avoid == 0 {
        return;
    }
    let Some(f) = out.iter().position(|&id| rows.playable_id(id)) else {
        return;
    };
    if out[f] != avoid {
        return;
    }
    let span = out.len() - f - 1;
    if span == 0 {
        return;
    }
    let off = random_below(rng, span);
    for k in 0..span {
        let g = f + 1 + (off + k) % span;
        if rows.playable_id(out[g]) {
            out.swap(f, g);
            return;
        }
    }
}

struct ShuffleStep {
    id: u64,
    pos: usize,
    /// `fresh` holds the next cycle.
    new_cycle: bool,
}

/// The next id in shuffle mode. Deterministic given (order, current, rng),
/// which is what makes `peek_next` (on a copy of rng) agree with `advance`.
fn shuffle_step(
    rows: Rows<'_>,
    order: &[u64],
    hint: usize,
    current: u64,
    rng: &mut u64,
    fresh: &mut Vec<u64>,
) -> Option<ShuffleStep> {
    let start = find_in(order, hint, current).map_or(0, |p| p + 1);
    if let Some(k) = (start..order.len()).find(|&k| rows.playable_id(order[k])) {
        return Some(ShuffleStep {
            id: order[k],
            pos: k,
            new_cycle: false,
        });
    }
    if !rows.any_playable() {
        return None;
    }
    make_cycle(rows, rng, current, fresh);
    let k = fresh.iter().position(|&id| rows.playable_id(id))?;
    Some(ShuffleStep {
        id: fresh[k],
        pos: k,
        new_cycle: true,
    })
}

fn linear_next(
    items: &[TrackInfo],
    i: Option<usize>,
    current: u64,
    mode: PlayMode,
    user: bool,
) -> Option<u64> {
    if mode == PlayMode::RepeatOne && !user && i.is_some_and(|i| items[i].playable()) {
        return Some(current);
    }
    let from = i.map_or(0, |i| i + 1);
    if let Some(t) = items[from..].iter().find(|t| t.playable()) {
        return Some(t.id);
    }
    match i {
        Some(i) if mode != PlayMode::Sequential => {
            items[..=i].iter().find(|t| t.playable()).map(|t| t.id)
        }
        _ => None,
    }
}

/// Moves the id at `q` right behind the cursor `p` so that the rest of the
/// cycle is still played once; returns its new position.
fn place_in_cycle(order: &mut [u64], p: Option<usize>, q: usize) -> usize {
    match p {
        None => {
            order[..=q].rotate_right(1);
            0
        }
        Some(p) if q > p => {
            order[p + 1..=q].rotate_right(1);
            p + 1
        }
        Some(p) => {
            if q < p {
                order[q..=p].rotate_left(1);
            }
            p
        }
    }
}

/// Inserts `ids` at random positions after `cursor` (anywhere if `None`),
/// keeping the order of what is already there.
fn shuffle_insert(order: &mut Vec<u64>, cursor: Option<usize>, ids: &mut [u64], rng: &mut u64) {
    shuffle_slice(ids, rng);
    let begin = cursor.map_or(0, |c| c + 1);
    let (mut old_left, mut new_left) = (order.len() - begin, ids.len());
    if old_left == 0 {
        order.extend_from_slice(ids);
        return;
    }
    // Random interleave: uniform positions for the new ids, old order kept.
    let mut tail = Vec::with_capacity(old_left + new_left);
    let (mut a, mut b) = (begin, 0);
    while old_left + new_left > 0 {
        if random_below(rng, old_left + new_left) < new_left {
            tail.push(ids[b]);
            b += 1;
            new_left -= 1;
        } else {
            tail.push(order[a]);
            a += 1;
            old_left -= 1;
        }
    }
    order.truncate(begin);
    order.extend_from_slice(&tail);
}

fn release_slack<T>(v: &mut Vec<T>) {
    if v.capacity() > 256 && v.len() < v.capacity() / 4 {
        v.shrink_to_fit();
    }
}

/// Sorted, de-duplicated rows below `n`.
fn valid_rows(rows: &[usize], n: usize) -> Vec<usize> {
    let mut sel: Vec<usize> = rows.iter().copied().filter(|&r| r < n).collect();
    sel.sort_unstable();
    sel.dedup();
    sel
}

// ---------------------------------------------------------------------------
// Internals: keys
// ---------------------------------------------------------------------------

fn file_name_of(path: &str) -> &str {
    match path.rfind(['/', '\\']) {
        Some(i) => &path[i + 1..],
        None => path,
    }
}

fn stem_of(path: &str) -> &str {
    let name = file_name_of(path);
    match name.rfind('.') {
        Some(dot) if dot > 0 => &name[..dot],
        _ => name,
    }
}

/// True for an absolute path with no `.`, `..` or empty components, i.e.
/// what [`paths::absolute`] would return unchanged. Avoids normalising every
/// row when deduplicating large lists.
fn looks_normalized(p: &str) -> bool {
    let b = p.as_bytes();
    let (sep, start) = if cfg!(windows) {
        // "C:\..." or UNC "\\server\share\..."
        if p.contains('/') {
            return false;
        }
        if b.len() >= 4 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
            ('\\', 3)
        } else if b.len() >= 3 && b[0] == b'\\' && b[1] == b'\\' {
            ('\\', 2)
        } else {
            return false;
        }
    } else {
        if b.len() < 2 || b[0] != b'/' {
            return false;
        }
        ('/', 1)
    };
    p[start..]
        .split(sep)
        .all(|c| !c.is_empty() && c != "." && c != "..")
}

/// The key under which two rows are duplicates: the normalised path
/// (case-insensitive on Windows) plus, for CUE rows, the range at
/// millisecond resolution (so a sheet re-read from our own `#WP-CUE`
/// microseconds matches the original 1/75 s values).
fn dedupe_key(t: &TrackInfo) -> String {
    let mut k = if looks_normalized(&t.path) {
        t.path.clone()
    } else {
        let abs = paths::absolute(&t.path);
        if abs.is_empty() {
            t.path.clone()
        } else {
            abs
        }
    };
    if cfg!(windows) {
        k = windows_case_key(&k);
    }
    if t.cue {
        let _ = write!(
            k,
            "\0{},{}",
            (t.start * 1000.0).round() as i64,
            (t.end * 1000.0).round() as i64
        );
    }
    k
}

/// Appends bytes whose plain comparison orders exactly like
/// [`text::natural_compare`] on folded input (ASCII letters are lower-cased
/// here, so plain ASCII needs no [`text::fold_case`]): every run of digits
/// becomes `'0'`, its count of significant digits (one byte), then those
/// digits. `'0'` keeps the run's order relative to non-digits; equal-length
/// numbers then compare digit by digit, and leading zeros vanish
/// (`"01"` == `"1"`).
fn append_natural_key(out: &mut Vec<u8>, folded: &[u8]) {
    out.reserve(folded.len() + 4);
    let n = folded.len();
    let mut i = 0;
    while i < n {
        let c = folded[i];
        if !c.is_ascii_digit() {
            out.push(c.to_ascii_lowercase());
            i += 1;
            continue;
        }
        let mut j = i;
        while j < n && folded[j] == b'0' {
            j += 1;
        }
        let mut k = j;
        while k < n && folded[k].is_ascii_digit() {
            k += 1;
        }
        out.push(b'0');
        out.push((k - j).min(255) as u8);
        out.extend_from_slice(&folded[j..k]);
        i = k;
    }
}

/// Natural sort keys for every row, in one buffer.
struct SortKeys {
    buf: Vec<u8>,
    ends: Vec<usize>,
}

impl SortKeys {
    fn new<'a>(items: &'a [TrackInfo], field: impl Fn(&'a TrackInfo) -> &'a str) -> SortKeys {
        let mut keys = SortKeys {
            buf: Vec::with_capacity(items.len() * 24),
            ends: Vec::with_capacity(items.len()),
        };
        for t in items {
            let s = field(t);
            if s.is_ascii() {
                append_natural_key(&mut keys.buf, s.as_bytes());
            } else {
                append_natural_key(&mut keys.buf, text::fold_case(s).as_bytes());
            }
            keys.ends.push(keys.buf.len());
        }
        keys
    }

    fn get(&self, i: usize) -> &[u8] {
        let start = if i == 0 { 0 } else { self.ends[i - 1] };
        &self.buf[start..self.ends[i]]
    }

    fn cmp(&self, a: usize, b: usize) -> Ordering {
        self.get(a).cmp(self.get(b))
    }
}

/// `<` / `>` / otherwise equal, like the C++ comparator, but a total order:
/// NaN sorts as 0 (unknown), so `sort_by` never sees an inconsistent
/// comparison (it may panic on one) and stays stable for `-0.0` / `0.0`.
fn cmp_f64(a: f64, b: f64) -> Ordering {
    // `+ 0.0` turns -0.0 into +0.0.
    let norm = |v: f64| if v.is_nan() { 0.0 } else { v + 0.0 };
    norm(a).total_cmp(&norm(b))
}

// ---------------------------------------------------------------------------
// Playlist
// ---------------------------------------------------------------------------

/// An ordered list of tracks with a playing cursor. See the module docs.
#[derive(Debug)]
pub struct Playlist {
    /// Display name.
    pub name: String,
    /// Where the app persists this list (`.m3u8`); may be empty.
    pub file: String,
    items: Vec<TrackInfo>,
    /// id → row.
    index: IdMap,
    /// Permutation of all ids (the current shuffle cycle).
    shuffle_order: Vec<u64>,
    /// Hint: position of `current` in `shuffle_order`.
    shuffle_pos: usize,
    /// splitmix64 state.
    rng: u64,
    /// Playing row id, 0 = none.
    current: u64,
    version: u64,
    modified: bool,
}

impl Default for Playlist {
    fn default() -> Playlist {
        Playlist::new("")
    }
}

impl Index<usize> for Playlist {
    type Output = TrackInfo;

    /// The row at `row`. Panics if out of range, like slice indexing; use
    /// [`Playlist::get`] for a checked lookup.
    fn index(&self, row: usize) -> &TrackInfo {
        &self.items[row]
    }
}

impl Playlist {
    /// An empty playlist called `name`.
    pub fn new(name: impl Into<String>) -> Playlist {
        Playlist {
            name: name.into(),
            file: String::new(),
            items: Vec::new(),
            index: IdMap::default(),
            shuffle_order: Vec::new(),
            shuffle_pos: 0,
            rng: new_seed(),
            current: 0,
            version: 0,
            modified: false,
        }
    }

    /// All rows, in order.
    pub fn items(&self) -> &[TrackInfo] {
        &self.items
    }

    /// Number of rows.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// True if there are no rows.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The row at `row`, if in range.
    pub fn get(&self, row: usize) -> Option<&TrackInfo> {
        self.items.get(row)
    }

    /// The row with this id.
    pub fn find(&self, id: u64) -> Option<&TrackInfo> {
        self.index_of(id).map(|i| &self.items[i])
    }

    /// The row number of `id` (O(1)); `None` if absent or 0.
    pub fn index_of(&self, id: u64) -> Option<usize> {
        if id == 0 {
            return None;
        }
        self.index.get(&id).copied()
    }

    fn rows(&self) -> Rows<'_> {
        Rows {
            items: &self.items,
            index: &self.index,
        }
    }

    /// An edit: views refresh and the list needs saving.
    fn touch(&mut self) {
        self.version = self.version.wrapping_add(1);
        self.modified = true;
    }

    /// A change that views must show but a saved playlist file does not
    /// hold (row state, audio properties): the list does not need saving.
    fn touch_view(&mut self) {
        self.version = self.version.wrapping_add(1);
    }

    fn rebuild_index(&mut self) {
        let n = self.items.len();
        if n == 0 || self.index.capacity() > n.saturating_mul(4).max(64) {
            self.index = IdMap::default();
        } else {
            self.index.clear();
        }
        self.index.reserve(n);
        for (i, t) in self.items.iter().enumerate() {
            self.index.insert(t.id, i);
        }
    }

    /// Inserts playlist entries at row `at` (`None` or past the end:
    /// append). The title / artist / album / duration hints become the
    /// initial values (state `Unloaded`, see [`PlaylistEntry::to_track`]);
    /// each row gets a new id. Returns the row of the first inserted item,
    /// `None` if `entries` is empty.
    pub fn add(&mut self, entries: &[PlaylistEntry], at: Option<usize>) -> Option<usize> {
        let fresh = entries
            .iter()
            .map(|e| TrackInfo {
                id: next_id(),
                ..e.to_track()
            })
            .collect();
        self.insert_fresh(fresh, at)
    }

    /// Inserts copies of already-tagged tracks (from the library or another
    /// list) at row `at` (`None` or past the end: append), keeping all their
    /// fields and state; each row gets a new id. Returns the row of the first
    /// inserted item, `None` if `tracks` is empty.
    pub fn add_tracks(&mut self, tracks: &[TrackInfo], at: Option<usize>) -> Option<usize> {
        let fresh = tracks
            .iter()
            .map(|t| TrackInfo {
                id: next_id(),
                ..t.clone()
            })
            .collect();
        self.insert_fresh(fresh, at)
    }

    /// Inserts rows with fresh ids, updates the id table and the shuffle
    /// cycle.
    fn insert_fresh(&mut self, fresh: Vec<TrackInfo>, at: Option<usize>) -> Option<usize> {
        let count = fresh.len();
        if count == 0 {
            return None;
        }
        let pos = match at {
            Some(i) if i < self.items.len() => i,
            _ => self.items.len(),
        };
        if self.items.is_empty() {
            self.items = fresh;
        } else {
            self.items.splice(pos..pos, fresh);
        }
        let n = self.items.len();
        if pos + count == n {
            // Appends go straight into the id table.
            self.index.reserve(count);
            for (i, t) in self.items.iter().enumerate().skip(pos) {
                self.index.insert(t.id, i);
            }
        } else {
            self.rebuild_index();
        }
        // Keep the shuffle cycle covering every id: new ids land at random
        // positions after the cursor, so they are played in the current cycle.
        let mut ids: Vec<u64> = self.items[pos..pos + count].iter().map(|t| t.id).collect();
        let cursor = find_in(&self.shuffle_order, self.shuffle_pos, self.current);
        shuffle_insert(&mut self.shuffle_order, cursor, &mut ids, &mut self.rng);
        self.touch();
        Some(pos)
    }

    /// Removes the given rows (any order; duplicates and out-of-range rows
    /// are ignored).
    pub fn remove(&mut self, rows: &[usize]) {
        let sel = valid_rows(rows, self.items.len());
        if sel.is_empty() {
            return;
        }
        let (mut row, mut k) = (0, 0);
        self.items.retain(|_| {
            let drop = k < sel.len() && sel[k] == row;
            k += usize::from(drop);
            row += 1;
            !drop
        });
        release_slack(&mut self.items);
        self.rebuild_index();
        let index = &self.index;
        self.shuffle_order.retain(|id| index.contains_key(id));
        release_slack(&mut self.shuffle_order);
        self.touch();
    }

    /// Drag and drop: moves the given rows (any order, may be
    /// non-contiguous) so that they end up contiguous, keeping their relative
    /// order, before the row that was at `to` (`to >= len()`: at the end).
    /// Returns the new row of the first moved item; `None` if no valid row
    /// was given. Dropping a selection onto itself changes nothing.
    pub fn move_rows(&mut self, rows: &[usize], to: usize) -> Option<usize> {
        let n = self.items.len();
        let sel = valid_rows(rows, n);
        if sel.is_empty() {
            return None;
        }
        let t = to.min(n);
        let dest = t - sel.partition_point(|&r| r < t); // unselected rows before `to`
        if sel.iter().enumerate().all(|(j, &r)| r == dest + j) {
            return Some(dest);
        }
        let mut old = std::mem::take(&mut self.items);
        let mut out = Vec::with_capacity(n);
        let mut si = 0;
        for (r, item) in old.iter_mut().enumerate().take(t) {
            if si < sel.len() && sel[si] == r {
                si += 1;
            } else {
                out.push(std::mem::take(item));
            }
        }
        for &s in &sel {
            out.push(std::mem::take(&mut old[s]));
        }
        for (r, item) in old.iter_mut().enumerate().skip(t) {
            if si < sel.len() && sel[si] == r {
                si += 1;
            } else {
                out.push(std::mem::take(item));
            }
        }
        self.items = out;
        self.rebuild_index();
        self.touch();
        Some(dest)
    }

    /// Sorts the rows (see [`SortKey`]). The sort is stable in both
    /// directions. Sorting an already sorted list is not a change.
    pub fn sort(&mut self, key: SortKey, descending: bool) {
        let n = self.items.len();
        if n < 2 {
            return;
        }
        match key {
            SortKey::Reverse => self.items.reverse(),
            SortKey::Random => shuffle_slice(&mut self.items, &mut self.rng),
            _ => {
                let order = self.sorted_order(key, descending);
                if order.iter().enumerate().all(|(i, &o)| i == o) {
                    return;
                }
                let mut old = std::mem::take(&mut self.items);
                self.items = order.iter().map(|&i| std::mem::take(&mut old[i])).collect();
            }
        }
        self.rebuild_index();
        self.touch();
    }

    /// Row order for a key sort. Each text key is folded and turned into a
    /// natural sort key once, so the comparisons are plain byte compares.
    fn sorted_order(&self, key: SortKey, descending: bool) -> Vec<usize> {
        fn title_of(t: &TrackInfo) -> &str {
            if t.title.is_empty() {
                stem_of(&t.path)
            } else {
                &t.title
            }
        }
        let items = &self.items[..];
        let none = || SortKeys {
            buf: Vec::new(),
            ends: Vec::new(),
        };
        let (primary, secondary) = match key {
            SortKey::Title => (
                SortKeys::new(items, title_of),
                SortKeys::new(items, |t| &t.album),
            ),
            SortKey::Artist => (
                SortKeys::new(items, |t| &t.artist),
                SortKeys::new(items, |t| &t.album),
            ),
            SortKey::Album | SortKey::TrackNo => (none(), SortKeys::new(items, |t| &t.album)),
            _ => (none(), none()),
        };
        let path = SortKeys::new(items, |t| &t.path); // final tie-breaker for every key

        let by_path = |a: usize, b: usize| {
            path.cmp(a, b)
                .then_with(|| cmp_f64(items[a].start, items[b].start))
        };
        let by_album = |a: usize, b: usize| {
            secondary
                .cmp(a, b)
                .then(items[a].track_no.cmp(&items[b].track_no))
                .then_with(|| by_path(a, b))
        };
        let compare = |a: usize, b: usize| match key {
            SortKey::Title | SortKey::Artist => primary.cmp(a, b).then_with(|| by_album(a, b)),
            SortKey::Album => by_album(a, b),
            SortKey::Path => by_path(a, b),
            SortKey::Duration => {
                cmp_f64(items[a].duration, items[b].duration).then_with(|| by_path(a, b))
            }
            SortKey::TrackNo => items[a]
                .track_no
                .cmp(&items[b].track_no)
                .then_with(|| secondary.cmp(a, b))
                .then_with(|| by_path(a, b)),
            SortKey::Random | SortKey::Reverse => Ordering::Equal,
        };
        let mut order: Vec<usize> = (0..items.len()).collect();
        if descending {
            order.sort_by(|&a, &b| compare(b, a));
        } else {
            order.sort_by(|&a, &b| compare(a, b));
        }
        order
    }

    /// Removes every row (the cursor id is kept).
    pub fn clear(&mut self) {
        if self.items.is_empty() {
            return;
        }
        self.items = Vec::new();
        self.shuffle_order = Vec::new();
        self.shuffle_pos = 0;
        self.rebuild_index();
        self.touch();
    }

    /// Removes the rows whose state is `Missing` or `Unplayable`; returns how
    /// many were removed.
    pub fn remove_missing(&mut self) -> usize {
        let rows: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.playable())
            .map(|(i, _)| i)
            .collect();
        self.remove(&rows);
        rows.len()
    }

    /// Removes rows that repeat an earlier row: same file (after
    /// normalisation; case-insensitive on Windows) and, for CUE rows, the
    /// same range at millisecond resolution. Keeps the first; returns how
    /// many were removed.
    pub fn remove_duplicates(&mut self) -> usize {
        let mut seen = HashSet::with_capacity(self.items.len());
        let rows: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, t)| !seen.insert(dedupe_key(t)))
            .map(|(i, _)| i)
            .collect();
        self.remove(&rows);
        rows.len()
    }

    /// Applies tags read from the row's file. Empty / zero fields keep what
    /// the row has (playlist hints). CUE sub-tracks keep their sheet's title,
    /// artist, album, track number and range length; they take the album
    /// artist, year, disc and audio properties, and the last track of a sheet
    /// (no end) takes the file's duration minus its start. Readable tags mean
    /// the file exists: `Unloaded` and `Missing` become `Loaded`
    /// (`Unplayable` stays). Unknown ids are ignored.
    ///
    /// Any change bumps [`version`](Playlist::version). The list becomes
    /// [`is_modified`](Playlist::is_modified) only if something a saved
    /// playlist holds changed (title, artist, album, the duration in whole
    /// seconds), so reading the tags of a list just loaded from its file
    /// does not make it need saving again.
    pub fn apply_tags(&mut self, id: u64, tags: &TagFields) {
        let Some(i) = self.index_of(id) else {
            return;
        };
        let t = &mut self.items[i];
        fn take_str(dst: &mut String, src: &str) -> bool {
            let differs = !src.is_empty() && dst != src;
            if differs {
                src.clone_into(dst);
            }
            differs
        }
        // What a playlist file holds: these three and the duration.
        let mut saved_changed = false;
        if !t.cue {
            saved_changed |= take_str(&mut t.title, &tags.title);
            saved_changed |= take_str(&mut t.artist, &tags.artist);
            saved_changed |= take_str(&mut t.album, &tags.album);
        }
        // Album fields: a CUE sheet has no album artist / year / disc of its
        // own, so sub-tracks take them from the audio file too.
        let mut changed = take_str(&mut t.album_artist, &tags.album_artist);
        let mut take_int = |dst: &mut i32, src: i32| {
            if src > 0 && *dst != src {
                *dst = src;
                changed = true;
            }
        };
        if !t.cue {
            take_int(&mut t.track_no, tags.track_no);
        }
        take_int(&mut t.year, tags.year);
        take_int(&mut t.disc_no, tags.disc_no);
        take_int(&mut t.bitrate, tags.bitrate);
        take_int(&mut t.sample_rate, tags.sample_rate);
        take_int(&mut t.channels, tags.channels);
        let seconds = if !t.cue {
            Some(tags.duration)
        } else if t.end <= 0.0 {
            Some(tags.duration - t.start) // last track of the sheet
        } else {
            None
        };
        if let Some(s) = seconds {
            if s > 0.0 && s.is_finite() && t.duration != s {
                saved_changed |= extinf_seconds(t.duration) != extinf_seconds(s);
                t.duration = s;
                changed = true;
            }
        }
        if t.state != TrackState::Unplayable && t.state != TrackState::Loaded {
            t.state = TrackState::Loaded;
            changed = true;
        }
        if saved_changed {
            self.touch();
        } else if changed {
            self.touch_view();
        }
    }

    /// Records that reading the row's tags failed: an `Unloaded` row becomes
    /// `Loaded` (so it is not queued again) with its hints unchanged; other
    /// states are kept. Unknown ids are ignored.
    pub fn mark_tags_failed(&mut self, id: u64) {
        if self
            .find(id)
            .is_some_and(|t| t.state == TrackState::Unloaded)
        {
            self.set_state(id, TrackState::Loaded);
        }
    }

    /// Sets a row's state (e.g. `Unplayable` when the engine fails to open
    /// it). Unknown ids are ignored; setting the same state is not a change.
    /// A new state bumps [`version`](Playlist::version); it is not saved in
    /// playlist files, so the list does not become
    /// [`is_modified`](Playlist::is_modified).
    pub fn set_state(&mut self, id: u64, state: TrackState) {
        let Some(i) = self.index_of(id) else {
            return;
        };
        if self.items[i].state != state {
            self.items[i].state = state;
            self.touch_view();
        }
    }

    /// The playing row's id, if any. It may name a row that has since been
    /// removed; navigation then starts from the beginning.
    pub fn current(&self) -> Option<u64> {
        (self.current != 0).then_some(self.current)
    }

    /// The ids of all rows in the order of the current shuffle cycle: what
    /// was played in it, the current row, what is still to come.
    pub fn shuffled(&self) -> &[u64] {
        &self.shuffle_order
    }

    /// Moves the cursor (`None` or 0: no current row). Picking a row by hand
    /// in shuffle mode keeps the rest of the cycle intact. Not an edit.
    pub fn set_current(&mut self, id: Option<u64>) {
        let id = id.unwrap_or(0);
        if id != 0 && id != self.current {
            if let Some(q) = find_in(&self.shuffle_order, usize::MAX, id) {
                let p = find_in(&self.shuffle_order, self.shuffle_pos, self.current);
                self.shuffle_pos = place_in_cycle(&mut self.shuffle_order, p, q);
            }
        }
        self.current = id;
    }

    /// The row [`advance`](Playlist::advance)`(mode, false)` would move to,
    /// without moving. `None` if nothing is playable (or `Sequential` is at
    /// the end).
    pub fn peek_next(&self, mode: PlayMode) -> Option<u64> {
        if mode == PlayMode::Shuffle {
            let mut rng = self.rng;
            let mut fresh = Vec::new();
            return shuffle_step(
                self.rows(),
                &self.shuffle_order,
                self.shuffle_pos,
                self.current,
                &mut rng,
                &mut fresh,
            )
            .map(|s| s.id);
        }
        linear_next(
            &self.items,
            self.index_of(self.current),
            self.current,
            mode,
            false,
        )
    }

    /// Moves the cursor to the next row for `mode` and returns its id; `None`
    /// (cursor unchanged) if there is none. `user_initiated` is the user's
    /// "next" (matters for `RepeatOne`). Not an edit.
    pub fn advance(&mut self, mode: PlayMode, user_initiated: bool) -> Option<u64> {
        if mode == PlayMode::Shuffle {
            let mut fresh = Vec::new();
            let rows = Rows {
                items: &self.items,
                index: &self.index,
            };
            let s = shuffle_step(
                rows,
                &self.shuffle_order,
                self.shuffle_pos,
                self.current,
                &mut self.rng,
                &mut fresh,
            )?;
            if s.new_cycle {
                self.shuffle_order = fresh;
            }
            self.current = s.id;
            self.shuffle_pos = s.pos;
            return Some(s.id);
        }
        let id = linear_next(
            &self.items,
            self.index_of(self.current),
            self.current,
            mode,
            user_initiated,
        )?;
        // Also keeps the shuffle cycle in step with what was played.
        self.set_current(Some(id));
        Some(id)
    }

    /// Moves the cursor back (the user's "previous") and returns the new id;
    /// `None` (cursor unchanged) if there is none. Sequential does not wrap;
    /// the other linear modes do; Shuffle walks back through the cycle and
    /// wraps to its end.
    pub fn previous(&mut self, mode: PlayMode) -> Option<u64> {
        if mode == PlayMode::Shuffle {
            let rows = self.rows();
            let order = &self.shuffle_order;
            let found = match find_in(order, self.shuffle_pos, self.current) {
                None => order.iter().position(|&id| rows.playable_id(id)),
                Some(p) => (0..p)
                    .rev()
                    .chain((p..order.len()).rev()) // wrap (ends at the current one)
                    .find(|&k| rows.playable_id(order[k])),
            }?;
            self.current = order[found];
            self.shuffle_pos = found;
            return Some(self.current);
        }
        let items = &self.items;
        let id = match self.index_of(self.current) {
            None => items.iter().find(|t| t.playable()),
            Some(i) => {
                let back = items[..i].iter().rev().find(|t| t.playable());
                if back.is_none() && mode != PlayMode::Sequential {
                    items[i..].iter().rev().find(|t| t.playable())
                } else {
                    back
                }
            }
        }
        .map(|t| t.id)?;
        self.set_current(Some(id));
        Some(id)
    }

    /// Starts a new shuffle cycle; the playing row opens it, so it is not
    /// played again before every other row has been.
    pub fn reshuffle(&mut self) {
        let mut fresh = Vec::new();
        let rows = Rows {
            items: &self.items,
            index: &self.index,
        };
        make_cycle(rows, &mut self.rng, 0, &mut fresh);
        if let Some(q) = find_in(&fresh, usize::MAX, self.current) {
            fresh[..=q].rotate_right(1);
        }
        self.shuffle_order = fresh;
        self.shuffle_pos = 0;
    }

    /// Rows matching a search query, in order. The query is case-folded
    /// ([`text::fold_case`]: case, fullwidth forms, kana) and split at
    /// whitespace (the ideographic space included); every term must occur in
    /// the row's title, artist, album or file name (folders are not
    /// searched). An empty query matches every row.
    pub fn filter(&self, query: &str) -> Vec<usize> {
        let q = text::fold_case(query);
        let terms: Vec<&str> = q
            .split([' ', '\t', '\r', '\n'])
            .filter(|t| !t.is_empty())
            .collect();
        if terms.is_empty() {
            return (0..self.items.len()).collect();
        }
        // One haystack per row, fields separated by '\n' (never part of a
        // term). ASCII rows are lower-cased in place without allocating.
        let mut out = Vec::new();
        let mut buf = String::new();
        for (i, t) in self.items.iter().enumerate() {
            buf.clear();
            let name = file_name_of(&t.path);
            for (k, field) in [t.title.as_str(), &t.artist, &t.album, name]
                .into_iter()
                .enumerate()
            {
                if k > 0 {
                    buf.push('\n');
                }
                buf.push_str(field);
            }
            let folded;
            let hay: &str = if buf.is_ascii() {
                buf.make_ascii_lowercase();
                &buf
            } else {
                folded = text::fold_case(&buf);
                &folded
            };
            if terms.iter().all(|term| hay.contains(term)) {
                out.push(i);
            }
        }
        out
    }

    /// Sum of the known durations, in seconds.
    pub fn total_duration(&self) -> f64 {
        self.items
            .iter()
            .map(|t| t.duration)
            .filter(|&d| d > 0.0)
            .sum()
    }

    /// A counter that changes on every edit (not on navigation), for views
    /// that cache derived data.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// True if the list needs saving: since
    /// [`clear_modified`](Playlist::clear_modified) its rows, their order or
    /// something a saved playlist holds about a row (title, artist, album,
    /// the duration in whole seconds) changed. Row states and the other tag
    /// fields are not saved and do not count.
    pub fn is_modified(&self) -> bool {
        self.modified
    }

    /// Marks the list as saved.
    pub fn clear_modified(&mut self) {
        self.modified = false;
    }
}
