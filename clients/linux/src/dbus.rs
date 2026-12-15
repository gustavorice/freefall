//! A small synchronous D-Bus client, enough to call AT-SPI methods on the
//! accessibility bus without an async runtime.
//!
//! Messages are encoded and decoded here (pure, tested on every OS). The
//! connection (a Unix socket, EXTERNAL authentication) is Linux only.
//! Replies are matched by serial, so calls can be pipelined: send many, then
//! collect each reply.

/// The largest message accepted (the D-Bus limit).
pub const MAX_MESSAGE: usize = 128 << 20;
/// The largest array accepted (the D-Bus limit).
const MAX_ARRAY: usize = 64 << 20;
/// Nesting depth accepted in signatures and values.
const MAX_DEPTH: u32 = 64;

/// A value decoded from a message body.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Byte(u8),
    Bool(bool),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F64(f64),
    /// Strings, object paths and signatures.
    Str(String),
    Fd(u32),
    Array(Vec<Value>),
    Struct(Vec<Value>),
    /// One entry of a dict: key and value.
    Entry(Box<Value>, Box<Value>),
    Variant(Box<Value>),
}

impl Value {
    /// The value inside any variants.
    pub fn inner(&self) -> &Value {
        match self {
            Value::Variant(v) => v.inner(),
            v => v,
        }
    }
    pub fn str(&self) -> Option<&str> {
        match self.inner() {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn u32(&self) -> Option<u32> {
        match self.inner() {
            Value::U32(v) => Some(*v),
            _ => None,
        }
    }
    pub fn i32(&self) -> Option<i32> {
        match self.inner() {
            Value::I32(v) => Some(*v),
            _ => None,
        }
    }
    pub fn bool(&self) -> Option<bool> {
        match self.inner() {
            Value::Bool(v) => Some(*v),
            _ => None,
        }
    }
    /// Items of an array, or fields of a struct.
    pub fn items(&self) -> Option<&[Value]> {
        match self.inner() {
            Value::Array(v) | Value::Struct(v) => Some(v),
            _ => None,
        }
    }
}

/// An argument of a call.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Arg<'a> {
    Str(&'a str),
    Path(&'a str),
    I32(i32),
    U32(u32),
}

/// A method call.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Call<'a> {
    pub dest: &'a str,
    pub path: &'a str,
    pub iface: &'a str,
    pub member: &'a str,
    pub args: &'a [Arg<'a>],
}

pub const METHOD_CALL: u8 = 1;
pub const METHOD_RETURN: u8 = 2;
pub const ERROR: u8 = 3;
pub const SIGNAL: u8 = 4;

/// A decoded message.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Message {
    pub kind: u8,
    pub serial: u32,
    pub reply_serial: Option<u32>,
    pub path: Option<String>,
    pub interface: Option<String>,
    pub member: Option<String>,
    pub error_name: Option<String>,
    pub destination: Option<String>,
    pub sender: Option<String>,
    pub signature: String,
    pub body: Vec<Value>,
}

impl Message {
    /// The body of a method return; an error reply becomes `Err(name: text)`.
    pub fn result(self) -> Result<Vec<Value>, String> {
        match self.kind {
            METHOD_RETURN => Ok(self.body),
            ERROR => {
                let name = self.error_name.unwrap_or_default();
                Err(match self.body.first().and_then(Value::str) {
                    Some(text) if !text.is_empty() => format!("{name}: {text}"),
                    _ => name,
                })
            }
            k => Err(format!("unexpected D-Bus message type {k}")),
        }
    }
}

#[derive(Default)]
struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn pad(&mut self, n: usize) {
        while self.buf.len() % n != 0 {
            self.buf.push(0);
        }
    }
    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    fn u32(&mut self, v: u32) {
        self.pad(4);
        self.buf.extend(v.to_le_bytes());
    }
    fn str(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.buf.extend(s.as_bytes());
        self.buf.push(0);
    }
    fn sig(&mut self, s: &str) {
        self.u8(s.len() as u8);
        self.buf.extend(s.as_bytes());
        self.buf.push(0);
    }
    /// One header field: code, then a variant.
    fn field(&mut self, code: u8, sig: &str, write: impl FnOnce(&mut Writer)) {
        self.pad(8);
        self.u8(code);
        self.sig(sig);
        write(self);
    }
}

