//! The sleep timer with the offline engine.

use super::super::testutil::{write_wav, Harness, TempDir};
use super::*;

/// Three songs of `secs` seconds, the first one playing.
fn playing(tmp: &TempDir, secs: f64) -> Harness {
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    let list = ["a", "b", "c"].map(|n| {
        let path = tmp.path(&format!("{n}.wav"));
        write_wav(&path, secs, 8000);
        TrackInfo {
            path,
            ..TrackInfo::default()
        }
    });
    h.app.play_tracks(&list, 0, QueueSource::Files);
    h.render(0.1);
    h
}

fn song(h: &Harness) -> String {
    let t = h.app.now_playing().unwrap();
    format!("{} {:?}", paths::stem(&t.path), h.app.state())
}

fn timer(h: &Harness) -> Option<u32> {
    h.host.timers.borrow().get(&Timer::Sleep).copied()
}

#[test]
fn after_some_minutes_the_music_is_paused_once() {
    let tmp = TempDir::new("sleep_minutes");
    let mut h = playing(&tmp, 30.0);
    assert_eq!((h.app.sleep(), timer(&h)), (None, None));
    h.take();
    h.app.sleep_in(30);
    assert!(h.take().contains(&AppEvent::SettingsChanged));
    assert_eq!(timer(&h), Some(1_800_000));
    assert_eq!(h.app.sleep().unwrap().minutes_left(), Some(30));
    // Another choice replaces it; off is off.
    h.app.sleep_in(15);
    assert_eq!(timer(&h), Some(900_000));
    h.app.sleep_off();
    assert_eq!((h.app.sleep(), timer(&h)), (None, None));
    h.app.on_timer(Timer::Sleep); // was under way
    assert_eq!(song(&h), "a Playing");

    h.app.sleep_in(15);
    h.app.on_timer(Timer::Sleep);
    assert_eq!(song(&h), "a Paused");
    assert_eq!((h.app.sleep(), timer(&h)), (None, None));
    // It goes on where it was. Paused already, it stays so.
    h.app.play_pause();
    assert_eq!(song(&h), "a Playing");
    h.app.play_pause();
    h.app.sleep_in(15);
    h.app.on_timer(Timer::Sleep);
    assert_eq!(song(&h), "a Paused");
    h.app.sleep_in(15);
    h.app.quit();
    assert_eq!(timer(&h), None);
}

#[test]
fn minutes_left_are_rounded_up() {
    let at = |secs| Sleep::At(15, Instant::now() + Duration::from_secs(secs)).minutes_left();
    assert_eq!(
        (at(0), at(59), at(61), at(899)),
        (Some(1), Some(1), Some(2), Some(15))
    );
    assert_eq!(Sleep::SongEnd.minutes_left(), None);
}

#[test]
fn at_the_end_of_the_song_the_next_one_waits() {
    let tmp = TempDir::new("sleep_song");
    let mut h = playing(&tmp, 3.0);
    h.app.sleep_at_song_end();
    assert_eq!(timer(&h), None);
    h.render(1.0);
    assert_eq!(song(&h), "a Playing");
    // Another song: that one is the last then.
    h.app.next();
    h.render(1.0);
    assert_eq!(
        (song(&h), h.app.sleep()),
        ("b Playing".into(), Some(Sleep::SongEnd))
    );
    h.render(3.0);
    h.pump_until("the end", |a, _| a.state() == PlayState::Stopped);
    h.pump_until("the next song", |a, _| a.sleep().is_none());
    assert_eq!(song(&h), "c Stopped");
    assert_eq!(h.app.history().list().len(), 2, "c was not played");
    // Play plays it, and nothing stops after it but the list.
    h.app.play_pause();
    h.render(0.5);
    assert_eq!(song(&h), "c Playing");
}

/// Taken back when the engine knows already that nothing follows.
#[test]
fn taken_back_at_the_last_moment_the_music_goes_on() {
    let tmp = TempDir::new("sleep_undone");
    let mut h = playing(&tmp, 3.0);
    h.app.sleep_at_song_end();
    h.render(2.7);
    assert_eq!(song(&h), "a Playing");
    h.app.sleep_off();
    h.render(1.0);
    h.pump_until("the next song", |a, _| {
        a.state() == PlayState::Playing && a.now_playing().unwrap().path.ends_with("b.wav")
    });
    // The same with Repeat one.
    h.app.set_repeat(Repeat::One);
    h.app.sleep_at_song_end();
    let left = 3.0 - h.app.position();
    h.render(left - 0.3);
    assert_eq!(song(&h), "b Playing");
    h.app.sleep_off();
    h.render(0.6);
    h.pump_until("the same song", |a, _| {
        a.state() == PlayState::Playing && a.position() < 1.0
    });
    assert_eq!(song(&h), "b Playing");
    h.app.set_repeat(Repeat::Off);
    // Long before the end it makes no difference.
    let last = h.app.queue()[2].id;
    h.app.play_id(last, 0.0);
    h.render(0.1);
    h.app.sleep_at_song_end();
    h.app.sleep_in(15);
    h.app.set_repeat(Repeat::Off);
    h.render(4.0);
    h.pump_until("the end of the list", |a, _| {
        a.state() == PlayState::Stopped
    });
    assert_eq!(song(&h), "c Stopped");
}

