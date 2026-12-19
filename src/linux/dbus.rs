//! A tiny blocking D-Bus client: just enough of the wire protocol to call a
//! few methods with simple arguments, receive signals, and serve an object
//! (StatusNotifierItem). No libdbus / zbus. Little-endian messages are
//! written; both byte orders are read.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;

#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Byte(u8),
    U32(u32),
    I32(i32),
    U64(u64),
    Bool(bool),
    Str(String),
    /// object path (`o`)
    Path(String),
    /// `ay`
    Bytes(Vec<u8>),
    /// `a` + `elem` signature
    Array {
        elem: String,
        items: Vec<Val>,
    },
    Struct(Vec<Val>),
    /// `a{sv}`
    Dict(Vec<(String, Val)>),
    Variant(Box<Val>),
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
    pub dest: String,
    pub sender: String,
    pub body: Vec<Val>,
}

impl Msg {
    pub fn u32(&self) -> Option<u32> {
        self.body.iter().find_map(|v| match v {
            Val::U32(x) => Some(*x),
            Val::I32(x) => u32::try_from(*x).ok(),
            _ => None,
        })
    }
    pub fn i32(&self) -> Option<i32> {
        self.body.iter().find_map(|v| match v {
            Val::I32(x) => Some(*x),
            Val::U32(x) => i32::try_from(*x).ok(),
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
    pub fn str(&self) -> Option<&str> {
        self.body.iter().find_map(|v| match v {
            Val::Str(s) | Val::Path(s) => Some(s.as_str()),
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
    pub unique: String,
}

fn err(s: impl Into<String>) -> std::io::Error {
    std::io::Error::other(s.into())
}

fn align_of(t: u8) -> usize {
    match t {
        b'y' | b'g' | b'v' => 1,
        b'n' | b'q' => 2,
        b'u' | b'i' | b'b' | b's' | b'o' | b'a' => 4,
        _ => 8,
    }
}

pub fn sig_of_one(v: &Val) -> String {
    match v {
        Val::Byte(_) => "y".into(),
        Val::U32(_) => "u".into(),
        Val::I32(_) => "i".into(),
        Val::U64(_) => "t".into(),
        Val::Bool(_) => "b".into(),
        Val::Str(_) => "s".into(),
        Val::Path(_) => "o".into(),
        Val::Bytes(_) => "ay".into(),
        Val::Array { elem, .. } => format!("a{elem}"),
        Val::Struct(fs) => {
            let inner: String = fs.iter().map(sig_of_one).collect();
            format!("({inner})")
        }
        Val::Dict(_) => "a{sv}".into(),
        Val::Variant(_) => "v".into(),
    }
}

fn sig_of(args: &[Val]) -> String {
    args.iter().map(sig_of_one).collect()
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
    fn i32(&mut self, v: i32) {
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
    fn array(&mut self, elem: &str, write_items: impl FnOnce(&mut W)) {
        self.pad(4);
        let len_at = self.0.len();
        self.0.extend_from_slice(&0u32.to_le_bytes());
        let a = elem.bytes().next().map(align_of).unwrap_or(1);
        self.pad(a);
        let start = self.0.len();
        write_items(self);
        let n = (self.0.len() - start) as u32;
        self.0[len_at..len_at + 4].copy_from_slice(&n.to_le_bytes());
    }
    fn val(&mut self, v: &Val) {
        match v {
            Val::Byte(x) => self.u8(*x),
            Val::U32(x) => self.u32(*x),
            Val::I32(x) => self.i32(*x),
            Val::U64(x) => self.u64(*x),
            Val::Bool(b) => self.u32(*b as u32),
            Val::Str(s) | Val::Path(s) => self.str(s),
            Val::Bytes(b) => {
                self.u32(b.len() as u32);
                self.0.extend_from_slice(b);
            }
            Val::Array { elem, items } => {
                let items = items.clone();
                self.array(elem, |w| {
                    for it in &items {
                        w.val(it);
                    }
                });
            }
            Val::Struct(fs) => {
                self.pad(8);
                for f in fs {
                    self.val(f);
                }
            }
            Val::Dict(pairs) => {
                let pairs = pairs.clone();
                self.array("{sv}", |w| {
                    for (k, v) in &pairs {
                        w.pad(8);
                        w.str(k);
                        w.sig(&sig_of_one(v));
                        w.val(v);
                    }
                });
            }
            Val::Variant(inner) => {
                self.sig(&sig_of_one(inner));
                self.val(inner);
            }
        }
    }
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
    fn i32(&mut self) -> Option<i32> {
        self.u32().map(|x| x as i32)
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
}

fn skip_sig(sig: &[u8], i: &mut usize) -> Option<()> {
    let t = *sig.get(*i)?;
    *i += 1;
    match t {
        b'a' => skip_sig(sig, i),
        b'(' => {
            while *sig.get(*i)? != b')' {
                skip_sig(sig, i)?;
            }
            *i += 1;
            Some(())
        }
        b'{' => {
            skip_sig(sig, i)?;
            skip_sig(sig, i)?;
            if *sig.get(*i)? != b'}' {
                return None;
            }
            *i += 1;
            Some(())
        }
        _ => Some(()),
    }
}

fn parse_one(r: &mut R, sig: &[u8], i: &mut usize) -> Option<Val> {
    let t = *sig.get(*i)?;
    *i += 1;
    Some(match t {
        b'u' => Val::U32(r.u32()?),
        b'i' => Val::I32(r.i32()?),
        b't' | b'x' => Val::U64(r.u64()?),
        b'b' => Val::Bool(r.u32()? != 0),
        b's' => Val::Str(r.str()?),
        b'o' => Val::Path(r.str()?),
        b'g' => Val::Str(r.sig()?),
        b'y' => Val::U32(r.u8()? as u32),
        b'v' => {
            let vs = r.sig()?;
            let mut j = 0;
            Val::Variant(Box::new(parse_one(r, vs.as_bytes(), &mut j)?))
        }
        b'a' => {
            let start = *i;
            skip_sig(sig, i)?;
            let elem = &sig[start..*i];
            r.align(4);
            let n = r.u32()? as usize;
            if let Some(&e0) = elem.first() {
                r.align(align_of(e0));
            }
            if elem == b"y" {
                return Some(Val::Bytes(r.take(n)?.to_vec()));
            }
            let end = r.pos + n;
            if end > r.b.len() {
                return None;
            }
            if elem == b"{sv}" {
                let mut pairs = Vec::new();
                while r.pos < end {
                    r.align(8);
                    let k = r.str()?;
                    let vs = r.sig()?;
                    let mut j = 0;
                    let v = parse_one(r, vs.as_bytes(), &mut j)?;
                    pairs.push((k, v));
                }
                return Some(Val::Dict(pairs));
            }
            let mut items = Vec::new();
            while r.pos < end {
                let mut j = 0;
                items.push(parse_one(r, elem, &mut j)?);
            }
            Val::Array {
                elem: String::from_utf8_lossy(elem).into_owned(),
                items,
            }
        }
        b'(' => {
            r.align(8);
            let mut fields = Vec::new();
            while *sig.get(*i)? != b')' {
                fields.push(parse_one(r, sig, i)?);
            }
            *i += 1;
            Val::Struct(fields)
        }
        _ => return None,
    })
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
        let mut i = 0;
        let v = parse_one(&mut r, vs.as_bytes(), &mut i)?;
        match (code, v) {
            (1, Val::Path(s) | Val::Str(s)) => m.path = s,
            (2, Val::Str(s)) => m.interface = s,
            (3, Val::Str(s)) => m.member = s,
            (4, Val::Str(s)) => m.error = s,
            (5, Val::U32(x)) => m.reply_serial = Some(x),
            (6, Val::Str(s) | Val::Path(s)) => m.dest = s,
            (7, Val::Str(s) | Val::Path(s)) => m.sender = s,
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
    let sb = sig.as_bytes();
    let mut i = 0;
    while i < sb.len() {
        match parse_one(&mut br, sb, &mut i) {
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
            unique: String::new(),
        };
        let hello = bus.call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "Hello",
            &[],
        )?;
        bus.unique = hello.str().unwrap_or("").to_string();
        Ok(bus)
    }

    fn send_raw(
        &mut self,
        kind: u8,
        flags: u8,
        dest: Option<&str>,
        path: Option<&str>,
        iface: Option<&str>,
        member: Option<&str>,
        reply_serial: Option<u32>,
        error: Option<&str>,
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
        h.u8(kind);
        h.u8(flags);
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
        if let Some(p) = path {
            field(&mut f, 1, "o", &Val::Path(p.into()));
        }
        if let Some(i) = iface {
            field(&mut f, 2, "s", &Val::Str(i.into()));
        }
        if let Some(m) = member {
            field(&mut f, 3, "s", &Val::Str(m.into()));
        }
        if let Some(e) = error {
            field(&mut f, 4, "s", &Val::Str(e.into()));
        }
        if let Some(rs) = reply_serial {
            field(&mut f, 5, "u", &Val::U32(rs));
        }
        if let Some(d) = dest {
            field(&mut f, 6, "s", &Val::Str(d.into()));
        }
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

    fn send(
        &mut self,
        dest: &str,
        path: &str,
        iface: &str,
        member: &str,
        args: &[Val],
    ) -> std::io::Result<u32> {
        self.send_raw(
            METHOD_CALL,
            0,
            Some(dest),
            Some(path),
            Some(iface),
            Some(member),
            None,
            None,
            args,
        )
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
            if m.kind == SIGNAL || m.kind == METHOD_CALL {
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
        loop {
            let m = self.next()?;
            if m.kind == SIGNAL {
                return Ok(m);
            }
        }
    }

    /// Next queued or freshly read message (calls, replies, signals).
    pub fn next(&mut self) -> std::io::Result<Msg> {
        if let Some(m) = self.pending.pop_front() {
            return Ok(m);
        }
        self.read_msg()
    }

    /// True when the well-known name currently has an owner.
    pub fn name_has_owner(&mut self, name: &str) -> bool {
        self.call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
            &[Val::Str(name.into())],
        )
        .ok()
        .and_then(|m| m.bool())
        .unwrap_or(false)
    }

    pub fn request_name(&mut self, name: &str) -> std::io::Result<()> {
        let m = self.call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            &[Val::Str(name.into()), Val::U32(0x4)],
        )?;
        match m.u32() {
            Some(1 | 4) => Ok(()),
            Some(n) => Err(err(format!("RequestName {name}: {n}"))),
            None => Err(err("RequestName: empty reply")),
        }
    }

    pub fn reply(&mut self, call: &Msg, args: &[Val]) -> std::io::Result<()> {
        self.send_raw(
            METHOD_RETURN,
            1,
            Some(&call.sender),
            None,
            None,
            None,
            Some(call.serial),
            None,
            args,
        )
        .map(|_| ())
    }

    pub fn error(&mut self, call: &Msg, name: &str, text: &str) -> std::io::Result<()> {
        self.send_raw(
            ERROR,
            1,
            Some(&call.sender),
            None,
            None,
            None,
            Some(call.serial),
            Some(name),
            &[Val::Str(text.into())],
        )
        .map(|_| ())
    }

    pub fn emit(
        &mut self,
        path: &str,
        iface: &str,
        member: &str,
        args: &[Val],
    ) -> std::io::Result<()> {
        self.send_raw(
            SIGNAL,
            1,
            None,
            Some(path),
            Some(iface),
            Some(member),
            None,
            None,
            args,
        )
        .map(|_| ())
    }

    /// Wait until a message is readable, or `timeout_ms` elapses. 0 = poll.
    pub fn wait(&mut self, timeout_ms: i32) -> std::io::Result<bool> {
        if !self.pending.is_empty() {
            return Ok(true);
        }
        let mut pfd = libc::pollfd {
            fd: self.sock.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let n = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if n < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                return Ok(false);
            }
            return Err(e);
        }
        Ok(n > 0)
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
            unique: String::new(),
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

    #[test]
    fn round_trip_pixmap_and_menu_layout() {
        let (mut a, b) = UnixStream::pair().unwrap();
        let mut bus = Bus {
            sock: b,
            serial: 0,
            pending: VecDeque::new(),
            unique: String::new(),
        };
        let pix = Val::Array {
            elem: "(iiay)".into(),
            items: vec![Val::Struct(vec![
                Val::I32(2),
                Val::I32(1),
                Val::Bytes(vec![1, 2, 3, 4, 5, 6, 7, 8]),
            ])],
        };
        let item = Val::Struct(vec![
            Val::I32(1),
            Val::Dict(vec![
                ("label".into(), Val::Str("Show / hide".into())),
                ("enabled".into(), Val::Bool(true)),
            ]),
            Val::Array {
                elem: "v".into(),
                items: vec![],
            },
        ]);
        bus.send(
            "org.kde.StatusNotifierWatcher",
            "/StatusNotifierItem",
            "org.freedesktop.DBus.Properties",
            "Get",
            &[
                Val::Str("org.kde.StatusNotifierItem".into()),
                Val::Str("IconPixmap".into()),
                Val::Variant(Box::new(pix)),
                Val::Variant(Box::new(item)),
            ],
        )
        .unwrap();
        let mut buf = vec![0u8; 8192];
        let n = a.read(&mut buf).unwrap();
        let m = parse(&buf[..n]).unwrap();
        assert_eq!(m.member, "Get");
        assert_eq!(m.body.len(), 4);
        match &m.body[2] {
            Val::Variant(inner) => match inner.as_ref() {
                Val::Array { items, .. } => match &items[0] {
                    Val::Struct(fs) => {
                        assert_eq!(fs[0], Val::I32(2));
                        assert_eq!(fs[1], Val::I32(1));
                        assert_eq!(fs[2], Val::Bytes(vec![1, 2, 3, 4, 5, 6, 7, 8]));
                    }
                    x => panic!("{x:?}"),
                },
                x => panic!("{x:?}"),
            },
            x => panic!("{x:?}"),
        }
        match &m.body[3] {
            Val::Variant(inner) => match inner.as_ref() {
                Val::Struct(fs) => {
                    assert_eq!(fs[0], Val::I32(1));
                    let Val::Dict(d) = &fs[1] else {
                        panic!("{:?}", fs[1])
                    };
                    assert_eq!(d[0].0, "label");
                }
                x => panic!("{x:?}"),
            },
            x => panic!("{x:?}"),
        }
        assert!(n.is_multiple_of(8));
    }
}
