//! A tiny blocking D-Bus client: just enough of the wire protocol to call a
//! few methods with simple arguments and receive signals, so the idle
//! watcher needs no D-Bus library (libdbus / zbus would add far more code
//! than the ~300 lines here). Little-endian messages are written; both byte
//! orders are read.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    U32(u32),
    U64(u64),
    Bool(bool),
    Str(String),
}

#[derive(Debug, Clone, Default)]
pub struct Msg {
    pub kind: u8,
    pub serial: u32,
    pub reply_serial: Option<u32>,
    pub path: String,
    pub interface: String,
    pub member: String,
    pub error: String,
    pub body: Vec<Val>,
}

impl Msg {
    pub fn u32(&self) -> Option<u32> {
        self.body.iter().find_map(|v| match v {
            Val::U32(x) => Some(*x),
            _ => None,
        })
    }
    pub fn u64(&self) -> Option<u64> {
        self.body.iter().find_map(|v| match v {
            Val::U64(x) => Some(*x),
            _ => None,
        })
    }
    pub fn bool(&self) -> Option<bool> {
        self.body.iter().find_map(|v| match v {
            Val::Bool(x) => Some(*x),
            _ => None,
        })
    }
}

pub const METHOD_CALL: u8 = 1;
pub const METHOD_RETURN: u8 = 2;
pub const ERROR: u8 = 3;
pub const SIGNAL: u8 = 4;

pub struct Bus {
    sock: UnixStream,
    serial: u32,
    pending: VecDeque<Msg>,
}

fn err(s: impl Into<String>) -> std::io::Error {
    std::io::Error::other(s.into())
}

// ---- writing ------------------------------------------------------------

struct W(Vec<u8>);

impl W {
    fn pad(&mut self, a: usize) {
        while !self.0.len().is_multiple_of(a) {
            self.0.push(0);
        }
    }
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u32(&mut self, v: u32) {
        self.pad(4);
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.pad(8);
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn str(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.0.extend_from_slice(s.as_bytes());
        self.0.push(0);
    }
    fn sig(&mut self, s: &str) {
        self.u8(s.len() as u8);
        self.0.extend_from_slice(s.as_bytes());
        self.0.push(0);
    }
    fn val(&mut self, v: &Val) {
        match v {
            Val::U32(x) => self.u32(*x),
            Val::U64(x) => self.u64(*x),
            Val::Bool(b) => self.u32(*b as u32),
            Val::Str(s) => self.str(s),
        }
    }
}

fn sig_of(args: &[Val]) -> String {
    args.iter()
        .map(|v| match v {
            Val::U32(_) => 'u',
            Val::U64(_) => 't',
            Val::Bool(_) => 'b',
            Val::Str(_) => 's',
        })
        .collect()
}

// ---- reading ------------------------------------------------------------

struct R<'a> {
    b: &'a [u8],
    pos: usize,
    be: bool,
}

impl R<'_> {
    fn align(&mut self, a: usize) {
        self.pos = self.pos.div_ceil(a) * a;
    }
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let s = self.b.get(self.pos..self.pos + n)?;
        self.pos += n;
        Some(s)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|s| s[0])
    }
    fn u32(&mut self) -> Option<u32> {
        self.align(4);
        let s: [u8; 4] = self.take(4)?.try_into().ok()?;
        Some(if self.be {
            u32::from_be_bytes(s)
        } else {
            u32::from_le_bytes(s)
        })
    }
    fn u64(&mut self) -> Option<u64> {
        self.align(8);
        let s: [u8; 8] = self.take(8)?.try_into().ok()?;
        Some(if self.be {
            u64::from_be_bytes(s)
        } else {
            u64::from_le_bytes(s)
        })
    }
    fn str(&mut self) -> Option<String> {
        let n = self.u32()? as usize;
        let s = String::from_utf8_lossy(self.take(n)?).into_owned();
        self.pos += 1;
        Some(s)
    }
    fn sig(&mut self) -> Option<String> {
        let n = self.u8()? as usize;
        let s = String::from_utf8_lossy(self.take(n)?).into_owned();
        self.pos += 1;
        Some(s)
    }
    /// One value of a simple type; None for types we skip (stops parsing).
    fn val(&mut self, t: u8) -> Option<Val> {
        Some(match t {
            b'u' | b'i' => Val::U32(self.u32()?),
            b't' | b'x' => Val::U64(self.u64()?),
            b'b' => Val::Bool(self.u32()? != 0),
            b's' | b'o' => Val::Str(self.str()?),
            b'g' => Val::Str(self.sig()?),
            b'y' => Val::U32(self.u8()? as u32),
            _ => return None,
        })
    }
}

