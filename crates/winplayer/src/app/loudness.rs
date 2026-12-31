//! "Same loudness for every song": measures songs in the background and
//! keeps what was found, so that the engine can play each with a gain of its
//! own ([`wp_audio::loudness`] has the measuring and the arithmetic).
//!
//! ```text
//! App ── playing(current, next ones) ──► worker thread "wp-loudness"
//!     ── library(songs) ───────────────►   │ measures, one song at a time
//!                                          ▼
//! engine ── gain(track) ──────────────► known songs ──► loudness.txt
//!   ▲────── "a gain changed" ◄─────────────┘
//! ```
//!
//! * **Order.** The song playing, then the ones after it, then, once each,
//!   the rest of the library. The first two are measured as fast as it goes
//!   (a fraction of a second for most files); from then on the thread rests
//!   as long as it works. Something more urgent interrupts what it does.
//! * **Before a song is known** it plays [`UNKNOWN_DB`] quieter, as most
//!   modern songs turn out to need it, and glides to its gain when the
//!   measurement arrives. Nothing waits for a measurement: not the start of
//!   a song, and not the end of the app.
//! * **An album** played in its own order has one gain for all its songs
//!   ([`albums`] finds them in the queue): it often runs on from one to the
//!   next, and its quiet songs are meant to be quiet. Until all of them are
//!   measured, those that are speak for it.
//! * **A song is known** by its path, size, modification time and, in a CUE
//!   sheet, its place in the file. The worker looks at the file of every song
//!   that comes up to play, and the library scan tells of the others, so a
//!   changed file is measured again.
//! * **Switched off**, the thread sleeps and every gain is exactly 1.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use wp_audio::decoder::DecodeError;
use wp_audio::engine::{EngineTrack, GainSignal};
use wp_audio::loudness::{db_to_gain, measure, Loudness, MeasureError};
use wp_core::library::Library;
use wp_core::track::TrackInfo;
use wp_core::{paths, text};

/// The file in the data directory with the measurements.
pub const FILE_NAME: &str = "loudness.txt";
/// The first line of it. Another one is not read, and replaced.
const HEADER: &str = "WinPlayer loudness 1";
/// More is not read (a line has about 100 bytes).
const READ_LIMIT: u64 = 64 << 20;
/// The gain of a song that was not measured yet, in dB.
pub const UNKNOWN_DB: f32 = -6.0;
/// How many songs after the current one are measured ahead.
pub const AHEAD: usize = 8;
/// A longer run of songs is no album, but a collection or an audio book.
const MAX_ALBUM: usize = 200;
/// Songs at the head of the list measured without rests: the one playing
/// and the next.
const URGENT: usize = 2;
/// Measurements are written this often while there are new ones (and when
/// the app exits).
const SAVE_EVERY: Duration = Duration::from_secs(300);
/// The worker rests after this much work, for as long, but no longer than
/// [`MAX_REST`] at a time.
const MIN_WORK: Duration = Duration::from_millis(20);
const MAX_REST: Duration = Duration::from_secs(1);

/// What is measured: a file, or a part of one (in milliseconds; 0 = to the
/// end), as in a CUE sheet.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Song {
    path: String,
    start: u64,
    end: u64,
}

impl Song {
    fn new(path: &str, start: f64, end: f64) -> Song {
        // (Negative and NaN: 0.)
        let ms = |secs: f64| (secs * 1000.0).round() as u64;
        Song {
            path: path.to_owned(),
            start: ms(start),
            end: ms(end),
        }
    }

    /// The song of a list.
    pub fn of(t: &TrackInfo) -> Song {
        if t.cue {
            Song::new(&t.path, t.start, t.end)
        } else {
            Song::new(&t.path, 0.0, 0.0)
        }
    }

    fn measure(&self, go_on: &mut dyn FnMut() -> bool) -> Result<Loudness, MeasureError> {
        let secs = |ms: u64| ms as f64 / 1000.0;
        measure(
            Path::new(&self.path),
            secs(self.start),
            secs(self.end),
            go_on,
        )
    }
}

/// The songs of an album that play one after the other, with their lengths in
/// seconds.
pub type Album = Arc<[(Song, f64)]>;

