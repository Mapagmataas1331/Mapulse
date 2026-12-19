use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::model::{MqttStatus, SensorReading, Shared, humanize_sensor_name, sanitize_slug};
use crate::prom::format_value;

pub const MQTT_PASS_ENV: &str = "MAPULSE_MQTT_PASS";

/// Encode MQTT 3.1.1 variable-length Remaining Length (1..=4 bytes).
pub fn encode_remaining_length(mut len: usize, out: &mut Vec<u8>) {
    loop {
        let mut byte = (len % 128) as u8;
        len /= 128;
        if len > 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if len == 0 {
            break;
        }
    }
}

/// Decode MQTT 3.1.1 variable-length Remaining Length from a stream.
pub fn decode_remaining_length(reader: &mut impl Read) -> io::Result<usize> {
    let mut multiplier: usize = 1;
    let mut value: usize = 0;
    for _ in 0..4 {
        let mut b = [0u8; 1];
        reader.read_exact(&mut b)?;
        let encoded = b[0];
        value += ((encoded & 0x7F) as usize) * multiplier;
        if (encoded & 0x80) == 0 {
            return Ok(value);
        }
        multiplier *= 128;
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "malformed MQTT remaining length",
    ))
}

fn encode_utf8_str(s: &str, out: &mut Vec<u8>) {
    let bytes = s.as_bytes();
    let len = bytes.len().min(u16::MAX as usize);
    out.extend_from_slice(&(len as u16).to_be_bytes());
    out.extend_from_slice(&bytes[..len]);
}

/// Build an MQTT 3.1.1 CONNECT packet (Clean Session = 1).
pub fn encode_connect(
    client_id: &str,
    keep_alive_secs: u16,
    username: Option<&str>,
    password: Option<&str>,
) -> Vec<u8> {
    let user = username.filter(|u| !u.is_empty());
    let pass = if user.is_some() {
        password.filter(|p| !p.is_empty())
    } else {
        None
    };

    let mut body = Vec::with_capacity(32 + client_id.len());
    // Variable header: Protocol Name "MQTT" + Level 4 (3.1.1)
    encode_utf8_str("MQTT", &mut body);
    body.push(0x04);

    let mut flags: u8 = 0x02; // Clean Session
    if user.is_some() {
        flags |= 0x80;
    }
    if pass.is_some() {
        flags |= 0x40;
    }
    body.push(flags);
    body.extend_from_slice(&keep_alive_secs.to_be_bytes());

    // Payload: Client ID, optional Username, optional Password
    encode_utf8_str(client_id, &mut body);
    if let Some(u) = user {
        encode_utf8_str(u, &mut body);
    }
    if let Some(p) = pass {
        encode_utf8_str(p, &mut body);
    }

    let mut packet = Vec::with_capacity(1 + 4 + body.len());
    packet.push(0x10); // CONNECT
    encode_remaining_length(body.len(), &mut packet);
    packet.extend_from_slice(&body);
    packet
}

/// Validate an MQTT 3.1.1 CONNACK packet header + 2-byte variable header.
pub fn parse_connack(header: u8, payload: &[u8]) -> Result<(), String> {
    if header != 0x20 {
        return Err(format!(
            "unexpected packet 0x{header:02x} (expected CONNACK)"
        ));
    }
    if payload.len() != 2 {
        return Err(format!("invalid CONNACK length {}", payload.len()));
    }
    match payload[1] {
        0x00 => Ok(()),
        0x01 => Err("unacceptable protocol version".to_string()),
        0x02 => Err("client identifier rejected".to_string()),
        0x03 => Err("broker unavailable".to_string()),
        0x04 => Err("bad username or password".to_string()),
        0x05 => Err("not authorized".to_string()),
        code => Err(format!("broker refused connection (code {code})")),
    }
}

