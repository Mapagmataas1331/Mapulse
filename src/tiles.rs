//! Rendering of each tile kind. Pure painting: no egui layout, no allocation-
//! heavy widgets, so a full frame costs a few hundred microseconds.

use crate::config::Config;
use crate::fans;
use crate::layout::{SensorStyle, Tile, TileKind};
use crate::sensors::{History, Kind, Role, Sensor, SourceState, Store};
use crate::theme::{self, *};
use crate::widgets;
use egui::{Align2, Color32, Painter, Pos2, Rect, Vec2, pos2, vec2};
use std::collections::HashMap;

/// Animation + per-tile UI state that survives frames.
#[derive(Default)]
pub struct Anim {
    /// per fan: (blade angle rad, current angular speed rad/s)
    pub fans: HashMap<String, (f32, f32)>,
    pub dt: f32,
    pub fps: u32,
    /// set while painting when something wants to keep moving
    pub animating: bool,
    pub scroll: HashMap<u64, f32>,
    /// per tile: eased alert level (alert opacity mode)
    pub alert: HashMap<u64, f32>,
    /// MAPULSE_DEBUG_SPIN: pretend every fan spins (to measure animation cost)
    pub debug_spin: bool,
}

/// Real fans turn 10–50 times a second, far too fast to draw. The icon turns
/// at the real speed slowed down by this factor, so it stays *proportional*:
/// 600 rpm → 0.33 turns/s, 1200 → 0.67, 1800 → 1, 3000 → 1.67.
pub const FAN_SLOWDOWN: f32 = 30.0;
/// how quickly the icon follows a speed change (spin-up / spin-down), seconds
const FAN_TAU: f32 = 0.6;
/// duty-only fans (no tachometer): treat 100 % as this many rpm
pub const DUTY_TO_RPM: f32 = 20.0;

/// Target angular speed of the icon for a fan at `rpm`, in rad/s. Capped just
/// below the point where a 7-blade icon would appear to spin backwards at the
/// given frame rate (≈ 3500 rpm at 30 fps, ≈ 7000 rpm at 60 fps).
pub fn fan_omega(rpm: f32, fps: u32) -> f32 {
    if rpm < 1.0 || fps == 0 {
        return 0.0;
    }
    let omega = rpm / 60.0 / FAN_SLOWDOWN * std::f32::consts::TAU;
    let cap = fps as f32 * (std::f32::consts::TAU / 7.0) * 0.45;
    omega.min(cap)
}

impl Anim {
    /// Blade angle for a fan. Speed is proportional to RPM and eases toward a
    /// new RPM (smooth spin-up / spin-down); 0 rpm coasts to a stop.
    pub fn fan_angle(&mut self, id: &str, rpm: f32) -> f32 {
        let rpm = if self.debug_spin {
            rpm.max(1200.0)
        } else {
            rpm
        };
        let target = fan_omega(rpm, self.fps);
        let dt = self.dt.clamp(0.0, 0.25);
        let e = match self.fans.get_mut(id) {
            Some(e) => e,
            None => self.fans.entry(id.to_owned()).or_insert((0.0, target)),
        };
        if self.fps == 0 {
            return e.0;
        }
        let k = 1.0 - (-dt / FAN_TAU).exp();
        e.1 += (target - e.1) * k;
        if (e.1 - target).abs() < 0.02 {
            e.1 = target;
        }
        if e.1 > 0.0 {
            e.0 = (e.0 + e.1 * dt) % std::f32::consts::TAU;
            self.animating = true;
        }
        e.0
    }
}

pub struct Ctx<'a> {
    pub cfg: &'a Config,
    pub store: &'a Store,
    pub anim: &'a mut Anim,
    pub logo: Option<egui::TextureId>,
    /// content scale of the tile being painted (set by `paint`): tiles made
    /// bigger than their kind's default size get bigger text and icons
    pub k: f32,
    /// opacity of tile titles and row labels (OLED idle fade), 0..1
    pub labels: f32,
}

struct Row {
    label: String,
    value: String,
    color: Color32,
    /// animated icon: (sensor id, rpm, which icon)
    fan: Option<(String, f32, fans::Icon)>,
}

impl Row {
    fn new(label: &str, value: String, color: Color32) -> Self {
        Self {
            label: label.into(),
            value,
            color,
            fan: None,
        }
    }
}

enum Footer<'a> {
    None,
    Cores(Vec<f32>),
    Spark(&'a History, f32, Color32),
}

struct Big {
    frac: f32,
    number: String,
    unit: String,
    sub: &'static str,
    color: Color32,
}

/// Inner padding of every tile and the height of the title band, shared by
/// all tile kinds so contents line up across tiles.
const PAD_X: f32 = 14.0;
const PAD_Y: f32 = 12.0;
const TITLE_H: f32 = 22.0;
/// Row metrics for label/value rows (CPU, GPU, memory tiles).
const ROW_H: f32 = 24.0;
const ROW_FONT: f32 = 13.0;

/// Paint a tile. Returns a hint shown as tooltip (e.g. why data is missing).
pub fn paint(p: &Painter, rect: Rect, t: &Tile, c: &mut Ctx) -> Option<String> {
    let cfg = c.cfg;
    // size relative to the kind's default size in design cells
    let (dw, dh) = t.kind.default_size();
    let g = cfg.appearance.grid;
    let (rw, rh) = (
        rect.width() / (dw as f32 * g),
        rect.height() / (dh as f32 * g),
    );
    c.k = (rw * rh).sqrt().min(rw.min(rh) * 1.25).clamp(0.85, 1.8);
    let k = c.k;
    let inner = rect.shrink2(vec2(PAD_X * k, PAD_Y * k));
    let (title, right) = title_of(t, c.store);
    let la = c.labels;
    let body = if cfg.appearance.tile_titles && inner.height() > 50.0 {
        if la > 0.01 {
            title_text(p, inner, &title, &right, k, la);
        }
        Rect::from_min_max(pos2(inner.left(), inner.top() + TITLE_H * k), inner.max)
    } else {
        inner
    };
    match t.kind {
        TileKind::Cpu => cpu(p, body, c),
        TileKind::Gpu => gpu(p, body, c),
        TileKind::Memory => memory(p, body, c),
        TileKind::Network => network(p, body, c),
        TileKind::Disk => disk(p, body, c),
        TileKind::Fans => fans(p, body, t, c),
        TileKind::Temps => temps(p, body, t, c),
        TileKind::Sensor => sensor(p, body, t, c),
        TileKind::List => list(p, body, t, c),
        TileKind::Clock => clock(p, body, c),
        TileKind::System => system(p, body, c),
    }
}