/// `b`, playing right after `a`, goes on with the same album: a later track
/// of it. (Without track numbers: the next one by name, of the same artist.)
fn goes_on(lib: &Library, a: &TrackInfo, b: &TrackInfo) -> bool {
    if a.album.trim().is_empty() || b.album.trim().is_empty() {
        return false;
    }
    let place = |t: &TrackInfo| (t.disc_no.max(1), t.track_no);
    let later = if a.track_no > 0 && b.track_no > 0 {
        place(a) < place(b)
    } else {
        a.track_no <= 0
            && b.track_no <= 0
            && text::fold_case(&a.artist) == text::fold_case(&b.artist)
            && text::natural_compare(&a.path, &b.path).is_lt()
    };
    later && lib.same_album(a, b)
}

/// The albums that the songs at `places` play in, of a queue of `len` songs
/// in the order they play. A song alone is in none.
pub fn albums<'a>(
    lib: &Library,
    len: usize,
    song: impl Fn(usize) -> &'a TrackInfo,
    places: impl Iterator<Item = usize>,
) -> Vec<Album> {
    let mut found: Vec<(std::ops::Range<usize>, Option<Album>)> = Vec::new();
    for at in places.filter(|&at| at < len) {
        if found.iter().any(|(r, _)| r.contains(&at)) {
            continue;
        }
        let (mut from, mut to) = (at, at + 1);
        while from > 0 && to - from <= MAX_ALBUM && goes_on(lib, song(from - 1), song(from)) {
            from -= 1;
        }
        while to < len && to - from <= MAX_ALBUM && goes_on(lib, song(to - 1), song(to)) {
            to += 1;
        }
        let album = (2..=MAX_ALBUM).contains(&(to - from)).then(|| {
            let songs = (from..to).map(|i| (Song::of(song(i)), song(i).duration));
            songs.collect::<Album>()
        });
        found.push((from..to, album));
    }
    found.into_iter().filter_map(|(_, album)| album).collect()
}

/// A measurement and the state of the file it was made of.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Known {
    size: u64,
    mtime: i64,
    loudness: Loudness,
}

#[derive(Default)]
struct State {
    on: bool,
    stop: bool,
    /// Shared with whoever writes it to the file, so that nobody waits for
    /// that with the state locked.
    known: Arc<HashMap<Song, Known>>,
    /// Differs from the file; when that was last written (or the start).
    dirty: bool,
    saved: Option<Instant>,

    /// The current song and those after it, then the others of their albums.
    playing: Vec<Song>,
    /// The entry of the queue the first of them is.
    entry: u64,
    /// The albums that some of them play in.
    albums: HashMap<Song, Album>,
    /// Those of them whose file was looked at since they came into the list.
    checked: HashSet<Song>,
    /// The ones still to look at.
    urgent: VecDeque<Song>,
    /// Songs of the library nobody has measured.
    rest: VecDeque<Song>,
    /// Known songs that are not in the library (any more).
    strays: Vec<Song>,
    folders: Vec<String>,

    /// Being measured, for `playing` or for `rest`.
    busy: Option<Song>,
    /// ...without rests.
    hurry: bool,
    /// ...but something else is more urgent.
    interrupt: bool,

    /// Tests: what was measured, in this order.
    #[cfg(test)]
    log: Vec<Song>,
}

