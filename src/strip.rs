//! Ultra-compact single-row taskbar / top-bar strip mode.
//!
//! Renders live hardware metrics as crisp horizontal pills using only ASCII
//! text (plus Latin-1 degree via `theme::fmt_temp`) and painted vector shapes
//! (dots, down/up triangles, separators, expand icon) so there are never tofu
//! glyphs on minimal Linux fonts.

use crate::config::{Config, StripDock, StripMetric};
use crate::sensors::{Kind, Role, Sensor, Store};
use crate::theme::{self, *};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Id, Pos2, Rect, Sense, Shape, Stroke,
    StrokeKind, Vec2, ViewportCommand, pos2, vec2,
};

pub const MIN_STRIP_W: f32 = 160.0;
pub const MAX_STRIP_W: f32 = 1600.0;
pub const STRIP_MIN_H: f32 = 22.0;
pub const NORMAL_MIN_SIZE: Vec2 = vec2(180.0, 110.0);

/// Format bytes/sec into a tight, narrow throughput string (e.g. "1.2M", "140K").
pub fn fmt_compact_rate(bytes_per_sec: f32) -> String {
    let b = bytes_per_sec.max(0.0) as f64;
    const K: f64 = 1024.0;
    const M: f64 = K * K;
    const G: f64 = M * K;
    if b >= G {
        format!("{:.1}G", b / G)
    } else if b >= M * 10.0 {
        format!("{:.0}M", b / M)
    } else if b >= M {
        format!("{:.1}M", b / M)
    } else if b >= K {
        format!("{:.0}K", b / K)
    } else {
        "0K".into()
    }
}

/// Format power in watts compactly (e.g. "65W").
pub fn fmt_compact_watts(w: f32) -> String {
    format!("{:.0}W", w.max(0.0))
}

/// Format fan speed in RPM compactly (e.g. "1240").
pub fn fmt_compact_rpm(rpm: f32) -> String {
    format!("{:.0}", rpm.max(0.0))
}

/// Round target strip width up to 8 px steps and clamp to sensible bounds so
/// single-digit fluctuations (e.g. 99% -> 100%) do not jitter window size.
pub fn quantize_width(raw_w: f32, max_w: f32) -> f32 {
    let ceiling = max_w.clamp(MIN_STRIP_W, MAX_STRIP_W);
    let q = (raw_w.max(0.0) / 8.0).ceil() * 8.0;
    q.clamp(MIN_STRIP_W, ceiling)
}

/// Compute the docked outer window position `[x, y]` in logical pixels for a
/// work area `[wx, wy, ww, wh]`. Returns `None` when floating.
pub fn dock_position(
    work_area: [f32; 4],
    strip_w: f32,
    strip_h: f32,
    dock: StripDock,
) -> Option<[f32; 2]> {
    let [wx, wy, ww, wh] = work_area;
    match dock {
        StripDock::Float => None,
        StripDock::Top => {
            let x = wx + ((ww - strip_w) * 0.5).max(0.0);
            Some([x.round(), wy.round()])
        }
        StripDock::Bottom => {
            let x = wx + ((ww - strip_w) * 0.5).max(0.0);
            let y = wy + (wh - strip_h).max(0.0);
            Some([x.round(), y.round()])
        }
    }
}

#[derive(Clone, Debug)]
enum Segment {
    Text(String, Color32),
    /// Painted tiny triangle: `up = false` for download, `up = true` for upload.
    Tri {
        up: bool,
        color: Color32,
    },
}

#[derive(Clone, Debug)]
struct StripItem {
    label: &'static str,
    dot: Color32,
    alert_level: f32,
    alert_color: Color32,
    segments: Vec<Segment>,
    tooltip: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    Cpu,
    Gpu,
    Ram,
    Net,
    Fan,
    Ups,
}

fn group_of(m: StripMetric) -> Group {
    match m {
        StripMetric::CpuTemp | StripMetric::CpuLoad | StripMetric::CpuPower => Group::Cpu,
        StripMetric::GpuTemp | StripMetric::GpuLoad | StripMetric::GpuPower => Group::Gpu,
        StripMetric::Ram => Group::Ram,
        StripMetric::Net => Group::Net,
        StripMetric::Fan => Group::Fan,
        StripMetric::Ups => Group::Ups,
    }
}

