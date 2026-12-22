//! SIGTERM, SIGINT and SIGHUP (logging out, `kill`, Ctrl+C, a closed
//! terminal), delivered to ordinary code: the Unix counterpart of
//! `WM_ENDSESSION` and `WM_CLOSE` on the sink window.
//!
//! The handler only writes the signal's number to a pipe; the `wp-signals`
//! thread blocks reading it. The signals are caught, not blocked: a mask
//! would be inherited by the programs we start (`zenity`, `xdg-open`),
//! while caught signals go back to their defaults there.

use std::io::{self, Read};
use std::os::fd::IntoRawFd;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

/// The signals that end the app.
pub const SIGNALS: [i32; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];

/// The pipe's write end (never closed once set).
static PIPE: AtomicI32 = AtomicI32::new(-1);
static WATCHING: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(sig: libc::c_int) {
    let byte = sig as u8;
    // SAFETY: only async-signal-safe work: `write` of one byte from a live
    // local to a pipe that is never closed. It is non-blocking (a full
    // pipe already holds a signal). errno is this thread's own and is put
    // back for the code that was interrupted.
    unsafe {
        #[cfg(target_os = "linux")]
        let errno = libc::__errno_location();
        #[cfg(target_os = "macos")]
        let errno = libc::__error();
        let saved = *errno;
        let _ = libc::write(
            PIPE.load(Ordering::Relaxed),
            std::ptr::from_ref(&byte).cast(),
            1,
        );
        *errno = saved;
    }
}

/// Calls `f` with the number of each [`SIGNALS`] signal the process gets
/// from now on, on a thread of its own. A signal the process was started
/// with ignored (`nohup`, a background job) stays ignored. Once per
/// process; a second call fails with [`io::ErrorKind::AlreadyExists`].
pub fn watch(f: impl Fn(i32) + Send + 'static) -> io::Result<()> {
    if WATCHING.swap(true, Ordering::SeqCst) {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let (mut rx, tx) = io::pipe()?;
    let fd = tx.into_raw_fd();
    // SAFETY: plain calls on a descriptor we own.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
    PIPE.store(fd, Ordering::SeqCst);
    std::thread::Builder::new()
        .name("wp-signals".into())
        .spawn(move || {
            let mut b = [0u8; 1];
            // (`read_exact` retries when a signal interrupts it.)
            while rx.read_exact(&mut b).is_ok() {
                f(i32::from(b[0]));
            }
        })?;
    for sig in SIGNALS {
        // SAFETY: all-zero is a valid `sigaction` (default action, empty
        // mask); the pointers are to live locals, and the handler does
        // only async-signal-safe work.
        unsafe {
            let mut old: libc::sigaction = std::mem::zeroed();
            if libc::sigaction(sig, std::ptr::null(), &mut old) != 0
                || old.sa_sigaction == libc::SIG_IGN
            {
                continue;
            }
            let mut new: libc::sigaction = std::mem::zeroed();
            let handler: extern "C" fn(libc::c_int) = on_signal;
            new.sa_sigaction = handler as libc::sighandler_t;
            new.sa_flags = libc::SA_RESTART;
            if libc::sigaction(sig, &new, std::ptr::null_mut()) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
    }
    Ok(())
}
