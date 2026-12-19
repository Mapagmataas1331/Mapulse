//! Opt-in local LAN web dashboard (pure std HTTP/1.1 + SSE, zero external crates).
//!
//! Read-only endpoints:
//! - `GET /`            responsive, self-contained dark-theme live telemetry page
//! - `GET /api/sensors` JSON snapshot of fresh sensors + host/version metadata
//! - `GET /api/events`  Server-Sent Events (`text/event-stream`) pushing snapshots
//! - `GET /health`      `{"ok":true}`
//!
//! When disabled (`WebCfg::enabled == false`), zero threads and zero sockets exist.

use crate::config::WebCfg;
use crate::sensors::{Kind, Store};
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_HEADER_BYTES: usize = 8 * 1024;
const MAX_CONNS: usize = 32;
const MAX_SSE_CLIENTS: usize = 16;
const HISTORY_TAIL: usize = 48;
const IO_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum WebStatus {
    #[default]
    Stopped,
    Listening {
        addr: SocketAddr,
        lan_ip: Option<String>,
    },
    Error(String),
}

struct Running {
    bind: String,
    port: u16,
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    refresh_ms: Arc<AtomicU32>,
    fahrenheit: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

#[derive(Default)]
pub struct WebServer {
    running: Option<Running>,
    failed_for: Option<(String, u16)>,
    status: WebStatus,
}

impl Drop for WebServer {
    fn drop(&mut self) {
        self.stop();
    }
}

impl WebServer {
    pub fn status(&self) -> &WebStatus {
        &self.status
    }

    pub fn retry(&mut self) {
        self.failed_for = None;
    }

    /// URL reachable from this machine when listening.
    pub fn local_url(&self) -> Option<String> {
        let WebStatus::Listening { addr, .. } = &self.status else {
            return None;
        };
        Some(format_url(local_host_for(addr.ip()), addr.port()))
    }

    /// Best-effort LAN URL when bound to a wildcard address (`0.0.0.0`).
    pub fn lan_url(&self) -> Option<String> {
        let WebStatus::Listening { addr, lan_ip } = &self.status else {
            return None;
        };
        if !addr.ip().is_unspecified() {
            return None;
        }
        lan_ip
            .as_deref()
            .map(|ip| format!("http://{ip}:{}/", addr.port()))
    }

    /// Reconcile running server state with `cfg`. Cheap to call every frame.
    pub fn sync(&mut self, cfg: &WebCfg, store: &Arc<Mutex<Store>>, fahrenheit: bool) {
        if !cfg.enabled {
            self.stop();
            self.failed_for = None;
            return;
        }

        let bind = cfg.normalized_bind().to_string();
        let port = cfg.clamped_port();
        let refresh_ms = cfg.clamped_refresh_ms();

        if let Some(r) = &self.running {
            if r.bind == bind && r.port == port {
                r.refresh_ms.store(refresh_ms, Ordering::Relaxed);
                r.fahrenheit.store(fahrenheit, Ordering::Relaxed);
                return;
            }
            self.stop();
        }

        if self.failed_for.as_ref() == Some(&(bind.clone(), port)) {
            return;
        }

        match start_listener(&bind, port, refresh_ms, fahrenheit, store.clone()) {
            Ok(r) => {
                let lan_ip = if r.addr.ip().is_unspecified() {
                    detect_lan_ip()
                } else {
                    None
                };
                self.status = WebStatus::Listening {
                    addr: r.addr,
                    lan_ip,
                };
                self.running = Some(r);
                self.failed_for = None;
            }
            Err(err) => {
                self.status = WebStatus::Error(err);
                self.failed_for = Some((bind, port));
            }
        }
    }

    pub fn stop(&mut self) {
        if let Some(mut r) = self.running.take() {
            r.stop.store(true, Ordering::Release);
            let wake = SocketAddr::new(local_host_for(r.addr.ip()), r.addr.port());
            let _ = TcpStream::connect_timeout(&wake, Duration::from_millis(150));
            if let Some(h) = r.handle.take() {
                let _ = h.join();
            }
        }
        self.status = WebStatus::Stopped;
    }
}

fn local_host_for(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(v4) if v4.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(v6) if v6.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        other => other,
    }
}

fn format_url(ip: IpAddr, port: u16) -> String {
    match ip {
        IpAddr::V4(v4) => format!("http://{v4}:{port}/"),
        IpAddr::V6(v6) => format!("http://[{v6}]:{port}/"),
    }
}