fn ramp(v: f32, from: f32, to: f32) -> f32 {
    ((v - from) / (to - from).max(0.001)).clamp(0.0, 1.0)
}

fn temp_alert(cfg: &Config, c: f32) -> (f32, Color32) {
    let t = &cfg.thresholds;
    if c >= t.temp_warm {
        (
            0.35 + 0.65 * ramp(c, t.temp_warm, t.temp_hot),
            temp_color(t, c),
        )
    } else {
        (0.0, Color32::TRANSPARENT)
    }
}

fn load_alert(cfg: &Config, pct: f32) -> (f32, Color32) {
    let t = &cfg.thresholds;
    if pct >= t.load_warn {
        (
            0.3 + 0.7 * ramp(pct, t.load_warn, t.load_crit),
            load_color(t, pct),
        )
    } else {
        (0.0, Color32::TRANSPARENT)
    }
}

fn raise_alert(cur: &mut (f32, Color32), cand: (f32, Color32)) {
    if cand.0 > cur.0 {
        *cur = cand;
    }
}

fn fmt_num(cfg: &Config, s: &Sensor, v: f32) -> String {
    match s.kind {
        Kind::Temperature => theme::fmt_temp(cfg, v),
        Kind::Load | Kind::Control => format!("{v:.0}%"),
        Kind::Fan => format!("{v:.0} RPM"),
        Kind::Power => format!("{v:.0} W"),
        Kind::Throughput => theme::fmt_rate(v),
        Kind::Data => theme::fmt_bytes(v),
        Kind::Clock => theme::fmt_clock(v),
        _ => format!("{v:.1}"),
    }
}

fn sensor_stats_line(cfg: &Config, name: &str, s: &Sensor) -> String {
    let cur = theme::fmt_value(cfg, s);
    if s.min.is_finite() && s.max.is_finite() && s.max >= s.min {
        format!(
            "{name}: {cur} (min {} / avg {} / max {})",
            fmt_num(cfg, s, s.min),
            fmt_num(cfg, s, s.avg()),
            fmt_num(cfg, s, s.max),
        )
    } else {
        format!("{name}: {cur}")
    }
}

pub struct StripItems(Vec<StripItem>);