fn title_text(p: &Painter, inner: Rect, title: &str, right: &str, k: f32, alpha: f32) {
    widgets::text_fit(
        p,
        inner.left_top(),
        Align2::LEFT_TOP,
        &title.to_uppercase(),
        ui_font(11.0 * k),
        DIM.gamma_multiply(alpha),
        inner.width() * 0.5,
    );
    if !right.is_empty() {
        widgets::text_fit(
            p,
            inner.right_top(),
            Align2::RIGHT_TOP,
            right,
            ui_font(11.0 * k),
            FAINT.gamma_multiply(alpha),
            inner.width() * 0.48,
        );
    }
}

fn title_of(t: &Tile, s: &Store) -> (String, String) {
    let auto = match t.kind {
        TileKind::Sensor => t
            .sensors
            .first()
            .and_then(|k| s.get(k))
            .map(|x| x.name.clone())
            .unwrap_or_else(|| "Sensor".into()),
        k => k.label().to_string(),
    };
    let title = if t.title.is_empty() {
        auto
    } else {
        t.title.clone()
    };
    let right = match t.kind {
        TileKind::Cpu => short_cpu(&s.info.cpu_name),
        TileKind::Gpu => s
            .role(Role::GpuLoad)
            .map(|x| x.group.clone())
            .unwrap_or_else(|| s.info.gpu_name.clone()),
        TileKind::Sensor => t
            .sensors
            .first()
            .and_then(|k| s.get(k))
            .map(|x| x.group.clone())
            .unwrap_or_default(),
        _ => String::new(),
    };
    (
        title,
        right
            .replace("NVIDIA GeForce ", "")
            .replace("AMD Radeon ", "Radeon "),
    )
}

