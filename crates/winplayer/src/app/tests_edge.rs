//! More controller tests: the ends of the queue in every mode, rows that
//! cannot play, playlists and history on disk, session resume from damaged
//! data, a data directory that cannot be written, and the wake / event
//! plumbing.

use super::testutil::{write_wav, write_wav_tagged, Harness, TempDir};
use super::*;

const OFF: PlayModes = PlayModes {
    shuffle: false,
    repeat: Repeat::Off,
};
const ALL: PlayModes = PlayModes {
    shuffle: false,
    repeat: Repeat::All,
};
const ONE: PlayModes = PlayModes {
    shuffle: false,
    repeat: Repeat::One,
};
const SHUFFLE_OFF: PlayModes = PlayModes {
    shuffle: true,
    repeat: Repeat::Off,
};
const SHUFFLE_ALL: PlayModes = PlayModes {
    shuffle: true,
    repeat: Repeat::All,
};
const SHUFFLE_ONE: PlayModes = PlayModes {
    shuffle: true,
    repeat: Repeat::One,
};
const EVERY_MODE: [PlayModes; 6] = [OFF, ALL, ONE, SHUFFLE_OFF, SHUFFLE_ALL, SHUFFLE_ONE];

fn wait_scan(h: &mut Harness) {
    h.pump_until("scan", |a, _| {
        !a.library().scanning() && a.library().progress().finished
    });
    h.pump();
}

/// Waits until the tag loader has looked at every row of the queue, the
/// playlists and the history.
fn wait_tags(h: &mut Harness) {
    h.pump_until("tags", |a, _| {
        let loaded = |p: &Playlist| p.items().iter().all(|t| t.state != TrackState::Unloaded);
        loaded(a.queue())
            && loaded(a.history().list())
            && a.playlists().iter().all(|l| loaded(&l.list))
    });
}

fn tracks(n: usize) -> Vec<TrackInfo> {
    (0..n)
        .map(|i| TrackInfo {
            path: format!("/m/{i}.mp3"),
            title: format!("T{i}"),
            state: TrackState::Loaded,
            ..TrackInfo::default()
        })
        .collect()
}

fn queue_of(n: usize, current: Option<usize>) -> (Queue, Vec<u64>) {
    let mut q = Queue::new();
    q.replace(&tracks(n), QueueSource::Songs);
    let ids: Vec<u64> = q.list().items().iter().map(|t| t.id).collect();
    if let Some(c) = current {
        q.set_current(ids[c]);
    }
    (q, ids)
}

fn up_titles(q: &Queue, modes: PlayModes) -> Vec<String> {
    q.up_next(modes, 99)
        .rows
        .iter()
        .map(|&r| q.list()[r].title.clone())
        .collect()
}

/// `count` WAVs of `seconds` each, named `<prefix><n>.wav`, in `dir`.
fn wavs(dir: &str, prefix: &str, count: usize, seconds: f64) -> Vec<String> {
    (1..=count)
        .map(|i| {
            let f = paths::join(dir, &format!("{prefix}{i}.wav"));
            write_wav(&f, seconds, 8000);
            f
        })
        .collect()
}

fn now_path(a: &App) -> Option<String> {
    a.now_playing().map(|t| t.path.clone())
}

fn file_bytes(path: &str) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn count(events: &[AppEvent], e: &AppEvent) -> usize {
    events.iter().filter(|x| *x == e).count()
}

// ---------------------------------------------------------------------------
// The queue at its ends
// ---------------------------------------------------------------------------

#[test]
fn queue_of_one_in_every_mode() {
    for modes in EVERY_MODE {
        let (mut q, ids) = queue_of(1, Some(0));
        let only = ids[0];
        // Nothing is "up next" after the only track.
        let un = q.up_next(modes, 5);
        assert!(un.rows.is_empty(), "{modes:?}");
        assert_eq!(un.more, 0, "{modes:?}");
        // A track ended: only plain Repeat off stops.
        let auto = q.next_auto(modes);
        if modes == OFF {
            assert_eq!(auto, None);
            assert_eq!(q.advance(modes, false), None);
        } else {
            assert_eq!(auto, Some(only), "{modes:?}");
            assert_eq!(q.advance(modes, false), Some(only), "{modes:?}");
        }
        // The user's Next / Previous: Repeat off (no shuffle) has nowhere
        // to go; every other mode comes back to the same track.
        let user = q.advance(modes, true);
        let prev = q.previous(modes);
        if modes == OFF {
            assert_eq!((user, prev), (None, None));
        } else {
            assert_eq!((user, prev), (Some(only), Some(only)), "{modes:?}");
        }
        assert_eq!(q.current_id(), only);
    }
}

#[test]
fn empty_queue_has_nothing_to_play() {
    for modes in EVERY_MODE {
        let mut q = Queue::new();
        assert_eq!(q.next_auto(modes), None);
        assert_eq!(q.advance(modes, true), None);
        assert_eq!(q.advance(modes, false), None);
        assert_eq!(q.previous(modes), None);
        assert_eq!(
            q.up_next(modes, 5),
            UpNext {
                rows: Vec::new(),
                more: 0,
                shuffled: modes.shuffle
            }
        );
        assert!(!q.remove_up_next(modes, 0));
        assert!(!q.move_up_next(modes, 0, 1));
        assert!(q.play_next(&[]).is_empty());
        assert_eq!(q.current_id(), 0);
        assert!(q.current().is_none());
    }
}

#[test]
fn linear_modes_at_both_ends() {
    // At the last row.
    let (mut q, ids) = queue_of(3, Some(2));
    assert_eq!(q.next_auto(OFF), None);
    assert_eq!(q.advance(OFF, true), None); // Next at the end: nothing
    assert_eq!(q.current_id(), ids[2]); // … and the cursor stays
    assert_eq!(q.next_auto(ALL), Some(ids[0]));
    assert_eq!(q.next_auto(ONE), Some(ids[2]));
    assert!(up_titles(&q, OFF).is_empty());
    assert_eq!(up_titles(&q, ALL), ["T0", "T1"]);
    // Repeat one lists what Next would play (it wraps like Repeat all).
    assert_eq!(up_titles(&q, ONE), ["T0", "T1"]);
    assert_eq!(q.advance(ONE, false), Some(ids[2])); // the track ended
    assert_eq!(q.advance(ONE, true), Some(ids[0])); // the user's Next
                                                    // At the first row.
    assert_eq!(q.previous(OFF), None);
    assert_eq!(q.current_id(), ids[0]);
    assert_eq!(q.previous(ONE), Some(ids[2])); // wraps
    assert_eq!(q.previous(ALL), Some(ids[1]));
    // Nothing current: Next starts at the top, Up next lists everything.
    let (mut q, ids) = queue_of(3, None);
    assert_eq!(up_titles(&q, OFF), ["T0", "T1", "T2"]);
    assert_eq!(q.advance(OFF, true), Some(ids[0]));
}

#[test]
fn shuffle_never_runs_dry_and_repeat_one_still_repeats() {
    // Shuffle with Repeat off or all: every track once per cycle, then a
    // new cycle (it never stops, like the C++ Shuffle mode).
    for modes in [SHUFFLE_OFF, SHUFFLE_ALL] {
        let (mut q, ids) = queue_of(5, Some(0));
        let mut cycle = vec![ids[0]];
        for _ in 0..4 {
            let peek = q.next_auto(modes).unwrap();
            let got = q.advance(modes, false).unwrap();
            assert_eq!(peek, got, "the gapless next track is the one played");
            cycle.push(got);
        }
        cycle.sort_unstable();
        assert_eq!(cycle, ids, "{modes:?}: one cycle visits every track once");
        for _ in 0..12 {
            assert!(q.advance(modes, false).is_some(), "{modes:?}");
        }
        // Previous walks back through what was played.
        let before = q.current_id();
        let next = q.advance(modes, true).unwrap();
        assert_ne!(next, before);
        assert_eq!(q.previous(modes), Some(before));
    }
    // Shuffle + Repeat one: the track repeats by itself, Next shuffles on.
    let (mut q, ids) = queue_of(5, Some(2));
    assert_eq!(q.next_auto(SHUFFLE_ONE), Some(ids[2]));
    assert_eq!(q.advance(SHUFFLE_ONE, false), Some(ids[2]));
    let next = q.advance(SHUFFLE_ONE, true).unwrap();
    assert_ne!(next, ids[2]);
}

#[test]
fn rows_that_cannot_play_are_skipped_in_every_mode() {
    for modes in EVERY_MODE {
        let (mut q, ids) = queue_of(5, Some(0));
        q.list_mut().set_state(ids[1], TrackState::Missing);
        q.list_mut().set_state(ids[4], TrackState::Unplayable);
        let playable = [ids[0], ids[2], ids[3]];
        let un = q.up_next(modes, 9);
        assert!(
            un.rows.iter().all(|&r| playable.contains(&q.list()[r].id)),
            "{modes:?}"
        );
        assert_eq!(un.rows.len() + un.more, 2, "{modes:?}");
        // Next and Previous only ever land on rows that can play (plain
        // Repeat off runs out at the ends; the other modes never do).
        let mut steps = 0;
        for back in [false, true] {
            for _ in 0..8 {
                let id = if back {
                    q.previous(modes)
                } else {
                    q.advance(modes, true)
                };
                match id {
                    Some(id) => {
                        assert!(playable.contains(&id), "{modes:?}");
                        steps += 1;
                    }
                    None => assert_eq!(modes, OFF),
                }
            }
        }
        assert_eq!(steps, if modes == OFF { 4 } else { 16 }, "{modes:?}");
        // "Play next" rows that cannot play are not offered either.
        let extra = q.play_next(&tracks(2));
        q.list_mut().set_state(extra[0], TrackState::Missing);
        assert_eq!(
            q.next_auto(PlayModes {
                repeat: Repeat::All,
                ..modes
            }),
            Some(extra[1])
        );

        // Nothing playable at all: no mode finds a track (no endless loop).
        let (mut q, ids) = queue_of(3, Some(1));
        for id in &ids {
            q.list_mut().set_state(*id, TrackState::Unplayable);
        }
        if modes.repeat != Repeat::One {
            assert_eq!(q.next_auto(modes), None, "{modes:?}");
            assert_eq!(q.advance(modes, false), None, "{modes:?}");
        }
        assert_eq!(q.advance(modes, true), None, "{modes:?}");
        assert_eq!(q.previous(modes), None, "{modes:?}");
        assert!(q.up_next(modes, 9).rows.is_empty(), "{modes:?}");
        assert_eq!(q.up_next(modes, 9).more, 0, "{modes:?}");
    }
}

#[test]
fn play_next_order_duplicates_and_consumption() {
    for modes in [OFF, ALL, SHUFFLE_ALL, SHUFFLE_OFF] {
        let (mut q, ids) = queue_of(4, Some(1));
        let x = TrackInfo {
            title: "X".into(),
            path: "/m/x.mp3".into(),
            ..TrackInfo::default()
        };
        // The same song twice: two rows with their own ids.
        let first = q.play_next(&[x.clone(), x.clone()]);
        assert_eq!(first.len(), 2);
        assert_ne!(first[0], first[1]);
        // A later "Play next" goes in front of the earlier one.
        let y = TrackInfo {
            title: "Y".into(),
            path: "/m/y.mp3".into(),
            ..TrackInfo::default()
        };
        let second = q.play_next(std::slice::from_ref(&y));
        assert_eq!(q.list().len(), 7);
        assert_eq!(q.list().index_of(second[0]), Some(2));
        assert_eq!(up_titles(&q, modes)[..3], ["Y", "X", "X"], "{modes:?}");
        // They are consumed in that order, by Next and by automatic advance.
        assert_eq!(q.advance(modes, true), Some(second[0]));
        assert_eq!(q.advance(modes, false), Some(first[0]));
        assert_eq!(q.next_auto(modes), Some(first[1]));
        assert_eq!(q.advance(modes, false), Some(first[1]));
        // Then the mode's own order resumes with rows of the original queue
        // (or, in a linear mode, exactly the row after them).
        let after = q.advance(modes, false).unwrap();
        assert!(ids.contains(&after), "{modes:?}");
        if !modes.shuffle {
            assert_eq!(after, ids[2]);
        }
        // Playing one of them by hand takes it out of the "next" list.
        let (mut q, _) = queue_of(3, Some(0));
        let p = q.play_next(&[x.clone(), y.clone()]);
        q.set_current(p[1]);
        assert_eq!(q.next_auto(modes), Some(p[0]), "{modes:?}");
        // Replacing the queue forgets them.
        q.replace(&tracks(2), QueueSource::Files);
        assert_eq!(q.current_id(), 0);
        let un = q.up_next(modes, 9);
        assert_eq!(un.rows.len() + un.more, 2);
    }
    // Repeat one: the track repeats; "Play next" waits for the user's Next.
    let (mut q, ids) = queue_of(3, Some(0));
    let p = q.play_next(&tracks(1));
    assert_eq!(q.next_auto(ONE), Some(ids[0]));
    assert_eq!(q.advance(ONE, true), Some(p[0]));
    // Nothing current: "Play next" goes to the top of the queue.
    let (mut q, _) = queue_of(2, None);
    let p = q.play_next(&tracks(1));
    assert_eq!(q.list().index_of(p[0]), Some(0));
    assert_eq!(q.advance(ALL, true), Some(p[0]));
}

