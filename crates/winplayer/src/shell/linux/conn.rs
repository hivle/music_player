//! A session-bus connection on `std` only: a Unix socket, `EXTERNAL`
//! authentication, and one reader thread that blocks in `read` (no polling,
//! no wake-ups while the bus is quiet).
//!
//! * [`Conn::send`] and [`Conn::call`] may be used from any thread and never
//!   wait for the peer; the reply callback runs on the reader thread.
//! * [`Conn::call_blocking`] waits for the reply with a timeout. It must not
//!   be used on the reader thread (the reply could never arrive) nor on the
//!   UI thread (it blocks).
//! * [`Conn::run`] is the reader loop: replies go to their callbacks, method
//!   calls and signals to the handler.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::time::Duration;

use super::wire::{Kind, Msg, Value};

/// The bus driver.
pub const DBUS: &str = "org.freedesktop.DBus";
/// The bus driver's object.
pub const DBUS_PATH: &str = "/org/freedesktop/DBus";
/// The standard properties interface.
pub const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// How long connecting, authenticating and `Hello` may take together, and
/// how long one write may block before the connection is given up.
const IO_TIMEOUT: Duration = Duration::from_secs(2);

/// Locks a mutex; a poisoned one is used as it is (the data is plain state).
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Why a call has no reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallError {
    /// The D-Bus error name; [`CallError::TIMEOUT`] or
    /// [`CallError::DISCONNECTED`] for local failures.
    pub name: String,
    /// The error's text, if any.
    pub message: String,
}

impl CallError {
    /// No reply in time.
    pub const TIMEOUT: &'static str = "winplayer.Timeout";
    /// The connection is closed.
    pub const DISCONNECTED: &'static str = "winplayer.Disconnected";

    fn local(name: &str) -> CallError {
        CallError {
            name: name.to_owned(),
            message: String::new(),
        }
    }

    /// The peer does not exist or does not have the method (as opposed to a
    /// failure of the call itself).
    pub fn is_absent(&self) -> bool {
        matches!(
            self.name.as_str(),
            "org.freedesktop.DBus.Error.ServiceUnknown"
                | "org.freedesktop.DBus.Error.NameHasNoOwner"
                | "org.freedesktop.DBus.Error.UnknownMethod"
                | "org.freedesktop.DBus.Error.UnknownObject"
                | "org.freedesktop.DBus.Error.UnknownInterface"
        )
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.name, self.message)
    }
}

impl std::error::Error for CallError {}

/// The outcome of a call.
pub type CallResult = Result<Msg, CallError>;
type Reply = Box<dyn FnOnce(CallResult) + Send>;

struct Inner {
    write: Mutex<UnixStream>,
    serial: AtomicU32,
    pending: Mutex<HashMap<u32, Reply>>,
    name: String,
    dead: AtomicBool,
}

/// A connection to the session bus (cheap to clone).
#[derive(Clone)]
pub struct Conn(Arc<Inner>);

impl std::fmt::Debug for Conn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conn").field("name", &self.0.name).finish()
    }
}

/// The read half of a new connection, for [`Conn::run`].
#[derive(Debug)]
pub struct Incoming(UnixStream);

fn unescape(v: &str) -> Option<Vec<u8>> {
    let b = v.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Some(out)
}

/// The sockets a bus address names, in order (`unix:path=` and
/// `unix:abstract=` transports; others are skipped). `true` = abstract.
pub fn parse_address(addr: &str) -> Vec<(bool, Vec<u8>)> {
    let mut out = Vec::new();
    for one in addr.split(';') {
        let Some(rest) = one.strip_prefix("unix:") else {
            continue;
        };
        for kv in rest.split(',') {
            let found = match kv.split_once('=') {
                Some(("path", v)) => unescape(v).map(|p| (false, p)),
                Some(("abstract", v)) => unescape(v).map(|p| (true, p)),
                _ => None,
            };
            if let Some(f) = found.filter(|(_, p)| !p.is_empty()) {
                out.push(f);
            }
        }
    }
    out
}

