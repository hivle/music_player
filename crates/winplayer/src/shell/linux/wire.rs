//! The D-Bus wire format: values, signatures and messages (D-Bus
//! specification, "Message Protocol"). Only what a session-bus client
//! needs: no file descriptors, messages are written little-endian and read
//! in either byte order. Nothing here panics on bad input; a malformed
//! message is a [`Malformed`] error.

use std::fmt;

/// Largest message accepted from the bus (the specification allows 128 MiB;
/// nothing this app talks to comes near).
pub const MAX_MESSAGE: usize = 16 << 20;
/// Deepest container nesting accepted.
const MAX_DEPTH: u32 = 32;

/// A D-Bus value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// `y`
    U8(u8),
    /// `b`
    Bool(bool),
    /// `n`
    I16(i16),
    /// `q`
    U16(u16),
    /// `i`
    I32(i32),
    /// `u`
    U32(u32),
    /// `x`
    I64(i64),
    /// `t`
    U64(u64),
    /// `d`
    F64(f64),
    /// `s`
    Str(String),
    /// `o`
    Path(String),
    /// `g`
    Sig(String),
    /// `ay` (kept apart from [`Value::Array`]: icons are large).
    Bytes(Vec<u8>),
    /// `a` + the element signature.
    Array(String, Vec<Value>),
    /// `a{kv}`: key signature, value signature, entries.
    Dict(String, String, Vec<(Value, Value)>),
    /// `(...)`
    Struct(Vec<Value>),
    /// `v`
    Variant(Box<Value>),
}

impl Value {
    /// `s` from a string slice.
    pub fn str(s: &str) -> Value {
        Value::Str(s.to_owned())
    }

    /// `v` holding `v`.
    pub fn variant(v: Value) -> Value {
        Value::Variant(Box::new(v))
    }

    /// `as`
    pub fn strs<S: AsRef<str>>(items: &[S]) -> Value {
        Value::Array(
            "s".into(),
            items.iter().map(|s| Value::str(s.as_ref())).collect(),
        )
    }

    /// `a{sv}` from name / value pairs (each value is wrapped in a variant).
    pub fn vardict(entries: Vec<(&str, Value)>) -> Value {
        Value::Dict(
            "s".into(),
            "v".into(),
            entries
                .into_iter()
                .map(|(k, v)| (Value::str(k), Value::variant(v)))
                .collect(),
        )
    }

    /// Appends this value's signature to `out`.
    pub fn sig_into(&self, out: &mut String) {
        match self {
            Value::U8(_) => out.push('y'),
            Value::Bool(_) => out.push('b'),
            Value::I16(_) => out.push('n'),
            Value::U16(_) => out.push('q'),
            Value::I32(_) => out.push('i'),
            Value::U32(_) => out.push('u'),
            Value::I64(_) => out.push('x'),
            Value::U64(_) => out.push('t'),
            Value::F64(_) => out.push('d'),
            Value::Str(_) => out.push('s'),
            Value::Path(_) => out.push('o'),
            Value::Sig(_) => out.push('g'),
            Value::Bytes(_) => out.push_str("ay"),
            Value::Array(e, _) => {
                out.push('a');
                out.push_str(e);
            }
            Value::Dict(k, v, _) => {
                out.push_str("a{");
                out.push_str(k);
                out.push_str(v);
                out.push('}');
            }
            Value::Struct(items) => {
                out.push('(');
                for i in items {
                    i.sig_into(out);
                }
                out.push(')');
            }
            Value::Variant(_) => out.push('v'),
        }
    }

    /// This value's signature.
    pub fn sig(&self) -> String {
        let mut s = String::new();
        self.sig_into(&mut s);
        s
    }

    /// The value inside any number of variants.
    pub fn unwrap_variant(&self) -> &Value {
        let mut v = self;
        while let Value::Variant(inner) = v {
            v = inner;
        }
        v
    }

    /// The text of `s`, `o` or `g` (also inside a variant).
    pub fn as_str(&self) -> Option<&str> {
        match self.unwrap_variant() {
            Value::Str(s) | Value::Path(s) | Value::Sig(s) => Some(s),
            _ => None,
        }
    }

    /// `u` (also inside a variant).
    pub fn as_u32(&self) -> Option<u32> {
        match self.unwrap_variant() {
            Value::U32(v) => Some(*v),
            _ => None,
        }
    }