impl State {
    /// How a song is played, when this is on.
    fn gain(&self, song: &Song) -> f32 {
        let own = self.known.get(song).map(|k| k.loudness);
        let Some(album) = self.albums.get(song) else {
            return own.map_or(db_to_gain(UNKNOWN_DB), |l| l.gain());
        };
        let known: Vec<(Loudness, f64)> = album
            .iter()
            .filter_map(|(s, secs)| Some((self.known.get(s)?.loudness, *secs)))
            .collect();
        if known.is_empty() {
            return db_to_gain(UNKNOWN_DB);
        }
        let gain = Loudness::together(&known).gain();
        // Its own peak is not known: no louder than any unknown song.
        if own.is_none() {
            return gain.min(db_to_gain(UNKNOWN_DB));
        }
        gain
    }
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    /// The file. Held while it is written.
    file: Mutex<String>,
    engine: OnceLock<GainSignal>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The measurements and the thread that makes them. See the module docs.
pub struct LoudnessKeeper {
    shared: Arc<Shared>,
    started: std::cell::Cell<bool>,
}

impl LoudnessKeeper {
    /// Reads what is known from `file`. No thread runs until there is work.
    pub fn load(file: String, on: bool) -> LoudnessKeeper {
        let known = paths::read_file(&file, READ_LIMIT)
            .map(|data| parse(&data))
            .unwrap_or_default();
        LoudnessKeeper {
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    on,
                    known: Arc::new(known),
                    saved: Some(Instant::now()),
                    ..State::default()
                }),
                wake: Condvar::new(),
                file: Mutex::new(file),
                engine: OnceLock::new(),
            }),
            started: std::cell::Cell::new(false),
        }
    }

    /// What the engine asks for the gain of a track
    /// ([`Callbacks::with_gain`](wp_audio::engine::Callbacks::with_gain)).
    pub fn gain(&self) -> impl FnMut(&EngineTrack) -> f32 + Send + 'static {
        let shared = Arc::clone(&self.shared);
        move |t| {
            let song = Song::new(&t.path, t.start, t.end);
            let st = lock(&shared.state);
            if !st.on {
                return 1.0;
            }
            st.gain(&song)
        }
    }

    /// The engine to tell when gains changed.
    pub fn set_engine(&self, signal: GainSignal) {
        let _ = self.shared.engine.set(signal);
    }

    /// Switches it on or off. Switched on, it has to be told again what
    /// plays and what the library has.
    pub fn set_on(&self, on: bool) {
        {
            let mut st = lock(&self.shared.state);
            if st.on == on {
                return;
            }
            st.on = on;
            st.playing.clear();
            st.entry = 0;
            st.albums.clear();
            st.checked.clear();
            st.urgent.clear();
            st.rest.clear();
            st.strays.clear();
            st.interrupt = st.busy.is_some();
        }
        self.shared.wake.notify_all();
        self.shared.tell_engine();
    }

    /// The song playing (or about to) and the ones after it, in order, and
    /// the [`albums`] they play in. `entry` is the current one's place in the
    /// queue ([`TrackInfo::id`]).
    pub fn playing(&self, mut songs: Vec<Song>, entry: u64, albums: Vec<Album>) {
        let mut st = lock(&self.shared.state);
        if !st.on || st.stop {
            return;
        }
        let st = &mut *st;
        let mut of: HashMap<Song, Album> = HashMap::new();
        for run in albums {
            // What is left of an album after a change of the queue (or is
            // played of it now) stays as loud as it is.
            let part_of = |old: &&Album| {
                let old: HashSet<&Song> = old.iter().map(|(s, _)| s).collect();
                run.iter().all(|(s, _)| old.contains(s))
            };
            let album = st.albums.get(&run[0].0).filter(part_of).unwrap_or(&run);
            for (s, _) in run.iter() {
                // (Twice in the queue: as it plays first.)
                of.entry(s.clone()).or_insert_with(|| Arc::clone(album));
            }
        }
        // Shuffled now, or taken out of its album: so does the song playing.
        if let Some(first) = songs
            .first()
            .filter(|s| entry == st.entry && !of.contains_key(s))
        {
            if let Some(album) = st.albums.get(first) {
                of.insert(first.clone(), Arc::clone(album));
            }
        }
        st.entry = entry;
        let mut listed: HashSet<Song> = songs.iter().cloned().collect();
        for i in 0..songs.len() {
            let Some(album) = of.get(&songs[i]) else {
                continue;
            };
            let new = album.iter().map(|(s, _)| s);
            let new: Vec<Song> = new
                .filter(|s| listed.insert((*s).clone()))
                .cloned()
                .collect();
            songs.extend(new);
        }
        if st.albums != of {
            st.albums = of;
            self.shared.tell_engine();
        }
        if let Some(first) = songs.first().filter(|s| st.playing.first() != Some(s)) {
            // Its file may have changed since it was looked at.
            st.checked.remove(first);
        }
        st.checked.retain(|s| listed.contains(s));
        st.urgent.clear();
        for s in &songs {
            if !st.checked.contains(s) && listed.remove(s) {
                st.urgent.push_back(s.clone());
            }
        }
        st.playing = songs;
        if let Some(busy) = &st.busy {
            st.hurry = st.playing.iter().take(URGENT).any(|s| s == busy);
            if st.urgent.front() == Some(busy) {
                st.urgent.pop_front();
                st.interrupt = false;
            } else {
                st.interrupt = !st.urgent.is_empty();
            }
        }
        if st.busy.is_some() || !st.urgent.is_empty() {
            self.work();
        }
    }

    /// Every song of the library with the modification time of its file, and
    /// its folders, after a scan. Songs known already cost nothing.
    pub fn library<'a>(
        &self,
        songs: impl Iterator<Item = (&'a TrackInfo, i64)>,
        folders: &[String],
    ) {
        let mut st = lock(&self.shared.state);
        if !st.on || st.stop {
            return;
        }
        let st = &mut *st;
        let mut there: HashSet<Song> = HashSet::with_capacity(st.known.len());
        st.rest.clear();
        for (t, mtime) in songs {
            let song = Song::of(t);
            if st.known.get(&song).is_none_or(|k| k.mtime != mtime) {
                st.rest.push_back(song.clone());
            }
            there.insert(song);
        }
        let strays = st.known.keys().filter(|s| !there.contains(s));
        st.strays = strays.cloned().collect();
        st.folders = folders.to_vec();
        if !st.rest.is_empty() || !st.strays.is_empty() {
            self.work();
        }
    }

    /// There is something to do (called with the state locked: the thread
    /// waits for that at most).
    fn work(&self) {
        if !self.started.get() {
            let shared = Arc::clone(&self.shared);
            let spawned = std::thread::Builder::new()
                .name("wp-loudness".into())
                .spawn(move || worker(&shared));
            // (If it failed, the next song tries again.)
            self.started.set(spawned.is_ok());
        }
        self.shared.wake.notify_all();
    }

    /// Writes new measurements, if there are any.
    pub fn save(&self) {
        self.shared.save();
    }

    /// Ends the thread, without waiting: it stops within milliseconds, but
    /// it may hang on a drive that is gone.
    pub fn stop(&self) {
        lock(&self.shared.state).stop = true;
        self.shared.wake.notify_all();
    }

    /// Tests: nothing left to do; what was measured so far.
    #[cfg(test)]
    pub(super) fn idle(&self) -> bool {
        let st = lock(&self.shared.state);
        st.busy.is_none()
            && (st.urgent.is_empty() && st.rest.is_empty() && st.strays.is_empty() || st.stop)
    }

    /// Tests: the files measured so far, in order.
    #[cfg(test)]
    pub(super) fn log(&self) -> Vec<String> {
        let st = lock(&self.shared.state);
        st.log.iter().map(|s| s.path.clone()).collect()
    }

    /// Tests: what is being measured, and whether without rests.
    #[cfg(test)]
    pub(super) fn busy(&self) -> Option<(String, bool)> {
        let st = lock(&self.shared.state);
        st.busy.as_ref().map(|s| (s.path.clone(), st.hurry))
    }

    /// Tests: the number of songs known.
    #[cfg(test)]
    pub(super) fn known(&self) -> usize {
        lock(&self.shared.state).known.len()
    }
}