/// Ask the OS routing table for the default outbound IPv4 address (sends zero packets).
fn detect_lan_ip() -> Option<String> {
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    sock.connect((Ipv4Addr::new(8, 8, 8, 8), 80)).ok()?;
    let IpAddr::V4(ip) = sock.local_addr().ok()?.ip() else {
        return None;
    };
    if ip.is_loopback() || ip.is_unspecified() {
        None
    } else {
        Some(ip.to_string())
    }
}

struct SharedCtx {
    store: Arc<Mutex<Store>>,
    stop: Arc<AtomicBool>,
    refresh_ms: Arc<AtomicU32>,
    fahrenheit: Arc<AtomicBool>,
    conns: Arc<AtomicUsize>,
    sse_clients: Arc<AtomicUsize>,
}

struct CounterGuard(Arc<AtomicUsize>);

impl Drop for CounterGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn try_acquire(counter: &Arc<AtomicUsize>, limit: usize) -> Option<CounterGuard> {
    let mut cur = counter.load(Ordering::Acquire);
    loop {
        if cur >= limit {
            return None;
        }
        match counter.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return Some(CounterGuard(counter.clone())),
            Err(next) => cur = next,
        }
    }
}

fn start_listener(
    bind: &str,
    port: u16,
    refresh_ms: u32,
    fahrenheit: bool,
    store: Arc<Mutex<Store>>,
) -> Result<Running, String> {
    let listener = TcpListener::bind((bind, port))
        .map_err(|e| format!("Failed to bind {bind}:{port}: {e}"))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("Failed to read local address: {e}"))?;
    let stop = Arc::new(AtomicBool::new(false));
    let refresh_atomic = Arc::new(AtomicU32::new(refresh_ms));
    let fahr_atomic = Arc::new(AtomicBool::new(fahrenheit));
    let ctx = Arc::new(SharedCtx {
        store,
        stop: stop.clone(),
        refresh_ms: refresh_atomic.clone(),
        fahrenheit: fahr_atomic.clone(),
        conns: Arc::new(AtomicUsize::new(0)),
        sse_clients: Arc::new(AtomicUsize::new(0)),
    });

    let handle = thread::Builder::new()
        .name("mapulse-web".into())
        .stack_size(256 * 1024)
        .spawn(move || accept_loop(listener, ctx))
        .map_err(|e| format!("Failed to start web thread: {e}"))?;

    Ok(Running {
        bind: bind.to_string(),
        port,
        addr,
        stop,
        refresh_ms: refresh_atomic,
        fahrenheit: fahr_atomic,
        handle: Some(handle),
    })
}

fn accept_loop(listener: TcpListener, ctx: Arc<SharedCtx>) {
    for incoming in listener.incoming() {
        if ctx.stop.load(Ordering::Acquire) {
            break;
        }
        let Ok(stream) = incoming else {
            if ctx.stop.load(Ordering::Acquire) {
                break;
            }
            thread::sleep(Duration::from_millis(25));
            continue;
        };
        if ctx.stop.load(Ordering::Acquire) {
            break;
        }
        let Some(conn_guard) = try_acquire(&ctx.conns, MAX_CONNS) else {
            let mut s = stream;
            let _ = s.set_write_timeout(Some(Duration::from_secs(1)));
            let _ = write_response(
                &mut s,
                "503 Service Unavailable",
                "application/json; charset=utf-8",
                br#"{"error":"too many connections"}"#,
                None,
            );
            continue;
        };
        let c = ctx.clone();
        let _ = thread::Builder::new()
            .name("mapulse-web-conn".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let _guard = conn_guard;
                handle_client(stream, &c);
            });
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ParsedRequest<'a> {
    pub method: &'a str,
    pub path: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ParseError {
    Empty,
    Malformed,
    TooLarge,
}

pub(crate) fn parse_http_request(buf: &[u8]) -> Result<ParsedRequest<'_>, ParseError> {
    if buf.len() > MAX_HEADER_BYTES {
        return Err(ParseError::TooLarge);
    }
    let text = std::str::from_utf8(buf).map_err(|_| ParseError::Malformed)?;
    let first_line = text
        .split("\r\n")
        .next()
        .or_else(|| text.lines().next())
        .unwrap_or("")
        .trim_end_matches('\r');
    if first_line.is_empty() {
        return Err(ParseError::Empty);
    }
    let mut parts = first_line.split_whitespace();
    let method = parts.next().ok_or(ParseError::Malformed)?;
    let target = parts.next().ok_or(ParseError::Malformed)?;
    let version = parts.next().ok_or(ParseError::Malformed)?;
    if parts.next().is_some() || !version.starts_with("HTTP/1.") {
        return Err(ParseError::Malformed);
    }
    if !target.starts_with('/') {
        return Err(ParseError::Malformed);
    }
    let path = target.split('?').next().unwrap_or(target);
    Ok(ParsedRequest { method, path })
}