/// Build an MQTT 3.1.1 PUBLISH packet (QoS 0).
pub fn encode_publish(topic: &str, payload: &[u8], retain: bool) -> Vec<u8> {
    let mut body = Vec::with_capacity(2 + topic.len() + payload.len());
    encode_utf8_str(topic, &mut body);
    body.extend_from_slice(payload);

    let mut packet = Vec::with_capacity(1 + 4 + body.len());
    packet.push(if retain { 0x31 } else { 0x30 });
    encode_remaining_length(body.len(), &mut packet);
    packet.extend_from_slice(&body);
    packet
}

pub const fn encode_pingreq() -> [u8; 2] {
    [0xC0, 0x00]
}

pub const fn encode_disconnect() -> [u8; 2] {
    [0xE0, 0x00]
}

/// Escape a string for ASCII-safe JSON output.
pub fn json_escape_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c if c.is_ascii() => out.push(c),
            c => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    let _ = write!(out, "\\u{:04x}", unit);
                }
            }
        }
    }
    out
}

/// Infer Home Assistant device_class and unit_of_measurement from a Mapulse sensor ID and unit.
pub fn ha_class_and_unit(sensor_id: &str, unit: &str) -> (Option<&'static str>, Option<String>) {
    let u = unit.trim();
    let id_lower = sensor_id.to_ascii_lowercase();
    match u {
        "C" | "\u{00b0}C" | "degC" => (Some("temperature"), Some("\u{00b0}C".to_string())),
        "F" | "\u{00b0}F" | "degF" => (Some("temperature"), Some("\u{00b0}F".to_string())),
        "W" | "kW" | "mW" => (Some("power"), Some(u.to_string())),
        "V" | "mV" => (Some("voltage"), Some(u.to_string())),
        "A" | "mA" => (Some("current"), Some(u.to_string())),
        "Hz" | "kHz" | "MHz" | "GHz" => (Some("frequency"), Some(u.to_string())),
        "bps" | "B/s" => (Some("data_rate"), Some("B/s".to_string())),
        "KB/s" | "kB/s" | "MB/s" | "GB/s" => (Some("data_rate"), Some(u.to_string())),
        "bytes" | "B" => (Some("data_size"), Some("B".to_string())),
        "KB" | "kB" | "MB" | "GB" | "TB" | "KiB" | "MiB" | "GiB" => {
            (Some("data_size"), Some(u.to_string()))
        }
        "s" | "ms" | "min" | "h" => (Some("duration"), Some(u.to_string())),
        "rpm" | "RPM" => (None, Some("RPM".to_string())),
        "pct" | "%" => {
            let is_battery = id_lower.contains("battery")
                || id_lower.contains("batt")
                || (id_lower.contains("ups") && id_lower.contains("charge"));
            let class = if is_battery { Some("battery") } else { None };
            (class, Some("%".to_string()))
        }
        "" => (None, None),
        other => (None, Some(other.to_string())),
    }
}

pub fn sensor_state_topic(prefix: &str, device_slug: &str, sensor_slug: &str) -> String {
    let p = prefix.trim_matches('/');
    if p.is_empty() {
        format!("{device_slug}/{sensor_slug}")
    } else {
        format!("{p}/{device_slug}/{sensor_slug}")
    }
}

pub fn ha_discovery_topic(device_slug: &str, sensor_slug: &str) -> String {
    format!("homeassistant/sensor/{device_slug}_{sensor_slug}/config")
}

pub fn ha_discovery_payload(
    device_name: &str,
    device_slug: &str,
    sensor_id: &str,
    sensor_slug: &str,
    unit: &str,
    state_topic: &str,
) -> String {
    let friendly = humanize_sensor_name(sensor_id);
    let unique_id = format!("mapulse_{device_slug}_{sensor_slug}");
    let (dev_class, ha_unit) = ha_class_and_unit(sensor_id, unit);

    let mut json = String::with_capacity(256);
    json.push('{');
    let _ = write!(
        json,
        "\"name\":\"{}\",\"unique_id\":\"{}\",\"state_topic\":\"{}\",\"state_class\":\"measurement\"",
        json_escape_ascii(&friendly),
        json_escape_ascii(&unique_id),
        json_escape_ascii(state_topic),
    );
    if let Some(dc) = dev_class {
        let _ = write!(json, ",\"device_class\":\"{}\"", json_escape_ascii(dc));
    }
    if let Some(u) = ha_unit {
        let _ = write!(
            json,
            ",\"unit_of_measurement\":\"{}\"",
            json_escape_ascii(&u)
        );
    }
    let _ = write!(
        json,
        ",\"device\":{{\"identifiers\":[\"mapulse_{}\"],\"name\":\"{}\",\"manufacturer\":\"Mapulse\",\"model\":\"Hardware Monitor\"}}",
        json_escape_ascii(device_slug),
        json_escape_ascii(device_name),
    );
    json.push('}');
    json
}

