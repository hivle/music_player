//! "Same loudness for every song" in the whole controller: the offline
//! engine, real files, and a decoder that takes its time.

use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::{Duration, Instant};

use super::super::testutil::{write_wav, Harness, TempDir};
use super::super::{keys, Command, LOUDNESS_FILE_NAME};
use super::*;
use wp_audio::decoder::{register_fallback, Decoder, DecoderInfo};
use wp_audio::loudness::TARGET_LUFS;
use wp_core::settings::Settings;

/// A `*.wpslow` file: a tone, a few milliseconds per read, that ends when the
/// file is gone.
struct Slow(DecoderInfo, PathBuf);

impl Decoder for Slow {
    fn info(&self) -> &DecoderInfo {
        &self.0
    }
    fn read(&mut self, out: &mut [f32]) -> usize {
        std::thread::sleep(Duration::from_millis(3));
        if !self.1.exists() {
            return 0;
        }
        out.fill(0.1);
        out.len() / 2
    }
    fn seek(&mut self, _: u64) -> bool {
        true
    }
}

fn slow_file(path: &str) {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        register_fallback("loudness-test-slow", |p: &Path| {
            if p.extension().is_none_or(|e| e != "wpslow") {
                return Err(DecodeError::Unsupported);
            }
            Ok(Box::new(Slow(
                DecoderInfo {
                    sample_rate: 8000,
                    channels: 2,
                    ..DecoderInfo::default()
                },
                p.to_owned(),
            )))
        });
    });
    paths::create_dirs(paths::parent(path)).unwrap();
    std::fs::write(path, "slow").unwrap();
}

/// Turns the samples of a [`write_wav`] file up or down.
fn scale(path: &str, gain: f64) {
    let mut v = std::fs::read(path).unwrap();
    for s in v[44..].chunks_exact_mut(2) {
        let x = f64::from(i16::from_le_bytes([s[0], s[1]])) * gain;
        s.copy_from_slice(&(x as i16).to_le_bytes());
    }
    std::fs::write(path, v).unwrap();
}

fn track(path: &str) -> TrackInfo {
    TrackInfo {
        path: path.to_owned(),
        ..TrackInfo::default()
    }
}

/// Six songs, `a` to `f`, in the music folder.
fn songs(tmp: &TempDir) -> Vec<String> {
    // (As the scan writes them: the queue and the library name the same.)
    let name = |c: char| paths::normalize(&tmp.path(&format!("Music/{c}.wav")));
    let files: Vec<String> = ('a'..='f').map(name).collect();
    for f in &files {
        write_wav(f, 0.6, 8000);
    }
    files
}

fn off(data: &str) {
    paths::create_dirs(data).unwrap();
    let mut s = Settings::new();
    let _ = s.load(&paths::join(data, "settings.ini"));
    s.set_bool(keys::SAME_LOUDNESS, false);
    s.save().unwrap();
}

fn start(tmp: &TempDir) -> Harness {
    let mut h = Harness::new(&tmp.path("data"), Some(&tmp.path("Music")));
    h.app.start(&[]);
    h.pump_until("the scan", |a, _| {
        !a.library().scanning() && a.library().progress().finished
    });
    h.pump();
    h
}

fn wait_idle(h: &mut Harness) {
    h.pump_until("the measurements", |a, _| a.loudness.idle());
}

fn names(files: &[String]) -> String {
    files.iter().map(|f| paths::stem(f)).collect()
}

/// The peak of what is heard in `seconds`.
fn heard(h: &Harness, seconds: f64) -> f32 {
    let mut buf = vec![0f32; (seconds * 8000.0) as usize * 2];
    let e = h.app.engine.as_ref().unwrap();
    e.render_offline(&mut buf);
    buf.iter().fold(0.0, |p, v| p.max(v.abs()))
}

#[test]
fn the_current_song_first_then_the_next_then_the_library_and_only_once() {
    let tmp = TempDir::new("loud_order");
    let files = songs(&tmp);
    off(&tmp.path("data"));
    let mut h = start(&tmp);
    let queue = [&files[3], &files[1], &files[4]].map(|f| track(f));
    h.app
        .play_tracks(&queue, 0, super::super::QueueSource::Files);
    h.pump();
    // Off: nothing is measured, and no file appears.
    std::thread::sleep(Duration::from_millis(50));
    assert!(h.app.loudness.idle() && h.app.loudness.log().is_empty());
    assert!(!h.app.loudness.started.get(), "no thread either");

    h.app.set_same_loudness(true);
    wait_idle(&mut h);
    assert_eq!(names(&h.app.loudness.log()), "dbeacf");
    // All known: other songs, modes and scans make no work.
    h.app.next();
    h.app.command(Command::ToggleShuffle);
    h.app.rescan();
    h.pump_until("the scan", |a, _| a.library().progress().finished);
    wait_idle(&mut h);
    assert_eq!(h.app.loudness.log().len(), 6);
    h.app.quit();

    // The next time: read from the file. One song has changed since.
    let file = tmp.path(&format!("data/{LOUDNESS_FILE_NAME}"));
    let text = std::fs::read_to_string(&file).unwrap();
    assert_eq!(text.lines().count(), 7, "{text}");
    write_wav(&files[2], 0.9, 8000);
    let f = std::fs::File::options().write(true).open(&files[2]);
    let earlier = std::time::SystemTime::now() - Duration::from_secs(60);
    f.unwrap().set_modified(earlier).unwrap();
    let mut h = start(&tmp);
    wait_idle(&mut h);
    assert_eq!(names(&h.app.loudness.log()), "c");
    assert_eq!(h.app.loudness.known(), 6);
}