impl Drop for LoudnessKeeper {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Shared {
    fn tell_engine(&self) {
        if let Some(e) = self.engine.get() {
            e.changed();
        }
    }

    fn save(&self) {
        // One at a time: the app exits while the worker writes.
        let file = lock(&self.file);
        let data = {
            let mut st = lock(&self.state);
            st.saved = Some(Instant::now());
            if !std::mem::take(&mut st.dirty) {
                return;
            }
            Arc::clone(&st.known)
        };
        if paths::write_file_atomic(&file, write(&data).as_bytes()).is_err() {
            lock(&self.state).dirty = true;
        }
    }
}

// ---------------------------------------------------------------------------
// The file
// ---------------------------------------------------------------------------

// A line per song: size, mtime, start, end, LUFS (`-` = silence), peak, path,
// with tabs between. The path comes last, so it may hold tabs; one with a line
// break is not written.

fn write(known: &HashMap<Song, Known>) -> String {
    let mut out = String::with_capacity(32 + known.len() * 120);
    out.push_str(HEADER);
    out.push('\n');
    for (s, k) in known {
        if s.path.contains(['\n', '\r']) {
            continue;
        }
        let _ = write!(out, "{}\t{}\t{}\t{}\t", k.size, k.mtime, s.start, s.end);
        let _ = match k.loudness.lufs {
            Some(l) => write!(out, "{l:.2}"),
            None => write!(out, "-"),
        };
        let _ = writeln!(out, "\t{:.5}\t{}", k.loudness.peak, s.path);
    }
    out
}

/// Lines that make no sense are left out, and so is the last one if it has no
/// end.
fn parse(data: &[u8]) -> HashMap<Song, Known> {
    let mut lines = data.split_inclusive(|&b| b == b'\n').map_while(|l| {
        let l = l.strip_suffix(b"\n")?;
        Some(l.strip_suffix(b"\r").unwrap_or(l))
    });
    if lines.next() != Some(HEADER.as_bytes()) {
        return HashMap::new();
    }
    lines
        .filter_map(|l| parse_line(std::str::from_utf8(l).ok()?))
        .collect()
}

fn parse_line(line: &str) -> Option<(Song, Known)> {
    let mut f = line.splitn(7, '\t');
    let mut next = || f.next();
    let (size, mtime) = (next()?.parse().ok()?, next()?.parse().ok()?);
    let (start, end) = (next()?.parse().ok()?, next()?.parse().ok()?);
    let lufs = match next()? {
        "-" => None,
        l => Some(l.parse().ok().filter(|l: &f32| l.is_finite())?),
    };
    let peak = next()?.parse().ok().filter(|p: &f32| p.is_finite())?;
    let path = next().filter(|p| !p.is_empty())?.to_owned();
    let loudness = Loudness { lufs, peak };
    Some((
        Song { path, start, end },
        Known {
            size,
            mtime,
            loudness,
        },
    ))
}

// ---------------------------------------------------------------------------
// The worker
// ---------------------------------------------------------------------------

enum Work {
    /// Look at the file of a song, and measure it if that is needed.
    Song(Song),
    /// Forget a song if its file is gone.
    Stray(Song, Vec<String>),
    Save,
}

fn worker(sh: &Shared) {
    let mut pace = Pace {
        shared: sh,
        since: Instant::now(),
        priority: priority::Lowered::new(),
    };
    while let Some(work) = pace.next_work() {
        match work {
            Work::Song(song) => {
                let result = pace.measure(&song);
                pace.finished(song, result);
            }
            Work::Stray(song, folders) => {
                if is_gone(&song.path, &folders) {
                    let mut st = lock(&sh.state);
                    Arc::make_mut(&mut st.known).remove(&song);
                    st.dirty = true;
                }
                pace.go_on();
            }
            Work::Save => {
                // The app may be waiting for this to exit.
                pace.priority.set(false);
                sh.save();
            }
        }
    }
}

struct Pace<'a> {
    shared: &'a Shared,
    /// The last rest ended.
    since: Instant,
    priority: priority::Lowered,
}

