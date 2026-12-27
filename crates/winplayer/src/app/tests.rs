//! Controller tests on Linux: the offline engine, a fake host, files in
//! the C++ app's formats.

use super::testutil::{write_wav, Harness, TempDir};
use super::*;
use wp_core::playlist::PlayMode;

fn wait_scan(h: &mut Harness) {
    // The scan thread is gone (every wake it sent is queued), then handle
    // what is left.
    h.pump_until("scan", |a, _| {
        !a.library().scanning() && a.library().progress().finished
    });
    h.pump();
}

/// Three short WAVs in two album folders.
fn music(tmp: &TempDir) -> String {
    let m = tmp.path("Music");
    write_wav(&paths::join(&m, "Alpha/01 Dawn.wav"), 0.4, 8000);
    write_wav(&paths::join(&m, "Alpha/02 Noon.wav"), 0.4, 8000);
    write_wav(&paths::join(&m, "Beta/01 Dusk.wav"), 0.4, 8000);
    m
}

fn started(events: &[AppEvent]) -> usize {
    events
        .iter()
        .filter(|e| **e == AppEvent::TrackChanged)
        .count()
}

#[test]
fn play_modes_map_onto_cpp_play_mode() {
    let mut s = Settings::new();
    assert_eq!(PlayModes::load(&s), PlayModes::default());
    for (n, shuffle, repeat) in [
        (0, false, Repeat::Off),
        (1, false, Repeat::All),
        (2, false, Repeat::One),
        (3, true, Repeat::All),
    ] {
        s.set_int(PlayModes::KEY_MODE, n);
        s.remove(PlayModes::KEY_SHUFFLE);
        s.remove(PlayModes::KEY_REPEAT);
        let m = PlayModes::load(&s);
        assert_eq!((m.shuffle, m.repeat), (shuffle, repeat), "C++ mode {n}");
        assert_eq!(m.auto_mode().index(), n);
    }
    // The exact toggles survive when they agree with the C++ number.
    let m = PlayModes {
        shuffle: true,
        repeat: Repeat::Off,
    };
    m.save(&mut s);
    assert_eq!(
        s.get_int(PlayModes::KEY_MODE, -1),
        PlayMode::Shuffle.index()
    );
    assert_eq!(PlayModes::load(&s), m);
    // Shuffle + Repeat one: auto advance repeats, user Next shuffles.
    let m = PlayModes {
        shuffle: true,
        repeat: Repeat::One,
    };
    assert_eq!(
        (m.auto_mode(), m.user_mode()),
        (PlayMode::RepeatOne, PlayMode::Shuffle)
    );
    m.save(&mut s);
    assert_eq!(PlayModes::load(&s), m);
    // The C++ app changed the mode since: its number wins.
    s.set_int(PlayModes::KEY_MODE, 0);
    assert_eq!(
        PlayModes::load(&s),
        PlayModes::from_play_mode(PlayMode::Sequential)
    );
    // Garbage falls back to Repeat all.
    s.set(PlayModes::KEY_MODE, "9");
    assert_eq!(PlayModes::load(&s), PlayModes::default());
    assert_eq!(Repeat::Off.next().next().next(), Repeat::Off);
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

fn titles_of(q: &Queue, rows: &[usize]) -> Vec<String> {
    rows.iter().map(|&r| q.list()[r].title.clone()).collect()
}

#[test]
fn queue_navigation_in_each_mode() {
    let mut q = Queue::new();
    q.replace(&tracks(3), QueueSource::Songs);
    let ids: Vec<u64> = q.list().items().iter().map(|t| t.id).collect();
    q.set_current(ids[2]);
    let off = PlayModes {
        shuffle: false,
        repeat: Repeat::Off,
    };
    let all = PlayModes::default();
    let one = PlayModes {
        shuffle: false,
        repeat: Repeat::One,
    };
    // At the end: Repeat off stops, Repeat all wraps.
    assert_eq!(q.next_auto(off), None);
    assert_eq!(q.next_auto(all), Some(ids[0]));
    // Repeat one repeats on auto advance but Next moves on (and wraps).
    assert_eq!(q.next_auto(one), Some(ids[2]));
    assert_eq!(q.advance(one, true), Some(ids[0]));
    assert_eq!(q.previous(off), None);
    assert_eq!(q.previous(all), Some(ids[2]));
    // Up next follows the order.
    q.set_current(ids[0]);
    let un = q.up_next(all, 10);
    assert_eq!(titles_of(&q, &un.rows), ["T1", "T2"]);
    assert_eq!(un.more, 0);
    let un = q.up_next(all, 1);
    assert_eq!((un.rows.len(), un.more), (1, 1));

    // Shuffle visits every track once per cycle.
    let sh = PlayModes {
        shuffle: true,
        repeat: Repeat::All,
    };
    let mut q = Queue::new();
    q.replace(&tracks(5), QueueSource::Songs);
    let first = q.list()[0].id;
    q.set_current(first);
    let mut seen = vec![first];
    for _ in 0..4 {
        seen.push(q.advance(sh, false).unwrap());
    }
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), 5);
    let un = q.up_next(sh, 5);
    assert!(un.shuffled);
    assert_eq!(un.rows.len(), 1); // only the next one is decided
    assert_eq!(un.more, 3);
}

