//! Single instance on Unix, the counterpart of `shell::instance` (a named
//! mutex and `WM_COPYDATA` on Windows): a lock file says who is the
//! instance, a Unix socket beside it takes the files of later launches.
//!
//! Both live in `$XDG_RUNTIME_DIR` (private to the user, gone after the
//! last logout), else (macOS) in `~/Library/Caches/WinPlayer-instance` (the
//! system deletes old files in the temporary directory, also those of an
//! app that has run for days), else in `winplayer-<uid>` in the temporary directory,
//! which must be a real directory, ours and closed to others: another user
//! may have put something there first. Without a usable directory every
//! launch runs on its own.
//!
//! The lock decides, never the socket file: the kernel drops the lock when
//! the process ends, however it ends, so a socket left by a crash is
//! recognised (nobody holds the lock) and replaced.
//!
//! # Protocol
//!
//! The later launch sends `WPL1`, the length of the rest (`u32`,
//! little-endian) and its paths: absolute, UTF-8, each ended by a NUL. The
//! instance answers one byte once its UI thread has taken them. No answer
//! means the paths were not taken: the instance is quitting (the later
//! launch takes over), or it hangs (the later launch runs on its own after
//! [`REPLY_TIMEOUT`], as on Windows).

use std::fs::{DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wp_core::paths;

/// The most a launch may send. (The kernel caps a command line at 6 MB;
/// relative names grow when made absolute.)
pub const MAX_PAYLOAD: usize = 16 << 20;
/// How long a launch waits for an instance that is starting or quitting.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a launch waits for the answer.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the instance listens to one launch (it sends all at once).
const RECEIVE_TIMEOUT: Duration = Duration::from_secs(2);
const RETRY_EVERY: Duration = Duration::from_millis(50);

const MAGIC: [u8; 4] = *b"WPL1";
const ANSWER: u8 = b'K';
const LOCK_NAME: &str = "winplayer.lock";
const SOCKET_NAME: &str = "winplayer.sock";
const CACHES_NAME: &str = "WinPlayer-instance";

/// Until the sink serves it.
static INSTANCE: Mutex<Option<Instance>> = Mutex::new(None);

/// This process is the instance.
static FIRST: AtomicBool = AtomicBool::new(false);
/// See [`forget`].
static FORGET: AtomicBool = AtomicBool::new(false);

/// Call first thing at start-up. If WinPlayer already runs for this user:
/// brings it to the front, hands it `args` ([`file_args`]; empty = just
/// activate) and returns true — the caller exits. Otherwise this process
/// is the instance from now on (later launches wait until the sink serves
/// them), or, if the other one hangs, runs beside it.
pub fn forward_to_existing_instance(args: &[String]) -> bool {
    let Some(dir) = runtime_dir() else {
        return false;
    };
    match Instance::acquire(&dir, args) {
        Launch::Forwarded => true,
        Launch::First(i) => {
            FIRST.store(true, Ordering::SeqCst);
            *lock(&INSTANCE) = Some(i);
            false
        }
        Launch::Alone => false,
    }
}

/// Whether another process is the instance and this one runs beside it.
pub(crate) fn another() -> bool {
    if FIRST.load(Ordering::SeqCst) {
        return false;
    }
    let lock = runtime_dir().and_then(|d| File::open(d.join(LOCK_NAME)).ok());
    lock.is_some_and(|f| matches!(f.try_lock(), Err(TryLockError::WouldBlock)))
}

/// Uninstalling: the instance takes its lock file with it when it ends.
/// (Not before: a launch meanwhile must still find us.)
pub(crate) fn forget() {
    FORGET.store(true, Ordering::SeqCst);
}

/// The instance [`forward_to_existing_instance`] made of this process
/// (once; for the sink).
pub(crate) fn take() -> Option<Instance> {
    lock(&INSTANCE).take()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Command-line arguments as absolute paths: `file://` URIs (some desktops
/// pass them) are decoded, relative names made absolute, empty ones
/// dropped.
pub fn file_args(args: &[String]) -> Vec<String> {
    args.iter()
        .filter(|a| !a.is_empty())
        .map(|a| super::desktop::path_from_uri(a).unwrap_or_else(|| paths::absolute(a)))
        .collect()
}

/// `dir` is a directory of ours that nobody else can use. Symbolic links
/// are not followed.
fn is_private(dir: &Path) -> bool {
    // SAFETY: a plain call.
    let uid = unsafe { libc::geteuid() };
    std::fs::symlink_metadata(dir)
        .is_ok_and(|m| m.is_dir() && m.uid() == uid && m.mode() & 0o077 == 0)
}

fn runtime_dir_from(xdg: Option<PathBuf>, temp: &Path) -> Option<PathBuf> {
    if let Some(d) = xdg.filter(|d| d.is_absolute() && is_private(d)) {
        return Some(d);
    }
    // SAFETY: a plain call.
    let uid = unsafe { libc::geteuid() };
    let dir = temp.join(format!("winplayer-{uid}"));
    // Fails if it exists, whatever it is; then it has to be private.
    let _ = DirBuilder::new().mode(0o700).create(&dir);
    is_private(&dir).then_some(dir)
}

fn runtime_dir() -> Option<PathBuf> {
    let var = |name| std::env::var_os(name).map(PathBuf::from);
    let mut dir = var("XDG_RUNTIME_DIR");
    if cfg!(target_os = "macos") {
        dir = dir.or_else(|| var("HOME").as_deref().and_then(caches_dir));
    }
    runtime_dir_from(dir, &std::env::temp_dir())
}

/// Our directory in the user's `Library/Caches`, made if it is missing.
/// `None` if a socket's path there would be longer than an address holds
/// (104 bytes with the NUL).
fn caches_dir(home: &Path) -> Option<PathBuf> {
    let dir = home.join("Library/Caches").join(CACHES_NAME);
    if !home.is_absolute() || dir.join(SOCKET_NAME).as_os_str().len() >= 104 {
        return None;
    }
    let _ = DirBuilder::new().mode(0o700).create(&dir);
    Some(dir)
}

/// What a launch turned out to be.
#[derive(Debug)]
pub enum Launch {
    /// Another instance runs and has taken the paths.
    Forwarded,
    /// This process is the instance.
    First(Instance),
    /// Another instance runs but does not answer, or the directory cannot
    /// be used.
    Alone,
}

/// The right to be the instance: the lock, and the socket later launches
/// connect to. Dropping it gives both up.
#[derive(Debug)]
pub struct Instance {
    listener: UnixListener,
    socket: PathBuf,
    /// Released when closed; last field, so after the socket is gone.
    _lock: File,
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
        if FORGET.load(Ordering::SeqCst) {
            self.remove_lock();
        }
    }
}

impl Instance {
    /// Deletes the lock file, and the directory if we made it for this.
    fn remove_lock(&self) {
        let _ = std::fs::remove_file(self.socket.with_file_name(LOCK_NAME));
        let Some(dir) = self.socket.parent() else {
            return;
        };
        // SAFETY: a plain call.
        let made = format!("winplayer-{}", unsafe { libc::geteuid() });
        if (dir.file_name()).is_some_and(|n| n == made.as_str() || n == CACHES_NAME) {
            let _ = std::fs::remove_dir(dir); // (only an empty one goes)
        }
    }

    /// Becomes the instance of `dir` or hands `args` to the one there is.
    pub fn acquire(dir: &Path, args: &[String]) -> Launch {
        Instance::acquire_within(dir, args, CONNECT_TIMEOUT, REPLY_TIMEOUT)
    }

    fn acquire_within(dir: &Path, args: &[String], connect: Duration, reply: Duration) -> Launch {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join(LOCK_NAME));
        let Ok(file) = file else {
            return Launch::Alone;
        };
        let socket = dir.join(SOCKET_NAME);
        let payload = encode(&file_args(args));
        let end = Instant::now() + connect;
        loop {
            match file.try_lock() {
                Ok(()) => return Instance::first(file, socket),
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(_)) => return Launch::Alone,
            }
            match forward(&socket, &payload, reply) {
                Ok(true) => return Launch::Forwarded,
                // It hung up: it is quitting. Its lock is free in a moment.
                Ok(false) => {}
                Err(e) if is_timeout(&e) => return Launch::Alone,
                // It holds the lock but does not listen yet, or any more.
                Err(_) => {}
            }
            if Instant::now() >= end {
                return Launch::Alone;
            }
            std::thread::sleep(RETRY_EVERY);
        }
    }

    fn first(lock: File, socket: PathBuf) -> Launch {
        // Ours to remove while we hold the lock: whoever made it is gone.
        let _ = std::fs::remove_file(&socket);
        let Ok(listener) = UnixListener::bind(&socket) else {
            return Launch::Alone;
        };
        // The sticky bit keeps clean-up jobs away from files in the
        // runtime directory (XDG Base Directory specification).
        for f in [&socket, &socket.with_file_name(LOCK_NAME)] {
            let _ = std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o1600));
        }
        Launch::First(Instance {
            listener,
            socket,
            _lock: lock,
        })
    }

    /// Takes the paths of later launches on a thread of its own, blocked
    /// in `accept` in between. `on_launch` must not block: hand the
    /// [`Request`] to the UI thread.
    pub fn serve(self, on_launch: impl Fn(Request) + Send + 'static) -> io::Result<Server> {
        let listener = self.listener.try_clone()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("wp-instance".into())
            .spawn(move || accept_loop(&listener, &stopped, &on_launch))?;
        Ok(Server {
            stop,
            thread: Some(thread),
            instance: self,
        })
    }
}