fn parse(b: &[u8]) -> Option<Msg> {
    let be = b[0] == b'B';
    let mut r = R { b, pos: 1, be };
    let kind = r.u8()?;
    r.pos = 4;
    let body_len = r.u32()? as usize;
    let serial = r.u32()?;
    let fields_len = r.u32()? as usize;
    let end = r.pos + fields_len;
    let mut m = Msg {
        kind,
        serial,
        ..Default::default()
    };
    let mut sig = String::new();
    while r.pos < end {
        r.align(8);
        let code = r.u8()?;
        let vs = r.sig()?;
        let v = r.val(*vs.as_bytes().first()?)?;
        match (code, v) {
            (1, Val::Str(s)) => m.path = s,
            (2, Val::Str(s)) => m.interface = s,
            (3, Val::Str(s)) => m.member = s,
            (4, Val::Str(s)) => m.error = s,
            (5, Val::U32(x)) => m.reply_serial = Some(x),
            (8, Val::Str(s)) => sig = s,
            _ => {}
        }
    }
    r.pos = end;
    r.align(8);
    let body_start = r.pos;
    let mut br = R {
        b: b.get(body_start..body_start + body_len)?,
        pos: 0,
        be,
    };
    for t in sig.bytes() {
        match br.val(t) {
            Some(v) => m.body.push(v),
            None => break,
        }
    }
    Some(m)
}