#[test]
fn play_next_goes_first_in_every_mode() {
    for modes in [
        PlayModes::default(),
        PlayModes {
            shuffle: true,
            repeat: Repeat::All,
        },
    ] {
        let mut q = Queue::new();
        q.replace(&tracks(6), QueueSource::Songs);
        let cur = q.list()[2].id;
        q.set_current(cur);
        let extra = vec![
            TrackInfo {
                title: "X".into(),
                path: "/m/x.mp3".into(),
                ..TrackInfo::default()
            },
            TrackInfo {
                title: "Y".into(),
                path: "/m/y.mp3".into(),
                ..TrackInfo::default()
            },
        ];
        let ids = q.play_next(&extra);
        assert_eq!(q.list().index_of(ids[0]), Some(3)); // right after the current row
        let un = q.up_next(modes, 3);
        assert_eq!(titles_of(&q, &un.rows)[..2], ["X", "Y"]);
        assert_eq!(q.next_auto(modes), Some(ids[0]));
        assert_eq!(q.advance(modes, false), Some(ids[0]));
        assert_eq!(q.advance(modes, true), Some(ids[1]));

        // Move and remove in Up next.
        let mut q = Queue::new();
        q.replace(&tracks(4), QueueSource::Songs);
        let c = q.list()[0].id;
        q.set_current(c);
        if !modes.shuffle {
            assert!(q.move_up_next(modes, 2, 0)); // T3 first
            assert_eq!(titles_of(&q, &q.up_next(modes, 9).rows), ["T3", "T1", "T2"]);
            assert!(q.remove_up_next(modes, 1)); // T1
            assert_eq!(titles_of(&q, &q.up_next(modes, 9).rows), ["T3", "T2"]);
            assert!(!q.remove_up_next(modes, 5));
        } else {
            let gone = q.list()[q.up_next(modes, 1).rows[0]].id;
            assert!(q.remove_up_next(modes, 0));
            assert_eq!(q.list().len(), 3);
            assert!(q.list().find(gone).is_none());
            assert_ne!(q.next_auto(modes), Some(gone));
        }
    }
}

/// Playlists exactly as the C++ app stored them.
#[test]
fn user_playlists_in_cpp_format() {
    let tmp = TempDir::new("pl_cpp");
    let data = tmp.path("data");
    let pdir = paths::join(&data, "playlists");
    paths::create_dirs(&pdir).unwrap();
    let nl = if cfg!(windows) { "\r\n" } else { "\n" };
    // Relative paths, as save_m3u8(.., true) wrote them.
    std::fs::write(
        paths::join(&pdir, "1.m3u8"),
        format!(
            "#EXTM3U{nl}#EXTINF:200,林雨 - 夜航{nl}#EXTALB:远方{nl}..{s}..{s}song.flac{nl}",
            s = paths::SEPARATOR
        ),
    )
    .unwrap();
    std::fs::write(paths::join(&pdir, "2.m3u8"), format!("#EXTM3U{nl}")).unwrap();
    std::fs::write(paths::join(&pdir, "7.m3u8"), format!("#EXTM3U{nl}")).unwrap();
    std::fs::write(
        paths::join(&data, "settings.ini"),
        "playlists.name.1=Chill 放松\nplaylists.name.2=Gym\nplaylists.order=2|1\n",
    )
    .unwrap();
    let mut h = Harness::new(&data, None);
    let names: Vec<&str> = h
        .app
        .playlists()
        .iter()
        .map(|l| l.list.name.as_str())
        .collect();
    // Order from the settings; the file missing from it is appended (named
    // after its id).
    assert_eq!(names, ["Gym", "Chill 放松", "7"]);
    let chill = h.app.playlists()[1].id;
    let l = &h.app.playlist(chill).unwrap().list;
    assert_eq!(l[0].title, "夜航");
    assert_eq!(l[0].artist, "林雨");
    assert_eq!(l[0].path, paths::join(&tmp.0, "song.flac"));

    // New lists get the next free number.
    let n = h.app.create_playlist("  ");
    assert_eq!(h.app.playlist(n).unwrap().key, "8");
    assert_eq!(h.app.playlist(n).unwrap().list.name, "New playlist");
    assert!(paths::is_file(&paths::join(&pdir, "8.m3u8")));
    assert_eq!(h.app.settings().get("playlists.order"), Some("2|1|7|8"));
    assert_eq!(
        h.app.settings().get("playlists.name.8"),
        Some("New playlist")
    );

    assert!(h.app.rename_playlist(n, " Road 路上 "));
    assert!(!h.app.rename_playlist(n, ""));
    assert_eq!(h.app.settings().get("playlists.name.8"), Some("Road 路上"));
    assert!(h.app.move_playlist(n, 0));
    assert_eq!(h.app.settings().get("playlists.order"), Some("8|2|1|7"));

    // Add, reorder, remove, then the delayed save.
    let add = tracks(3);
    assert!(h.app.add_to_playlist(n, &add));
    assert!(h.app.move_rows(n, &[2], 0));
    assert!(h.app.remove_rows(ListRef::User(n), &[1]));
    let titles: Vec<&str> = h
        .app
        .playlist(n)
        .unwrap()
        .list
        .items()
        .iter()
        .map(|t| t.title.as_str())
        .collect();
    assert_eq!(titles, ["T2", "T1"]);
    assert_eq!(
        h.host.timers.borrow().get(&Timer::SavePlaylists),
        Some(&SAVE_DELAY_MS)
    );
    h.app.on_timer(Timer::SavePlaylists);
    assert!(!h.host.timers.borrow().contains_key(&Timer::SavePlaylists));
    let saved = playlist_io::load_playlist_file(&paths::join(&pdir, "8.m3u8")).unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!(paths::filename(&saved[0].path), "2.mp3");

    // Sort, delete.
    assert!(h.app.sort_playlist(n, SortKey::Title));
    assert_eq!(h.app.playlist(n).unwrap().list[0].title, "T1");
    assert!(h.app.delete_playlist(chill));
    assert!(!paths::exists(&paths::join(&pdir, "1.m3u8")));
    assert_eq!(h.app.settings().get("playlists.name.1"), None);
    assert_eq!(h.app.settings().get("playlists.order"), Some("8|2|7"));
    let ev = h.take();
    assert!(ev.contains(&AppEvent::PlaylistsChanged));
    assert!(ev.contains(&AppEvent::PlaylistContent(ListRef::User(n))));

    // A second run sees the same lists (settings were saved).
    h.app.quit();
    drop(h);
    let h = Harness::new(&data, None);
    let names: Vec<&str> = h
        .app
        .playlists()
        .iter()
        .map(|l| l.list.name.as_str())
        .collect();
    assert_eq!(names, ["Road 路上", "Gym", "7"]);
    assert_eq!(h.app.playlists()[0].list.len(), 2);
}

