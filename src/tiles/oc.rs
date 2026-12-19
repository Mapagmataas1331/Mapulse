//! Overclocker tiles: dense CPU / GPU detail and a power budget.
//!
//! Each tile is a strip of headline numbers (small coloured label above a
//! big value), then label/value rows in one or two columns, then a footer
//! (per-thread load bars, GPU clock limiters, power split). Everything is
//! read straight from the store: no extra polling, no extra state except
//! the power history (one small ring buffer).

use super::*;
use crate::sensors::limits;

/// Headline numbers across the top of a tile. Returns the height used.
pub(super) fn strip(
    p: &Painter,
    r: Rect,
    stats: &[Stat],
    k: f32,
    labels: f32,
    d: &DesignTokens,
) -> f32 {
    if stats.is_empty() || r.width() < 40.0 {
        return 0.0;
    }
    let n = stats.len() as f32;
    let col_w = r.width() / n;
    let lf = (10.5 * k).clamp(9.0, 13.0);
    let gap = (lf * 0.35).max(3.0);
    // one value size for all columns: the widest of the formats must fit
    let mut fs = (19.0 * k).clamp(13.0, 30.0);
    let widest = stats
        .iter()
        .map(|st| super::reading_width(p, &super::widest_digits(&st.value), fs))
        .fold(0.0, f32::max);
    if widest > col_w - 8.0 {
        fs = (fs * (col_w - 8.0) / widest).max(9.0);
    }
    let vy = r.top() + lf * 1.2 + gap;
    for (i, st) in stats.iter().enumerate() {
        let x = r.left() + col_w * i as f32;
        if labels > 0.01 {
            p.text(
                pos2(x, r.top()),
                Align2::LEFT_TOP,
                st.label,
                ui_font(lf),
                st.color.gamma_multiply(labels),
            );
        }
        let (num, unit) = widgets::split_reading(&st.value);
        widgets::paint_reading(
            p,
            pos2(x, vy),
            Align2::LEFT_TOP,
            num,
            unit,
            num_font(fs),
            num_font(fs),
            d.text,
            d.text,
            col_w - 8.0,
        );
    }
    (vy - r.top()) + fs * 1.15
}

/// Rows in `cols` columns (filled top to bottom, then left to right).
pub(super) fn columns(p: &Painter, r: Rect, rows: Vec<Row>, c: &mut Ctx) {
    if rows.is_empty() {
        return;
    }
    let gap = 18.0 * c.k;
    let cols = if r.width() >= 300.0 && rows.len() >= 4 || r.width() >= 250.0 && rows.len() >= 5 {
        2
    } else {
        1
    };
    let per = rows.len().div_ceil(cols);
    let w = (r.width() - gap * (cols - 1) as f32) / cols as f32;
    // same row height in every column, top-aligned, so the rows line up
    let rh = (r.height() / per as f32).min(ROW_H * c.k);
    let mut it = rows.into_iter();
    for i in 0..cols {
        let chunk: Vec<Row> = it.by_ref().take(per).collect();
        let x = r.left() + i as f32 * (w + gap);
        let cr = Rect::from_min_size(pos2(x, r.top()), vec2(w, rh * chunk.len() as f32));
        paint_rows(p, cr, &chunk, c);
    }
}

fn sep(p: &Painter, r: Rect, y: f32) {
    p.line_segment(
        [pos2(r.left(), y), pos2(r.right(), y)],
        egui::Stroke::new(1.0, Color32::from_white_alpha(14)),
    );
}

fn watts(v: f32) -> String {
    if v < 10.0 {
        format!("{v:.1} W")
    } else {
        format!("{v:.0} W")
    }
}

fn volts(v: f32) -> String {
    format!("{v:.3} V")
}