impl Pace<'_> {
    /// Sleeps until there is something to do. `None`: the app exits.
    fn next_work(&mut self) -> Option<Work> {
        let mut st = lock(&self.shared.state);
        let mut slept = false;
        loop {
            if st.stop {
                return None;
            }
            // (Off, all the lists are empty.)
            let urgent = st.urgent.pop_front();
            let save_in = st.dirty.then(|| {
                let since = st.saved.map_or(SAVE_EVERY, |t| t.elapsed());
                SAVE_EVERY.saturating_sub(since)
            });
            if urgent.is_none() && save_in == Some(Duration::ZERO) {
                return Some(Work::Save);
            }
            let song = match urgent {
                Some(song) => Some(song),
                None => match st.strays.pop() {
                    Some(song) => return Some(Work::Stray(song, st.folders.clone())),
                    None => st.rest.pop_front(),
                },
            };
            if let Some(song) = song {
                st.hurry = st.playing.iter().take(URGENT).any(|s| *s == song);
                st.interrupt = false;
                st.busy = Some(song.clone());
                self.priority.set(!st.hurry);
                if slept {
                    self.since = Instant::now();
                }
                return Some(Work::Song(song));
            }
            slept = true;
            st = match save_in {
                Some(t) => {
                    let r = self.shared.wake.wait_timeout(st, t);
                    r.unwrap_or_else(PoisonError::into_inner).0
                }
                None => {
                    let r = self.shared.wake.wait(st);
                    r.unwrap_or_else(PoisonError::into_inner)
                }
            };
        }
    }

    /// `None`: it is known as it is, or there is no telling now.
    fn measure(&mut self, song: &Song) -> Result<Option<Known>, MeasureError> {
        let Some(stat) = paths::file_stat(&song.path) else {
            return Ok(None);
        };
        let same = |k: &Known| (k.size, k.mtime) == (stat.size, stat.mtime);
        if lock(&self.shared.state).known.get(song).is_some_and(same) {
            return Ok(None);
        }
        let loudness = match song.measure(&mut || self.go_on()) {
            Ok(l) => l,
            Err(MeasureError::Cancelled) => return Err(MeasureError::Cancelled),
            // Locked, or a decoder of the system that may work next time.
            Err(MeasureError::Open(
                DecodeError::NotFound | DecodeError::Io(_) | DecodeError::Platform(_),
            )) => return Ok(None),
            // There is nothing to hear in it, now and later.
            Err(_) => Loudness::default(),
        };
        // Written to meanwhile, or its drive went away in the middle: that was
        // not the whole song. The next scan or play tries again.
        if paths::file_stat(&song.path) != Some(stat) {
            return Ok(None);
        }
        Ok(Some(Known {
            size: stat.size,
            mtime: stat.mtime,
            loudness,
        }))
    }

    fn finished(&mut self, song: Song, result: Result<Option<Known>, MeasureError>) {
        let plays = {
            let mut st = lock(&self.shared.state);
            st.busy = None;
            let plays = st.playing.contains(&song);
            match result {
                Ok(new) => {
                    if plays {
                        st.checked.insert(song.clone());
                    }
                    let Some(new) = new else { return };
                    #[cfg(test)]
                    st.log.push(song.clone());
                    Arc::make_mut(&mut st.known).insert(song, new);
                    st.dirty = true;
                    plays
                }
                Err(_) => {
                    // Interrupted. If it is of those to play, it is in their
                    // list again.
                    if st.on && !plays {
                        st.rest.push_front(song);
                    }
                    false
                }
            }
        };
        if plays {
            self.shared.tell_engine();
        }
    }

    /// Between two portions of work: false to give up this one. Rests as
    /// long as was worked, unless there is a hurry.
    fn go_on(&mut self) -> bool {
        let mut st = lock(&self.shared.state);
        let mut rest_until = None;
        loop {
            if st.stop || st.interrupt {
                return false;
            }
            if st.busy.is_some() && st.hurry {
                self.priority.set(false);
                break;
            }
            let now = Instant::now();
            let worked = now - self.since;
            let until = match rest_until {
                None if worked < MIN_WORK => return true,
                None => *rest_until.insert(now + worked.min(MAX_REST)),
                Some(until) => until,
            };
            if now >= until {
                break;
            }
            let r = self.shared.wake.wait_timeout(st, until - now);
            st = r.unwrap_or_else(PoisonError::into_inner).0;
        }
        self.since = Instant::now();
        true
    }
}