#[test]
fn several_playlists_are_imported_at_once() {
    let tmp = TempDir::new("pl_many");
    let mut h = Harness::new(&tmp.path("data"), None);
    let file = |n: &str| {
        let p = tmp.path(n);
        std::fs::write(&p, "#EXTM3U\nsong.mp3\n").unwrap();
        p
    };
    let good = [file("Mix 10.m3u8"), file("Mix 2.m3u")];
    assert_eq!(h.app.import_playlists(&good), None);
    let names = |h: &Harness| -> Vec<String> {
        let all = h.app.playlists().iter();
        all.map(|p| p.list.name.clone()).collect()
    };
    assert_eq!(names(&h), ["Mix 2", "Mix 10"]);
    assert_eq!(h.app.nav().playlist, Some(h.app.playlists()[0].id));
    // One that cannot be read does not stop the others, and is named.
    let some = [tmp.path("gone.m3u"), file("Road.m3u")];
    let told = h.app.import_playlists(&some).unwrap();
    assert!(
        told.contains("gone.m3u") && !told.contains("Road"),
        "{told}"
    );
    assert_eq!(names(&h), ["Mix 2", "Mix 10", "Road"]);
    assert_eq!(h.app.nav().playlist, Some(h.app.playlists()[2].id));
    assert_eq!(h.app.import_playlists(&[]), None);
}

#[test]
fn import_and_export_m3u() {
    let tmp = TempDir::new("pl_io");
    let data = tmp.path("data");
    // A legacy GBK .m3u with relative paths.
    let (gbk, _, _) =
        encoding_rs::GBK.encode("#EXTM3U\r\n#EXTINF:100,歌手 - 歌名\r\nsub\\歌名.mp3\r\n");
    let m3u = tmp.path("lists/旧歌单.m3u");
    paths::create_dirs(&tmp.path("lists")).unwrap();
    std::fs::write(&m3u, &gbk).unwrap();
    let mut h = Harness::new(&data, None);
    let id = h.app.import_playlist(&m3u).unwrap();
    let l = &h.app.playlist(id).unwrap().list;
    assert_eq!(l.name, "旧歌单");
    assert_eq!(l[0].title, "歌名");
    assert_eq!(
        l[0].path,
        paths::join(
            &tmp.path("lists"),
            &format!("sub{}歌名.mp3", paths::SEPARATOR)
        )
    );
    assert_eq!(h.app.nav().playlist, Some(id));
    assert_eq!(h.app.nav().tab, Tab::Playlist);
    assert_eq!(
        h.app.dialog_dir(DialogKind::Playlist),
        Some(tmp.path("lists"))
    );
    assert!(h.app.import_playlist(&tmp.path("nope.m3u")).is_err());

    let out = tmp.path("lists/out.m3u8");
    h.app.export_playlist(id, &out).unwrap();
    let text = String::from_utf8(std::fs::read(&out).unwrap()).unwrap();
    assert!(text.contains("歌手 - 歌名"));
    assert!(text.contains(&format!("sub{}歌名.mp3", paths::SEPARATOR)));
    assert!(!text.contains(&tmp.0)); // relative
}

