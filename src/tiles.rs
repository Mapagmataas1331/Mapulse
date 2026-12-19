//! Rendering of each tile kind. Pure painting: no egui layout, no allocation-
//! heavy widgets, so a full frame costs a few hundred microseconds.

use crate::config::Config;
use crate::fans;
use crate::layout::{ProcSort, SensorStyle, Tile, TileKind};
use crate::sensors::{History, Kind, Role, Sensor, SourceState, Store};
use crate::theme::{self, *};
use crate::widgets;
use egui::{Align2, Color32, Painter, Pos2, Rect, Vec2, pos2, vec2};
use std::collections::HashMap;

pub mod audio;
mod oc;
mod ups;

/// Animation + per-tile UI state that survives frames.
#[derive(Default)]
pub struct Anim {
    /// per fan: (blade angle rad, current angular speed rad/s)
    pub fans: HashMap<String, (f32, f32)>,
    pub dt: f32,
    pub fps: u32,
    /// set while painting when something wants to keep moving
    pub animating: bool,
    /// frame rate the spinning fans need this frame (0 = none spinning).
    /// Slow fans need far fewer frames for the same smoothness: each frame
    /// turns the icon by about FAN_STEP_DEG, capped at the animation fps.
    pub fan_fps: f32,
    pub scroll: HashMap<u64, f32>,
    /// per tile: eased alert level (alert opacity mode)
    pub alert: HashMap<u64, f32>,
    /// MAPULSE_DEBUG_SPIN: pretend every fan spins (to measure animation cost)
    pub debug_spin: bool,
    /// Power tile: (store tick of the last sample, history of the total)
    pub power: (u64, History),
}

/// Real fans turn 10–50 times a second, far too fast to draw. The icon turns
/// at the real speed slowed down by this factor, so it stays *proportional*:
/// 600 rpm → 0.33 turns/s, 1200 → 0.67, 1800 → 1, 3000 → 1.67.
pub const FAN_SLOWDOWN: f32 = 30.0;
/// how quickly the icon follows a speed change (spin-up / spin-down), seconds
const FAN_TAU: f32 = 0.6;
/// target blade travel per frame, degrees (7-blade icon: 51° between blades)
const FAN_STEP_DEG: f32 = 7.0;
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
            let need = (e.1.to_degrees() / FAN_STEP_DEG).clamp(8.0, self.fps.max(1) as f32);
            self.fan_fps = self.fan_fps.max(need);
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
    /// true only when the pointer is over this tile (avoids tooltip allocations during normal painting)
    pub hovered: bool,
    /// active visual design variation tokens (Copy, zero per-frame allocations)
    pub design: DesignTokens,
    /// latest Top Processes snapshot (Some only while a Processes tile is visible)
    pub procs: Option<&'a crate::procs::ProcSnap>,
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
    let d = c.design;
    let inner = rect.shrink2(vec2(PAD_X * d.pad_x_scale * k, PAD_Y * d.pad_y_scale * k));
    let (title, right) = title_of(t, c.store, c.cfg, c.procs);
    let la = c.labels;
    let title_h = TITLE_H * d.title_h_scale * k;
    let body = if cfg.appearance.tile_titles && inner.height() > 44.0 {
        if la > 0.01 {
            title_text(p, inner, title_h, &title, &right, k, la, &d);
        }
        Rect::from_min_max(pos2(inner.left(), inner.top() + title_h), inner.max)
    } else {
        inner
    };
    let hint = match t.kind {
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
        TileKind::CpuDetail => oc::cpu_detail(p, body, c),
        TileKind::GpuDetail => oc::gpu_detail(p, body, c),
        TileKind::Power => oc::power(p, body, c),
        TileKind::Ups => ups::ups(p, body, c),
        TileKind::Processes => processes(p, body, t, c),
        TileKind::Audio => audio::audio(p, body, t, c),
        TileKind::Extension => crate::ext::paint(p, body, t, c),
    };
    if hint.is_some() || !c.hovered {
        hint
    } else {
        session_tip(c.cfg, c.store, t)
    }
}

fn session_tip(cfg: &Config, st: &Store, t: &Tile) -> Option<String> {
    let mut lines = Vec::new();
    let mut add = |label: &str, s: Option<&Sensor>| {
        if let Some(s) = s {
            lines.push(format!(
                "{label}: {} / {} / {}",
                crate::app::settings::fmt_at(cfg, s, s.min),
                crate::app::settings::fmt_at(cfg, s, s.avg()),
                crate::app::settings::fmt_at(cfg, s, s.max),
            ));
        }
    };
    match t.kind {
        TileKind::Cpu | TileKind::CpuDetail => {
            add("Load", st.role(Role::CpuLoad));
            add("Temp", st.role(Role::CpuTemp));
            add("Power", st.role(Role::CpuPower));
            add("Clock", st.role(Role::CpuClock));
        }
        TileKind::Gpu | TileKind::GpuDetail => {
            add("Load", st.role(Role::GpuLoad));
            add("Temp", st.role(Role::GpuTemp));
            add("Hotspot", st.role(Role::GpuHotspot));
            add("Power", st.role(Role::GpuPower));
        }
        TileKind::Memory => {
            add("RAM", st.role(Role::RamLoad));
            add("Used", st.role(Role::RamUsed));
        }
        TileKind::Network => {
            add("Down", st.role(Role::NetDown));
            add("Up", st.role(Role::NetUp));
        }
        TileKind::Disk => {
            add("Read", st.role(Role::DiskRead));
            add("Write", st.role(Role::DiskWrite));
            add("Active", st.role(Role::DiskActive));
        }
        TileKind::Sensor => {
            if let Some(s) = t.sensors.first().and_then(|k| st.get(k)) {
                add(&s.name, Some(s));
            }
        }
        _ => return None,
    }
    if lines.is_empty() {
        return None;
    }
    Some(format!("Session min / avg / max\n{}", lines.join("\n")))
}