/// Encode a method call, little-endian.
pub fn encode_call(c: &Call, serial: u32) -> Result<Vec<u8>, String> {
    let strings = [c.dest, c.path, c.iface, c.member].into_iter().chain(c.args.iter().filter_map(|a| match a {
        Arg::Str(s) | Arg::Path(s) => Some(*s),
        _ => None,
    }));
    for s in strings {
        if s.contains('\0') {
            return Err("D-Bus strings cannot hold NUL characters".into());
        }
    }
    let mut body = Writer::default();
    let mut sig = String::new();
    for a in c.args {
        match a {
            Arg::Str(s) => {
                sig.push('s');
                body.str(s);
            }
            Arg::Path(p) => {
                sig.push('o');
                body.str(p);
            }
            Arg::I32(v) => {
                sig.push('i');
                body.u32(*v as u32);
            }
            Arg::U32(v) => {
                sig.push('u');
                body.u32(*v);
            }
        }
    }
    let mut m = Writer::default();
    m.buf.extend([b'l', METHOD_CALL, 0, 1]);
    m.u32(body.buf.len() as u32);
    m.u32(serial);
    let at = m.buf.len();
    m.u32(0); // header fields length, filled in below
    m.pad(8);
    let start = m.buf.len();
    m.field(1, "o", |m| m.str(c.path));
    m.field(2, "s", |m| m.str(c.iface));
    m.field(3, "s", |m| m.str(c.member));
    m.field(6, "s", |m| m.str(c.dest));
    if !sig.is_empty() {
        m.field(8, "g", |m| m.sig(&sig));
    }
    let len = (m.buf.len() - start) as u32;
    m.buf[at..at + 4].copy_from_slice(&len.to_le_bytes());
    m.pad(8);
    m.buf.extend(body.buf);
    if m.buf.len() > MAX_MESSAGE {
        return Err("D-Bus message too large".into());
    }
    Ok(m.buf)
}

#[derive(Debug, Clone, PartialEq)]
enum Type {
    Byte,
    Bool,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
    F64,
    Str,
    Path,
    Sig,
    Fd,
    Variant,
    Array(Box<Type>),
    Struct(Vec<Type>),
    Entry(Box<Type>, Box<Type>),
}

impl Type {
    fn align(&self) -> usize {
        match self {
            Type::Byte | Type::Sig | Type::Variant => 1,
            Type::I16 | Type::U16 => 2,
            Type::Bool | Type::I32 | Type::U32 | Type::Str | Type::Path | Type::Fd | Type::Array(_) => 4,
            Type::I64 | Type::U64 | Type::F64 | Type::Struct(_) | Type::Entry(..) => 8,
        }
    }
}

fn parse_sig(s: &str) -> Result<Vec<Type>, String> {
    fn one(b: &[u8], i: &mut usize, depth: u32) -> Result<Type, String> {
        if depth > MAX_DEPTH {
            return Err("D-Bus signature nested too deep".into());
        }
        let c = *b.get(*i).ok_or("D-Bus signature ends early")?;
        *i += 1;
        Ok(match c {
            b'y' => Type::Byte,
            b'b' => Type::Bool,
            b'n' => Type::I16,
            b'q' => Type::U16,
            b'i' => Type::I32,
            b'u' => Type::U32,
            b'x' => Type::I64,
            b't' => Type::U64,
            b'd' => Type::F64,
            b's' => Type::Str,
            b'o' => Type::Path,
            b'g' => Type::Sig,
            b'h' => Type::Fd,
            b'v' => Type::Variant,
            b'a' if b.get(*i) == Some(&b'{') => {
                *i += 1;
                let k = one(b, i, depth + 1)?;
                let v = one(b, i, depth + 1)?;
                if b.get(*i) != Some(&b'}') {
                    return Err("bad D-Bus dict signature".into());
                }
                *i += 1;
                Type::Array(Box::new(Type::Entry(Box::new(k), Box::new(v))))
            }
            b'a' => Type::Array(Box::new(one(b, i, depth + 1)?)),
            b'(' => {
                let mut fields = Vec::new();
                while b.get(*i) != Some(&b')') {
                    fields.push(one(b, i, depth + 1)?);
                }
                *i += 1;
                if fields.is_empty() {
                    return Err("empty D-Bus struct".into());
                }
                Type::Struct(fields)
            }
            c => return Err(format!("unknown D-Bus type {:?}", c as char)),
        })
    }
    let (b, mut i, mut out) = (s.as_bytes(), 0, Vec::new());
    while i < b.len() {
        out.push(one(b, &mut i, 0)?);
    }
    Ok(out)
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    le: bool,
    depth: u32,
}