#[test]
fn library_scan_play_history_and_gapless() {
    let tmp = TempDir::new("app_play");
    let m = music(&tmp);
    let data = tmp.path("data");
    let mut h = Harness::new(&data, Some(&m));
    assert_eq!(h.app.folders(), std::slice::from_ref(&m));
    h.app.start(&[]);
    wait_scan(&mut h);
    assert_eq!(h.app.library().tracks().len(), 3);
    assert_eq!(h.app.library().albums().len(), 2);
    let ev = h.take();
    assert!(ev.contains(&AppEvent::LibraryChanged));
    assert!(ev
        .iter()
        .any(|e| matches!(e, AppEvent::ScanProgress(s) if !s.scanning && s.files_done == 3)));
    assert!(paths::is_file(&paths::join(&data, INDEX_FILE_NAME)));

    // Songs A–Z; search per tab.
    let songs: Vec<String> = h
        .app
        .song_rows()
        .iter()
        .map(|&i| track_title(&h.app.library().tracks()[i]).to_owned())
        .collect();
    assert_eq!(songs, ["01 Dawn", "01 Dusk", "02 Noon"]);
    h.app.set_search(Tab::Songs, "noon");
    assert_eq!(h.app.song_rows().len(), 1);
    assert_eq!(h.app.search(Tab::Albums), "");
    h.app.set_search(Tab::Albums, "bet");
    let albums = h.app.album_rows();
    assert_eq!(albums.len(), 1);
    assert_eq!(h.app.library().albums()[albums[0]].title, "Beta");
    assert!(h.take().contains(&AppEvent::SearchChanged(Tab::Albums)));

    // Play album Alpha with Repeat off: two tracks, gapless, then stop.
    h.app.set_repeat(Repeat::Off);
    h.app.set_ui_visible(true);
    let alpha = h
        .app
        .library()
        .albums()
        .iter()
        .find(|a| a.title == "Alpha")
        .unwrap()
        .key
        .clone();
    assert!(h.app.play_album(&alpha, false));
    assert_eq!(h.app.state(), PlayState::Playing);
    assert_eq!(h.app.queue_source(), &QueueSource::Album(alpha.clone()));
    assert_eq!(h.app.queue_source_name(), Some("Alpha"));
    assert_eq!(
        h.host.timers.borrow().get(&Timer::Position),
        Some(&POSITION_TICK_MS)
    );
    assert_eq!(h.app.up_next(5).rows, [1]);
    h.render(0.2);
    assert_eq!(h.app.history().list().len(), 1);
    assert_eq!(track_title(&h.app.history().list()[0]), "01 Dawn");
    assert!(h.app.history().played_at(0).is_some());
    h.app.on_timer(Timer::Position);
    let ev = h.take();
    assert!(ev
        .iter()
        .any(|e| matches!(e, AppEvent::Position { position, .. } if *position > 0.0)));

    // Hidden: no ticks.
    h.app.set_ui_visible(false);
    assert!(!h.host.timers.borrow().contains_key(&Timer::Position));
    h.app.set_ui_visible(true);

    h.render(0.5);
    assert_eq!(track_title(h.app.now_playing().unwrap()), "02 Noon");
    assert_eq!(track_title(&h.app.history().list()[0]), "02 Noon");
    assert!(started(&h.take()) >= 1);
    h.render(0.6);
    h.pump_until("finished", |a, _| a.state() == PlayState::Stopped);
    assert!(!h.host.timers.borrow().contains_key(&Timer::Position));
    assert_eq!(h.app.history().list().len(), 2);
    // The tray / SMTC saw the tracks and states.
    let shown = h.host.shown.borrow();
    assert!(shown.iter().any(
        |(p, s)| p.as_deref().is_some_and(|p| p.ends_with("02 Noon.wav"))
            && *s == PlayState::Playing
    ));
    drop(shown);

    // History is saved after the delay, with times.
    h.app.on_timer(Timer::SavePlaylists);
    assert!(paths::is_file(&paths::join(&data, "history.m3u8")));
    assert!(paths::is_file(&paths::join(&data, TIMES_FILE_NAME)));

    // Next / Prev (the Songs search still says "noon": clear it).
    h.app.set_search(Tab::Songs, "");
    h.app.play_library_tracks(&h.app.song_rows(), 0);
    h.render(0.1);
    assert_eq!(track_title(h.app.now_playing().unwrap()), "01 Dawn");
    h.app.next();
    assert_eq!(track_title(h.app.now_playing().unwrap()), "01 Dusk");
    h.app.prev();
    assert_eq!(track_title(h.app.now_playing().unwrap()), "01 Dawn");
    h.app.prev(); // at the start, Repeat off: restarts
    assert_eq!(track_title(h.app.now_playing().unwrap()), "01 Dawn");
    h.app.set_repeat(Repeat::All);
    h.app.prev();
    assert_eq!(track_title(h.app.now_playing().unwrap()), "02 Noon");
    h.app.command(Command::PlayPause);
    h.render(0.05);
    assert_eq!(h.app.state(), PlayState::Paused);
    h.app.command(Command::Play);
    assert_eq!(h.app.state(), PlayState::Playing);
    h.app.stop();
    assert_eq!(h.app.state(), PlayState::Stopped);

    // Clear history.
    h.app.clear_history();
    assert!(h.app.history().list().is_empty());
    h.app.quit();
    assert!(h.take().contains(&AppEvent::Quit));
}

