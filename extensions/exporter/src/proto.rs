use std::io::{self, Write};

use crate::model::{Config, MqttStatus, PromStatus, SharedState};

pub const EXT_NAME: &str = "Telemetry Exporter";
pub const EXT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Sanitize a protocol field: strict ASCII, no tabs or newlines.
pub fn clean_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch == '\t' || ch == '\n' || ch == '\r' {
            out.push(' ');
        } else if ch.is_ascii_graphic() || ch == ' ' {
            out.push(ch);
        }
    }
    out
}

pub fn write_msg(out: &mut impl Write, parts: &[&str]) -> io::Result<()> {
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            out.write_all(b"\t")?;
        }
        let cleaned = clean_field(p);
        out.write_all(cleaned.as_bytes())?;
    }
    out.write_all(b"\n")?;
    out.flush()
}

pub fn send_hello(out: &mut impl Write, ver: u32) -> io::Result<()> {
    let v = if ver >= 2 { "2" } else { "1" };
    write_msg(out, &["hello", v, EXT_NAME, EXT_VERSION])
}

pub fn send_fields(out: &mut impl Write, cfg: &Config) -> io::Result<()> {
    write_msg(out, &["fields"])?;
    let prom_en = if cfg.prom_enabled { "1" } else { "0" };
    let mqtt_en = if cfg.mqtt_enabled { "1" } else { "0" };
    let ha_en = if cfg.ha_discovery { "1" } else { "0" };
    let interval = cfg.mqtt_interval.to_string();

    write_msg(
        out,
        &[
            "field",
            "prom_enabled",
            "bool",
            "Prometheus /metrics",
            prom_en,
            "",
            "Serve live sensor metrics on HTTP /metrics and /health",
        ],
    )?;
    write_msg(
        out,
        &[
            "field",
            "prom_bind",
            "text",
            "Prometheus bind",
            &cfg.prom_bind,
            "",
            "Host:port to bind (default 127.0.0.1:9192)",
        ],
    )?;
    write_msg(
        out,
        &[
            "field",
            "mqtt_enabled",
            "bool",
            "MQTT / Home Assistant",
            mqtt_en,
            "",
            "Publish sensor readings to an MQTT 3.1.1 broker",
        ],
    )?;
    write_msg(
        out,
        &[
            "field",
            "mqtt_broker",
            "text",
            "MQTT broker",
            &cfg.mqtt_broker,
            "",
            "Broker host:port (default 127.0.0.1:1883)",
        ],
    )?;
    write_msg(
        out,
        &[
            "field",
            "mqtt_prefix",
            "text",
            "MQTT topic prefix",
            &cfg.mqtt_prefix,
            "",
            "Base topic prefix (<prefix>/<device>/<sensor>)",
        ],
    )?;
    write_msg(
        out,
        &[
            "field",
            "device_name",
            "text",
            "Device name",
            &cfg.device_name,
            "",
            "Host identifier used in MQTT topics and Home Assistant",
        ],
    )?;
    write_msg(
        out,
        &[
            "field",
            "mqtt_user",
            "text",
            "MQTT username",
            &cfg.mqtt_user,
            "",
            "Optional username; set MAPULSE_MQTT_PASS env var for password",
        ],
    )?;
    write_msg(
        out,
        &[
            "field",
            "mqtt_interval",
            "text",
            "MQTT interval (s)",
            &interval,
            "",
            "Seconds between MQTT publishes (1-3600)",
        ],
    )?;
    write_msg(
        out,
        &[
            "field",
            "ha_discovery",
            "bool",
            "HA MQTT Discovery",
            ha_en,
            "",
            "Publish retained Home Assistant sensor discovery payloads",
        ],
    )?;
    write_msg(
        out,
        &[
            "field",
            "filter",
            "text",
            "Sensor filter",
            &cfg.filter,
            "",
            "Glob or comma-separated patterns (default *)",
        ],
    )?;
    Ok(())
}

pub fn send_subscriptions(out: &mut impl Write, proto_ver: u32, cfg: &Config) -> io::Result<()> {
    if proto_ver < 2 {
        return Ok(());
    }
    write_msg(out, &["unsub", "*"])?;
    for pat in cfg.subscription_patterns() {
        write_msg(out, &["sub", &pat])?;
    }
    Ok(())
}

pub fn desired_alert(st: &SharedState) -> Option<(&'static str, &'static str, String)> {
    if st.config.mqtt_enabled
        && let MqttStatus::Disconnected {
            ref error,
            failures,
        } = st.mqtt_status
        && failures >= 3
    {
        return Some((
            "warn",
            "MQTT unreachable",
            format!("{} ({failures} retries)", short_err(error)),
        ));
    }
    if st.config.prom_enabled
        && let PromStatus::Error(ref error) = st.prom_status
    {
        return Some(("warn", "Prometheus bind failed", short_err(error)));
    }
    None
}

fn short_err(err: &str) -> String {
    let cleaned = clean_field(err);
    if cleaned.len() > 48 {
        format!("{}...", &cleaned[..45])
    } else {
        cleaned
    }
}