#[derive(Default)]
struct WakeState {
    config_gen: u64,
    publish_now: bool,
    reconnect_now: bool,
}

pub struct MqttController {
    wake: Arc<(Mutex<WakeState>, Condvar)>,
    handle: Option<JoinHandle<()>>,
}

impl MqttController {
    pub fn spawn(shared: Shared, shutdown: Arc<AtomicBool>) -> Self {
        let wake = Arc::new((Mutex::new(WakeState::default()), Condvar::new()));
        let wake_clone = Arc::clone(&wake);
        let handle = thread::Builder::new()
            .name("exporter-mqtt".to_string())
            .spawn(move || mqtt_loop(shared, shutdown, wake_clone))
            .ok();
        Self { wake, handle }
    }

    pub fn reload(&self) {
        if let Ok(mut w) = self.wake.0.lock() {
            w.config_gen = w.config_gen.wrapping_add(1);
            w.reconnect_now = true;
            self.wake.1.notify_all();
        }
    }

    pub fn publish_now(&self) {
        if let Ok(mut w) = self.wake.0.lock() {
            w.publish_now = true;
            self.wake.1.notify_all();
        }
    }

    pub fn reconnect(&self) {
        if let Ok(mut w) = self.wake.0.lock() {
            w.reconnect_now = true;
            self.wake.1.notify_all();
        }
    }

    pub fn wake_shutdown(&self) {
        if let Ok(_w) = self.wake.0.lock() {
            self.wake.1.notify_all();
        }
    }