fn open_socket() -> io::Result<UnixStream> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::net::SocketAddr;

    let mut candidates = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        .map(|a| parse_address(&a))
        .unwrap_or_default();
    if candidates.is_empty() {
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
            let mut p = dir.as_bytes().to_vec();
            p.extend_from_slice(b"/bus");
            candidates.push((false, p));
        }
    }
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no session bus address");
    for (is_abstract, name) in candidates {
        let addr = if is_abstract {
            SocketAddr::from_abstract_name(&name)
        } else {
            SocketAddr::from_pathname(std::ffi::OsStr::from_bytes(&name))
        };
        match addr.and_then(|a| UnixStream::connect_addr(&a)) {
            Ok(s) => return Ok(s),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn read_line(s: &mut UnixStream) -> io::Result<String> {
    // Byte by byte: nothing past the line may be consumed.
    let mut line = Vec::new();
    let mut b = [0u8; 1];
    while !line.ends_with(b"\r\n") {
        if line.len() > 1024 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        s.read_exact(&mut b)?;
        line.push(b[0]);
    }
    Ok(String::from_utf8_lossy(&line).trim_end().to_owned())
}

/// `EXTERNAL` without naming a user id: the bus takes it from the socket
/// credentials (this also works inside user namespaces).
fn authenticate(s: &mut UnixStream) -> io::Result<()> {
    s.write_all(b"\0AUTH EXTERNAL\r\n")?;
    let mut line = read_line(s)?;
    if line.starts_with("DATA") {
        s.write_all(b"DATA\r\n")?;
        line = read_line(s)?;
    }
    if !line.starts_with("OK") {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the session bus refused EXTERNAL authentication",
        ));
    }
    s.write_all(b"BEGIN\r\n")
}

fn read_msg(s: &mut UnixStream, buf: &mut Vec<u8>) -> io::Result<Option<Msg>> {
    let mut head = [0u8; 16];
    s.read_exact(&mut head)?;
    let total = Msg::frame_len(&head).map_err(|_| io::ErrorKind::InvalidData)?;
    buf.clear();
    buf.extend_from_slice(&head);
    buf.resize(total, 0);
    s.read_exact(&mut buf[16..])?;
    // A message we cannot parse is skipped; the framing is still intact.
    Ok(Msg::decode(buf).ok())
}

impl Conn {
    /// Connects to the session bus and says `Hello`. Bounded by a couple of
    /// seconds even if the bus does not answer.
    pub fn session() -> io::Result<(Conn, Incoming)> {
        let mut s = open_socket()?;
        s.set_read_timeout(Some(IO_TIMEOUT))?;
        s.set_write_timeout(Some(IO_TIMEOUT))?;
        authenticate(&mut s)?;
        s.write_all(&Msg::call(DBUS, DBUS_PATH, DBUS, "Hello").encode(1))?;
        let mut buf = Vec::new();
        let name = loop {
            match read_msg(&mut s, &mut buf)? {
                Some(m) if m.reply_serial == 1 && m.kind == Kind::Return => {
                    break m.arg_str(0).to_owned();
                }
                Some(m) if m.reply_serial == 1 => {
                    return Err(io::Error::other(m.error));
                }
                _ => {}
            }
        };
        s.set_read_timeout(None)?;
        let read = s.try_clone()?;
        let conn = Conn(Arc::new(Inner {
            write: Mutex::new(s),
            serial: AtomicU32::new(2),
            pending: Mutex::new(HashMap::new()),
            name,
            dead: AtomicBool::new(false),
        }));
        Ok((conn, Incoming(read)))
    }

    /// This connection's unique name (`:1.42`).
    pub fn name(&self) -> &str {
        &self.0.name
    }

    /// The connection is closed (by [`close`](Self::close) or the bus).
    pub fn is_closed(&self) -> bool {
        self.0.dead.load(Ordering::Relaxed)
    }

    fn next_serial(&self) -> u32 {
        loop {
            let s = self.0.serial.fetch_add(1, Ordering::Relaxed);
            if s != 0 {
                return s;
            }
        }
    }

    fn write(&self, bytes: &[u8]) -> bool {
        if self.is_closed() {
            return false;
        }
        let mut w = lock(&self.0.write);
        if w.write_all(bytes).is_err() {
            // Part of a message may be out: the stream is unusable.
            self.0.dead.store(true, Ordering::Relaxed);
            let _ = w.shutdown(Shutdown::Both);
            return false;
        }
        true
    }