/// Chosen when the engine has the next song already.
#[test]
fn chosen_too_late_the_next_song_is_paused_as_it_starts() {
    let tmp = TempDir::new("sleep_late");
    let mut h = playing(&tmp, 3.0);
    h.render(2.7);
    assert_eq!(song(&h), "a Playing");
    h.app.sleep_at_song_end();
    h.pump_until("the end of the song", |a, _| {
        let mut buf = [0f32; 800];
        a.engine.as_ref().unwrap().render_offline(&mut buf);
        a.sleep().is_none()
    });
    assert_eq!(song(&h), "b Paused");
    assert!(h.app.position() < 1.0);
}

#[test]
fn repeat_one_ends_too() {
    let tmp = TempDir::new("sleep_repeat");
    let mut h = playing(&tmp, 3.0);
    h.app.set_repeat(Repeat::One);
    h.app.sleep_at_song_end();
    h.render(3.5);
    h.pump_until("the end", |a, _| a.sleep().is_none());
    assert_eq!(song(&h), "a Stopped");
}

#[test]
fn a_song_that_fails_is_not_the_last_one() {
    let tmp = TempDir::new("sleep_fails");
    let mut h = playing(&tmp, 3.0);
    // (Not one deleted now: Windows keeps a file that is being measured.)
    let mut list = h.app.queue().items().to_vec();
    list[1].path = tmp.path("gone.wav");
    h.app.play_tracks(&list, 0, QueueSource::Files);
    h.app.sleep_at_song_end();
    let gone = h.app.queue()[1].id;
    // Also when it is known to fail.
    for _ in 0..2 {
        h.app.play_id(gone, 0.0);
        h.pump_until("the song after it", |a, _| {
            // (Something plays: the output has to run to see that nothing
            // follows.)
            let mut buf = [0f32; 80];
            a.engine.as_ref().unwrap().render_offline(&mut buf);
            a.now_playing().is_some_and(|t| t.path.ends_with("c.wav"))
                && a.state() == PlayState::Playing
        });
        assert_eq!(h.app.sleep(), Some(Sleep::SongEnd));
    }
}

#[test]
fn the_order_of_the_albums_is_kept() {
    let tmp = TempDir::new("album_order");
    let data = tmp.path("data");
    let mut h = Harness::new(&data, None);
    for sort in [AlbumSort::Year, AlbumSort::Title, AlbumSort::RecentlyAdded] {
        h.take();
        h.app.set_album_sort(sort);
        let ev = h.take();
        assert!(ev.contains(&AppEvent::SettingsChanged) && ev.contains(&AppEvent::LibraryChanged));
        // (Written at once.)
        let mut s = Settings::new();
        s.load(&paths::join(&data, "settings.ini")).unwrap();
        assert_eq!(
            album_sort_from_setting(s.get_or(keys::ALBUM_SORT, "")),
            sort
        );
    }
}

#[test]
fn the_next_time_the_clock_shows_it() {
    // A clock without a zone; day 100, 22:10:25.
    let now = 100 * 86_400 + 22 * 3600 + 10 * 60 + 25;
    let plain = |t: i64| (t.rem_euclid(86_400) / 60) as u32;
    let wait = |h: u32, m: u32| (next_time(h * 60 + m, now, plain) - (now - 25)) / 60;
    assert_eq!(wait(23, 30), 80);
    assert_eq!(wait(0, 0), 110);
    assert_eq!(wait(11, 30), 800);
    assert_eq!(wait(22, 10), 1440, "tomorrow");
    assert_eq!(wait(22, 11), 1);
    // At 2:00 the clock goes to 3:00, or back to 1:00.
    let night = 101 * 86_400 + 2 * 3600;
    for (change, minutes) in [(3600, 470), (-3600, 590)] {
        let dst = move |t: i64| plain(if t >= night { t + change } else { t });
        let t = next_time(7 * 60, now, dst);
        assert_eq!((dst(t), (t - (now - 25)) / 60), (420, minutes));
        // Whatever is chosen, and whenever: it is to come.
        for before in [900, 60, -60, -4000] {
            for minute in 0..1440 {
                let from = night - before;
                let left = next_time(minute, from, dst) - from;
                assert!((1..=25 * 3600).contains(&left), "{minute}: {left}");
            }
        }
    }
    // 2:30 is skipped, seen at 1:45.
    let dst = |t: i64| plain(if t >= night { t + 3600 } else { t });
    assert_eq!(next_time(150, night - 900, dst), night + 1800);
    // The real clock: what is offered is not long from now.
    let left = Sleep::next_clock(Sleep::offered_minute()) - unix_now();
    assert!((3000..=5460).contains(&left), "{left}");
}

#[test]
fn at_a_time_of_day_the_music_is_paused() {
    let tmp = TempDir::new("sleep_clock");
    let mut h = playing(&tmp, 30.0);
    let soon = unix_now() + 3600;
    h.app.sleep_at(soon);
    assert_eq!(h.app.sleep(), Some(Sleep::Clock(soon)));
    assert_eq!(h.app.sleep().unwrap().minutes_left(), Some(60));
    assert_eq!(h.app.sleep().unwrap().clock(), Some(clock_text(soon)));
    assert_eq!(
        h.app.sleep().unwrap().minute_of_day(),
        Some(minute_of(soon))
    );
    // It looks once a minute.
    assert_eq!(timer(&h), Some(60_000));
    h.app.on_timer(Timer::Sleep);
    assert_eq!((song(&h).as_str(), timer(&h)), ("a Playing", Some(60_000)));
    // Over, also if the computer slept through it.
    h.app.sleep_at(unix_now() - 1000);
    assert_eq!(timer(&h), Some(1000));
    h.app.on_timer(Timer::Sleep);
    assert_eq!(song(&h), "a Paused");
    assert_eq!((h.app.sleep(), timer(&h)), (None, None));
}
