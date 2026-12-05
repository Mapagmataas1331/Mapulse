//! Ready-made "looks": complete setups (layout, window style, modes, update
//! rates) a user can switch between with one click. Whatever the user had
//! before switching is kept as "Custom".

use crate::config::{Alerts, Appearance, Config, Level, Oled};
use crate::layout::{self, Tile, TileKind::*};
use serde::{Deserialize, Serialize};

/// Everything a look decides. Also the snapshot type for "Custom" and undo.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct LookCfg {
    pub w: f32,
    pub h: f32,
    pub refresh_ms: u32,
    pub anim_fps: u32,
    pub smooth_ms: u32,
    pub appearance: Appearance,
    pub oled: Oled,
    pub alerts: Alerts,
    #[serde(rename = "tile")]
    pub tiles: Vec<Tile>,
}

pub struct Look {
    pub id: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
    pub cfg: LookCfg,
}

impl LookCfg {
    pub fn capture(c: &Config) -> Self {
        Self {
            w: c.window.w,
            h: c.window.h,
            refresh_ms: c.behavior.refresh_ms,
            anim_fps: c.behavior.anim_fps,
            smooth_ms: c.behavior.smooth_ms,
            appearance: c.appearance.clone(),
            oled: c.oled.clone(),
            alerts: c.alerts.clone(),
            tiles: c.tiles.clone(),
        }
    }

    /// Apply to `c`, keeping what is personal rather than a matter of style:
    /// UI scale, click-through, taskbar entry, alert thresholds, fans,
    /// sensor sources, hotkey. The window size is applied by the caller.
    pub fn apply(&self, c: &mut Config) {
        let keep = c.appearance.clone();
        c.appearance = self.appearance.clone();
        c.appearance.ui_scale = keep.ui_scale;
        c.appearance.click_through = keep.click_through;
        c.appearance.show_in_taskbar = keep.show_in_taskbar;
        let (ex, ey) = layout::extent(&self.tiles);
        c.appearance.grid_cols = c.appearance.grid_cols.max(ex).clamp(4, 120);
        c.appearance.grid_rows = c.appearance.grid_rows.max(ey).clamp(4, 120);
        c.behavior.refresh_ms = self.refresh_ms;
        c.behavior.anim_fps = self.anim_fps;
        c.behavior.smooth_ms = self.smooth_ms;
        c.oled = self.oled.clone();
        let a = &mut c.alerts;
        a.enabled = self.alerts.enabled;
        a.calm_opacity = self.alerts.calm_opacity;
        a.glow = self.alerts.glow;
        a.pulse = self.alerts.pulse;
        c.tiles = self.tiles.clone();
    }

    /// Whether `c` is exactly this look (ignoring the window size, which the
    /// user may adjust freely).
    pub fn matches(&self, c: &Config) -> bool {
        let mut x = c.clone();
        self.apply(&mut x);
        x.appearance == c.appearance
            && x.behavior == c.behavior
            && x.oled == c.oled
            && x.alerts == c.alerts
            && x.tiles == c.tiles
    }
}

fn tiles(v: &[(crate::layout::TileKind, i32, i32, i32, i32)]) -> Vec<Tile> {
    v.iter()
        .enumerate()
        .map(|(i, &(k, x, y, w, h))| Tile::new(i as u64 + 1, k, x, y, w, h))
        .collect()
}

fn base(tiles: Vec<Tile>, w: f32, h: f32) -> LookCfg {
    let (cols, rows) = layout::extent(&tiles);
    LookCfg {
        w,
        h,
        refresh_ms: 1000,
        anim_fps: 30,
        smooth_ms: 350,
        appearance: Appearance {
            grid_cols: cols,
            grid_rows: rows,
            ..Appearance::default()
        },
        oled: Oled::default(),
        alerts: Alerts::default(),
        tiles,
    }
}