impl Bus {
    /// Connect to the session bus of the current user and say Hello.
    pub fn session() -> std::io::Result<Self> {
        let addr = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_else(|_| {
            let rt = std::env::var("XDG_RUNTIME_DIR")
                .unwrap_or_else(|_| format!("/run/user/{}", unsafe { libc::getuid() }));
            format!("unix:path={rt}/bus")
        });
        let mut sock = None;
        for a in addr.split(';') {
            let Some(rest) = a.strip_prefix("unix:") else {
                continue;
            };
            for kv in rest.split(',') {
                if let Some(p) = kv.strip_prefix("path=") {
                    sock = UnixStream::connect(p).ok();
                } else if let Some(n) = kv.strip_prefix("abstract=") {
                    use std::os::linux::net::SocketAddrExt;
                    if let Ok(sa) = std::os::unix::net::SocketAddr::from_abstract_name(n) {
                        sock = UnixStream::connect_addr(&sa).ok();
                    }
                }
            }
            if sock.is_some() {
                break;
            }
        }
        let mut sock = sock.ok_or_else(|| err(format!("cannot connect to {addr}")))?;
        // SASL EXTERNAL: our uid, hex-encoded ASCII
        let uid = unsafe { libc::getuid() }.to_string();
        let hex: String = uid.bytes().map(|b| format!("{b:02x}")).collect();
        sock.write_all(format!("\0AUTH EXTERNAL {hex}\r\n").as_bytes())?;
        let mut line = Vec::new();
        let mut c = [0u8; 1];
        while !line.ends_with(b"\r\n") {
            if sock.read(&mut c)? == 0 {
                return Err(err("bus closed during auth"));
            }
            line.push(c[0]);
            if line.len() > 512 {
                return Err(err("bad auth reply"));
            }
        }
        if !line.starts_with(b"OK") {
            return Err(err("bus refused auth"));
        }
        sock.write_all(b"BEGIN\r\n")?;
        let mut bus = Bus {
            sock,
            serial: 0,
            pending: VecDeque::new(),
        };
        bus.call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "Hello",
            &[],
        )?;
        Ok(bus)
    }

    fn send(
        &mut self,
        dest: &str,
        path: &str,
        iface: &str,
        member: &str,
        args: &[Val],
    ) -> std::io::Result<u32> {
        self.serial += 1;
        let mut body = W(Vec::new());
        for a in args {
            body.val(a);
        }
        let sig = sig_of(args);
        let mut h = W(Vec::with_capacity(256));
        h.u8(b'l');
        h.u8(METHOD_CALL);
        h.u8(0);
        h.u8(1);
        h.u32(body.0.len() as u32);
        h.u32(self.serial);
        let mut f = W(Vec::new());
        // header fields are an array of (byte, variant) structs; offsets of
        // their padding count from the message start, which is 16 here
        f.0.resize(16, 0);
        let field = |f: &mut W, code: u8, t: &str, v: &Val| {
            f.pad(8);
            f.u8(code);
            f.sig(t);
            f.val(v);
        };
        field(&mut f, 1, "o", &Val::Str(path.into()));
        field(&mut f, 2, "s", &Val::Str(iface.into()));
        field(&mut f, 3, "s", &Val::Str(member.into()));
        field(&mut f, 6, "s", &Val::Str(dest.into()));
        if !sig.is_empty() {
            f.pad(8);
            f.u8(8);
            f.sig("g");
            f.sig(&sig);
        }
        let fields = &f.0[16..];
        h.u32(fields.len() as u32);
        h.0.extend_from_slice(fields);
        h.pad(8);
        h.0.extend_from_slice(&body.0);
        self.sock.write_all(&h.0)?;
        Ok(self.serial)
    }

    fn read_msg(&mut self) -> std::io::Result<Msg> {
        let mut fixed = [0u8; 16];
        self.sock.read_exact(&mut fixed)?;
        let be = fixed[0] == b'B';
        let rd = |b: &[u8]| {
            let a: [u8; 4] = b.try_into().unwrap();
            if be {
                u32::from_be_bytes(a)
            } else {
                u32::from_le_bytes(a)
            }
        };
        let body_len = rd(&fixed[4..8]) as usize;
        let fields_len = rd(&fixed[12..16]) as usize;
        let total = (16 + fields_len).div_ceil(8) * 8 + body_len;
        if total > 16 << 20 {
            return Err(err("message too big"));
        }
        let mut b = vec![0u8; total];
        b[..16].copy_from_slice(&fixed);
        self.sock.read_exact(&mut b[16..])?;
        parse(&b).ok_or_else(|| err("malformed message"))
    }

    /// Call a method and wait for its reply (signals that arrive meanwhile
    /// are kept for `next`).
    pub fn call(
        &mut self,
        dest: &str,
        path: &str,
        iface: &str,
        member: &str,
        args: &[Val],
    ) -> std::io::Result<Msg> {
        let serial = self.send(dest, path, iface, member, args)?;
        loop {
            let m = self.read_msg()?;
            if m.reply_serial == Some(serial) && (m.kind == METHOD_RETURN || m.kind == ERROR) {
                if m.kind == ERROR {
                    return Err(err(format!("{member}: {}", m.error)));
                }
                return Ok(m);
            }
            if m.kind == SIGNAL {
                self.pending.push_back(m);
            }
        }
    }

    /// Ask the bus to route matching signals to us.
    pub fn add_match(&mut self, rule: &str) -> std::io::Result<()> {
        self.call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "AddMatch",
            &[Val::Str(rule.into())],
        )
        .map(|_| ())
    }

    /// Block until the next signal.
    pub fn next_signal(&mut self) -> std::io::Result<Msg> {
        if let Some(m) = self.pending.pop_front() {
            return Ok(m);
        }
        loop {
            let m = self.read_msg()?;
            if m.kind == SIGNAL {
                return Ok(m);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_header_and_body() {
        // build a message the way `send` does, then parse it back
        let (mut a, b) = UnixStream::pair().unwrap();
        let mut bus = Bus {
            sock: b,
            serial: 41,
            pending: VecDeque::new(),
        };
        bus.send(
            "org.gnome.Mutter.IdleMonitor",
            "/org/gnome/Mutter/IdleMonitor/Core",
            "org.gnome.Mutter.IdleMonitor",
            "AddIdleWatch",
            &[Val::U64(300_000)],
        )
        .unwrap();
        let mut buf = vec![0u8; 4096];
        let n = a.read(&mut buf).unwrap();
        let m = parse(&buf[..n]).unwrap();
        assert_eq!(m.kind, METHOD_CALL);
        assert_eq!(m.serial, 42);
        assert_eq!(m.path, "/org/gnome/Mutter/IdleMonitor/Core");
        assert_eq!(m.member, "AddIdleWatch");
        assert_eq!(m.body, vec![Val::U64(300_000)]);
        assert!(n.is_multiple_of(8));
    }
}