fn accept_loop(listener: &UnixListener, stop: &AtomicBool, on_launch: &impl Fn(Request)) {
    loop {
        let accepted = listener.accept();
        if stop.load(Ordering::SeqCst) {
            return;
        }
        match accepted {
            Ok((mut stream, _)) => {
                if let Some(paths) = receive(&mut stream, RECEIVE_TIMEOUT) {
                    on_launch(Request { paths, stream });
                }
            }
            // The launch gave up before we got to it.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                ) => {}
            // Out of descriptors or memory: do not spin until it is over.
            Err(_) => std::thread::sleep(Duration::from_secs(1)),
        }
    }
}

/// Serves later launches until dropped; then the socket is gone and
/// another process may become the instance.
#[derive(Debug)]
pub struct Server {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    instance: Instance,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if !wake_accept(&self.instance) {
            return; // It keeps waiting, but takes nothing any more.
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Makes the `accept` that waits on the instance's socket return. False if
/// it cannot.
fn wake_accept(i: &Instance) -> bool {
    if cfg!(target_os = "macos") {
        // `shutdown` does nothing to a listening socket there. A connection
        // does, if the socket's file is still ours.
        return UnixStream::connect(&i.socket).is_ok();
    }
    // SAFETY: a plain call on a descriptor we own.
    unsafe {
        libc::shutdown(i.listener.as_raw_fd(), libc::SHUT_RDWR);
    }
    true
}

/// The files of a later launch, which waits for the answer.
#[derive(Debug)]
pub struct Request {
    paths: Vec<String>,
    stream: UnixStream,
}

impl Request {
    /// Takes the paths and lets the launch exit. `None` if it has given up
    /// waiting: it plays them itself.
    pub fn accept(mut self) -> Option<Vec<String>> {
        // One byte into an empty socket buffer: never blocks.
        self.stream.write_all(&[ANSWER]).ok()?;
        Some(self.paths)
    }
}

fn is_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

/// The message for `paths`. Paths beyond [`MAX_PAYLOAD`] are left out.
fn encode(paths: &[String]) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    out.extend([0; 4]);
    for p in paths.iter().filter(|p| !p.is_empty()) {
        if out.len() - 8 + p.len() + 1 > MAX_PAYLOAD {
            break;
        }
        out.extend_from_slice(p.as_bytes());
        out.push(0);
    }
    let len = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&len.to_le_bytes());
    out
}