pub fn build_items(cfg: &Config, store: &Store) -> StripItems {
    let d = theme::design_tokens(
        cfg.appearance.design,
        cfg.oled.enabled && cfg.oled.pure_black,
    );
    let mut order: Vec<Group> = Vec::new();
    for &m in &cfg.strip.metrics {
        let g = group_of(m);
        if !order.contains(&g) {
            order.push(g);
        }
    }

    let mut items = Vec::with_capacity(order.len());
    for g in order {
        match g {
            Group::Cpu => {
                if let Some(it) = build_cpu_gpu(
                    cfg,
                    &d,
                    store,
                    "CPU",
                    cfg.strip.has_metric(StripMetric::CpuTemp),
                    cfg.strip.has_metric(StripMetric::CpuLoad),
                    cfg.strip.has_metric(StripMetric::CpuPower),
                    Role::CpuTemp,
                    Role::CpuLoad,
                    Role::CpuPower,
                ) {
                    items.push(it);
                }
            }
            Group::Gpu => {
                if let Some(it) = build_cpu_gpu(
                    cfg,
                    &d,
                    store,
                    "GPU",
                    cfg.strip.has_metric(StripMetric::GpuTemp),
                    cfg.strip.has_metric(StripMetric::GpuLoad),
                    cfg.strip.has_metric(StripMetric::GpuPower),
                    Role::GpuTemp,
                    Role::GpuLoad,
                    Role::GpuPower,
                ) {
                    items.push(it);
                }
            }
            Group::Ram => {
                if let Some(s) = store.role(Role::RamLoad) {
                    let v = s.value.clamp(0.0, 100.0);
                    let col = d.load_color(&cfg.thresholds, v);
                    let (al, ac) = load_alert(cfg, v);
                    let mut tip = sensor_stats_line(cfg, "RAM load", s);
                    if let (Some(used), Some(tot)) =
                        (store.val(Role::RamUsed), store.val(Role::RamTotal))
                    {
                        tip += &format!("\n{} / {}", fmt_bytes(used), fmt_bytes(tot));
                    }
                    items.push(StripItem {
                        label: "RAM",
                        dot: col,
                        alert_level: al,
                        alert_color: ac,
                        segments: vec![Segment::Text(format!("{v:.0}%"), col)],
                        tooltip: tip,
                    });
                }
            }
            Group::Net => {
                let down = store.role(Role::NetDown);
                let up = store.role(Role::NetUp);
                if down.is_some() || up.is_some() {
                    let d = down.map(|s| s.value).unwrap_or(0.0);
                    let u = up.map(|s| s.value).unwrap_or(0.0);
                    let mut tip_lines = Vec::new();
                    if let Some(s) = down {
                        tip_lines.push(sensor_stats_line(cfg, "Download", s));
                    }
                    if let Some(s) = up {
                        tip_lines.push(sensor_stats_line(cfg, "Upload", s));
                    }
                    items.push(StripItem {
                        label: "NET",
                        dot: DOWN,
                        alert_level: 0.0,
                        alert_color: Color32::TRANSPARENT,
                        segments: vec![
                            Segment::Tri {
                                up: false,
                                color: DOWN,
                            },
                            Segment::Text(fmt_compact_rate(d), DOWN),
                            Segment::Tri {
                                up: true,
                                color: UP,
                            },
                            Segment::Text(fmt_compact_rate(u), UP),
                        ],
                        tooltip: tip_lines.join("\n"),
                    });
                }
            }
            Group::Fan => {
                // Prefer CPU fan if present, otherwise highest active RPM fan.
                let fan = store.role(Role::CpuFan).or_else(|| {
                    store
                        .fresh()
                        .filter(|s| s.kind == Kind::Fan)
                        .max_by(|a, b| a.value.total_cmp(&b.value))
                });
                if let Some(s) = fan {
                    let col = fan_color(s.value, s.max);
                    let mut alert = (0.0, Color32::TRANSPARENT);
                    if s.target < 1.0 && s.max > 300.0 {
                        alert = (0.9, CRIT);
                    } else if s.target > cfg.alerts.fan_rpm_high {
                        alert = (
                            0.35 + 0.65
                                * ramp(
                                    s.target,
                                    cfg.alerts.fan_rpm_high,
                                    cfg.alerts.fan_rpm_high * 1.4,
                                ),
                            HOT,
                        );
                    }
                    items.push(StripItem {
                        label: "FAN",
                        dot: col,
                        alert_level: alert.0,
                        alert_color: alert.1,
                        segments: vec![Segment::Text(
                            format!("{} RPM", fmt_compact_rpm(s.value)),
                            col,
                        )],
                        tooltip: sensor_stats_line(cfg, &s.name, s),
                    });
                }
            }
            Group::Ups => {
                if let Some(sn) = crate::ups::snap()
                    && sn.state == crate::ups::State::Ok
                    && let Some(r) = sn.last
                {
                    let est = crate::ups::estimate(&cfg.ups, &sn.info, &r);
                    let (word, sev) = crate::ups::status(&r);
                    let (al, ac) = match sev {
                        2 => (1.0, CRIT),
                        1 => (0.65, WARM),
                        _ => {
                            let (u_al, _) = crate::ups::alert(&cfg.ups);
                            if u_al > 0.0 {
                                (u_al, if u_al >= 0.7 { CRIT } else { WARM })
                            } else {
                                (0.0, Color32::TRANSPARENT)
                            }
                        }
                    };
                    let col = if sev >= 2 {
                        d.crit
                    } else if sev == 1 {
                        d.warm
                    } else {
                        d.good
                    };
                    let charge_pct = est.charge.map(|(p, _)| p);
                    let text = if r.flags.on_battery() {
                        match charge_pct {
                            Some(p) => format!("BAT {p:.0}%"),
                            None => "BAT".into(),
                        }
                    } else {
                        format!("{:.0}% {:.0}W", r.load, est.w)
                    };
                    let batt_line = match charge_pct {
                        Some(p) => format!("{p:.0}% ({:.1} V)", r.batt_v),
                        None => format!("{:.1} V", r.batt_v),
                    };
                    let tip = format!(
                        "UPS ({word})\nLoad: {:.0}% ({:.0} W)\nBattery: {batt_line}",
                        r.load, est.w
                    );
                    items.push(StripItem {
                        label: "UPS",
                        dot: col,
                        alert_level: al,
                        alert_color: ac,
                        segments: vec![Segment::Text(text, col)],
                        tooltip: tip,
                    });
                }
            }
        }
    }
    StripItems(items)
}

