use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

pub const DEFAULT_PROM_BIND: &str = "127.0.0.1:9192";
pub const DEFAULT_MQTT_BROKER: &str = "127.0.0.1:1883";
pub const DEFAULT_MQTT_PREFIX: &str = "mapulse";
pub const DEFAULT_MQTT_INTERVAL_SECS: u64 = 10;
pub const DEFAULT_FILTER: &str = "*";

#[derive(Debug, Clone)]
pub struct SensorReading {
    pub id: String,
    pub value: f64,
    pub unit: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub prom_enabled: bool,
    pub prom_bind: String,
    pub mqtt_enabled: bool,
    pub mqtt_broker: String,
    pub mqtt_prefix: String,
    pub device_name: String,
    pub mqtt_user: String,
    pub mqtt_interval: u64,
    pub ha_discovery: bool,
    pub filter: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            prom_enabled: true,
            prom_bind: DEFAULT_PROM_BIND.to_string(),
            mqtt_enabled: false,
            mqtt_broker: DEFAULT_MQTT_BROKER.to_string(),
            mqtt_prefix: DEFAULT_MQTT_PREFIX.to_string(),
            device_name: default_hostname(),
            mqtt_user: String::new(),
            mqtt_interval: DEFAULT_MQTT_INTERVAL_SECS,
            ha_discovery: true,
            filter: DEFAULT_FILTER.to_string(),
        }
    }
}

impl Config {
    pub fn apply_setting(&mut self, key: &str, val: &str) -> SettingChange {
        let trimmed = val.trim();
        match key {
            "prom_enabled" => {
                let next = parse_bool(trimmed);
                if next != self.prom_enabled {
                    self.prom_enabled = next;
                    return SettingChange::Prom;
                }
            }
            "prom_bind" => {
                let next = if trimmed.is_empty() {
                    DEFAULT_PROM_BIND.to_string()
                } else {
                    trimmed.to_string()
                };
                if next != self.prom_bind {
                    self.prom_bind = next;
                    return SettingChange::Prom;
                }
            }
            "mqtt_enabled" => {
                let next = parse_bool(trimmed);
                if next != self.mqtt_enabled {
                    self.mqtt_enabled = next;
                    return SettingChange::Mqtt;
                }
            }
            "mqtt_broker" => {
                let next = if trimmed.is_empty() {
                    DEFAULT_MQTT_BROKER.to_string()
                } else {
                    trimmed.to_string()
                };
                if next != self.mqtt_broker {
                    self.mqtt_broker = next;
                    return SettingChange::Mqtt;
                }
            }
            "mqtt_prefix" => {
                let next = trimmed.trim_matches('/').to_string();
                let next = if next.is_empty() {
                    DEFAULT_MQTT_PREFIX.to_string()
                } else {
                    next
                };
                if next != self.mqtt_prefix {
                    self.mqtt_prefix = next;
                    return SettingChange::Mqtt;
                }
            }
            "device_name" => {
                let next = if trimmed.is_empty() {
                    default_hostname()
                } else {
                    trimmed.to_string()
                };
                if next != self.device_name {
                    self.device_name = next;
                    return SettingChange::Mqtt;
                }
            }
            "mqtt_user" => {
                let next = trimmed.to_string();
                if next != self.mqtt_user {
                    self.mqtt_user = next;
                    return SettingChange::Mqtt;
                }
            }
            "mqtt_interval" => {
                let next = trimmed
                    .parse::<u64>()
                    .unwrap_or(DEFAULT_MQTT_INTERVAL_SECS)
                    .clamp(1, 3600);
                if next != self.mqtt_interval {
                    self.mqtt_interval = next;
                    return SettingChange::Mqtt;
                }
            }
            "ha_discovery" => {
                let next = parse_bool(trimmed);
                if next != self.ha_discovery {
                    self.ha_discovery = next;
                    return SettingChange::Mqtt;
                }
            }
            "filter" => {
                let next = if trimmed.is_empty() {
                    DEFAULT_FILTER.to_string()
                } else {
                    trimmed.to_string()
                };
                if next != self.filter {
                    self.filter = next;
                    return SettingChange::Filter;
                }
            }
            _ => {}
        }
        SettingChange::None
    }

    pub fn subscription_patterns(&self) -> Vec<String> {
        let mut pats: Vec<String> = self
            .filter
            .split([',', ';'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();
        if pats.is_empty() {
            pats.push(DEFAULT_FILTER.to_string());
        }
        pats
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingChange {
    None,
    Prom,
    Mqtt,
    Filter,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromStatus {
    Disabled,
    Listening(String),
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MqttStatus {
    Disabled,
    Connecting,
    Connected,
    Disconnected { error: String, failures: u32 },
}

#[derive(Debug)]
pub struct SharedState {
    pub config: Config,
    pub readings: BTreeMap<String, SensorReading>,
    pub prom_status: PromStatus,
    pub prom_scrapes: u64,
    pub mqtt_status: MqttStatus,
    pub mqtt_publishes: u64,
    pub ha_discovered: usize,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            config: Config::default(),
            readings: BTreeMap::new(),
            prom_status: PromStatus::Disabled,
            prom_scrapes: 0,
            mqtt_status: MqttStatus::Disabled,
            mqtt_publishes: 0,
            ha_discovered: 0,
        }
    }
}

pub type Shared = Arc<Mutex<SharedState>>;

pub fn parse_bool(s: &str) -> bool {
    let t = s.trim();
    !(t.is_empty() || t == "0" || t.eq_ignore_ascii_case("false") || t.eq_ignore_ascii_case("off"))
}

pub fn default_hostname() -> String {
    for var in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(v) = std::env::var(var) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return sanitize_ascii(trimmed);
            }
        }
    }
    #[cfg(unix)]
    if let Ok(contents) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = contents.trim();
        if !trimmed.is_empty() {
            return sanitize_ascii(trimmed);
        }
    }
    "mapulse-host".to_string()
}