#[test]
fn volume_and_settings() {
    let tmp = TempDir::new("app_settings");
    let data = tmp.path("data");
    let mut h = Harness::new(&data, None);
    assert_eq!(h.app.volume(), 0.8);
    h.app.set_muted(true);
    h.app.set_volume(0.25);
    assert!(!h.app.muted()); // raising the volume unmutes
    h.app.command(Command::VolumeUp);
    assert!((h.app.volume() - 0.3).abs() < 1e-6);
    h.app.command(Command::Mute);
    assert!(h.app.muted());
    assert_eq!(
        h.take()
            .iter()
            .filter(|e| **e == AppEvent::VolumeChanged)
            .count(),
        1
    );

    assert_eq!(h.app.theme_mode(), ThemeMode::FollowWindows);
    h.app.set_theme_mode(ThemeMode::Dark);
    assert!(h.take().contains(&AppEvent::ThemeChanged(ThemeMode::Dark)));
    assert_eq!(h.app.close_action(), CloseAction::Ask, "never chosen");
    h.app.set_close_to_tray(true);
    assert_eq!(h.app.close_action(), CloseAction::Keep(Background::Tray));
    h.app.set_resume_on_start(false);
    h.app.set_language(Language::Chinese);
    assert!(h.app.is_chinese());
    assert_eq!(h.app.create_playlist(""), h.app.playlists()[0].id);
    assert_eq!(h.app.playlists()[0].list.name, "新建歌单");
    h.app.command(Command::ToggleShuffle);
    h.app.command(Command::CycleRepeat);
    assert_eq!(
        h.app.modes(),
        PlayModes {
            shuffle: true,
            repeat: Repeat::One
        }
    );
    h.app.set_album_sort(AlbumSort::Year);
    h.app.quit();
    drop(h);

    let ini =
        String::from_utf8(std::fs::read(paths::join(&data, "settings.ini")).unwrap()).unwrap();
    for line in [
        "playback.volume=0.3",
        "playback.muted=1",
        "theme=dark",
        "general.close_to_tray=1",
        "general.resume=0",
        "ui.language=zh",
        "playback.mode=2",
        "playback.shuffle=1",
        "playback.repeat=one",
        "albums.sort=year",
    ] {
        assert!(ini.lines().any(|l| l == line), "{line} in\n{ini}");
    }
    let h = Harness::new(&data, None);
    assert!(h.app.muted());
    assert_eq!(h.app.theme_mode(), ThemeMode::Dark);
    assert_eq!(h.app.album_sort(), AlbumSort::Year);
}

#[test]
fn session_resumes_paused() {
    let tmp = TempDir::new("app_session");
    let m = music(&tmp);
    let data = tmp.path("data");
    let mut h = Harness::new(&data, Some(&m));
    h.app.start(&[]);
    wait_scan(&mut h);
    let rows = h.app.song_rows();
    h.app.play_library_tracks(&rows, 1);
    h.render(0.15);
    h.app.play_pause();
    h.render(0.05);
    let pos = h.app.position();
    assert!(pos > 0.05, "{pos}");
    let title = track_title(h.app.now_playing().unwrap()).to_owned();
    h.app.quit();
    drop(h);
    assert!(paths::is_file(&paths::join(&data, QUEUE_FILE_NAME)));

    let mut h = Harness::new(&data, Some(&m));
    h.app.start(&[]);
    assert_eq!(h.app.queue().len(), 3);
    assert_eq!(track_title(h.app.now_playing().unwrap()), title);
    assert_eq!(h.app.queue_source(), &QueueSource::Songs);
    assert_eq!(h.app.state(), PlayState::Paused);
    assert!((h.app.position() - (pos * 10.0).round() / 10.0).abs() < 1e-9);
    // Seeking while resumed only moves the start point.
    h.app.seek(0.1);
    assert_eq!(h.app.position(), 0.1);
    assert_eq!(h.app.state(), PlayState::Paused);
    h.app.play_pause();
    assert_eq!(h.app.state(), PlayState::Playing);
    h.render(0.05);
    assert!(h.app.position() >= 0.1);

    // Resume off: nothing is restored.
    h.app.set_resume_on_start(false);
    h.app.quit();
    drop(h);
    let mut h = Harness::new(&data, Some(&m));
    h.app.start(&[]);
    assert!(h.app.queue().is_empty());
    assert_eq!(h.app.state(), PlayState::Stopped);
}