#[test]
fn a_changed_file_is_noticed_when_it_comes_up_to_play() {
    let tmp = TempDir::new("loud_changed");
    let files = songs(&tmp);
    let mut h = start(&tmp);
    wait_idle(&mut h);
    assert_eq!(h.app.loudness.log().len(), 6);
    // No scan sees this.
    write_wav(&files[0], 0.7, 8000);
    scale(&files[0], 5.0);
    h.app
        .play_tracks(&[track(&files[0])], 0, super::super::QueueSource::Files);
    wait_idle(&mut h);
    assert_eq!(names(&h.app.loudness.log()[6..]), "a");
}

#[test]
fn songs_play_at_the_same_level_and_off_leaves_them_alone() {
    let tmp = TempDir::new("loud_gain");
    let (quiet, loud) = (tmp.path("quiet.wav"), tmp.path("loud.wav"));
    write_wav(&quiet, 20.0, 8000);
    write_wav(&loud, 20.0, 8000);
    scale(&loud, 10.0);
    let amp = |g: f32| 3000.0 * g / 32768.0;
    let near = |a: f32, b: f32| assert!((a / b - 1.0).abs() < 0.01, "{a} {b}");
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    h.app.set_volume(1.0);
    // Off: as it is in the file.
    h.app.set_same_loudness(false);
    let both = [track(&quiet), track(&loud)];
    h.app
        .play_tracks(&both, 0, super::super::QueueSource::Files);
    h.render(0.5);
    near(heard(&h, 0.5), amp(1.0));
    // On: it glides there, once it is measured and the ring has played out.
    h.app.set_same_loudness(true);
    assert!(h.app.same_loudness());
    wait_idle(&mut h);
    let known = |h: &Harness, f: &str| {
        let st = lock(&h.app.loudness.shared.state);
        st.known[&Song::new(f, 0.0, 0.0)].loudness
    };
    let (q, l) = (known(&h, &quiet), known(&h, &loud));
    assert!(q.gain() > 1.05 && l.gain() < 0.4, "{q:?} {l:?}");
    near(q.gain() * amp(1.0), l.gain() * amp(10.0));
    assert!((q.lufs.unwrap() + q.gain_db() - TARGET_LUFS).abs() < 0.01);
    h.render(3.5);
    near(heard(&h, 0.5), q.gain() * amp(1.0));
    // The next one starts there.
    h.app.next();
    h.render(0.1);
    near(heard(&h, 0.5), l.gain() * amp(10.0));
    h.app.set_same_loudness(false);
    h.render(3.5);
    near(heard(&h, 0.5), amp(10.0));
}

/// Played before it is known, a song starts quieter, whatever it is.
#[test]
fn an_unknown_song_starts_with_a_cut_and_glides() {
    let tmp = TempDir::new("loud_unknown");
    let file = tmp.path("x.wav");
    write_wav(&file, 20.0, 8000);
    let keeper = LoudnessKeeper::load(tmp.path("loudness.txt"), true);
    let mut gain = keeper.gain();
    let t = EngineTrack::new(1, file.clone());
    assert_eq!(gain(&t), db_to_gain(UNKNOWN_DB));
    keeper.playing(vec![Song::new(&file, 0.0, 0.0)]);
    let end = Instant::now() + Duration::from_secs(10);
    while gain(&t) == db_to_gain(UNKNOWN_DB) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(gain(&t) > 1.0);
    // The part of a CUE sheet is a song of its own.
    assert_eq!(
        gain(&EngineTrack::range(2, file, 1.0, 2.0)),
        db_to_gain(UNKNOWN_DB)
    );
    keeper.set_on(false);
    assert_eq!(gain(&t), 1.0);
}