/// Clock sensors of the individual CPU cores (not bus / effective).
fn core_clocks(s: &Store) -> (f32, f32, usize) {
    let (mut lo, mut hi, mut n) = (f32::MAX, 0.0f32, 0);
    for x in s.fresh() {
        if x.kind != Kind::Clock {
            continue;
        }
        let nm = x.name.as_str();
        let core = nm.starts_with("CPU Core #")
            || nm.starts_with("Core #") && !nm.contains("Effective")
            || nm.starts_with("P-Core #")
            || nm.starts_with("E-Core #")
            || (nm.starts_with("Core ") && nm.ends_with("Clock") && !nm.contains("Effective"));
        if core && x.value > 0.0 {
            lo = lo.min(x.value);
            hi = hi.max(x.value);
            n += 1;
        }
    }
    (lo, hi, n)
}

/// Hottest individual core temperature, if cores are reported.
fn core_max_temp(s: &Store) -> Option<f32> {
    s.fresh()
        .filter(|x| {
            x.kind == Kind::Temperature
                && (x.name.starts_with("CPU Core #") || x.name.starts_with("Core #"))
                && !x.name.contains("Distance")
        })
        .map(|x| x.value)
        .reduce(f32::max)
}

pub(super) fn cpu_detail(p: &Painter, body: Rect, c: &mut Ctx) -> Option<String> {
    let s = c.store;
    let th = &c.cfg.thresholds;
    let load = s.val(Role::CpuLoad);
    let temp = s.val(Role::CpuTemp);
    let mut stats = vec![Stat {
        label: "LOAD",
        value: load.map_or("—".into(), |v| format!("{v:.0}%")),
        color: load.map_or(c.design.dim, |v| c.design.load_color(th, v)),
    }];
    let (lo, hi, n) = core_clocks(s);
    let eff = s.val(Role::CpuClock);
    stats.push(Stat {
        label: "CLOCK",
        value: match (eff, n) {
            (Some(v), _) => fmt_clock(v),
            (None, n) if n > 0 => fmt_clock(hi),
            _ => "—".into(),
        },
        color: c.design.cool,
    });
    stats.push(Stat {
        label: "TEMP",
        value: temp.map_or("—".into(), |v| fmt_temp(c.cfg, v)),
        color: temp.map_or(c.design.dim, |v| c.design.temp_color(th, v)),
    });
    if let Some(w) = s.val(Role::CpuPower) {
        stats.push(Stat {
            label: "POWER",
            value: watts(w),
            color: c.design.accent,
        });
    }
    let used = strip(p, body, &stats, c.k, c.labels, &c.design);

    let mut rows = Vec::new();
    if n > 0 {
        let v = if hi - lo < 15.0 {
            fmt_clock(hi)
        } else {
            format!("{:.2}–{:.2} GHz", lo / 1000.0, hi / 1000.0)
        };
        rows.push(Row::new(&format!("{n} cores"), v, c.design.cool));
    }
    if let Some(v) = s.val(Role::CpuVcore) {
        rows.push(Row::new("Vcore", volts(v), c.design.warm));
    }
    if let Some(t) = core_max_temp(s) {
        rows.push(Row::new(
            "Hottest",
            fmt_temp(c.cfg, t),
            c.design.temp_color(th, t),
        ));
    }
    if let Some(w) = s
        .fresh()
        .find(|x| x.kind == Kind::Power && (x.name == "CPU Cores" || x.name == "Cores"))
        .map(|x| x.value)
    {
        rows.push(Row::new("Cores", watts(w), c.design.accent));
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

    // per-thread load bars at the bottom
    let threads: Vec<f32> = s
        .fresh()
        .filter(|x| x.id.starts_with("native/cpu/core/"))
        .map(|x| x.value)
        .collect();
    let rest = Rect::from_min_max(pos2(body.left(), body.top() + used + 6.0 * c.k), body.max);
    let foot_h = if threads.is_empty() || rest.height() < 60.0 {
        0.0
    } else {
        (rest.height() * 0.18).clamp(8.0, 18.0 * c.k)
    };
    if foot_h > 0.0 {
        let fr = Rect::from_min_max(pos2(rest.left(), rest.bottom() - foot_h), rest.max);
        cores(p, fr, &threads, c.cfg, &c.design);
    }
    let rr = Rect::from_min_max(
        rest.min,
        pos2(
            rest.right(),
            rest.bottom() - foot_h - if foot_h > 0.0 { 8.0 } else { 0.0 },
        ),
    );
    sep(p, body, rest.top() - 3.0 * c.k);
    columns(p, rr, rows, c);
    temp.is_none().then(|| missing_temp_hint(s))
}

/// Clock limiter pills: what holds the GPU back right now.
fn limiter_pills(p: &Painter, r: Rect, bits: u32, k: f32, d: &DesignTokens) {
    let items = [
        ("POWER", limits::POWER, d.warm),
        ("THERMAL", limits::THERMAL, d.crit),
        ("HW SLOW", limits::HW, d.crit),
        ("IDLE", limits::IDLE, d.cool),
    ];
    let fs = (9.5 * k).clamp(8.5, 12.0);
    let h = (fs * 1.7).min(r.height());
    let gap = 5.0 * k;
    let n = items.len() as f32;
    let w = (r.width() - gap * (n - 1.0)) / n;
    let y = r.center().y - h * 0.5;
    for (i, (name, bit, col)) in items.iter().enumerate() {
        let pr = Rect::from_min_size(pos2(r.left() + i as f32 * (w + gap), y), vec2(w, h));
        let on = bits & bit != 0;
        if on {
            p.rect_filled(pr, h * 0.5, col.gamma_multiply(0.22));
            p.rect_stroke(
                pr,
                h * 0.5,
                egui::Stroke::new(1.0, col.gamma_multiply(0.8)),
                egui::StrokeKind::Inside,
            );
        } else {
            p.rect_stroke(
                pr,
                h * 0.5,
                egui::Stroke::new(1.0, Color32::from_white_alpha(18)),
                egui::StrokeKind::Inside,
            );
        }
        widgets::text_fit(
            p,
            pr.center(),
            Align2::CENTER_CENTER,
            name,
            ui_font(fs),
            if on { *col } else { FAINT },
            w - 6.0,
        );
    }
}

pub(super) fn gpu_detail(p: &Painter, body: Rect, c: &mut Ctx) -> Option<String> {
    let s = c.store;
    let th = &c.cfg.thresholds;
    let load = s.val(Role::GpuLoad);
    let temp = s.val(Role::GpuTemp);
    let power = s.val(Role::GpuPower);
    let limit = s.val(Role::GpuPowerLimit).filter(|&l| l > 0.0);
    let mut stats = vec![
        Stat {
            label: "LOAD",
            value: load.map_or("—".into(), |v| format!("{v:.0}%")),
            color: load.map_or(c.design.dim, |v| c.design.load_color(th, v)),
        },
        Stat {
            label: "CORE",
            value: s.val(Role::GpuClock).map_or("—".into(), fmt_clock),
            color: c.design.cool,
        },
        Stat {
            label: "TEMP",
            value: temp.map_or("—".into(), |v| fmt_temp(c.cfg, v)),
            color: temp.map_or(c.design.dim, |v| c.design.temp_color(th, v)),
        },
    ];
    if let Some(w) = power {
        // colour by how close the board runs to its power limit
        let col = match limit {
            Some(l) if w / l > 0.97 => CRIT,
            Some(l) if w / l > 0.85 => WARM,
            _ => ACCENT,
        };
        stats.push(Stat {
            label: "POWER",
            value: watts(w),
            color: col,
        });
    }
    let used = strip(p, body, &stats, c.k, c.labels, &c.design);

    let mut rows = Vec::new();
    if let Some(v) = s.val(Role::GpuMemClock) {
        rows.push(Row::new("Memory", fmt_clock(v), c.design.cool));
    }
    if let (Some(w), Some(l)) = (power, limit) {
        rows.push(Row::new(
            "Limit",
            format!("{:.0}% of {l:.0} W", w / l * 100.0),
            if w / l > 0.97 { WARM } else { DIM },
        ));
    }
    if let Some(v) = s.val(Role::GpuVoltage) {
        rows.push(Row::new("Voltage", volts(v), c.design.warm));
    }
    if let Some(h) = s.role(Role::GpuHotspot) {
        rows.push(temp_row(c, "Hot spot", Some(h)));
    }
    if let Some(h) = s.role(Role::GpuMemTemp) {
        rows.push(temp_row(c, "Mem temp", Some(h)));
    }
    if let (Some(u), Some(t)) = (s.val(Role::GpuVramUsed), s.val(Role::GpuVramTotal)) {
        let gb = |v: f32| v / 1073741824.0;
        rows.push(Row::new(
            "VRAM",
            format!("{:.1}/{:.0} GB", gb(u), gb(t)),
            c.design.load_color(th, u / t.max(1.0) * 100.0),
        ));
    }
    if let Some(ps) = s.val(Role::GpuPState) {
        rows.push(Row::new("P-state", format!("P{ps:.0}"), c.design.dim));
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

    let rest = Rect::from_min_max(pos2(body.left(), body.top() + used + 6.0 * c.k), body.max);
    let bits = s.val(Role::GpuLimits).map(|v| v as u32);
    let foot_h = match bits {
        Some(_) if rest.height() >= 60.0 => (18.0 * c.k).min(rest.height() * 0.3),
        _ => 0.0,
    };
    if let Some(b) = bits
        && foot_h > 0.0
    {
        let fr = Rect::from_min_max(pos2(rest.left(), rest.bottom() - foot_h), rest.max);
        limiter_pills(p, fr, b, c.k, &c.design);
    }
    let rr = Rect::from_min_max(
        rest.min,
        pos2(
            rest.right(),
            rest.bottom() - foot_h - if foot_h > 0.0 { 8.0 } else { 0.0 },
        ),
    );
    sep(p, body, rest.top() - 3.0 * c.k);
    columns(p, rr, rows, c);
    load.is_none()
        .then(|| "No GPU source available".to_string())
}

/// Power budget: CPU package + GPU board (+ DRAM) as an estimate of what
/// the main components draw. Not a wall-power reading (no PSU, board, drive
/// or fan power), and labelled as such.
pub(super) fn power(p: &Painter, body: Rect, c: &mut Ctx) -> Option<String> {
    let s = c.store;
    let parts: Vec<(&str, f32, Color32)> = [
        ("CPU", s.role(Role::CpuPower), c.design.cool),
        ("GPU", s.role(Role::GpuPower), c.design.good),
        ("DRAM", s.role(Role::DramPower), c.design.accent),
    ]
    .into_iter()
    .filter_map(|(n, x, col)| x.map(|x| (n, x.value, col)))
    .collect();
    if parts.is_empty() {
        widgets::text(
            p,
            body.center(),
            Align2::CENTER_CENTER,
            "No power sensors",
            ui_font(12.0 * c.k),
            c.design.dim,
        );
        return Some("CPU package and GPU board power need the sensor service / NVML".into());
    }
    let total: f32 = parts.iter().map(|x| x.1).sum();
    // history of the total (raw readings, one per sample)
    let raw: f32 = [Role::CpuPower, Role::GpuPower, Role::DramPower]
        .iter()
        .filter_map(|&r| s.role(r).map(|x| x.target))
        .sum();
    if c.anim.power.0 != s.tick {
        c.anim.power.0 = s.tick;
        c.anim
            .power
            .1
            .configure_window(c.cfg.behavior.history_secs, c.cfg.behavior.refresh_ms);
        c.anim.power.1.push(raw);
    }

    let k = c.k;
    let gpu_limit = s.val(Role::GpuPowerLimit).filter(|&l| l > 0.0);
    let rows: Vec<Row> = parts
        .iter()
        .map(|(n, v, col)| {
            let label = match *n {
                "CPU" => "CPU package",
                "GPU" => "GPU board",
                _ => "DRAM",
            };
            let value = match (*n, gpu_limit) {
                ("GPU", Some(l)) => format!("{} / {l:.0} W", watts(*v).trim_end_matches(" W")),
                _ => watts(*v),
            };
            Row::new(label, value, *col)
        })
        .collect();
    let names: Vec<&str> = parts.iter().map(|x| x.0).collect();
    let note = format!("ESTIMATE · {}", names.join(" + "));
    let note_f = ui_font((10.0 * k).clamp(8.5, 12.0));
    let bh = (7.0 * k).clamp(4.0, 10.0);

    // wide tile: total + note on the left, legend rows on the right, the
    // split bar across the bottom; otherwise everything stacked
    let wide = body.width() > body.height() * 2.0 && body.width() > 260.0;
    let (left, right) = if wide {
        let lw = (body.width() * 0.4).min(200.0 * k);
        (
            Rect::from_min_max(
                body.min,
                pos2(body.left() + lw, body.bottom() - bh - 8.0 * k),
            ),
            Rect::from_min_max(
                pos2(body.left() + lw + 16.0 * k, body.top()),
                pos2(body.right(), body.bottom() - bh - 8.0 * k),
            ),
        )
    } else {
        (body, body)
    };
    let fs = (30.0 * k)
        .min(left.height() * if wide { 0.6 } else { 0.32 })
        .max(14.0);
    let g = p.layout_no_wrap(format!("{total:.0}"), num_font(fs), c.design.text);
    let ug = p.layout_no_wrap("W".into(), num_font(fs * 0.45), c.design.dim);
    let (_, nr) = widgets::ink_overhang(&g);
    let (ul, _) = widgets::ink_overhang(&ug);
    let gap = 3.0 + nr + ul;
    let gy = if wide {
        left.center().y - (g.size().y + 28.0 * k) * 0.5
    } else {
        left.top()
    };
    p.galley(pos2(left.left(), gy), g.clone(), c.design.text);
    p.galley(
        pos2(
            left.left() + g.size().x + gap,
            gy + g.size().y - ug.size().y * 1.2,
        ),
        ug,
        DIM,
    );
    if c.labels > 0.01 {
        if wide {
            // two short lines rather than one cut-off line
            let y = gy + g.size().y + 2.0;
            let r1 = widgets::text_fit(
                p,
                pos2(left.left(), y),
                Align2::LEFT_TOP,
                "ESTIMATE",
                note_f.clone(),
                DIM.gamma_multiply(c.labels),
                left.width(),
            );
            widgets::text_fit(
                p,
                pos2(left.left(), r1.bottom() + 1.0),
                Align2::LEFT_TOP,
                &names.join(" + "),
                note_f,
                FAINT.gamma_multiply(c.labels).lerp_to_gamma(DIM, 0.5),
                left.width(),
            );
        } else {
            widgets::text_fit(
                p,
                pos2(body.right(), gy + g.size().y * 0.5),
                Align2::RIGHT_CENTER,
                &note,
                note_f,
                DIM.gamma_multiply(c.labels),
                (body.width() - g.size().x - 40.0).max(30.0),
            );
        }
    }
    let bar_y = if wide {
        body.bottom() - bh
    } else {
        gy + g.size().y + 6.0 * k
    };
    let bar = Rect::from_min_size(pos2(body.left(), bar_y), vec2(body.width(), bh));
    p.rect_filled(bar, bh * 0.5, Color32::from_white_alpha(12));
    let mut x = bar.left();
    for (_, v, col) in &parts {
        let w = bar.width() * (v / total.max(0.1));
        if w >= 1.0 {
            let seg = Rect::from_min_size(pos2(x, bar_y), vec2(w, bh));
            p.rect_filled(seg.shrink2(vec2(0.5, 0.0)), bh * 0.5, *col);
        }
        x += w;
    }
    let rest = if wide {
        right
    } else {
        Rect::from_min_max(pos2(body.left(), bar.bottom() + 8.0 * k), body.max)
    };
    let rows_h = (rows.len() as f32 * ROW_H * k).min(rest.height());
    let spark_h = rest.height() - rows_h - 8.0;
    let top = if wide && spark_h <= 18.0 {
        rest.center().y - rows_h * 0.5
    } else {
        rest.top()
    };
    let rr = Rect::from_min_size(pos2(rest.left(), top), vec2(rest.width(), rows_h));
    paint_rows(p, rr, &rows, c);
    if spark_h > 18.0 {
        let gr = Rect::from_min_max(pos2(rest.left(), rr.bottom() + 8.0), rest.max);
        let max = c.anim.power.1.max().max(50.0) * 1.15;
        widgets::sparkline_for(p, gr, &c.anim.power.1, max, c.design.accent, &c.design);
    }
    None
}
