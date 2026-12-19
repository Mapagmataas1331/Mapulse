use std::collections::{BTreeMap, BTreeSet};

pub const DEFAULT_OWNER: &str = "Mapulse";
pub const DEFAULT_CUSTOM_TEMPLATE: &str =
    "CPU {@cpu.load} {@cpu.temp} | GPU {@gpu.load} {@gpu.temp} | RAM {@ram.used}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Compact,
    Gaming,
    Thermals,
    Custom,
}

impl Preset {
    pub const ALL: [Preset; 4] = [
        Preset::Compact,
        Preset::Gaming,
        Preset::Thermals,
        Preset::Custom,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Preset::Compact => "compact",
            Preset::Gaming => "gaming",
            Preset::Thermals => "thermals",
            Preset::Custom => "custom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Preset::Compact => "Compact",
            Preset::Gaming => "Gaming",
            Preset::Thermals => "Thermals",
            Preset::Custom => "Custom",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Preset::Compact => 0,
            Preset::Gaming => 1,
            Preset::Thermals => 2,
            Preset::Custom => 3,
        }
    }

    pub fn from_key(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "gaming" => Preset::Gaming,
            "thermals" => Preset::Thermals,
            "custom" => Preset::Custom,
            _ => Preset::Compact,
        }
    }

    pub fn from_index(idx: usize) -> Option<Self> {
        Self::ALL.get(idx).copied()
    }

    pub fn options_str() -> &'static str {
        "compact=Compact|gaming=Gaming|thermals=Thermals|custom=Custom"
    }
}

#[derive(Debug, Clone)]
pub struct SensorReading {
    pub value: f64,
    pub unit: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingChange {
    None,
    Refresh,
    Subscriptions,
    Owner,
    Enabled,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub enabled: bool,
    pub preset: Preset,
    pub refresh_ms: u64,
    pub rtss_owner: String,
    pub custom_template: String,
    pub rtss_colors: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            preset: Preset::Compact,
            refresh_ms: 1000,
            rtss_owner: DEFAULT_OWNER.to_string(),
            custom_template: DEFAULT_CUSTOM_TEMPLATE.to_string(),
            rtss_colors: false,
        }
    }
}

impl Config {
    pub fn apply_setting(&mut self, key: &str, val: &str) -> SettingChange {
        match key {
            "enabled" => {
                let next = parse_bool(val, true);
                if next != self.enabled {
                    self.enabled = next;
                    return SettingChange::Enabled;
                }
            }
            "preset" => {
                let next = Preset::from_key(val);
                if next != self.preset {
                    self.preset = next;
                    return SettingChange::Subscriptions;
                }
            }
            "refresh_ms" => {
                let next = parse_refresh_ms(val);
                if next != self.refresh_ms {
                    self.refresh_ms = next;
                    return SettingChange::Refresh;
                }
            }
            "rtss_owner" => {
                let cleaned = sanitize_owner(val);
                if cleaned != self.rtss_owner {
                    self.rtss_owner = cleaned;
                    return SettingChange::Owner;
                }
            }
            "custom_template" => {
                let next = val.trim().to_string();
                let next = if next.is_empty() {
                    DEFAULT_CUSTOM_TEMPLATE.to_string()
                } else {
                    next
                };
                if next != self.custom_template {
                    self.custom_template = next;
                    return SettingChange::Subscriptions;
                }
            }
            "rtss_colors" => {
                let next = parse_bool(val, false);
                if next != self.rtss_colors {
                    self.rtss_colors = next;
                    return SettingChange::Refresh;
                }
            }
            _ => {}
        }
        SettingChange::None
    }

    pub fn subscription_patterns(&self) -> Vec<String> {
        let mut set = BTreeSet::new();
        match self.preset {
            Preset::Compact => {
                for pat in [
                    "@cpu.load",
                    "@cpu.temp",
                    "@gpu.load",
                    "@gpu.temp",
                    "@ram.used",
                    "@ram.load",
                ] {
                    set.insert(pat.to_string());
                }
            }
            Preset::Gaming => {
                for pat in [
                    "@cpu.load",
                    "@cpu.temp",
                    "@cpu.power",
                    "@cpu.fan",
                    "@gpu.load",
                    "@gpu.temp",
                    "@gpu.power",
                    "@gpu.vram.used",
                    "@gpu.vram.total",
                    "@gpu.fan.rpm",
                    "@ram.used",
                    "@ram.total",
                    "@ram.load",
                    "@net.down",
                    "@net.up",
                ] {
                    set.insert(pat.to_string());
                }
            }
            Preset::Thermals => {
                for pat in [
                    "@cpu.temp",
                    "@gpu.temp",
                    "@gpu.hotspot",
                    "@mb.temp",
                    "@cpu.fan",
                    "@gpu.fan.rpm",
                    "@cpu.power",
                    "@gpu.power",
                    "@dram.power",
                ] {
                    set.insert(pat.to_string());
                }
            }
            Preset::Custom => {
                for pat in extract_template_placeholders(&self.custom_template) {
                    set.insert(pat);
                }
                if set.is_empty() {
                    set.insert("@cpu.temp".to_string());
                    set.insert("@gpu.temp".to_string());
                }
            }
        }
        set.into_iter().collect()
    }
}