#[allow(clippy::too_many_arguments)]
fn title_text(
    p: &Painter,
    inner: Rect,
    title_h: f32,
    title: &str,
    right: &str,
    k: f32,
    alpha: f32,
    d: &DesignTokens,
) {
    let up = title.to_uppercase();
    match d.header_style {
        HeaderStyle::Standard => {
            let font = ui_font(11.0 * k);
            widgets::text_fit(
                p,
                inner.left_top(),
                Align2::LEFT_TOP,
                &up,
                font.clone(),
                d.title_color.gamma_multiply(alpha),
                (inner.width() * 0.54).max(20.0),
            );
            if !right.is_empty() {
                widgets::text_fit(
                    p,
                    inner.right_top(),
                    Align2::RIGHT_TOP,
                    right,
                    font,
                    d.faint.gamma_multiply(alpha),
                    inner.width() * 0.44,
                );
            }
        }
        HeaderStyle::ValueFirst => {
            let font = ui_font(10.0 * k);
            widgets::text_fit(
                p,
                inner.left_top(),
                Align2::LEFT_TOP,
                &up,
                font.clone(),
                d.title_color.gamma_multiply(alpha * 0.85),
                (inner.width() * 0.56).max(20.0),
            );
            if !right.is_empty() {
                widgets::text_fit(
                    p,
                    inner.right_top(),
                    Align2::RIGHT_TOP,
                    right,
                    font,
                    d.faint.gamma_multiply(alpha),
                    inner.width() * 0.42,
                );
            }
            let y = inner.top() + title_h - 4.0 * k;
            p.line_segment(
                [pos2(inner.left(), y), pos2(inner.right(), y)],
                egui::Stroke::new(
                    1.0,
                    Color32::from_rgba_unmultiplied(
                        d.accent.r(),
                        d.accent.g(),
                        d.accent.b(),
                        (24.0 * alpha).round() as u8,
                    ),
                ),
            );
        }
        HeaderStyle::BracketedMono => {
            let font = num_font(11.0 * k);
            let mut x = inner.left();
            let pip = Rect::from_min_size(pos2(x, inner.top() + 2.0 * k), vec2(3.0, 9.0 * k));
            p.rect_filled(pip, 0, d.accent.gamma_multiply(alpha));
            x += 7.0;
            let bracketed = format!("[{up}]");
            widgets::text_fit(
                p,
                pos2(x, inner.top()),
                Align2::LEFT_TOP,
                &bracketed,
                font.clone(),
                d.title_color.gamma_multiply(alpha),
                (inner.width() * 0.56 - (x - inner.left())).max(20.0),
            );
            if !right.is_empty() {
                widgets::text_fit(
                    p,
                    inner.right_top(),
                    Align2::RIGHT_TOP,
                    right,
                    font,
                    d.accent_alt.gamma_multiply(alpha * 0.8),
                    inner.width() * 0.42,
                );
            }
            // Dashed scan rule underneath
            let y = inner.top() + title_h - 4.0 * k;
            let col = Color32::from_rgba_unmultiplied(
                d.accent.r(),
                d.accent.g(),
                d.accent.b(),
                (70.0 * alpha).round() as u8,
            );
            let st = egui::Stroke::new(1.0, col);
            let mut dx = inner.left();
            while dx < inner.right() {
                let x2 = (dx + 6.0).min(inner.right());
                p.line_segment([pos2(dx, y), pos2(x2, y)], st);
                dx += 10.0;
            }
        }
        HeaderStyle::PillBadge => {
            let font = ui_font(10.5 * k);
            let g = p.layout_no_wrap(up, font.clone(), d.title_color);
            let max_w = (inner.width() * 0.58).max(28.0);
            let pill_w = (g.size().x + 14.0 * k).min(max_w);
            let pill_h = (g.size().y + 5.0 * k).min(title_h - 3.0 * k).max(14.0);
            let pill = Rect::from_min_size(inner.left_top(), vec2(pill_w, pill_h));
            let rad = (pill_h * 0.5).round() as u8;
            p.rect_filled(
                pill,
                rad,
                Color32::from_rgba_unmultiplied(
                    d.accent.r(),
                    d.accent.g(),
                    d.accent.b(),
                    (40.0 * alpha).round() as u8,
                ),
            );
            p.rect_stroke(
                pill,
                rad,
                egui::Stroke::new(
                    1.0,
                    Color32::from_rgba_unmultiplied(
                        d.accent.r(),
                        d.accent.g(),
                        d.accent.b(),
                        (95.0 * alpha).round() as u8,
                    ),
                ),
                egui::StrokeKind::Inside,
            );
            widgets::text_fit(
                p,
                pos2(pill.left() + 7.0 * k, pill.center().y),
                Align2::LEFT_CENTER,
                &title.to_uppercase(),
                font.clone(),
                d.title_color.gamma_multiply(alpha),
                (pill_w - 12.0 * k).max(10.0),
            );
            if !right.is_empty() {
                widgets::text_fit(
                    p,
                    pos2(inner.right(), pill.center().y),
                    Align2::RIGHT_CENTER,
                    right,
                    font,
                    d.dim.gamma_multiply(alpha * 0.85),
                    (inner.width() - pill_w - 8.0).max(10.0),
                );
            }
        }
        HeaderStyle::InlineWithHero => {
            let font = ui_font(10.5 * k);
            let mut x = inner.left();
            let pip = Rect::from_min_size(pos2(x, inner.top() + 1.5 * k), vec2(2.5, 9.0 * k));
            p.rect_filled(pip, 1, d.accent.gamma_multiply(alpha));
            x += 6.0;
            widgets::text_fit(
                p,
                pos2(x, inner.top()),
                Align2::LEFT_TOP,
                &up,
                font.clone(),
                d.title_color.gamma_multiply(alpha),
                (inner.width() * 0.52 - (x - inner.left())).max(20.0),
            );
            if !right.is_empty() {
                widgets::text_fit(
                    p,
                    inner.right_top(),
                    Align2::RIGHT_TOP,
                    right,
                    font,
                    d.dim.gamma_multiply(alpha),
                    inner.width() * 0.44,
                );
            }
            let y = inner.top() + title_h - 3.0 * k;
            p.line_segment(
                [pos2(inner.left(), y), pos2(inner.right(), y)],
                egui::Stroke::new(
                    1.0,
                    Color32::from_rgba_unmultiplied(
                        d.border_tint.r(),
                        d.border_tint.g(),
                        d.border_tint.b(),
                        (150.0 * alpha).round() as u8,
                    ),
                ),
            );
        }
        HeaderStyle::BoldBar => {
            let font = ui_font(11.5 * k);
            let mut x = inner.left();
            let bar = Rect::from_min_size(pos2(x, inner.top() + 1.0), vec2(4.0, 11.0 * k));
            p.rect_filled(bar, 0, d.accent.gamma_multiply(alpha));
            x += 8.0;
            widgets::text_fit(
                p,
                pos2(x, inner.top()),
                Align2::LEFT_TOP,
                &up,
                font.clone(),
                d.title_color.gamma_multiply(alpha),
                (inner.width() * 0.54 - (x - inner.left())).max(20.0),
            );
            if !right.is_empty() {
                widgets::text_fit(
                    p,
                    inner.right_top(),
                    Align2::RIGHT_TOP,
                    right,
                    font,
                    d.dim.gamma_multiply(alpha),
                    inner.width() * 0.44,
                );
            }
            let y = inner.top() + title_h - 3.5 * k;
            p.line_segment(
                [pos2(inner.left(), y), pos2(inner.right(), y)],
                egui::Stroke::new(2.0, d.accent.gamma_multiply(alpha * 0.85)),
            );
        }
    }
}