    /// Sends a message that needs no answer handling (a signal, a reply, or
    /// a call whose result does not matter). False if the connection is
    /// closed.
    pub fn send(&self, mut m: Msg) -> bool {
        if m.kind == Kind::Call {
            m.no_reply = true;
        }
        self.write(&m.encode(self.next_serial()))
    }

    /// Calls a method; `on_reply` runs on the reader thread with the reply
    /// or the error (at once, on the calling thread, if the connection is
    /// closed). There is no timeout: a peer that never answers leaves the
    /// callback waiting until the connection ends.
    pub fn call(&self, m: Msg, on_reply: impl FnOnce(CallResult) + Send + 'static) {
        self.call_serial(m, Box::new(on_reply));
    }

    fn call_serial(&self, m: Msg, on_reply: Reply) -> u32 {
        let serial = self.next_serial();
        // Registered first: the reply may arrive before `write` returns.
        lock(&self.0.pending).insert(serial, on_reply);
        if !self.write(&m.encode(serial)) {
            if let Some(cb) = lock(&self.0.pending).remove(&serial) {
                cb(Err(CallError::local(CallError::DISCONNECTED)));
            }
        }
        serial
    }

    /// Calls a method and waits up to `timeout` for the answer. Not for the
    /// reader thread or the UI thread.
    pub fn call_blocking(&self, m: Msg, timeout: Duration) -> CallResult {
        let (tx, rx) = mpsc::channel();
        let serial = self.call_serial(
            m,
            Box::new(move |r| {
                let _ = tx.send(r);
            }),
        );
        match rx.recv_timeout(timeout) {
            Ok(r) => r,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                lock(&self.0.pending).remove(&serial);
                Err(CallError::local(CallError::TIMEOUT))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(CallError::local(CallError::DISCONNECTED))
            }
        }
    }

    /// Asks the bus to deliver signals matching `rule`.
    pub fn add_match(&self, rule: &str) {
        self.send(Msg::call(DBUS, DBUS_PATH, DBUS, "AddMatch").args(vec![Value::str(rule)]));
    }

    /// Asks for a well-known name (not queued; an existing owner keeps it).
    pub fn request_name(&self, name: &str) {
        self.send(
            Msg::call(DBUS, DBUS_PATH, DBUS, "RequestName")
                .args(vec![Value::str(name), Value::U32(4)]),
        );
    }

    /// Closes the socket: [`run`](Self::run) returns, pending calls fail.
    /// Messages already sent are still delivered.
    pub fn close(&self) {
        self.0.dead.store(true, Ordering::Relaxed);
        let _ = lock(&self.0.write).shutdown(Shutdown::Both);
    }

    /// The reader loop: blocks until the connection ends. `handler` gets
    /// every method call and signal; it must not block (in particular not
    /// in [`call_blocking`](Self::call_blocking)).
    pub fn run(&self, incoming: Incoming, mut handler: impl FnMut(&Conn, Msg)) {
        let mut s = incoming.0;
        let mut buf = Vec::new();
        loop {
            match read_msg(&mut s, &mut buf) {
                Ok(Some(m)) => match m.kind {
                    Kind::Return | Kind::Error => {
                        let cb = lock(&self.0.pending).remove(&m.reply_serial);
                        if let Some(cb) = cb {
                            cb(if m.kind == Kind::Return {
                                Ok(m)
                            } else {
                                Err(CallError {
                                    message: m.arg_str(0).to_owned(),
                                    name: m.error,
                                })
                            });
                        }
                    }
                    Kind::Call | Kind::Signal => handler(self, m),
                },
                Ok(None) => {}
                Err(_) => break,
            }
        }
        self.close();
        let pending: Vec<Reply> = lock(&self.0.pending).drain().map(|(_, cb)| cb).collect();
        for cb in pending {
            cb(Err(CallError::local(CallError::DISCONNECTED)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(
            parse_address("unix:path=/run/user/1000/bus"),
            vec![(false, b"/run/user/1000/bus".to_vec())]
        );
        assert_eq!(
            parse_address("tcp:host=x;unix:abstract=/tmp/dbus-A%20b,guid=00ff;unix:path=/p,guid=1"),
            vec![(true, b"/tmp/dbus-A b".to_vec()), (false, b"/p".to_vec())]
        );
        assert!(parse_address("unix:path=%zz").is_empty());
        assert!(parse_address("").is_empty());
    }
}