#[allow(clippy::too_many_arguments)]
fn build_cpu_gpu(
    cfg: &Config,
    d: &theme::DesignTokens,
    store: &Store,
    label: &'static str,
    want_temp: bool,
    want_load: bool,
    want_power: bool,
    r_temp: Role,
    r_load: Role,
    r_power: Role,
) -> Option<StripItem> {
    let mut segments = Vec::new();
    let mut tip_lines = Vec::new();
    let mut alert = (0.0, Color32::TRANSPARENT);
    let mut dot = d.good;
    let mut dot_set = false;

    if want_temp && let Some(s) = store.role(r_temp) {
        let col = d.temp_color(&cfg.thresholds, s.value);
        dot = col;
        dot_set = true;
        raise_alert(&mut alert, temp_alert(cfg, s.target));
        segments.push(Segment::Text(theme::fmt_temp(cfg, s.value), col));
        tip_lines.push(sensor_stats_line(cfg, &format!("{label} temp"), s));
    }
    if want_load && let Some(s) = store.role(r_load) {
        let v = s.value.clamp(0.0, 100.0);
        let col = d.load_color(&cfg.thresholds, v);
        if !dot_set {
            dot = col;
            dot_set = true;
        }
        raise_alert(&mut alert, load_alert(cfg, v));
        segments.push(Segment::Text(format!("{v:.0}%"), col));
        tip_lines.push(sensor_stats_line(cfg, &format!("{label} load"), s));
    }
    if want_power && let Some(s) = store.role(r_power) {
        if !dot_set {
            dot = d.accent;
        }
        segments.push(Segment::Text(fmt_compact_watts(s.value), d.accent));
        tip_lines.push(sensor_stats_line(cfg, &format!("{label} power"), s));
    }

    if segments.is_empty() {
        return None;
    }
    if alert.0 > 0.0 {
        dot = alert.1;
    }
    Some(StripItem {
        label,
        dot,
        alert_level: alert.0,
        alert_color: alert.1,
        segments,
        tooltip: tip_lines.join("\n"),
    })
}

pub struct StripOutcome {
    pub exit_strip: bool,
    pub target_width: f32,
}