pub fn send_tile_view(out: &mut impl Write, st: &SharedState, proto_ver: u32) -> io::Result<()> {
    let sensors = st.readings.len();
    let prom_ok = matches!(st.prom_status, PromStatus::Listening(_));
    let prom_err = matches!(st.prom_status, PromStatus::Error(_));
    let mqtt_ok = matches!(st.mqtt_status, MqttStatus::Connected);
    let mqtt_err = matches!(st.mqtt_status, MqttStatus::Disconnected { .. });

    let (head_tone, head_text) = if !st.config.prom_enabled && !st.config.mqtt_enabled {
        ("idle", "Exporters disabled".to_string())
    } else if prom_err || mqtt_err {
        ("warn", "Exporter warning".to_string())
    } else if prom_ok && mqtt_ok {
        ("ok", "Prom + MQTT active".to_string())
    } else if prom_ok {
        ("ok", "Prometheus active".to_string())
    } else if mqtt_ok {
        ("ok", "MQTT connected".to_string())
    } else {
        ("idle", "Starting exporters...".to_string())
    };

    let sensors_s = sensors.to_string();
    let scrapes_s = st.prom_scrapes.to_string();
    let pubs_s = st.mqtt_publishes.to_string();
    write_msg(out, &["val", "sensors", "Tracked sensors", "", &sensors_s])?;
    write_msg(
        out,
        &["val", "scrapes", "Prometheus scrapes", "", &scrapes_s],
    )?;
    write_msg(out, &["val", "publishes", "MQTT publishes", "", &pubs_s])?;

    write_msg(out, &["begin"])?;
    write_msg(out, &["head", head_tone, &head_text])?;

    if proto_ver >= 2 {
        let frac = ((sensors as f64) / 64.0).clamp(0.0, 1.0);
        let frac_s = format!("{frac:.2}");
        let bar_tone = if sensors > 0 { "ok" } else { "idle" };
        let val_label = format!("{sensors} active");
        write_msg(out, &["bar", "Sensors", &frac_s, &val_label, bar_tone])?;
    } else {
        let line = format!("{sensors} sensors");
        write_msg(out, &["line", &line, "tracked"])?;
    }

    let prom_line = match &st.prom_status {
        PromStatus::Disabled => "Off".to_string(),
        PromStatus::Listening(addr) => format!("{addr} ({} scrapes)", st.prom_scrapes),
        PromStatus::Error(e) => format!("Err: {}", short_err(e)),
    };
    write_msg(out, &["line", "Prometheus", &prom_line])?;

    let mqtt_line = match &st.mqtt_status {
        MqttStatus::Disabled => "Off".to_string(),
        MqttStatus::Connecting => format!("Connecting {}", st.config.mqtt_broker),
        MqttStatus::Connected => {
            if st.config.ha_discovery {
                format!(
                    "Connected ({} pubs, {} HA)",
                    st.mqtt_publishes, st.ha_discovered
                )
            } else {
                format!("Connected ({} pubs)", st.mqtt_publishes)
            }
        }
        MqttStatus::Disconnected { failures, .. } => {
            format!("Retry #{failures} ({})", st.config.mqtt_broker)
        }
    };
    write_msg(out, &["line", "MQTT", &mqtt_line])?;

    let pub_style = if st.config.mqtt_enabled {
        "primary"
    } else {
        "off"
    };
    write_msg(out, &["button", "publish", "Publish now", pub_style])?;
    write_msg(out, &["button", "reconnect", "Reconnect", "normal"])?;
    write_msg(out, &["end"])?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{SharedState, ingest_reading};

    #[test]
    fn renders_v2_tile_view_strict_ascii() {
        let mut st = SharedState {
            prom_status: PromStatus::Listening("127.0.0.1:9192".to_string()),
            prom_scrapes: 3,
            ..SharedState::default()
        };
        ingest_reading(&mut st, &["reading", "@cpu.temp", "60", "C"]);

        let mut buf = Vec::new();
        send_tile_view(&mut buf, &st, 2).unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(out.is_ascii());
        assert!(out.contains("head\tok\tPrometheus active\n"));
        assert!(out.contains("bar\tSensors\t"));
        assert!(out.contains("line\tPrometheus\t127.0.0.1:9192 (3 scrapes)\n"));
        assert!(out.contains("button\tpublish\tPublish now\toff\n"));
        assert!(out.contains("button\treconnect\tReconnect\tnormal\n"));
    }

    #[test]
    fn alerts_after_repeated_mqtt_failures_and_clears_on_reconnect() {
        let mut st = SharedState::default();
        st.config.mqtt_enabled = true;
        st.mqtt_status = MqttStatus::Disconnected {
            error: "connection refused".to_string(),
            failures: 2,
        };
        assert!(desired_alert(&st).is_none());

        st.mqtt_status = MqttStatus::Disconnected {
            error: "connection refused".to_string(),
            failures: 3,
        };
        let (lvl, title, msg) = desired_alert(&st).unwrap();
        assert_eq!(lvl, "warn");
        assert_eq!(title, "MQTT unreachable");
        assert!(msg.contains("3 retries"));

        st.mqtt_status = MqttStatus::Connected;
        assert!(desired_alert(&st).is_none());
    }
}