fn short_cpu(n: &str) -> String {
    n.replace("(R)", "")
        .replace("(TM)", "")
        .replace(" CPU", "")
        .replace("Intel Core", "Core")
        .split(" @")
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

// ---------------------------------------------------------------- layout core

fn gauge_layout(
    p: &Painter,
    body: Rect,
    c: &mut Ctx,
    big: Option<Big>,
    rows: &[Row],
    footer: Footer,
) {
    let mut main = body;
    // footer
    let has_footer = !matches!(footer, Footer::None);
    if has_footer && body.height() > 110.0 {
        let fh = (body.height() * 0.2).clamp(16.0, 40.0);
        let fr = Rect::from_min_max(pos2(body.left(), body.bottom() - fh), body.max);
        main.set_bottom(fr.top() - 10.0);
        match footer {
            Footer::Cores(v) => cores(p, fr, &v, c.cfg),
            Footer::Spark(h, max, col) => widgets::sparkline(p, fr, h, max, col),
            Footer::None => {}
        }
    }
    let mut rows_rect = main;
    if let Some(b) = big {
        // Ring left of the rows when the rows still get >= 120px, the pair
        // centred in the tile; otherwise ring on top, rows underneath.
        const GAP: f32 = 14.0;
        let rows_min = if rows.is_empty() { 0.0 } else { 126.0 };
        let d_wide = main
            .height()
            .min(main.width() * 0.44)
            .min(main.width() - rows_min - GAP);
        let wide = !rows.is_empty() && d_wide >= 56.0;
        if wide {
            let d = d_wide;
            let rows_w = (main.width() - d - GAP).min(240.0);
            let x0 = main.left() + (main.width() - (d + GAP + rows_w)) * 0.5;
            let ring_rect =
                Rect::from_center_size(pos2(x0 + d * 0.5, main.center().y), Vec2::splat(d));
            big_ring(p, ring_rect, &b);
            rows_rect = Rect::from_min_max(
                pos2(ring_rect.right() + GAP, main.top()),
                pos2(ring_rect.right() + GAP + rows_w, main.bottom()),
            );
        } else if rows.is_empty() {
            big_ring(
                p,
                Rect::from_center_size(main.center(), Vec2::splat(main.height().min(main.width()))),
                &b,
            );
        } else {
            let d = main
                .width()
                .min(main.height() - rows.len() as f32 * 16.0 - 8.0)
                .max(0.0);
            let ring_rect =
                Rect::from_center_size(pos2(main.center().x, main.top() + d * 0.5), Vec2::splat(d));
            big_ring(p, ring_rect, &b);
            let w = main.width().min(260.0);
            rows_rect = Rect::from_min_max(
                pos2(main.center().x - w * 0.5, ring_rect.bottom() + 8.0),
                pos2(main.center().x + w * 0.5, main.bottom()),
            );
        }
    }
    paint_rows(p, rows_rect, rows, c);
}

fn big_ring(p: &Painter, r: Rect, b: &Big) {
    let rad = r.width() * 0.5 - r.width() * 0.06;
    if rad < 8.0 {
        return;
    }
    let thick = (rad * 0.13).clamp(3.0, 12.0);
    widgets::ring(p, r.center(), rad, thick, b.frac, b.color, TRACK);
    let fs = rad * 0.62;
    let g = p.layout_no_wrap(b.number.clone(), num_font(fs), TEXT);
    let ug = p.layout_no_wrap(b.unit.clone(), num_font(fs * 0.42), DIM);
    let w = g.size().x + ug.size().x + 2.0;
    let x = r.center().x - w * 0.5;
    let y = r.center().y - g.size().y * 0.55;
    p.galley(pos2(x, y), g.clone(), TEXT);
    p.galley(
        pos2(x + g.size().x + 2.0, y + g.size().y - ug.size().y * 1.15),
        ug,
        DIM,
    );
    if rad > 24.0 {
        p.text(
            pos2(r.center().x, r.center().y + rad * 0.62),
            Align2::CENTER_CENTER,
            b.sub,
            ui_font((rad * 0.17).clamp(8.5, 13.0)),
            DIM,
        );
    }
}

/// Shorter label used when the full one would not fit.
fn short_label(l: &str) -> &str {
    match l {
        "Temperature" => "Temp",
        "Available" => "Free",
        "Committed" => "Commit",
        "Hot spot" => "Hotspot",
        "Memory" => "Mem",
        x => x,
    }
}

/// Paint one animated fan/pump/radiator icon.
pub fn fan_icon(p: &Painter, icon: fans::Icon, c: Pos2, r: f32, ang: f32, color: Color32) {
    match icon {
        fans::Icon::Fan => widgets::fan(p, c, r, ang, color, FAINT),
        fans::Icon::Pump => widgets::pump(p, c, r, ang, color, FAINT, DOWN),
        fans::Icon::Radiator => widgets::radiator(p, c, r, ang, color, FAINT),
    }
}

fn paint_rows(p: &Painter, r: Rect, rows: &[Row], c: &mut Ctx) {
    if rows.is_empty() || r.height() < 10.0 || r.width() < 40.0 {
        return;
    }
    // one row height and font for every tile, smaller only when cramped
    let rh = (r.height() / rows.len() as f32).min(ROW_H * c.k);
    let visible = ((r.height() / rh).floor() as usize).clamp(1, rows.len());
    let fs = if rh >= 20.0 * c.k {
        ROW_FONT * c.k
    } else {
        (rh * 0.66).max(9.5)
    };
    let top = r.top() + (r.height() - rh * visible as f32) * 0.5;
    let icon_r = (fs * 0.62).round();
    // icons get their own column so labels stay aligned
    let any_icon = rows.iter().take(visible).any(|x| x.fan.is_some());
    let label_x = r.left() + if any_icon { icon_r * 2.0 + 7.0 } else { 0.0 };
    for (i, row) in rows.iter().take(visible).enumerate() {
        let y = top + rh * (i as f32 + 0.5);
        if let Some((id, rpm, icon)) = &row.fan {
            let ang = c.anim.fan_angle(id, *rpm);
            fan_icon(p, *icon, pos2(r.left() + icon_r, y), icon_r, ang, row.color);
        }
        // value gets up to 60% of the width; shrink the font if needed
        let vmax = (r.right() - label_x) * 0.6;
        let layout_value = |v: &str| {
            let g = p.layout_no_wrap(v.to_owned(), num_font(fs * 1.08), row.color);
            if g.size().x > vmax {
                let f2 = (fs * 1.08 * vmax / g.size().x).max(8.0);
                p.layout_no_wrap(v.to_owned(), num_font(f2), row.color)
            } else {
                g
            }
        };
        let lw = |t: &str| p.layout_no_wrap(t.to_owned(), ui_font(fs), DIM).size().x;
        let mut g = layout_value(&row.value);
        let mut room = (r.right() - g.size().x - label_x - 8.0).max(0.0);
        let mut label = if lw(&row.label) <= room {
            row.label.as_str()
        } else {
            short_label(&row.label)
        };
        if lw(label) > room {
            // still tight: drop the "rpm" unit, the icon already says fan/pump
            if let Some(num) = row.value.strip_suffix(" rpm") {
                g = layout_value(num);
                room = (r.right() - g.size().x - label_x - 8.0).max(0.0);
                if lw(&row.label) <= room {
                    label = &row.label;
                }
            }
        }
        let vr = Align2::RIGHT_CENTER.anchor_size(pos2(r.right(), y), g.size());
        p.galley(vr.min, g, row.color);
        if c.labels > 0.01 {
            widgets::text_fit(
                p,
                pos2(label_x, y),
                Align2::LEFT_CENTER,
                label,
                ui_font(fs),
                DIM.gamma_multiply(c.labels),
                room,
            );
        }
    }
}

fn cores(p: &Painter, r: Rect, v: &[f32], cfg: &Config) {
    if v.is_empty() {
        return;
    }
    let n = v.len() as f32;
    let gap = (r.width() / n * 0.25).clamp(1.0, 4.0);
    let w = (r.width() - gap * (n - 1.0)) / n;
    for (i, l) in v.iter().enumerate() {
        let x = r.left() + i as f32 * (w + gap);
        let br = Rect::from_min_size(pos2(x, r.top()), vec2(w, r.height()));
        widgets::vbar(p, br, l / 100.0, load_color(&cfg.thresholds, *l), TRACK);
    }
}

fn na() -> (String, Color32) {
    ("—".into(), DIM)
}

fn temp_row(c: &Ctx, label: &str, s: Option<&Sensor>) -> Row {
    let (v, col) = s
        .map(|s| {
            (
                fmt_temp(c.cfg, s.value),
                temp_color(&c.cfg.thresholds, s.value),
            )
        })
        .unwrap_or_else(na);
    Row::new(label, v, col)
}

fn missing_temp_hint(s: &Store) -> String {
    let hw = s
        .source("HWiNFO")
        .map(|x| x.state == SourceState::Active)
        .unwrap_or(false);
    if hw {
        return "HWiNFO does not report this sensor".into();
    }
    match s.source("Driver sensors") {
        Some(x) if x.state == SourceState::Off => "Driver sensors are off (Settings → Sensor sources).".into(),
        _ if s.setup_needed.is_some() => {
            "CPU/board temperatures and fans need the one-time sensor setup (PawnIO driver + Mapulse Sensor Service). Settings → Sensor sources → Set up.".into()
        }
        Some(x) if x.state != SourceState::Active => format!("Driver sensors: {}", x.detail),
        _ => "This sensor is not reported by your hardware.".into(),
    }
}

// ---------------------------------------------------------------- kinds

fn cpu(p: &Painter, body: Rect, c: &mut Ctx) -> Option<String> {
    let s = c.store;
    let th = &c.cfg.thresholds;
    let load = s.val(Role::CpuLoad).unwrap_or(0.0);
    let big = Big {
        frac: load / 100.0,
        number: format!("{load:.0}"),
        unit: "%".into(),
        sub: "LOAD",
        color: load_color(th, load),
    };
    let mut rows = vec![temp_row(c, "Temperature", s.role(Role::CpuTemp))];
    if let Some(v) = s.val(Role::CpuClock) {
        rows.push(Row::new("Clock", fmt_clock(v), COOL));
    }
    if let Some(v) = s.val(Role::CpuPower) {
        rows.push(Row::new("Power", format!("{v:.0} W"), ACCENT));
    }
    if let Some(f) = fans::cpu_fan(c.cfg, s) {
        let mut r = Row::new(
            "Fan",
            format!("{:.0} rpm", f.value),
            fan_color(f.value, f.max),
        );
        r.fan = Some((f.id.clone(), f.value, fans::icon(c.cfg, s, f)));
        rows.push(r);
    }
    if c.cfg.fans.pump_in_cpu_tile {
        for pmp in fans::pumps(c.cfg, s)
            .into_iter()
            .filter(|x| !fans::hidden(c.cfg, &x.id))
            .take(1)
        {
            let mut r = Row::new("Pump", pump_value(pmp.value), pump_color(pmp.value));
            r.fan = Some((pmp.id.clone(), pmp.value, fans::icon(c.cfg, s, pmp)));
            rows.push(r);
        }
    }
    let cores_v: Vec<f32> = s
        .fresh()
        .filter(|x| x.id.starts_with("native/cpu/core/"))
        .map(|x| x.value)
        .collect();
    gauge_layout(p, body, c, Some(big), &rows, Footer::Cores(cores_v));
    s.role(Role::CpuTemp)
        .is_none()
        .then(|| missing_temp_hint(s))
}

fn gpu(p: &Painter, body: Rect, c: &mut Ctx) -> Option<String> {
    let s = c.store;
    let th = &c.cfg.thresholds;
    let load = s.val(Role::GpuLoad).unwrap_or(0.0);
    let big = Big {
        frac: load / 100.0,
        number: format!("{load:.0}"),
        unit: "%".into(),
        sub: "LOAD",
        color: load_color(th, load),
    };
    let mut rows = vec![temp_row(c, "Temperature", s.role(Role::GpuTemp))];
    if let Some(h) = s.role(Role::GpuHotspot) {
        rows.push(temp_row(c, "Hot spot", Some(h)));
    }
    if let Some(h) = s.role(Role::GpuMemTemp) {
        rows.push(temp_row(c, "Memory", Some(h)));
    }
    if let Some(u) = s.val(Role::GpuVramUsed) {
        let v = match s.val(Role::GpuVramTotal) {
            Some(t) if t > 0.0 => format!("{:.1}/{:.0} GB", u / 1073741824.0, t / 1073741824.0),
            _ => fmt_bytes(u),
        };
        let frac = s
            .val(Role::GpuVramTotal)
            .map(|t| u / t * 100.0)
            .unwrap_or(0.0);
        rows.push(Row::new("VRAM", v, load_color(th, frac)));
    }
    if let Some(v) = s.val(Role::GpuClock) {
        rows.push(Row::new("Clock", fmt_clock(v), COOL));
    }
    if let Some(v) = s.val(Role::GpuPower) {
        rows.push(Row::new("Power", format!("{v:.0} W"), ACCENT));
    }
    if let Some(f) = s.role(Role::GpuFanRpm) {
        let mut r = Row::new(
            "Fan",
            format!("{:.0} rpm", f.value),
            fan_color(f.value, f.max),
        );
        r.fan = Some((f.id.clone(), f.value, fans::icon(c.cfg, s, f)));
        rows.push(r);
    } else if let Some(f) = s.role(Role::GpuFanPct) {
        let mut r = Row::new("Fan", format!("{:.0}%", f.value), sensor_color(c.cfg, f));
        r.fan = Some((f.id.clone(), f.value * DUTY_TO_RPM, fans::icon(c.cfg, s, f)));
        rows.push(r);
    }
    let foot = match s.role(Role::GpuLoad) {
        Some(x) => Footer::Spark(&x.hist, 100.0, load_color(th, load)),
        None => Footer::None,
    };
    gauge_layout(p, body, c, Some(big), &rows, foot);
    s.role(Role::GpuLoad)
        .is_none()
        .then(|| "No GPU source available".to_string())
}

fn memory(p: &Painter, body: Rect, c: &mut Ctx) -> Option<String> {
    let s = c.store;
    let th = &c.cfg.thresholds;
    let load = s.val(Role::RamLoad).unwrap_or(0.0);
    let big = Big {
        frac: load / 100.0,
        number: format!("{load:.0}"),
        unit: "%".into(),
        sub: "USED",
        color: load_color(th, load),
    };
    let gb = |v: f32| v / 1073741824.0;
    let mut rows = Vec::new();
    if let (Some(u), Some(t)) = (s.val(Role::RamUsed), s.val(Role::RamTotal)) {
        rows.push(Row::new(
            "Used",
            format!("{:.1}/{:.0} GB", gb(u), gb(t)),
            TEXT,
        ));
        rows.push(Row::new("Available", format!("{:.1} GB", gb(t - u)), GOOD));
    }
    if let (Some(u), Some(t)) = (s.val(Role::CommitUsed), s.val(Role::CommitLimit)) {
        rows.push(Row::new(
            "Committed",
            format!("{:.0}/{:.0} GB", gb(u), gb(t)),
            load_color(th, u / t * 100.0),
        ));
    }
    if let (Some(u), Some(t)) = (s.val(Role::GpuVramUsed), s.val(Role::GpuVramTotal)) {
        rows.push(Row::new(
            "VRAM",
            format!("{:.1}/{:.0} GB", gb(u), gb(t)),
            load_color(th, u / t * 100.0),
        ));
    }
    let foot = match s.role(Role::RamLoad) {
        Some(x) => Footer::Spark(&x.hist, 100.0, ACCENT),
        None => Footer::None,
    };
    gauge_layout(p, body, c, Some(big), &rows, foot);
    None
}

#[allow(clippy::too_many_arguments)]
fn dual(
    p: &Painter,
    body: Rect,
    a: Option<&Sensor>,
    b: Option<&Sensor>,
    la: &str,
    lb: &str,
    ca: Color32,
    cb: Color32,
) {
    let top_h = (body.height() * 0.42).clamp(26.0, 64.0).min(body.height());
    let fs = (top_h * 0.5).clamp(12.0, 26.0);
    let half = body.width() * 0.5;
    for (i, (s, l, col)) in [(a, la, ca), (b, lb, cb)].into_iter().enumerate() {
        let x = body.left() + half * i as f32;
        let v = s.map(|s| fmt_rate(s.value)).unwrap_or_else(|| "—".into());
        p.text(
            pos2(x, body.top()),
            Align2::LEFT_TOP,
            l,
            ui_font((fs * 0.5).max(10.0)),
            col,
        );
        widgets::text_fit(
            p,
            pos2(x, body.top() + fs * 0.62),
            Align2::LEFT_TOP,
            &v,
            num_font(fs),
            TEXT,
            half - 6.0,
        );
    }
    let gr = Rect::from_min_max(pos2(body.left(), body.top() + top_h + 4.0), body.max);
    if gr.height() > 12.0 {
        let max = a
            .map(|s| s.hist.max())
            .unwrap_or(0.0)
            .max(b.map(|s| s.hist.max()).unwrap_or(0.0))
            .max(1024.0)
            * 1.15;
        if let Some(s) = a {
            widgets::sparkline(p, gr, &s.hist, max, ca);
        }
        if let Some(s) = b {
            widgets::sparkline(p, gr, &s.hist, max, cb);
        }
    }
}

fn network(p: &Painter, body: Rect, c: &mut Ctx) -> Option<String> {
    let s = c.store;
    dual(
        p,
        body,
        s.role(Role::NetDown),
        s.role(Role::NetUp),
        "↓ DOWN",
        "↑ UP",
        DOWN,
        UP,
    );
    None
}

fn disk(p: &Painter, body: Rect, c: &mut Ctx) -> Option<String> {
    let s = c.store;
    let vols: Vec<(&str, f32, String)> = s
        .fresh()
        .filter(|x| x.id.starts_with("native/vol/") && x.id.ends_with("/load"))
        .map(|x| (x.group.trim_start_matches("Volume "), x.value, x.id.clone()))
        .collect();
    // volumes get a strip at the bottom when there is room
    let mut top = body;
    let row_h = 14.0 * c.k;
    let want = vols.len() as f32 * row_h;
    if body.height() > 120.0 && !vols.is_empty() {
        let vh = want.min(body.height() * 0.45);
        let vr = Rect::from_min_max(pos2(body.left(), body.bottom() - vh), body.max);
        top.set_bottom(vr.top() - 6.0);
        let n = (vh / row_h).floor() as usize;
        for (i, (name, pct, id)) in vols.iter().take(n).enumerate() {
            let y = vr.top() + i as f32 * row_h + row_h * 0.5;
            p.text(
                pos2(vr.left(), y),
                Align2::LEFT_CENTER,
                name,
                ui_font(10.5 * c.k),
                DIM.gamma_multiply(c.labels),
            );
            let total = s
                .get(&id.replace("/load", "/total"))
                .map(|t| t.value)
                .unwrap_or(0.0);
            let tr = p.text(
                pos2(vr.right(), y),
                Align2::RIGHT_CENTER,
                format!("{:.0}% of {}", pct, fmt_bytes(total)),
                ui_font(10.5 * c.k),
                DIM,
            );
            let br = Rect::from_min_max(
                pos2(vr.left() + 22.0, y - 2.5),
                pos2(tr.left() - 8.0, y + 2.5),
            );
            if br.width() > 10.0 {
                widgets::bar(
                    p,
                    br,
                    pct / 100.0,
                    load_color(&c.cfg.thresholds, *pct),
                    TRACK,
                );
            }
        }
    }
    dual(
        p,
        top,
        s.role(Role::DiskRead),
        s.role(Role::DiskWrite),
        "READ",
        "WRITE",
        GOOD,
        WRITE,
    );
    if let Some(a) = s.val(Role::DiskActive) {
        p.text(
            top.right_top(),
            Align2::RIGHT_TOP,
            format!("{a:.0}% busy"),
            ui_font(10.5 * c.k),
            load_color(&c.cfg.thresholds, a),
        );
    }
    None
}

fn fan_list<'a>(cfg: &Config, s: &'a Store, t: &Tile) -> Vec<&'a Sensor> {
    if !t.sensors.is_empty() {
        return t.sensors.iter().filter_map(|k| s.get(k)).collect();
    }
    // every fan that is (or has been) turning, pumps even when stopped (a
    // stopped pump is an alarm), and the GPU fan even when parked at 0 rpm
    let mut v: Vec<&Sensor> = fans::all(s)
        .into_iter()
        .filter(|x| !fans::hidden(cfg, &x.id))
        .collect();
    // pumps first, then CPU, radiator, case, GPU
    let order = |r: crate::config::FanRole| {
        use crate::config::FanRole::*;
        match r {
            Pump => 0,
            Cpu => 1,
            Radiator => 2,
            Gpu => 4,
            _ => 3,
        }
    };
    v.sort_by_key(|x| order(fans::role(cfg, s, x)));
    v
}

