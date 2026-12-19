//! UPS tile: status chip, headline numbers, estimates, temperature trend.
//! Reads the UPS thread's snapshot; no polling of its own.

use super::*;
use crate::ups::{self, State};

/// Vector UPS: a tower with a small display and a lightning bolt.
pub fn icon(p: &Painter, c: Pos2, s: f32, color: Color32) {
    let body = Rect::from_center_size(c, vec2(s * 0.62, s));
    p.rect_stroke(
        body,
        s * 0.1,
        egui::Stroke::new((s * 0.08).max(1.2), color),
        egui::StrokeKind::Inside,
    );
    let scr = Rect::from_min_size(
        body.min + vec2(s * 0.14, s * 0.14),
        vec2(s * 0.34, s * 0.16),
    );
    p.rect_filled(scr, s * 0.03, color.gamma_multiply(0.55));
    let o = pos2(c.x, c.y + s * 0.14);
    let at = |x: f32, y: f32| o + vec2(s * x, s * y);
    // 0 tip, 1 left point, 2 inner left, 3 bottom tip, 4 right point, 5 inner right
    let bolt = [
        at(0.04, -0.2),
        at(-0.12, 0.03),
        at(-0.01, 0.03),
        at(-0.05, 0.22),
        at(0.12, -0.02),
        at(0.01, -0.02),
    ];
    // The bolt is concave, so fill two convex halves that meet on the waist
    // (2–5). One quad used to be (tip, inner left, right point, inner right):
    // the edges through the tip turn almost 180°, and egui's fill feather
    // (miter length 1 / sin² of that turn) grew a vertical spike out past
    // the top and bottom of the outline.
    let fill = |pts: [Pos2; 4]| {
        p.add(egui::Shape::convex_polygon(
            pts.to_vec(),
            color,
            egui::Stroke::NONE,
        ));
    };
    fill([bolt[0], bolt[1], bolt[2], bolt[5]]);
    fill([bolt[2], bolt[3], bolt[4], bolt[5]]);
    // The halves only share that edge, and the fill is inset by the feather,
    // which leaves a hairline crack. A strip across the waist covers it and
    // stays inside the bolt.
    let waist = bolt[5] - bolt[2];
    let len = waist.x.hypot(waist.y).max(0.001);
    let n = vec2(waist.y, -waist.x) / len * (s * 0.07);
    let a = bolt[2] + waist * 0.18;
    let b = bolt[2] + waist * 0.82;
    fill([a + n, b + n, b - n, a - n]);
}

fn chip(p: &Painter, right_top: Pos2, text: &str, col: Color32, k: f32) -> f32 {
    let g = p.layout_no_wrap(text.into(), ui_font((10.5 * k).clamp(9.0, 13.0)), col);
    let sz = g.size() + vec2(14.0 * k, 6.0 * k);
    let r = Rect::from_min_size(pos2(right_top.x - sz.x, right_top.y), sz);
    p.rect_filled(r, sz.y * 0.5, col.gamma_multiply(0.16));
    p.rect_stroke(
        r,
        sz.y * 0.5,
        egui::Stroke::new(1.0, col.gamma_multiply(0.7)),
        egui::StrokeKind::Inside,
    );
    p.galley(r.center() - g.size() * 0.5, g, col);
    sz.y
}

fn mins(m: f32) -> String {
    if m >= 90.0 {
        format!("{:.0} h {:02.0} min", (m / 60.0).floor(), m % 60.0)
    } else {
        format!("{m:.0} min")
    }
}