fn title_of(
    t: &Tile,
    s: &Store,
    cfg: &Config,
    procs: Option<&crate::procs::ProcSnap>,
) -> (String, String) {
    let auto = match t.kind {
        TileKind::Sensor => t
            .sensors
            .first()
            .and_then(|k| s.get(k))
            .map(|x| {
                if x.kind == Kind::Temperature {
                    cfg.temp_label(&x.id, &x.name)
                } else {
                    x.name.clone()
                }
            })
            .unwrap_or_else(|| "Sensor".into()),
        TileKind::Extension => crate::ext::title(&t.ext),
        k => k.label().to_string(),
    };
    let title = if t.title.is_empty() {
        auto
    } else {
        t.title.clone()
    };
    let right = match t.kind {
        TileKind::Cpu | TileKind::CpuDetail => short_cpu(&s.info.cpu_name),
        TileKind::Gpu | TileKind::GpuDetail => s
            .role(Role::GpuLoad)
            .map(|x| x.group.clone())
            .unwrap_or_else(|| s.info.gpu_name.clone()),
        TileKind::Sensor => t
            .sensors
            .first()
            .and_then(|k| s.get(k))
            .map(|x| x.group.clone())
            .unwrap_or_default(),
        TileKind::Ups => crate::ups::snap()
            .map(|u| u.info.model.clone())
            .unwrap_or_default(),
        TileKind::Processes => procs.map(|ps| ps.total_text.clone()).unwrap_or_default(),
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
        let fh = (body.height() * 0.22).clamp(16.0, 44.0);
        let fr = Rect::from_min_max(pos2(body.left(), body.bottom() - fh), body.max);
        main.set_bottom(fr.top() - 8.0);
        match footer {
            Footer::Cores(v) => cores(p, fr, &v, c.cfg, &c.design),
            Footer::Spark(h, max, col) => widgets::sparkline_for(p, fr, h, max, col, &c.design),
            Footer::None => {}
        }
    }
    let mut rows_rect = main;
    if let Some(b) = big {
        match c.design.header_style {
            // Minimal: editorial value-first hero (large readout top-left + hairline bar)
            HeaderStyle::ValueFirst => {
                let hero_h = if rows.is_empty() {
                    main.height()
                } else {
                    (main.height() * 0.42).clamp(38.0 * c.k, 68.0 * c.k)
                };
                let wide = !rows.is_empty() && main.width() > 230.0 && main.height() < 120.0;
                let hero_r = if wide {
                    let hw = (main.width() * 0.42).clamp(90.0, 150.0);
                    rows_rect =
                        Rect::from_min_max(pos2(main.left() + hw + 14.0, main.top()), main.max);
                    Rect::from_min_size(main.min, vec2(hw, main.height()))
                } else {
                    rows_rect =
                        Rect::from_min_max(pos2(main.left(), main.top() + hero_h + 6.0), main.max);
                    Rect::from_min_size(main.min, vec2(main.width(), hero_h))
                };
                let fs = (hero_r.height() * 0.62 * c.design.num_scale).clamp(18.0, 44.0);
                let g = p.layout_no_wrap(b.number.clone(), num_font(fs), c.design.text);
                let ug = p.layout_no_wrap(b.unit.clone(), num_font(fs * 0.42), c.design.accent);
                let (_, nr) = widgets::ink_overhang(&g);
                let (ul, _) = widgets::ink_overhang(&ug);
                let x = hero_r.left();
                let y = hero_r.top();
                p.galley(pos2(x, y), g.clone(), c.design.text);
                let ux = x + g.size().x + 3.0 + nr + ul;
                p.galley(
                    pos2(ux, y + g.size().y - ug.size().y * 1.15),
                    ug,
                    c.design.accent,
                );
                if !b.sub.is_empty() && hero_r.width() > 70.0 {
                    widgets::text(
                        p,
                        pos2(hero_r.right(), y + g.size().y * 0.55),
                        Align2::RIGHT_CENTER,
                        b.sub,
                        ui_font(10.0 * c.k),
                        c.design.dim,
                    );
                }
                let bar_y = (y + g.size().y + 4.0).min(hero_r.bottom() - 3.0);
                let bar_r =
                    Rect::from_min_size(pos2(hero_r.left(), bar_y), vec2(hero_r.width(), 3.0));
                widgets::bar_for(p, bar_r, b.frac, b.color, &c.design);
            }
            // Dense: inline cockpit hero strip reclaiming vertical space for rows + graph
            HeaderStyle::InlineWithHero => {
                let strip_h = (28.0 * c.k).min(main.height() * 0.45).max(20.0);
                let strip = Rect::from_min_size(main.min, vec2(main.width(), strip_h));
                let fs = (strip_h * 0.78 * c.design.num_scale).clamp(14.0, 26.0);
                let g = p.layout_no_wrap(b.number.clone(), num_font(fs), b.color);
                let ug = p.layout_no_wrap(b.unit.clone(), num_font(fs * 0.55), c.design.dim);
                let (_, nr) = widgets::ink_overhang(&g);
                let (ul, _) = widgets::ink_overhang(&ug);
                let cy = strip.center().y;
                p.galley(
                    pos2(strip.left(), cy - g.size().y * 0.52),
                    g.clone(),
                    b.color,
                );
                let ux = strip.left() + g.size().x + 2.0 + nr + ul;
                p.galley(pos2(ux, cy - ug.size().y * 0.42), ug.clone(), c.design.dim);
                let mut bar_left = ux + ug.size().x + 10.0;
                if !b.sub.is_empty() && strip.width() > 140.0 {
                    let sr = widgets::text(
                        p,
                        pos2(bar_left, cy),
                        Align2::LEFT_CENTER,
                        b.sub,
                        ui_font(10.0 * c.k),
                        c.design.faint,
                    );
                    bar_left = sr.right() + 8.0;
                }
                if strip.right() - bar_left > 24.0 {
                    let bar_r =
                        Rect::from_min_max(pos2(bar_left, cy - 3.0), pos2(strip.right(), cy + 3.0));
                    widgets::bar_for(p, bar_r, b.frac, b.color, &c.design);
                }
                p.line_segment(
                    [
                        pos2(strip.left(), strip.bottom() + 2.0),
                        pos2(strip.right(), strip.bottom() + 2.0),
                    ],
                    egui::Stroke::new(1.0, Color32::from_white_alpha(24)),
                );
                rows_rect = Rect::from_min_max(pos2(main.left(), strip.bottom() + 5.0), main.max);
            }
            // Soft: plush centered ring hero on top when tall enough
            HeaderStyle::PillBadge if !rows.is_empty() && main.height() >= 118.0 => {
                let rows_need_h = (rows.len() as f32 * ROW_H * c.design.row_h_scale * c.k)
                    .min(main.height() * 0.46);
                let d = (main.height() - rows_need_h - 8.0)
                    .min(main.width() * 0.62)
                    .clamp(42.0, 128.0 * c.k);
                let ring_rect = Rect::from_center_size(
                    pos2(main.center().x, main.top() + d * 0.5),
                    Vec2::splat(d),
                );
                big_ring(p, ring_rect, &b, &c.design);
                let w = main.width().min(280.0);
                rows_rect = Rect::from_min_max(
                    pos2(main.center().x - w * 0.5, ring_rect.bottom() + 8.0),
                    pos2(main.center().x + w * 0.5, main.bottom()),
                );
            }
            // Classic, HUD, HighContrast, and short Soft: balanced ring + rows
            _ => {
                const GAP: f32 = 12.0;
                let fs = ROW_FONT * c.k;
                let full = rows_need(p, rows, fs, false);
                let short = rows_need(p, rows, fs, true);
                let fits = |need: f32| main.width() - need - GAP >= 64.0f32.min(main.height());
                let rows_min = if rows.is_empty() {
                    0.0
                } else if fits(full) {
                    full
                } else {
                    short.min(full)
                };
                let d_wide = main
                    .height()
                    .min(main.width() * 0.4)
                    .min(main.width() - rows_min - GAP)
                    .min(130.0 * c.k);
                let wide = !rows.is_empty() && d_wide >= 40.0;
                if wide {
                    let d = d_wide;
                    let rows_w = (main.width() - d - GAP).min(rows_min + 16.0 * c.k);
                    let x0 = main.left() + (main.width() - (d + GAP + rows_w)) * 0.5;
                    let ring_rect =
                        Rect::from_center_size(pos2(x0 + d * 0.5, main.center().y), Vec2::splat(d));
                    big_ring(p, ring_rect, &b, &c.design);
                    rows_rect = Rect::from_min_max(
                        pos2(ring_rect.right() + GAP, main.top()),
                        pos2(ring_rect.right() + GAP + rows_w, main.bottom()),
                    );
                } else if rows.is_empty() {
                    big_ring(
                        p,
                        Rect::from_center_size(
                            main.center(),
                            Vec2::splat(main.height().min(main.width())),
                        ),
                        &b,
                        &c.design,
                    );
                } else {
                    let d = main
                        .width()
                        .min(main.height() - rows.len() as f32 * 16.0 - 8.0)
                        .max(0.0);
                    let ring_rect = Rect::from_center_size(
                        pos2(main.center().x, main.top() + d * 0.5),
                        Vec2::splat(d),
                    );
                    big_ring(p, ring_rect, &b, &c.design);
                    let w = main.width().min(260.0);
                    rows_rect = Rect::from_min_max(
                        pos2(main.center().x - w * 0.5, ring_rect.bottom() + 8.0),
                        pos2(main.center().x + w * 0.5, main.bottom()),
                    );
                }
            }
        }
    }
    paint_rows(p, rows_rect, rows, c);
}

