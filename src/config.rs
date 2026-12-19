//! Persistent settings + layout: %APPDATA%\Mapulse\config.toml
//! (Linux: ~/.config/mapulse/config.toml)

use crate::layout::Tile;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LhmMode {
    /// never use the driver sensor service
    Off,
    /// use the Mapulse sensor service; set it up (PawnIO + service, one UAC
    /// prompt) the first time it is needed
    #[default]
    #[serde(alias = "Admin")]
    Auto,
}

/// Visual design variation controlling tile chrome, corner geometry, spacing,
/// header framing, gauge styling, and compact strip styling.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum Design {
    /// Balanced dark cards with subtle borders and rounded gauges.
    #[default]
    #[serde(alias = "Classic", alias = "default")]
    Classic,
    /// Clean flat surfaces, hairline header rules, low visual chrome.
    #[serde(alias = "Minimal", alias = "flat")]
    Minimal,
    /// Sharp technical frames, corner ticks, bracketed headers, crisp gauges.
    #[serde(alias = "Hud", alias = "HUD", alias = "terminal")]
    Hud,
    /// Generous rounded corners, airy translucent cards, plush gauges.
    #[serde(alias = "Soft", alias = "pill")]
    Soft,
    /// Tighter padding and gaps with subtle row dividers for maximum telemetry.
    #[serde(alias = "Dense", alias = "compact")]
    Dense,
    /// Solid dark surfaces, strong borders, bold emphasis, zero muddy translucency.
    #[serde(alias = "HighContrast", alias = "high-contrast", alias = "contrast")]
    HighContrast,
}

impl Design {
    pub const ALL: [Design; 6] = [
        Design::Classic,
        Design::Minimal,
        Design::Hud,
        Design::Soft,
        Design::Dense,
        Design::HighContrast,
    ];