/// Paint the compact strip and process drag / double-click / expand / context menu.
pub fn draw(
    ui: &mut egui::Ui,
    cfg: &Config,
    items: StripItems,
    click_through: bool,
    oled_dim: f32,
    max_width: f32,
    on_context_menu: impl FnOnce(&mut egui::Ui),
) -> StripOutcome {
    let ctx = ui.ctx().clone();
    let full = ui.max_rect();
    let h = full.height().max(STRIP_MIN_H);
    let mut painter = ui.painter().clone();
    painter.multiply_opacity(oled_dim);

    // ---- background & border -----------------------------------------------
    let pure_black = cfg.oled.enabled && cfg.oled.pure_black;
    let design = theme::design_tokens(cfg.appearance.design, pure_black);
    let bg_a = if pure_black {
        255
    } else {
        (design.effective_bg_alpha(cfg.appearance.bg_opacity) * 255.0).round() as u8
    };
    let bg_col = if pure_black {
        Color32::from_rgba_unmultiplied(0, 0, 0, bg_a)
    } else {
        let base = theme::lerp(design.window_bg, design.tile_rgb, 0.5);
        Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), bg_a)
    };
    let default_radius = match cfg.strip.dock {
        StripDock::Float => (h * 0.32).clamp(6.0, 12.0),
        StripDock::Top | StripDock::Bottom => 4.0,
    };
    let radius = match design.strip_radius_override {
        Some(r) if r > 50.0 => match cfg.strip.dock {
            StripDock::Float => h * 0.5,
            StripDock::Top | StripDock::Bottom => 6.0,
        },
        Some(r) => r.min(h * 0.5),
        None => default_radius,
    };
    let rounding = CornerRadius::same(radius.round() as u8);
    let mut border_col = design.tile_border_color(&cfg.appearance, pure_black);
    if !pure_black && design.border_alpha_scale > 0.0 && border_col.a() < 22 {
        border_col = Color32::from_rgba_unmultiplied(
            design.border_tint.r(),
            design.border_tint.g(),
            design.border_tint.b(),
            22,
        );
    }
    let frame_rect = full.shrink(0.5);
    painter.rect_filled(frame_rect, rounding, bg_col);
    design.paint_tile_chrome(
        &painter,
        frame_rect,
        radius.round() as u8,
        border_col,
        1.0,
        false,
    );

    // ---- background interaction (drag, double-click, context menu) ---------
    let bg_resp = ui.interact(full, Id::unique("strip_bg"), Sense::click_and_drag());
    let mut exit_strip = false;
    if bg_resp.drag_started() && cfg.strip.dock == StripDock::Float && !click_through {
        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
    }
    if bg_resp.double_clicked() && !click_through {
        exit_strip = true;
    }

    // ---- measure items -----------------------------------------------------
    let items = items.0;
    let font_px = (h * 0.42).clamp(10.0, 16.0);
    let label_px = (font_px * 0.86).clamp(9.0, 14.0);
    let font_val = FontId::proportional(font_px);
    let font_lbl = FontId::proportional(label_px);

    let ps = design.strip_pad_scale;
    let pad_x = (h * 0.32 * ps).clamp(5.0, 14.0);
    let pill_pad_x = (h * 0.22 * ps).clamp(3.5, 11.0);
    let seg_gap = (h * 0.16 * ps).clamp(3.0, 8.5);
    let sep_gap = (h * 0.28 * ps).clamp(4.0, 13.0);
    let dot_r = (h * 0.095).clamp(2.4, 3.8);
    let tri_sz = (font_px * 0.56).clamp(5.5, 8.5);
    let expand_btn_w = (h * 0.72).clamp(18.0, 26.0);

    // Pre-layout every item so we know exact widths for auto-sizing & drawing.
    struct LaidItem {
        item: StripItem,
        lbl_galley: std::sync::Arc<egui::Galley>,
        segs: Vec<LaidSeg>,
        width: f32,
    }
    enum LaidSeg {
        Text(std::sync::Arc<egui::Galley>, Color32),
        Tri { up: bool, color: Color32, w: f32 },
    }

    let mut laid: Vec<LaidItem> = Vec::with_capacity(items.len());
    for it in items {
        let lbl_galley = painter.layout_no_wrap(it.label.to_owned(), font_lbl.clone(), design.dim);
        let mut w = pill_pad_x * 2.0 + dot_r * 2.0 + seg_gap + lbl_galley.size().x;
        let mut segs = Vec::with_capacity(it.segments.len());
        for seg in &it.segments {
            match seg {
                Segment::Text(s, col) => {
                    let g = painter.layout_no_wrap(s.clone(), font_val.clone(), *col);
                    w += seg_gap + g.size().x;
                    segs.push(LaidSeg::Text(g, *col));
                }
                Segment::Tri { up, color } => {
                    w += seg_gap + tri_sz;
                    segs.push(LaidSeg::Tri {
                        up: *up,
                        color: *color,
                        w: tri_sz,
                    });
                }
            }
        }
        laid.push(LaidItem {
            item: it,
            lbl_galley,
            segs,
            width: w,
        });
    }

    let content_w = if laid.is_empty() {
        let g = painter.layout_no_wrap("Mapulse".into(), font_val.clone(), DIM);
        g.size().x + pad_x * 2.0
    } else {
        laid.iter().map(|l| l.width).sum::<f32>() + (laid.len().saturating_sub(1) as f32) * sep_gap
    };
    let raw_total_w = pad_x + content_w + sep_gap + expand_btn_w + pad_x * 0.5;
    let target_width = quantize_width(raw_total_w, max_width);

    // ---- paint pills -------------------------------------------------------
    let cy = full.center().y;
    let mut x = full.left() + pad_x;
    let pill_h = (h - 6.0).max(16.0);
    let pill_r = match design.strip_radius_override {
        Some(r) if r > 50.0 => pill_h * 0.5,
        Some(r) => r.min(pill_h * 0.5),
        None => (pill_h * 0.32).clamp(4.0, 8.0),
    };
    let pill_rounding = CornerRadius::same(pill_r.round() as u8);
    let max_x = full.right() - expand_btn_w - pad_x * 0.7;

    if laid.is_empty() {
        painter.text(
            pos2(x, cy),
            Align2::LEFT_CENTER,
            "Mapulse",
            font_val.clone(),
            DIM,
        );
    } else {
        for (idx, l) in laid.iter().enumerate() {
            if idx > 0 {
                let sep_x = x - sep_gap * 0.5;
                if sep_x < max_x {
                    painter.line_segment(
                        [
                            pos2(sep_x, cy - pill_h * 0.32),
                            pos2(sep_x, cy + pill_h * 0.32),
                        ],
                        Stroke::new(1.0, Color32::from_white_alpha(26)),
                    );
                }
            }
            let pill_rect = Rect::from_min_size(pos2(x, cy - pill_h * 0.5), vec2(l.width, pill_h));
            if pill_rect.left() >= max_x {
                break;
            }
            if l.item.alert_level > 0.0 {
                let al = l.item.alert_level.clamp(0.0, 1.0);
                let fill = l.item.alert_color.gamma_multiply(0.14 + 0.16 * al);
                let stroke = l.item.alert_color.gamma_multiply(0.45 + 0.45 * al);
                painter.rect(
                    pill_rect,
                    pill_rounding,
                    fill,
                    Stroke::new(design.border_width, stroke),
                    StrokeKind::Inside,
                );
            } else if design.strip_pill_fill_alpha > 0 && !pure_black {
                painter.rect_filled(
                    pill_rect,
                    pill_rounding,
                    Color32::from_white_alpha(design.strip_pill_fill_alpha),
                );
            }
            let mut cx = x + pill_pad_x;
            if design.strip_square_dots {
                let sq = Rect::from_center_size(pos2(cx + dot_r, cy), Vec2::splat(dot_r * 1.9));
                painter.rect_filled(sq, 0, l.item.dot);
            } else {
                painter.circle_filled(pos2(cx + dot_r, cy), dot_r, l.item.dot);
            }
            cx += dot_r * 2.0 + seg_gap;

            let ly = cy - l.lbl_galley.size().y * 0.5;
            painter.galley(pos2(cx, ly), l.lbl_galley.clone(), design.dim);
            cx += l.lbl_galley.size().x;

            for seg in &l.segs {
                cx += seg_gap;
                match seg {
                    LaidSeg::Text(g, col) => {
                        let ty = cy - g.size().y * 0.5;
                        painter.galley(pos2(cx, ty), g.clone(), *col);
                        cx += g.size().x;
                    }
                    LaidSeg::Tri { up, color, w } => {
                        paint_triangle(&painter, pos2(cx + *w * 0.5, cy), *w * 0.45, *up, *color);
                        cx += *w;
                    }
                }
            }

            if !l.item.tooltip.is_empty() && !click_through {
                let resp = ui.interact(
                    pill_rect.intersect(full),
                    Id::unique(("strip_pill", idx)),
                    Sense::hover(),
                );
                resp.on_hover_text(&l.item.tooltip);
            }

            x += l.width + sep_gap;
        }
    }

    // ---- painted expand button on the right edge ---------------------------
    let exp_size = (h - 8.0).clamp(14.0, 22.0);
    let exp_rect = Rect::from_center_size(
        pos2(full.right() - pad_x * 0.5 - expand_btn_w * 0.5, cy),
        vec2(exp_size, exp_size),
    );
    crate::interact::register_rect(&ctx, exp_rect);
    let exp_resp = ui.interact(exp_rect, Id::unique("strip_expand"), Sense::click());
    if exp_resp.hovered() {
        ctx.set_cursor_icon(CursorIcon::PointingHand);
        painter.rect_filled(
            exp_rect,
            CornerRadius::same(4),
            Color32::from_white_alpha(24),
        );
    }
    paint_expand_icon(
        &painter,
        exp_rect.shrink(exp_size * 0.24),
        if exp_resp.hovered() {
            design.text
        } else {
            design.dim
        },
    );
    if exp_resp.clicked() {
        exit_strip = true;
    }
    exp_resp.on_hover_text("Exit compact strip mode (or double-click)");

    // Context menu on right-click anywhere on the strip.
    bg_resp.context_menu(on_context_menu);

    StripOutcome {
        exit_strip,
        target_width,
    }
}