fn big_ring(p: &Painter, r: Rect, b: &Big, d: &DesignTokens) {
    let rad = r.width() * 0.5 - r.width() * 0.06;
    if rad < 8.0 {
        return;
    }
    let thick = (rad * 0.13 * d.ring_thick_scale).clamp(2.5, 14.0);
    widgets::ring_for(p, r.center(), rad, thick, b.frac, b.color, d);
    let fs = rad * 0.62 * d.num_scale;
    let g = p.layout_no_wrap(b.number.clone(), num_font(fs), d.text);
    let ug = p.layout_no_wrap(b.unit.clone(), num_font(fs * 0.42), d.dim);
    let (nl, nr) = widgets::ink_overhang(&g);
    let (ul, ur) = widgets::ink_overhang(&ug);
    let gap = 3.0 + nr + ul;
    let vis = nl + g.size().x + gap + ug.size().x + ur;
    let x = r.center().x - vis * 0.5 + nl;
    let y = r.center().y - g.size().y * 0.55;
    p.galley(pos2(x, y), g.clone(), d.text);
    p.galley(
        pos2(x + g.size().x + gap, y + g.size().y - ug.size().y * 1.15),
        ug,
        d.dim,
    );
    if rad > 24.0 {
        widgets::text(
            p,
            pos2(r.center().x, r.center().y + rad * 0.62),
            Align2::CENTER_CENTER,
            b.sub,
            ui_font((rad * 0.17).clamp(8.5, 13.0)),
            d.dim,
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
    fan_icon_for(
        p,
        icon,
        c,
        r,
        ang,
        color,
        &theme::design_tokens(crate::config::Design::Classic, false),
    );
}

fn fan_icon_for(
    p: &Painter,
    icon: fans::Icon,
    c: Pos2,
    r: f32,
    ang: f32,
    color: Color32,
    d: &DesignTokens,
) {
    match icon {
        fans::Icon::Fan => widgets::fan(p, c, r, ang, color, d.faint),
        fans::Icon::Pump => widgets::pump(p, c, r, ang, color, d.faint, d.down),
        fans::Icon::Radiator => widgets::radiator(p, c, r, ang, color, d.faint),
    }
}

/// Width a row block needs at font size `fs`: longest label (+ fan icon)
/// plus gap plus longest value.
fn rows_need(p: &Painter, rows: &[Row], fs: f32, short: bool) -> f32 {
    let icon_w = (fs * 0.62).round() * 2.0 + 5.0;
    let mut lab: f32 = 0.0;
    let mut val: f32 = 0.0;
    for row in rows {
        let l = if short {
            short_label(&row.label)
        } else {
            row.label.as_str()
        };
        let w = p.layout_no_wrap(l.to_owned(), ui_font(fs), DIM).size().x
            + if row.fan.is_some() { icon_w } else { 0.0 };
        lab = lab.max(w);
        val = val.max(reading_width(p, &row.value, fs * 1.08));
    }
    (lab + 12.0 + val).ceil()
}

/// Width of a value with its digits widened to '8', including the gap that
/// keeps the unit off the number.
fn reading_width(p: &Painter, value: &str, fs: f32) -> f32 {
    let widened = widest_digits(value);
    let (n, u) = widgets::split_reading(&widened);
    let font = num_font(fs);
    let nw = p.layout_no_wrap(n.to_owned(), font.clone(), DIM).size().x;
    if u.is_empty() {
        nw
    } else {
        nw + widgets::reading_gap(font.size) + p.layout_no_wrap(u.to_owned(), font, DIM).size().x
    }
}

/// `s` with every ASCII digit replaced by '8' (the widest digit) - for
/// measuring a value's space independent of its current digits.
fn widest_digits(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_digit() { '8' } else { c })
        .collect()
}

fn paint_rows(p: &Painter, r: Rect, rows: &[Row], c: &mut Ctx) {
    if rows.is_empty() || r.height() < 10.0 || r.width() < 40.0 {
        return;
    }
    // one row height and font for every tile, smaller only when cramped
    let d = c.design;
    let rh = (r.height() / rows.len() as f32).min(ROW_H * d.row_h_scale * c.k);
    let visible = ((r.height() / rh).floor() as usize).clamp(1, rows.len());
    let fs = if rh >= 20.0 * c.k {
        ROW_FONT * c.k
    } else {
        (rh * 0.66).max(9.5)
    };
    let top = r.top() + (r.height() - rh * visible as f32) * 0.5;
    // Everything stays fully readable, never "…": full labels if they fit,
    // else the short forms, else the whole block's font shrinks to fit.
    let shown = &rows[..visible];
    let mut short = false;
    let mut fs = fs;
    if rows_need(p, shown, fs, false) > r.width() {
        short = true;
        let need = rows_need(p, shown, fs, true);
        if need > r.width() {
            fs = (fs * r.width() / need).max(7.0);
        }
    }
    let icon_r = (fs * 0.62).round();
    // every label starts at the left edge; a fan/pump icon sits right after
    // its own label (no indent reserved on the other rows)
    for (i, row) in shown.iter().enumerate() {
        let y = top + rh * (i as f32 + 0.5);
        if i > 0 && d.row_dividers && d.row_divider_alpha > 0 {
            let dy = top + rh * i as f32;
            p.line_segment(
                [pos2(r.left(), dy), pos2(r.right(), dy)],
                egui::Stroke::new(
                    1.0,
                    Color32::from_white_alpha((d.row_divider_alpha as f32 * c.labels).round() as u8),
                ),
            );
        }
        let label = if short {
            short_label(&row.label)
        } else {
            row.label.as_str()
        };
        let (num, unit) = widgets::split_reading(&row.value);
        let nfs = fs * 1.08 * d.num_scale;
        widgets::paint_reading(
            p,
            pos2(r.right(), y),
            Align2::RIGHT_CENTER,
            num,
            unit,
            num_font(nfs),
            num_font(nfs),
            row.color,
            row.color,
            r.width(),
        );
        let lbl_font = if d.value_mono {
            num_font(fs)
        } else {
            ui_font(fs)
        };
        let lg = p.layout_no_wrap(label.to_owned(), lbl_font, d.dim);
        let lab_w = lg.size().x;
        if c.labels > 0.01 {
            let lr = widgets::place(Align2::LEFT_CENTER, pos2(r.left(), y), &lg, fs);
            p.galley(lr.min, lg, d.dim.gamma_multiply(c.labels));
        }
        if let Some((id, rpm, icon)) = &row.fan {
            let ang = c.anim.fan_angle(id, *rpm);
            let cx = r.left() + lab_w + 5.0 + icon_r;
            fan_icon_for(p, *icon, pos2(cx, y), icon_r, ang, row.color, &d);
        }
    }
}

fn cores(p: &Painter, r: Rect, v: &[f32], cfg: &Config, d: &DesignTokens) {
    if v.is_empty() {
        return;
    }
    let n = v.len() as f32;
    let gap = (r.width() / n * 0.25).clamp(1.0, 4.0);
    let w = (r.width() - gap * (n - 1.0)) / n;
    for (i, l) in v.iter().enumerate() {
        let x = r.left() + i as f32 * (w + gap);
        let br = Rect::from_min_size(pos2(x, r.top()), vec2(w, r.height()));
        widgets::vbar_for(p, br, l / 100.0, d.load_color(&cfg.thresholds, *l), d);
    }
}

fn na(d: &DesignTokens) -> (String, Color32) {
    ("—".into(), d.dim)
}

fn temp_row(c: &Ctx, label: &str, s: Option<&Sensor>) -> Row {
    let (v, col) = s
        .map(|s| {
            (
                fmt_temp(c.cfg, s.value),
                c.design.temp_color(&c.cfg.thresholds, s.value),
            )
        })
        .unwrap_or_else(|| na(&c.design));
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
        color: c.design.load_color(th, load),
    };
    let mut rows = vec![temp_row(c, "Temperature", s.role(Role::CpuTemp))];
    if let Some(v) = s.val(Role::CpuClock) {
        rows.push(Row::new("Clock", fmt_clock(v), c.design.cool));
    }
    if let Some(v) = s.val(Role::CpuPower) {
        rows.push(Row::new("Power", format!("{v:.0} W"), c.design.accent));
    }
    if let Some(f) = fans::cpu_fan(c.cfg, s) {
        let mut r = Row::new(
            "Fan",
            format!("{:.0} rpm", f.value),
            c.design.fan_color(f.value, f.max),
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
            let mut r = Row::new(
                "Pump",
                pump_value(pmp.value),
                c.design.pump_color(pmp.value),
            );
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
        color: c.design.load_color(th, load),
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
        rows.push(Row::new("VRAM", v, c.design.load_color(th, frac)));
    }
    if let Some(v) = s.val(Role::GpuClock) {
        rows.push(Row::new("Clock", fmt_clock(v), c.design.cool));
    }
    if let Some(v) = s.val(Role::GpuPower) {
        rows.push(Row::new("Power", format!("{v:.0} W"), c.design.accent));
    }
    if let Some(f) = s.role(Role::GpuFanRpm) {
        let mut r = Row::new(
            "Fan",
            format!("{:.0} rpm", f.value),
            c.design.fan_color(f.value, f.max),
        );
        r.fan = Some((f.id.clone(), f.value, fans::icon(c.cfg, s, f)));
        rows.push(r);
    } else if let Some(f) = s.role(Role::GpuFanPct) {
        let mut r = Row::new(
            "Fan",
            format!("{:.0}%", f.value),
            c.design.sensor_color(c.cfg, f),
        );
        r.fan = Some((f.id.clone(), f.value * DUTY_TO_RPM, fans::icon(c.cfg, s, f)));
        rows.push(r);
    }
    let foot = match s.role(Role::GpuLoad) {
        Some(x) => Footer::Spark(&x.hist, 100.0, c.design.load_color(th, load)),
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
        color: c.design.load_color(th, load),
    };
    let gb = |v: f32| v / 1073741824.0;
    let mut rows = Vec::new();
    if let (Some(u), Some(t)) = (s.val(Role::RamUsed), s.val(Role::RamTotal)) {
        rows.push(Row::new(
            "Used",
            format!("{:.1}/{:.0} GB", gb(u), gb(t)),
            c.design.text,
        ));
        rows.push(Row::new(
            "Available",
            format!("{:.1} GB", gb(t - u)),
            c.design.good,
        ));
    }
    if let Some(x) = s.role(Role::RamSpeed) {
        rows.push(Row::new(
            "Speed",
            format!("{:.0} {}", x.value, x.unit),
            c.design.cool,
        ));
    }
    if let (Some(u), Some(t)) = (s.val(Role::CommitUsed), s.val(Role::CommitLimit)) {
        rows.push(Row::new(
            "Committed",
            format!("{:.0}/{:.0} GB", gb(u), gb(t)),
            c.design.load_color(th, u / t * 100.0),
        ));
    }
    if let (Some(u), Some(t)) = (s.val(Role::GpuVramUsed), s.val(Role::GpuVramTotal)) {
        rows.push(Row::new(
            "VRAM",
            format!("{:.1}/{:.0} GB", gb(u), gb(t)),
            c.design.load_color(th, u / t * 100.0),
        ));
    }
    let foot = match s.role(Role::RamLoad) {
        Some(x) => Footer::Spark(&x.hist, 100.0, c.design.accent),
        None => Footer::None,
    };
    gauge_layout(p, body, c, Some(big), &rows, foot);
    None
}

#[allow(clippy::too_many_arguments)]
/// One stat column: small coloured label, big value underneath.
struct Stat {
    label: &'static str,
    value: String,
    color: Color32,
}

/// Evenly spaced stat columns (label above value) over a shared sparkline
/// for `a` and `b` (network down/up, disk read/write).
#[allow(clippy::too_many_arguments)]
fn dual(
    p: &Painter,
    body: Rect,
    a: Option<&Sensor>,
    b: Option<&Sensor>,
    ca: Color32,
    cb: Color32,
    stats: &[Stat],
    k: f32,
    d: &DesignTokens,
) {
    let top_h = (body.height() * 0.45).clamp(30.0, 70.0).min(body.height());
    let lf = (top_h * 0.22).clamp(10.0, 13.0 * k);
    // label -> value gap is clearly visible, the value still dominates
    let gap = (lf * 0.45).max(4.0);
    let fs = (top_h - lf - gap).clamp(12.0, 26.0);
    let n = stats.len().max(1) as f32;
    let col_w = body.width() / n;
    // one value size for all columns, small enough that every value fits whole
    let widest = stats
        .iter()
        .map(|st| {
            // worst case of the format, not the current value: the size stays
            // put while the numbers move
            let t = if st.value.ends_with("/s") {
                "8.88 GB/s".to_owned()
            } else {
                widest_digits(&st.value)
            };
            reading_width(p, &t, fs)
        })
        .fold(0.0, f32::max);
    let fs = if widest > col_w - 10.0 {
        (fs * (col_w - 10.0) / widest).max(9.0)
    } else {
        fs
    };
    for (i, st) in stats.iter().enumerate() {
        let x = body.left() + col_w * i as f32;
        p.text(
            pos2(x, body.top()),
            Align2::LEFT_TOP,
            st.label,
            ui_font(lf),
            st.color,
        );
        let (num, unit) = widgets::split_reading(&st.value);
        widgets::paint_reading(
            p,
            pos2(x, body.top() + lf * 1.2 + gap),
            Align2::LEFT_TOP,
            num,
            unit,
            num_font(fs),
            num_font(fs),
            d.text,
            d.text,
            col_w - 10.0,
        );
    }
    let gr = Rect::from_min_max(pos2(body.left(), body.top() + top_h + 6.0), body.max);
    if gr.height() > 12.0 {
        let max = a
            .map(|s| s.hist.max())
            .unwrap_or(0.0)
            .max(b.map(|s| s.hist.max()).unwrap_or(0.0))
            .max(1024.0)
            * 1.15;
        if let Some(s) = a {
            widgets::sparkline_for(p, gr, &s.hist, max, ca, d);
        }
        if let Some(s) = b {
            widgets::sparkline_for(p, gr, &s.hist, max, cb, d);
        }
    }
}

fn rate(s: Option<&Sensor>) -> String {
    s.map(|s| fmt_rate(s.value)).unwrap_or_else(|| "—".into())
}

fn network(p: &Painter, body: Rect, c: &mut Ctx) -> Option<String> {
    let s = c.store;
    let (d, u) = (s.role(Role::NetDown), s.role(Role::NetUp));
    let stats = [
        Stat {
            label: "↓ DOWN",
            value: rate(d),
            color: c.design.down,
        },
        Stat {
            label: "↑ UP",
            value: rate(u),
            color: c.design.up,
        },
    ];
    dual(
        p,
        body,
        d,
        u,
        c.design.down,
        c.design.up,
        &stats,
        c.k,
        &c.design,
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
    // volumes need about two rows plus a short graph above them
    if body.height() > 84.0 && !vols.is_empty() {
        let vh = want.min(body.height() * 0.45);
        let vr = Rect::from_min_max(pos2(body.left(), body.bottom() - vh), body.max);
        top.set_bottom(vr.top() - 6.0);
        let n = (vh / row_h).floor() as usize;
        for (i, (name, pct, id)) in vols.iter().take(n).enumerate() {
            let y = vr.top() + i as f32 * row_h + row_h * 0.5;
            let nr = widgets::text(
                p,
                pos2(vr.left(), y),
                Align2::LEFT_CENTER,
                name,
                ui_font(10.5 * c.k),
                c.design.dim.gamma_multiply(c.labels),
            );
            let total = s
                .get(&id.replace("/load", "/total"))
                .map(|t| t.value)
                .unwrap_or(0.0);
            let tr = widgets::text(
                p,
                pos2(vr.right(), y),
                Align2::RIGHT_CENTER,
                format!("{:.0}% of {}", pct, fmt_bytes(total)),
                ui_font(10.5 * c.k),
                DIM,
            );
            let br = Rect::from_min_max(
                // drive letters fit in 22 px; Linux volume names are longer
                pos2((vr.left() + 22.0).max(nr.right() + 6.0), y - 2.5),
                pos2(tr.left() - 8.0, y + 2.5),
            );
            if br.width() > 10.0 {
                widgets::bar_for(
                    p,
                    br,
                    pct / 100.0,
                    c.design.load_color(&c.cfg.thresholds, *pct),
                    &c.design,
                );
            }
        }
    }
    let (r, w) = (s.role(Role::DiskRead), s.role(Role::DiskWrite));
    let mut stats = vec![
        Stat {
            label: "READ",
            value: rate(r),
            color: c.design.good,
        },
        Stat {
            label: "WRITE",
            value: rate(w),
            color: c.design.write,
        },
    ];
    if let Some(a) = s.val(Role::DiskActive) {
        stats.push(Stat {
            label: "BUSY",
            value: format!("{a:.0}%"),
            color: c.design.load_color(&c.cfg.thresholds, a),
        });
    }
    dual(
        p,
        top,
        r,
        w,
        c.design.good,
        c.design.write,
        &stats,
        c.k,
        &c.design,
    );
    None
}

fn processes(p: &Painter, body: Rect, t: &Tile, c: &mut Ctx) -> Option<String> {
    let k = c.k;
    let d = c.design;
    let Some(snap) = c.procs else {
        p.text(
            body.center(),
            Align2::CENTER_CENTER,
            "Sampling...",
            ui_font(12.0 * k),
            d.dim,
        );
        return None;
    };
    let list = match t.proc_sort {
        ProcSort::Cpu => &snap.by_cpu,
        ProcSort::Memory => &snap.by_mem,
    };
    if list.is_empty() {
        let msg = if snap.ready {
            "No processes"
        } else {
            "Sampling..."
        };
        p.text(
            body.center(),
            Align2::CENTER_CENTER,
            msg,
            ui_font(12.0 * k),
            d.dim,
        );
        return None;
    }

    let mem_w = (54.0 * k).min(body.width() * 0.28);
    let cpu_w = (44.0 * k).min(body.width() * 0.22);
    let col_gap = 6.0 * k;
    let mem_right = body.right();
    let cpu_right = mem_right - mem_w - col_gap;
    let name_right = (cpu_right - cpu_w - col_gap).max(body.left() + 24.0);

    // Column headers (static strings, zero allocations)
    let hdr_h = (15.0 * k).min(body.height() * 0.25);
    let list_top = if body.height() > 48.0 {
        let hy = body.top() + hdr_h * 0.45;
        let hf = ui_font(9.5 * k);
        let la = c.labels;
        if la > 0.01 {
            p.text(
                pos2(body.left(), hy),
                Align2::LEFT_CENTER,
                "PROCESS",
                hf.clone(),
                d.faint.gamma_multiply(la),
            );
            let cpu_hdr_col = if t.proc_sort == ProcSort::Cpu {
                d.text
            } else {
                d.faint
            };
            let mem_hdr_col = if t.proc_sort == ProcSort::Memory {
                d.text
            } else {
                d.faint
            };
            p.text(
                pos2(cpu_right, hy),
                Align2::RIGHT_CENTER,
                if t.proc_sort == ProcSort::Cpu {
                    "CPU v"
                } else {
                    "CPU"
                },
                hf.clone(),
                cpu_hdr_col.gamma_multiply(la),
            );
            p.text(
                pos2(mem_right, hy),
                Align2::RIGHT_CENTER,
                if t.proc_sort == ProcSort::Memory {
                    "RAM v"
                } else {
                    "RAM"
                },
                hf,
                mem_hdr_col.gamma_multiply(la),
            );
        }
        body.top() + hdr_h + 2.0
    } else {
        body.top()
    };

    let list_rect = Rect::from_min_max(pos2(body.left(), list_top), body.max);
    let row_h = (20.0 * d.row_h_scale * k).max(15.0);
    let visible = (list_rect.height() / row_h).floor().max(0.0) as usize;
    if visible == 0 {
        return None;
    }

    let max_off = list.len().saturating_sub(visible) as f32;
    let off = c
        .anim
        .scroll
        .get_mut(&t.id)
        .map(|s| {
            *s = s.clamp(0.0, max_off);
            *s as usize
        })
        .unwrap_or(0);

    let max_mem = list.first().map(|e| e.mem_mb).unwrap_or(1.0).max(1.0);
    let name_font = ui_font(11.5 * k);
    let val_font = num_font(11.5 * k * d.num_scale);
    let bar_h = (3.0 * k).clamp(2.0, 4.0);

    for (i, entry) in list.iter().skip(off).take(visible).enumerate() {
        let y0 = list_rect.top() + i as f32 * row_h;
        let row_rect = Rect::from_min_max(
            pos2(list_rect.left(), y0),
            pos2(list_rect.right(), y0 + row_h),
        );
        let text_y = y0 + (row_h - bar_h - 2.0) * 0.5;

        if d.row_dividers && i > 0 {
            p.line_segment(
                [pos2(row_rect.left(), y0), pos2(row_rect.right(), y0)],
                egui::Stroke::new(1.0, Color32::from_white_alpha(d.row_divider_alpha)),
            );
        }

        // Clipped process name on the left (zero-alloc clipping)
        let name_clip = Rect::from_min_max(pos2(row_rect.left(), y0), pos2(name_right, y0 + row_h));
        let np = p.with_clip_rect(name_clip.intersect(p.clip_rect()));
        np.text(
            pos2(row_rect.left(), text_y),
            Align2::LEFT_CENTER,
            &entry.name,
            name_font.clone(),
            d.text.gamma_multiply(c.labels.max(0.35)),
        );

        let cpu_col = if entry.cpu_pct >= c.cfg.thresholds.load_warn {
            d.load_color(&c.cfg.thresholds, entry.cpu_pct)
        } else if t.proc_sort == ProcSort::Cpu {
            d.text
        } else {
            d.dim
        };
        let mem_col = if t.proc_sort == ProcSort::Memory {
            d.text
        } else {
            d.dim
        };

        p.text(
            pos2(cpu_right, text_y),
            Align2::RIGHT_CENTER,
            &entry.cpu_text,
            val_font.clone(),
            cpu_col,
        );
        p.text(
            pos2(mem_right, text_y),
            Align2::RIGHT_CENTER,
            &entry.mem_text,
            val_font.clone(),
            mem_col,
        );

        // Compact bar along the bottom of the row
        let bar_rect = Rect::from_min_max(
            pos2(row_rect.left(), row_rect.bottom() - bar_h - 1.5),
            pos2(row_rect.right(), row_rect.bottom() - 1.5),
        );
        let (frac, bar_col) = match t.proc_sort {
            ProcSort::Cpu => (
                (entry.cpu_pct / 100.0).clamp(0.0, 1.0),
                d.load_color(&c.cfg.thresholds, entry.cpu_pct),
            ),
            ProcSort::Memory => ((entry.mem_mb / max_mem).clamp(0.0, 1.0), d.cool),
        };
        widgets::bar_for(p, bar_rect, frac, bar_col, &d);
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
        widgets::text(
            p,
            body.center(),
            Align2::CENTER_CENTER,
            "no fan sensors",
            ui_font(12.0),
            c.design.faint,
        );
        return Some(missing_temp_hint(c.store));
    }
    let n = list.len();
    let (cols, rows) = fan_grid(n, body.width(), body.height());
    let cw = body.width() / cols as f32;
    let ch = body.height() / rows as f32;
    let k = c.k;
    // wide, short cells (e.g. 2×2 in a landscape tile): icon left, rpm and
    // name stacked to its right, so icons stay big and each name sits
    // right next to its own icon
    let side = rows > 1 && cw / ch >= 1.4 && ch >= 34.0 * k && cw >= 100.0 * k;
    let show_name = side || ch > 58.0 * k;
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
    if side {
        fan_cells_side(p, body, &list, cols, rows, c);
        return None;
    }
    let text_h = if show_name { 29.0 * k } else { 16.0 * k };
    // the space between rows must clearly beat the icon-to-label gap, so
    // every label groups with its own icon, never with the one below
    let label_gap = 3.0 * k;
    let row_gap = if rows > 1 {
        (9.0 * k).max(ch * 0.1)
    } else {
        6.0
    };
    // one icon size for all cells, never huge: fans read as a row of gauges
    let r = ((ch - text_h - label_gap - row_gap) * 0.5)
        .min(cw * 0.3)
        .clamp(5.0, 30.0 * k);
    let content_h = r * 2.0 + label_gap + text_h;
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
                c.design.sensor_color(c.cfg, f),
            )
        } else if is_pump {
            (
                f.value,
                if f.value < 1.0 {
                    "STOP".into()
                } else {
                    format!("{:.0}", f.value)
                },
                c.design.pump_color(f.value),
            )
        } else {
            (
                f.value,
                format!("{:.0}", f.value),
                c.design.fan_color(f.value, f.max),
            )
        };
        let ang = c.anim.fan_angle(&f.id, rpm);
        fan_icon_for(p, icon, center, r, ang, col, &c.design);
        let ty = center.y + r + label_gap;
        p.text(
            pos2(cell.center().x, ty),
            Align2::CENTER_TOP,
            &label,
            num_font(13.0 * k),
            if is_pump && f.value < 1.0 {
                c.design.crit
            } else {
                c.design.text
            },
        );
        if show_name {
            let name = fans::name(c.cfg, c.store, f);
            widgets::text_fit(
                p,
                pos2(cell.center().x, ty + 15.0 * k),
                Align2::CENTER_TOP,
                &name,
                ui_font(10.5 * k),
                c.design.dim.gamma_multiply(c.labels),
                cw - 8.0,
            );
        }
    }
    None
}