impl<'a> Reader<'a> {
    fn align(&mut self, n: usize) -> Result<(), String> {
        let p = self.pos.div_ceil(n) * n;
        if p > self.buf.len() {
            return Err("D-Bus message ends early".into());
        }
        self.pos = p;
        Ok(())
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(n).filter(|e| *e <= self.buf.len()).ok_or("D-Bus message ends early")?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn fixed<const N: usize>(&mut self) -> Result<[u8; N], String> {
        self.align(N)?;
        let mut b: [u8; N] = self.take(N)?.try_into().map_err(|_| "D-Bus message ends early")?;
        if !self.le {
            b.reverse();
        }
        Ok(b) // little-endian order now
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.fixed::<4>()?))
    }
    fn text(&mut self, n: usize) -> Result<String, String> {
        let s = self.take(n)?;
        if self.take(1)? != [0] {
            return Err("D-Bus string not terminated".into());
        }
        String::from_utf8(s.to_vec()).map_err(|_| "D-Bus string is not UTF-8".to_string())
    }
    fn value(&mut self, t: &Type) -> Result<Value, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("D-Bus value nested too deep".into());
        }
        let v = match t {
            Type::Byte => Value::Byte(self.take(1)?[0]),
            Type::Bool => Value::Bool(self.u32()? != 0),
            Type::I16 => Value::I16(i16::from_le_bytes(self.fixed::<2>()?)),
            Type::U16 => Value::U16(u16::from_le_bytes(self.fixed::<2>()?)),
            Type::I32 => Value::I32(self.u32()? as i32),
            Type::U32 => Value::U32(self.u32()?),
            Type::I64 => Value::I64(i64::from_le_bytes(self.fixed::<8>()?)),
            Type::U64 => Value::U64(u64::from_le_bytes(self.fixed::<8>()?)),
            Type::F64 => Value::F64(f64::from_le_bytes(self.fixed::<8>()?)),
            Type::Str | Type::Path => {
                let n = self.u32()? as usize;
                Value::Str(self.text(n)?)
            }
            Type::Sig => {
                let n = self.take(1)?[0] as usize;
                Value::Str(self.text(n)?)
            }
            Type::Fd => Value::Fd(self.u32()?),
            Type::Variant => {
                let n = self.take(1)?[0] as usize;
                let sig = self.text(n)?;
                let mut types = parse_sig(&sig)?;
                if types.len() != 1 {
                    return Err("D-Bus variant must hold one value".into());
                }
                Value::Variant(Box::new(self.value(&types.remove(0))?))
            }
            Type::Array(elem) => {
                let n = self.u32()? as usize;
                if n > MAX_ARRAY {
                    return Err("D-Bus array too large".into());
                }
                self.align(elem.align())?;
                let end = self.pos.checked_add(n).filter(|e| *e <= self.buf.len()).ok_or("D-Bus message ends early")?;
                let mut items = Vec::new();
                while self.pos < end {
                    items.push(self.value(elem)?);
                }
                if self.pos != end {
                    return Err("D-Bus array length mismatch".into());
                }
                Value::Array(items)
            }
            Type::Struct(fields) => {
                self.align(8)?;
                Value::Struct(fields.iter().map(|f| self.value(f)).collect::<Result<_, _>>()?)
            }
            Type::Entry(k, v) => {
                self.align(8)?;
                Value::Entry(Box::new(self.value(k)?), Box::new(self.value(v)?))
            }
        };
        self.depth -= 1;
        Ok(v)
    }
}