fn read_request_headers(stream: &mut TcpStream) -> Result<Vec<u8>, ParseError> {
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => {
                if buf.is_empty() {
                    return Err(ParseError::Empty);
                }
                break;
            }
            Ok(n) => {
                if buf.len() + n > MAX_HEADER_BYTES {
                    return Err(ParseError::TooLarge);
                }
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => {
                return if buf.is_empty() {
                    Err(ParseError::Empty)
                } else {
                    Err(ParseError::Malformed)
                };
            }
        }
    }
    Ok(buf)
}

fn handle_client(mut stream: TcpStream, ctx: &SharedCtx) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_nodelay(true);

    let raw = match read_request_headers(&mut stream) {
        Ok(b) => b,
        Err(ParseError::Empty) => return,
        Err(ParseError::TooLarge) => {
            let _ = write_response(
                &mut stream,
                "431 Request Header Fields Too Large",
                "application/json; charset=utf-8",
                br#"{"error":"headers too large"}"#,
                None,
            );
            return;
        }
        Err(ParseError::Malformed) => {
            let _ = write_response(
                &mut stream,
                "400 Bad Request",
                "application/json; charset=utf-8",
                br#"{"error":"bad request"}"#,
                None,
            );
            return;
        }
    };

    let req = match parse_http_request(&raw) {
        Ok(r) => r,
        Err(ParseError::Empty) => return,
        Err(ParseError::TooLarge) => {
            let _ = write_response(
                &mut stream,
                "431 Request Header Fields Too Large",
                "application/json; charset=utf-8",
                br#"{"error":"headers too large"}"#,
                None,
            );
            return;
        }
        Err(ParseError::Malformed) => {
            let _ = write_response(
                &mut stream,
                "400 Bad Request",
                "application/json; charset=utf-8",
                br#"{"error":"bad request"}"#,
                None,
            );
            return;
        }
    };

    if req.method != "GET" {
        let _ = write_response(
            &mut stream,
            "405 Method Not Allowed",
            "application/json; charset=utf-8",
            br#"{"error":"method not allowed"}"#,
            Some("Allow: GET\r\n"),
        );
        return;
    }

    match req.path {
        "/" | "/index.html" => {
            let _ = write_response(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                INDEX_HTML.as_bytes(),
                None,
            );
        }
        "/health" => {
            let _ = write_response(
                &mut stream,
                "200 OK",
                "application/json; charset=utf-8",
                br#"{"ok":true}"#,
                None,
            );
        }
        "/api/sensors" => {
            let body = snapshot_from_store(&ctx.store, ctx.fahrenheit.load(Ordering::Relaxed));
            let _ = write_response(
                &mut stream,
                "200 OK",
                "application/json; charset=utf-8",
                body.as_bytes(),
                None,
            );
        }
        "/api/events" => {
            handle_sse(&mut stream, ctx);
        }
        _ => {
            let _ = write_response(
                &mut stream,
                "404 Not Found",
                "application/json; charset=utf-8",
                br#"{"error":"not found"}"#,
                None,
            );
        }
    }
}