/// rpm (or duty / STOP) text, spin speed and colour of one fan cell.
fn fan_reading(c: &Ctx, f: &Sensor) -> (f32, String, Color32, bool) {
    let is_pump = fans::role(c.cfg, c.store, f) == crate::config::FanRole::Pump;
    if f.kind == Kind::Control {
        (
            f.value * DUTY_TO_RPM,
            format!("{:.0}%", f.value),
            c.design.sensor_color(c.cfg, f),
            false,
        )
    } else if is_pump {
        let stop = f.value < 1.0;
        (
            f.value,
            if stop {
                "STOP".into()
            } else {
                format!("{:.0}", f.value)
            },
            c.design.pump_color(f.value),
            stop,
        )
    } else {
        (
            f.value,
            format!("{:.0}", f.value),
            c.design.fan_color(f.value, f.max),
            false,
        )
    }
}

/// Fan grid with side-by-side cells: [icon] rpm / name.
fn fan_cells_side(
    p: &Painter,
    body: Rect,
    list: &[&Sensor],
    cols: usize,
    rows: usize,
    c: &mut Ctx,
) {
    let k = c.k;
    let (cw, ch) = (body.width() / cols as f32, body.height() / rows as f32);
    // rows are clearly separated: the gap between rows beats the gap
    // between an icon and its own text
    let row_gap = (10.0 * k).max(ch * 0.16);
    let r = ((ch - row_gap) * 0.5).min(cw * 0.2).clamp(6.0, 26.0 * k);
    let n = list.len();
    let last_row_n = n - (rows - 1) * cols;
    let num_f = num_font((15.0 * k).min(r * 1.1).max(10.0));
    let name_f = ui_font((10.5 * k).min(r * 0.85).max(8.5));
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
        let (rpm, value, col, alarm) = fan_reading(c, f);
        let name = fans::name(c.cfg, c.store, f);
        let gap = 8.0 * k;
        let max_text = (cw - 2.0 * r - gap - 8.0).max(20.0);
        let (num, unit) = widgets::split_reading(&value);
        let color = if alarm { c.design.crit } else { c.design.text };
        let nw = p.layout_no_wrap(name.clone(), name_f.clone(), DIM).size().x;
        let text_w = reading_width(p, &value, num_f.size).max(nw).min(max_text);
        let x0 = cell.center().x - (2.0 * r + gap + text_w) * 0.5;
        let cy = cell.center().y;
        let ang = c.anim.fan_angle(&f.id, rpm);
        fan_icon(
            p,
            fans::icon(c.cfg, c.store, f),
            pos2(x0 + r, cy),
            r,
            ang,
            col,
        );
        let tx = x0 + 2.0 * r + gap;
        widgets::paint_reading(
            p,
            pos2(tx, cy + 2.0),
            Align2::LEFT_BOTTOM,
            num,
            unit,
            num_f.clone(),
            num_f.clone(),
            color,
            color,
            max_text,
        );
        widgets::text_fit(
            p,
            pos2(tx, cy + 2.0),
            Align2::LEFT_TOP,
            &name,
            name_f.clone(),
            c.design.dim.gamma_multiply(c.labels),
            max_text,
        );
    }
}