fn pump_value(rpm: f32) -> String {
    if rpm < 1.0 {
        "STOPPED".into()
    } else {
        format!("{rpm:.0} rpm")
    }
}

fn fans(p: &Painter, body: Rect, t: &Tile, c: &mut Ctx) -> Option<String> {
    let list = fan_list(c.cfg, c.store, t);
    if list.is_empty() {
        p.text(
            body.center(),
            Align2::CENTER_CENTER,
            "no fan sensors",
            ui_font(12.0),
            FAINT,
        );
        return Some(missing_temp_hint(c.store));
    }
    let n = list.len();
    let aspect = body.width() / body.height().max(1.0);
    let mut cols = ((n as f32 * aspect).sqrt().ceil() as usize).clamp(1, n);
    let mut rows = n.div_ceil(cols);
    while rows > 1 && cols < n && body.height() / rows as f32 > body.width() / cols as f32 * 1.6 {
        cols += 1;
        rows = n.div_ceil(cols);
    }
    let cw = body.width() / cols as f32;
    let ch = body.height() / rows as f32;
    let k = c.k;
    let show_name = ch > 58.0 * k;
    // Too many fans for named icons: a compact list (icon · name · rpm) in
    // columns keeps every name readable.
    if !show_name && body.width() >= 180.0 {
        // add columns while rows are cramped and columns stay >= 86 px wide
        let mut ncols = 1;
        let rows_h = |k: usize| body.height() / (n.div_ceil(k) as f32);
        let col_w = |k: usize| (body.width() - 18.0 * (k - 1) as f32) / (k as f32);
        while ncols < n && rows_h(ncols) < 20.0 && col_w(ncols + 1) >= 86.0 {
            ncols += 1;
        }
        let per_col = n.div_ceil(ncols);
        let rh = (body.height() / per_col as f32).min(ROW_H * c.k);
        if rh >= 13.0 {
            fan_rows(p, body, &list, ncols, per_col, rh, c);
            return None;
        }
    }
    let text_h = if show_name { 31.0 * k } else { 16.0 * k };
    // one icon size for all cells, never huge: fans read as a row of gauges
    let r = ((ch - text_h - 6.0) * 0.5)
        .min(cw * 0.3)
        .clamp(5.0, 30.0 * k);
    let content_h = r * 2.0 + 5.0 * k + text_h;
    // the last row is centred when it is not full
    let last_row_n = n - (rows - 1) * cols;
    for (i, f) in list.iter().enumerate() {
        let (ri, ci) = (i / cols, i % cols);
        let offset = if ri == rows - 1 {
            (cols - last_row_n) as f32 * cw * 0.5
        } else {
            0.0
        };
        let cell = Rect::from_min_size(
            pos2(
                body.left() + offset + ci as f32 * cw,
                body.top() + ri as f32 * ch,
            ),
            vec2(cw, ch),
        );
        let top = cell.center().y - content_h * 0.5;
        let center = pos2(cell.center().x, top + r);
        let icon = fans::icon(c.cfg, c.store, f);
        let is_pump = fans::role(c.cfg, c.store, f) == crate::config::FanRole::Pump;
        let (rpm, label, col) = if f.kind == Kind::Control {
            (
                f.value * DUTY_TO_RPM,
                format!("{:.0}%", f.value),
                sensor_color(c.cfg, f),
            )
        } else if is_pump {
            (
                f.value,
                if f.value < 1.0 {
                    "STOP".into()
                } else {
                    format!("{:.0}", f.value)
                },
                pump_color(f.value),
            )
        } else {
            (
                f.value,
                format!("{:.0}", f.value),
                fan_color(f.value, f.max),
            )
        };
        let ang = c.anim.fan_angle(&f.id, rpm);
        fan_icon(p, icon, center, r, ang, col);
        let ty = center.y + r + 5.0 * k;
        p.text(
            pos2(cell.center().x, ty),
            Align2::CENTER_TOP,
            &label,
            num_font(13.0 * k),
            if is_pump && f.value < 1.0 { CRIT } else { TEXT },
        );
        if show_name {
            let name = fans::name(c.cfg, c.store, f);
            widgets::text_fit(
                p,
                pos2(cell.center().x, ty + 16.0 * k),
                Align2::CENTER_TOP,
                &name,
                ui_font(10.5 * k),
                DIM.gamma_multiply(c.labels),
                cw - 8.0,
            );
        }
    }
    None
}