    /// `i` (also inside a variant).
    pub fn as_i32(&self) -> Option<i32> {
        match self.unwrap_variant() {
            Value::I32(v) => Some(*v),
            _ => None,
        }
    }

    /// `x` (also inside a variant).
    pub fn as_i64(&self) -> Option<i64> {
        match self.unwrap_variant() {
            Value::I64(v) => Some(*v),
            _ => None,
        }
    }

    /// `d` (also inside a variant).
    pub fn as_f64(&self) -> Option<f64> {
        match self.unwrap_variant() {
            Value::F64(v) => Some(*v),
            _ => None,
        }
    }

    /// `b` (also inside a variant).
    pub fn as_bool(&self) -> Option<bool> {
        match self.unwrap_variant() {
            Value::Bool(v) => Some(*v),
            _ => None,
        }
    }

    /// The items of an array or struct (also inside a variant).
    pub fn items(&self) -> &[Value] {
        match self.unwrap_variant() {
            Value::Array(_, v) | Value::Struct(v) => v,
            _ => &[],
        }
    }

    /// The entry `key` of an `a{s?}` dictionary (also inside a variant).
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self.unwrap_variant() {
            Value::Dict(_, _, entries) => entries
                .iter()
                .find(|(k, _)| k.as_str() == Some(key))
                .map(|(_, v)| v),
            _ => None,
        }
    }

    /// The strings of an `as` / `ao` (also inside a variant).
    pub fn str_items(&self) -> Vec<&str> {
        self.items().iter().filter_map(Value::as_str).collect()
    }
}

/// A message that does not follow the wire format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed;

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("malformed D-Bus message")
    }
}

impl std::error::Error for Malformed {}

/// The first complete type of `sig` and the rest.
pub fn split_type(sig: &str) -> Option<(&str, &str)> {
    fn end(b: &[u8], at: usize, depth: u32) -> Option<usize> {
        if depth > MAX_DEPTH {
            return None;
        }
        match *b.get(at)? {
            b'a' => end(b, at + 1, depth + 1),
            open @ (b'(' | b'{') => {
                let close = if open == b'(' { b')' } else { b'}' };
                let mut i = at + 1;
                while *b.get(i)? != close {
                    i = end(b, i, depth + 1)?;
                }
                Some(i + 1)
            }
            b'y' | b'b' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'd' | b's' | b'o' | b'g'
            | b'v' | b'h' => Some(at + 1),
            _ => None,
        }
    }
    let n = end(sig.as_bytes(), 0, 0)?;
    Some(sig.split_at(n))
}

fn align_of(sig: &str) -> usize {
    match sig.as_bytes().first() {
        Some(b'n' | b'q') => 2,
        Some(b'b' | b'i' | b'u' | b's' | b'o' | b'a' | b'h') => 4,
        Some(b'x' | b't' | b'd' | b'(' | b'{') => 8,
        _ => 1,
    }
}

fn pad(buf: &mut Vec<u8>, n: usize) {
    while !buf.len().is_multiple_of(n) {
        buf.push(0);
    }
}

fn put_u32(buf: &mut Vec<u8>, v: u32) {
    pad(buf, 4);
    buf.extend_from_slice(&v.to_le_bytes());
}

fn put_str(buf: &mut Vec<u8>, s: &str) {
    put_u32(buf, s.len() as u32);
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
}

fn put_sig(buf: &mut Vec<u8>, s: &str) {
    buf.push(s.len().min(255) as u8);
    buf.extend_from_slice(&s.as_bytes()[..s.len().min(255)]);
    buf.push(0);
}

/// Opens an array: writes the length slot and the element padding; returns
/// (slot offset, first element offset).
fn open_array(buf: &mut Vec<u8>, elem_align: usize) -> (usize, usize) {
    put_u32(buf, 0);
    let slot = buf.len() - 4;
    pad(buf, elem_align);
    (slot, buf.len())
}

fn close_array(buf: &mut [u8], (slot, start): (usize, usize)) {
    let len = (buf.len() - start) as u32;
    buf[slot..slot + 4].copy_from_slice(&len.to_le_bytes());
}