/// Replace any non-ASCII or control characters with safe ASCII spaces/underscores.
pub fn sanitize_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_ascii_graphic() || ch == ' ' {
            out.push(ch);
        } else if ch.is_whitespace() {
            out.push(' ');
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        "mapulse".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Convert an arbitrary sensor or device identifier into a lowercase [a-z0-9_] slug.
pub fn sanitize_slug(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_us = true;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_us = false;
        } else if !prev_us {
            out.push('_');
            prev_us = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        "sensor".to_string()
    } else {
        out
    }
}

/// Turn a sensor ID like `@cpu.temp` or `nvml/0/temp` into a clean ASCII display name.
pub fn humanize_sensor_name(sensor_id: &str) -> String {
    let trimmed = sensor_id.trim_start_matches('@');
    let mut words: Vec<String> = Vec::new();
    for part in trimmed.split(['/', '.', '_', '-', ' ']) {
        if part.is_empty() {
            continue;
        }
        let clean: String = part.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        if clean.is_empty() {
            continue;
        }
        let upper = clean.to_ascii_uppercase();
        if matches!(
            upper.as_str(),
            "CPU" | "GPU" | "RAM" | "UPS" | "RPM" | "NVML" | "SSD" | "HDD" | "NET" | "IO" | "VRM"
        ) {
            words.push(upper);
        } else {
            let mut chars = clean.chars();
            if let Some(first) = chars.next() {
                let mut w = String::with_capacity(clean.len());
                w.push(first.to_ascii_uppercase());
                for c in chars {
                    w.push(c.to_ascii_lowercase());
                }
                words.push(w);
            }
        }
    }
    if words.is_empty() {
        "Mapulse Sensor".to_string()
    } else {
        words.join(" ")
    }
}

/// Parse a `reading\t<sensor_id>\t<value>\t<unit>` protocol frame.
pub fn ingest_reading(state: &mut SharedState, parts: &[&str]) -> bool {
    let Some(&id) = parts.get(1) else {
        return false;
    };
    let id = id.trim();
    if id.is_empty() {
        return false;
    }
    let Some(val) = parts.get(2).and_then(|s| s.trim().parse::<f64>().ok()) else {
        return false;
    };
    if !val.is_finite() {
        return false;
    }
    let unit = parts.get(3).copied().unwrap_or("").trim().to_string();
    state.readings.insert(
        id.to_string(),
        SensorReading {
            id: id.to_string(),
            value: val,
            unit,
        },
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_sanitizes_sensor_ids() {
        assert_eq!(sanitize_slug("@cpu.temp"), "cpu_temp");
        assert_eq!(sanitize_slug("nvml/0/temp"), "nvml_0_temp");
        assert_eq!(sanitize_slug("  --CPU//Load %  "), "cpu_load");
        assert_eq!(sanitize_slug("///"), "sensor");
    }

    #[test]
    fn humanizes_sensor_names() {
        assert_eq!(humanize_sensor_name("@cpu.temp"), "CPU Temp");
        assert_eq!(humanize_sensor_name("nvml/0/load"), "NVML 0 Load");
        assert_eq!(
            humanize_sensor_name("ups_battery_charge"),
            "UPS Battery Charge"
        );
    }

    #[test]
    fn ingests_valid_readings_and_skips_non_finite() {
        let mut st = SharedState::default();
        assert!(ingest_reading(
            &mut st,
            &["reading", "@cpu.temp", "62.5", "C"]
        ));
        assert!(!ingest_reading(
            &mut st,
            &["reading", "@cpu.bad", "NaN", "C"]
        ));
        assert!(!ingest_reading(
            &mut st,
            &["reading", "@cpu.inf", "inf", "C"]
        ));
        assert!(!ingest_reading(&mut st, &["reading", "", "12.0", "C"]));
        assert_eq!(st.readings.len(), 1);
        let r = st.readings.get("@cpu.temp").unwrap();
        assert!((r.value - 62.5).abs() < 1e-9);
        assert_eq!(r.unit, "C");
    }

    #[test]
    fn parses_filter_patterns() {
        let mut cfg = Config::default();
        assert_eq!(cfg.subscription_patterns(), vec!["*"]);
        cfg.apply_setting("filter", "@cpu.temp, @gpu.temp ; nvml/*");
        assert_eq!(
            cfg.subscription_patterns(),
            vec!["@cpu.temp", "@gpu.temp", "nvml/*"]
        );
    }
}
