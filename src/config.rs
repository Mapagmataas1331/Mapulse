//! Persistent settings + layout: %APPDATA%\Mapulse\config.toml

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
        Self { x: None, y: None, w: 760.0, h: 500.0 }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Appearance {
    /// window background alpha 0..1 (0 = fully transparent)
    pub bg_opacity: f32,
    /// tile background alpha 0..1
    pub tile_opacity: f32,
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
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            bg_opacity: 0.88,
            tile_opacity: 0.55,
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
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Behavior {
    pub refresh_ms: u32,
    /// fan animation frame rate; 0 disables animation
    pub anim_fps: u32,
    /// how long bars/numbers take to glide to a new reading; 0 = jump
    pub smooth_ms: u32,
    pub close_to_tray: bool,
    pub minimize_to_tray: bool,
    pub start_hidden: bool,
}

impl Default for Behavior {
    fn default() -> Self {
        Self { refresh_ms: 1000, anim_fps: 30, smooth_ms: 350, close_to_tray: true, minimize_to_tray: false, start_hidden: false }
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
        Self { temp_cool: 45.0, temp_warm: 70.0, temp_hot: 85.0, load_warn: 70.0, load_crit: 90.0 }
    }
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
        Self { hwinfo: true, nvml: true, gpu_counters: true, lhm: LhmMode::Auto, setup_declined: false }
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
    pub tiles: Vec<Tile>,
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
            tiles: crate::layout::default_tiles(),
        }
    }
}

pub fn dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("Mapulse")
}

pub fn path() -> PathBuf {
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
                    let _ = std::fs::rename(path(), dir().join("config.broken.toml"));
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        let _ = std::fs::create_dir_all(dir());
        if let Ok(s) = toml::to_string_pretty(self) {
            let tmp = dir().join("config.toml.tmp");
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(&tmp, path());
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
        a.ui_scale = a.ui_scale.clamp(0.6, 2.5);
        a.grid = a.grid.clamp(8.0, 64.0);
        a.gap = a.gap.clamp(0.0, 24.0);
        self.window.w = self.window.w.max(160.0);
        self.window.h = self.window.h.max(100.0);
        for t in &mut self.tiles {
            t.w = t.w.max(2);
            t.h = t.h.max(2);
            t.x = t.x.max(0);
            t.y = t.y.max(0);
        }
    }
}