/// Appends `v` (little-endian). `buf` must start at an 8-byte boundary of
/// the message (a header or a body).
pub fn put(buf: &mut Vec<u8>, v: &Value) {
    match v {
        Value::U8(x) => buf.push(*x),
        Value::Bool(x) => put_u32(buf, u32::from(*x)),
        Value::I16(x) => {
            pad(buf, 2);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        Value::U16(x) => {
            pad(buf, 2);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        Value::I32(x) => {
            pad(buf, 4);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        Value::U32(x) => put_u32(buf, *x),
        Value::I64(x) => {
            pad(buf, 8);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        Value::U64(x) => {
            pad(buf, 8);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        Value::F64(x) => {
            pad(buf, 8);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        Value::Str(s) | Value::Path(s) => put_str(buf, s),
        Value::Sig(s) => put_sig(buf, s),
        Value::Bytes(b) => {
            put_u32(buf, b.len() as u32);
            buf.extend_from_slice(b);
        }
        Value::Array(elem, items) => {
            let a = open_array(buf, align_of(elem));
            for i in items {
                put(buf, i);
            }
            close_array(buf, a);
        }
        Value::Dict(_, _, entries) => {
            let a = open_array(buf, 8);
            for (k, val) in entries {
                pad(buf, 8);
                put(buf, k);
                put(buf, val);
            }
            close_array(buf, a);
        }
        Value::Struct(items) => {
            pad(buf, 8);
            for i in items {
                put(buf, i);
            }
        }
        Value::Variant(inner) => {
            put_sig(buf, &inner.sig());
            put(buf, inner);
        }
    }
}

/// Reads values out of a header or body.
struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    big: bool,
}

impl<'a> Reader<'a> {
    fn align(&mut self, n: usize) -> Result<(), Malformed> {
        let p = self.pos.div_ceil(n) * n;
        if p > self.buf.len() {
            return Err(Malformed);
        }
        self.pos = p;
        Ok(())
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], Malformed> {
        let end = self.pos.checked_add(n).ok_or(Malformed)?;
        let s = self.buf.get(self.pos..end).ok_or(Malformed)?;
        self.pos = end;
        Ok(s)
    }

    fn fixed<const N: usize>(&mut self) -> Result<[u8; N], Malformed> {
        self.align(N)?;
        let mut a = [0u8; N];
        a.copy_from_slice(self.take(N)?);
        if self.big {
            a.reverse();
        }
        Ok(a)
    }

    fn u32(&mut self) -> Result<u32, Malformed> {
        Ok(u32::from_le_bytes(self.fixed()?))
    }

    fn text(&mut self, len: usize) -> Result<String, Malformed> {
        let s = std::str::from_utf8(self.take(len)?).map_err(|_| Malformed)?;
        if self.take(1)? != [0] {
            return Err(Malformed);
        }
        Ok(s.to_owned())
    }

    fn value(&mut self, sig: &str, depth: u32) -> Result<Value, Malformed> {
        if depth > MAX_DEPTH {
            return Err(Malformed);
        }
        let b = sig.as_bytes();
        Ok(match b.first().ok_or(Malformed)? {
            b'y' => Value::U8(self.take(1)?[0]),
            b'b' => Value::Bool(self.u32()? != 0),
            b'n' => Value::I16(i16::from_le_bytes(self.fixed()?)),
            b'q' => Value::U16(u16::from_le_bytes(self.fixed()?)),
            b'i' => Value::I32(i32::from_le_bytes(self.fixed()?)),
            b'u' | b'h' => Value::U32(self.u32()?),
            b'x' => Value::I64(i64::from_le_bytes(self.fixed()?)),
            b't' => Value::U64(u64::from_le_bytes(self.fixed()?)),
            b'd' => Value::F64(f64::from_le_bytes(self.fixed()?)),
            b's' => {
                let n = self.u32()? as usize;
                Value::Str(self.text(n)?)
            }
            b'o' => {
                let n = self.u32()? as usize;
                Value::Path(self.text(n)?)
            }
            b'g' => {
                let n = self.take(1)?[0] as usize;
                Value::Sig(self.text(n)?)
            }
            b'v' => {
                let n = self.take(1)?[0] as usize;
                let inner = self.text(n)?;
                let (one, rest) = split_type(&inner).ok_or(Malformed)?;
                if !rest.is_empty() {
                    return Err(Malformed);
                }
                Value::variant(self.value(one, depth + 1)?)
            }
            b'a' => {
                let elem = &sig[1..];
                let len = self.u32()? as usize;
                self.align(align_of(elem))?;
                let end = self.pos.checked_add(len).ok_or(Malformed)?;
                if end > self.buf.len() {
                    return Err(Malformed);
                }
                if elem == "y" {
                    return Ok(Value::Bytes(self.take(len)?.to_vec()));
                }
                if let Some(inner) = elem.strip_prefix('{') {
                    let inner = inner.strip_suffix('}').ok_or(Malformed)?;
                    let (k, v) = split_type(inner).ok_or(Malformed)?;
                    let mut entries = Vec::new();
                    while self.pos < end {
                        self.align(8)?;
                        let key = self.value(k, depth + 1)?;
                        let val = self.value(v, depth + 1)?;
                        entries.push((key, val));
                    }
                    Value::Dict(k.to_owned(), v.to_owned(), entries)
                } else {
                    let mut items = Vec::new();
                    while self.pos < end {
                        items.push(self.value(elem, depth + 1)?);
                    }
                    Value::Array(elem.to_owned(), items)
                }
            }
            b'(' => {
                self.align(8)?;
                let mut rest = sig[1..].strip_suffix(')').ok_or(Malformed)?;
                let mut items = Vec::new();
                while !rest.is_empty() {
                    let (one, more) = split_type(rest).ok_or(Malformed)?;
                    items.push(self.value(one, depth + 1)?);
                    rest = more;
                }
                Value::Struct(items)
            }
            _ => return Err(Malformed),
        })
    }
}

/// Reads the values of signature `sig` from `buf` (which starts at an
/// 8-byte boundary of the message).
pub fn parse(sig: &str, buf: &[u8], big_endian: bool) -> Result<Vec<Value>, Malformed> {
    let mut r = Reader {
        buf,
        pos: 0,
        big: big_endian,
    };
    let mut out = Vec::new();
    let mut rest = sig;
    while !rest.is_empty() {
        let (one, more) = split_type(rest).ok_or(Malformed)?;
        out.push(r.value(one, 0)?);
        rest = more;
    }
    Ok(out)
}

/// What a message is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    /// A method call.
    #[default]
    Call,
    /// A method reply.
    Return,
    /// An error reply.
    Error,
    /// A signal.
    Signal,
}

/// A message. Absent header fields are empty strings (0 for
/// `reply_serial`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Msg {
    /// Call, reply, error or signal.
    pub kind: Kind,
    /// The caller wants no reply.
    pub no_reply: bool,
    /// Assigned when the message is sent.
    pub serial: u32,
    /// The call this answers.
    pub reply_serial: u32,
    /// Object path.
    pub path: String,
    /// Interface.
    pub interface: String,
    /// Method or signal name.
    pub member: String,
    /// Error name (error replies).
    pub error: String,
    /// The peer the message is for.
    pub destination: String,
    /// The peer that sent it (filled in by the bus).
    pub sender: String,
    /// The arguments.
    pub body: Vec<Value>,
}

impl Msg {
    /// A method call.
    pub fn call(destination: &str, path: &str, interface: &str, member: &str) -> Msg {
        Msg {
            kind: Kind::Call,
            destination: destination.to_owned(),
            path: path.to_owned(),
            interface: interface.to_owned(),
            member: member.to_owned(),
            ..Msg::default()
        }
    }

    /// A signal.
    pub fn signal(path: &str, interface: &str, member: &str) -> Msg {
        Msg {
            kind: Kind::Signal,
            path: path.to_owned(),
            interface: interface.to_owned(),
            member: member.to_owned(),
            ..Msg::default()
        }
    }

    /// Sets the arguments.
    pub fn args(mut self, body: Vec<Value>) -> Msg {
        self.body = body;
        self
    }

    /// The reply to this call.
    pub fn reply(&self, body: Vec<Value>) -> Msg {
        Msg {
            kind: Kind::Return,
            reply_serial: self.serial,
            destination: self.sender.clone(),
            body,
            ..Msg::default()
        }
    }

    /// An error reply to this call.
    pub fn error_reply(&self, name: &str, text: &str) -> Msg {
        Msg {
            kind: Kind::Error,
            reply_serial: self.serial,
            destination: self.sender.clone(),
            error: name.to_owned(),
            body: vec![Value::str(text)],
            ..Msg::default()
        }
    }

    /// Argument `i`.
    pub fn arg(&self, i: usize) -> Option<&Value> {
        self.body.get(i)
    }

    /// Argument `i` as text (`""` if it is not text).
    pub fn arg_str(&self, i: usize) -> &str {
        self.arg(i).and_then(Value::as_str).unwrap_or("")
    }

    /// The whole message on the wire, with `serial`.
    pub fn encode(&self, serial: u32) -> Vec<u8> {
        let mut body = Vec::new();
        let mut sig = String::new();
        for v in &self.body {
            v.sig_into(&mut sig);
            put(&mut body, v);
        }
        let kind = match self.kind {
            Kind::Call => 1,
            Kind::Return => 2,
            Kind::Error => 3,
            Kind::Signal => 4,
        };
        let mut b = vec![b'l', kind, u8::from(self.no_reply), 1];
        b.extend_from_slice(&(body.len() as u32).to_le_bytes());
        b.extend_from_slice(&serial.to_le_bytes());
        let fields = open_array(&mut b, 8);
        let mut field = |code: u8, v: Value| {
            pad(&mut b, 8);
            b.push(code);
            put(&mut b, &Value::variant(v));
        };
        for (code, text, is_path) in [
            (1, &self.path, true),
            (2, &self.interface, false),
            (3, &self.member, false),
            (4, &self.error, false),
            (6, &self.destination, false),
        ] {
            if !text.is_empty() {
                field(
                    code,
                    if is_path {
                        Value::Path(text.clone())
                    } else {
                        Value::Str(text.clone())
                    },
                );
            }
        }
        if self.reply_serial != 0 {
            field(5, Value::U32(self.reply_serial));
        }
        if !sig.is_empty() {
            field(8, Value::Sig(sig));
        }
        close_array(&mut b, fields);
        pad(&mut b, 8);
        b.extend_from_slice(&body);
        b
    }

    /// The total length of the message whose first 16 bytes are `head`.
    pub fn frame_len(head: &[u8; 16]) -> Result<usize, Malformed> {
        let big = match head[0] {
            b'l' => false,
            b'B' => true,
            _ => return Err(Malformed),
        };
        let rd = |i: usize| {
            let a = [head[i], head[i + 1], head[i + 2], head[i + 3]];
            if big {
                u32::from_be_bytes(a)
            } else {
                u32::from_le_bytes(a)
            }
        };
        let body = rd(4) as usize;
        let fields = rd(12) as usize;
        let total = 16usize
            .checked_add(fields.div_ceil(8) * 8)
            .and_then(|n| n.checked_add(body))
            .ok_or(Malformed)?;
        if total > MAX_MESSAGE || fields > MAX_MESSAGE {
            return Err(Malformed);
        }
        Ok(total)
    }

    /// Parses a whole message (as framed by [`frame_len`](Self::frame_len)).
    pub fn decode(buf: &[u8]) -> Result<Msg, Malformed> {
        let head: &[u8; 16] = buf
            .get(..16)
            .and_then(|h| h.try_into().ok())
            .ok_or(Malformed)?;
        if Msg::frame_len(head)? != buf.len() || head[3] != 1 {
            return Err(Malformed);
        }
        let big = head[0] == b'B';
        let mut r = Reader { buf, pos: 4, big };
        let body_len = r.u32()? as usize;
        let serial = r.u32()?;
        let mut m = Msg {
            kind: match head[1] {
                1 => Kind::Call,
                2 => Kind::Return,
                3 => Kind::Error,
                4 => Kind::Signal,
                _ => return Err(Malformed),
            },
            no_reply: head[2] & 1 != 0,
            serial,
            ..Msg::default()
        };
        let mut sig = String::new();
        let fields = r.value("a(yv)", 0)?;
        for f in fields.items() {
            let (Some(Value::U8(code)), Some(v)) = (f.items().first(), f.items().get(1)) else {
                return Err(Malformed);
            };
            let text = || v.as_str().unwrap_or("").to_owned();
            match code {
                1 => m.path = text(),
                2 => m.interface = text(),
                3 => m.member = text(),
                4 => m.error = text(),
                5 => m.reply_serial = v.as_u32().ok_or(Malformed)?,
                6 => m.destination = text(),
                7 => m.sender = text(),
                8 => sig = text(),
                _ => {}
            }
        }
        r.align(8)?;
        let body = r.take(body_len)?;
        m.body = parse(&sig, body, big)?;
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<Value> {
        vec![
            Value::U8(7),
            Value::Bool(true),
            Value::I16(-3),
            Value::U16(9),
            Value::I32(-70000),
            Value::U32(70000),
            Value::I64(-5_000_000_000),
            Value::U64(5_000_000_000),
            Value::F64(0.25),
            Value::str("héllo"),
            Value::Path("/a/b".into()),
            Value::Sig("a{sv}".into()),
            Value::Bytes(vec![1, 2, 3]),
            Value::strs(&["x", "yy"]),
            Value::vardict(vec![
                ("n", Value::I64(1)),
                ("s", Value::strs::<&str>(&[])),
                (
                    "t",
                    Value::Struct(vec![Value::U8(1), Value::F64(2.0), Value::str("z")]),
                ),
            ]),
            Value::Array(
                "(ia{sv}av)".into(),
                vec![Value::Struct(vec![
                    Value::I32(1),
                    Value::vardict(vec![("label", Value::str("Play"))]),
                    Value::Array("v".into(), vec![Value::variant(Value::U8(1))]),
                ])],
            ),
            Value::Array("x".into(), Vec::new()),
            Value::U8(1),
        ]
    }

    #[test]
    fn values_round_trip() {
        let m = Msg::call("org.x", "/p", "org.x.I", "M").args(sample());
        let bytes = m.encode(42);
        let back = Msg::decode(&bytes).unwrap();
        assert_eq!(back.serial, 42);
        assert_eq!(back.member, "M");
        assert_eq!(back.destination, "org.x");
        assert_eq!(back.body, sample());
    }

    #[test]
    fn a_known_message_is_byte_exact() {
        // The Hello call as the reference implementation writes it.
        let m = Msg::call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "Hello",
        );
        let b = m.encode(1);
        assert_eq!(&b[..16], b"l\x01\x00\x01\0\0\0\0\x01\0\0\0\x6d\0\0\0");
        assert_eq!(b.len() % 8, 0);
        assert_eq!(&b[16..24], b"\x01\x01o\0\x15\0\0\0");
    }

    #[test]
    fn big_endian_is_read() {
        // body "u" = 0x01020304, big-endian, signal with member only.
        let mut b = vec![b'B', 4, 0, 1, 0, 0, 0, 4, 0, 0, 0, 9];
        let fields: &[u8] = &[
            3, 1, b's', 0, 0, 0, 0, 1, b'M', 0, 0, 0, 0, 0, 0, 0, // member
            8, 1, b'g', 0, 1, b'u', 0, // signature
        ];
        b.extend_from_slice(&(fields.len() as u32).to_be_bytes());
        b.extend_from_slice(fields);
        while !b.len().is_multiple_of(8) {
            b.push(0);
        }
        b.extend_from_slice(&[1, 2, 3, 4]);
        let m = Msg::decode(&b).unwrap();
        assert_eq!(m.kind, Kind::Signal);
        assert_eq!(m.serial, 9);
        assert_eq!(m.member, "M");
        assert_eq!(m.body, vec![Value::U32(0x0102_0304)]);
    }

    #[test]
    fn garbage_is_an_error_not_a_panic() {
        let good = Msg::call("org.x", "/p", "org.x.I", "M")
            .args(sample())
            .encode(1);
        for cut in 0..good.len() {
            let _ = Msg::decode(&good[..cut]);
        }
        let mut seed = 0x2545_f491u32;
        for _ in 0..4000 {
            let mut b = good.clone();
            for _ in 0..3 {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let at = seed as usize % b.len();
                b[at] = (seed >> 8) as u8;
            }
            let _ = Msg::decode(&b);
        }
        assert!(parse("a", &[], false).is_err());
        assert!(parse("(i", &[0; 8], false).is_err());
        let deep = "a".repeat(100) + "i";
        assert!(parse(&deep, &[0; 64], false).is_err());
    }

    #[test]
    fn accessors() {
        let d = Value::variant(Value::vardict(vec![("k", Value::U32(5))]));
        assert_eq!(d.get("k").and_then(Value::as_u32), Some(5));
        assert_eq!(d.get("x"), None);
        assert_eq!(Value::strs(&["a"]).str_items(), ["a"]);
        assert_eq!(split_type("a{sv}i"), Some(("a{sv}", "i")));
        assert_eq!(split_type("(i(ss))s"), Some(("(i(ss))", "s")));
        assert_eq!(split_type("{"), None);
    }
}