    pub fn join(mut self) {
        self.wake_shutdown();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

struct MqttConn {
    stream: TcpStream,
    last_tx: Instant,
    keep_alive: Duration,
}

impl MqttConn {
    fn connect(
        broker: &str,
        client_id: &str,
        user: &str,
        pass: Option<&str>,
        keep_alive_secs: u16,
    ) -> Result<Self, String> {
        let addr = normalize_broker_addr(broker);
        let sock_addr = addr
            .to_socket_addrs()
            .map_err(|e| format!("resolve failed: {e}"))?
            .next()
            .ok_or_else(|| "broker address resolved to nothing".to_string())?;

        let mut stream = TcpStream::connect_timeout(&sock_addr, Duration::from_secs(5))
            .map_err(|e| format!("connect failed: {e}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

        let pkt = encode_connect(
            client_id,
            keep_alive_secs,
            (!user.is_empty()).then_some(user),
            pass,
        );
        stream
            .write_all(&pkt)
            .and_then(|()| stream.flush())
            .map_err(|e| format!("send CONNECT failed: {e}"))?;

        let mut header = [0u8; 1];
        stream
            .read_exact(&mut header)
            .map_err(|e| format!("read CONNACK failed: {e}"))?;
        let rem = decode_remaining_length(&mut stream)
            .map_err(|e| format!("read CONNACK length failed: {e}"))?;
        let mut payload = vec![0u8; rem.min(64)];
        if rem > 0 {
            stream
                .read_exact(&mut payload)
                .map_err(|e| format!("read CONNACK body failed: {e}"))?;
        }
        parse_connack(header[0], &payload)?;

        Ok(Self {
            stream,
            last_tx: Instant::now(),
            keep_alive: Duration::from_secs(u64::from(keep_alive_secs)),
        })
    }

    fn publish(&mut self, topic: &str, payload: &[u8], retain: bool) -> io::Result<()> {
        let pkt = encode_publish(topic, payload, retain);
        self.stream.write_all(&pkt)?;
        self.stream.flush()?;
        self.last_tx = Instant::now();
        Ok(())
    }

    fn ping_if_needed(&mut self) -> io::Result<()> {
        if self.last_tx.elapsed() >= self.keep_alive / 2 {
            let pkt = encode_pingreq();
            self.stream.write_all(&pkt)?;
            self.stream.flush()?;
            self.last_tx = Instant::now();

            let mut header = [0u8; 1];
            self.stream.read_exact(&mut header)?;
            let rem = decode_remaining_length(&mut self.stream)?;
            if rem > 0 {
                let mut skip = vec![0u8; rem.min(1024)];
                let _ = self.stream.read_exact(&mut skip);
            }
            if header[0] != 0xD0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "expected PINGRESP",
                ));
            }
        }
        Ok(())
    }

    fn disconnect(mut self) {
        let _ = self.stream.write_all(&encode_disconnect());
        let _ = self.stream.flush();
    }
}

fn normalize_broker_addr(broker: &str) -> String {
    let stripped = broker
        .trim()
        .strip_prefix("mqtt://")
        .or_else(|| broker.trim().strip_prefix("tcp://"))
        .unwrap_or(broker.trim());
    if stripped.contains(':') {
        stripped.to_string()
    } else {
        format!("{stripped}:1883")
    }
}

fn backoff_duration(failures: u32) -> Duration {
    let secs = match failures {
        0 => 0,
        1 => 2,
        2 => 4,
        3 => 8,
        4 => 16,
        _ => 30,
    };
    Duration::from_secs(secs)
}

fn mqtt_loop(shared: Shared, shutdown: Arc<AtomicBool>, wake: Arc<(Mutex<WakeState>, Condvar)>) {
    let mut conn: Option<MqttConn> = None;
    let mut discovered: HashSet<String> = HashSet::new();
    let mut failures: u32 = 0;
    let mut next_attempt = Instant::now();
    let mut last_publish: Option<Instant> = None;
    let mut seen_gen: u64 = 0;

    while !shutdown.load(Ordering::Acquire) {
        let (reconfigure, mut do_publish, do_reconnect) = {
            if let Ok(mut w) = wake.0.lock() {
                let reconf = w.config_gen != seen_gen;
                seen_gen = w.config_gen;
                let pub_now = std::mem::take(&mut w.publish_now);
                let reconn = std::mem::take(&mut w.reconnect_now);
                (reconf, pub_now, reconn)
            } else {
                (false, false, false)
            }
        };

        if reconfigure || do_reconnect {
            if let Some(c) = conn.take() {
                c.disconnect();
            }
            discovered.clear();
            failures = 0;
            next_attempt = Instant::now();
            last_publish = None;
        }

        let cfg = match shared.lock() {
            Ok(st) => st.config.clone(),
            Err(_) => break,
        };

        if !cfg.mqtt_enabled {
            if let Some(c) = conn.take() {
                c.disconnect();
            }
            discovered.clear();
            failures = 0;
            if let Ok(mut st) = shared.lock() {
                st.mqtt_status = MqttStatus::Disabled;
                st.ha_discovered = 0;
            }
            wait_for(&wake, &shutdown, Duration::from_millis(500));
            continue;
        }

        if conn.is_none() {
            let now = Instant::now();
            if now < next_attempt {
                wait_for(
                    &wake,
                    &shutdown,
                    (next_attempt - now).min(Duration::from_millis(500)),
                );
                continue;
            }
            if let Ok(mut st) = shared.lock() {
                st.mqtt_status = MqttStatus::Connecting;
            }
            let device_slug = sanitize_slug(&cfg.device_name);
            let client_id = format!("mapulse-{device_slug}");
            let pass = std::env::var(MQTT_PASS_ENV).ok();
            let keep_alive = (cfg.mqtt_interval.saturating_mul(3)).clamp(30, 300) as u16;

            match MqttConn::connect(
                &cfg.mqtt_broker,
                &client_id,
                &cfg.mqtt_user,
                pass.as_deref(),
                keep_alive,
            ) {
                Ok(c) => {
                    conn = Some(c);
                    discovered.clear();
                    failures = 0;
                    do_publish = true;
                    if let Ok(mut st) = shared.lock() {
                        st.mqtt_status = MqttStatus::Connected;
                        st.ha_discovered = 0;
                    }
                }
                Err(err) => {
                    failures = failures.saturating_add(1);
                    next_attempt = Instant::now() + backoff_duration(failures);
                    if let Ok(mut st) = shared.lock() {
                        st.mqtt_status = MqttStatus::Disconnected {
                            error: err,
                            failures,
                        };
                    }
                    wait_for(&wake, &shutdown, Duration::from_millis(500));
                    continue;
                }
            }
        }

        let interval = Duration::from_secs(cfg.mqtt_interval.max(1));
        let due = last_publish.is_none_or(|t| t.elapsed() >= interval);

        if let Some(ref mut c) = conn {
            let mut failed: Option<String> = None;

            if do_publish || due {
                let snapshot: Vec<SensorReading> = match shared.lock() {
                    Ok(st) => st.readings.values().cloned().collect(),
                    Err(_) => Vec::new(),
                };
                if !snapshot.is_empty() {
                    let device_slug = sanitize_slug(&cfg.device_name);
                    let mut published_any = false;

                    for r in &snapshot {
                        let sensor_slug = sanitize_slug(&r.id);
                        let state_topic =
                            sensor_state_topic(&cfg.mqtt_prefix, &device_slug, &sensor_slug);

                        if cfg.ha_discovery && !discovered.contains(&r.id) {
                            let disc_topic = ha_discovery_topic(&device_slug, &sensor_slug);
                            let disc_payload = ha_discovery_payload(
                                &cfg.device_name,
                                &device_slug,
                                &r.id,
                                &sensor_slug,
                                &r.unit,
                                &state_topic,
                            );
                            if let Err(e) = c.publish(&disc_topic, disc_payload.as_bytes(), true) {
                                failed = Some(format!("publish HA discovery failed: {e}"));
                                break;
                            }
                            discovered.insert(r.id.clone());
                        }

                        let val_str = format_value(r.value);
                        if let Err(e) = c.publish(&state_topic, val_str.as_bytes(), false) {
                            failed = Some(format!("publish failed: {e}"));
                            break;
                        }
                        published_any = true;
                    }

                    if failed.is_none() && published_any {
                        last_publish = Some(Instant::now());
                        if let Ok(mut st) = shared.lock() {
                            st.mqtt_publishes = st.mqtt_publishes.saturating_add(1);
                            st.ha_discovered = discovered.len();
                        }
                    }
                } else {
                    last_publish = Some(Instant::now());
                }
            } else if let Err(e) = c.ping_if_needed() {
                failed = Some(format!("keepalive ping failed: {e}"));
            }

            if let Some(err) = failed {
                conn = None;
                discovered.clear();
                failures = failures.saturating_add(1);
                next_attempt = Instant::now() + backoff_duration(failures);
                if let Ok(mut st) = shared.lock() {
                    st.mqtt_status = MqttStatus::Disconnected {
                        error: err,
                        failures,
                    };
                }
                continue;
            }
        }

        let sleep_dur = last_publish
            .map(|t| interval.saturating_sub(t.elapsed()))
            .unwrap_or(interval)
            .min(Duration::from_millis(500));
        wait_for(&wake, &shutdown, sleep_dur);
    }

    if let Some(c) = conn.take() {
        c.disconnect();
    }
}

fn wait_for(wake: &Arc<(Mutex<WakeState>, Condvar)>, shutdown: &Arc<AtomicBool>, dur: Duration) {
    if shutdown.load(Ordering::Acquire) {
        return;
    }
    if let Ok(w) = wake.0.lock() {
        if w.publish_now || w.reconnect_now {
            return;
        }
        let _ = wake.1.wait_timeout(w, dur);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn encodes_and_decodes_remaining_length_varint() {
        for len in [0usize, 1, 127, 128, 16_383, 16_384, 2_097_151, 2_097_152] {
            let mut buf = Vec::new();
            encode_remaining_length(len, &mut buf);
            let mut cur = Cursor::new(buf);
            assert_eq!(decode_remaining_length(&mut cur).unwrap(), len);
        }
    }

    #[test]
    fn encodes_mqtt_connect_packet() {
        let pkt = encode_connect("mapulse-pc", 60, Some("alice"), Some("secret"));
        assert_eq!(pkt[0], 0x10);
        let mut cur = Cursor::new(&pkt[1..]);
        let rem = decode_remaining_length(&mut cur).unwrap();
        let pos = cur.position() as usize;
        assert_eq!(rem, pkt.len() - 1 - pos);
        let body = &pkt[1 + pos..];
        assert_eq!(&body[0..7], &[0x00, 0x04, b'M', b'Q', b'T', b'T', 0x04]);
        assert_eq!(body[7], 0xC2);
        assert_eq!(&body[8..10], &[0x00, 0x3C]);
    }

    #[test]
    fn encodes_mqtt_publish_packet() {
        let pkt = encode_publish("mapulse/pc/cpu_temp", b"62.5", false);
        assert_eq!(pkt[0], 0x30);
        let pkt_ret = encode_publish("homeassistant/sensor/pc_cpu_temp/config", b"{}", true);
        assert_eq!(pkt_ret[0], 0x31);
        let mut cur = Cursor::new(&pkt[1..]);
        let rem = decode_remaining_length(&mut cur).unwrap();
        let pos = cur.position() as usize;
        assert_eq!(rem, 2 + "mapulse/pc/cpu_temp".len() + 4);
        assert_eq!(&pkt[1 + pos + 2 + "mapulse/pc/cpu_temp".len()..], b"62.5");
    }

    #[test]
    fn parses_connack_codes() {
        assert!(parse_connack(0x20, &[0x00, 0x00]).is_ok());
        assert!(
            parse_connack(0x20, &[0x00, 0x04])
                .unwrap_err()
                .contains("bad username")
        );
        assert!(parse_connack(0x30, &[0x00, 0x00]).is_err());
    }

    #[test]
    fn infers_ha_device_classes_and_units() {
        assert_eq!(
            ha_class_and_unit("@cpu.temp", "C"),
            (Some("temperature"), Some("\u{00b0}C".to_string()))
        );
        assert_eq!(
            ha_class_and_unit("@gpu.power", "W"),
            (Some("power"), Some("W".to_string()))
        );
        assert_eq!(
            ha_class_and_unit("@cpu.clock", "MHz"),
            (Some("frequency"), Some("MHz".to_string()))
        );
        assert_eq!(
            ha_class_and_unit("@net.down", "bps"),
            (Some("data_rate"), Some("B/s".to_string()))
        );
        assert_eq!(
            ha_class_and_unit("ups/battery_charge", "pct"),
            (Some("battery"), Some("%".to_string()))
        );
        assert_eq!(
            ha_class_and_unit("@cpu.load", "pct"),
            (None, Some("%".to_string()))
        );
    }

    #[test]
    fn generates_ascii_ha_discovery_json() {
        let topic = ha_discovery_topic("workstation", "cpu_temp");
        assert_eq!(topic, "homeassistant/sensor/workstation_cpu_temp/config");

        let json = ha_discovery_payload(
            "Workstation",
            "workstation",
            "@cpu.temp",
            "cpu_temp",
            "C",
            "mapulse/workstation/cpu_temp",
        );
        assert!(json.is_ascii());
        assert!(json.contains("\"name\":\"CPU Temp\""));
        assert!(json.contains("\"unique_id\":\"mapulse_workstation_cpu_temp\""));
        assert!(json.contains("\"state_topic\":\"mapulse/workstation/cpu_temp\""));
        assert!(json.contains("\"device_class\":\"temperature\""));
        assert!(json.contains("\"unit_of_measurement\":\"\\u00b0C\""));
        assert!(json.contains("\"state_class\":\"measurement\""));
        assert!(json.contains("\"manufacturer\":\"Mapulse\""));
    }
}