/// Decode the message at the front of `buf`: Ok(None) until all its bytes
/// are there, else the message and how many bytes it took.
pub fn decode(buf: &[u8]) -> Result<Option<(Message, usize)>, String> {
    if buf.len() < 16 {
        return Ok(None);
    }
    let le = match buf[0] {
        b'l' => true,
        b'B' => false,
        _ => return Err("not a D-Bus message".into()),
    };
    if buf[3] != 1 {
        return Err(format!("D-Bus protocol version {} not supported", buf[3]));
    }
    let word = |i: usize| {
        let b: [u8; 4] = buf[i..i + 4].try_into().unwrap();
        if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) }
    };
    let (body_len, fields_len) = (word(4) as usize, word(12) as usize);
    let body_at = (16usize.saturating_add(fields_len)).div_ceil(8) * 8;
    let total = body_at.saturating_add(body_len);
    if total > MAX_MESSAGE {
        return Err("D-Bus message too large".into());
    }
    if buf.len() < total {
        return Ok(None);
    }
    let mut r = Reader { buf: &buf[..total], pos: 12, le, depth: 0 };
    let fields = r.value(&Type::Array(Box::new(Type::Struct(vec![Type::Byte, Type::Variant]))))?;
    let mut m = Message { kind: buf[1], serial: word(8), ..Default::default() };
    for f in fields.items().unwrap_or_default() {
        let (Some(Value::Byte(code)), Some(v)) = (f.items().and_then(|x| x.first()), f.items().and_then(|x| x.get(1))) else {
            continue;
        };
        let s = || v.str().map(str::to_string);
        match code {
            1 => m.path = s(),
            2 => m.interface = s(),
            3 => m.member = s(),
            4 => m.error_name = s(),
            5 => m.reply_serial = v.u32(),
            6 => m.destination = s(),
            7 => m.sender = s(),
            8 => m.signature = s().unwrap_or_default(),
            _ => {}
        }
    }
    r.pos = body_at;
    if body_len > 0 {
        for t in parse_sig(&m.signature)? {
            m.body.push(r.value(&t)?);
        }
    }
    Ok(Some((m, total)))
}

/// Unescape a D-Bus address value (`%2f` and so on).
fn unescape(v: &str) -> Option<String> {
    let b = v.as_bytes();
    let mut out = Vec::new();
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
    String::from_utf8(out).ok()
}

/// A socket a D-Bus address names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Socket {
    Path(String),
    Abstract(String),
}

/// The Unix sockets of an address list such as
/// `unix:path=/run/user/1000/bus;unix:abstract=/tmp/x,guid=...`, in order.
pub fn sockets(address: &str) -> Vec<Socket> {
    let mut out = Vec::new();
    for a in address.split(';') {
        let Some(params) = a.strip_prefix("unix:") else { continue };
        for kv in params.split(',') {
            match kv.split_once('=') {
                Some(("path", v)) => out.extend(unescape(v).map(Socket::Path)),
                Some(("abstract", v)) => out.extend(unescape(v).map(Socket::Abstract)),
                _ => {}
            }
        }
    }
    out
}

#[cfg(target_os = "linux")]
pub use conn::Connection;

#[cfg(target_os = "linux")]
mod conn {
    use std::collections::{HashMap, HashSet};
    use std::io::{ErrorKind, Read, Write};
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::net::{SocketAddr, UnixStream};
    use std::time::{Duration, Instant};

    use super::*;

    /// A connection to a message bus.
    pub struct Connection {
        stream: UnixStream,
        serial: u32,
        inbox: Vec<u8>,
        /// Calls sent whose reply is still wanted.
        pending: HashSet<u32>,
        replies: HashMap<u32, Message>,
        /// The socket failed or the bus sent garbage: open a new connection.
        broken: bool,
        pub unique_name: String,
    }