#[test]
fn up_next_moves_across_the_wrap_and_out_of_range() {
    // Current in the middle, Repeat all: Up next wraps around.
    let (mut q, ids) = queue_of(4, Some(2));
    assert_eq!(up_titles(&q, ALL), ["T3", "T0", "T1"]);
    assert!(q.move_up_next(ALL, 1, 0));
    assert_eq!(up_titles(&q, ALL), ["T0", "T3", "T1"]);
    assert_eq!(q.next_auto(ALL), Some(ids[0]));
    assert!(q.move_up_next(ALL, 0, 2));
    assert_eq!(up_titles(&q, ALL), ["T3", "T1", "T0"]);
    assert_eq!(q.current_id(), ids[2], "the playing row stays current");
    assert_eq!(q.list().len(), 4);
    // Nothing to do / out of range.
    assert!(!q.move_up_next(ALL, 1, 1));
    assert!(!q.move_up_next(ALL, 0, 3));
    assert!(!q.move_up_next(ALL, 3, 0));
    assert!(!q.remove_up_next(ALL, 3));
    // Repeat off: only the rows after the current one can be moved.
    let (mut q, _) = queue_of(4, Some(2));
    assert_eq!(up_titles(&q, OFF), ["T3"]);
    assert!(!q.move_up_next(OFF, 0, 1));
    assert!(q.remove_up_next(OFF, 0));
    assert!(up_titles(&q, OFF).is_empty());
    assert_eq!(q.next_auto(OFF), None);

    // A "Play next" row dragged below a queue row plays after it.
    let (mut q, ids) = queue_of(4, Some(1));
    let x = q.play_next(&[TrackInfo {
        title: "X".into(),
        path: "/m/x.mp3".into(),
        ..TrackInfo::default()
    }]);
    assert_eq!(up_titles(&q, OFF), ["X", "T2", "T3"]);
    assert!(q.move_up_next(OFF, 0, 1));
    assert_eq!(up_titles(&q, OFF), ["T2", "X", "T3"]);
    assert_eq!(q.advance(OFF, false), Some(ids[2]));
    assert_eq!(q.advance(OFF, false), Some(x[0]));
    assert_eq!(q.advance(OFF, false), Some(ids[3]));
    assert_eq!(q.advance(OFF, false), None);

    // Shuffle: the dragged order becomes the play order.
    let (mut q, _) = queue_of(5, Some(0));
    let p = q.play_next(&tracks(3));
    assert!(q.move_up_next(SHUFFLE_ALL, 2, 0));
    let un = q.up_next(SHUFFLE_ALL, 3);
    let got: Vec<u64> = un.rows.iter().map(|&r| q.list()[r].id).collect();
    assert_eq!(got, [p[2], p[0], p[1]]);
    assert_eq!(q.advance(SHUFFLE_ALL, false), Some(p[2]));
    assert_eq!(q.advance(SHUFFLE_ALL, false), Some(p[0]));
    assert_eq!(q.advance(SHUFFLE_ALL, false), Some(p[1]));
}

// ---------------------------------------------------------------------------
// Playback through the App
// ---------------------------------------------------------------------------

#[test]
fn prev_restarts_after_three_seconds_else_goes_back() {
    let tmp = TempDir::new("edge_prev");
    let a = tmp.path("a.wav");
    let b = tmp.path("b.wav");
    write_wav(&a, 0.5, 8000);
    write_wav(&b, 4.5, 8000);
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    h.app.set_repeat(Repeat::Off);
    h.app.open_paths(&[a.clone(), b.clone()]);
    h.app.next();
    h.render(1.0);
    assert_eq!(now_path(&h.app), Some(b.clone()));
    let early = h.app.position();
    assert!(early > 0.5 && early < PREV_RESTART_SECONDS, "{early}");
    // More than three seconds in: Previous restarts the track.
    h.render(2.5);
    assert!(
        h.app.position() > PREV_RESTART_SECONDS,
        "{}",
        h.app.position()
    );
    h.app.prev();
    h.render(0.1);
    assert_eq!(now_path(&h.app), Some(b.clone()));
    assert_eq!(h.app.state(), PlayState::Playing);
    assert!(h.app.position() < 1.0, "{}", h.app.position());
    // Within the first seconds: the track before.
    h.app.prev();
    assert_eq!(now_path(&h.app), Some(a.clone()));
    assert_eq!(h.app.state(), PlayState::Playing);
    // On the first track with Repeat off there is none: it restarts and
    // keeps playing.
    h.render(0.2);
    h.app.prev();
    h.render(0.1);
    assert_eq!(now_path(&h.app), Some(a.clone()));
    assert_eq!(h.app.state(), PlayState::Playing);
    assert!(h.app.position() < 0.2, "{}", h.app.position());
    // Paused more than three seconds in: Previous goes to the start and
    // stays paused.
    h.app.next();
    h.render(3.4);
    h.app.play_pause();
    h.render(0.1);
    assert_eq!(h.app.state(), PlayState::Paused);
    h.app.prev();
    h.render(0.1);
    assert_eq!(now_path(&h.app), Some(b));
    assert_eq!(h.app.state(), PlayState::Paused);
    assert!(h.app.position() < 0.2, "{}", h.app.position());
}

#[test]
fn next_at_the_end_of_the_queue() {
    let tmp = TempDir::new("edge_next_end");
    let files = wavs(&tmp.0, "t", 3, 0.4);
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    h.app.open_paths(&files);
    // Repeat off: Next on the last track stops and keeps it selected.
    h.app.set_repeat(Repeat::Off);
    h.app.next();
    h.app.next();
    assert_eq!(now_path(&h.app), Some(files[2].clone()));
    h.app.next();
    h.render(0.1);
    assert_eq!(h.app.state(), PlayState::Stopped);
    assert_eq!(now_path(&h.app), Some(files[2].clone()));
    assert!(h.app.up_next(5).rows.is_empty());
    // Play starts that track again.
    h.app.play_pause();
    assert_eq!(h.app.state(), PlayState::Playing);
    assert_eq!(now_path(&h.app), Some(files[2].clone()));
    // Repeat all: Next wraps to the first.
    h.app.set_repeat(Repeat::All);
    h.app.next();
    assert_eq!(now_path(&h.app), Some(files[0].clone()));
    // Repeat one: Next still moves on, and wraps.
    h.app.set_repeat(Repeat::One);
    h.app.next();
    assert_eq!(now_path(&h.app), Some(files[1].clone()));
    h.app.next();
    h.app.next();
    assert_eq!(now_path(&h.app), Some(files[0].clone()));
    // Shuffle with Repeat off: Next always finds a track.
    h.app.set_modes(SHUFFLE_OFF);
    for _ in 0..7 {
        let before = now_path(&h.app);
        h.app.next();
        assert_eq!(h.app.state(), PlayState::Playing);
        assert_ne!(now_path(&h.app), before);
    }
    // Next / Previous with an empty queue do nothing.
    let mut h = Harness::new(&tmp.path("data2"), None);
    h.app.start(&[]);
    h.take();
    h.app.next();
    h.app.prev();
    h.app.stop();
    h.app.seek(3.0);
    h.app.seek_by(-1.0);
    h.app.command(Command::SeekForward);
    h.app.up_next_play(0);
    h.app.up_next_remove(0);
    h.app.up_next_move(0, 1);
    h.app.play_pause(); // nothing to play: no queue, no library
    assert_eq!(h.app.state(), PlayState::Stopped);
    assert!(h.app.now_playing().is_none());
    assert!(!h.app.can_play());
    assert!(!h.take().contains(&AppEvent::TrackChanged));
}

#[test]
fn a_single_track_repeats_or_stops_by_mode() {
    let tmp = TempDir::new("edge_single");
    let f = tmp.path("only.wav");
    write_wav(&f, 0.3, 8000);
    for modes in EVERY_MODE {
        let mut h = Harness::new(&tmp.path("data"), None);
        h.app.start(&[]);
        h.app.set_modes(modes);
        h.app.set_ui_visible(true);
        h.app.open_paths(std::slice::from_ref(&f));
        h.render(1.3);
        if modes == OFF {
            h.pump_until("stop", |a, _| a.state() == PlayState::Stopped);
            // The track stays selected; Play starts it again from 0.
            assert_eq!(now_path(&h.app), Some(f.clone()));
            assert_eq!(h.app.position(), 0.0);
            assert!(!h.host.timers.borrow().contains_key(&Timer::Position));
            h.app.play_pause();
            assert_eq!(h.app.state(), PlayState::Playing);
        } else {
            // It went round several times and is still playing.
            assert_eq!(h.app.state(), PlayState::Playing, "{modes:?}");
            assert!(h.app.position() < 0.31, "{modes:?}: {}", h.app.position());
            assert!(h.host.timers.borrow().contains_key(&Timer::Position));
        }
        assert_eq!(now_path(&h.app), Some(f.clone()), "{modes:?}");
        // One song played many times (that day) is one history row, which
        // counts every round.
        assert_eq!(h.app.history().list().len(), 1, "{modes:?}");
        assert_eq!(h.app.history().plays(0) > 1, modes != OFF, "{modes:?}");
        assert_eq!(h.app.queue().len(), 1);
        h.app.quit();
    }
}

#[test]
fn duplicate_rows_play_one_after_the_other() {
    let tmp = TempDir::new("edge_dupes");
    let f = tmp.path("again.wav");
    write_wav(&f, 0.3, 8000);
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    h.app.set_repeat(Repeat::Off);
    let t = TrackInfo {
        path: f.clone(),
        ..TrackInfo::default()
    };
    h.app
        .play_tracks(&[t.clone(), t.clone(), t.clone()], 0, QueueSource::Files);
    assert_eq!(h.app.queue().len(), 3);
    assert_eq!(h.app.now_playing_row(), Some(0));
    assert_eq!(h.app.up_next(5).rows, [1, 2]);
    let mut rows = vec![0];
    for _ in 0..40 {
        h.render(0.05);
        let r = h.app.now_playing_row().unwrap();
        if rows.last() != Some(&r) {
            rows.push(r);
        }
        if h.app.state() == PlayState::Stopped {
            break;
        }
    }
    assert_eq!(rows, [0, 1, 2], "each copy plays once, in order");
    assert_eq!(h.app.state(), PlayState::Stopped);
    assert_eq!(h.app.history().list().len(), 1);
    // The user's Next / Previous step through the copies too.
    h.app.set_repeat(Repeat::All);
    h.app.next();
    assert_eq!(h.app.now_playing_row(), Some(0));
    h.app.next();
    assert_eq!(h.app.now_playing_row(), Some(1));
    h.app.prev();
    assert_eq!(h.app.now_playing_row(), Some(0));
}

/// A queue of files that cannot be decoded ends stopped in every mode: no
/// endless retry, one failure report per row.
#[test]
fn a_queue_of_undecodable_files_stops_in_every_mode() {
    let tmp = TempDir::new("edge_garbage");
    let bad: Vec<String> = (0..3)
        .map(|i| {
            let f = tmp.path(&format!("bad{i}.wav"));
            std::fs::write(&f, format!("RIFF....not audio {i}")).unwrap();
            f
        })
        .collect();
    for modes in EVERY_MODE {
        let mut h = Harness::new(&tmp.path("data"), None);
        h.app.start(&[]);
        h.app.set_modes(modes);
        h.app.open_paths(&bad);
        let mut settled = false;
        for _ in 0..200 {
            h.render(0.05);
            if h.app.state() == PlayState::Stopped
                && h.app.queue().items().iter().all(|t| !t.playable())
            {
                settled = true;
                break;
            }
        }
        assert!(settled, "{modes:?}: {:?}", h.app.state());
        // It stays stopped.
        h.take();
        for _ in 0..5 {
            h.render(0.05);
        }
        assert_eq!(h.app.state(), PlayState::Stopped, "{modes:?}");
        let ev = h.take();
        assert!(
            !ev.iter().any(|e| matches!(e, AppEvent::TrackFailed { .. })),
            "{modes:?}: still failing after the stop: {ev:?}"
        );
        // Nothing was played, so nothing is in the history.
        assert!(h.app.history().list().is_empty(), "{modes:?}");
        assert!(h.app.up_next(5).rows.is_empty(), "{modes:?}");
        // Play / Next on such a queue do not start a loop either.
        h.app.play_pause();
        h.app.next();
        for _ in 0..40 {
            h.render(0.05);
            if h.app.state() == PlayState::Stopped {
                break;
            }
        }
        assert_eq!(h.app.state(), PlayState::Stopped, "{modes:?}");
        h.app.quit();
    }
}

#[test]
fn missing_files_are_marked_and_skipped() {
    let tmp = TempDir::new("edge_missing");
    let good = wavs(&tmp.0, "ok", 2, 1.2);
    let gone = tmp.path("没有这个文件.flac");
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    h.app.set_repeat(Repeat::Off);
    h.app
        .open_paths(&[good[0].clone(), gone.clone(), good[1].clone()]);
    wait_tags(&mut h);
    // Missing (the tag loader) or Unplayable (the engine tried it first).
    assert!(!h.app.queue()[1].playable());
    assert_eq!(h.app.queue()[1].path, gone);
    // Up next and Next leave it out.
    assert_eq!(h.app.up_next(5).rows, [2]);
    assert_eq!(h.app.up_next(5).more, 0);
    h.render(1.4);
    h.pump_until("second good file", |a, _| {
        now_path(a) == Some(good[1].clone())
    });
    assert_eq!(h.app.state(), PlayState::Playing);
    h.app.prev();
    assert_eq!(now_path(&h.app), Some(good[0].clone()));
    h.app.next();
    assert_eq!(now_path(&h.app), Some(good[1].clone()));
    // Only what was heard is in the history.
    let hist: Vec<&str> = h
        .app
        .history()
        .list()
        .items()
        .iter()
        .map(|t| t.path.as_str())
        .collect();
    assert!(!hist.contains(&gone.as_str()), "{hist:?}");
    // Playing the missing row by hand reports it and moves on to the next
    // row that can play: it never sticks on it.
    let id = h.app.queue()[1].id;
    h.take();
    h.app.play_id(id, 0.0);
    for _ in 0..80 {
        h.render(0.05);
        if now_path(&h.app) != Some(gone.clone()) {
            break;
        }
    }
    assert!(h
        .events
        .iter()
        .any(|e| matches!(e, AppEvent::TrackFailed { path, .. } if *path == gone)));
    assert_eq!(now_path(&h.app), Some(good[1].clone()));
    assert_eq!(h.app.state(), PlayState::Playing);
}