fn write_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
    extra_headers: Option<&str>,
) -> std::io::Result<()> {
    let extra = extra_headers.unwrap_or("");
    let head = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         {extra}\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn handle_sse(stream: &mut TcpStream, ctx: &SharedCtx) {
    let Some(_sse_guard) = try_acquire(&ctx.sse_clients, MAX_SSE_CLIENTS) else {
        let _ = write_response(
            stream,
            "503 Service Unavailable",
            "application/json; charset=utf-8",
            br#"{"error":"too many event streams"}"#,
            None,
        );
        return;
    };

    let head = "HTTP/1.1 200 OK\r\n\
        Content-Type: text/event-stream; charset=utf-8\r\n\
        Cache-Control: no-store\r\n\
        X-Content-Type-Options: nosniff\r\n\
        X-Accel-Buffering: no\r\n\
        Connection: keep-alive\r\n\r\n";
    if stream.write_all(head.as_bytes()).is_err() || stream.flush().is_err() {
        return;
    }

    while !ctx.stop.load(Ordering::Acquire) {
        let json = snapshot_from_store(&ctx.store, ctx.fahrenheit.load(Ordering::Relaxed));
        if stream.write_all(b"data: ").is_err()
            || stream.write_all(json.as_bytes()).is_err()
            || stream.write_all(b"\n\n").is_err()
            || stream.flush().is_err()
        {
            break;
        }
        let wait_ms = ctx.refresh_ms.load(Ordering::Relaxed).clamp(250, 10_000) as u64;
        let mut slept = 0u64;
        while slept < wait_ms && !ctx.stop.load(Ordering::Acquire) {
            let step = (wait_ms - slept).min(50);
            thread::sleep(Duration::from_millis(step));
            slept += step;
        }
    }
}

fn snapshot_from_store(store: &Arc<Mutex<Store>>, fahrenheit: bool) -> String {
    let guard = store.lock().unwrap();
    // Build JSON under the short lock, then drop guard before any socket I/O.
    snapshot_json(&guard, fahrenheit)
}

pub(crate) fn kind_str(kind: Kind) -> &'static str {
    match kind {
        Kind::Temperature => "temperature",
        Kind::Fan => "fan",
        Kind::Load => "load",
        Kind::Clock => "clock",
        Kind::Power => "power",
        Kind::Voltage => "voltage",
        Kind::Current => "current",
        Kind::Data => "data",
        Kind::Throughput => "throughput",
        Kind::Control => "control",
        Kind::Duration => "duration",
        Kind::Other => "other",
    }
}

pub(crate) fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn push_json_f32(out: &mut String, v: f32) {
    if v.is_finite() {
        let rounded = (v as f64 * 100.0).round() / 100.0;
        let _ = write!(out, "{rounded}");
    } else {
        out.push_str("null");
    }
}

pub(crate) fn snapshot_json(store: &Store, fahrenheit: bool) -> String {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let host = if !store.info.host.trim().is_empty() {
        store.info.host.clone()
    } else {
        std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "localhost".into())
    };

    let mut out = String::with_capacity(store.sensors.len() * 192 + 256);
    out.push_str("{\"host\":");
    push_json_str(&mut out, &host);
    out.push_str(",\"cpu_name\":");
    push_json_str(&mut out, &store.info.cpu_name);
    out.push_str(",\"gpu_name\":");
    push_json_str(&mut out, &store.info.gpu_name);
    out.push_str(",\"os\":");
    push_json_str(&mut out, &store.info.os);
    out.push_str(",\"version\":");
    push_json_str(&mut out, env!("CARGO_PKG_VERSION"));
    let _ = write!(
        out,
        ",\"timestamp\":{ts},\"tick\":{},\"fahrenheit\":{},\"sensors\":[",
        store.tick,
        if fahrenheit { "true" } else { "false" }
    );

    let mut first = true;
    for s in &store.sensors {
        if !s.fresh {
            continue;
        }
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str("{\"id\":");
        push_json_str(&mut out, &s.id);
        out.push_str(",\"group\":");
        push_json_str(&mut out, &s.group);
        out.push_str(",\"name\":");
        push_json_str(&mut out, &s.name);
        out.push_str(",\"kind\":");
        push_json_str(&mut out, kind_str(s.kind));
        out.push_str(",\"unit\":");
        push_json_str(&mut out, &s.unit);
        out.push_str(",\"value\":");
        push_json_f32(&mut out, s.target);
        out.push_str(",\"min\":");
        push_json_f32(&mut out, s.min);
        out.push_str(",\"avg\":");
        push_json_f32(&mut out, s.avg());
        out.push_str(",\"max\":");
        push_json_f32(&mut out, s.max);
        out.push_str(",\"history\":[");

        let total = s.hist.len();
        let skip = total.saturating_sub(HISTORY_TAIL);
        for (idx, v) in s.hist.iter().skip(skip).enumerate() {
            if idx > 0 {
                out.push(',');
            }
            push_json_f32(&mut out, v);
        }
        out.push_str("]}");
    }

    out.push_str("]}");
    out
}

