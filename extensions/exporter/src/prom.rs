use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::model::{PromStatus, SensorReading, Shared};

pub const PROM_CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

pub fn escape_label_value(val: &str) -> String {
    let mut out = String::with_capacity(val.len());
    for ch in val.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            _ => out.push(' '),
        }
    }
    out
}

pub fn format_value(v: f64) -> String {
    if !v.is_finite() {
        return "0".to_string();
    }
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{v:.0}")
    } else {
        let s = format!("{v:.4}");
        let s = s.trim_end_matches('0').trim_end_matches('.');
        if s == "-0" {
            "0".to_string()
        } else {
            s.to_string()
        }
    }
}

pub fn format_metrics(readings: &BTreeMap<String, SensorReading>, scrapes: u64) -> String {
    let mut out = String::with_capacity(256 + readings.len() * 64);
    out.push_str("# HELP mapulse_up Whether the Mapulse exporter is running.\n");
    out.push_str("# TYPE mapulse_up gauge\n");
    out.push_str("mapulse_up 1\n");

    out.push_str(
        "# HELP mapulse_sensors_total Number of active Mapulse sensors currently tracked.\n",
    );
    out.push_str("# TYPE mapulse_sensors_total gauge\n");
    let _ = writeln!(out, "mapulse_sensors_total {}", readings.len());

    out.push_str("# HELP mapulse_scrapes_total Total number of Prometheus scrapes served.\n");
    out.push_str("# TYPE mapulse_scrapes_total counter\n");
    let _ = writeln!(out, "mapulse_scrapes_total {scrapes}");

    out.push_str("# HELP mapulse_sensor Live hardware sensor reading from Mapulse.\n");
    out.push_str("# TYPE mapulse_sensor gauge\n");
    for r in readings.values() {
        if !r.value.is_finite() {
            continue;
        }
        let id = escape_label_value(&r.id);
        let unit = escape_label_value(&r.unit);
        let val = format_value(r.value);
        let _ = writeln!(out, "mapulse_sensor{{id=\"{id}\",unit=\"{unit}\"}} {val}");
    }
    out
}

pub fn handle_http_connection(mut stream: TcpStream, shared: &Shared) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let mut buf = [0u8; 4096];
    let Ok(n) = stream.read(&mut buf) else {
        return;
    };
    if n == 0 {
        return;
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let first_line = req.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("");
    let path = raw_target.split('?').next().unwrap_or("");

    let is_head = method.eq_ignore_ascii_case("HEAD");
    let is_get = method.eq_ignore_ascii_case("GET");

    if !is_get && !is_head {
        let body = "Method Not Allowed\n";
        let _ = write_http_response(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            body,
            is_head,
        );
        return;
    }

    match path {
        "/metrics" => {
            let body = {
                let Ok(mut st) = shared.lock() else {
                    return;
                };
                st.prom_scrapes = st.prom_scrapes.saturating_add(1);
                format_metrics(&st.readings, st.prom_scrapes)
            };
            let _ = write_http_response(&mut stream, "200 OK", PROM_CONTENT_TYPE, &body, is_head);
        }
        "/health" | "/healthz" => {
            let _ = write_http_response(
                &mut stream,
                "200 OK",
                "text/plain; charset=utf-8",
                "OK\n",
                is_head,
            );
        }
        _ => {
            let _ = write_http_response(
                &mut stream,
                "404 Not Found",
                "text/plain; charset=utf-8",
                "Not Found\n",
                is_head,
            );
        }
    }
}

fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
    head_only: bool,
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    if !head_only {
        stream.write_all(body.as_bytes())?;
    }
    stream.flush()
}

pub struct PromController {
    generation: Arc<AtomicU64>,
    handle: Option<JoinHandle<()>>,
}

impl PromController {
    pub fn spawn(shared: Shared, shutdown: Arc<AtomicBool>) -> Self {
        let generation = Arc::new(AtomicU64::new(1));
        let gen_clone = Arc::clone(&generation);
        let handle = thread::Builder::new()
            .name("exporter-prom".to_string())
            .spawn(move || prom_loop(shared, shutdown, gen_clone))
            .ok();
        Self { generation, handle }
    }

    pub fn reload(&self) {
        self.generation.fetch_add(1, Ordering::Release);
    }