/// The engine opens the next file ahead of time. When the playing track is
/// very short, a next file that cannot be opened fails before the playing
/// one is even heard; playback still goes on with the row after it.
#[test]
fn a_bad_file_after_a_very_short_track_does_not_end_playback() {
    let tmp = TempDir::new("edge_short_then_bad");
    let good = wavs(&tmp.0, "blip", 2, 0.3);
    let gone = tmp.path("nowhere.mp3");
    let junk = tmp.path("junk.wav");
    std::fs::write(&junk, b"RIFF????WAVEnothing useful").unwrap();
    for (bad, modes) in [
        (&gone, OFF),
        (&junk, OFF),
        (&gone, ALL),
        (&junk, ONE),
        (&gone, SHUFFLE_ALL),
    ] {
        let mut h = Harness::new(&tmp.path("data"), None);
        h.app.start(&[]);
        h.app.set_modes(modes);
        h.app
            .open_paths(&[good[0].clone(), bad.clone(), good[1].clone()]);
        // The engine's events alone, in the order it sent them (the tag
        // loader has not said yet that the file is missing).
        let mut reached = false;
        for _ in 0..60 {
            h.app.render_for_test(0.05);
            if modes == ONE {
                // The short track repeats; the bad row is only reached by
                // the user's Next.
                h.app.next();
            }
            if now_path(&h.app) == Some(good[1].clone()) && h.app.state() == PlayState::Playing {
                reached = true;
                break;
            }
        }
        assert!(
            reached,
            "{modes:?} {bad}: {:?} at {:?}",
            h.app.state(),
            now_path(&h.app)
        );
        if modes == OFF || modes == ALL {
            assert!(!h.app.queue()[1].playable(), "{modes:?} {bad}");
        }
        h.app.quit();
    }
}

#[test]
fn seek_and_volume_ignore_nonsense() {
    let tmp = TempDir::new("edge_seek");
    let files = wavs(&tmp.0, "s", 2, 2.0);
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    h.app.set_repeat(Repeat::Off);
    h.app.open_paths(&files);
    h.render(0.3);
    let d = h.app.duration();
    assert!((d - 2.0).abs() < 0.01, "{d}");
    // Beyond the end: clamped to the track (it then ends and the next one
    // starts, as a drag to the end of the bar does).
    h.app.seek(f64::NAN);
    h.render(0.1);
    assert!(
        h.app.position() < 0.3,
        "NaN seeks to the start: {}",
        h.app.position()
    );
    h.app.seek(-5.0);
    h.render(0.1);
    assert!(h.app.position() < 0.3);
    h.app.seek(1.0);
    h.render(0.1);
    let p = h.app.position();
    assert!((1.0..1.3).contains(&p), "{p}");
    h.app.seek_by(-0.5);
    h.render(0.1);
    let p = h.app.position();
    assert!((0.5..0.8).contains(&p), "{p}");
    // The seek keys stop half a second before the end.
    h.app.command(Command::SeekForward);
    h.render(0.05);
    let p = h.app.position();
    assert!((1.5..1.7).contains(&p), "{p}");
    assert_eq!(now_path(&h.app), Some(files[0].clone()));
    h.app.command(Command::SeekBack);
    h.render(0.05);
    assert!(h.app.position() < 0.2);
    h.app.seek(1e9);
    h.render(0.3);
    h.pump_until("next track", |a, _| now_path(a) == Some(files[1].clone()));
    assert_eq!(h.app.state(), PlayState::Playing);

    // Stopped: a seek is remembered (shown paused there) and Play starts
    // from it.
    h.app.stop();
    h.render(0.1);
    assert_eq!(h.app.state(), PlayState::Stopped);
    assert_eq!(h.app.position(), 0.0);
    h.app.seek(1.5);
    assert_eq!(h.app.position(), 1.5);
    assert_eq!(h.app.state(), PlayState::Paused);
    h.app.play_pause();
    h.render(0.1);
    assert_eq!(h.app.state(), PlayState::Playing);
    let p = h.app.position();
    assert!((1.5..1.8).contains(&p), "{p}");
    // Stop forgets a remembered position.
    h.app.stop();
    h.app.seek(1.0);
    h.app.stop();
    assert_eq!((h.app.state(), h.app.position()), (PlayState::Stopped, 0.0));

    // Volume: NaN and infinities are ignored, the rest is clamped.
    h.app.set_volume(0.4);
    h.app.set_volume(f32::NAN);
    h.app.set_volume(f32::INFINITY);
    assert!((h.app.volume() - 0.4).abs() < 1e-6);
    h.app.set_volume(7.0);
    assert_eq!(h.app.volume(), 1.0);
    h.app.command(Command::VolumeUp);
    assert_eq!(h.app.volume(), 1.0);
    h.app.set_volume(-2.0);
    assert_eq!(h.app.volume(), 0.0);
    h.app.command(Command::VolumeDown);
    assert_eq!(h.app.volume(), 0.0);
    // Mute keeps the level; volume 0 does not unmute.
    h.app.set_volume(0.6);
    h.app.set_muted(true);
    assert!((h.app.volume() - 0.6).abs() < 1e-6);
    h.app.set_volume(0.0);
    assert!(h.app.muted());
}

#[test]
fn position_timer_follows_state_and_visibility() {
    let tmp = TempDir::new("edge_timer");
    let files = wavs(&tmp.0, "p", 1, 1.0);
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    let ticking = |h: &Harness| h.host.timers.borrow().contains_key(&Timer::Position);
    h.app.open_paths(&files);
    h.render(0.1);
    assert!(!ticking(&h), "hidden: no ticks");
    h.app.set_ui_visible(true);
    assert!(ticking(&h));
    h.take();
    h.app.on_timer(Timer::Position);
    h.app.on_timer(Timer::Position);
    // Several ticks before the UI looks: only the latest position is kept.
    let ev = h.take();
    assert_eq!(
        ev.iter()
            .filter(|e| matches!(e, AppEvent::Position { .. }))
            .count(),
        1,
        "{ev:?}"
    );
    h.app.play_pause();
    h.render(0.1);
    assert_eq!(h.app.state(), PlayState::Paused);
    assert!(!ticking(&h), "paused: no ticks");
    // A stray tick while paused changes nothing.
    h.take();
    h.app.on_timer(Timer::Position);
    assert!(h.take().is_empty());
    h.app.play_pause();
    assert!(ticking(&h));
    h.app.stop();
    assert!(!ticking(&h));
    h.app.play_pause();
    assert!(ticking(&h));
    h.app.quit();
    assert!(!ticking(&h));
    assert!(h.host.timers.borrow().is_empty());
}

/// A "track started" the engine sent just before the user pressed Next, and
/// that the UI thread sees only afterwards, must not bring the skipped track
/// back: a second Next would land on the same track again.
#[test]
fn a_late_start_of_a_skipped_track_is_ignored() {
    let tmp = TempDir::new("edge_late_start");
    let files: Vec<String> = ["a.wav", "b.wav", "c.wav"]
        .iter()
        .map(|n| {
            let p = tmp.path(n);
            write_wav(&p, 0.5, 8000);
            p
        })
        .collect();
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    h.app.open_paths(&files);
    let first = h.app.queue.current_id();
    h.app.next();
    // The order is forced: the old track's start is handled after Next.
    h.app
        .on_engine_event(EngineEvent::TrackStarted { id: first });
    assert_eq!(now_path(&h.app), Some(files[1].clone()));
    assert!(h.app.history().list().is_empty(), "never really played");
    h.app.next();
    assert_eq!(now_path(&h.app), Some(files[2].clone()));
    // The track asked for does start, and is recorded.
    h.render(0.1);
    assert_eq!(now_path(&h.app), Some(files[2].clone()));
    assert_eq!(h.app.history().list().len(), 1);
    // Going back to the skipped one still works.
    h.app.play_id(first, 0.0);
    h.render(0.1);
    assert_eq!(now_path(&h.app), Some(files[0].clone()));
    assert_eq!(h.app.history().list().len(), 2);
}

/// The same with Next on the last track, which stops: the last track stays
/// selected (and is what the session remembers).
#[test]
fn a_late_start_after_stop_changes_nothing() {
    let tmp = TempDir::new("edge_late_stop");
    let files = wavs(&tmp.0, "t", 2, 0.4);
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    h.app.open_paths(&files);
    h.app.set_repeat(Repeat::Off);
    let first = h.app.queue.current_id();
    h.app.next();
    h.app.next(); // the end: stops
    h.app
        .on_engine_event(EngineEvent::TrackStarted { id: first });
    assert_eq!(now_path(&h.app), Some(files[1].clone()));
    assert_eq!(h.app.state(), PlayState::Stopped);
}

/// Quitting writes everything before it waits for the sound device, which
/// may hang.
#[test]
fn quit_saves_before_it_waits_for_the_device() {
    use wp_audio::output::{DeviceEvents, Output, OutputError, Renderer, StartError};
    struct Device(std::sync::mpsc::Sender<bool>, String);
    impl Output for Device {
        fn open(&mut self, _: DeviceEvents) -> Result<u32, OutputError> {
            Ok(8000)
        }
        fn start(&mut self, _: Renderer) -> Result<(), StartError> {
            unreachable!("never played")
        }
        fn stop(&mut self) -> Option<Renderer> {
            None
        }
        fn close(&mut self) {
            let ini = std::fs::read_to_string(&self.1).unwrap_or_default();
            let _ = self.0.send(ini.contains("playback.volume=0.25"));
        }
    }
    let tmp = TempDir::new("edge_quit_order");
    let data = tmp.path("data");
    let ini = paths::join(&data, "settings.ini");
    let (tx, rx) = std::sync::mpsc::channel();
    let cfg = AppConfig::new(data, EngineOptions::device(Box::new(Device(tx, ini))));
    let host = Harness::new(&tmp.path("unused"), None).host;
    let mut app = App::new(cfg, host);
    app.start(&[]);
    app.set_volume(0.25);
    app.quit();
    assert!(rx.recv().unwrap(), "saved after the device was closed");
}