fn fan_rows(
    p: &Painter,
    body: Rect,
    list: &[&Sensor],
    ncols: usize,
    per_col: usize,
    rh: f32,
    c: &mut Ctx,
) {
    const COL_GAP: f32 = 18.0;
    let col_w = (body.width() - COL_GAP * (ncols - 1) as f32) / ncols as f32;
    let fs = if rh >= 20.0 * c.k {
        ROW_FONT * c.k
    } else {
        (rh * 0.7).max(9.5)
    };
    let icon_r = (rh * 0.36).clamp(5.0, 9.0 * c.k);
    let top = body.top() + (body.height() - rh * per_col as f32) * 0.5;
    for (i, f) in list.iter().enumerate() {
        let (ci, ri) = (i / per_col, i % per_col);
        let x0 = body.left() + ci as f32 * (col_w + COL_GAP);
        let x1 = x0 + col_w;
        let y = top + rh * (ri as f32 + 0.5);
        let is_pump = fans::role(c.cfg, c.store, f) == crate::config::FanRole::Pump;
        let (rpm, value, col) = if f.kind == Kind::Control {
            (
                f.value * DUTY_TO_RPM,
                format!("{:.0}%", f.value),
                sensor_color(c.cfg, f),
            )
        } else if is_pump {
            (
                f.value,
                if f.value < 1.0 {
                    "STOP".into()
                } else {
                    format!("{:.0}", f.value)
                },
                pump_color(f.value),
            )
        } else {
            (
                f.value,
                format!("{:.0}", f.value),
                fan_color(f.value, f.max),
            )
        };
        let ang = c.anim.fan_angle(&f.id, rpm);
        fan_icon(
            p,
            fans::icon(c.cfg, c.store, f),
            pos2(x0 + icon_r, y),
            icon_r,
            ang,
            col,
        );
        let vr = p.text(
            pos2(x1, y),
            Align2::RIGHT_CENTER,
            value,
            num_font(fs * 1.05),
            if is_pump && f.value < 1.0 { CRIT } else { TEXT },
        );
        let lx = x0 + icon_r * 2.0 + 7.0;
        let name = fans::name(c.cfg, c.store, f);
        widgets::text_fit(
            p,
            pos2(lx, y),
            Align2::LEFT_CENTER,
            &name,
            ui_font(fs * 0.95),
            DIM.gamma_multiply(c.labels),
            (vr.left() - lx - 6.0).max(0.0),
        );
    }
}