pub(super) fn ups(p: &Painter, body: Rect, c: &mut Ctx) -> Option<String> {
    let k = c.k;
    let sn = ups::snap()?;
    let cfg = &c.cfg.ups;
    let r = match (sn.state, sn.last) {
        (State::Ok, Some(r)) => r,
        (st, _) => {
            let (msg, hint) = match st {
                State::Off if cfg.source == ups::SourceKind::Off => {
                    ("UPS monitoring is off", "Turn it on in Settings, UPS")
                }
                State::Lost => ("UPS not answering", "Check the USB cable; retrying"),
                State::NotFound => (
                    "No UPS found",
                    "USB Megatec (MEC0003) or a NUT server; see Settings, UPS",
                ),
                _ => ("Looking for a UPS", ""),
            };
            let s = (body.height() * 0.35).min(40.0 * k);
            icon(p, body.center() - vec2(0.0, s * 0.45), s, DIM);
            p.text(
                body.center() + vec2(0.0, s * 0.35),
                Align2::CENTER_TOP,
                msg,
                ui_font(12.0 * k),
                DIM,
            );
            return (!hint.is_empty()).then(|| hint.to_string());
        }
    };
    let e = ups::estimate(cfg, &sn.info, &r);
    let th = &c.cfg.thresholds;
    let (word, lvl) = ups::status(&r);
    let scol = [GOOD, WARM, CRIT][lvl as usize];

    // header: icon + chip on the right, runtime on the left
    let ih = (20.0 * k).clamp(14.0, 30.0);
    icon(
        p,
        pos2(body.left() + ih * 0.35, body.top() + ih * 0.5),
        ih,
        scol,
    );
    let chip_h = chip(p, body.right_top(), word, scol, k);
    if let Some((m, measured)) = e.runtime_min {
        let t = if measured {
            format!("{} runtime", mins(m))
        } else {
            format!("~{} runtime (est.)", mins(m))
        };
        widgets::text_fit(
            p,
            pos2(body.left() + ih * 0.9, body.top() + ih * 0.5),
            Align2::LEFT_CENTER,
            &t,
            ui_font((11.0 * k).clamp(9.0, 14.0)),
            DIM.gamma_multiply(c.labels.max(0.5)),
            body.width() * 0.5,
        );
    }
    let mut y = body.top() + ih.max(chip_h) + 8.0 * k;

    let tcol = |t: f32| {
        if t >= cfg.temp_crit {
            CRIT
        } else if t >= cfg.temp_warn {
            WARM
        } else {
            COOL
        }
    };
    let lcol = |l: f32| {
        if l >= cfg.load_crit {
            CRIT
        } else if l >= cfg.load_warn {
            WARM
        } else {
            load_color(th, l)
        }
    };
    let mut stats = vec![
        Stat {
            label: "IN",
            value: format!("{:.0} V", r.in_v),
            color: if r.flags.on_battery() { CRIT } else { GOOD },
        },
        Stat {
            label: "OUT",
            value: format!("{:.0} V", r.out_v),
            color: ACCENT,
        },
        Stat {
            label: "LOAD",
            value: format!("{:.0}%", r.load),
            color: lcol(r.load),
        },
    ];
    if let Some((ch, measured)) = e.charge {
        stats.push(Stat {
            label: if measured { "BATTERY" } else { "BATT EST" },
            value: format!("{ch:.0}%"),
            color: if ch < 30.0 {
                CRIT
            } else if ch < 60.0 {
                WARM
            } else {
                GOOD
            },
        });
    }
    if let Some(t) = r.temp {
        stats.push(Stat {
            label: "TEMP",
            value: fmt_temp(c.cfg, t),
            color: tcol(t),
        });
    }
    let sr = Rect::from_min_max(pos2(body.left(), y), body.max);
    y += super::oc::strip(p, sr, &stats, k, c.labels) + 8.0 * k;

    let mut rows = vec![
        Row::new("Load W (est.)", format!("~{:.0} W", e.w), ACCENT),
        Row::new("Load VA (est.)", format!("~{:.0} VA", e.va), ACCENT),
        Row::new("Battery", format!("{:.1} V", r.batt_v), GOOD),
        Row::new("Frequency", format!("{:.1} Hz", r.hz), COOL),
    ];
    if let Some(f) = r.fault_v {
        rows.push(Row::new("Last glitch", format!("{f:.0} V"), DIM));
    }
    rows.push(Row::new(
        "Beeper",
        if r.flags.beeper() { "On" } else { "Off" }.into(),
        if r.flags.beeper() { GOOD } else { DIM },
    ));
    if r.flags.avr() {
        rows.push(Row::new("AVR", "Active".into(), WARM));
    }
    if let Some(o) = &sn.test {
        let (t, col) = match o {
            ups::TestOutcome::Passed(_) => ("Passed", GOOD),
            ups::TestOutcome::Failed(_) => ("Failed", CRIT),
            ups::TestOutcome::Unknown(_) => ("No result", WARM),
        };
        rows.push(Row::new("Self-test", t.into(), col));
    } else if sn.testing {
        rows.push(Row::new("Self-test", "Running".into(), WARM));
    }

    // leave room for the temperature trend when the tile is tall enough
    let spark_h = (36.0 * k).min(body.height() * 0.22);
    let rest = body.bottom() - y;
    let need_rows = rows
        .len()
        .div_ceil(if body.width() >= 300.0 { 2 } else { 1 }) as f32
        * ROW_H
        * k;
    let show_spark = sn.temp.len() >= 10 && rest > need_rows + spark_h + 6.0 * k;
    let rows_bottom = if show_spark {
        body.bottom() - spark_h - 6.0 * k
    } else {
        body.bottom()
    };
    if rows_bottom - y > ROW_H * k * 0.8 {
        let rr = Rect::from_min_max(pos2(body.left(), y), pos2(body.right(), rows_bottom));
        super::oc::columns(p, rr, rows, c);
    }
    if show_spark {
        let r2 = Rect::from_min_max(pos2(body.left(), body.bottom() - spark_h), body.max);
        let max = sn.temp.max().max(cfg.temp_warn);
        widgets::sparkline_styled(
            p,
            r2,
            &sn.temp,
            max,
            tcol(r.temp.unwrap_or(0.0)),
            c.design.spark_fill_alpha,
            c.design.spark_stroke_w,
        );
    }
    Some(
        "Load % comes from the UPS. W and VA are estimates from it; battery % and runtime are estimated unless the UPS reports them. Details: Settings, UPS."
            .into(),
    )
}