    pub fn join(mut self) {
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn prom_loop(shared: Shared, shutdown: Arc<AtomicBool>, generation: Arc<AtomicU64>) {
    let mut active_gen = 0u64;
    let mut listener: Option<TcpListener> = None;

    while !shutdown.load(Ordering::Acquire) {
        let cur_gen = generation.load(Ordering::Acquire);
        if cur_gen != active_gen {
            active_gen = cur_gen;
            listener = None;
            let (enabled, bind_addr) = {
                match shared.lock() {
                    Ok(st) => (st.config.prom_enabled, st.config.prom_bind.clone()),
                    Err(_) => (false, String::new()),
                }
            };
            if !enabled {
                if let Ok(mut st) = shared.lock() {
                    st.prom_status = PromStatus::Disabled;
                }
            } else {
                match TcpListener::bind(&bind_addr) {
                    Ok(l) => {
                        let actual = l
                            .local_addr()
                            .map(|a| a.to_string())
                            .unwrap_or_else(|_| bind_addr.clone());
                        let _ = l.set_nonblocking(true);
                        if let Ok(mut st) = shared.lock() {
                            st.prom_status = PromStatus::Listening(actual);
                        }
                        listener = Some(l);
                    }
                    Err(e) => {
                        if let Ok(mut st) = shared.lock() {
                            st.prom_status = PromStatus::Error(e.to_string());
                        }
                    }
                }
            }
        }

        if let Some(ref l) = listener {
            match l.accept() {
                Ok((stream, _)) => {
                    handle_http_connection(stream, &shared);
                    continue;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(40));
                }
                Err(_) => {
                    thread::sleep(Duration::from_millis(100));
                }
            }
        } else {
            thread::sleep(Duration::from_millis(80));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{SharedState, ingest_reading};
    use std::sync::Mutex;

    #[test]
    fn escapes_prometheus_labels() {
        assert_eq!(escape_label_value(r#"a\b"c"#), r#"a\\b\"c"#);
        assert_eq!(escape_label_value("line1\nline2"), r#"line1\nline2"#);
    }

    #[test]
    fn formats_prometheus_exposition() {
        let mut st = SharedState::default();
        ingest_reading(&mut st, &["reading", "@cpu.temp", "64.25", "C"]);
        ingest_reading(&mut st, &["reading", "nvml/0/load", "50", "pct"]);

        let text = format_metrics(&st.readings, 7);
        assert!(text.contains("mapulse_up 1\n"));
        assert!(text.contains("mapulse_sensors_total 2\n"));
        assert!(text.contains("mapulse_scrapes_total 7\n"));
        assert!(text.contains("mapulse_sensor{id=\"@cpu.temp\",unit=\"C\"} 64.25\n"));
        assert!(text.contains("mapulse_sensor{id=\"nvml/0/load\",unit=\"pct\"} 50\n"));
    }

    #[test]
    fn serves_metrics_and_health_on_ephemeral_port() {
        let shared = Arc::new(Mutex::new(SharedState::default()));
        {
            let mut st = shared.lock().unwrap();
            ingest_reading(&mut st, &["reading", "@cpu.temp", "55.5", "C"]);
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let shared_srv = Arc::clone(&shared);
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (stream, _) = listener.accept().unwrap();
                handle_http_connection(stream, &shared_srv);
            }
        });

        let mut c1 = TcpStream::connect(addr).unwrap();
        c1.write_all(b"GET /metrics HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut resp1 = String::new();
        c1.read_to_string(&mut resp1).unwrap();
        assert!(resp1.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(resp1.contains(PROM_CONTENT_TYPE));
        assert!(resp1.contains("mapulse_up 1"));
        assert!(resp1.contains("mapulse_sensors_total 1"));
        assert!(resp1.contains("mapulse_scrapes_total 1"));
        assert!(resp1.contains("mapulse_sensor{id=\"@cpu.temp\",unit=\"C\"} 55.5"));

        let mut c2 = TcpStream::connect(addr).unwrap();
        c2.write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut resp2 = String::new();
        c2.read_to_string(&mut resp2).unwrap();
        assert!(resp2.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(resp2.ends_with("\r\n\r\nOK\n"));

        server.join().unwrap();
    }
}