/// Paint a crisp small equilateral-ish triangle pointing up or down.
fn paint_triangle(painter: &egui::Painter, center: Pos2, r: f32, up: bool, color: Color32) {
    let pts = if up {
        vec![
            pos2(center.x, center.y - r),
            pos2(center.x + r * 0.95, center.y + r * 0.8),
            pos2(center.x - r * 0.95, center.y + r * 0.8),
        ]
    } else {
        vec![
            pos2(center.x - r * 0.95, center.y - r * 0.8),
            pos2(center.x + r * 0.95, center.y - r * 0.8),
            pos2(center.x, center.y + r),
        ]
    };
    painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// Paint a vector "expand to dashboard" icon (two outward corner chevrons).
fn paint_expand_icon(painter: &egui::Painter, r: Rect, color: Color32) {
    let stroke = Stroke::new(1.3, color);
    let arm = (r.width().min(r.height()) * 0.44).max(2.5);
    // top-right corner arrow
    let tr = r.right_top();
    painter.line_segment([pos2(tr.x - arm, tr.y), tr], stroke);
    painter.line_segment([tr, pos2(tr.x, tr.y + arm)], stroke);
    // bottom-left corner arrow
    let bl = r.left_bottom();
    painter.line_segment([pos2(bl.x + arm, bl.y), bl], stroke);
    painter.line_segment([bl, pos2(bl.x, bl.y - arm)], stroke);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{STRIP_HEIGHT_MAX, STRIP_HEIGHT_MIN, StripCfg};

    #[test]
    fn compact_rate_formatting() {
        assert_eq!(fmt_compact_rate(0.0), "0K");
        assert_eq!(fmt_compact_rate(512.0), "0K");
        assert_eq!(fmt_compact_rate(140.0 * 1024.0), "140K");
        assert_eq!(fmt_compact_rate(1.25 * 1024.0 * 1024.0), "1.2M");
        assert_eq!(fmt_compact_rate(24.0 * 1024.0 * 1024.0), "24M");
        assert_eq!(fmt_compact_rate(1.5 * 1024.0 * 1024.0 * 1024.0), "1.5G");
    }

    #[test]
    fn compact_watts_and_rpm() {
        assert_eq!(fmt_compact_watts(65.4), "65W");
        assert_eq!(fmt_compact_watts(-3.0), "0W");
        assert_eq!(fmt_compact_rpm(1240.2), "1240");
        assert_eq!(fmt_compact_rpm(-1.0), "0");
    }

    #[test]
    fn quantize_width_rounds_and_clamps() {
        assert_eq!(quantize_width(100.0, 1920.0), MIN_STRIP_W);
        assert_eq!(quantize_width(241.0, 1920.0), 248.0);
        assert_eq!(quantize_width(248.0, 1920.0), 248.0);
        assert_eq!(quantize_width(2000.0, 1920.0), MAX_STRIP_W);
        assert_eq!(quantize_width(900.0, 800.0), 800.0);
    }

    #[test]
    fn dock_position_math() {
        let work = [0.0, 0.0, 1920.0, 1040.0];
        assert_eq!(dock_position(work, 400.0, 30.0, StripDock::Float), None);
        assert_eq!(
            dock_position(work, 400.0, 30.0, StripDock::Top),
            Some([760.0, 0.0])
        );
        assert_eq!(
            dock_position(work, 400.0, 30.0, StripDock::Bottom),
            Some([760.0, 1010.0])
        );
        // Secondary offset work area (e.g. top taskbar of 40 px)
        let offset_work = [100.0, 40.0, 1280.0, 720.0];
        assert_eq!(
            dock_position(offset_work, 280.0, 32.0, StripDock::Top),
            Some([600.0, 40.0])
        );
        assert_eq!(
            dock_position(offset_work, 280.0, 32.0, StripDock::Bottom),
            Some([600.0, 728.0])
        );
    }

    #[test]
    fn strip_cfg_defaults_and_clamping() {
        let mut s = StripCfg::default();
        assert!(!s.enabled);
        assert_eq!(s.height, 30.0);
        assert_eq!(s.dock, StripDock::Float);
        assert_eq!(
            s.metrics,
            vec![
                StripMetric::CpuTemp,
                StripMetric::CpuLoad,
                StripMetric::GpuTemp,
                StripMetric::GpuLoad,
                StripMetric::Ram,
                StripMetric::Net,
            ]
        );
        s.height = 10.0;
        assert_eq!(s.clamped_height(), STRIP_HEIGHT_MIN);
        s.height = 99.0;
        assert_eq!(s.clamped_height(), STRIP_HEIGHT_MAX);
    }
}