pub fn all() -> Vec<Look> {
    let mut v = Vec::new();

    let c = base(layout::default_tiles(), 760.0, 500.0);
    v.push(Look {
        id: "dashboard",
        name: "Dashboard",
        desc: "Everything at a glance in a normal window.",
        cfg: c,
    });

    let mut c = base(
        tiles(&[
            (Cpu, 0, 0, 10, 7),
            (Gpu, 10, 0, 10, 7),
            (Memory, 20, 0, 10, 7),
        ]),
        780.0,
        220.0,
    );
    let a = &mut c.appearance;
    a.borderless = true;
    a.bg_opacity = 0.0;
    a.tile_opacity = 0.3;
    a.tile_border = false;
    a.tile_titles = false;
    a.radius = 14.0;
    a.gap = 8.0;
    c.refresh_ms = 2000;
    c.anim_fps = 20;
    c.smooth_ms = 600;
    v.push(Look {
        id: "widget",
        name: "Minimal widget",
        desc: "A small see-through strip: load and temps only, updates every 2 s.",
        cfg: c,
    });

    let mut c = base(
        tiles(&[
            (Cpu, 0, 0, 10, 7),
            (Gpu, 0, 7, 10, 7),
            (Memory, 0, 14, 10, 6),
        ]),
        300.0,
        600.0,
    );
    let a = &mut c.appearance;
    a.borderless = true;
    a.level = Level::OnTop;
    a.bg_opacity = 0.0;
    a.tile_opacity = 0.62;
    a.gap = 6.0;
    c.alerts.enabled = true;
    c.alerts.calm_opacity = 0.45;
    v.push(Look {
        id: "gamer",
        name: "Gamer overlay",
        desc: "Narrow, always on top, calm tiles fade; problems light up.",
        cfg: c,
    });

    let mut c = base(layout::default_tiles(), 1000.0, 640.0);
    let a = &mut c.appearance;
    a.borderless = true;
    a.level = Level::OnBottom;
    a.bg_opacity = 1.0;
    a.tile_opacity = 0.0;
    a.tile_border = false;
    c.oled.enabled = true;
    c.alerts.enabled = true;
    c.alerts.calm_opacity = 0.6;
    c.alerts.pulse = false;
    c.anim_fps = 20;
    v.push(Look {
        id: "oled",
        name: "OLED desktop",
        desc: "Pinned to the desktop, pure black, pixel shift and idle dimming.",
        cfg: c,
    });

    let mut c = base(
        tiles(&[
            (Fans, 0, 0, 14, 9),
            (Temps, 14, 0, 12, 9),
            (Cpu, 0, 9, 13, 8),
            (Gpu, 13, 9, 13, 8),
        ]),
        820.0,
        540.0,
    );
    let a = &mut c.appearance;
    a.borderless = true;
    a.bg_opacity = 0.85;
    a.tile_opacity = 0.5;
    a.radius = 12.0;
    c.alerts.enabled = true;
    c.alerts.calm_opacity = 0.55;
    v.push(Look {
        id: "cooling",
        name: "Fans & cooling",
        desc: "Big fan and temperature tiles; fans, pumps and heat raise alerts.",
        cfg: c,
    });

    let mut c = base(
        tiles(&[
            (CpuDetail, 0, 0, 12, 7),
            (GpuDetail, 12, 0, 12, 7),
            (Memory, 0, 7, 10, 6),
            (Power, 10, 7, 14, 6),
        ]),
        620.0,
        400.0,
    );
    let a = &mut c.appearance;
    a.borderless = true;
    a.bg_opacity = 0.94;
    a.tile_opacity = 0.6;
    a.radius = 10.0;
    a.gap = 6.0;
    c.smooth_ms = 250;
    c.alerts.enabled = true;
    c.alerts.calm_opacity = 0.8;
    v.push(Look {
        id: "overclocker",
        name: "Overclocker",
        desc: "Compact and dense: clocks, Vcore, power vs limit, GPU limiters, RAM speed, total power.",
        cfg: c,
    });

    let mut c = base(
        tiles(&[
            (Ups, 0, 0, 16, 11),
            (Power, 16, 0, 8, 6),
            (Clock, 16, 6, 8, 5),
        ]),
        640.0,
        400.0,
    );
    let a = &mut c.appearance;
    a.borderless = true;
    a.bg_opacity = 0.9;
    a.tile_opacity = 0.55;
    a.radius = 14.0;
    a.gap = 8.0;
    c.refresh_ms = 2000;
    c.anim_fps = 15;
    c.alerts.enabled = true;
    c.alerts.calm_opacity = 0.7;
    v.push(Look {
        id: "ups",
        name: "UPS",
        desc: "Mains, load, battery and UPS temperature, next to the PC's own power draw. Alerts on power loss.",
        cfg: c,
    });
    v
}

pub fn find(id: &str) -> Option<Look> {
    all().into_iter().find(|l| l.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_apply_and_match() {
        let looks = all();
        assert_eq!(looks.len(), 7);
        let mut c = Config::fresh();
        c.appearance.ui_scale = 1.3;
        for l in &looks {
            l.cfg.apply(&mut c);
            assert!(l.cfg.matches(&c), "{}", l.id);
            assert_eq!(c.appearance.ui_scale, 1.3, "personal scale kept");
            for o in &looks {
                if o.id != l.id {
                    assert!(!o.cfg.matches(&c), "{} vs {}", l.id, o.id);
                }
            }
        }
    }

    #[test]
    fn fresh_config_is_dashboard_and_custom_round_trips() {
        let mut c = Config::fresh();
        assert_eq!(c.look, "dashboard");
        assert!(find("dashboard").unwrap().cfg.matches(&c));
        c.custom = Some(LookCfg::capture(&c));
        let s = toml::to_string_pretty(&c).unwrap();
        let back: Config = toml::from_str(&s).unwrap();
        assert_eq!(back.custom, c.custom);
    }
}