    fn connect(s: &Socket) -> std::io::Result<UnixStream> {
        match s {
            Socket::Path(p) => UnixStream::connect(p),
            Socket::Abstract(name) => UnixStream::connect_addr(&SocketAddr::from_abstract_name(name.as_bytes())?),
        }
    }

    fn auth(stream: &mut UnixStream) -> Result<(), String> {
        let uid = std::fs::metadata("/proc/self").map_err(|e| format!("D-Bus: cannot read my uid: {e}"))?.uid();
        let hex: String = uid.to_string().bytes().map(|b| format!("{b:02x}")).collect();
        stream.write_all(format!("\0AUTH EXTERNAL {hex}\r\n").as_bytes()).map_err(|e| format!("D-Bus: {e}"))?;
        let mut line = Vec::new();
        let mut byte = [0u8];
        while !line.ends_with(b"\r\n") {
            if line.len() > 512 || stream.read(&mut byte).map_err(|e| format!("D-Bus: {e}"))? == 0 {
                return Err("D-Bus: the bus closed the connection while authenticating".into());
            }
            line.push(byte[0]);
        }
        if !line.starts_with(b"OK ") {
            return Err(format!("D-Bus: authentication refused ({})", String::from_utf8_lossy(&line).trim()));
        }
        stream.write_all(b"BEGIN\r\n").map_err(|e| format!("D-Bus: {e}"))
    }

    impl Connection {
        /// Connect to the first socket of `address` that answers, and say Hello.
        pub fn open(address: &str) -> Result<Connection, String> {
            let mut last = format!("D-Bus: no Unix socket in the address {address:?}");
            for s in sockets(address) {
                match connect(&s) {
                    Ok(stream) => return Connection::start(stream),
                    Err(e) => last = format!("D-Bus: cannot connect to {s:?}: {e}"),
                }
            }
            Err(last)
        }

        /// The session bus: `$DBUS_SESSION_BUS_ADDRESS`, else `$XDG_RUNTIME_DIR/bus`.
        pub fn session() -> Result<Connection, String> {
            let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok().filter(|a| !a.is_empty()).or_else(|| {
                std::env::var("XDG_RUNTIME_DIR").ok().map(|d| format!("unix:path={d}/bus"))
            });
            Connection::open(&address.ok_or("D-Bus: no session bus (DBUS_SESSION_BUS_ADDRESS is not set)")?)
        }

        fn start(mut stream: UnixStream) -> Result<Connection, String> {
            stream.set_read_timeout(Some(Duration::from_secs(5))).map_err(|e| format!("D-Bus: {e}"))?;
            stream.set_write_timeout(Some(Duration::from_secs(5))).map_err(|e| format!("D-Bus: {e}"))?;
            auth(&mut stream)?;
            let mut c = Connection {
                stream,
                serial: 0,
                inbox: Vec::new(),
                pending: HashSet::new(),
                replies: HashMap::new(),
                broken: false,
                unique_name: String::new(),
            };
            let hello = Call {
                dest: "org.freedesktop.DBus",
                path: "/org/freedesktop/DBus",
                iface: "org.freedesktop.DBus",
                member: "Hello",
                args: &[],
            };
            let name = c.call(&hello, Duration::from_secs(5))?;
            c.unique_name = name.first().and_then(Value::str).unwrap_or_default().to_string();
            Ok(c)
        }

        /// Whether the connection is unusable (a socket error, or a
        /// message that does not decode).
        pub fn broken(&self) -> bool {
            self.broken
        }

        fn fail(&mut self, e: impl std::fmt::Display) -> String {
            self.broken = true;
            format!("D-Bus: {e}")
        }

        /// Send a call; its reply comes from [`Connection::reply`].
        pub fn send(&mut self, call: &Call) -> Result<u32, String> {
            if self.broken {
                return Err("D-Bus: the connection failed earlier".into());
            }
            self.serial = self.serial.wrapping_add(1).max(1);
            let bytes = encode_call(call, self.serial)?;
            if let Err(e) = self.stream.write_all(&bytes) {
                return Err(self.fail(e));
            }
            self.pending.insert(self.serial);
            Ok(self.serial)
        }