const INDEX_HTML: &str = r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Mapulse Live</title>
<style>
:root{
  --bg:#0c0f15;--card:#141923;--card-b:#232b3a;--row:#19202d;
  --text:#e8edf5;--muted:#8b96a8;--accent:#38bdf8;--ok:#34d399;
  --warn:#fbbf24;--hot:#f87171;--cool:#60a5fa;
}
*{box-sizing:border-box}
html,body{margin:0;padding:0;background:var(--bg);color:var(--text);font-family:system-ui,-apple-system,Segoe UI,Roboto,sans-serif;-webkit-font-smoothing:antialiased}
header{position:sticky;top:0;z-index:10;background:rgba(12,15,21,.92);backdrop-filter:blur(8px);border-bottom:1px solid var(--card-b);padding:12px 16px;display:flex;flex-wrap:wrap;gap:10px 16px;align-items:center;justify-content:space-between}
.brand{display:flex;align-items:center;gap:10px;min-width:0}
.dot{width:10px;height:10px;border-radius:50%;background:var(--muted);flex:none}
.dot.live{background:var(--ok);box-shadow:0 0 8px rgba(52,211,153,.6)}
.dot.poll{background:var(--accent)}
.dot.err{background:var(--hot)}
.title{font-weight:700;font-size:16px;letter-spacing:.2px}
.sub{font-size:12px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;max-width:46vw}
.controls{display:flex;align-items:center;gap:8px;flex-wrap:wrap}
input[type=search]{background:var(--card);border:1px solid var(--card-b);color:var(--text);border-radius:8px;padding:6px 10px;font-size:13px;width:180px;outline:none}
input[type=search]:focus{border-color:var(--accent)}
button{background:var(--card);border:1px solid var(--card-b);color:var(--text);border-radius:8px;padding:6px 10px;font-size:12px;font-weight:600;cursor:pointer}
button:hover{border-color:var(--accent)}
.pill{font-size:12px;color:var(--muted);background:var(--card);border:1px solid var(--card-b);border-radius:999px;padding:4px 10px;display:inline-flex;align-items:center;gap:6px}
main{max-width:1440px;margin:0 auto;padding:16px}
.grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(300px,1fr));gap:14px}
.card{background:var(--card);border:1px solid var(--card-b);border-radius:12px;overflow:hidden;display:flex;flex-direction:column}
.card-h{padding:10px 14px;border-bottom:1px solid var(--card-b);display:flex;align-items:center;justify-content:space-between}
.card-h h2{margin:0;font-size:13px;text-transform:uppercase;letter-spacing:.8px;color:var(--muted)}
.card-h span{font-size:11px;color:var(--muted)}
.rows{padding:6px 10px 10px;display:flex;flex-direction:column;gap:6px}
.row{background:var(--row);border-radius:8px;padding:8px 10px;display:grid;grid-template-columns:1fr auto;gap:4px 10px;align-items:center}
.name{font-size:13px;font-weight:500;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.val{font-size:15px;font-weight:700;font-variant-numeric:tabular-nums;text-align:right;white-space:nowrap}
.meta{font-size:11px;color:var(--muted);font-variant-numeric:tabular-nums}
.spark{width:92px;height:24px;display:block;justify-self:end}
.empty{text-align:center;color:var(--muted);padding:48px 16px;font-size:14px}
.c-cool{color:var(--cool)}.c-ok{color:var(--text)}.c-warn{color:var(--warn)}.c-hot{color:var(--hot)}
@media(max-width:520px){
  header{padding:10px 12px}
  main{padding:10px}
  .grid{grid-template-columns:1fr}
  input[type=search]{width:130px}
}
</style>
</head>
<body>
<header>
  <div class="brand">
    <span class="dot" id="dot"></span>
    <div>
      <div class="title" id="host">Mapulse</div>
      <div class="sub" id="hw">Connecting...</div>
    </div>
  </div>
  <div class="controls">
    <input id="filter" type="search" placeholder="Filter sensors..." autocomplete="off">
    <button id="unitBtn" type="button" title="Toggle temperature unit">C</button>
    <span class="pill" id="status">Connecting</span>
  </div>
</header>
<main>
  <div id="grid" class="grid"></div>
  <div id="empty" class="empty" style="display:none">Waiting for sensor readings...</div>
</main>
<script>
(function(){
  const grid = document.getElementById('grid');
  const empty = document.getElementById('empty');
  const hostEl = document.getElementById('host');
  const hwEl = document.getElementById('hw');
  const statusEl = document.getElementById('status');
  const dotEl = document.getElementById('dot');
  const filterEl = document.getElementById('filter');
  const unitBtn = document.getElementById('unitBtn');

  let lastData = null;
  let useF = null;
  let filterText = '';
  let es = null;
  let pollTimer = null;
  let retryTimer = null;

  filterEl.addEventListener('input', () => {
    filterText = filterEl.value.trim().toLowerCase();
    if (lastData) render(lastData);
  });

  unitBtn.addEventListener('click', () => {
    useF = !(useF === true);
    unitBtn.textContent = useF ? 'F' : 'C';
    if (lastData) render(lastData);
  });

  function setStatus(mode, text) {
    dotEl.className = 'dot ' + mode;
    statusEl.textContent = text;
  }

  function esc(s) {
    return String(s).replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
  }

  function categoryOf(s) {
    const g = (s.group || '').toLowerCase();
    const id = (s.id || '').toLowerCase();
    const n = (s.name || '').toLowerCase();
    if (g.includes('ups') || id.includes('ups')) return 'UPS';
    if (s.kind === 'fan' || s.kind === 'control' || g.includes('fan') || g.includes('cool')) return 'Fans & Cooling';
    if (g.includes('gpu') || g.includes('nvidia') || g.includes('radeon') || id.includes('gpu') || id.includes('nvml')) return 'GPU';
    if (g.includes('cpu') || g.includes('processor') || id.includes('cpu')) return 'CPU';
    if (g.includes('mem') || g.includes('ram') || id.includes('ram') || id.includes('mem')) return 'Memory';
    if (g.includes('net') || id.includes('net') || n.includes('download') || n.includes('upload')) return 'Network';
    if (g.includes('disk') || g.includes('storage') || g.includes('drive') || g.includes('nvme') || g.includes('ssd') || id.includes('disk')) return 'Storage';
    return 'System';
  }

  const ORDER = ['CPU', 'GPU', 'Memory', 'Fans & Cooling', 'Network', 'Storage', 'UPS', 'System'];

  function fmtBytes(b, perSec) {
    const abs = Math.abs(b);
    const suf = perSec ? '/s' : '';
    if (abs >= 1e9) return (b / 1e9).toFixed(2) + ' GB' + suf;
    if (abs >= 1e6) return (b / 1e6).toFixed(1) + ' MB' + suf;
    if (abs >= 1e3) return (b / 1e3).toFixed(1) + ' KB' + suf;
    return Math.round(b) + ' B' + suf;
  }

  function fmtVal(s, v) {
    if (v === null || v === undefined || !isFinite(v)) return '--';
    if (s.kind === 'temperature') {
      const val = useF ? (v * 9 / 5 + 32) : v;
      return val.toFixed(1) + (useF ? ' F' : ' C');
    }
    if (s.kind === 'throughput') return fmtBytes(v, true);
    if (s.kind === 'data') return fmtBytes(v, false);
    if (s.kind === 'fan') return Math.round(v) + ' RPM';
    if (s.kind === 'load' || s.kind === 'control') return v.toFixed(0) + '%';
    if (s.kind === 'power') return v.toFixed(1) + ' W';
    if (s.kind === 'clock') return Math.round(v) + (s.unit ? ' ' + s.unit : ' MHz');
    if (s.kind === 'voltage') return v.toFixed(3) + ' V';
    if (s.kind === 'current') return v.toFixed(2) + ' A';
    if (s.kind === 'duration') {
      const hrs = Math.floor(v / 3600);
      const mins = Math.floor((v % 3600) / 60);
      return hrs > 0 ? (hrs + 'h ' + mins + 'm') : (mins + 'm');
    }
    const u = s.unit ? (' ' + s.unit) : '';
    return (Math.abs(v) >= 100 ? v.toFixed(0) : v.toFixed(1)) + u;
  }

  function valClass(s) {
    if (s.kind === 'temperature') {
      if (s.value >= 85) return 'c-hot';
      if (s.value >= 70) return 'c-warn';
      if (s.value <= 45) return 'c-cool';
    }
    if (s.kind === 'load') {
      if (s.value >= 90) return 'c-hot';
      if (s.value >= 75) return 'c-warn';
    }
    return 'c-ok';
  }

  function sparkSvg(hist, color) {
    if (!hist || hist.length < 2) return '<svg class="spark" viewBox="0 0 92 24"></svg>';
    let lo = Infinity, hi = -Infinity;
    for (let i = 0; i < hist.length; i++) {
      const v = hist[i];
      if (v < lo) lo = v;
      if (v > hi) hi = v;
    }
    const span = (hi - lo) || 1;
    const pts = [];
    const n = hist.length - 1;
    for (let i = 0; i <= n; i++) {
      const x = (i / n) * 90 + 1;
      const y = 22 - ((hist[i] - lo) / span) * 20;
      pts.push(x.toFixed(1) + ',' + y.toFixed(1));
    }
    return '<svg class="spark" viewBox="0 0 92 24" preserveAspectRatio="none"><polyline fill="none" stroke="' + color + '" stroke-width="1.6" stroke-linejoin="round" stroke-linecap="round" points="' + pts.join(' ') + '"/></svg>';
  }

  function sparkColor(cls) {
    if (cls === 'c-hot') return '#f87171';
    if (cls === 'c-warn') return '#fbbf24';
    if (cls === 'c-cool') return '#60a5fa';
    return '#38bdf8';
  }

  function render(data) {
    lastData = data;
    if (useF === null) {
      useF = !!data.fahrenheit;
      unitBtn.textContent = useF ? 'F' : 'C';
    }
    hostEl.textContent = (data.host || 'Mapulse') + '  v' + (data.version || '');
    const parts = [];
    if (data.cpu_name) parts.push(data.cpu_name);
    if (data.gpu_name) parts.push(data.gpu_name);
    hwEl.textContent = parts.join(' | ') || (data.os || 'Live telemetry');

    const sensors = (data.sensors || []).filter(s => {
      if (!filterText) return true;
      return (s.name || '').toLowerCase().includes(filterText)
        || (s.group || '').toLowerCase().includes(filterText)
        || (s.id || '').toLowerCase().includes(filterText);
    });

    if (sensors.length === 0) {
      grid.innerHTML = '';
      empty.style.display = 'block';
      empty.textContent = filterText ? 'No sensors match "' + filterText + '".' : 'Waiting for sensor readings...';
      return;
    }
    empty.style.display = 'none';

    const groups = {};
    for (const s of sensors) {
      const cat = categoryOf(s);
      if (!groups[cat]) groups[cat] = [];
      groups[cat].push(s);
    }

    let html = '';
    for (const cat of ORDER) {
      const list = groups[cat];
      if (!list || list.length === 0) continue;
      html += '<section class="card"><div class="card-h"><h2>' + esc(cat) + '</h2><span>' + list.length + '</span></div><div class="rows">';
      for (const s of list) {
        const cls = valClass(s);
        html += '<div class="row">'
          + '<div class="name" title="' + esc(s.group + ' / ' + s.name) + '">' + esc(s.name) + '</div>'
          + '<div class="val ' + cls + '">' + esc(fmtVal(s, s.value)) + '</div>'
          + '<div class="meta">min ' + esc(fmtVal(s, s.min)) + ' | avg ' + esc(fmtVal(s, s.avg)) + ' | max ' + esc(fmtVal(s, s.max)) + '</div>'
          + sparkSvg(s.history, sparkColor(cls))
          + '</div>';
      }
      html += '</div></section>';
    }
    grid.innerHTML = html;
  }

  function stopPolling() {
    if (pollTimer) { clearInterval(pollTimer); pollTimer = null; }
  }

  async function pollOnce() {
    try {
      const r = await fetch('/api/sensors', { cache: 'no-store' });
      if (!r.ok) throw new Error('HTTP ' + r.status);
      const data = await r.json();
      setStatus('poll', 'Polling');
      render(data);
    } catch (_) {
      setStatus('err', 'Reconnecting...');
    }
  }

  function startFallbackPolling() {
    if (!pollTimer) {
      pollOnce();
      pollTimer = setInterval(pollOnce, 1500);
    }
    if (!retryTimer) {
      retryTimer = setTimeout(() => {
        retryTimer = null;
        connectSse();
      }, 5000);
    }
  }

  function connectSse() {
    if (es) { es.close(); es = null; }
    if (typeof EventSource === 'undefined') {
      startFallbackPolling();
      return;
    }
    try {
      es = new EventSource('/api/events');
      es.onopen = () => {
        stopPolling();
        setStatus('live', 'Live (SSE)');
      };
      es.onmessage = (ev) => {
        try {
          const data = JSON.parse(ev.data);
          stopPolling();
          setStatus('live', 'Live (SSE)');
          render(data);
        } catch (_) {}
      };
      es.onerror = () => {
        if (es) { es.close(); es = null; }
        setStatus('err', 'Reconnecting...');
        startFallbackPolling();
      };
    } catch (_) {
      startFallbackPolling();
    }
  }

  connectSse();
})();
</script>
</body>
</html>
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::{Kind, test_sensor};

    fn http_request(addr: SocketAddr, raw: &str) -> String {
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).expect("connect");
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        s.write_all(raw.as_bytes()).unwrap();
        s.flush().unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn parse_http_request_valid_and_invalid() {
        let req = parse_http_request(b"GET /api/sensors?x=1 HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/api/sensors");

        let post = parse_http_request(b"POST /api/sensors HTTP/1.1\r\n\r\n").unwrap();
        assert_eq!(post.method, "POST");
        assert_eq!(post.path, "/api/sensors");

        assert_eq!(parse_http_request(b""), Err(ParseError::Empty));
        assert_eq!(
            parse_http_request(b"GARBAGE\r\n\r\n"),
            Err(ParseError::Malformed)
        );
        assert_eq!(
            parse_http_request(b"GET relative HTTP/1.1\r\n\r\n"),
            Err(ParseError::Malformed)
        );
        let huge = vec![b'A'; MAX_HEADER_BYTES + 1];
        assert_eq!(parse_http_request(&huge), Err(ParseError::TooLarge));
    }

    #[test]
    fn snapshot_json_escapes_and_filters_fresh() {
        let mut store = Store::default();
        store.info.host = "box\"1\\test\n".into();
        store.info.cpu_name = "CPU\tCore".into();
        store.tick = 42;

        let mut fresh = test_sensor("cpu.temp", "CPU", "Package \"A\"", Kind::Temperature);
        fresh.unit = "C".into();
        fresh.target = 55.25;
        fresh.min = 40.0;
        fresh.max = 70.5;
        fresh.hist.push(50.0);
        fresh.hist.push(55.25);
        fresh.fresh = true;

        let mut stale = test_sensor("stale.id", "CPU", "Old", Kind::Load);
        stale.fresh = false;

        store.sensors.push(fresh);
        store.sensors.push(stale);

        let json = snapshot_json(&store, false);
        assert!(json.contains(r#""host":"box\"1\\test\n""#));
        assert!(json.contains(r#""cpu_name":"CPU\tCore""#));
        assert!(json.contains(r#""tick":42"#));
        assert!(json.contains(r#""id":"cpu.temp""#));
        assert!(json.contains(r#""name":"Package \"A\"""#));
        assert!(json.contains(r#""history":[50,55.25]"#));
        assert!(!json.contains("stale.id"));
    }

    #[test]
    fn live_server_endpoints_and_status_codes() {
        let mut st = Store::default();
        st.info.host = "test-host".into();
        let mut s = test_sensor("cpu.load", "CPU", "Total Load", Kind::Load);
        s.unit = "%".into();
        s.target = 37.5;
        s.min = 10.0;
        s.max = 80.0;
        s.hist.push(37.5);
        st.sensors.push(s);
        let store = Arc::new(Mutex::new(st));

        let running = start_listener("127.0.0.1", 0, 500, false, store).expect("bind ephemeral");
        let addr = running.addr;

        let mut srv = WebServer {
            status: WebStatus::Listening { addr, lan_ip: None },
            running: Some(running),
            failed_for: None,
        };

        let root = http_request(addr, "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(root.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(root.contains("Content-Type: text/html; charset=utf-8"));
        assert!(root.contains("Cache-Control: no-store"));
        assert!(root.contains("X-Content-Type-Options: nosniff"));
        assert!(root.contains("<title>Mapulse Live</title>"));

        let health = http_request(addr, "GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(health.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(health.ends_with(r#"{"ok":true}"#));

        let sensors = http_request(addr, "GET /api/sensors HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(sensors.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(sensors.contains(r#""host":"test-host""#));
        assert!(sensors.contains(r#""id":"cpu.load""#));

        let not_found = http_request(addr, "GET /nope HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(not_found.starts_with("HTTP/1.1 404 Not Found\r\n"));

        let not_allowed = http_request(
            addr,
            "POST /api/sensors HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(not_allowed.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"));
        assert!(not_allowed.contains("Allow: GET\r\n"));

        {
            let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            s.write_all(b"GET /api/events HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .unwrap();
            let mut buf = [0u8; 2048];
            let n = s.read(&mut buf).unwrap();
            let chunk = String::from_utf8_lossy(&buf[..n]);
            assert!(chunk.contains("HTTP/1.1 200 OK\r\n"));
            assert!(chunk.contains("Content-Type: text/event-stream; charset=utf-8"));
        }

        srv.stop();
        assert_eq!(*srv.status(), WebStatus::Stopped);
    }
}