    #[allow(dead_code)]
    pub fn id(self) -> &'static str {
        match self {
            Design::Classic => "classic",
            Design::Minimal => "minimal",
            Design::Hud => "hud",
            Design::Soft => "soft",
            Design::Dense => "dense",
            Design::HighContrast => "high_contrast",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Design::Classic => "Classic",
            Design::Minimal => "Minimal",
            Design::Hud => "HUD / Terminal",
            Design::Soft => "Soft / Pill",
            Design::Dense => "Dense / Compact",
            Design::HighContrast => "High Contrast",
        }
    }

    pub fn desc(self) -> &'static str {
        match self {
            Design::Classic => "Balanced dark slate cards, smooth bars, and ring gauges.",
            Design::Minimal => "Borderless matte gallery, value-first layout, hairline bars.",
            Design::Hud => "Obsidian-emerald console, corner reticles, segmented LED bars.",
            Design::Soft => "Midnight indigo widgets, pill headers, thick capsule bars.",
            Design::Dense => "Gunmetal cockpit with inline hero headers and tight rows.",
            Design::HighContrast => {
                "Pure black canvas, 2px crisp borders, vivid yellow-gold accents."
            }
        }
    }

    pub fn from_id(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "classic" | "default" => Some(Design::Classic),
            "minimal" | "flat" => Some(Design::Minimal),
            "hud" | "terminal" => Some(Design::Hud),
            "soft" | "pill" => Some(Design::Soft),
            "dense" | "compact" => Some(Design::Dense),
            "high_contrast" | "high-contrast" | "highcontrast" | "contrast" => {
                Some(Design::HighContrast)
            }
            _ => None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Level {
    #[default]
    Normal,
    OnTop,
    /// pinned under other windows, like a desktop widget
    OnBottom,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct WindowCfg {
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub w: f32,
    pub h: f32,
}

impl Default for WindowCfg {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            w: 760.0,
            h: 500.0,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Appearance {
    /// visual design variation (classic, minimal, hud, soft, dense, high_contrast)
    pub design: Design,
    /// window background alpha 0..1 (0 = fully transparent)
    pub bg_opacity: f32,
    /// tile background alpha 0..1
    pub tile_opacity: f32,
    /// tile border alpha 0..1, independent of the tile background
    pub border_opacity: f32,
    pub borderless: bool,
    pub level: Level,
    pub show_in_taskbar: bool,
    pub click_through: bool,
    pub ui_scale: f32,
    pub grid: f32,
    pub gap: f32,
    pub radius: f32,
    pub tile_titles: bool,
    pub tile_border: bool,
    /// layout grid size in cells; the grid always fills the window, so a cell
    /// is (window width / cols) × (window height / rows). 0 = from the tiles.
    pub grid_cols: i32,
    pub grid_rows: i32,
    /// scale text, rings and icons with the window size
    pub fit_window: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            design: Design::Classic,
            bg_opacity: 0.88,
            tile_opacity: 0.55,
            border_opacity: 16.0 / 255.0,
            borderless: false,
            level: Level::Normal,
            show_in_taskbar: true,
            click_through: false,
            ui_scale: 1.0,
            grid: 24.0,
            gap: 6.0,
            radius: 10.0,
            tile_titles: true,
            tile_border: true,
            grid_cols: 0,
            grid_rows: 0,
            fit_window: true,
        }
    }
}

impl Appearance {
    /// White-border alpha. Off when borders are disabled or pure black is on.
    pub fn border_alpha(&self, pure_black: bool) -> u8 {
        if !self.tile_border || pure_black {
            0
        } else {
            (self.border_opacity.clamp(0.0, 1.0) * 255.0).round() as u8
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Behavior {
    pub refresh_ms: u32,
    /// time window shown in sparkline graphs, seconds (60 / 300 / 900 / 3600)
    pub history_secs: u32,
    /// fan animation frame rate; 0 disables animation
    pub anim_fps: u32,
    /// how long bars/numbers take to glide to a new reading; 0 = jump
    pub smooth_ms: u32,
    pub close_to_tray: bool,
    pub minimize_to_tray: bool,
    pub start_hidden: bool,
    /// global show/hide hotkey, e.g. "Ctrl+Alt+M" (empty = off)
    pub hotkey: String,
    /// ask before removing a tile
    pub confirm_remove: bool,
}

impl Default for Behavior {
    fn default() -> Self {
        Self {
            refresh_ms: 1000,
            history_secs: 60,
            anim_fps: 30,
            smooth_ms: 350,
            close_to_tray: true,
            minimize_to_tray: false,
            start_hidden: false,
            hotkey: "Ctrl+Alt+M".into(),
            confirm_remove: true,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Thresholds {
    pub temp_cool: f32,
    pub temp_warm: f32,
    pub temp_hot: f32,
    pub load_warn: f32,
    pub load_crit: f32,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            temp_cool: 45.0,
            temp_warm: 70.0,
            temp_hot: 85.0,
            load_warn: 70.0,
            load_crit: 90.0,
        }
    }
}

/// OLED burn-in protection: keep static pixels from sitting at the same spot
/// at the same brightness for hours.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Oled {
    pub enabled: bool,
    /// move the whole layout a few pixels along a small orbit
    pub pixel_shift: bool,
    /// orbit radius in pixels
    pub shift_px: f32,
    /// one orbit step every this many seconds
    pub shift_every_s: u32,
    /// dim everything after this many seconds without mouse/keyboard input
    /// over the window (0 = never)
    pub dim_after_s: u32,
    /// brightness while dimmed, 0.1..1
    pub dim_to: f32,
    /// hide tile titles and row labels after this many idle seconds (0 = never)
    pub hide_labels_after_s: u32,
    /// pure black window and tile backgrounds (OLED pixels fully off), no
    /// tile borders
    pub pure_black: bool,
}

impl Default for Oled {
    fn default() -> Self {
        Self {
            enabled: false,
            pixel_shift: true,
            shift_px: 3.0,
            shift_every_s: 60,
            dim_after_s: 120,
            dim_to: 0.45,
            hide_labels_after_s: 300,
            pure_black: true,
        }
    }
}

/// Alert-driven opacity: calm tiles fade into the background, tiles with
/// out-of-range or unstable readings come forward in their status colour.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Alerts {
    pub enabled: bool,
    /// opacity of a calm tile (background and contents), 0..1
    pub calm_opacity: f32,
    /// glowing outline in the status colour
    pub glow: bool,
    /// pulse the outline while critical
    pub pulse: bool,
    /// temperature rising this many °C within ~5 s counts as unstable
    pub temp_rise_c: f32,
    /// fan above this rpm is "high"
    pub fan_rpm_high: f32,
    /// pump below this rpm is "low" (0 = stopped is always critical)
    pub pump_rpm_low: f32,
    /// volume with less free space than this (percent) is "low"
    pub disk_free_pct: f32,
    /// memory use warning, percent
    pub ram_pct: f32,
    /// send native OS notifications when a sensor crosses warning/critical thresholds
    pub notify: bool,
    /// play an alert sound with desktop notifications
    pub notify_sound: bool,
    /// minimum seconds between repeated notifications for the same sensor
    pub notify_cooldown_s: u32,
    /// only notify on critical alerts (skip warnings)
    pub notify_critical_only: bool,
}

impl Default for Alerts {
    fn default() -> Self {
        Self {
            enabled: false,
            calm_opacity: 0.35,
            glow: true,
            pulse: true,
            temp_rise_c: 8.0,
            fan_rpm_high: 2400.0,
            pump_rpm_low: 800.0,
            disk_free_pct: 10.0,
            ram_pct: 85.0,
            notify: false,
            notify_sound: true,
            notify_cooldown_s: 60,
            notify_critical_only: false,
        }
    }
}

/// A named layout (tiles + grid) the user can switch to.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Preset {
    pub name: String,
    pub grid_cols: i32,
    pub grid_rows: i32,
    #[serde(rename = "tile")]
    pub tiles: Vec<Tile>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Sources {
    pub hwinfo: bool,
    pub nvml: bool,
    pub gpu_counters: bool,
    pub lhm: LhmMode,
    /// the user said "no" to the one-time sensor setup prompt; don't ask again
    /// automatically (Settings still has the button)
    pub setup_declined: bool,
}

impl Default for Sources {
    fn default() -> Self {
        Self {
            hwinfo: true,
            nvml: true,
            gpu_counters: true,
            lhm: LhmMode::Auto,
            setup_declined: false,
        }
    }
}

/// What a fan header / cooler channel drives.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum FanRole {
    /// detect from the sensor name (PUMP, CPU_FAN, SYS_FAN, AIO cooler, ...)
    #[default]
    Auto,
    Cpu,
    Case,
    Gpu,
    Pump,
    Radiator,
    Custom,
}

impl FanRole {
    pub const ALL: [FanRole; 7] = [
        FanRole::Auto,
        FanRole::Cpu,
        FanRole::Case,
        FanRole::Gpu,
        FanRole::Pump,
        FanRole::Radiator,
        FanRole::Custom,
    ];
    pub fn label(self) -> &'static str {
        match self {
            FanRole::Auto => "Auto",
            FanRole::Cpu => "CPU fan",
            FanRole::Case => "Case fan",
            FanRole::Gpu => "GPU fan",
            FanRole::Pump => "Pump",
            FanRole::Radiator => "Radiator fan",
            FanRole::Custom => "Custom",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum FanIcon {
    /// pump impeller for pumps, framed fan for radiators, plain fan otherwise
    #[default]
    Auto,
    Fan,
    Pump,
    Radiator,
}

impl FanIcon {
    pub const ALL: [FanIcon; 4] = [
        FanIcon::Auto,
        FanIcon::Fan,
        FanIcon::Pump,
        FanIcon::Radiator,
    ];
    pub fn label(self) -> &'static str {
        match self {
            FanIcon::Auto => "Auto",
            FanIcon::Fan => "Fan",
            FanIcon::Pump => "Pump",
            FanIcon::Radiator => "Radiator",
        }
    }
}

/// User settings for one fan / pump sensor (keyed by sensor id).
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct FanCfg {
    pub id: String,
    /// display name (empty = automatic)
    pub name: String,
    pub role: FanRole,
    pub icon: FanIcon,
    pub hidden: bool,
}

impl FanCfg {
    pub fn is_default(&self) -> bool {
        self.name.is_empty()
            && self.role == FanRole::Auto
            && self.icon == FanIcon::Auto
            && !self.hidden
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Fans {
    /// sensor id shown as "Fan" in the CPU tile (empty = automatic)
    pub cpu_fan: String,
    /// also show the pump (if any) in the CPU tile
    pub pump_in_cpu_tile: bool,
    #[serde(rename = "fan")]
    pub list: Vec<FanCfg>,
}

impl Default for Fans {
    fn default() -> Self {
        Self {
            cpu_fan: String::new(),
            pump_in_cpu_tile: true,
            list: Vec::new(),
        }
    }
}

impl Fans {
    pub fn get(&self, id: &str) -> Option<&FanCfg> {
        self.list.iter().find(|f| f.id == id)
    }
    pub fn entry(&mut self, id: &str) -> &mut FanCfg {
        match self.list.iter().position(|f| f.id == id) {
            Some(i) => &mut self.list[i],
            None => {
                self.list.push(FanCfg {
                    id: id.to_owned(),
                    ..Default::default()
                });
                self.list.last_mut().unwrap()
            }
        }
    }
    /// drop entries that only hold defaults
    pub fn prune(&mut self) {
        self.list.retain(|f| !f.is_default());
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub fahrenheit: bool,
    pub window: WindowCfg,
    pub appearance: Appearance,
    pub behavior: Behavior,
    pub thresholds: Thresholds,
    pub sources: Sources,
    pub fans: Fans,
    /// custom labels for temperature sensors, keyed by sensor id
    #[serde(default, rename = "temp_name")]
    pub temp_names: Vec<TempName>,
    pub oled: Oled,
    pub alerts: Alerts,
    pub tiles: Vec<Tile>,
    #[serde(rename = "preset")]
    pub presets: Vec<Preset>,
    /// id of the active look (see looks.rs); empty = the user's own setup
    pub look: String,
    /// the user's own setup, kept when they switch to a ready-made look
    pub custom: Option<crate::looks::LookCfg>,
    /// position / size of the Settings window
    #[serde(default = "settings_window_default")]
    pub settings_window: WindowCfg,
    /// UPS monitoring (its own profile: source, logging, estimates, alerts)
    pub ups: crate::ups::UpsCfg,
    /// Built-in Audio tile settings (output/input selectors, volume step)
    #[serde(default)]
    pub audio: crate::audio::AudioCfg,
    /// the full-screen stats screen shown when the PC is idle (Linux)
    pub saver: SaverCfg,
    /// Linux-only sensor extras
    pub linux: LinuxCfg,
    /// installed extensions: on / off and their settings
    pub extensions: std::collections::BTreeMap<String, crate::ext::ExtCfg>,
    /// opt-in CSV / JSON Lines sensor logging
    pub logging: LoggingCfg,
    /// ultra-compact single-row taskbar / top-bar strip mode
    pub strip: StripCfg,
    /// automatic preset / strip switching rules (off by default)
    pub auto_preset: AutoPresetCfg,
    /// opt-in local LAN web dashboard (HTTP/1.1 + SSE)
    pub web: WebCfg,
    /// user-defined virtual / formula sensors (`virt/<id>`)
    #[serde(default)]
    pub virtual_sensors: Vec<VirtualSensorCfg>,
}

/// One user-defined virtual / formula sensor computed from live readings.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(default)]
pub struct VirtualSensorCfg {
    /// Sanitized slug (e.g. "total_power"); exposed in `Store` as `virt/<id>`.
    pub id: String,
    /// Display name shown in tiles, graphs, Settings, and web dashboard.
    pub name: String,
    /// Arithmetic / function expression (e.g. "@cpu.power + @gpu.power").
    pub formula: String,
    /// Display unit (e.g. "W", "C", "%", "RPM", "V", or "").
    pub unit: String,
    /// Optional explicit sensor kind override; inferred from `unit` when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for VirtualSensorCfg {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            formula: String::new(),
            unit: String::new(),
            kind: None,
            enabled: true,
        }
    }
}

/// Trigger condition for an automatic preset switching rule.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum AutoTrigger {
    /// Case-insensitive executable name or comma-separated list (e.g. "app.exe, other.exe")
    Process(String),
    /// Another foreground application is running fullscreen
    Fullscreen,
    /// System battery or monitored UPS is discharging
    #[serde(alias = "ups_battery")]
    OnBattery,
}

impl Default for AutoTrigger {
    fn default() -> Self {
        AutoTrigger::Process(String::new())
    }
}

impl AutoTrigger {
    pub fn kind_label(&self) -> &'static str {
        match self {
            AutoTrigger::Process(_) => "Process",
            AutoTrigger::Fullscreen => "Fullscreen app",
            AutoTrigger::OnBattery => "On battery / UPS",
        }
    }
}

fn default_true() -> bool {
    true
}

/// One automatic preset switching rule.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(default)]
pub struct AutoPresetRule {
    pub name: String,
    pub trigger: AutoTrigger,
    /// Target built-in look id, user preset id ("user:<slug>"), or "strip"
    pub preset: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for AutoPresetRule {
    fn default() -> Self {
        Self {
            name: String::new(),
            trigger: AutoTrigger::Process(String::new()),
            preset: "gamer".into(),
            enabled: true,
        }
    }
}

/// Automatic preset switching configuration under `[auto_preset]`.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, Default)]
#[serde(default)]
pub struct AutoPresetCfg {
    pub enabled: bool,
    #[serde(rename = "rule")]
    pub rules: Vec<AutoPresetRule>,
}

pub const STRIP_HEIGHT_MIN: f32 = 24.0;
pub const STRIP_HEIGHT_MAX: f32 = 48.0;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum StripDock {
    /// free-floating draggable pill
    #[default]
    Float,
    /// snapped to the top edge of the primary monitor work area
    Top,
    /// snapped to the bottom edge of the primary monitor work area
    Bottom,
}

impl StripDock {
    pub fn label(self) -> &'static str {
        match self {
            StripDock::Float => "Floating",
            StripDock::Top => "Top edge",
            StripDock::Bottom => "Bottom edge",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum StripMetric {
    CpuTemp,
    CpuLoad,
    CpuPower,
    GpuTemp,
    GpuLoad,
    GpuPower,
    Ram,
    Net,
    Fan,
    Ups,
}

impl StripMetric {
    pub const ALL: [StripMetric; 10] = [
        StripMetric::CpuTemp,
        StripMetric::CpuLoad,
        StripMetric::CpuPower,
        StripMetric::GpuTemp,
        StripMetric::GpuLoad,
        StripMetric::GpuPower,
        StripMetric::Ram,
        StripMetric::Net,
        StripMetric::Fan,
        StripMetric::Ups,
    ];

    pub fn label(self) -> &'static str {
        match self {
            StripMetric::CpuTemp => "CPU temp",
            StripMetric::CpuLoad => "CPU load",
            StripMetric::CpuPower => "CPU power",
            StripMetric::GpuTemp => "GPU temp",
            StripMetric::GpuLoad => "GPU load",
            StripMetric::GpuPower => "GPU power",
            StripMetric::Ram => "RAM",
            StripMetric::Net => "Network",
            StripMetric::Fan => "Fan",
            StripMetric::Ups => "UPS",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct StripCfg {
    pub enabled: bool,
    /// strip height in logical pixels (24..=48)
    pub height: f32,
    pub dock: StripDock,
    pub metrics: Vec<StripMetric>,
    /// saved floating strip position (logical pixels)
    pub x: Option<f32>,
    pub y: Option<f32>,
}

impl Default for StripCfg {
    fn default() -> Self {
        Self {
            enabled: false,
            height: 30.0,
            dock: StripDock::Float,
            metrics: vec![
                StripMetric::CpuTemp,
                StripMetric::CpuLoad,
                StripMetric::GpuTemp,
                StripMetric::GpuLoad,
                StripMetric::Ram,
                StripMetric::Net,
            ],
            x: None,
            y: None,
        }
    }
}

impl StripCfg {
    pub fn clamped_height(&self) -> f32 {
        self.height.clamp(STRIP_HEIGHT_MIN, STRIP_HEIGHT_MAX)
    }

    pub fn has_metric(&self, m: StripMetric) -> bool {
        self.metrics.contains(&m)
    }

    pub fn set_metric(&mut self, m: StripMetric, on: bool) {
        if on {
            if !self.metrics.contains(&m) {
                self.metrics.push(m);
            }
        } else {
            self.metrics.retain(|&x| x != m);
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LogFormat {
    #[default]
    Csv,
    Jsonl,
}

impl LogFormat {
    pub fn label(self) -> &'static str {
        match self {
            LogFormat::Csv => "CSV",
            LogFormat::Jsonl => "JSON Lines",
        }
    }
    pub fn ext(self) -> &'static str {
        match self {
            LogFormat::Csv => "csv",
            LogFormat::Jsonl => "jsonl",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct LoggingCfg {
    pub enabled: bool,
    pub format: LogFormat,
    pub interval_s: u32,
    pub max_mb: u32,
    /// custom output folder (empty = default `<config_dir>/logs`)
    pub dir: String,
}

impl Default for LoggingCfg {
    fn default() -> Self {
        Self {
            enabled: false,
            format: LogFormat::Csv,
            interval_s: 5,
            max_mb: 20,
            dir: String::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(default)]
pub struct WebCfg {
    /// opt-in local HTTP/1.1 + SSE dashboard (off = zero threads, zero sockets)
    pub enabled: bool,
    /// bind address ("127.0.0.1" for local only, "0.0.0.0" for LAN)
    pub bind: String,
    /// listening TCP port (1024..=65535)
    pub port: u16,
    /// SSE push interval in milliseconds (250..=10000)
    pub refresh_ms: u32,
}

impl Default for WebCfg {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: "127.0.0.1".into(),
            port: 9191,
            refresh_ms: 1000,
        }
    }
}

impl WebCfg {
    pub fn normalized_bind(&self) -> &str {
        let b = self.bind.trim();
        if b.is_empty() { "127.0.0.1" } else { b }
    }

    pub fn clamped_port(&self) -> u16 {
        self.port.clamp(1024, 65535)
    }

    pub fn clamped_refresh_ms(&self) -> u32 {
        self.refresh_ms.clamp(250, 10_000)
    }
}

pub fn log_dir(cfg: &LoggingCfg) -> PathBuf {
    let custom = cfg.dir.trim();
    if !custom.is_empty() {
        PathBuf::from(custom)
    } else {
        dir().join("logs")
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct SaverCfg {
    /// seconds without keyboard / mouse input before the stats appear
    pub idle_s: u32,
    /// tiles of the stats screen; empty = the same tiles as the window
    pub tiles: Vec<Tile>,
    /// grid of `tiles` (0 = from the tiles)
    pub grid_cols: i32,
    pub grid_rows: i32,
    /// how often the sensors are read while the stats screen shows, ms
    pub refresh_ms: u32,
    /// `mapulse --screensaver` does nothing while this is off
    pub enabled: bool,
    /// spinning fans and eased values on the stats screen (off = a still
    /// picture redrawn only when new data arrives, the cheapest)
    pub animate: bool,
    /// frame rate of the spinning fan icons on the stats screen while
    /// `animate` is off; 0 = still fans (the default: each fan frame still
    /// lays out the whole dashboard, about 20% of a core at 30 fps on a
    /// 2016 laptop at 2560x1600)
    pub fan_fps: u32,
}

impl Default for SaverCfg {
    fn default() -> Self {
        Self {
            idle_s: 300,
            tiles: Vec::new(),
            grid_cols: 0,
            grid_rows: 0,
            refresh_ms: 2000,
            enabled: true,
            animate: false,
            fan_fps: 0,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct LinuxCfg {
    /// systemd units shown as running / stopped; empty = detect well-known
    /// server units (Samba, SFTPGo, Caddy, nginx, Docker, ...)
    pub services: Vec<String>,
    /// disks whose temperature is read with `sudo -n smartctl` (USB SSDs
    /// have no kernel sensor); each needs a matching sudoers rule
    pub smart: Vec<SmartDisk>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct SmartDisk {
    /// stable device path, e.g. /dev/disk/by-id/usb-...-0:0
    pub dev: String,
    /// shown as "Disk <name>"
    pub name: String,
    /// smartctl -d type ("sat" for USB-SATA bridges)
    #[serde(rename = "type")]
    pub dtype: String,
    /// USB disks are skipped unless this is set. smartctl always sends an
    /// ATA IDENTIFY through the USB bridge, and some bridges (seen with a
    /// Kingston XS1000) drop off the bus when that races normal I/O, which
    /// unmounts the disk. Only for bridges known to be safe.
    pub allow_usb: bool,
}

impl Default for SmartDisk {
    fn default() -> Self {
        Self {
            dev: String::new(),
            name: "disk".into(),
            dtype: "sat".into(),
            allow_usb: false,
        }
    }
}

fn settings_window_default() -> WindowCfg {
    WindowCfg {
        x: None,
        y: None,
        w: 900.0,
        h: 640.0,
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            fahrenheit: false,
            window: WindowCfg::default(),
            appearance: Appearance::default(),
            behavior: Behavior::default(),
            thresholds: Thresholds::default(),
            sources: Sources::default(),
            fans: Fans::default(),
            temp_names: Vec::new(),
            oled: Oled::default(),
            alerts: Alerts::default(),
            tiles: crate::layout::default_tiles(),
            presets: Vec::new(),
            look: String::new(),
            custom: None,
            settings_window: settings_window_default(),
            ups: crate::ups::UpsCfg::default(),
            audio: crate::audio::AudioCfg::default(),
            saver: SaverCfg::default(),
            linux: LinuxCfg::default(),
            extensions: Default::default(),
            logging: LoggingCfg::default(),
            strip: StripCfg::default(),
            auto_preset: AutoPresetCfg::default(),
            web: WebCfg::default(),
            virtual_sensors: Vec::new(),
        }
    }
}

/// A display name for one temperature sensor. An empty name keeps the
/// sensor's own name.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct TempName {
    pub id: String,
    pub name: String,
}

/// Migrate any legacy `Extension("audio")` tiles to the built-in `TileKind::Audio`.
pub fn migrate_audio_tiles(tiles: &mut [Tile]) {
    for t in tiles {
        if t.kind == crate::layout::TileKind::Extension && t.ext.eq_ignore_ascii_case("audio") {
            t.kind = crate::layout::TileKind::Audio;
            t.ext.clear();
        }
    }
}

impl Config {
    /// Name to show for a temperature. Falls back to the sensor's own name.
    pub fn temp_label(&self, id: &str, fallback: &str) -> String {
        self.temp_names
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.name.trim())
            .filter(|n| !n.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| fallback.to_string())
    }

    /// Defaults with the grid sized to the default layout.
    pub fn fresh() -> Self {
        let mut c = Self::default();
        c.sanitize();
        // the default setup is the Dashboard look
        c.look = "dashboard".into();
        c
    }
}

#[cfg(target_os = "linux")]
pub fn dir() -> PathBuf {
    // $XDG_CONFIG_HOME/mapulse, normally ~/.config/mapulse
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("mapulse")
}

#[cfg(not(target_os = "linux"))]
pub fn dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Mapulse")
}

pub fn path() -> PathBuf {
    // MAPULSE_CONFIG=<file>: use another config file (testing, screenshots)
    if let Some(p) = std::env::var_os("MAPULSE_CONFIG") {
        return PathBuf::from(p);
    }
    dir().join("config.toml")
}

impl Config {
    pub fn load() -> Self {
        match std::fs::read_to_string(path()) {
            Ok(s) => match toml::from_str::<Config>(&s) {
                Ok(mut c) => {
                    c.sanitize();
                    c
                }
                Err(_) => {
                    // keep the broken file for the user, start fresh
                    let _ = std::fs::rename(path(), path().with_extension("broken.toml"));
                    Self::fresh()
                }
            },
            Err(_) => Self::fresh(),
        }
    }

    pub fn save(&self) {
        let path = path();
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(s) = toml::to_string_pretty(self) {
            let tmp = path.with_extension("toml.tmp");
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    fn sanitize(&mut self) {
        let b = &mut self.behavior;
        b.refresh_ms = b.refresh_ms.clamp(250, 10_000);
        b.anim_fps = b.anim_fps.min(60);
        b.smooth_ms = b.smooth_ms.min(2000);
        let a = &mut self.appearance;
        a.bg_opacity = a.bg_opacity.clamp(0.0, 1.0);
        a.tile_opacity = a.tile_opacity.clamp(0.0, 1.0);
        a.border_opacity = a.border_opacity.clamp(0.0, 1.0);
        a.ui_scale = a.ui_scale.clamp(0.6, 2.5);
        a.grid = a.grid.clamp(8.0, 64.0);
        a.gap = a.gap.clamp(0.0, 24.0);
        self.fans.prune();
        self.temp_names
            .retain(|t| !t.id.is_empty() && !t.name.trim().is_empty());
        let o = &mut self.oled;
        o.shift_px = o.shift_px.clamp(1.0, 12.0);
        o.shift_every_s = o.shift_every_s.clamp(5, 3600);
        o.dim_to = o.dim_to.clamp(0.1, 1.0);
        let al = &mut self.alerts;
        al.calm_opacity = al.calm_opacity.clamp(0.05, 1.0);
        self.window.w = self.window.w.max(160.0);
        self.window.h = self.window.h.max(100.0);
        self.strip.height = self.strip.clamped_height();
        self.web.bind = self.web.normalized_bind().to_string();
        self.web.port = self.web.clamped_port();
        self.web.refresh_ms = self.web.clamped_refresh_ms();
        let mut used_virt: Vec<String> = Vec::with_capacity(self.virtual_sensors.len());
        for v in &mut self.virtual_sensors {
            let raw = if v.id.trim().is_empty() {
                v.name.as_str()
            } else {
                v.id.as_str()
            };
            let slug = crate::virtual_sensors::unique_slug(raw, &used_virt);
            used_virt.push(slug.clone());
            v.id = slug;
        }
        self.settings_window.w = self.settings_window.w.clamp(560.0, 4000.0);
        self.settings_window.h = self.settings_window.h.clamp(400.0, 3000.0);
        // Seamless migration from the retired extensions/audio crate to built-in Audio tile.
        if let Some(old) = self.extensions.remove("audio") {
            if let Some(v) = old.settings.get("show_output") {
                self.audio.show_output = v == "1" || v.eq_ignore_ascii_case("true");
            }
            if let Some(v) = old.settings.get("show_input") {
                self.audio.show_input = v == "1" || v.eq_ignore_ascii_case("true");
            }
            if let Some(v) = old.settings.get("step")
                && let Ok(parsed) = v.trim_end_matches('%').trim().parse::<u8>()
            {
                self.audio.step = parsed;
            }
        }
        self.audio.step = crate::audio::clamp_step(self.audio.step);
        migrate_audio_tiles(&mut self.tiles);
        for p in &mut self.presets {
            migrate_audio_tiles(&mut p.tiles);
        }
        migrate_audio_tiles(&mut self.saver.tiles);
        if let Some(custom) = &mut self.custom {
            migrate_audio_tiles(&mut custom.tiles);
        }
        for t in &mut self.tiles {
            t.w = t.w.max(2);
            t.h = t.h.max(2);
            t.x = t.x.max(0);
            t.y = t.y.max(0);
            t.opacity = t.opacity.map(|o| o.clamp(0.0, 1.0));
        }
        // layouts from before the proportional grid: the grid is exactly the
        // area the tiles cover, so they fill the window
        let (ex, ey) = crate::layout::extent(&self.tiles);
        let a = &mut self.appearance;
        a.grid_cols = a.grid_cols.max(ex).clamp(4, 120);
        a.grid_rows = a.grid_rows.max(ey).clamp(4, 120);
    }
}

impl Preset {
    pub fn of(name: &str, c: &Config) -> Self {
        Self {
            name: name.to_owned(),
            grid_cols: c.appearance.grid_cols,
            grid_rows: c.appearance.grid_rows,
            tiles: c.tiles.clone(),
        }
    }
    pub fn apply(&self, c: &mut Config) {
        c.tiles = self.tiles.clone();
        let (ex, ey) = crate::layout::extent(&c.tiles);
        c.appearance.grid_cols = self.grid_cols.max(ex).clamp(4, 120);
        c.appearance.grid_rows = self.grid_rows.max(ey).clamp(4, 120);
    }
    /// Layout as TOML text (clipboard export).
    pub fn to_text(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }
    pub fn from_text(s: &str) -> Option<Self> {
        let mut p: Preset = toml::from_str(s).ok()?;
        if p.tiles.is_empty() {
            return None;
        }
        for (i, t) in p.tiles.iter_mut().enumerate() {
            t.id = i as u64 + 1;
            t.w = t.w.max(2);
            t.h = t.h.max(2);
            t.x = t.x.max(0);
            t.y = t.y.max(0);
        }
        Some(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_text_round_trip() {
        let c = Config::fresh();
        let p = Preset::of("x", &c);
        let q = Preset::from_text(&p.to_text()).unwrap();
        assert_eq!(q.tiles.len(), c.tiles.len());
        assert_eq!(q.grid_cols, c.appearance.grid_cols);
        assert!(Preset::from_text("nonsense = [").is_none());
    }

    #[test]
    fn old_config_without_new_sections_loads() {
        let c: Config = toml::from_str("fahrenheit = true").unwrap();
        assert!(!c.oled.enabled && !c.alerts.enabled);
        assert!(!c.strip.enabled);
        assert_eq!(c.strip.height, 30.0);
        assert_eq!(c.strip.dock, StripDock::Float);
        assert_eq!(c.appearance.design, Design::Classic);
        assert_eq!(c.behavior.hotkey, "Ctrl+Alt+M");
    }

    #[test]
    fn design_serde_defaults_and_round_trip() {
        // Legacy [appearance] block without `design` defaults to Classic.
        let legacy: Config = toml::from_str(
            "[appearance]
radius = 12.0
",
        )
        .unwrap();
        assert_eq!(legacy.appearance.design, Design::Classic);

        for d in Design::ALL {
            let mut c = Config::fresh();
            c.appearance.design = d;
            let s = toml::to_string_pretty(&c).unwrap();
            let back: Config = toml::from_str(&s).unwrap();
            assert_eq!(back.appearance.design, d);
            assert_eq!(Design::from_id(d.id()), Some(d));
        }

        assert_eq!(Design::from_id("terminal"), Some(Design::Hud));
        assert_eq!(Design::from_id("high-contrast"), Some(Design::HighContrast));
        assert_eq!(Design::from_id("unknown"), None);
    }

    #[test]
    fn strip_config_partial_serde_and_sanitize() {
        let mut c: Config = toml::from_str(
            r#"
[strip]
enabled = true
height = 99.0
dock = "Bottom"
metrics = ["CpuTemp", "Ram", "Ups"]
"#,
        )
        .unwrap();
        assert!(c.strip.enabled);
        assert_eq!(c.strip.dock, StripDock::Bottom);
        assert_eq!(
            c.strip.metrics,
            vec![StripMetric::CpuTemp, StripMetric::Ram, StripMetric::Ups]
        );
        c.sanitize();
        assert_eq!(c.strip.height, STRIP_HEIGHT_MAX);
        c.strip.set_metric(StripMetric::Net, true);
        assert!(c.strip.has_metric(StripMetric::Net));
        c.strip.set_metric(StripMetric::Ram, false);
        assert!(!c.strip.has_metric(StripMetric::Ram));
    }

    #[test]
    fn auto_preset_serde_defaults_and_round_trip() {
        // Legacy config without [auto_preset] defaults to disabled with no rules.
        let legacy: Config = toml::from_str("fahrenheit = false").unwrap();
        assert!(!legacy.auto_preset.enabled);
        assert!(legacy.auto_preset.rules.is_empty());

        // Full round-trip with all trigger variants.
        let parsed: Config = toml::from_str(
            r#"
[auto_preset]
enabled = true

[[auto_preset.rule]]
name = "3D Work"
preset = "gamer"
[auto_preset.rule.trigger]
kind = "process"
value = "blender.exe, maya.exe"

[[auto_preset.rule]]
name = "Fullscreen"
preset = "strip"
[auto_preset.rule.trigger]
kind = "fullscreen"

[[auto_preset.rule]]
name = "Battery"
preset = "widget"
enabled = false
[auto_preset.rule.trigger]
kind = "ups_battery"
"#,
        )
        .unwrap();
        assert!(parsed.auto_preset.enabled);
        assert_eq!(parsed.auto_preset.rules.len(), 3);
        assert!(parsed.auto_preset.rules[0].enabled);
        assert_eq!(
            parsed.auto_preset.rules[0].trigger,
            AutoTrigger::Process("blender.exe, maya.exe".into())
        );
        assert_eq!(parsed.auto_preset.rules[1].trigger, AutoTrigger::Fullscreen);
        assert_eq!(parsed.auto_preset.rules[1].preset, "strip");
        assert_eq!(parsed.auto_preset.rules[2].trigger, AutoTrigger::OnBattery);
        assert!(!parsed.auto_preset.rules[2].enabled);

        let serialized = toml::to_string_pretty(&parsed).unwrap();
        let back: Config = toml::from_str(&serialized).unwrap();
        assert_eq!(back.auto_preset, parsed.auto_preset);
    }

    #[test]
    fn web_config_defaults_backwards_compat_and_sanitize() {
        // Legacy config without [web] section defaults to disabled localhost:9191.
        let legacy: Config = toml::from_str("fahrenheit = true\n").unwrap();
        assert!(!legacy.web.enabled);
        assert_eq!(legacy.web.bind, "127.0.0.1");
        assert_eq!(legacy.web.port, 9191);
        assert_eq!(legacy.web.refresh_ms, 1000);

        let mut c: Config = toml::from_str(
            r#"
[web]
enabled = true
bind = "  "
port = 80
refresh_ms = 50
"#,
        )
        .unwrap();
        c.sanitize();
        assert!(c.web.enabled);
        assert_eq!(c.web.bind, "127.0.0.1");
        assert_eq!(c.web.port, 1024);
        assert_eq!(c.web.refresh_ms, 250);

        let mut c2: Config = toml::from_str(
            r#"
[web]
enabled = true
bind = "0.0.0.0"
port = 9200
refresh_ms = 99999
"#,
        )
        .unwrap();
        c2.sanitize();
        assert_eq!(c2.web.bind, "0.0.0.0");
        assert_eq!(c2.web.port, 9200);
        assert_eq!(c2.web.refresh_ms, 10_000);
    }

    #[test]
    fn virtual_sensors_config_round_trip_and_backwards_compat() {
        let legacy: Config = toml::from_str("fahrenheit = false\n").unwrap();
        assert!(legacy.virtual_sensors.is_empty());

        let mut c: Config = toml::from_str(
            r#"
[[virtual_sensors]]
id = "Total Power!"
name = "Total System Power"
formula = "@cpu.power + @gpu.power"
unit = "W"

[[virtual_sensors]]
id = "total_power"
name = "Duplicate Slug"
formula = "smooth(@cpu.temp, 10)"
unit = "C"
enabled = false
"#,
        )
        .unwrap();
        c.sanitize();
        assert_eq!(c.virtual_sensors.len(), 2);
        assert_eq!(c.virtual_sensors[0].id, "total_power");
        assert!(c.virtual_sensors[0].enabled);
        assert_eq!(c.virtual_sensors[1].id, "total_power_2");
        assert!(!c.virtual_sensors[1].enabled);

        let serialized = toml::to_string_pretty(&c).unwrap();
        let back: Config = toml::from_str(&serialized).unwrap();
        assert_eq!(back.virtual_sensors, c.virtual_sensors);
    }

    #[test]
    fn audio_tile_config_defaults_and_legacy_migration() {
        let mut legacy: Config = toml::from_str(
            r#"
[[tiles]]
id = 42
kind = "Extension"
ext = "audio"
x = 12
y = 4
w = 10
h = 9

[[tiles]]
id = 43
kind = "Extension"
ext = "openvpn"
x = 0
y = 0
w = 10
h = 8

[extensions.audio]
enabled = true
[extensions.audio.settings]
show_output = "true"
show_input = "true"
step = "10"
"#,
        )
        .unwrap();
        legacy.sanitize();

        assert_eq!(legacy.tiles[0].kind, crate::layout::TileKind::Audio);
        assert!(legacy.tiles[0].ext.is_empty());
        assert_eq!(legacy.tiles[0].x, 12);
        assert_eq!(legacy.tiles[0].y, 4);
        assert_eq!(legacy.tiles[1].kind, crate::layout::TileKind::Extension);
        assert_eq!(legacy.tiles[1].ext, "openvpn");
        assert!(!legacy.extensions.contains_key("audio"));
        assert!(legacy.audio.show_output);
        assert!(legacy.audio.show_input);
        assert_eq!(legacy.audio.step, 10);

        let serialized = toml::to_string_pretty(&legacy).unwrap();
        let mut roundtrip: Config = toml::from_str(&serialized).unwrap();
        roundtrip.sanitize();
        assert_eq!(roundtrip.tiles[0].kind, crate::layout::TileKind::Audio);
        assert_eq!(roundtrip.audio, legacy.audio);

        let mut clamped: Config = toml::from_str(
            "[audio]
step = 99
",
        )
        .unwrap();
        clamped.sanitize();
        assert_eq!(clamped.audio.step, 25);
        assert!(clamped.audio.show_output);
        assert!(!clamped.audio.show_input);
    }
}