/// Lyrics found for a track the user has already skipped past are not shown
/// for the next one.
#[test]
fn lyrics_of_a_skipped_track_are_dropped() {
    let tmp = TempDir::new("edge_lyrics");
    let with = tmp.path("带歌词.wav");
    let without = tmp.path("plain.wav");
    write_wav(&with, 0.5, 8000);
    write_wav(&without, 0.5, 8000);
    std::fs::write(tmp.path("带歌词.lrc"), "[00:00.00]虚构的一行\n").unwrap();
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    for _ in 0..5 {
        h.app.open_paths(&[with.clone(), without.clone()]);
        h.app.next(); // before the lyrics thread of the first reports
        h.pump_until("lyrics", |a, _| !a.lyrics_loading());
        // Give the first track's (stale) loader time to report as well.
        std::thread::sleep(std::time::Duration::from_millis(30));
        h.pump();
        assert_eq!(now_path(&h.app), Some(without.clone()));
        assert!(h.app.lyrics().is_none());
        assert_eq!(h.app.lyric_line(), None);
        assert_eq!(h.app.lyrics_file_hint().as_deref(), Some("plain.lrc"));
    }
    h.app.prev();
    h.pump_until("lyrics", |a, _| !a.lyrics_loading());
    assert_eq!(h.app.lyrics().unwrap().lines.len(), 1);

    // The same, with the order forced: the loader of the track playing now
    // has answered, the UI thread has not looked yet, and then the loader
    // of the skipped track answers.
    h.app.open_paths(&[with.clone(), without.clone()]);
    h.app.next();
    let gen = h.app.lyrics_gen;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !matches!(*lock(&h.app.inbox.lyrics), Some((g, _)) if g == gen) {
        assert!(std::time::Instant::now() < end, "the loader never answered");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let stale = wp_core::lrc::parse_lrc("[00:00.00]虚构的一行\n");
    h.app.inbox.post_lyrics(gen - 1, Some(stale));
    h.pump();
    assert!(
        !h.app.lyrics_loading(),
        "the answer for the playing track was lost"
    );
    assert!(h.app.lyrics().is_none());
    // And the other way round: a late old answer after the new one was
    // taken changes nothing.
    h.app.inbox.post_lyrics(gen - 1, None);
    h.pump();
    assert!(!h.app.lyrics_loading());
    assert!(h.app.lyrics().is_none());
}

// ---------------------------------------------------------------------------
// Playlists on disk
// ---------------------------------------------------------------------------

fn playlist_names(a: &App) -> Vec<String> {
    a.playlists().iter().map(|l| l.list.name.clone()).collect()
}

fn sort_by_title(app: &mut App, id: PlaylistId) -> bool {
    let titles = list_titles(app, id);
    let mut order: Vec<usize> = (0..titles.len()).collect();
    order.sort_by(|&a, &b| titles[a].cmp(&titles[b]));
    app.set_playlist_order(id, &order)
}

fn list_titles(a: &App, id: PlaylistId) -> Vec<String> {
    a.playlist(id)
        .unwrap()
        .list
        .items()
        .iter()
        .map(|t| track_title(t).to_owned())
        .collect()
}

/// Names are free text: they live in the settings, the file is `<n>.m3u8`.
#[test]
fn playlist_names_with_any_characters_and_collisions() {
    let tmp = TempDir::new("edge_pl_names");
    let data = tmp.path("data");
    let names = [
        "a/b\\c:*?\"<>|",
        "深夜 🌙 歌单",
        "..",
        "CON",
        "#not a comment",
        "key=value",
        "two\nlines",
        "trailing dot.",
        "Twin",
        "Twin",
    ];
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    let ids: Vec<PlaylistId> = names.iter().map(|n| h.app.create_playlist(n)).collect();
    assert_eq!(playlist_names(&h.app), names);
    // Two lists may share a name; they stay two lists with their own rows.
    assert_ne!(ids[8], ids[9]);
    assert!(h.app.add_to_playlist(ids[9], &tracks(2)));
    assert!(h.app.playlist(ids[8]).unwrap().list.is_empty());
    // Renaming onto another list's name is allowed too; onto its own
    // (also with spaces around) or to nothing is not a change.
    assert!(h.app.rename_playlist(ids[3], "深夜 🌙 歌单"));
    assert!(!h.app.rename_playlist(ids[3], "  深夜 🌙 歌单\t"));
    assert!(!h.app.rename_playlist(ids[3], " \t "));
    assert_eq!(h.app.playlist(ids[3]).unwrap().list.name, "深夜 🌙 歌单");
    // Only numbered files are written, whatever the names.
    let pdir = paths::join(&data, "playlists");
    let mut files: Vec<String> = paths::list_files(&pdir, true, |_| true)
        .iter()
        .map(|f| paths::filename(f).to_owned())
        .collect();
    files.sort_by_key(|f| paths::stem(f).parse::<u32>().unwrap());
    let want: Vec<String> = (1..=10).map(|n| format!("{n}.m3u8")).collect();
    assert_eq!(files, want);
    assert!(paths::list_files(&data, false, |_| true)
        .iter()
        .all(|f| paths::filename(f) != "c" && !paths::filename(f).contains("CON")));
    h.app.quit();
    drop(h);

    let h = Harness::new(&data, None);
    let mut want: Vec<&str> = names.to_vec();
    want[3] = "深夜 🌙 歌单";
    assert_eq!(playlist_names(&h.app), want);
    assert_eq!(h.app.playlists()[9].list.len(), 2);
    assert!(h.app.playlists()[8].list.is_empty());
}

#[test]
fn playlist_calls_on_unknown_lists_and_rows_change_nothing() {
    let tmp = TempDir::new("edge_pl_noop");
    let data = tmp.path("data");
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    let id = h.app.create_playlist("Real");
    assert!(h.app.add_to_playlist(id, &tracks(3)));
    h.app.on_timer(Timer::SavePlaylists);
    h.take();
    let file = paths::join(&data, "playlists/1.m3u8");
    let before = file_bytes(&file);
    let ghost = PlaylistId(4242);
    assert!(!h.app.rename_playlist(ghost, "x"));
    assert!(!h.app.delete_playlist(ghost));
    assert!(!h.app.move_playlist(ghost, 0));
    assert!(!h.app.add_to_playlist(ghost, &tracks(1)));
    assert!(!h.app.add_to_playlist(id, &[]));
    assert!(!h.app.remove_rows(ListRef::User(ghost), &[0]));
    assert!(!h.app.remove_rows(ListRef::User(id), &[3, 99]));
    assert!(!h.app.remove_rows(ListRef::User(id), &[]));
    assert!(!h.app.remove_rows(ListRef::History, &[0]));
    assert!(!h.app.move_rows(ghost, &[0], 1));
    assert!(!h.app.move_rows(id, &[0], 0)); // already there
    assert!(!h.app.move_rows(id, &[7], 0));
    assert!(!h.app.move_rows(id, &[], 2));
    assert!(!h.app.set_playlist_order(ghost, &[1, 0]));
    assert!(!h.app.move_playlist(id, 0));
    assert!(!h.app.move_playlist(id, 99)); // the only list: stays first
    assert!(h.app.export_playlist(ghost, &tmp.path("out.m3u8")).is_err());
    assert!(!paths::exists(&tmp.path("out.m3u8")));
    h.app.show_playlist(ghost);
    h.app.play_list_rows(ListRef::User(ghost), &[0], 0);
    h.app.play_list_rows(ListRef::User(id), &[9, 10], 0); // no such rows
    h.app.clear_history();
    assert!(h.app.list(ListRef::User(ghost)).is_none());
    assert!(h.app.list_rows(ListRef::User(ghost)).is_empty());
    // Nothing changed: no events, no save pending, the file untouched.
    let ev = h.take();
    assert!(ev.is_empty(), "{ev:?}");
    assert!(!h.host.timers.borrow().contains_key(&Timer::SavePlaylists));
    assert_eq!(list_titles(&h.app, id), ["T0", "T1", "T2"]);
    assert_eq!(file_bytes(&file), before);
    assert!(h.app.now_playing().is_none());
    // Out-of-range rows next to valid ones: the valid ones are handled.
    assert!(h.app.remove_rows(ListRef::User(id), &[1, 50]));
    assert_eq!(list_titles(&h.app, id), ["T0", "T2"]);
    // A list moved past the end goes last.
    let other = h.app.create_playlist("Other");
    assert!(h.app.move_playlist(id, 99));
    assert_eq!(playlist_names(&h.app), ["Other", "Real"]);
    assert!(h.app.playlist(other).is_some());
}

/// Edits are written two seconds after the last one, not at once; a later
/// edit restarts the delay; quitting writes what is pending.
#[test]
fn playlist_edits_are_saved_after_the_delay_and_on_quit() {
    let tmp = TempDir::new("edge_pl_delay");
    let data = tmp.path("data");
    let songs = wavs(&tmp.path("songs"), "song", 4, 1.0);
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    let id = h.app.create_playlist("Order");
    let file = paths::join(&data, "playlists/1.m3u8");
    let empty = file_bytes(&file);
    let as_tracks: Vec<TrackInfo> = songs
        .iter()
        .map(|p| TrackInfo {
            path: p.clone(),
            ..TrackInfo::default()
        })
        .collect();
    assert!(h.app.add_to_playlist(id, &as_tracks));
    assert_eq!(
        h.host.timers.borrow().get(&Timer::SavePlaylists),
        Some(&SAVE_DELAY_MS)
    );
    assert_eq!(file_bytes(&file), empty, "not written before the delay");
    // Each further edit asks for the full delay again.
    for step in 0..3 {
        h.host.timers.borrow_mut().clear();
        match step {
            0 => assert!(h.app.move_rows(id, &[3], 0)),    // 4 1 2 3
            1 => assert!(h.app.move_rows(id, &[1, 2], 4)), // 4 3 1 2
            _ => assert!(h.app.remove_rows(ListRef::User(id), &[1])), // 4 1 2
        }
        assert_eq!(
            h.host.timers.borrow().get(&Timer::SavePlaylists),
            Some(&SAVE_DELAY_MS),
            "step {step}"
        );
        assert_eq!(file_bytes(&file), empty);
    }
    assert_eq!(list_titles(&h.app, id), ["song4", "song1", "song2"]);
    wait_tags(&mut h);
    h.app.on_timer(Timer::SavePlaylists);
    assert!(!h.host.timers.borrow().contains_key(&Timer::SavePlaylists));
    let saved = playlist_io::load_playlist_file(&file).unwrap();
    let saved: Vec<&str> = saved.iter().map(|e| paths::filename(&e.path)).collect();
    assert_eq!(saved, ["song4.wav", "song1.wav", "song2.wav"]);
    let text = String::from_utf8(file_bytes(&file)).unwrap();

    // A timer that fires with nothing to save writes nothing.
    std::fs::write(&file, format!("{text}# kept\n")).unwrap();
    h.app.on_timer(Timer::SavePlaylists);
    h.app.save_state();
    assert!(String::from_utf8(file_bytes(&file))
        .unwrap()
        .ends_with("# kept\n"));

    // An edit that is still waiting when the app quits is written by quit.
    assert!(sort_by_title(&mut h.app, id));
    assert!(h.app.move_rows(id, &[0], 3));
    assert!(h.host.timers.borrow().contains_key(&Timer::SavePlaylists));
    h.app.quit();
    assert!(h.host.timers.borrow().is_empty());
    drop(h);
    let mut h = Harness::new(&data, None);
    let id = h.app.playlists()[0].id;
    assert_eq!(list_titles(&h.app, id), ["song2", "song4", "song1"]);
    // Loading is not an edit.
    h.app.start(&[]);
    wait_tags(&mut h);
    assert!(!h.host.timers.borrow().contains_key(&Timer::SavePlaylists));
    assert!(!h.app.playlists()[0].list.is_modified());
}

/// Reading tags (or finding a file missing) after start is not an edit: the
/// user's playlist files and the history are not rewritten for it. A list
/// whose saved title turns out to be different is.
#[test]
fn lists_are_rewritten_only_when_what_they_store_changes() {
    let tmp = TempDir::new("edge_pl_norewrite");
    let data = tmp.path("data");
    let pdir = paths::join(&data, "playlists");
    paths::create_dirs(&pdir).unwrap();
    let plain = tmp.path("ext/plain.wav");
    write_wav(&plain, 1.0, 8000);
    let gone = tmp.path("ext/gone.wav");
    let tagged = tmp.path("ext/tagged.wav");
    write_wav_tagged(
        &tagged,
        1.0,
        8000,
        "Lantern Harbour",
        "The Paper Kites Club",
        "Tidewater",
    );
    // Our marker comment is lost by any rewrite.
    let stable = format!(
        "#EXTM3U\n# marker\n#EXTINF:1,Imagined Artist - Imagined Title\n{plain}\n#EXTINF:7,Nobody - Lost Song\n{gone}\n"
    );
    let retitled = format!("#EXTM3U\n# marker\n#EXTINF:1,Old Artist - Old Title\n{tagged}\n");
    let stable_file = paths::join(&pdir, "1.m3u8");
    let retitled_file = paths::join(&pdir, "2.m3u8");
    let history_file = paths::join(&data, "history.m3u8");
    std::fs::write(&stable_file, &stable).unwrap();
    std::fs::write(&retitled_file, &retitled).unwrap();
    std::fs::write(&history_file, &stable).unwrap();
    std::fs::write(
        paths::join(&data, "settings.ini"),
        "playlists.name.1=Stable\nplaylists.name.2=Retitled\nplaylists.order=1|2\n",
    )
    .unwrap();

    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    wait_tags(&mut h);
    wait_scan(&mut h);
    let ev = h.take();
    let (one, two) = (h.app.playlists()[0].id, h.app.playlists()[1].id);
    // The rows were looked at: the views are told.
    assert!(ev.contains(&AppEvent::PlaylistContent(ListRef::User(one))));
    assert!(ev.contains(&AppEvent::PlaylistContent(ListRef::History)));
    let l = &h.app.playlist(one).unwrap().list;
    assert_eq!(l[0].state, TrackState::Loaded);
    assert_eq!(l[0].title, "Imagined Title"); // an untagged file keeps its hints
    assert!((l[0].duration - 1.0).abs() < 0.01);
    assert_eq!(l[1].state, TrackState::Missing);
    assert_eq!(l[1].title, "Lost Song");
    assert!(!l.is_modified());
    assert!(!h.app.history().is_dirty());
    assert_eq!(h.app.history().list()[1].state, TrackState::Missing);
    // Tags arriving do not ask for a save …
    assert!(!h.host.timers.borrow().contains_key(&Timer::SavePlaylists));
    // … and neither a save timer nor a session save writes these files.
    h.app.on_timer(Timer::SavePlaylists);
    h.app.save_state();
    assert_eq!(String::from_utf8(file_bytes(&stable_file)).unwrap(), stable);
    assert_eq!(
        String::from_utf8(file_bytes(&history_file)).unwrap(),
        stable
    );
    assert!(!paths::exists(&paths::join(&data, TIMES_FILE_NAME)));

    // The other list's file said "Old Title"; the file's tags say otherwise.
    let l = &h.app.playlist(two).unwrap().list;
    assert_eq!(
        (
            l[0].title.as_str(),
            l[0].artist.as_str(),
            l[0].album.as_str()
        ),
        ("Lantern Harbour", "The Paper Kites Club", "Tidewater")
    );
    let text = String::from_utf8(file_bytes(&retitled_file)).unwrap();
    assert!(
        text.contains("The Paper Kites Club - Lantern Harbour"),
        "{text}"
    );
    assert!(text.contains("#EXTALB:Tidewater"), "{text}");
    assert!(!text.contains("# marker") && !text.contains("Old Title"));
    assert!(!h.app.playlist(two).unwrap().list.is_modified());

    // Quitting leaves the untouched ones alone as well.
    h.app.quit();
    drop(h);
    assert_eq!(String::from_utf8(file_bytes(&stable_file)).unwrap(), stable);
    assert_eq!(
        String::from_utf8(file_bytes(&history_file)).unwrap(),
        stable
    );
    // And the next start, now that every tag is cached.
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    wait_tags(&mut h);
    h.app.quit();
    drop(h);
    assert_eq!(String::from_utf8(file_bytes(&stable_file)).unwrap(), stable);
    assert_eq!(String::from_utf8(file_bytes(&retitled_file)).unwrap(), text);
}

#[test]
fn damaged_playlist_folder_still_loads() {
    let tmp = TempDir::new("edge_pl_damaged");
    let data = tmp.path("data");
    let pdir = paths::join(&data, "playlists");
    paths::create_dirs(&pdir).unwrap();
    let nl = if cfg!(windows) { "\r\n" } else { "\n" };
    std::fs::write(
        paths::join(&pdir, "1.m3u8"),
        format!("#EXTM3U{nl}#EXTINF:3,Ada - Good Row{nl}good.mp3{nl}"),
    )
    .unwrap();
    // Not text at all; cut off in the middle of a line; not a playlist.
    std::fs::write(
        paths::join(&pdir, "2.m3u8"),
        [0u8, 159, 146, 150, 255, 254, 0, 10, 13, 0],
    )
    .unwrap();
    std::fs::write(
        paths::join(&pdir, "3.m3u8"),
        b"#EXTM3U\n#EXTINF:12,Half - Writ".as_slice(),
    )
    .unwrap();
    std::fs::write(paths::join(&pdir, "4.m3u8"), b"").unwrap();
    std::fs::write(paths::join(&pdir, "notes.txt"), b"not a playlist").unwrap();
    paths::create_dirs(&paths::join(&pdir, "5.m3u8")).unwrap(); // a folder
    std::fs::write(
        paths::join(&data, "settings.ini"),
        // "9" has no file; "1" is listed twice; empty parts.
        "playlists.order=9||1|1|3|\nplaylists.name.9=Lost file\nplaylists.name.1=Kept\n",
    )
    .unwrap();
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    let names = playlist_names(&h.app);
    assert_eq!(names[..3], ["Lost file", "Kept", "3"], "{names:?}");
    assert_eq!(names.iter().filter(|n| *n == "Kept").count(), 1);
    assert!(names.contains(&"2".to_owned()) && names.contains(&"4".to_owned()));
    assert!(!names.contains(&"notes".to_owned()));
    let kept = h.app.playlists()[1].id;
    assert_eq!(list_titles(&h.app, kept), ["Good Row"]);
    // The list whose file is gone is empty, usable, and gets its file back.
    let lost = h.app.playlists()[0].id;
    assert!(h.app.playlist(lost).unwrap().list.is_empty());
    assert!(h.app.add_to_playlist(lost, &tracks(1)));
    h.app.on_timer(Timer::SavePlaylists);
    assert_eq!(
        playlist_io::load_playlist_file(&paths::join(&pdir, "9.m3u8"))
            .unwrap()
            .len(),
        1
    );
    // A new list does not take the number of any file or list that exists.
    let n = h.app.create_playlist("Fresh");
    assert_eq!(h.app.playlist(n).unwrap().key, "10");
    h.app.quit();
    // Nothing of the user's was deleted or emptied by loading it.
    assert!(file_bytes(&paths::join(&pdir, "1.m3u8")).starts_with(b"#EXTM3U"));
    assert_eq!(
        file_bytes(&paths::join(&pdir, "notes.txt")),
        b"not a playlist"
    );
    assert!(paths::is_dir(&paths::join(&pdir, "5.m3u8")));
    assert_eq!(file_bytes(&paths::join(&pdir, "2.m3u8")).len(), 10);
}

#[test]
fn editing_or_deleting_the_playlist_that_is_playing() {
    let tmp = TempDir::new("edge_pl_playing");
    let data = tmp.path("data");
    let files = wavs(&tmp.path("m"), "track", 3, 0.5);
    let as_tracks: Vec<TrackInfo> = files
        .iter()
        .map(|p| TrackInfo {
            path: p.clone(),
            ..TrackInfo::default()
        })
        .collect();
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    let id = h.app.new_playlist_with("Evening", &as_tracks);
    let other = h.app.create_playlist("Other");
    h.app.play_list_rows(ListRef::User(id), &[0, 1, 2], 1);
    h.render(0.1);
    assert_eq!(now_path(&h.app), Some(files[1].clone()));
    assert_eq!(h.app.queue_source_name(), Some("Evening"));
    // Renaming it renames "Playing from".
    h.take();
    assert!(h.app.rename_playlist(id, "Night"));
    assert_eq!(h.app.queue_source_name(), Some("Night"));
    assert!(h.take().contains(&AppEvent::QueueChanged));
    // Removing the playing row from the playlist, or reordering it, does
    // not disturb what is playing: the queue is its own copy.
    assert!(h.app.remove_rows(ListRef::User(id), &[1]));
    assert!(h.app.move_rows(id, &[1], 0));
    h.render(0.1);
    assert_eq!(h.app.state(), PlayState::Playing);
    assert_eq!(now_path(&h.app), Some(files[1].clone()));
    assert_eq!(h.app.queue().len(), 3);
    assert_eq!(h.app.up_next(5).rows, [2, 0]);
    assert_eq!(list_titles(&h.app, id), ["track3", "track1"]);
    // Moving the playlist in the picker keeps it the source; the session
    // stores its new place.
    assert!(h.app.move_playlist(id, 1));
    h.app.save_state();
    assert_eq!(h.app.settings().get_int("session.source.playlist", -1), 1);
    // Deleting it: the music goes on, "Playing from" becomes Files, and the
    // Playlist tab shows the list that is left.
    h.app.show_playlist(id);
    assert!(h.app.delete_playlist(id));
    h.render(0.1);
    assert_eq!(h.app.state(), PlayState::Playing);
    assert_eq!(now_path(&h.app), Some(files[1].clone()));
    assert_eq!(h.app.queue_source(), &QueueSource::Files);
    assert_eq!(h.app.queue_source_name(), None);
    assert_eq!(h.app.nav().playlist, Some(other));
    assert!(!paths::exists(&paths::join(&data, "playlists/1.m3u8")));
    h.app.save_state();
    assert_eq!(h.app.settings().get_int("session.source.kind", 0), 4);
    assert_eq!(h.app.settings().get_int("session.source.playlist", 0), -1);
    // The track after it still plays.
    h.render(0.6);
    h.pump_until("next", |a, _| now_path(a) == Some(files[2].clone()));
    // The deleted list does not come back on the next start.
    h.app.quit();
    drop(h);
    let h = Harness::new(&data, None);
    assert_eq!(playlist_names(&h.app), ["Other"]);
}

#[test]
fn a_new_playlist_without_a_name_takes_the_album_s() {
    let tmp = TempDir::new("edge_pl_album_name");
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    let with_album = |i: usize, album: &str| TrackInfo {
        album: album.into(),
        ..tracks(i + 1).pop().unwrap()
    };
    let same = [with_album(0, "Tidewater"), with_album(1, "Tidewater")];
    let mixed = [with_album(0, "Tidewater"), with_album(1, "Small Hours")];
    let a = h.app.new_playlist_with("", &same);
    let b = h.app.new_playlist_with("  ", &mixed);
    let c = h.app.new_playlist_with(" Given ", &same);
    let d = h.app.new_playlist_with("", &[]);
    assert_eq!(
        playlist_names(&h.app),
        ["Tidewater", "New playlist", "Given", "New playlist"]
    );
    assert_eq!(h.app.playlist(a).unwrap().list.len(), 2);
    assert_eq!(h.app.playlist(b).unwrap().list.len(), 2);
    assert_eq!(h.app.playlist(c).unwrap().list.len(), 2);
    assert!(h.app.playlist(d).unwrap().list.is_empty());
    // The rows are copies: the same song may be in many lists, each row
    // with its own id.
    let ids: std::collections::HashSet<u64> = [a, b, c]
        .iter()
        .flat_map(|id| {
            h.app
                .playlist(*id)
                .unwrap()
                .list
                .items()
                .iter()
                .map(|t| t.id)
        })
        .collect();
    assert_eq!(ids.len(), 6);
}

// ---------------------------------------------------------------------------
// History through the App
// ---------------------------------------------------------------------------

#[test]
fn history_through_the_app_dedups_persists_and_edits() {
    let tmp = TempDir::new("edge_hist_app");
    let data = tmp.path("data");
    let files = wavs(&tmp.path("m"), "h", 3, 0.6);
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    h.app.open_paths(&files);
    h.render(0.1);
    h.app.next();
    h.render(0.1);
    h.app.prev();
    h.render(0.1);
    // h1, h2, h1 again: two rows, the replayed one on top.
    let order = |a: &App| -> Vec<String> {
        a.history()
            .list()
            .items()
            .iter()
            .map(|t| paths::stem(&t.path).to_owned())
            .collect()
    };
    assert_eq!(order(&h.app), ["h1", "h2"]);
    let plays = |a: &App| [0, 1].map(|r| a.history().plays(r));
    assert_eq!(plays(&h.app), [2, 1], "also when skipped right away");
    assert!(h.app.history().played_at(0).is_some());
    assert!(h.app.history().played_at(1).is_some());
    assert!(h.app.history().played_at(0) >= h.app.history().played_at(1));
    // Pausing, resuming and seeking are not new plays. (The tags are read
    // in the background, which changes the rows too.)
    wait_tags(&mut h);
    let before = h.app.history().list().version();
    h.app.play_pause();
    h.render(0.05);
    h.app.play_pause();
    h.app.seek(0.3);
    h.render(0.05);
    assert_eq!(order(&h.app), ["h1", "h2"]);
    assert_eq!(h.app.history().list().version(), before);
    assert_eq!(plays(&h.app), [2, 1]);
    // Written after the delay, with absolute paths (the history must not
    // depend on where the data folder is).
    assert!(h.host.timers.borrow().contains_key(&Timer::SavePlaylists));
    h.app.on_timer(Timer::SavePlaylists);
    let text = String::from_utf8(file_bytes(&paths::join(&data, "history.m3u8"))).unwrap();
    assert!(
        text.contains(&files[0]) && text.contains(&files[1]),
        "{text}"
    );
    assert!(!text.contains(&files[2]));
    h.app.next();
    h.app.next();
    h.render(0.1);
    assert_eq!(order(&h.app), ["h3", "h1", "h2"]);
    h.app.quit();
    drop(h);

    // The next run shows the same rows and times.
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    wait_tags(&mut h);
    assert_eq!(order(&h.app), ["h3", "h1", "h2"]);
    assert!((0..3).all(|r| h.app.history().played_at(r).is_some()));
    assert_eq!(plays(&h.app), [1, 2]);
    // h3 is back, paused: that is not a play, going on with it is.
    assert_eq!(h.app.state(), PlayState::Paused);
    h.render(0.05);
    assert_eq!(plays(&h.app), [1, 2]);
    h.take();
    h.app.play_pause();
    // (A busy computer may need more than one try to start it.)
    for _ in 0..10 {
        h.render(0.03);
        if plays(&h.app) != [1, 2] {
            break;
        }
    }
    assert_eq!(plays(&h.app), [2, 2]);
    assert_eq!(order(&h.app), ["h3", "h1", "h2"]);
    assert!(h
        .take()
        .contains(&AppEvent::PlaylistContent(ListRef::History)));
    // Remove one row, then clear.
    h.take();
    assert!(h.app.remove_rows(ListRef::History, &[1, 77]));
    assert_eq!(order(&h.app), ["h3", "h2"]);
    assert!(h
        .take()
        .contains(&AppEvent::PlaylistContent(ListRef::History)));
    h.app.on_timer(Timer::SavePlaylists);
    let text = String::from_utf8(file_bytes(&paths::join(&data, "history.m3u8"))).unwrap();
    assert!(!text.contains(&files[0]));
    let times = String::from_utf8(file_bytes(&paths::join(&data, TIMES_FILE_NAME))).unwrap();
    // The header, h3 with its count, h2.
    assert_eq!(times.lines().count(), 4, "{times}");
    assert!(!times.contains(&files[0]));
    // Playing from the history: the queue is a copy, the source is History.
    h.app.play_list_rows(ListRef::History, &[0, 1], 1);
    assert_eq!(h.app.queue_source(), &QueueSource::List(ListRef::History));
    h.render(0.1);
    // Its rows stand still, and the file has the play already.
    assert_eq!(order(&h.app), ["h3", "h2"]);
    assert_eq!(h.app.queue().len(), 2);
    h.app.save_state();
    let saved = String::from_utf8(file_bytes(&paths::join(&data, "history.m3u8"))).unwrap();
    let at = |f: &str| saved.find(f).unwrap();
    assert!(at(&files[1]) < at(&files[2]), "{saved}");
    // Another start from there leaves them; a song from elsewhere does not.
    h.app.play_list_rows(ListRef::History, &[0, 1], 1);
    assert_eq!(order(&h.app), ["h3", "h2"]);
    let elsewhere = h.app.history().list().items()[..1].to_vec();
    h.app.play_tracks(&elsewhere, 0, QueueSource::Songs);
    assert_eq!(order(&h.app), ["h2", "h3"]);
    h.app.play_list_rows(ListRef::History, &[0, 1], 0);
    h.render(0.1);
    h.app.save_state();
    assert_eq!(h.app.settings().get_int("session.source.kind", 0), 3);
    assert_eq!(h.app.settings().get_int("session.source.playlist", 0), -2);
    h.app.clear_history();
    h.app.clear_history();
    assert!(h.app.history().list().is_empty());
    assert_eq!(
        h.app.state(),
        PlayState::Playing,
        "clearing does not stop the music"
    );
    assert_eq!(h.app.queue().len(), 2);
    h.app.quit();
    drop(h);
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    assert!(h.app.history().list().is_empty());
    // … and the restored queue still says where it came from.
    assert_eq!(h.app.queue_source(), &QueueSource::List(ListRef::History));
    assert_eq!(h.app.queue().len(), 2);
}

/// A file opened from Explorer starts playing before its tags are read. The
/// history keeps its own copy of the row: it gets the tags as well.
#[test]
fn history_row_of_a_file_played_before_its_tags_were_read() {
    let tmp = TempDir::new("edge_hist_tags");
    let f = tmp.path("in/untitled-07.wav");
    write_wav_tagged(&f, 0.5, 8000, "Glass Orchard", "Mara Venn", "Small Hours");
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    h.app.open_paths(std::slice::from_ref(&f));
    // The engine's events only: the track starts, tags not handled yet.
    h.app.render_for_test(0.1);
    assert_eq!(h.app.history().list().len(), 1);
    wait_tags(&mut h);
    let q = &h.app.queue()[0];
    assert_eq!(
        (q.title.as_str(), q.artist.as_str()),
        ("Glass Orchard", "Mara Venn")
    );
    let row = &h.app.history().list()[0];
    assert_eq!(
        (row.title.as_str(), row.artist.as_str(), row.album.as_str()),
        ("Glass Orchard", "Mara Venn", "Small Hours")
    );
    assert_eq!(row.state, TrackState::Loaded);
    let ev = h.take();
    assert!(ev.contains(&AppEvent::PlaylistContent(ListRef::History)));
    // The now-playing display learns the title too.
    assert!(ev.contains(&AppEvent::TrackChanged));
    assert_eq!(track_title(h.app.now_playing().unwrap()), "Glass Orchard");
    // Saved with the title.
    h.app.quit();
    let text =
        String::from_utf8(file_bytes(&paths::join(&tmp.path("data"), "history.m3u8"))).unwrap();
    assert!(text.contains("Mara Venn - Glass Orchard"), "{text}");
}

// ---------------------------------------------------------------------------
// Session resume from data that changed or broke
// ---------------------------------------------------------------------------

/// Plays `files`, pauses on row `row` a little way in, and quits.
fn leave_session(data: &str, files: &[String], row: usize) {
    let mut h = Harness::new(data, None);
    h.app.start(&[]);
    h.app.open_paths(files);
    for _ in 0..row {
        h.app.next();
    }
    h.render(0.15);
    h.app.play_pause();
    h.render(0.05);
    assert_eq!(h.app.state(), PlayState::Paused);
    h.app.quit();
}

fn set_ini(data: &str, key: &str, value: &str) {
    let file = paths::join(data, "settings.ini");
    let text = String::from_utf8(file_bytes(&file)).unwrap();
    let mut out: Vec<String> = text
        .lines()
        .filter(|l| !l.starts_with(&format!("{key}=")))
        .map(str::to_owned)
        .collect();
    out.push(format!("{key}={value}"));
    std::fs::write(&file, out.join("\n") + "\n").unwrap();
}

#[test]
fn resume_when_the_track_is_gone() {
    let tmp = TempDir::new("edge_resume_gone");
    let data = tmp.path("data");
    let files = wavs(&tmp.path("m"), "r", 3, 0.6);
    leave_session(&data, &files, 1);
    std::fs::remove_file(&files[1]).unwrap();

    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    // The queue comes back as it was, paused on the row that is now gone.
    assert_eq!(h.app.queue().len(), 3);
    assert_eq!(now_path(&h.app), Some(files[1].clone()));
    assert_eq!(h.app.state(), PlayState::Paused);
    wait_tags(&mut h);
    assert_eq!(h.app.queue()[1].state, TrackState::Missing);
    assert_eq!(h.app.up_next(5).rows, [2, 0]);
    // Play: it cannot start, so the next row plays (from its beginning).
    h.app.play_pause();
    for _ in 0..80 {
        h.render(0.05);
        if now_path(&h.app) == Some(files[2].clone()) {
            break;
        }
    }
    assert_eq!(now_path(&h.app), Some(files[2].clone()));
    assert_eq!(h.app.state(), PlayState::Playing);
    assert!(h.app.position() < 0.4, "{}", h.app.position());
    assert!(h
        .events
        .iter()
        .any(|e| matches!(e, AppEvent::TrackFailed { path, .. } if *path == files[1])));
    h.app.quit();
    drop(h);

    // Every file of the queue gone: the app starts, shows them, and Play
    // ends stopped.
    let data = tmp.path("data2");
    let files = wavs(&tmp.path("m2"), "x", 2, 0.4);
    leave_session(&data, &files, 0);
    std::fs::remove_dir_all(tmp.path("m2")).unwrap();
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    assert_eq!(h.app.queue().len(), 2);
    wait_tags(&mut h);
    assert!(h
        .app
        .queue()
        .items()
        .iter()
        .all(|t| t.state == TrackState::Missing));
    h.app.play_pause();
    let mut stopped = false;
    for _ in 0..100 {
        h.render(0.05);
        if h.app.state() == PlayState::Stopped {
            stopped = true;
            break;
        }
    }
    assert!(stopped, "{:?}", h.app.state());
    h.app.quit();
}

#[test]
fn resume_with_a_position_that_makes_no_sense() {
    let tmp = TempDir::new("edge_resume_pos");
    let data = tmp.path("data");
    let files = wavs(&tmp.path("m"), "r", 2, 0.6);
    for (value, modes) in [
        ("999", OFF),
        ("999", ALL),
        ("999", ONE),
        ("1e300", OFF),
        ("-4", OFF),
        ("nan", OFF),
        ("inf", ALL),
        ("soon", OFF),
        ("", OFF),
    ] {
        leave_session(&data, &files, 0);
        set_ini(&data, "session.position", value);
        let mut h = Harness::new(&data, None);
        h.app.start(&[]);
        h.app.set_modes(modes);
        wait_tags(&mut h);
        assert_eq!(h.app.state(), PlayState::Paused, "{value}");
        assert_eq!(now_path(&h.app), Some(files[0].clone()), "{value}");
        // Never shown past the end of the track.
        let (p, d) = (h.app.position(), h.app.duration());
        assert!((d - 0.6).abs() < 0.01, "{value}: {d}");
        assert!(
            p.is_finite() && (0.0..=d).contains(&p),
            "{value}: {p} of {d}"
        );
        if !value.starts_with("999") && value != "1e300" {
            assert_eq!(p, 0.0, "{value}");
        }
        // Play does something sensible: this track, or the one after it.
        h.app.play_pause();
        let mut ok = false;
        for _ in 0..60 {
            h.render(0.05);
            let p = h.app.position();
            assert!(p.is_finite() && p < 0.7, "{value} {modes:?}: {p}");
            if h.app.state() == PlayState::Playing && p > 0.0 {
                ok = true;
                break;
            }
            if modes == OFF && h.app.state() == PlayState::Stopped {
                break;
            }
        }
        // Past the end with Repeat off and a next track: the next track.
        assert!(
            ok,
            "{value} {modes:?}: {:?} {:?}",
            h.app.state(),
            now_path(&h.app)
        );
        h.app.quit();
    }
}

#[test]
fn resume_with_a_damaged_session() {
    let tmp = TempDir::new("edge_resume_bad");
    let files = wavs(&tmp.path("m"), "r", 3, 0.4);
    // The current row is out of range or not a number: the queue is back,
    // nothing is selected, Play starts at the top.
    for index in ["3", "-1", "-7", "99999999999999999999", "two", ""] {
        let data = tmp.path("data");
        leave_session(&data, &files, 2);
        set_ini(&data, "session.index", index);
        let mut h = Harness::new(&data, None);
        h.app.start(&[]);
        assert_eq!(h.app.queue().len(), 3, "{index}");
        assert!(h.app.now_playing().is_none(), "{index}");
        assert_eq!(h.app.state(), PlayState::Stopped, "{index}");
        assert_eq!(h.app.position(), 0.0);
        h.app.play_pause();
        assert_eq!(now_path(&h.app), Some(files[0].clone()), "{index}");
        h.app.quit();
    }
    // A source that no longer makes sense becomes "Files" or nothing.
    for (kind, playlist) in [
        ("3", "5"),
        ("3", "-1"),
        ("3", "x"),
        ("9", "0"),
        ("-2", "0"),
        ("album", ""),
    ] {
        let data = tmp.path("data");
        leave_session(&data, &files, 1);
        set_ini(&data, "session.source.kind", kind);
        set_ini(&data, "session.source.playlist", playlist);
        let mut h = Harness::new(&data, None);
        h.app.start(&[]);
        assert_eq!(h.app.queue().len(), 3);
        assert_eq!(now_path(&h.app), Some(files[1].clone()));
        assert!(
            matches!(h.app.queue_source(), QueueSource::Files | QueueSource::None),
            "{kind}/{playlist}: {:?}",
            h.app.queue_source()
        );
        assert_eq!(h.app.queue_source_name(), None);
        h.app.quit();
    }
    // An album source whose album is not in the library has no name.
    let data = tmp.path("data");
    leave_session(&data, &files, 0);
    set_ini(&data, "session.source.kind", "1");
    set_ini(&data, "session.source.album", "no such album key");
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    assert_eq!(h.app.queue_source_name(), None);
    assert_eq!(h.app.queue().len(), 3);
    h.app.quit();
    drop(h);

    // The queue file itself is damaged.
    let qfile = paths::join(&data, QUEUE_FILE_NAME);
    let good = file_bytes(&qfile);
    let cut = &good[..good.len() - files[2].len() / 2 - 1]; // mid-path
    for bytes in [
        &b""[..],
        &b"\xff\xfe\x00\x00\x9f\x92\x96\n\r\n\x00\x00"[..],
        &b"#EXTM3U\n#EXTINF:"[..],
        &b"\n\n\n   \n#\n"[..],
        cut,
    ] {
        leave_session(&data, &files, 2);
        std::fs::write(&qfile, bytes).unwrap();
        let mut h = Harness::new(&data, None);
        h.app.start(&[]);
        wait_tags(&mut h);
        // Whatever could be read is there; the saved row index is used
        // only if it still exists.
        if let Some(row) = h.app.now_playing_row() {
            assert!(row < h.app.queue().len());
        }
        assert!(h.app.queue().len() <= 3);
        h.app.play_pause();
        h.render(0.2);
        h.app.next();
        h.app.prev();
        h.app.quit();
    }
    // A folder where the queue file should be.
    leave_session(&data, &files, 1);
    std::fs::remove_file(&qfile).unwrap();
    paths::create_dirs(&qfile).unwrap();
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    assert!(h.app.queue().is_empty());
    h.app.open_paths(&files);
    h.app.quit(); // cannot write the queue: no panic
    assert!(paths::is_dir(&qfile));
}

#[test]
fn damaged_settings_fall_back_to_defaults() {
    let tmp = TempDir::new("edge_settings_bad");
    let data = tmp.path("data");
    paths::create_dirs(&data).unwrap();
    let ini = paths::join(&data, "settings.ini");
    let mut bytes = b"\xff\xfe\x00\x01 not text \x9f\n=no key\nno value\n\n# c\n".to_vec();
    bytes.extend_from_slice(
        "playback.volume=loud\nplayback.muted=perhaps\nplayback.mode=banana\n\
         playback.shuffle=2\nplayback.repeat=forever\ntheme=purple\nalbums.sort=??\n\
         ui.language=xx\ngeneral.resume=maybe\ngeneral.close_to_tray=\n\
         library.folders=|||\nplaylists.order=|x||\nshell.last_dir.audio=/no/such/dir\n\
         session.index=1\nsession.position=3\nplaylists.name.x=\\"
            .as_bytes(),
    ); // ends inside an escape, no final newline
    std::fs::write(&ini, &bytes).unwrap();
    let mut h = Harness::new(&data, Some(&tmp.0));
    h.app.start(&[]);
    assert_eq!(h.app.volume(), 0.8);
    assert!(!h.app.muted());
    assert_eq!(h.app.modes(), PlayModes::default());
    assert_eq!(h.app.theme_mode(), ThemeMode::FollowWindows);
    assert_eq!(h.app.album_sort(), AlbumSort::Artist);
    assert_eq!(h.app.language(), Language::Auto);
    assert!(!h.app.is_chinese());
    assert!(h.app.resume_on_start());
    assert!(!h.app.close_to_tray());
    assert_eq!(h.app.close_action(), CloseAction::Quit);
    // "library.folders" is there (if empty): the user removed every
    // folder, the default Music folder is not put back.
    assert!(h.app.folders().is_empty());
    assert_eq!(h.app.dialog_dir(DialogKind::Audio), None);
    assert_eq!(h.app.playlists().len(), 1);
    assert_eq!(h.app.state(), PlayState::Stopped);
    // The app is usable and saves a clean file.
    h.app.set_volume(0.5);
    h.app.set_theme_mode(ThemeMode::Light);
    h.app.quit();
    drop(h);
    let text = String::from_utf8(file_bytes(&ini)).expect("valid UTF-8 after a save");
    assert!(text.lines().any(|l| l == "playback.volume=0.5"), "{text}");
    assert!(text.lines().any(|l| l == "theme=light"), "{text}");
    let h = Harness::new(&data, None);
    assert_eq!(h.app.volume(), 0.5);
    drop(h);

    // Out-of-range numbers are clamped, not trusted.
    for (v, want) in [
        ("7", 1.0f32),
        ("-3", 0.0),
        ("nan", 0.8),
        ("inf", 0.8),
        ("1e-9", 0.0),
    ] {
        std::fs::write(&ini, format!("playback.volume={v}\n")).unwrap();
        let h = Harness::new(&data, None);
        assert!(
            (h.app.volume() - want).abs() < 1e-6,
            "{v}: {}",
            h.app.volume()
        );
    }
    // A folder where settings.ini should be: defaults, and no panic on save.
    std::fs::remove_file(&ini).unwrap();
    paths::create_dirs(&ini).unwrap();
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    assert_eq!(h.app.volume(), 0.8);
    h.app.set_volume(0.3);
    h.app.set_close_to_tray(true);
    let id = h.app.create_playlist("Kept in memory");
    assert!(h.app.close_to_tray());
    assert!(h.app.playlist(id).is_some());
    h.app.quit();
    assert!(paths::is_dir(&ini));
}

/// Nothing in the data directory can be written (it is not even a
/// directory): the app runs from memory and never panics.
#[test]
fn a_data_directory_that_cannot_be_written() {
    let tmp = TempDir::new("edge_unwritable");
    let blocker = tmp.path("not-a-folder");
    std::fs::write(&blocker, b"a file").unwrap();
    let files = wavs(&tmp.path("m"), "u", 2, 0.4);
    let data = paths::join(&blocker, "data");
    let mut h = Harness::new(&data, Some(&tmp.path("m")));
    h.app.start(&[]);
    wait_scan(&mut h);
    assert_eq!(h.app.library().tracks().len(), 2);
    let id = h.app.create_playlist("In memory");
    let lib = h.app.library().tracks().to_vec();
    assert!(h.app.add_to_playlist(id, &lib));
    assert!(h.app.rename_playlist(id, "Still in memory"));
    h.app.on_timer(Timer::SavePlaylists);
    h.app.open_paths(&files);
    h.render(0.5);
    assert_eq!(now_path(&h.app), Some(files[1].clone()));
    assert_eq!(h.app.history().list().len(), 2);
    h.app.on_timer(Timer::SavePlaylists);
    h.app.set_volume(0.2);
    h.app.set_theme_mode(ThemeMode::Dark);
    h.app.set_language(Language::Chinese);
    h.app.set_resume_on_start(false);
    assert!(h.app.add_music_folder(&tmp.path("elsewhere")));
    assert!(h.app.remove_music_folder(1));
    assert!(h.app.remove_rows(ListRef::History, &[0]));
    h.app.clear_history();
    assert!(h
        .app
        .import_playlist(&paths::join(&data, "nothing.m3u8"))
        .is_err());
    assert!(h
        .app
        .export_playlist(id, &paths::join(&data, "out.m3u8"))
        .is_err());
    h.app.save_state();
    assert_eq!(h.app.playlist(id).unwrap().list.len(), 2);
    assert_eq!(h.app.theme_mode(), ThemeMode::Dark);
    assert_eq!(h.app.state(), PlayState::Playing);
    h.app.quit();
    assert!(h.take().contains(&AppEvent::Quit));
    drop(h);
    assert_eq!(file_bytes(&blocker), b"a file");

    // The directory exists, but a folder sits where each file belongs.
    let data = tmp.path("data");
    for name in [
        "settings.ini",
        "history.m3u8",
        TIMES_FILE_NAME,
        QUEUE_FILE_NAME,
        INDEX_FILE_NAME,
        tags::CACHE_FILE_NAME,
    ] {
        paths::create_dirs(&paths::join(&data, name)).unwrap();
    }
    std::fs::write(paths::join(&data, "playlists"), b"a file").unwrap();
    let mut h = Harness::new(&data, Some(&tmp.path("m")));
    h.app.start(&[]);
    wait_scan(&mut h);
    assert_eq!(h.app.library().tracks().len(), 2);
    let id = h.app.create_playlist("x");
    assert!(h.app.add_to_playlist(id, &lib));
    let rows = h.app.song_rows();
    h.app.play_library_tracks(&rows, 0);
    h.render(0.5);
    h.app.on_timer(Timer::SavePlaylists);
    h.app.save_state();
    assert_eq!(h.app.history().list().len(), 2);
    h.app.quit();
    drop(h);
    assert!(paths::is_dir(&paths::join(&data, "settings.ini")));
    assert_eq!(file_bytes(&paths::join(&data, "playlists")), b"a file");
}

#[test]
fn an_empty_queue_leaves_no_session_behind() {
    let tmp = TempDir::new("edge_session_empty");
    let data = tmp.path("data");
    let files = wavs(&tmp.path("m"), "s", 2, 0.4);
    leave_session(&data, &files, 1);
    let qfile = paths::join(&data, QUEUE_FILE_NAME);
    assert!(paths::is_file(&qfile));
    // "Resume" off: the next run starts empty and, on quitting, removes the
    // old queue and its keys.
    set_ini(&data, "general.resume", "0");
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    assert!(h.app.queue().is_empty());
    assert!(paths::is_file(&qfile), "not touched before the quit");
    h.app.quit();
    drop(h);
    assert!(!paths::exists(&qfile));
    let text = String::from_utf8(file_bytes(&paths::join(&data, "settings.ini"))).unwrap();
    assert!(!text.contains("session."), "{text}");
    // Turning "Resume" on again has nothing to resume.
    set_ini(&data, "general.resume", "1");
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    assert!(h.app.queue().is_empty());
    assert_eq!(h.app.state(), PlayState::Stopped);
    // A stopped session resumes with its track selected but not "paused at".
    h.app.open_paths(&files);
    h.render(0.1);
    h.app.stop();
    h.app.quit();
    drop(h);
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    assert_eq!(now_path(&h.app), Some(files[0].clone()));
    assert_eq!(h.app.position(), 0.0);
    h.app.play_pause();
    h.render(0.1);
    assert_eq!(h.app.state(), PlayState::Playing);
    assert_eq!(now_path(&h.app), Some(files[0].clone()));
}

#[test]
fn session_resumes_shuffle_repeat_and_a_playlist_source() {
    let tmp = TempDir::new("edge_session_modes");
    let data = tmp.path("data");
    let files = wavs(&tmp.path("m"), "s", 4, 0.5);
    let as_tracks: Vec<TrackInfo> = files
        .iter()
        .map(|p| TrackInfo {
            path: p.clone(),
            ..TrackInfo::default()
        })
        .collect();
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    let first = h.app.create_playlist("First");
    let second = h.app.new_playlist_with("Second", &as_tracks);
    h.app.show_playlist(first);
    h.app.set_modes(SHUFFLE_ONE);
    h.app
        .play_list_rows(ListRef::User(second), &[0, 1, 2, 3], 2);
    h.render(0.2);
    h.app.quit();
    drop(h);

    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    assert_eq!(h.app.modes(), SHUFFLE_ONE);
    let second = h.app.playlists()[1].id;
    assert_eq!(
        h.app.queue_source(),
        &QueueSource::List(ListRef::User(second))
    );
    assert_eq!(h.app.queue_source_name(), Some("Second"));
    // The Playlist tab shows the list that is playing.
    assert_eq!(h.app.nav().playlist, Some(second));
    assert_eq!(now_path(&h.app), Some(files[2].clone()));
    // It was playing when the app closed: resumed paused where it was.
    assert_eq!(h.app.state(), PlayState::Paused);
    assert!(h.app.position() > 0.0);
    assert_eq!(h.app.queue().len(), 4);
    // Shuffle: Up next knows the next one only, out of the three others.
    let un = h.app.up_next(8);
    assert!(un.shuffled);
    assert_eq!(un.rows.len() + un.more, 3);
    // Next / Previous work from the resumed state.
    h.app.next();
    assert_eq!(h.app.state(), PlayState::Playing);
    assert_ne!(now_path(&h.app), Some(files[2].clone()));
    assert_eq!(h.app.position(), 0.0);
}

// ---------------------------------------------------------------------------
// Wakes, events, quitting
// ---------------------------------------------------------------------------

#[test]
fn one_wake_per_kind_until_it_is_handled() {
    let tmp = TempDir::new("edge_wakes");
    let files = wavs(&tmp.path("m"), "w", 2, 0.3);
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    wait_scan(&mut h);
    h.take();
    assert!(
        h.drain_wakes().is_empty(),
        "idle: nothing wakes the UI thread"
    );

    // Many changes, one wake.
    h.app.set_volume(0.1);
    h.app.set_volume(0.2);
    h.app.set_tab(Tab::Songs);
    h.app.set_search(Tab::Songs, "a");
    h.app.set_search(Tab::Songs, "ab");
    assert_eq!(h.drain_wakes(), [Wake::Events]);
    h.app.set_volume(0.3);
    h.app.set_muted(true);
    assert!(h.drain_wakes().is_empty(), "already woken, not handled yet");
    // The batch: each kind of change once, oldest first.
    let ev = h.app.take_events();
    assert_eq!(
        ev,
        [
            AppEvent::VolumeChanged,
            AppEvent::NavChanged,
            AppEvent::SearchChanged(Tab::Songs)
        ]
    );
    assert!(h.app.take_events().is_empty());
    // After the batch was taken the next change wakes again.
    h.app.set_volume(0.4);
    assert_eq!(h.drain_wakes(), [Wake::Events]);
    // Handling the wake does not lose the events; they wait for take_events.
    h.app.handle_wake(Wake::Events);
    assert_eq!(h.app.take_events(), [AppEvent::VolumeChanged]);
    // Calls that change nothing do not wake or queue anything.
    h.app.set_tab(Tab::Songs);
    h.app.set_search(Tab::Songs, "ab");
    h.app.set_modes(h.app.modes());
    h.app.set_mini(false);
    h.app.set_lyrics_view(false);
    h.app.close_page();
    h.app.set_ui_visible(false);
    h.app.set_close_to_tray(false);
    h.app.set_resume_on_start(true);
    h.app.set_album_sort(h.app.album_sort());
    assert!(h.drain_wakes().is_empty());
    assert!(h.app.take_events().is_empty());

    // The engine's events: any number of them between two looks of the UI
    // thread arrive with a single wake, and none is lost.
    h.app.set_repeat(Repeat::Off);
    h.app.open_paths(&files);
    // (Not handled in between: the engine may report the first track as soon
    // as it is ready.)
    let engine = h.app.engine.as_ref().unwrap();
    let mut buf = vec![0f32; 2 * 512];
    for _ in 0..40 {
        engine.render_offline(&mut buf); // 2.5 s: both tracks and the end
    }
    engine.render_offline(&mut []);
    let wakes = h.drain_wakes();
    assert_eq!(
        wakes.iter().filter(|w| **w == Wake::Engine).count(),
        1,
        "{wakes:?}"
    );
    assert!(h.app.history().list().is_empty(), "nothing handled yet");
    for w in wakes {
        h.app.handle_wake(w);
    }
    assert_eq!(h.app.history().list().len(), 2);
    assert_eq!(h.app.state(), PlayState::Stopped);
    assert_eq!(now_path(&h.app), Some(files[1].clone()));
    let ev = h.app.take_events();
    assert_eq!(count(&ev, &AppEvent::TrackChanged), 1, "{ev:?}");
    assert_eq!(
        ev.iter()
            .filter(|e| matches!(e, AppEvent::Position { .. }))
            .count(),
        1,
        "{ev:?}"
    );
    assert_eq!(
        ev.iter().rfind(|e| matches!(e, AppEvent::PlayState(_))),
        Some(&AppEvent::PlayState(PlayState::Stopped))
    );
    // A wake with nothing behind it is harmless.
    h.pump_until("lyrics", |a, _| !a.lyrics_loading());
    wait_tags(&mut h);
    h.take();
    for w in Wake::ALL {
        h.app.handle_wake(w);
    }
    let ev = h.app.take_events();
    assert!(
        ev.iter()
            .all(|e| matches!(e, AppEvent::ScanProgress(s) if !s.scanning)),
        "{ev:?}"
    );
}

#[test]
fn quit_is_final_and_idempotent() {
    let tmp = TempDir::new("edge_quit");
    let data = tmp.path("data");
    let files = wavs(&tmp.path("m"), "q", 2, 0.5);
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    h.app.set_ui_visible(true);
    let id = h.app.create_playlist("Before quit");
    h.app.open_paths(&files);
    h.render(0.2);
    h.take();
    assert!(!h.app.is_quitting());
    h.app.quit();
    assert!(h.app.is_quitting());
    h.app.quit();
    h.app.command(Command::Exit);
    let ev = h.take();
    assert_eq!(count(&ev, &AppEvent::Quit), 1, "{ev:?}");
    assert_eq!(ev.last(), Some(&AppEvent::Quit));
    assert!(h.host.timers.borrow().is_empty());
    assert_eq!(
        h.host.shown.borrow().last(),
        Some(&(None, PlayState::Stopped)),
        "the tray and the media flyout are cleared"
    );
    // Everything was saved.
    for f in [
        "settings.ini",
        "history.m3u8",
        TIMES_FILE_NAME,
        QUEUE_FILE_NAME,
    ] {
        assert!(paths::is_file(&paths::join(&data, f)), "{f}");
    }
    let saved: Vec<(String, Vec<u8>)> = paths::list_files(&data, true, |_| true)
        .into_iter()
        .map(|f| {
            let b = file_bytes(&f);
            (f, b)
        })
        .collect();
    let shown = h.host.shown.borrow().len();

    // Whatever still arrives after the quit (late messages, timers, a
    // click that was already queued) does nothing.
    h.app.play_pause();
    h.app.next();
    h.app.prev();
    h.app.seek(0.1);
    h.app.open_paths(&files);
    h.app.rescan();
    h.app.set_ui_visible(false);
    h.app.set_ui_visible(true);
    h.app.on_timer(Timer::Position);
    h.app.on_timer(Timer::SavePlaylists);
    h.app.add_to_playlist(id, &tracks(1));
    h.app.clear_history();
    h.app.save_state();
    for w in Wake::ALL {
        h.app.handle_wake(w);
    }
    h.render(0.3);
    let ev = h.take();
    assert!(!ev.contains(&AppEvent::Quit), "{ev:?}");
    assert!(
        h.host.timers.borrow().is_empty(),
        "{:?}",
        h.host.timers.borrow()
    );
    assert_eq!(h.host.shown.borrow().len(), shown);
    assert!(!h.app.library().scanning());
    for (f, bytes) in &saved {
        assert_eq!(&file_bytes(f), bytes, "{f} was rewritten after the quit");
    }
    drop(h);
    // The next run resumes what was playing at the quit.
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    assert_eq!(now_path(&h.app), Some(files[0].clone()));
    assert_eq!(h.app.playlists().len(), 1);
    assert_eq!(h.app.history().list().len(), 1);
}

#[test]
fn quitting_or_dropping_in_the_middle_of_a_scan() {
    let tmp = TempDir::new("edge_quit_scan");
    let data = tmp.path("data");
    let m = tmp.path("Music");
    for i in 0..300 {
        write_wav(
            &paths::join(&m, &format!("d{}/t{i:03}.wav", i % 7)),
            0.01,
            8000,
        );
    }
    // Quit right after the scan started.
    let mut h = Harness::new(&data, Some(&m));
    h.app.start(&[]);
    assert!(h.app.scan_status().scanning);
    h.app.quit();
    assert!(
        !h.app.library().scanning(),
        "quit waits for the scanner to stop"
    );
    let seen = h.app.library().tracks().len();
    // What the scanner had already posted is not applied after the quit.
    std::thread::sleep(std::time::Duration::from_millis(30));
    let ev = h.take();
    assert_eq!(ev.last(), Some(&AppEvent::Quit), "{ev:?}");
    assert_eq!(h.app.library().tracks().len(), seen);
    drop(h);
    // Dropped without quitting, mid-scan and mid-playback.
    let mut h = Harness::new(&data, Some(&m));
    h.app.start(&[paths::join(&m, "d0/t000.wav")]);
    h.pump();
    drop(h);
    // Removing a folder while it is being scanned.
    let mut h = Harness::new(&data, Some(&m));
    h.app.start(&[]);
    assert!(h.app.remove_music_folder(0));
    wait_scan(&mut h);
    assert!(h.app.library().tracks().is_empty());
    assert!(h.app.folders().is_empty());
    h.app.quit();
    drop(h);
    // A full run afterwards finds everything (an interrupted scan left no
    // half-written index behind that hides files). The folder list was
    // saved empty above: add the folder back.
    let mut h = Harness::new(&data, Some(&m));
    assert!(h.app.folders().is_empty());
    h.app.start(&[]);
    assert!(h.app.add_music_folder(&m));
    assert!(!h.app.add_music_folder(&m), "already listed");
    assert!(
        !h.app.add_music_folder(&paths::join(&m, "../Music")),
        "the same folder"
    );
    wait_scan(&mut h);
    assert_eq!(h.app.library().tracks().len(), 300);
    assert_eq!(h.app.library().albums().len(), 7);
    assert_eq!(h.app.song_rows().len(), 300);
    assert_eq!(h.app.settings().get(keys::FOLDERS), Some(m.as_str()));
    h.app.quit();
    drop(h);
    // The index is used on the next start: the library is there before
    // any scan result.
    let h = Harness::new(&data, None);
    assert_eq!(h.app.library().tracks().len(), 300);
}

// ---------------------------------------------------------------------------
// The library, folders and opening files
// ---------------------------------------------------------------------------

fn song_titles(a: &App) -> Vec<String> {
    a.song_rows()
        .iter()
        .map(|&i| track_title(&a.library().tracks()[i]).to_owned())
        .collect()
}

#[test]
fn music_folders_added_removed_and_vanished() {
    let tmp = TempDir::new("edge_folders");
    let data = tmp.path("data");
    let (one, two) = (tmp.path("One"), tmp.path("Two 二"));
    write_wav(&paths::join(&one, "A/Track 10.wav"), 0.2, 8000);
    write_wav(&paths::join(&one, "A/Track 2.wav"), 0.2, 8000);
    write_wav(&paths::join(&one, "A/track 1.wav"), 0.2, 8000);
    write_wav(&paths::join(&two, "夜航/灯塔.wav"), 0.2, 8000);
    std::fs::write(paths::join(&one, "A/notes.txt"), b"not music").unwrap();
    std::fs::write(paths::join(&one, "A/cover.jpg"), b"not music either").unwrap();
    // The default folder is used while the user never chose folders; one
    // that does not exist is not.
    let h = Harness::new(&tmp.path("other-data"), Some(&tmp.path("no such folder")));
    assert!(h.app.folders().is_empty());
    drop(h);
    let mut h = Harness::new(&data, Some(&one));
    h.app.start(&[]);
    wait_scan(&mut h);
    // Natural order, whatever the case: 1, 2, 10.
    assert_eq!(song_titles(&h.app), ["track 1", "Track 2", "Track 10"]);
    assert_eq!(h.app.settings().get(keys::FOLDERS), None, "not chosen yet");
    h.take();
    assert!(h.app.add_music_folder(&two));
    assert!(!h.app.add_music_folder(&two));
    assert!(!h.app.add_music_folder(""));
    assert_eq!(
        h.app.settings().get(keys::FOLDERS),
        Some(format!("{one}|{two}").as_str())
    );
    wait_scan(&mut h);
    let ev = h.take();
    assert!(ev.contains(&AppEvent::SettingsChanged) && ev.contains(&AppEvent::LibraryChanged));
    assert_eq!(h.app.library().tracks().len(), 4);
    assert_eq!(h.app.library().albums().len(), 2);
    // A playlist and the queue made from the library.
    let all = h.app.library().tracks().to_vec();
    let id = h.app.new_playlist_with("Everything", &all);
    let rows = h.app.song_rows();
    h.app.play_library_tracks(&rows, 0); // ("deng")
    assert_eq!(track_title(h.app.now_playing().unwrap()), "灯塔");
    assert!(!h.app.remove_music_folder(2));
    // Removing a folder takes its songs out of the library, not out of
    // playlists or the queue, and does not stop the music.
    assert!(h.app.remove_music_folder(1));
    wait_scan(&mut h);
    assert_eq!(song_titles(&h.app), ["track 1", "Track 2", "Track 10"]);
    assert_eq!(h.app.library().albums().len(), 1);
    assert_eq!(h.app.folders(), std::slice::from_ref(&one));
    assert_eq!(h.app.playlist(id).unwrap().list.len(), 4);
    assert_eq!(h.app.queue().len(), 4);
    assert_eq!(h.app.state(), PlayState::Playing);
    assert_eq!(track_title(h.app.now_playing().unwrap()), "灯塔");
    // A search that was typed before still filters, by what is there now.
    h.app.set_search(Tab::Songs, "track 1");
    assert_eq!(song_titles(&h.app), ["track 1", "Track 10"]);
    h.app.set_search(Tab::Songs, "");
    // The folder disappears from the disk (an unplugged drive): a rescan
    // empties the library without trouble; the playlist keeps its rows.
    std::fs::remove_dir_all(&one).unwrap();
    h.app.rescan();
    wait_scan(&mut h);
    assert!(h.app.library().tracks().is_empty());
    assert!(h.app.album_rows().is_empty());
    assert!(h.app.song_rows().is_empty());
    assert_eq!(h.app.folders().len(), 1, "the folder stays listed");
    assert_eq!(h.app.playlist(id).unwrap().list.len(), 4);
    assert!(h.app.can_play(), "the queue is still there");
    h.app.quit();
    drop(h);
    // The choice of folders is kept (the default is not put back).
    let h = Harness::new(&data, Some(&two));
    assert_eq!(h.app.folders(), std::slice::from_ref(&one));
    assert!(h.app.library().tracks().is_empty());
    assert_eq!(h.app.playlists()[0].list.len(), 4);
    let mut kept = list_titles(&h.app, h.app.playlists()[0].id);
    kept.sort();
    assert_eq!(kept, ["Track 10", "Track 2", "track 1", "灯塔"]);
}

#[test]
fn opening_folders_playlists_and_things_that_are_not_music() {
    let tmp = TempDir::new("edge_open");
    let dir = tmp.path("drop");
    for n in ["10 ten.wav", "2 two.wav", "sub/1 one.wav"] {
        write_wav(&paths::join(&dir, n), 0.3, 8000);
    }
    std::fs::write(paths::join(&dir, "readme.txt"), b"hello").unwrap();
    let single = paths::join(&tmp.path("else"), "solo 独奏.wav");
    write_wav(&single, 0.3, 8000);
    let m3u = tmp.path("else/list.m3u8");
    std::fs::write(
        &m3u,
        "#EXTM3U\n#EXTINF:5,Someone - Listed\nsolo 独奏.wav\nmissing.mp3\n",
    )
    .unwrap();
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    let queue = |a: &App| -> Vec<String> {
        a.queue()
            .items()
            .iter()
            .map(|t| track_title(t).to_owned())
            .collect()
    };
    // Nothing playable in what was dropped: nothing happens.
    wait_scan(&mut h);
    h.take();
    h.app.open_paths::<String>(&[]);
    h.app.open_paths(&[
        String::new(),
        paths::join(&dir, "readme.txt"),
        tmp.path("no/such/folder"),
    ]);
    assert!(h.app.queue().is_empty());
    assert_eq!(h.app.queue_source(), &QueueSource::None);
    assert!(h.take().is_empty());
    // A folder: every song below it, in natural order, sub-folders too.
    h.app.open_paths(std::slice::from_ref(&dir));
    assert_eq!(queue(&h.app), ["2 two", "10 ten", "1 one"]);
    assert_eq!(h.app.queue_source(), &QueueSource::Files);
    assert_eq!(h.app.now_playing_row(), Some(0));
    assert_eq!(h.app.state(), PlayState::Playing);
    // Opening something else replaces the queue; opening junk does not.
    h.app.open_paths(&[paths::join(&dir, "readme.txt")]);
    assert_eq!(h.app.queue().len(), 3);
    // A playlist file and a song together, in the order given; the same
    // song twice stays twice.
    h.app
        .open_paths(&[single.clone(), m3u.clone(), single.clone()]);
    assert_eq!(
        queue(&h.app),
        ["solo 独奏", "Listed", "missing", "solo 独奏"]
    );
    wait_tags(&mut h);
    assert_eq!(h.app.queue()[2].state, TrackState::Missing);
    assert_eq!(h.app.queue()[1].artist, "Someone");
    assert_eq!(h.app.queue()[1].path, single);
    // Command-line files at start replace a resumed session.
    h.app.quit();
    drop(h);
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(std::slice::from_ref(&dir));
    assert_eq!(queue(&h.app), ["2 two", "10 ten", "1 one"]);
    assert_eq!(h.app.state(), PlayState::Playing);
    assert_eq!(h.app.position(), 0.0);
}

#[test]
fn playing_albums_and_the_whole_library() {
    let tmp = TempDir::new("edge_albums");
    let m = tmp.path("Music");
    for n in [
        "Alpha/01 a.wav",
        "Alpha/02 b.wav",
        "Alpha/03 c.wav",
        "Beta/01 d.wav",
    ] {
        write_wav(&paths::join(&m, n), 0.3, 8000);
    }
    let mut h = Harness::new(&tmp.path("data"), Some(&m));
    h.app.start(&[]);
    wait_scan(&mut h);
    let key = |a: &App, title: &str| {
        a.library()
            .albums()
            .iter()
            .find(|al| al.title == title)
            .unwrap()
            .key
            .clone()
    };
    let alpha = key(&h.app, "Alpha");
    let queue = |a: &App| -> Vec<String> {
        a.queue()
            .items()
            .iter()
            .map(|t| track_title(t).to_owned())
            .collect()
    };
    // Unknown albums play nothing.
    h.take();
    assert!(!h.app.play_album("no such album", false));
    assert!(!h.app.play_album_from("", 0));
    assert!(h.take().is_empty());
    assert!(h.app.queue().is_empty());
    // Play / Space with an empty queue: the whole library, as "Songs".
    h.app.play_pause();
    assert_eq!(h.app.queue().len(), 4);
    assert_eq!(h.app.queue_source(), &QueueSource::Songs);
    assert_eq!(h.app.state(), PlayState::Playing);
    // An album from a given track; a position past its end is its last.
    assert!(h.app.play_album_from(&alpha, 1));
    assert_eq!(queue(&h.app), ["01 a", "02 b", "03 c"]);
    assert_eq!(h.app.now_playing_row(), Some(1));
    assert!(h.app.play_album_from(&alpha, 99));
    assert_eq!(h.app.now_playing_row(), Some(2));
    assert_eq!(h.app.queue_source_name(), Some("Alpha"));
    // "Shuffle play": the same songs, each once, starting with the first
    // of the shuffled order; the Shuffle toggle itself is not changed.
    for _ in 0..5 {
        assert!(h.app.play_album(&alpha, true));
        let mut q = queue(&h.app);
        assert_eq!(h.app.now_playing_row(), Some(0));
        q.sort();
        assert_eq!(q, ["01 a", "02 b", "03 c"]);
        assert!(!h.app.modes().shuffle);
        assert_eq!(h.app.queue_source(), &QueueSource::Album(alpha.clone()));
    }
    // Library rows that do not exist are left out.
    let n = h.app.library().tracks().len();
    h.app.play_library_tracks(&[n + 5, 0, usize::MAX, 1], 9);
    assert_eq!(h.app.queue().len(), 2);
    assert_eq!(h.app.now_playing_row(), Some(1));
    h.take();
    h.app.play_library_tracks(&[n, n + 1], 0);
    assert_eq!(h.app.queue().len(), 2, "nothing valid: the queue stays");
    assert!(h.take().is_empty());
    // Album order: by the setting, saved with the settings; a search
    // filters whichever order is shown.
    let titles = |a: &App| -> Vec<String> {
        a.album_rows()
            .iter()
            .map(|&i| a.library().albums()[i].title.clone())
            .collect()
    };
    assert_eq!(titles(&h.app), ["Alpha", "Beta"]);
    h.app.set_album_sort(AlbumSort::Title);
    assert!(h.take().contains(&AppEvent::LibraryChanged));
    assert_eq!(titles(&h.app), ["Alpha", "Beta"]);
    h.app.set_search(Tab::Albums, "BET");
    assert_eq!(titles(&h.app), ["Beta"]);
    h.app.set_search(Tab::Albums, "zzz");
    assert!(titles(&h.app).is_empty());
    h.app.set_search(Tab::Albums, " \t");
    assert_eq!(titles(&h.app).len(), 2);
    for (s, text) in [
        (AlbumSort::Year, "year"),
        (AlbumSort::RecentlyAdded, "added"),
        (AlbumSort::Artist, "artist"),
    ] {
        h.app.set_album_sort(s);
        assert_eq!(h.app.album_sort(), s);
        assert_eq!(h.app.settings().get(keys::ALBUM_SORT), Some(text));
        assert_eq!(titles(&h.app).len(), 2);
    }
}

#[test]
#[cfg(not(windows))]
fn folder_names_with_the_separator_come_back() {
    let tmp = TempDir::new("app_bar_folder");
    let (one, two) = (tmp.path("Live|1998"), tmp.path("Ends|"));
    for d in [&one, &two] {
        std::fs::create_dir_all(d).unwrap();
        write_wav(&paths::join(d, "a.wav"), 0.05, 8000);
    }
    let data = tmp.path("data");
    let mut h = Harness::new(&data, None);
    h.app.start(&[]);
    assert!(h.app.add_music_folder(&two));
    assert!(h.app.add_music_folder(&one));
    h.app.quit();
    drop(h);
    let mut h = Harness::new(&data, None);
    assert_eq!(h.app.folders(), [two, one]);
    h.app.start(&[]);
    wait_scan(&mut h);
    assert_eq!(h.app.library().tracks().len(), 2);
    drop(h);
    // As before for everything else.
    assert_eq!(playlists::split_folders("|/a|/b|"), ["/a", "/b"]);
    assert_eq!(playlists::split_folders("||/a||||/b"), ["/a||/b"]);
    assert_eq!(
        playlists::join_folders(&["/a".into(), "/b".into()]),
        "/a|/b"
    );
}
