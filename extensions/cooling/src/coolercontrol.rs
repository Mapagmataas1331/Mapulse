#![cfg_attr(windows, allow(dead_code))]
//! Linux CoolerControl (`coolercontrold`) local REST API client.
//!
//! Uses a minimal pure-std HTTP/1.1 client over `TcpStream` so the extension
//! needs no external HTTP or async crates.

use crate::json::{self, JsonValue};
use crate::model::{CoolingChannel, TempChannel};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub const DEFAULT_URL: &str = "http://127.0.0.1:11987";

const CONNECT_TIMEOUT: Duration = Duration::from_millis(1200);
const IO_TIMEOUT: Duration = Duration::from_millis(1500);
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub base_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoolerMode {
    pub uid: String,
    pub name: String,
}

#[derive(Debug, Clone, Default)]
pub struct CoolerStatus {
    pub channels: Vec<CoolingChannel>,
    pub temps: Vec<TempChannel>,
}

/// Parse an HTTP base URL such as `http://127.0.0.1:11987` or `127.0.0.1:11987`.
pub fn parse_base_url(raw: &str) -> Result<Endpoint, String> {
    let trimmed = raw.trim();
    let s = if trimmed.is_empty() {
        DEFAULT_URL
    } else {
        trimmed
    };
    let rest = if let Some(r) = s.strip_prefix("http://") {
        r
    } else if s.starts_with("https://") {
        return Err("https:// is not supported for local coolercontrold; use http://".into());
    } else {
        s
    };
    let (authority, path_part) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err("empty host in CoolerControl URL".into());
    }
    let (host, port) = if let Some(after_bracket) = authority.strip_prefix('[') {
        let end = after_bracket
            .find(']')
            .ok_or_else(|| "unterminated IPv6 host".to_string())?;
        let h = &after_bracket[..end];
        let rem = &after_bracket[end + 1..];
        let p = if let Some(port_str) = rem.strip_prefix(':') {
            port_str
                .parse::<u16>()
                .map_err(|_| format!("invalid port '{port_str}'"))?
        } else if rem.is_empty() {
            11987
        } else {
            return Err(format!("invalid authority '{authority}'"));
        };
        (h.to_string(), p)
    } else if let Some((h, port_str)) = authority.rsplit_once(':') {
        let p = port_str
            .parse::<u16>()
            .map_err(|_| format!("invalid port '{port_str}'"))?;
        (h.to_string(), p)
    } else {
        (authority.to_string(), 11987)
    };
    if host.is_empty() {
        return Err("empty host in CoolerControl URL".into());
    }
    let base_path = path_part.trim_end_matches('/').to_string();
    Ok(Endpoint {
        host,
        port,
        base_path,
    })
}

/// Optional auth header from `COOLERCONTROL_TOKEN` environment variable.
/// Never stored in Mapulse settings.
fn auth_header() -> Option<String> {
    let token = std::env::var("COOLERCONTROL_TOKEN").ok()?;
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains(':') {
        Some(format!("Basic {}", base64_encode(trimmed.as_bytes())))
    } else {
        Some(format!("Bearer {trimmed}"))
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn url_encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn http_request(ep: &Endpoint, method: &str, path: &str) -> Result<(u16, String), String> {
    let addr_str = if ep.host.contains(':') {
        format!("[{}]:{}", ep.host, ep.port)
    } else {
        format!("{}:{}", ep.host, ep.port)
    };
    let addr = addr_str
        .to_socket_addrs()
        .map_err(|e| format!("resolve {addr_str}: {e}"))?
        .next()
        .ok_or_else(|| format!("no address for {addr_str}"))?;

    let mut stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)
        .map_err(|e| format!("connect {addr_str}: {e}"))?;
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    let full_path = format!("{}{}", ep.base_path, path);
    let mut req = format!(
        "{method} {full_path} HTTP/1.1\r\nHost: {host}:{port}\r\nUser-Agent: mapulse-ext-cooling/0.1\r\nAccept: application/json\r\nConnection: close\r\n",
        host = ep.host,
        port = ep.port
    );
    if method == "POST" {
        req.push_str("Content-Length: 0\r\n");
    }
    if let Some(auth) = auth_header() {
        req.push_str("Authorization: ");
        req.push_str(&auth);
        req.push_str("\r\n");
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("write request: {e}"))?;

    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if raw.len() + n > MAX_RESPONSE_BYTES {
                    return Err("HTTP response exceeded limit".into());
                }
                raw.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("read response: {e}")),
        }
    }
    parse_http_response(&raw)
}

