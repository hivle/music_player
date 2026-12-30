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