        /// The reply to call `serial`, waiting until `deadline`.
        pub fn reply(&mut self, serial: u32, deadline: Instant) -> Result<Message, String> {
            loop {
                if let Some(m) = self.replies.remove(&serial) {
                    self.pending.remove(&serial);
                    return Ok(m);
                }
                if !self.pending.contains(&serial) {
                    return Err(format!("D-Bus: no call {serial} waits for a reply"));
                }
                if self.broken {
                    self.forget(serial);
                    return Err("D-Bus: the connection failed earlier".into());
                }
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    self.forget(serial);
                    return Err("D-Bus: no reply in time".into());
                }
                if let Err(e) = self.stream.set_read_timeout(Some(left)) {
                    return Err(self.fail(e));
                }
                let mut chunk = [0u8; 64 << 10];
                let n = match self.stream.read(&mut chunk) {
                    Ok(0) => return Err(self.fail("the bus closed the connection")),
                    Ok(n) => n,
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => continue,
                    Err(e) => return Err(self.fail(e)),
                };
                self.inbox.extend_from_slice(&chunk[..n]);
                loop {
                    let (m, used) = match decode(&self.inbox) {
                        Ok(Some(found)) => found,
                        Ok(None) => break,
                        Err(e) => return Err(self.fail(e)),
                    };
                    self.inbox.drain(..used);
                    // Replies to calls still wanted; signals and calls to us are dropped.
                    if matches!(m.kind, METHOD_RETURN | ERROR)
                        && let Some(s) = m.reply_serial.filter(|s| self.pending.contains(s))
                    {
                        self.replies.insert(s, m);
                    }
                }
            }
        }

        /// Drop the reply of a call nobody waits for any more.
        pub fn forget(&mut self, serial: u32) {
            self.pending.remove(&serial);
            self.replies.remove(&serial);
        }