#[test]
fn lyrics_follow_the_track() {
    let tmp = TempDir::new("app_lyrics");
    let song = tmp.path("one/纸飞机与灯塔.wav");
    write_wav(&song, 0.5, 8000);
    std::fs::write(
        tmp.path("one/纸飞机与灯塔.lrc"),
        "[00:00.00]第一行\n[00:00.00]First line\n[00:00.30]第二行\n",
    )
    .unwrap();
    let other = tmp.path("two/x.wav");
    write_wav(&other, 0.5, 8000);
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    h.app.set_ui_visible(true);
    h.app.open_paths(std::slice::from_ref(&song));
    assert!(h.app.lyrics_loading());
    assert_eq!(
        h.app.lyrics_file_hint().as_deref(),
        Some("纸飞机与灯塔.lrc")
    );
    h.pump_until("lyrics", |a, _| !a.lyrics_loading());
    let l = h.app.lyrics().unwrap();
    assert_eq!(l.lines[0].translation, "First line");
    assert_eq!(h.app.queue_source(), &QueueSource::Files);
    h.render(0.35);
    h.app.on_timer(Timer::Position);
    let ev = h.take();
    assert!(ev.contains(&AppEvent::LyricLine(Some(1))), "{ev:?}");

    h.app.open_paths(&[tmp.path("two")]);
    h.pump_until("lyrics", |a, _| !a.lyrics_loading());
    assert!(h.app.lyrics().is_none());
    assert!(h.take().contains(&AppEvent::LyricsChanged));
}

#[test]
fn play_next_and_up_next_through_the_app() {
    let tmp = TempDir::new("app_upnext");
    let m = music(&tmp);
    let mut h = Harness::new(&tmp.path("data"), Some(&m));
    h.app.start(&[]);
    wait_scan(&mut h);
    let rows = h.app.song_rows();
    h.app.play_library_tracks(&rows, 0);
    let noon = h.app.library().tracks()[rows[2]].clone();
    h.app.play_next(std::slice::from_ref(&noon));
    let un = h.app.up_next(5);
    let t: Vec<&str> = un
        .rows
        .iter()
        .map(|&r| track_title(&h.app.queue()[r]))
        .collect();
    assert_eq!(t, ["02 Noon", "01 Dusk", "02 Noon"]);
    h.app.up_next_remove(2);
    h.app.up_next_move(1, 0);
    let un = h.app.up_next(5);
    let t: Vec<&str> = un
        .rows
        .iter()
        .map(|&r| track_title(&h.app.queue()[r]))
        .collect();
    assert_eq!(t, ["01 Dusk", "02 Noon"]);
    h.app.up_next_play(1);
    assert_eq!(track_title(h.app.now_playing().unwrap()), "02 Noon");
    assert!(h.take().contains(&AppEvent::QueueChanged));
}

#[test]
fn playing_from_a_playlist_and_deleting_it() {
    let tmp = TempDir::new("app_plsrc");
    let m = music(&tmp);
    let data = tmp.path("data");
    let mut h = Harness::new(&data, Some(&m));
    h.app.start(&[]);
    wait_scan(&mut h);
    let all = h.app.library().tracks().to_vec();
    let id = h.app.new_playlist_with("", &all[..2]);
    // Untagged files have no album name to name the list after.
    assert_eq!(h.app.playlist(id).unwrap().list.name, "New playlist");
    h.app.show_playlist(id);
    h.app.set_search(Tab::Playlist, "noon");
    assert_eq!(h.app.list_rows(ListRef::User(id)), [1]);
    h.app.play_list_rows(ListRef::User(id), &[0, 1], 1);
    assert_eq!(h.app.queue_source(), &QueueSource::List(ListRef::User(id)));
    assert_eq!(h.app.queue_source_name(), Some("New playlist"));
    // The session stores the playlist's display index.
    h.app.save_state();
    assert_eq!(h.app.settings().get_int("session.source.kind", 0), 3);
    assert_eq!(h.app.settings().get_int("session.source.playlist", -1), 0);
    assert!(h.app.delete_playlist(id));
    assert_eq!(h.app.queue_source(), &QueueSource::Files);
    assert_eq!(h.app.nav().playlist, None);
    assert_eq!(h.app.search(Tab::Playlist), "");
}

#[test]
fn failing_track_is_skipped() {
    let tmp = TempDir::new("app_fail");
    let good = tmp.path("b.wav");
    write_wav(&good, 0.3, 8000);
    let bad = tmp.path("a.wav");
    std::fs::write(&bad, b"RIFF....not a wav").unwrap();
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    h.app.open_paths(&[bad.clone(), good.clone()]);
    h.render(0.2);
    h.pump_until("skip", |a, ev| {
        a.now_playing().is_some_and(|t| t.path == good)
            && ev.iter().any(|e| matches!(e, AppEvent::TrackFailed { .. }))
    });
    assert_eq!(h.app.queue()[0].state, TrackState::Unplayable);
}

