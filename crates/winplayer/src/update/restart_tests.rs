use super::*;

#[test]
fn a_session_goes_through_the_environment() {
    let all = [
        Session::default(),
        Session {
            failed: true,
            playing: true,
            mini: true,
            mini_pos: Some((-1200, 40)),
            away: Some(Background::Minimise),
        },
        Session {
            away: Some(Background::Tray),
            ..Session::default()
        },
    ];
    for s in all {
        assert_eq!(Session::decode(&s.encode()), s);
    }
    // Words of a later version, or nonsense.
    for odd in ["", "new,later=1", "at:x:y", ",,,"] {
        assert_eq!(Session::decode(odd), Session::default(), "{odd}");
    }
}

#[cfg(unix)]
mod programs {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::time::Instant;

    use super::*;
    use crate::app::testutil::TempDir;

    fn script(tmp: &TempDir, body: &str) -> PathBuf {
        let p = Path::new(&tmp.0).join("p");
        fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[test]
    fn the_new_version_is_waited_for() {
        #[cfg(target_os = "linux")]
        let _one = crate::shell::linux::script_lock();
        let tmp = TempDir::new("upd_restart");
        let s = Session {
            playing: true,
            ..Session::default()
        };
        let starts = |body: &str, limit: u64| {
            let p = script(&tmp, body);
            let t = Instant::now();
            let r = start_and_wait(&p, &s, Duration::from_millis(limit));
            (r, t.elapsed().as_millis())
        };
        // It says so and goes on; it gets the session and no arguments.
        let (ok, ms) = starts(
            "[ \"$WP_AFTER_UPDATE$#\" = new,playing0 ] || exit 9\nsleep 0.3; echo running; exec sleep 3",
            20_000,
        );
        assert!(ok && (300..2500).contains(&ms), "{ms}");
        // It ends before: badly, or because the user was quick.
        assert!(!starts("exit 3", 20_000).0);
        assert!(!starts("kill -11 $$", 20_000).0);
        assert!(starts("exit 0", 20_000).0);
        // The pipe's other end lives on in another process.
        let (ok, ms) = starts("sleep 5 & exit 3", 20_000);
        assert!(!ok && ms < 3000, "{ms}");
        // It hangs, and says something else.
        let (ok, ms) = starts("echo hello world; exec sleep 30", 600);
        assert!(!ok && (500..5000).contains(&ms), "{ms}");
        // It closes its output and hangs.
        let (ok, ms) = starts("exec >&-; exec sleep 30", 600);
        assert!(!ok && (500..5000).contains(&ms), "{ms}");
        assert!(!start_and_wait(Path::new("/no/such"), &s, START_LIMIT));
    }
}