/// Columns × rows for `n` fan cells in a `w` × `h` body: cells close to a
/// slightly wide shape, as few empty cells as possible and never a lone
/// fan on the last row (4 → 2×2, 5 → 3+2, 6 → 3×2 in a squarish tile).
pub fn fan_grid(n: usize, w: f32, h: f32) -> (usize, usize) {
    const CELL_ASPECT: f32 = 1.15;
    let mut best = (n.max(1), 1, f32::MAX);
    for cols in 1..=n.max(1) {
        let rows = n.div_ceil(cols);
        let cell = (w / cols as f32) / (h / rows as f32).max(1.0);
        let empty = cols * rows - n;
        let mut score = (cell / CELL_ASPECT).ln().abs() + 0.3 * empty as f32;
        if rows > 1 && n - (rows - 1) * cols == 1 {
            score += 0.8; // a lone orphan on the last row
        }
        if score < best.2 - 1e-4 {
            best = (cols, rows, score);
        }
    }
    (best.0, best.1)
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
                c.design.sensor_color(c.cfg, f),
            )
        } else if is_pump {
            (
                f.value,
                if f.value < 1.0 {
                    "STOP".into()
                } else {
                    format!("{:.0}", f.value)
                },
                c.design.pump_color(f.value),
            )
        } else {
            (
                f.value,
                format!("{:.0}", f.value),
                c.design.fan_color(f.value, f.max),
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
        let (num, unit) = widgets::split_reading(&value);
        let color = if is_pump && f.value < 1.0 {
            c.design.crit
        } else {
            c.design.text
        };
        let vr = widgets::paint_reading(
            p,
            pos2(x1, y),
            Align2::RIGHT_CENTER,
            num,
            unit,
            num_font(fs * 1.05),
            num_font(fs * 1.05),
            color,
            color,
            x1 - x0,
        );
        let lx = x0 + icon_r * 2.0 + 7.0;
        let name = fans::name(c.cfg, c.store, f);
        widgets::text_fit(
            p,
            pos2(lx, y),
            Align2::LEFT_CENTER,
            &name,
            ui_font(fs * 0.95),
            c.design.dim.gamma_multiply(c.labels),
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
    let value_font = num_font(14.0 * c.k);
    let p = p.with_clip_rect(body);
    for (i, s) in items.iter().skip(skip).take(capacity).enumerate() {
        let col = i / per_col;
        let row = i % per_col;
        let x0 = body.left() + col as f32 * col_w;
        let x1 = x0 + col_w - if col + 1 < ncols { 14.0 } else { 0.0 };
        let y = body.top() + row as f32 * rh + rh * 0.5;
        let color = c.design.sensor_color(c.cfg, s);
        let full = fmt_value(c.cfg, s);
        let (num, unit) = widgets::split_reading(&full);
        let vr = widgets::paint_reading(
            &p,
            pos2(x1, y),
            Align2::RIGHT_CENTER,
            num,
            unit,
            value_font.clone(),
            value_font.clone(),
            color,
            color,
            x1 - x0,
        );
        let label_w = if bars {
            (x1 - x0) * 0.5
        } else {
            vr.left() - x0 - 6.0
        };
        let raw = if s.kind == Kind::Temperature {
            c.cfg.temp_label(&s.id, &s.name)
        } else {
            s.name.clone()
        };
        let name = if raw.len() < 14 && !s.group.is_empty() && !bars {
            format!("{} · {}", short_group(&s.group), raw)
        } else {
            raw
        };
        widgets::text_fit(
            &p,
            pos2(x0, y),
            Align2::LEFT_CENTER,
            &name,
            ui_font(12.0 * c.k),
            c.design.dim.gamma_multiply(c.labels),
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
                widgets::bar_for(&p, br, frac, color, &c.design);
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
        widgets::text(
            p,
            body.center(),
            Align2::CENTER_CENTER,
            "no temperature sensors",
            ui_font(12.0),
            c.design.faint,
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
        widgets::text(
            p,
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
        widgets::text(
            p,
            body.center(),
            Align2::CENTER_CENTER,
            "edit this tile to pick a sensor",
            ui_font(12.0),
            FAINT,
        );
        return None;
    };
    let color = c.design.sensor_color(c.cfg, s);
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
            let g = p.layout_no_wrap(num, num_font(fs), color);
            let (_, nr) = widgets::ink_overhang(&g);
            let w = g.size().x;
            if s.kind == Kind::Fan || s.kind == Kind::Control {
                // icon about the height of the digits, centred on them
                let r = (fs * 0.4).round();
                let cy = body.top() + g.size().y * 0.52;
                let rpm = if s.kind == Kind::Control {
                    s.value * DUTY_TO_RPM
                } else {
                    s.value
                };
                let ang = c.anim.fan_angle(&s.id, rpm);
                fan_icon(
                    p,
                    fans::icon(c.cfg, c.store, s),
                    pos2(x + r, cy),
                    r,
                    ang,
                    color,
                );
                x += r * 2.0 + 10.0;
            }
            p.galley(pos2(x, body.top()), g, color);
            let unit_font = num_font(fs * 0.4);
            let ug = p.layout_no_wrap(unit.clone(), unit_font.clone(), c.design.dim);
            let (ul, _) = widgets::ink_overhang(&ug);
            p.text(
                pos2(x + w + 3.0 + nr + ul, body.top() + fs * 0.9),
                Align2::LEFT_BOTTOM,
                unit,
                unit_font,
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
                    widgets::sparkline_for(p, gr, &s.hist, max, color, &c.design);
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
    widgets::text(
        p,
        center,
        Align2::CENTER_CENTER,
        format!("{:02}:{:02}", t.hour, t.minute),
        num_font(fs * c.design.num_scale),
        c.design.text,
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
            c.design.faint,
        );
    }
    None
}

/// "Windows 11 Home Single Language" -> "Windows 11 Home".
fn short_os(os: &str) -> String {
    let base = os.split(" (").next().unwrap_or(os);
    base.split_whitespace()
        .filter(|w| {
            // drop "Microsoft", "Single", "Language", "Edition" and the
            // release tag ("25H2"); the tooltip / About still has it all
            !matches!(*w, "Microsoft" | "Single" | "Language" | "Edition")
                && !(w.len() == 4
                    && w.as_bytes()[2] == b'H'
                    && w.chars().all(|c| c.is_ascii_alphanumeric()))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn system(p: &Painter, body: Rect, c: &mut Ctx) -> Option<String> {
    let s = c.store;
    let i = &s.info;
    let mut lines: Vec<(&str, String, Color32)> = vec![
        ("Host", i.host.clone(), c.design.text),
        ("OS", short_os(&i.os), c.design.text),
        ("CPU", short_cpu(&i.cpu_name), c.design.text),
        (
            "GPU",
            i.gpu_name.replace("NVIDIA ", "").replace("AMD ", ""),
            TEXT,
        ),
    ];
    if let Some(u) = s.val(Role::Uptime) {
        lines.push(("Uptime", fmt_duration(u), c.design.text));
    }
    if let (Some(pr), Some(th)) = (s.val(Role::Processes), s.val(Role::Threads)) {
        lines.push((
            "Tasks",
            format!("{pr:.0} proc · {th:.0} threads"),
            c.design.text,
        ));
    }
    let mut src = String::new();
    for x in &s.sources {
        if x.state == SourceState::Active {
            if !src.is_empty() {
                src.push_str(", ");
            }
            src.push_str(match x.name {
                "Windows counters" => "Windows",
                "NVIDIA NVML" => "NVML",
                "Driver sensors" => "Driver",
                n => n,
            });
        }
    }
    lines.push(("Sources", src, c.design.good));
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
        widgets::text(
            p,
            pos2(r.left(), y),
            Align2::LEFT_CENTER,
            *k,
            ui_font(fs),
            c.design.dim.gamma_multiply(c.labels),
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

#[cfg(test)]
mod fan_grid_tests {
    use super::fan_grid;

    #[test]
    fn balanced() {
        // the default Fans tile is a bit wider than tall
        assert_eq!(fan_grid(4, 260.0, 200.0), (2, 2));
        assert_eq!(fan_grid(6, 300.0, 200.0), (3, 2));
        let (c, r) = fan_grid(5, 300.0, 200.0);
        assert_eq!((c, r), (3, 2));
        assert_eq!(fan_grid(3, 300.0, 120.0), (3, 1));
        // a very wide strip keeps one row
        assert_eq!(fan_grid(4, 600.0, 120.0), (4, 1));
        // never a lone fan on the last row in a squarish tile
        for n in 2..=9 {
            let (c, r) = fan_grid(n, 280.0, 240.0);
            assert!(r == 1 || n - (r - 1) * c != 1, "n={n} -> {c}x{r}");
        }
    }
}