/// The file was deleted or moved, as far as one can tell: its music folder
/// (else its own folder) is there and has something in it, so the drive is
/// not just disconnected.
fn is_gone(path: &str, folders: &[String]) -> bool {
    if paths::exists(path) {
        return false;
    }
    let of_library = folders
        .iter()
        .find(|f| paths::relative_to(path, f).is_some());
    let folder = of_library.map_or_else(|| paths::parent(path), String::as_str);
    std::fs::read_dir(folder).is_ok_and(|mut d| d.next().is_some())
}

/// The priority of the worker thread: below everything that is waited for.
mod priority {
    /// Lowered for good where it can be, and to where even the disk can wait
    /// (Windows) between `set(true)` and `set(false)`.
    pub struct Lowered {
        #[cfg(windows)]
        background: bool,
    }

    #[cfg(windows)]
    impl Lowered {
        pub fn new() -> Lowered {
            use windows::Win32::System::Threading::{
                GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST,
            };
            // SAFETY: plain calls on the current thread.
            let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) };
            Lowered { background: false }
        }

        pub fn set(&mut self, background: bool) {
            use windows::Win32::System::Threading::{
                GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
                THREAD_MODE_BACKGROUND_END,
            };
            if self.background == background {
                return;
            }
            self.background = background;
            let mode = if background {
                THREAD_MODE_BACKGROUND_BEGIN
            } else {
                THREAD_MODE_BACKGROUND_END
            };
            // SAFETY: as above.
            let _ = unsafe { SetThreadPriority(GetCurrentThread(), mode) };
        }
    }

    #[cfg(not(windows))]
    impl Lowered {
        pub fn new() -> Lowered {
            crate::covers::soft_codec::lower_thread_priority();
            Lowered {}
        }

        pub fn set(&mut self, _: bool) {}
    }
}

#[cfg(test)]
#[path = "tests_loudness.rs"]
mod tests;