#[test]
fn what_is_more_urgent_interrupts() {
    let tmp = TempDir::new("loud_urgent");
    let data = tmp.path("data");
    let [slow, slow2, a, b] =
        ["s.wpslow", "t.wpslow", "a.wav", "b.wav"].map(|n| tmp.path(&format!("Files/{n}")));
    slow_file(&slow);
    slow_file(&slow2);
    write_wav(&a, 0.5, 8000);
    write_wav(&b, 0.5, 8000);
    let mut h = Harness::new(&data, None);
    let busy = |a: &super::super::App| a.loudness.busy();
    // A song of the library is measured, with rests...
    h.app
        .loudness
        .library([(&track(&slow), 1)].into_iter(), &[]);
    h.pump_until("the library", |x, _| busy(x) == Some((slow.clone(), false)));
    // ...when others are played: they come first, then it goes on.
    let both = [track(&a), track(&b)];
    h.app
        .play_tracks(&both, 0, super::super::QueueSource::Files);
    h.pump_until("the library again", |x, _| {
        x.loudness.log().len() == 2 && busy(x) == Some((slow.clone(), false))
    });
    assert_eq!(names(&h.app.loudness.log()), "ab");
    // Played itself it goes on without rests, and the next one waits.
    let three = [track(&slow), track(&slow2), track(&a)];
    h.app
        .play_tracks(&three, 0, super::super::QueueSource::Files);
    assert_eq!(busy(&h.app), Some((slow.clone(), true)));
    // Skipped: the new one at once.
    h.app.next();
    h.pump_until("the next song", |x, _| {
        busy(x) == Some((slow2.clone(), true))
    });
    // Off: nothing any more.
    h.app.set_same_loudness(false);
    h.pump_until("the end of it", |x, _| x.loudness.idle());
    assert_eq!(h.app.loudness.log().len(), 2);
    h.app.next();
    std::thread::sleep(Duration::from_millis(30));
    assert!(h.app.loudness.idle());
}

/// A drive that goes away, or a file still being written, ends the song early
/// for the decoder. That must not be kept as its loudness.
#[test]
fn a_file_that_changes_while_it_is_measured_is_not_kept() {
    let tmp = TempDir::new("loud_torn");
    let song = tmp.path("s.wpslow");
    slow_file(&song);
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app
        .play_tracks(&[track(&song)], 0, super::super::QueueSource::Files);
    h.pump_until("the song", |x, _| x.loudness.busy().is_some());
    std::fs::remove_file(&song).unwrap();
    wait_idle(&mut h);
    assert_eq!(h.app.loudness.known(), 0);
}

#[test]
fn quitting_does_not_wait_for_a_measurement() {
    let tmp = TempDir::new("loud_quit");
    let (a, slow) = (tmp.path("a.wav"), tmp.path("s.wpslow"));
    write_wav(&a, 0.5, 8000);
    slow_file(&slow);
    let mut h = Harness::new(&tmp.path("data"), None);
    let both = [track(&a), track(&slow)];
    h.app
        .play_tracks(&both, 0, super::super::QueueSource::Files);
    h.pump_until("the slow one", |x, _| {
        x.loudness.busy().is_some_and(|b| b.0 == slow)
    });
    let t = Instant::now();
    h.app.quit();
    assert!(
        t.elapsed() < Duration::from_millis(500),
        "{:?}",
        t.elapsed()
    );
    // What was known by then is saved, and the thread ends.
    let known = parse(&std::fs::read(tmp.path("data/loudness.txt")).unwrap());
    assert_eq!(known.len(), 1);
    h.pump_until("the thread", |x, _| {
        Arc::strong_count(&x.loudness.shared) <= 2 // (the engine's callback)
    });
}

#[test]
fn damaged_missing_and_silent_files() {
    let tmp = TempDir::new("loud_bad");
    let [text, cut, silent, gone] =
        ["text.mp3", "cut.wav", "silent.wav", "gone.flac"].map(|n| tmp.path(n));
    std::fs::write(&text, "not music").unwrap();
    write_wav(&cut, 2.0, 8000);
    let whole = std::fs::read(&cut).unwrap();
    std::fs::write(&cut, &whole[..whole.len() / 2]).unwrap();
    write_wav(&silent, 1.0, 8000);
    scale(&silent, 0.0);
    let mut h = Harness::new(&tmp.path("data"), None);
    let all = [&cut, &text, &silent, &gone].map(|f| track(f));
    h.app.play_tracks(&all, 0, super::super::QueueSource::Files);
    wait_idle(&mut h);
    let mut gain = h.app.loudness.gain();
    let mut of = |f: &str| gain(&EngineTrack::new(1, f));
    assert!(of(&cut) > 1.0);
    assert_eq!((of(&text), of(&silent)), (1.0, 1.0));
    assert_eq!(of(&gone), db_to_gain(UNKNOWN_DB));
    // They are not tried again either.
    let n = h.app.loudness.log().len();
    h.app.next();
    wait_idle(&mut h);
    assert_eq!(h.app.loudness.log().len(), n);
}