#[test]
fn nav_state() {
    let tmp = TempDir::new("app_nav");
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    assert_eq!(h.app.nav().tab, Tab::Albums);
    h.app.open_album("k");
    h.app.set_lyrics_view(true);
    h.app.set_mini(true);
    assert_eq!(h.app.nav().album.as_deref(), Some("k"));
    h.app.set_tab(Tab::Songs);
    let n = h.app.nav().clone();
    assert_eq!(
        (n.tab, n.album, n.lyrics, n.mini),
        (Tab::Songs, None, false, true)
    );
    assert!(h.take().contains(&AppEvent::NavChanged));
    h.app.command(Command::ShowWindow);
    assert!(h.take().contains(&AppEvent::ShowWindow));
}

/// Repeat one asks the engine for the failing row again and again (until
/// it gives up): the app continues with the next playable row instead of
/// stopping.
#[test]
fn failing_track_is_skipped_in_repeat_one() {
    let tmp = TempDir::new("app_fail_r1");
    let good = tmp.path("b.wav");
    write_wav(&good, 0.3, 8000);
    let bad = tmp.path("缺失.wav"); // missing
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    h.app.set_repeat(Repeat::One);
    h.app.open_paths(&[bad.clone(), good.clone()]);
    h.pump_until("skip", |a, _| {
        a.now_playing().is_some_and(|t| t.path == good) && a.state() == PlayState::Playing
    });
    // Unplayable (the engine) or Missing (the tag loader got there first).
    assert!(!h.app.queue()[0].playable());
    // A queue of failing rows only stops (no endless retries). The engine
    // reports the end when the output reaches it: keep rendering.
    h.app
        .open_paths(&[bad.clone(), tmp.path("also-missing.flac")]);
    let mut stopped = false;
    for _ in 0..100 {
        h.render(0.05);
        if h.app.state() == PlayState::Stopped
            && h.app.queue().items().iter().all(|t| !t.playable())
        {
            stopped = true;
            break;
        }
    }
    assert!(stopped, "{:?}", h.app.state());
}

/// The engine takes the gapless next row about 0.7 s before the current
/// one ends. If the user removes that row from Up next just then, it still
/// plays, and playback then continues with the queue instead of stopping.
#[test]
fn removing_the_prefetched_next_row_keeps_playing() {
    let tmp = TempDir::new("app_prefetch");
    let files: Vec<String> = ["a", "b", "c"]
        .iter()
        .map(|n| {
            let f = tmp.path(&format!("{n}.wav"));
            write_wav(&f, 0.3, 8000);
            f
        })
        .collect();
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    h.app.set_repeat(Repeat::Off);
    h.app.set_ui_visible(true);
    h.app.open_paths(&files);
    // The decode thread fills its ring at once: it has asked for "b".
    std::thread::sleep(std::time::Duration::from_millis(300));
    h.app.up_next_remove(0);
    assert_eq!(h.app.queue().len(), 2);
    h.render(0.5);
    h.render(0.5);
    h.pump_until("c", |a, _| {
        a.now_playing().is_some_and(|t| t.path == files[2])
    });
}

/// A stall answer the engine never acted on (Stop came first) does not
/// restart playback later.
#[test]
fn stale_stall_is_ignored() {
    let tmp = TempDir::new("app_stale_stall");
    let a = tmp.path("a.wav");
    let b = tmp.path("b.wav");
    write_wav(&a, 0.3, 8000);
    write_wav(&b, 0.3, 8000);
    let mut h = Harness::new(&tmp.path("data"), None);
    h.app.start(&[]);
    h.app.set_repeat(Repeat::Off);
    h.app.open_paths(&[a.clone(), b.clone()]);
    h.render(1.5);
    h.pump_until("end", |a, _| a.state() == PlayState::Stopped);
    // Pretend an old answer is still there; the end of a later play-through
    // of the last row must not jump back to it.
    let first = h.app.queue()[0].id;
    h.app.inbox.stalled_after.store(first, Ordering::SeqCst);
    let last = h.app.queue()[1].id;
    h.app.play_id(last, 0.0);
    h.render(0.6);
    h.pump_until("end again", |a, _| a.state() == PlayState::Stopped);
    assert_eq!(
        h.app.now_playing().map(|t| t.path.as_str()),
        Some(b.as_str())
    );
}