pub fn parse_http_response(raw: &[u8]) -> Result<(u16, String), String> {
    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response (no header terminator)".to_string())?;
    let header_str = std::str::from_utf8(&raw[..header_end])
        .map_err(|_| "non-UTF-8 HTTP headers".to_string())?;
    let mut lines = header_str.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| "empty HTTP response".to_string())?;
    let code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("invalid HTTP status line: {status_line}"))?;

    let mut chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("transfer-encoding")
            && v.to_ascii_lowercase().contains("chunked")
        {
            chunked = true;
        }
    }

    let body_bytes = &raw[header_end + 4..];
    let decoded = if chunked {
        decode_chunked(body_bytes)?
    } else {
        body_bytes.to_vec()
    };
    let body = String::from_utf8_lossy(&decoded).into_owned();
    Ok((code, body))
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = data.windows(2).position(|w| w == b"\r\n") else {
            return Err("truncated chunked header".into());
        };
        let size_line =
            std::str::from_utf8(&data[..pos]).map_err(|_| "invalid chunk size".to_string())?;
        let hex = size_line.split(';').next().unwrap_or("").trim();
        let size =
            usize::from_str_radix(hex, 16).map_err(|_| format!("invalid chunk size '{hex}'"))?;
        data = &data[pos + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size + 2 {
            return Err("truncated chunk body".into());
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
    Ok(out)
}

/// `GET /modes`
pub fn fetch_modes(ep: &Endpoint) -> Result<Vec<CoolerMode>, String> {
    let (code, body) = http_request(ep, "GET", "/modes")?;
    if !(200..300).contains(&code) {
        return Err(format!("GET /modes returned HTTP {code}"));
    }
    parse_modes(&body)
}

/// `GET /modes-active`
pub fn fetch_active_mode(ep: &Endpoint) -> Result<Option<String>, String> {
    let (code, body) = http_request(ep, "GET", "/modes-active")?;
    if !(200..300).contains(&code) {
        return Err(format!("GET /modes-active returned HTTP {code}"));
    }
    parse_active_mode(&body)
}

/// `POST /modes-active/<uid>`
pub fn activate_mode(ep: &Endpoint, uid: &str) -> Result<(), String> {
    let path = format!("/modes-active/{}", url_encode_segment(uid));
    let (code, _) = http_request(ep, "POST", &path)?;
    if (200..300).contains(&code) {
        Ok(())
    } else {
        Err(format!("POST {path} returned HTTP {code}"))
    }
}

/// `GET /status`
pub fn fetch_status(ep: &Endpoint) -> Result<CoolerStatus, String> {
    let (code, body) = http_request(ep, "GET", "/status")?;
    if !(200..300).contains(&code) {
        return Err(format!("GET /status returned HTTP {code}"));
    }
    parse_status(&body)
}

/// Parse CoolerControl `GET /modes` JSON payload.
pub fn parse_modes(raw: &str) -> Result<Vec<CoolerMode>, String> {
    let v = json::parse(raw)?;
    let arr = v
        .get("modes")
        .and_then(JsonValue::as_array)
        .or_else(|| v.as_array())
        .ok_or_else(|| "expected modes array".to_string())?;
    let mut modes = Vec::new();
    for item in arr {
        let Some(uid) = item.get("uid").and_then(JsonValue::as_str) else {
            continue;
        };
        let name = item.get("name").and_then(JsonValue::as_str).unwrap_or(uid);
        if !uid.is_empty() {
            modes.push(CoolerMode {
                uid: uid.to_string(),
                name: name.to_string(),
            });
        }
    }
    Ok(modes)
}

/// Parse CoolerControl `GET /modes-active` JSON payload.
pub fn parse_active_mode(raw: &str) -> Result<Option<String>, String> {
    let v = json::parse(raw)?;
    for key in ["current_mode_uid", "mode_uid", "uid"] {
        if let Some(s) = v.get(key).and_then(JsonValue::as_str)
            && !s.is_empty()
        {
            return Ok(Some(s.to_string()));
        }
    }
    Ok(None)
}

/// Parse CoolerControl `GET /status` JSON payload.
pub fn parse_status(raw: &str) -> Result<CoolerStatus, String> {
    let v = json::parse(raw)?;
    let devices = v
        .as_array()
        .or_else(|| v.get("devices").and_then(JsonValue::as_array))
        .ok_or_else(|| "expected status device array".to_string())?;

    let mut out = CoolerStatus::default();
    for (idx, dev) in devices.iter().enumerate() {
        let dev_id = dev
            .get("d_uid")
            .or_else(|| dev.get("uid"))
            .and_then(JsonValue::as_str)
            .map(String::from)
            .unwrap_or_else(|| format!("dev{idx}"));
        let dev_name = dev.get("name").and_then(JsonValue::as_str).unwrap_or("");
        let snapshot = dev
            .get("status_history")
            .and_then(JsonValue::as_array)
            .and_then(|hist| hist.last())
            .or_else(|| dev.get("status"));
        let Some(snap) = snapshot else {
            continue;
        };

        if let Some(channels) = snap.get("channels").and_then(JsonValue::as_array) {
            for ch in channels {
                let Some(name) = ch.get("name").and_then(JsonValue::as_str) else {
                    continue;
                };
                let rpm = ch.get("rpm").and_then(JsonValue::as_f64);
                let duty_pct = ch.get("duty").and_then(JsonValue::as_f64);
                if rpm.is_none() && duty_pct.is_none() {
                    continue;
                }
                let lower = name.to_ascii_lowercase();
                let is_pump =
                    lower.contains("pump") || lower.contains("aio") || lower.contains("water");
                let label = format_channel_label(name, dev_name, is_pump);
                out.channels.push(CoolingChannel {
                    id: format!("cc/{dev_id}/{name}"),
                    label,
                    rpm,
                    duty_pct,
                    is_pump,
                });
            }
        }

        if let Some(temps) = snap.get("temps").and_then(JsonValue::as_array) {
            for t in temps {
                let Some(name) = t.get("name").and_then(JsonValue::as_str) else {
                    continue;
                };
                let Some(temp_c) = t.get("temp").and_then(JsonValue::as_f64) else {
                    continue;
                };
                let lower = name.to_ascii_lowercase();
                let is_coolant = lower.contains("liquid")
                    || lower.contains("coolant")
                    || lower.contains("water")
                    || lower.contains("aio");
                let label = if is_coolant {
                    "Coolant".to_string()
                } else {
                    crate::model::short_label(name, 14)
                };
                out.temps.push(TempChannel {
                    id: format!("cc/{dev_id}/temp/{name}"),
                    label,
                    temp_c,
                    is_coolant,
                });
            }
        }
    }
    Ok(out)
}

fn format_channel_label(name: &str, dev_name: &str, is_pump: bool) -> String {
    let trimmed = name.trim();
    if is_pump && trimmed.eq_ignore_ascii_case("pump") {
        return "Pump".to_string();
    }
    if trimmed.is_empty() && !dev_name.is_empty() {
        return crate::model::short_label(dev_name, 12);
    }
    crate::model::short_label(trimmed, 12)
}