pub fn extract_template_placeholders(template: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{'
            && let Some(rel_end) = template[i + 1..].find('}')
        {
            let inner = template[i + 1..i + 1 + rel_end].trim();
            if !inner.is_empty() && !inner.contains('{') && !inner.chars().any(char::is_whitespace)
            {
                out.push(inner.to_string());
            }
            i += rel_end + 2;
            continue;
        }
        i += 1;
    }
    out
}

pub fn parse_bool(val: &str, default: bool) -> bool {
    match val.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "no" | "off" => false,
        _ => default,
    }
}

pub fn parse_refresh_ms(val: &str) -> u64 {
    match val.trim().parse::<u64>().ok() {
        Some(250) => 250,
        Some(500) => 500,
        Some(1000) => 1000,
        Some(2000) => 2000,
        _ => 1000,
    }
}

pub fn sanitize_owner(val: &str) -> String {
    let cleaned: String = val
        .trim()
        .chars()
        .filter(|c| c.is_ascii() && !c.is_ascii_control() && *c != '\t')
        .take(64)
        .collect();
    if cleaned.is_empty() {
        DEFAULT_OWNER.to_string()
    } else {
        cleaned
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub enum BackendKind {
    Rtss,
    MangoHud,
}

impl BackendKind {
    pub fn name(self) -> &'static str {
        match self {
            BackendKind::Rtss => "RTSS",
            BackendKind::MangoHud => "MangoHud",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendState {
    Disabled,
    Waiting(String),
    Active { detail: String, location: String },
}

#[derive(Debug, Clone)]
pub struct AppState {
    pub config: Config,
    pub readings: BTreeMap<String, SensorReading>,
    pub backend_kind: BackendKind,
    pub backend_state: BackendState,
    pub last_preview: String,
    pub updates: u64,
}

impl AppState {
    pub fn new(backend_kind: BackendKind) -> Self {
        Self {
            config: Config::default(),
            readings: BTreeMap::new(),
            backend_kind,
            backend_state: BackendState::Waiting("Starting".to_string()),
            last_preview: String::new(),
            updates: 0,
        }
    }

    pub fn is_active(&self) -> bool {
        self.config.enabled && matches!(self.backend_state, BackendState::Active { .. })
    }
}

pub fn ingest_reading(state: &mut AppState, parts: &[&str]) -> bool {
    let Some(id) = parts.get(1).copied().map(str::trim) else {
        return false;
    };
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
    state
        .readings
        .insert(id.to_string(), SensorReading { value: val, unit });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_presets_and_settings() {
        let mut cfg = Config::default();
        assert_eq!(cfg.preset, Preset::Compact);
        assert_eq!(cfg.refresh_ms, 1000);
        assert!(cfg.enabled);
        assert!(!cfg.rtss_colors);

        assert_eq!(
            cfg.apply_setting("preset", "gaming"),
            SettingChange::Subscriptions
        );
        assert_eq!(cfg.preset, Preset::Gaming);

        assert_eq!(
            cfg.apply_setting("refresh_ms", "250"),
            SettingChange::Refresh
        );
        assert_eq!(cfg.refresh_ms, 250);

        assert_eq!(
            cfg.apply_setting("refresh_ms", "9999"),
            SettingChange::Refresh
        );
        assert_eq!(cfg.refresh_ms, 1000);

        assert_eq!(cfg.apply_setting("rtss_owner", "   "), SettingChange::None);
        assert_eq!(cfg.rtss_owner, "Mapulse");

        assert_eq!(
            cfg.apply_setting("rtss_owner", "MyOSD"),
            SettingChange::Owner
        );
        assert_eq!(cfg.rtss_owner, "MyOSD");
    }

    #[test]
    fn extracts_custom_template_placeholders() {
        let pats = extract_template_placeholders(
            "CPU {@cpu.temp} GPU {@gpu.load} Custom {nvml/0/power} {bad space} {}",
        );
        assert_eq!(pats, vec!["@cpu.temp", "@gpu.load", "nvml/0/power"]);
    }

    #[test]
    fn ingests_valid_readings_and_rejects_bad_ones() {
        let mut st = AppState::new(BackendKind::Rtss);
        assert!(ingest_reading(
            &mut st,
            &["reading", "@cpu.temp", "61.4", "C"]
        ));
        assert!(!ingest_reading(
            &mut st,
            &["reading", "@cpu.bad", "NaN", "C"]
        ));
        assert!(!ingest_reading(&mut st, &["reading", "", "50", "C"]));
        assert_eq!(st.readings.len(), 1);
    }
}