#[test]
fn the_close_button_asks_until_the_user_has_chosen() {
    let tmp = TempDir::new("app_close_ask");
    let ini =
        |data: &str| std::fs::read_to_string(paths::join(data, "settings.ini")).unwrap_or_default();

    // Not remembered: asks again next time.
    let data = tmp.path("once");
    let mut h = Harness::new(&data, None);
    assert_eq!(h.app.close_action(), CloseAction::Ask);
    assert_eq!(
        h.app.close_answered(true, false),
        Some(CloseAction::Keep(Background::Tray))
    );
    assert!(!ini(&data).contains("close_to_tray"));
    assert_eq!(h.app.close_action(), CloseAction::Ask);
    // The question said where the app goes: no hint after it.
    h.app.note_closed_to_tray();
    assert!(h.host.notices.borrow().is_empty());

    // "Exit", remembered: the default, but written down as a choice.
    assert_eq!(h.app.close_answered(false, true), Some(CloseAction::Quit));
    assert!(ini(&data).contains("general.close_to_tray=0"));
    assert_eq!(h.app.close_action(), CloseAction::Quit);
    h.app.quit();
    drop(h);
    let mut h = Harness::new(&data, None);
    assert_eq!(h.app.close_action(), CloseAction::Quit, "after a restart");
    // The Options item still changes it.
    h.app.set_close_to_tray(true);
    assert_eq!(h.app.close_action(), CloseAction::Keep(Background::Tray));

    // "Keep in tray", remembered.
    let data = tmp.path("tray");
    let mut h = Harness::new(&data, None);
    assert_eq!(
        h.app.close_answered(true, true),
        Some(CloseAction::Keep(Background::Tray))
    );
    assert!(ini(&data).contains("general.close_to_tray=1"));
    assert_eq!(h.app.close_action(), CloseAction::Keep(Background::Tray));
}

/// What closing does follows the desktop, the user's choice stays.
#[test]
fn closing_without_a_tray_minimises_or_exits() {
    use Background::{Dock, Minimise, Tray};
    let tmp = TempDir::new("app_close_background");
    let mut h = Harness::new(&tmp.path("data"), None);
    // Never chosen: asks wherever there is a choice.
    for (there, action) in [
        (Some(Minimise), CloseAction::Ask),
        (Some(Dock), CloseAction::Ask),
        (Some(Tray), CloseAction::Ask),
        (None, CloseAction::Quit),
    ] {
        h.host.background.set(there);
        assert_eq!(h.app.close_action(), action, "{there:?}");
    }
    // The way there went while the question was open: nothing happens.
    assert_eq!(h.app.close_answered(true, false), None);
    h.host.background.set(Some(Minimise));
    let keep = Some(CloseAction::Keep(Minimise));
    assert_eq!(h.app.close_answered(true, true), keep);
    // The tray was not named: its hint is still due.
    h.app.note_closed_to_tray();
    assert_eq!(h.host.notices.borrow().len(), 1);

    // Chosen once, it holds for every desktop and is never asked again.
    for there in [Minimise, Dock, Tray] {
        h.host.background.set(Some(there));
        assert_eq!(h.app.close_action(), CloseAction::Keep(there));
    }
    h.host.background.set(None);
    assert_eq!(h.app.close_action(), CloseAction::Quit);
    h.app.set_close_to_tray(false);
    h.host.background.set(Some(Minimise));
    assert_eq!(h.app.close_action(), CloseAction::Quit);
}

/// Playing without a sound device says so until something plays.
#[test]
fn no_sound_device_is_remembered_until_it_plays() {
    let tmp = TempDir::new("app_no_sound");
    let song = tmp.path("One Note.wav");
    write_wav(&song, 0.5, 8000);
    let mut h = Harness::new(&tmp.path("data"), None);
    let lost = |silent| EngineEvent::DeviceError {
        message: "gone (simulated)".into(),
        silent,
    };
    h.app.on_engine_event(lost(false));
    assert!(!h.app.no_sound(), "it is being opened again");
    h.app.on_engine_event(lost(true));
    assert!(h.app.no_sound());
    h.app.open_paths(&[song]);
    h.pump_until("playing", |a, _| a.state() == PlayState::Playing);
    assert!(!h.app.no_sound());
    // And forgotten, so that a pause does not bring it back.
    h.pump_until("forgotten", |a, _| !a.no_sound);
}

#[test]
fn always_on_top_for_the_main_window_and_the_strip() {
    let tmp = TempDir::new("app_on_top");
    let data = tmp.path("data");
    let mut h = Harness::new(&data, None);
    let state = |h: &Harness| (h.app.on_top(), h.app.mini_on_top());
    // As before the pin existed: only the strip is on top.
    assert_eq!(state(&h), (false, true));
    h.take();
    h.app.set_on_top(true);
    assert_eq!(state(&h), (true, true));
    assert!(h.take().contains(&AppEvent::SettingsChanged));
    // Trying the pin leaves the strip as it was.
    h.app.set_on_top(false);
    assert_eq!(state(&h), (false, true));
    // Switched off on the strip: off for good, also with the pin on before.
    h.app.set_on_top(true);
    h.app.set_mini(true);
    h.app.set_on_top(false);
    assert_eq!(state(&h), (false, false));
    // The pin still holds for both.
    h.app.set_mini(false);
    h.app.set_on_top(true);
    assert_eq!(state(&h), (true, true));
    assert!(!h.app.over_borderless(), "off by default");
    h.app.set_over_borderless(true);
    // Saved at once.
    drop(h);
    let h = Harness::new(&data, None);
    assert_eq!(state(&h), (true, true));
    assert!(h.app.over_borderless());
}