#[test]
fn songs_whose_files_are_gone_are_forgotten() {
    let tmp = TempDir::new("loud_gone");
    let files = songs(&tmp);
    let usb = [tmp.path("Usb/x.wav"), tmp.path("Usb/y.wav")];
    for f in &usb {
        write_wav(f, 0.5, 8000);
    }
    let mut h = start(&tmp);
    h.app
        .play_tracks(&usb.clone().map(|f| track(&f)), 0, Default::default());
    wait_idle(&mut h);
    assert_eq!(h.app.loudness.known(), 8);
    h.app.quit();
    drop(h);
    // Two songs are deleted; the drive with others is not there now.
    std::fs::remove_file(&files[0]).unwrap();
    std::fs::remove_file(&files[5]).unwrap();
    std::fs::rename(tmp.path("Usb"), tmp.path("Elsewhere")).unwrap();
    let mut h = start(&tmp);
    wait_idle(&mut h);
    assert_eq!((h.app.loudness.known(), h.app.loudness.log().len()), (6, 0));
    h.app.quit();
    drop(h);
    // The whole library is not there: nothing is forgotten.
    std::fs::rename(tmp.path("Music"), tmp.path("Music2")).unwrap();
    paths::create_dirs(&tmp.path("Music")).unwrap();
    let mut h = start(&tmp);
    wait_idle(&mut h);
    assert_eq!(h.app.loudness.known(), 6);
}

#[test]
fn the_file_reads_back_and_bad_lines_do_not_matter() {
    let song = |path: &str, start, end, lufs, peak| {
        let loudness = Loudness { lufs, peak };
        let known = Known {
            size: 7,
            mtime: -3,
            loudness,
        };
        (Song::new(path, start, end), known)
    };
    let all: HashMap<Song, Known> = [
        song("/m/a b.mp3", 0.0, 0.0, Some(-9.25), 1.5),
        song("/m/tab\there 音乐.flac", 0.0, 0.0, None, 0.0),
        song("/m/cd.flac", 1.5, 240.493, Some(-20.0), 0.25),
        song("/m/cd.flac", 240.493, 0.0, Some(-19.0), 0.25),
    ]
    .into_iter()
    .collect();
    let mut text = write(&all);
    assert_eq!(parse(text.as_bytes()), all);
    assert_eq!(parse(text.replace('\n', "\r\n").as_bytes()), all);
    let good = text.len();
    text.push_str("1\t2\t3\n\n1\t2\t0\t0\tNaN\t1\t/x\n1\t2\t0\t0\t-9\tinf\t/x\n");
    text.push_str("1\t2\t0\t0\t-9\t1\t\n1\t2\t0\t0\t-9\t1\t/cut off");
    assert_eq!(parse(text.as_bytes()), all);
    let mut data = text.into_bytes();
    data[good] = 0xff;
    assert_eq!(parse(&data), all);
    assert!(parse(b"WinPlayer loudness 2\n1\t2\t0\t0\t-9\t1\t/x\n").is_empty());
    assert!(parse(b"").is_empty());
    // A path that a line cannot hold.
    let odd = [song("/m/a\nb.mp3", 0.0, 0.0, None, 0.0)];
    assert!(parse(write(&odd.into_iter().collect()).as_bytes()).is_empty());
}

/// Reading and writing the file of a big library, and what the UI thread
/// does with it at the start.
#[test]
#[ignore = "benchmark"]
fn cost_of_a_big_library() {
    let tmp = TempDir::new("loud_big");
    let tracks: Vec<TrackInfo> = (0..20_000)
        .map(|i| track(&format!("/music/Some Artist {i}/An Album/{i} A Song.flac")))
        .collect();
    let loudness = Loudness {
        lufs: Some(-9.0),
        peak: 1.0,
    };
    let known = Known {
        size: 30_000_000,
        mtime: 1_700_000_000,
        loudness,
    };
    let all: HashMap<Song, Known> = tracks.iter().map(|t| (Song::of(t), known)).collect();
    let t = Instant::now();
    let text = write(&all);
    println!("write: {:?}, {} bytes", t.elapsed(), text.len());
    std::fs::write(tmp.path("l.txt"), text).unwrap();
    let t = Instant::now();
    let keeper = LoudnessKeeper::load(tmp.path("l.txt"), true);
    println!("load: {:?}", t.elapsed());
    let t = Instant::now();
    keeper.library(tracks.iter().map(|t| (t, 1_700_000_000)), &[]);
    println!("library: {:?}", t.elapsed());
    assert!(keeper.idle());
}