fn list_rows(p: &Painter, body: Rect, items: &[&Sensor], t: &Tile, c: &mut Ctx, bars: bool) {
    let rh = 19.0 * c.k;
    let col_w = if body.width() > 440.0 {
        body.width() / 2.0
    } else {
        body.width()
    };
    let ncols = (body.width() / col_w).round().max(1.0) as usize;
    let mut per_col = ((body.height() / rh).floor() as usize).max(1);
    if items.len() > per_col * ncols && per_col > 1 {
        // keep a line free for the "1–5 of 11" pager
        per_col = (((body.height() - 13.0) / rh).floor() as usize).max(1);
    }
    let capacity = per_col * ncols;
    let max_scroll = items.len().saturating_sub(capacity);
    let sc = c.anim.scroll.entry(t.id).or_insert(0.0);
    *sc = sc.clamp(0.0, max_scroll as f32);
    let skip = *sc as usize;
    let p = p.with_clip_rect(body);
    for (i, s) in items.iter().skip(skip).take(capacity).enumerate() {
        let col = i / per_col;
        let row = i % per_col;
        let x0 = body.left() + col as f32 * col_w;
        let x1 = x0 + col_w - if col + 1 < ncols { 14.0 } else { 0.0 };
        let y = body.top() + row as f32 * rh + rh * 0.5;
        let color = sensor_color(c.cfg, s);
        let vr = p.text(
            pos2(x1, y),
            Align2::RIGHT_CENTER,
            fmt_value(c.cfg, s),
            num_font(14.0 * c.k),
            color,
        );
        let label_w = if bars {
            (x1 - x0) * 0.5
        } else {
            vr.left() - x0 - 6.0
        };
        let name = if s.name.len() < 14 && !s.group.is_empty() && !bars {
            format!("{} · {}", short_group(&s.group), s.name)
        } else {
            s.name.clone()
        };
        widgets::text_fit(
            &p,
            pos2(x0, y),
            Align2::LEFT_CENTER,
            &name,
            ui_font(12.0 * c.k),
            DIM.gamma_multiply(c.labels),
            label_w.max(0.0),
        );
        if bars {
            let br = Rect::from_min_max(
                pos2(x0 + label_w + 4.0, y - 2.0),
                pos2(vr.left() - 8.0, y + 2.0),
            );
            if br.width() > 8.0 {
                let frac = match s.kind {
                    Kind::Temperature => (s.value / 100.0).clamp(0.0, 1.0),
                    Kind::Load | Kind::Control => s.value / 100.0,
                    _ => s.value / s.max.max(1e-6),
                };
                widgets::bar(&p, br, frac, color, TRACK);
            }
        }
    }
    if max_scroll > 0 {
        let txt = format!(
            "{}–{} of {}",
            skip + 1,
            (skip + capacity).min(items.len()),
            items.len()
        );
        p.text(
            body.right_bottom() + vec2(0.0, 2.0),
            Align2::RIGHT_BOTTOM,
            txt,
            ui_font(9.5),
            FAINT,
        );
    }
}