/// The paths of a payload: absolute ones in valid UTF-8 (anything else
/// would name another file here).
fn decode(payload: &[u8]) -> Vec<String> {
    payload
        .split(|&b| b == 0)
        .filter_map(|p| std::str::from_utf8(p).ok())
        .filter(|p| p.starts_with('/'))
        .map(str::to_owned)
        .collect()
}

/// Sends `message`; `Ok(false)` if the instance hung up without answering.
fn forward(socket: &Path, message: &[u8], reply: Duration) -> io::Result<bool> {
    let mut s = UnixStream::connect(socket)?;
    s.set_write_timeout(Some(reply))?;
    s.set_read_timeout(Some(reply))?;
    s.write_all(message)?;
    let mut b = [0u8; 1];
    loop {
        match s.read(&mut b) {
            Ok(n) => return Ok(n == 1 && b[0] == ANSWER),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Fills `buf` with what comes before `end`.
fn read_until(s: &mut UnixStream, mut buf: &mut [u8], end: Instant) -> Option<()> {
    while !buf.is_empty() {
        let left = end.checked_duration_since(Instant::now())?;
        s.set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .ok()?;
        match s.read(buf) {
            Ok(0) => return None,
            Ok(n) => buf = &mut buf[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    Some(())
}

/// Reads one message. `None` for anything that is not ours, too large, cut
/// short or slower than `timeout` in all. Memory grows with what really
/// arrives, not with the length a message claims.
fn receive(s: &mut UnixStream, timeout: Duration) -> Option<Vec<String>> {
    let end = Instant::now() + timeout;
    let mut head = [0u8; 8];
    read_until(s, &mut head, end)?;
    let (magic, len) = head.split_at(4);
    let len = u32::from_le_bytes(len.try_into().ok()?) as usize;
    if magic != MAGIC || len > MAX_PAYLOAD {
        return None;
    }
    let mut payload = Vec::new();
    while payload.len() < len {
        let at = payload.len();
        payload.resize(len.min(at + (64 << 10)), 0);
        read_until(s, &mut payload[at..], end)?;
    }
    Some(decode(&payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testutil::TempDir;
    use std::sync::mpsc;

    const SHORT: Duration = Duration::from_millis(150);

    fn dir(name: &str) -> (TempDir, PathBuf) {
        let t = TempDir::new(name);
        let d = PathBuf::from(t.path("run"));
        DirBuilder::new().mode(0o700).create(&d).unwrap();
        (t, d)
    }

    fn first(dir: &Path) -> Instance {
        match Instance::acquire(dir, &[]) {
            Launch::First(i) => i,
            other => panic!("{other:?}"),
        }
    }

    /// Serves `dir`, answering every launch and sending on its paths.
    fn served(dir: &Path) -> (Server, mpsc::Receiver<Vec<String>>) {
        let (tx, rx) = mpsc::channel();
        let s = first(dir)
            .serve(move |r| {
                if let Some(p) = r.accept() {
                    let _ = tx.send(p);
                }
            })
            .unwrap();
        (s, rx)
    }

    fn strings(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_second_launch_hands_over_absolute_paths() {
        let (_t, d) = dir("inst_forward");
        let (server, rx) = served(&d);
        let args = strings(&["/m/a b/歌 #1.flac", "", "rel.mp3", "file:///m/x%20y.ogg"]);
        assert!(matches!(Instance::acquire(&d, &args), Launch::Forwarded));
        let got = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            got,
            [
                "/m/a b/歌 #1.flac".to_owned(),
                paths::absolute("rel.mp3"),
                "/m/x y.ogg".to_owned()
            ]
        );
        assert!(got.iter().all(|p| p.starts_with('/')));
        // Without files: just "show yourself".
        assert!(matches!(Instance::acquire(&d, &[]), Launch::Forwarded));
        assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap().is_empty());
        // The instance is gone: the next launch is the instance.
        drop(server);
        assert!(!d.join(SOCKET_NAME).exists());
        drop(first(&d));
    }

    #[test]
    fn a_large_selection_arrives_whole() {
        let (_t, d) = dir("inst_large");
        let (_server, rx) = served(&d);
        let many: Vec<String> = (0..5000)
            .map(|i| format!("/音乐/{}/{i}.flac", "深".repeat(60)))
            .collect();
        assert!(matches!(Instance::acquire(&d, &many), Launch::Forwarded));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), many);
        // Too much for one message: cut at a path.
        let huge = vec![format!("/{}", "x".repeat(1 << 20)); 20];
        let m = encode(&huge);
        assert!(m.len() <= MAX_PAYLOAD + 8);
        assert_eq!(decode(&m[8..]).len(), 15);
    }

    #[test]
    fn a_stale_socket_is_replaced() {
        let (_t, d) = dir("inst_stale");
        // What a crash leaves: both files, no lock held.
        drop(UnixListener::bind(d.join(SOCKET_NAME)).unwrap());
        std::fs::write(d.join(LOCK_NAME), "").unwrap();
        assert!(d.join(SOCKET_NAME).exists());
        let (server, rx) = served(&d);
        assert!(matches!(Instance::acquire(&d, &[]), Launch::Forwarded));
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(server);
        // Anything else of that name, too.
        std::fs::write(d.join(SOCKET_NAME), "x").unwrap();
        drop(first(&d));
    }

    #[test]
    fn a_launch_waits_for_an_instance_that_is_still_starting() {
        let (_t, d) = dir("inst_starting");
        let i = first(&d); // listens, but nobody accepts yet
        let d2 = d.clone();
        let second = std::thread::spawn(move || Instance::acquire(&d2, &strings(&["/m/a.mp3"])));
        std::thread::sleep(SHORT);
        assert!(!second.is_finished());
        let (tx, rx) = mpsc::channel();
        let _server = i.serve(move |r| tx.send(r.accept()).unwrap()).unwrap();
        assert!(matches!(second.join().unwrap(), Launch::Forwarded));
        assert_eq!(rx.recv().unwrap().unwrap(), ["/m/a.mp3"]);
    }

    #[test]
    fn a_launch_takes_over_from_an_instance_that_quits() {
        let (_t, d) = dir("inst_quitting");
        // It takes the request but is quitting: no answer.
        let server = first(&d).serve(drop).unwrap();
        let d2 = d.clone();
        let second = std::thread::spawn(move || Instance::acquire(&d2, &[]));
        std::thread::sleep(SHORT);
        drop(server);
        assert!(matches!(second.join().unwrap(), Launch::First(_)));
    }

    #[test]
    fn a_hung_instance_does_not_block_the_launch() {
        let (_t, d) = dir("inst_hung");
        let (tx, rx) = mpsc::channel();
        let _server = first(&d).serve(move |r| tx.send(r).unwrap()).unwrap();
        let r = Instance::acquire_within(&d, &strings(&["/m/a.mp3"]), SHORT, SHORT);
        assert!(matches!(r, Launch::Alone));
        // It wakes up again: the files are playing elsewhere by now.
        assert!(rx.recv().unwrap().accept().is_none());
        // Holding the lock without ever listening: the same.
        let (_t, d) = dir("inst_mute");
        let i = first(&d);
        std::fs::remove_file(d.join(SOCKET_NAME)).unwrap();
        let r = Instance::acquire_within(&d, &[], SHORT, SHORT);
        assert!(matches!(r, Launch::Alone));
        drop(i);
    }

    #[test]
    fn hostile_input_is_refused() {
        let (_t, d) = dir("inst_hostile");
        let (server, rx) = served(&d);
        let sock = d.join(SOCKET_NAME);
        let send = |bytes: &[u8]| {
            let mut s = UnixStream::connect(&sock).unwrap();
            let _ = s.write_all(bytes);
            let _ = s.shutdown(std::net::Shutdown::Write);
            let mut answer = Vec::new();
            let _ = s.read_to_end(&mut answer);
            answer
        };
        let msg = |len: u32, body: &[u8]| {
            let mut m = MAGIC.to_vec();
            m.extend(len.to_le_bytes());
            m.extend(body);
            m
        };
        assert!(send(b"").is_empty());
        assert!(send(b"GET / HTTP/1.1\r\n\r\n").is_empty());
        assert!(send(&msg(u32::MAX, b"/a\0")).is_empty());
        assert!(send(&msg(MAX_PAYLOAD as u32 + 1, &[b'a'; 1 << 16])).is_empty());
        assert!(send(&msg(MAX_PAYLOAD as u32, b"/cut short")).is_empty());
        assert!(rx.try_recv().is_err());
        // Well-formed, but not all of it is a path.
        assert_eq!(
            send(&msg(28, b"/ok.mp3\0rel.mp3\0\0/\xff\xfe\0/b.mp3\0")),
            [ANSWER]
        );
        assert_eq!(rx.recv().unwrap(), ["/ok.mp3", "/b.mp3"]);
        // One that never finishes is dropped, and the next is served.
        let mut slow = UnixStream::connect(&sock).unwrap();
        slow.write_all(b"WPL1").unwrap();
        let t = Instant::now();
        assert!(matches!(Instance::acquire(&d, &[]), Launch::Forwarded));
        assert!(t.elapsed() < RECEIVE_TIMEOUT + Duration::from_secs(2));
        // Stopping does not wait for a connection.
        let t = Instant::now();
        drop(server);
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_trickle_cannot_stretch_the_time_limit() {
        let (mut a, mut b) = UnixStream::pair().unwrap();
        let feeder = std::thread::spawn(move || {
            for c in b"WPL1\x40\0\0\0".iter().chain(&[b'x'; 60]) {
                if a.write_all(&[*c]).is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let t = Instant::now();
        assert!(receive(&mut b, SHORT).is_none());
        assert!(t.elapsed() < SHORT * 4);
        drop(b);
        feeder.join().unwrap();
    }

    #[test]
    fn only_a_private_directory_is_used() {
        let t = TempDir::new("inst_dirs");
        let base = PathBuf::from(&t.0);
        let mode = |p: &Path, m| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
        };
        let xdg = base.join("xdg");
        std::fs::create_dir(&xdg).unwrap();
        mode(&xdg, 0o700);
        assert_eq!(
            runtime_dir_from(Some(xdg.clone()), &base),
            Some(xdg.clone())
        );
        // Readable by others, missing, relative or unset: the fallback.
        let made = runtime_dir_from(None, &base).unwrap();
        assert!(made.starts_with(&base) && is_private(&made));
        mode(&xdg, 0o755);
        for x in [Some(xdg.clone()), Some(base.join("no")), Some("rel".into())] {
            assert_eq!(runtime_dir_from(x, &base), Some(made.clone()));
        }
        // Something else sits at the fallback's place: not used.
        mode(&made, 0o777);
        assert_eq!(runtime_dir_from(None, &base), None);
        std::fs::remove_dir(&made).unwrap();
        mode(&xdg, 0o700);
        std::os::unix::fs::symlink(&xdg, &made).unwrap();
        assert_eq!(runtime_dir_from(None, &base), None);
        // A lock file that is a link is not followed.
        std::os::unix::fs::symlink("/dev/null", xdg.join(LOCK_NAME)).unwrap();
        assert!(matches!(Instance::acquire(&xdg, &[]), Launch::Alone));
    }

    #[test]
    fn an_uninstalled_instance_takes_its_files_along() {
        // SAFETY: a plain call.
        let made = format!("winplayer-{}", unsafe { libc::geteuid() });
        for (name, goes) in [(made.as_str(), true), ("someone else's", false)] {
            let (_t, d) = dir(&format!("inst_forget_{goes}"));
            let d = d.join(name);
            DirBuilder::new().mode(0o700).create(&d).unwrap();
            let i = first(&d);
            assert!(d.join(LOCK_NAME).exists());
            std::fs::remove_file(d.join(SOCKET_NAME)).unwrap();
            i.remove_lock();
            assert!(!d.join(LOCK_NAME).exists());
            assert_eq!(d.exists(), !goes);
        }
    }
}
