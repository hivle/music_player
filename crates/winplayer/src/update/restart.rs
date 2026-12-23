//! The change from the old version to the new one, once the program file has
//! been exchanged.
//!
//! The old version saves everything, closes its windows and gives up being
//! the instance ([`Restart::run`] is the last thing it does). Then it starts
//! the new one and waits, without a window, until that says that it runs
//! ([`Session::confirm`]: a line on the pipe that is its standard output).
//! If it ends before that, or says nothing for [`START_LIMIT`], the old
//! program is put back and started again, and tells the user.
//!
//! How things were (playing, mini mode, in the tray) goes from one to the
//! other in the environment variable [`VARIABLE`], which is taken out of the
//! environment at once ([`Session::take`]); song, position and the window's
//! place are in the settings as always. The new process gets no arguments:
//! the files of the first start were opened long ago.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use super::install::{self, Exchanged};
use super::Place;
use crate::app::Background;

/// The new version has this long to say that it runs. A loaded computer or a
/// virus scanner needs its time; one that hangs for so long never comes.
pub const START_LIMIT: Duration = Duration::from_secs(60);

const VARIABLE: &str = "WP_AFTER_UPDATE";
const READY: &[u8] = b"running\n";

/// How the program was when it ended for an update.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Session {
    /// The update did not work, and this is the old version again.
    pub failed: bool,
    /// The song goes on.
    pub playing: bool,
    /// Mini mode was on.
    pub mini: bool,
    /// Where the strip was, if it was on.
    pub mini_pos: Option<(i32, i32)>,
    /// Where the window was, if it was not on screen.
    pub away: Option<Background>,
}

impl Session {
    fn encode(&self) -> String {
        let mut words = vec![if self.failed { "failed" } else { "new" }.to_owned()];
        if self.playing {
            words.push("playing".into());
        }
        if self.mini {
            words.push("mini".into());
        }
        if let Some((x, y)) = self.mini_pos {
            words.push(format!("at:{x}:{y}"));
        }
        match self.away {
            Some(Background::Minimise) => words.push("minimised".into()),
            Some(Background::Tray | Background::Dock) => words.push("tray".into()),
            None => {}
        }
        words.join(",")
    }

    fn decode(text: &str) -> Session {
        let mut s = Session::default();
        for w in text.split(',') {
            match w {
                "failed" => s.failed = true,
                "playing" => s.playing = true,
                "mini" => s.mini = true,
                "tray" => s.away = Some(Background::Tray),
                "minimised" => s.away = Some(Background::Minimise),
                _ => {
                    let at = w.strip_prefix("at:").and_then(|p| p.split_once(':'));
                    let at = at.and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)));
                    s.mini_pos = at.or(s.mini_pos);
                }
            }
        }
        s
    }

    /// What the version before left for this process. Call it first thing,
    /// while there is one thread: no process this one starts gets to see it.
    pub fn take() -> Option<Session> {
        let text = std::env::var(VARIABLE).ok()?;
        std::env::remove_var(VARIABLE);
        Some(Session::decode(&text))
    }

    /// Tells the version that waits that this one runs.
    pub fn confirm(&self) {
        if !self.failed {
            let mut out = std::io::stdout();
            // (If nobody waits any more, that is fine too.)
            let _ = out.write_all(READY).and_then(|()| out.flush());
        }
    }
}

/// A restart the App asks for ([`crate::app::App::take_restart`]).
#[derive(Debug)]
pub struct Restart {
    /// The program, exchanged.
    pub exchanged: Exchanged,
    /// What it was.
    pub place: Place,
    /// How to go on.
    pub session: Session,
}

impl Restart {
    /// Starts the new version and waits for it. Call it when everything is
    /// saved and this process is no longer the instance.
    pub fn run(self) {
        let program = &self.exchanged.program;
        close_with_us();
        if start_and_wait(program, &self.session, START_LIMIT) {
            self.exchanged.finish(self.place.menu.as_deref());
            return;
        }
        let old = self.exchanged.undo();
        let session = Session {
            failed: true,
            ..self.session
        };
        let mut command = command(&old, &session);
        let _ = install::spawn(command.stdout(Stdio::inherit()));
    }
}

fn command(program: &Path, session: &Session) -> Command {
    let mut c = Command::new(program);
    c.env(VARIABLE, session.encode()).stdin(Stdio::null());
    c
}

/// True once the program says that it runs, or if it ended by itself with
/// success (the user was quick, or another one has taken over).
fn start_and_wait(program: &Path, session: &Session, limit: Duration) -> bool {
    let mut command = command(program, session);
    let Ok(mut child) = install::spawn(command.stdout(Stdio::piped())) else {
        return false;
    };
    let_it_come_forward(&child);
    let (tx, rx) = mpsc::channel();
    let Some(mut out) = child.stdout.take() else {
        return end(child);
    };
    let reader = std::thread::Builder::new().name("wp-restart".into());
    let reading = reader.spawn(move || {
        let mut said = [0; READY.len()];
        if out.read_exact(&mut said).is_ok() && said == READY {
            let _ = tx.send(());
        }
    });
    if reading.is_err() {
        return end(child);
    }
    // (Counted in steps: while the computer sleeps no time passes. And it is
    // the end of the process that counts, not that of the pipe, which
    // another process may have, as with an AppImage.)
    let step = Duration::from_millis(100);
    let mut open = true;
    for _ in 0..limit.as_millis() / step.as_millis() {
        if open {
            match rx.recv_timeout(step) {
                Ok(()) => return true,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => open = false,
            }
        } else {
            std::thread::sleep(step);
        }
        if let Ok(Some(status)) = child.try_wait() {
            return status.success();
        }
    }
    end(child)
}

/// It hangs.
fn end(mut child: Child) -> bool {
    let _ = child.kill();
    let _ = child.wait();
    false
}

/// What the AppImage's launcher has open here (it waits for the end of that,
/// to let go of the old file) does not go on to the new version.
fn close_with_us() {
    #[cfg(target_os = "linux")]
    for e in std::fs::read_dir("/proc/self/fd").into_iter().flatten() {
        let name = e.ok().and_then(|e| e.file_name().into_string().ok());
        let fd = name.and_then(|n| n.parse::<i32>().ok());
        if let Some(fd) = fd.filter(|&fd| fd > 2) {
            // SAFETY: a plain call, which only sets a flag.
            unsafe {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
        }
    }
}

/// Windows lets a new program come to the front only if the one in front
/// allows it.
fn let_it_come_forward(child: &Child) {
    #[cfg(windows)]
    // SAFETY: a plain call.
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(child.id());
    }
    #[cfg(not(windows))]
    let _ = child;
}

#[cfg(test)]
#[path = "restart_tests.rs"]
mod tests;