        /// Call and wait for the reply.
        pub fn call(&mut self, call: &Call, timeout: Duration) -> Result<Vec<Value>, String> {
            let serial = self.send(call)?;
            self.reply(serial, Instant::now() + timeout)?.result()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_encodes_as_the_spec_says() {
        let call = Call { dest: "org.a", path: "/o", iface: "i.f", member: "M", args: &[Arg::Str("hé"), Arg::I32(-2), Arg::U32(7)] };
        let b = encode_call(&call, 5).unwrap();
        assert_eq!(&b[..4], &[b'l', METHOD_CALL, 0, 1]);
        let body_len = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
        assert_eq!(u32::from_le_bytes(b[8..12].try_into().unwrap()), 5);
        // Body: "hé" (u32 3, 3 bytes, NUL), pad to 4, i32, u32.
        assert_eq!(body_len, 4 + 3 + 1 + 4 + 4);
        assert_eq!(b.len() % 8, body_len % 8);
        let (m, used) = decode(&b).unwrap().unwrap();
        assert_eq!(used, b.len());
        assert_eq!((m.kind, m.serial), (METHOD_CALL, 5));
        assert_eq!((m.path.as_deref(), m.interface.as_deref(), m.member.as_deref()), (Some("/o"), Some("i.f"), Some("M")));
        assert_eq!(m.destination.as_deref(), Some("org.a"));
        assert_eq!(m.signature, "siu");
        assert_eq!(m.body, vec![Value::Str("hé".into()), Value::I32(-2), Value::U32(7)]);
        assert!(decode(&b[..b.len() - 1]).unwrap().is_none());
        assert!(encode_call(&Call { args: &[Arg::Str("a\0b")], ..call }, 1).is_err());
    }

    /// A reply as a peer would send it: big-endian, with a dict, structs and
    /// an array of structs, built by hand.
    fn reply_be() -> Vec<u8> {
        let mut body = Vec::new();
        let pad = |v: &mut Vec<u8>, n: usize| {
            while v.len() % n != 0 {
                v.push(0)
            }
        };
        let u32be = |v: &mut Vec<u8>, x: u32| {
            pad(v, 4);
            v.extend(x.to_be_bytes())
        };
        let s = |v: &mut Vec<u8>, t: &str| {
            u32be(v, t.len() as u32);
            v.extend(t.as_bytes());
            v.push(0)
        };
        // a(so): two entries.
        let at = body.len();
        u32be(&mut body, 0);
        pad(&mut body, 8);
        let start = body.len();
        for (n, p) in [(":1.5", "/a"), (":1.6", "/b/c")] {
            pad(&mut body, 8);
            s(&mut body, n);
            s(&mut body, p);
        }
        let len = (body.len() - start) as u32;
        body[at..at + 4].copy_from_slice(&len.to_be_bytes());
        // a{sv} with one entry "Name" -> variant s "OK".
        pad(&mut body, 4);
        let at = body.len();
        u32be(&mut body, 0);
        pad(&mut body, 8);
        let start = body.len();
        pad(&mut body, 8);
        s(&mut body, "Name");
        body.extend([1, b's', 0]);
        s(&mut body, "OK");
        let len = (body.len() - start) as u32;
        body[at..at + 4].copy_from_slice(&len.to_be_bytes());
        // (iiii)
        pad(&mut body, 8);
        for x in [1i32, -2, 30, 40] {
            u32be(&mut body, x as u32);
        }
        let sig = "a(so)a{sv}(iiii)";
        let mut m = vec![b'B', METHOD_RETURN, 0, 1];
        m.extend((body.len() as u32).to_be_bytes());
        m.extend(9u32.to_be_bytes());
        let at = m.len();
        m.extend([0; 4]);
        let start = m.len();
        // field 5 REPLY_SERIAL u 3, field 8 SIGNATURE g
        m.extend([5, 1, b'u', 0]);
        m.extend(3u32.to_be_bytes());
        pad(&mut m, 8);
        m.extend([8, 1, b'g', 0, sig.len() as u8]);
        m.extend(sig.as_bytes());
        m.push(0);
        let len = (m.len() - start) as u32;
        m[at..at + 4].copy_from_slice(&len.to_be_bytes());
        pad(&mut m, 8);
        m.extend(body);
        m
    }

    #[test]
    fn replies_decode_in_either_byte_order() {
        let (m, _) = decode(&reply_be()).unwrap().unwrap();
        assert_eq!((m.kind, m.serial, m.reply_serial), (METHOD_RETURN, 9, Some(3)));
        let apps = m.body[0].items().unwrap();
        assert_eq!(apps[1].items().unwrap()[0].str(), Some(":1.6"));
        assert_eq!(apps[1].items().unwrap()[1].str(), Some("/b/c"));
        let Value::Entry(k, v) = &m.body[1].items().unwrap()[0] else { panic!() };
        assert_eq!((k.str(), v.str()), (Some("Name"), Some("OK")));
        let rect: Vec<i32> = m.body[2].items().unwrap().iter().filter_map(Value::i32).collect();
        assert_eq!(rect, [1, -2, 30, 40]);
        let err = Message { kind: ERROR, error_name: Some("org.x.Failed".into()), body: vec![Value::Str("no".into())], ..Default::default() };
        assert_eq!(err.result(), Err("org.x.Failed: no".into()));
    }

    #[test]
    fn malformed_messages_are_refused() {
        let good = reply_be();
        // Truncated body length: claims more than it has -> wait for more.
        assert!(decode(&good[..20]).unwrap().is_none());
        let mut bad = good.clone();
        bad[0] = b'X';
        assert!(decode(&bad).is_err());
        assert!(parse_sig("a{s").is_err() && parse_sig("()").is_err() && parse_sig("z").is_err());
        assert!(parse_sig(&"a".repeat(100)).is_err());
    }

    #[test]
    fn addresses_list_their_unix_sockets() {
        assert_eq!(
            sockets("unix:path=/run/user/1000/at-spi/bus_0,guid=ab;tcp:host=x;unix:abstract=/tmp/dbus-%41b"),
            vec![Socket::Path("/run/user/1000/at-spi/bus_0".into()), Socket::Abstract("/tmp/dbus-Ab".into())]
        );
        assert!(sockets("tcp:host=localhost,port=1").is_empty());
    }
}