/// Both bolt halves must be strictly convex, and no corner sharp enough
/// for egui's fill feather to throw a spike. The old third quad (tip,
/// inner left, right point, inner right) turns almost 180° at the tip.
#[cfg(test)]
mod tests {
    use super::*;

    fn cross(a: Pos2, b: Pos2, c: Pos2) -> f32 {
        let ab = b - a;
        let bc = c - b;
        ab.x * bc.y - ab.y * bc.x
    }

    fn strictly_convex(pts: &[Pos2]) -> bool {
        let n = pts.len();
        let mut sign = 0.0f32;
        for i in 0..n {
            let z = cross(pts[i], pts[(i + 1) % n], pts[(i + 2) % n]);
            if z.abs() < 1e-4 {
                return false;
            }
            if sign == 0.0 {
                sign = z.signum();
            } else if z.signum() != sign {
                return false;
            }
        }
        true
    }

    /// Length of the miter egui uses to feather a filled corner.
    /// A value around 40 is a ~20px spike at the default feather.
    fn miter_len(prev: Pos2, p: Pos2, next: Pos2) -> f32 {
        let n0 = (p - prev).normalized().rot90();
        let n1 = (next - p).normalized().rot90();
        let normal = (n0 + n1) * 0.5;
        let length_sq = normal.length_sq().max(1e-8);
        (normal / length_sq).length()
    }

    fn max_miter(pts: &[Pos2]) -> f32 {
        let n = pts.len();
        (0..n)
            .map(|i| miter_len(pts[(i + n - 1) % n], pts[i], pts[(i + 1) % n]))
            .fold(0.0, f32::max)
    }

    fn bolt() -> [Pos2; 6] {
        let o = pos2(0.0, 0.14);
        let at = |x: f32, y: f32| o + vec2(x, y);
        [
            at(0.04, -0.2),
            at(-0.12, 0.03),
            at(-0.01, 0.03),
            at(-0.05, 0.22),
            at(0.12, -0.02),
            at(0.01, -0.02),
        ]
    }

    #[test]
    fn bolt_halves_stay_inside_the_feather() {
        let bolt = bolt();
        let upper = [bolt[0], bolt[1], bolt[2], bolt[5]];
        let lower = [bolt[2], bolt[3], bolt[4], bolt[5]];
        assert!(strictly_convex(&upper));
        assert!(strictly_convex(&lower));
        assert!(max_miter(&upper) < 6.0, "{}", max_miter(&upper));
        assert!(max_miter(&lower) < 6.0, "{}", max_miter(&lower));
        let old = [bolt[0], bolt[2], bolt[4], bolt[5]];
        assert!(max_miter(&old) > 15.0, "{}", max_miter(&old));
    }
}
