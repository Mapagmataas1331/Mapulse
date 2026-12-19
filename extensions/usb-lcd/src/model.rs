use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex};

pub const EXT_NAME: &str = "USB LCD";
pub const EXT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Protocol {
    TuringA,
    JsonLine,
}

impl Protocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TuringA => "turing_a",
            Self::JsonLine => "json_line",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::TuringA => "Turing Rev A",
            Self::JsonLine => "JSON Serial",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "json_line" | "json" => Self::JsonLine,
            _ => Self::TuringA,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Theme {
    Dark,
    Amber,
    Cyan,
}

impl Theme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Amber => "amber",
            Self::Cyan => "cyan",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Amber => "Amber",
            Self::Cyan => "Cyan",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "amber" => Self::Amber,
            "cyan" => Self::Cyan,
            _ => Self::Dark,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Orientation {
    Portrait,
    Landscape,
}

impl Orientation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Portrait => "portrait",
            Self::Landscape => "landscape",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Portrait => "320x480 Portrait",
            Self::Landscape => "480x320 Landscape",
        }
    }

    pub fn dimensions(self) -> (u16, u16) {
        match self {
            Self::Portrait => (320, 480),
            Self::Landscape => (480, 320),
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "landscape" => Self::Landscape,
            _ => Self::Portrait,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Config {
    pub enabled: bool,
    pub port: String,
    pub protocol: Protocol,
    pub theme: Theme,
    pub orientation: Orientation,
    pub brightness: u8,
    pub refresh_ms: u64,
    pub sleep_on_exit: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            port: "auto".to_owned(),
            protocol: Protocol::TuringA,
            theme: Theme::Dark,
            orientation: Orientation::Portrait,
            brightness: 75,
            refresh_ms: 1000,
            sleep_on_exit: true,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SettingChange {
    None,
    VisualOnly,
    BrightnessChanged,
    ReconnectNeeded,
    Toggled,
}

impl Config {
    pub fn apply_setting(&mut self, key: &str, value: &str) -> SettingChange {
        let v = value.trim();
        match key {
            "enabled" => {
                let next = parse_bool(v);
                if next != self.enabled {
                    self.enabled = next;
                    return SettingChange::Toggled;
                }
            }
            "port" => {
                let next = if v.is_empty() {
                    "auto".to_owned()
                } else {
                    v.to_owned()
                };
                if next != self.port {
                    self.port = next;
                    return SettingChange::ReconnectNeeded;
                }
            }
            "protocol" => {
                let next = Protocol::parse(v);
                if next != self.protocol {
                    self.protocol = next;
                    return SettingChange::ReconnectNeeded;
                }
            }
            "theme" => {
                let next = Theme::parse(v);
                if next != self.theme {
                    self.theme = next;
                    return SettingChange::VisualOnly;
                }
            }
            "orientation" => {
                let next = Orientation::parse(v);
                if next != self.orientation {
                    self.orientation = next;
                    return SettingChange::ReconnectNeeded;
                }
            }
            "brightness" => {
                if let Ok(parsed) = v.parse::<i32>() {
                    let next = parsed.clamp(0, 100) as u8;
                    if next != self.brightness {
                        self.brightness = next;
                        return SettingChange::BrightnessChanged;
                    }
                }
            }
            "refresh_ms" => {
                let next = match v {
                    "500" => 500,
                    "2000" => 2000,
                    _ => 1000,
                };
                if next != self.refresh_ms {
                    self.refresh_ms = next;
                    return SettingChange::VisualOnly;
                }
            }
            "sleep_on_exit" => {
                let next = parse_bool(v);
                if next != self.sleep_on_exit {
                    self.sleep_on_exit = next;
                    return SettingChange::VisualOnly;
                }
            }
            _ => {}
        }
        SettingChange::None
    }
}

pub fn parse_bool(s: &str) -> bool {
    matches!(
        s.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

#[derive(Clone, Debug, Default)]
pub struct Telemetry {
    pub cpu_temp: Option<f32>,
    pub cpu_load: Option<f32>,
    pub cpu_power: Option<f32>,
    pub gpu_temp: Option<f32>,
    pub gpu_load: Option<f32>,
    pub gpu_power: Option<f32>,
    pub ram_pct: Option<f32>,
    pub ram_used_gb: Option<f32>,
    pub ram_total_gb: Option<f32>,
    pub extras: BTreeMap<String, f32>,
}

impl Telemetry {
    pub fn ingest(&mut self, id: &str, value: f32, unit: &str) -> bool {
        if !value.is_finite() {
            return false;
        }
        let lower = id.to_ascii_lowercase();
        match lower.as_str() {
            "@cpu.temp" => self.cpu_temp = Some(value),
            "@cpu.load" => self.cpu_load = Some(value.clamp(0.0, 100.0)),
            "@cpu.power" => self.cpu_power = Some(value.max(0.0)),
            "@gpu.temp" => self.gpu_temp = Some(value),
            "@gpu.load" => self.gpu_load = Some(value.clamp(0.0, 100.0)),
            "@gpu.power" => self.gpu_power = Some(value.max(0.0)),
            "@ram.pct" | "@ram.load" => self.ram_pct = Some(value.clamp(0.0, 100.0)),
            "@ram.used" => {
                self.ram_used_gb = Some(to_gb(value, unit));
                self.recompute_ram_pct();
            }
            "@ram.total" => {
                self.ram_total_gb = Some(to_gb(value, unit));
                self.recompute_ram_pct();
            }
            _ => {
                if lower.contains("cpu") && lower.contains("temp") && self.cpu_temp.is_none() {
                    self.cpu_temp = Some(value);
                } else if lower.contains("cpu")
                    && (lower.contains("load") || lower.contains("usage"))
                    && self.cpu_load.is_none()
                {
                    self.cpu_load = Some(value.clamp(0.0, 100.0));
                } else if lower.contains("cpu")
                    && lower.contains("power")
                    && self.cpu_power.is_none()
                {
                    self.cpu_power = Some(value.max(0.0));
                } else if (lower.contains("gpu") || lower.contains("nvml"))
                    && lower.contains("temp")
                    && self.gpu_temp.is_none()
                {
                    self.gpu_temp = Some(value);
                } else if (lower.contains("gpu") || lower.contains("nvml"))
                    && (lower.contains("load") || lower.contains("util"))
                    && self.gpu_load.is_none()
                {
                    self.gpu_load = Some(value.clamp(0.0, 100.0));
                } else if (lower.contains("gpu") || lower.contains("nvml"))
                    && lower.contains("power")
                    && self.gpu_power.is_none()
                {
                    self.gpu_power = Some(value.max(0.0));
                } else if (lower.contains("ram") || lower.contains("mem"))
                    && (lower.contains("pct") || unit.eq_ignore_ascii_case("pct") || unit == "%")
                    && self.ram_pct.is_none()
                {
                    self.ram_pct = Some(value.clamp(0.0, 100.0));
                }
            }
        }
        if self.extras.len() < 32 || self.extras.contains_key(id) {
            self.extras.insert(id.to_owned(), value);
        }
        true
    }

    fn recompute_ram_pct(&mut self) {
        if let (Some(used), Some(total)) = (self.ram_used_gb, self.ram_total_gb)
            && total > 0.0
        {
            self.ram_pct = Some(((used / total) * 100.0).clamp(0.0, 100.0));
        }
    }
}

fn to_gb(value: f32, unit: &str) -> f32 {
    match unit.trim().to_ascii_lowercase().as_str() {
        "bytes" | "b" => value / (1024.0 * 1024.0 * 1024.0),
        "kb" | "kib" => value / (1024.0 * 1024.0),
        "mb" | "mib" => value / 1024.0,
        _ => value,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConnectionState {
    Idle,
    Connected,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WorkerCommand {
    TestFrame,
    ClearSleep,
    Reconnect,
    ApplyBrightness,
    ForceFullRedraw,
}

pub struct SharedState {
    pub config: Config,
    pub telemetry: Telemetry,
    pub detected_ports: Vec<String>,
    pub active_port: Option<String>,
    pub status: ConnectionState,
    pub status_detail: String,
    pub frames_sent: u64,
    pub consecutive_disconnects: u32,
    pub pending_commands: Vec<WorkerCommand>,
    pub shutdown: bool,
    pub dirty_view: bool,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            config: Config::default(),
            telemetry: Telemetry::default(),
            detected_ports: Vec::new(),
            active_port: None,
            status: ConnectionState::Idle,
            status_detail: "Disabled".to_owned(),
            frames_sent: 0,
            consecutive_disconnects: 0,
            pending_commands: Vec::new(),
            shutdown: false,
            dirty_view: true,
        }
    }
}

pub struct Shared {
    pub state: Mutex<SharedState>,
    pub wake: Condvar,
}

impl Shared {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(SharedState::default()),
            wake: Condvar::new(),
        })
    }

    pub fn notify(&self) {
        self.wake.notify_all();
    }
}