fn short_group(g: &str) -> String {
    let g = g
        .replace("NVIDIA GeForce ", "")
        .replace("(R)", "")
        .replace("(TM)", "");
    g.chars().take(18).collect()
}

fn temps(p: &Painter, body: Rect, t: &Tile, c: &mut Ctx) -> Option<String> {
    let s = c.store;
    let items: Vec<&Sensor> = if t.sensors.is_empty() {
        // key temperatures first, then the rest; skip LHM's "distance to TjMax"
        // helpers which are not temperatures anyone wants to read
        let key: Vec<&str> = [Role::CpuTemp, Role::GpuTemp, Role::GpuHotspot, Role::MbTemp]
            .iter()
            .filter_map(|r| s.role(*r).map(|x| x.id.as_str()))
            .collect();
        let mut v: Vec<&Sensor> = s
            .fresh()
            .filter(|x| {
                x.kind == Kind::Temperature
                    && x.target > -50.0
                    && x.target < 150.0
                    && x.target != 0.0
                    && !x.name.contains("Distance to TjMax")
            })
            .collect();
        v.sort_by_key(|x| key.iter().position(|k| *k == x.id).unwrap_or(usize::MAX));
        v
    } else {
        t.sensors.iter().filter_map(|k| s.get(k)).collect()
    };
    if items.is_empty() {
        p.text(
            body.center(),
            Align2::CENTER_CENTER,
            "no temperature sensors",
            ui_font(12.0),
            FAINT,
        );
        return Some(missing_temp_hint(s));
    }
    list_rows(p, body, &items, t, c, true);
    s.role(Role::CpuTemp)
        .is_none()
        .then(|| missing_temp_hint(s))
}

fn list(p: &Painter, body: Rect, t: &Tile, c: &mut Ctx) -> Option<String> {
    let items: Vec<&Sensor> = t.sensors.iter().filter_map(|k| c.store.get(k)).collect();
    if items.is_empty() {
        p.text(
            body.center(),
            Align2::CENTER_CENTER,
            "edit this tile to pick sensors",
            ui_font(12.0),
            FAINT,
        );
        return None;
    }
    list_rows(p, body, &items, t, c, false);
    None
}

fn sensor(p: &Painter, body: Rect, t: &Tile, c: &mut Ctx) -> Option<String> {
    let Some(s) = t.sensors.first().and_then(|k| c.store.get(k)) else {
        p.text(
            body.center(),
            Align2::CENTER_CENTER,
            "edit this tile to pick a sensor",
            ui_font(12.0),
            FAINT,
        );
        return None;
    };
    let color = sensor_color(c.cfg, s);
    let style = match t.style {
        SensorStyle::Auto => match s.kind {
            Kind::Load | Kind::Control => SensorStyle::Ring,
            Kind::Fan => SensorStyle::Number,
            _ => SensorStyle::Graph,
        },
        x => x,
    };
    let (num, unit) = theme::split_value(c.cfg, s);
    match style {
        SensorStyle::Ring => {
            let frac = match s.kind {
                Kind::Temperature => s.value / 100.0,
                Kind::Load | Kind::Control => s.value / 100.0,
                _ => s.value / s.max.max(1e-6),
            };
            let sub = match s.kind {
                Kind::Temperature => "TEMP",
                Kind::Load => "LOAD",
                Kind::Fan => "RPM",
                _ => "",
            };
            let b = Big {
                frac,
                number: num,
                unit,
                sub,
                color,
            };
            gauge_layout(p, body, c, Some(b), &[], Footer::None);
        }
        SensorStyle::Number | SensorStyle::Graph => {
            let mut x = body.left();
            let fs = (body.height()
                * if style == SensorStyle::Graph {
                    0.38
                } else {
                    0.55
                })
            .clamp(14.0, 64.0);
            if s.kind == Kind::Fan || s.kind == Kind::Control {
                let r = fs * 0.5;
                let rpm = if s.kind == Kind::Control {
                    s.value * DUTY_TO_RPM
                } else {
                    s.value
                };
                let ang = c.anim.fan_angle(&s.id, rpm);
                fan_icon(
                    p,
                    fans::icon(c.cfg, c.store, s),
                    pos2(x + r, body.top() + fs * 0.55),
                    r,
                    ang,
                    color,
                );
                x += r * 2.0 + 8.0;
            }
            let g = p.layout_no_wrap(num, num_font(fs), color);
            let w = g.size().x;
            p.galley(pos2(x, body.top()), g, color);
            p.text(
                pos2(x + w + 3.0, body.top() + fs * 0.9),
                Align2::LEFT_BOTTOM,
                unit,
                num_font(fs * 0.4),
                DIM,
            );
            if style == SensorStyle::Graph {
                let gr = Rect::from_min_max(pos2(body.left(), body.top() + fs * 1.15), body.max);
                if gr.height() > 10.0 {
                    let max = match s.kind {
                        Kind::Load | Kind::Control => 100.0,
                        Kind::Temperature => s.max.max(60.0) * 1.1,
                        _ => 0.0,
                    };
                    widgets::sparkline(p, gr, &s.hist, max, color);
                }
            } else if body.height() > fs * 1.6 {
                let t2 = format!(
                    "min {}  ·  max {}",
                    fmt_minmax(c.cfg, s, s.min),
                    fmt_minmax(c.cfg, s, s.max)
                );
                p.text(
                    pos2(body.left(), body.bottom()),
                    Align2::LEFT_BOTTOM,
                    t2,
                    ui_font(10.5),
                    FAINT,
                );
            }
        }
        SensorStyle::Auto => {}
    }
    Some(format!(
        "min {}  ·  max {}\n(right-click → Reset min / max)",
        fmt_minmax(c.cfg, s, s.min),
        fmt_minmax(c.cfg, s, s.max)
    ))
}

fn fmt_minmax(cfg: &Config, s: &Sensor, v: f32) -> String {
    let mut x = s.clone();
    x.value = v;
    fmt_value(cfg, &x)
}

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn clock(p: &Painter, body: Rect, c: &mut Ctx) -> Option<String> {
    let t = crate::win::local_time();
    let fs = (body.height() * 0.5)
        .min(body.width() * 0.3)
        .clamp(14.0, 96.0);
    let center = pos2(body.center().x, body.top() + body.height() * 0.42);
    p.text(
        center,
        Align2::CENTER_CENTER,
        format!("{:02}:{:02}", t.hour, t.minute),
        num_font(fs),
        TEXT,
    );
    let date = format!(
        "{}, {} {} {}",
        DAYS[(t.weekday % 7) as usize],
        t.day,
        MONTHS[((t.month + 11) % 12) as usize],
        t.year
    );
    p.text(
        pos2(center.x, center.y + fs * 0.62),
        Align2::CENTER_TOP,
        date,
        ui_font((fs * 0.22).clamp(10.0, 16.0)),
        DIM,
    );
    if let Some(u) = c.store.val(Role::Uptime)
        && body.height() > fs * 1.6
    {
        p.text(
            pos2(center.x, body.bottom()),
            Align2::CENTER_BOTTOM,
            format!("up {}", fmt_duration(u)),
            ui_font(10.5),
            FAINT,
        );
    }
    None
}

fn system(p: &Painter, body: Rect, c: &mut Ctx) -> Option<String> {
    let s = c.store;
    let i = &s.info;
    let mut lines: Vec<(&str, String, Color32)> = vec![
        ("Host", i.host.clone(), TEXT),
        ("OS", i.os.clone(), TEXT),
        ("CPU", short_cpu(&i.cpu_name), TEXT),
        ("GPU", i.gpu_name.clone(), TEXT),
    ];
    if let Some(u) = s.val(Role::Uptime) {
        lines.push(("Uptime", fmt_duration(u), TEXT));
    }
    if let (Some(pr), Some(th)) = (s.val(Role::Processes), s.val(Role::Threads)) {
        lines.push(("Tasks", format!("{pr:.0} proc · {th:.0} threads"), TEXT));
    }
    let mut src = String::new();
    for x in &s.sources {
        if x.state == SourceState::Active {
            if !src.is_empty() {
                src.push_str(", ");
            }
            src.push_str(x.name);
        }
    }
    lines.push(("Sources", src, GOOD));
    let mut left = body.left();
    if let Some(tex) = c.logo {
        let sz = (body.height() * 0.5).clamp(16.0, 56.0);
        if body.width() > 260.0 {
            let r = Rect::from_min_size(pos2(body.left(), body.top() + 2.0), Vec2::splat(sz));
            p.image(
                tex,
                r,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
            left += sz + 12.0;
        }
    }
    let rh = (body.height() / lines.len() as f32).clamp(12.0, 20.0);
    let fs = (rh * 0.68).clamp(9.5, 13.0);
    let r = Rect::from_min_max(pos2(left, body.top()), body.max);
    for (n, (k, v, col)) in lines.iter().enumerate() {
        let y = r.top() + rh * (n as f32 + 0.5);
        if y > r.bottom() {
            break;
        }
        p.text(
            pos2(r.left(), y),
            Align2::LEFT_CENTER,
            *k,
            ui_font(fs),
            DIM.gamma_multiply(c.labels),
        );
        widgets::text_fit(
            p,
            pos2(r.left() + 58.0, y),
            Align2::LEFT_CENTER,
            v,
            ui_font(fs),
            *col,
            r.width() - 58.0,
        );
    }
    let detail: Vec<String> = s
        .sources
        .iter()
        .map(|x| format!("{}: {:?} — {}", x.name, x.state, x.detail))
        .collect();
    Some(detail.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simulate `secs` of 30 fps frames and return how many turns the icon made.
    fn turns(rpm: f32, secs: f32) -> f32 {
        let mut a = Anim {
            fps: 30,
            dt: 1.0 / 30.0,
            ..Default::default()
        };
        let mut total = 0.0;
        let mut last = a.fan_angle("f", rpm);
        for _ in 0..(secs * 30.0) as usize {
            let ang = a.fan_angle("f", rpm);
            total += (ang - last).rem_euclid(std::f32::consts::TAU);
            last = ang;
        }
        total / std::f32::consts::TAU
    }

    #[test]
    fn fan_speed_is_proportional_to_rpm() {
        assert_eq!(turns(0.0, 2.0), 0.0);
        let t600 = turns(600.0, 6.0) / 6.0;
        let t1200 = turns(1200.0, 6.0) / 6.0;
        let t1800 = turns(1800.0, 6.0) / 6.0;
        assert!((t600 - 600.0 / 60.0 / FAN_SLOWDOWN).abs() < 0.01, "{t600}");
        assert!((t1200 / t600 - 2.0).abs() < 0.02, "{t1200} {t600}");
        assert!((t1800 / t600 - 3.0).abs() < 0.03, "{t1800} {t600}");
    }

    #[test]
    fn fan_speed_eases() {
        let mut a = Anim {
            fps: 30,
            dt: 1.0 / 30.0,
            ..Default::default()
        };
        a.fan_angle("f", 600.0);
        a.fan_angle("f", 1800.0);
        let w = a.fans["f"].1;
        assert!(w > fan_omega(600.0, 30) && w < fan_omega(1800.0, 30));
        for _ in 0..150 {
            a.fan_angle("f", 1800.0);
        }
        assert_eq!(a.fans["f"].1, fan_omega(1800.0, 30));
    }
}
