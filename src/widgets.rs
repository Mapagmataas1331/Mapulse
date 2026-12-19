//! Custom painted primitives: ring gauges, bars, sparklines, animated fans.
//! Everything is drawn with the painter directly (no layout passes).

use crate::sensors::History;
use egui::epaint::{Mesh, PathShape, Vertex, WHITE_UV};
use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, Vec2, pos2, vec2};
use std::f32::consts::{PI, TAU};

fn arc(c: Pos2, r: f32, a0: f32, a1: f32) -> Vec<Pos2> {
    let n = (((a1 - a0).abs() * r / 4.0).ceil() as usize).clamp(8, 96);
    (0..=n)
        .map(|i| {
            let a = a0 + (a1 - a0) * i as f32 / n as f32;
            c + Vec2::angled(a) * r
        })
        .collect()
}

/// 270° ring gauge, opening at the bottom.
pub fn ring(p: &Painter, c: Pos2, r: f32, thick: f32, frac: f32, color: Color32, track: Color32) {
    ring_styled(p, c, r, thick, frac, color, track, true);
}

#[allow(clippy::too_many_arguments)]
pub fn ring_styled(
    p: &Painter,
    c: Pos2,
    r: f32,
    thick: f32,
    frac: f32,
    color: Color32,
    track: Color32,
    round_caps: bool,
) {
    let start = 0.75 * PI;
    let sweep = 1.5 * PI;
    p.add(PathShape::line(
        arc(c, r, start, start + sweep),
        Stroke::new(thick, track),
    ));
    let f = frac.clamp(0.0, 1.0);
    if f > 0.003 {
        let end = start + sweep * f;
        p.add(PathShape::line(
            arc(c, r, start, end),
            Stroke::new(thick, color),
        ));
        if round_caps {
            p.circle_filled(c + Vec2::angled(start) * r, thick * 0.5, color);
            p.circle_filled(c + Vec2::angled(end) * r, thick * 0.5, color);
        }
    }
}

pub fn bar_styled(
    p: &Painter,
    rect: Rect,
    frac: f32,
    color: Color32,
    track: Color32,
    radius_frac: f32,
) {
    let r = (rect.height() * radius_frac.clamp(0.0, 0.5)) as u8;
    p.rect_filled(rect, r, track);
    let f = frac.clamp(0.0, 1.0);
    if f > 0.0 {
        let mut fill = rect;
        let min_w = if radius_frac > 0.01 {
            rect.height().min(rect.width())
        } else {
            2.0_f32.min(rect.width())
        };
        fill.set_width((rect.width() * f).max(min_w));
        p.rect_filled(fill, r, color);
    }
}

/// Vertical mini bar (per-core loads).
pub fn vbar_styled(
    p: &Painter,
    rect: Rect,
    frac: f32,
    color: Color32,
    track: Color32,
    radius_frac: f32,
) {
    let r = (rect.width() * radius_frac.clamp(0.0, 0.5)).min(3.0) as u8;
    p.rect_filled(rect, r, track);
    let f = frac.clamp(0.0, 1.0);
    if f > 0.01 {
        let h = (rect.height() * f).max(rect.width().min(2.0));
        let fill = Rect::from_min_max(pos2(rect.left(), rect.bottom() - h), rect.max);
        p.rect_filled(fill, r, color);
    }
}

/// Sparkline with a vertical gradient fill. `max` <= 0 means auto-scale.
pub fn sparkline_styled(
    p: &Painter,
    rect: Rect,
    h: &History,
    max: f32,
    color: Color32,
    fill_alpha: f32,
    stroke_w: f32,
) {
    let n = h.len();
    if n < 2 || rect.width() < 4.0 {
        return;
    }
    let max = if max > 0.0 {
        max
    } else {
        h.max().max(1e-6) * 1.15
    };
    let cap = h.cap().max(2);
    let dx = rect.width() / (cap - 1) as f32;
    let x0 = rect.right() - dx * (n - 1) as f32;
    let pts: Vec<Pos2> = h
        .iter()
        .enumerate()
        .map(|(i, v)| {
            pos2(
                x0 + dx * i as f32,
                rect.bottom() - (v / max).clamp(0.0, 1.0) * rect.height(),
            )
        })
        .collect();
    if fill_alpha > 0.005 {
        let mut mesh = Mesh::default();
        let top = color.gamma_multiply(fill_alpha.clamp(0.0, 1.0));
        let bot = color.gamma_multiply(0.0);
        for (i, pt) in pts.iter().enumerate() {
            mesh.vertices.push(Vertex {
                pos: *pt,
                uv: WHITE_UV,
                color: top,
            });
            mesh.vertices.push(Vertex {
                pos: pos2(pt.x, rect.bottom()),
                uv: WHITE_UV,
                color: bot,
            });
            if i > 0 {
                let b = (i as u32 - 1) * 2;
                mesh.add_triangle(b, b + 1, b + 2);
                mesh.add_triangle(b + 1, b + 3, b + 2);
            }
        }
        p.add(Shape::mesh(mesh));
    }
    p.add(PathShape::line(pts, Stroke::new(stroke_w.max(0.5), color)));
}

/// Style-aware 270° ring gauge driven by DesignTokens::bar_style.
pub fn ring_for(
    p: &Painter,
    c: Pos2,
    r: f32,
    thick: f32,
    frac: f32,
    color: Color32,
    d: &crate::theme::DesignTokens,
) {
    use crate::theme::BarStyle;
    let f = frac.clamp(0.0, 1.0);
    let start = 0.75 * PI;
    let sweep = 1.5 * PI;
    match d.bar_style {
        BarStyle::Smooth => {
            ring_styled(p, c, r, thick, f, color, d.track, d.ring_round_caps);
        }
        BarStyle::Hairline => {
            let tw = (thick * 0.55).clamp(1.5, 2.6);
            p.add(PathShape::line(
                arc(c, r, start, start + sweep),
                Stroke::new(tw, d.track),
            ));
            if f > 0.003 {
                let end = start + sweep * f;
                p.add(PathShape::line(
                    arc(c, r, start, end),
                    Stroke::new(tw + 0.4, color),
                ));
                p.circle_filled(
                    c + Vec2::angled(end) * r,
                    (tw * 1.35).clamp(2.2, 4.0),
                    color,
                );
            }
        }
        BarStyle::Segmented => {
            let segs: usize = if r >= 28.0 { 18 } else { 12 };
            let gap = 0.045;
            let seg_sweep = (sweep - gap * (segs.saturating_sub(1)) as f32) / segs as f32;
            let lit = (f * segs as f32).round() as usize;
            let tw = thick.clamp(2.5, 10.0);
            for i in 0..segs {
                let a0 = start + i as f32 * (seg_sweep + gap);
                let a1 = a0 + seg_sweep;
                let col = if i < lit && f > 0.003 { color } else { d.track };
                p.add(PathShape::line(arc(c, r, a0, a1), Stroke::new(tw, col)));
            }
            if r >= 18.0 {
                let tick_col = d.accent.gamma_multiply(0.45);
                let r_in = r + tw * 0.55;
                let r_out = r_in + (r * 0.1).clamp(2.0, 4.5);
                for ang in [0.75 * PI, 1.5 * PI, 2.25 * PI] {
                    let dir = Vec2::angled(ang);
                    p.line_segment(
                        [c + dir * r_in, c + dir * r_out],
                        Stroke::new(1.0, tick_col),
                    );
                }
            }
        }
        BarStyle::ThickPill => {
            let tw = (thick * 1.18).clamp(3.0, 14.0);
            p.add(PathShape::line(
                arc(c, r, start, start + sweep),
                Stroke::new(tw, d.track),
            ));
            if f > 0.003 {
                let end = start + sweep * f;
                p.add(PathShape::line(
                    arc(c, r, start, end),
                    Stroke::new(tw * 1.75, color.gamma_multiply(0.16)),
                ));
                p.add(PathShape::line(
                    arc(c, r, start, end),
                    Stroke::new(tw, color),
                ));
                p.circle_filled(c + Vec2::angled(start) * r, tw * 0.5, color);
                p.circle_filled(c + Vec2::angled(end) * r, tw * 0.5, color);
            }
        }
        BarStyle::Outlined => {
            let tw = (thick * 1.15).clamp(3.0, 14.0);
            p.add(PathShape::line(
                arc(c, r, start, start + sweep),
                Stroke::new(tw + 2.0, d.dim.gamma_multiply(0.65)),
            ));
            p.add(PathShape::line(
                arc(c, r, start, start + sweep),
                Stroke::new(tw, d.track),
            ));
            if f > 0.003 {
                let end = start + sweep * f;
                p.add(PathShape::line(
                    arc(c, r, start, end),
                    Stroke::new(tw, color),
                ));
            }
        }
    }
}

/// Style-aware horizontal progress bar driven by DesignTokens::bar_style.
pub fn bar_for(p: &Painter, rect: Rect, frac: f32, color: Color32, d: &crate::theme::DesignTokens) {
    use crate::theme::BarStyle;
    let f = frac.clamp(0.0, 1.0);
    if rect.width() < 2.0 || rect.height() < 1.0 {
        return;
    }
    match d.bar_style {
        BarStyle::Smooth => {
            bar_styled(p, rect, f, color, d.track, d.bar_radius_frac);
        }
        BarStyle::Hairline => {
            let cy = rect.center().y;
            let h = 2.0_f32.min(rect.height().max(1.5));
            let track_r = Rect::from_center_size(pos2(rect.center().x, cy), vec2(rect.width(), h));
            p.rect_filled(track_r, 1, d.track);
            if f > 0.0 {
                let w = (rect.width() * f).max(2.0).min(rect.width());
                let fill_r = Rect::from_min_size(track_r.min, vec2(w, h));
                p.rect_filled(fill_r, 1, color);
                p.circle_filled(pos2(fill_r.right(), cy), (h * 1.4).clamp(2.2, 3.2), color);
            }
        }
        BarStyle::Segmented => {
            let seg_w = (rect.height() * 1.1).clamp(4.0, 8.0);
            let gap = 2.0_f32;
            let count = ((rect.width() + gap) / (seg_w + gap)).floor().max(2.0) as usize;
            let actual_w = ((rect.width() - gap * (count - 1) as f32) / count as f32).max(1.5);
            let lit = if f > 0.005 {
                ((f * count as f32).ceil() as usize).clamp(1, count)
            } else {
                0
            };
            for i in 0..count {
                let x = rect.left() + i as f32 * (actual_w + gap);
                let sr = Rect::from_min_size(pos2(x, rect.top()), vec2(actual_w, rect.height()));
                let col = if i < lit { color } else { d.track };
                p.rect_filled(sr, 0, col);
            }
        }
        BarStyle::ThickPill => {
            let h = (rect.height() + 3.0).clamp(rect.height(), 10.0);
            let pr = Rect::from_center_size(rect.center(), vec2(rect.width(), h));
            let r = (h * 0.5).round() as u8;
            p.rect_filled(pr, r, d.track);
            if f > 0.0 {
                let mut fill = pr;
                fill.set_width((pr.width() * f).max(h.min(pr.width())));
                p.rect_filled(fill, r, color);
                if fill.width() > h * 1.4 {
                    let sheen = Rect::from_min_size(
                        pos2(fill.left() + h * 0.35, fill.top() + 1.0),
                        vec2((fill.width() - h * 0.7).max(0.0), (h * 0.25).max(1.0)),
                    );
                    p.rect_filled(sheen, 1, Color32::from_white_alpha(48));
                }
            }
        }
        BarStyle::Outlined => {
            let h = rect.height().max(5.0);
            let or = Rect::from_center_size(rect.center(), vec2(rect.width(), h));
            p.rect_filled(or, 0, d.track);
            if f > 0.0 {
                let inner = or.shrink(1.0);
                let mut fill = inner;
                fill.set_width((inner.width() * f).max(2.0_f32.min(inner.width())));
                p.rect_filled(fill, 0, color);
            }
            p.rect_stroke(
                or,
                0,
                Stroke::new(1.2, d.dim.gamma_multiply(0.9)),
                egui::StrokeKind::Inside,
            );
        }
    }
}

/// Style-aware vertical mini bar (per-core loads).
pub fn vbar_for(
    p: &Painter,
    rect: Rect,
    frac: f32,
    color: Color32,
    d: &crate::theme::DesignTokens,
) {
    use crate::theme::BarStyle;
    let f = frac.clamp(0.0, 1.0);
    match d.bar_style {
        BarStyle::Smooth => {
            vbar_styled(p, rect, f, color, d.track, d.bar_radius_frac);
        }
        BarStyle::Hairline => {
            let cx = rect.center().x;
            let w = 2.0_f32.min(rect.width().max(1.5));
            let tr = Rect::from_center_size(pos2(cx, rect.center().y), vec2(w, rect.height()));
            p.rect_filled(tr, 1, d.track);
            if f > 0.01 {
                let h = (rect.height() * f).max(2.0);
                let fr = Rect::from_min_max(pos2(tr.left(), tr.bottom() - h), tr.max);
                p.rect_filled(fr, 1, color);
                p.circle_filled(pos2(cx, fr.top()), 1.8, color);
            }
        }
        BarStyle::Segmented => {
            let seg_h = 3.0_f32;
            let gap = 1.5_f32;
            let count = ((rect.height() + gap) / (seg_h + gap)).floor().max(2.0) as usize;
            let actual_h = ((rect.height() - gap * (count - 1) as f32) / count as f32).max(1.5);
            let lit = if f > 0.01 {
                ((f * count as f32).ceil() as usize).clamp(1, count)
            } else {
                0
            };
            for i in 0..count {
                let y_bot = rect.bottom() - i as f32 * (actual_h + gap);
                let sr = Rect::from_min_max(
                    pos2(rect.left(), y_bot - actual_h),
                    pos2(rect.right(), y_bot),
                );
                p.rect_filled(sr, 0, if i < lit { color } else { d.track });
            }
        }
        BarStyle::ThickPill => {
            let r = (rect.width() * 0.5).min(4.0) as u8;
            p.rect_filled(rect, r, d.track);
            if f > 0.01 {
                let h = (rect.height() * f).max(rect.width().min(4.0));
                let fill = Rect::from_min_max(pos2(rect.left(), rect.bottom() - h), rect.max);
                p.rect_filled(fill, r, color);
            }
        }
        BarStyle::Outlined => {
            p.rect_filled(rect, 0, d.track);
            if f > 0.01 {
                let inner = rect.shrink(1.0);
                let h = (inner.height() * f).max(2.0_f32.min(inner.height()));
                let fill = Rect::from_min_max(pos2(inner.left(), inner.bottom() - h), inner.max);
                p.rect_filled(fill, 0, color);
            }
            p.rect_stroke(
                rect,
                0,
                Stroke::new(1.0, d.dim.gamma_multiply(0.75)),
                egui::StrokeKind::Inside,
            );
        }
    }
}

/// Style-aware sparkline driven by DesignTokens::graph_style.
pub fn sparkline_for(
    p: &Painter,
    rect: Rect,
    h: &History,
    max: f32,
    color: Color32,
    d: &crate::theme::DesignTokens,
) {
    let n = h.len();
    if n < 2 || rect.width() < 4.0 {
        return;
    }
    let max = if max > 0.0 {
        max
    } else {
        h.max().max(1e-6) * 1.15
    };
    let cap = h.cap().max(2);
    let dx = rect.width() / (cap - 1) as f32;
    let x0 = rect.right() - dx * (n - 1) as f32;
    let pts: Vec<Pos2> = h
        .iter()
        .enumerate()
        .map(|(i, v)| {
            pos2(
                x0 + dx * i as f32,
                rect.bottom() - (v / max).clamp(0.0, 1.0) * rect.height(),
            )
        })
        .collect();
    paint_sparkline_pts(p, rect, pts, color, d);
}

/// Style-aware sparkline from a normalized 0..1 sample slice (used in design previews).
pub fn sparkline_slice_for(
    p: &Painter,
    rect: Rect,
    samples: &[f32],
    color: Color32,
    d: &crate::theme::DesignTokens,
) {
    if samples.len() < 2 || rect.width() < 4.0 {
        return;
    }
    let pts: Vec<Pos2> = samples
        .iter()
        .enumerate()
        .map(|(i, v)| {
            pos2(
                rect.left() + rect.width() * i as f32 / (samples.len() - 1) as f32,
                rect.bottom() - v.clamp(0.0, 1.0) * rect.height(),
            )
        })
        .collect();
    paint_sparkline_pts(p, rect, pts, color, d);
}

fn fill_under_pts(p: &Painter, rect: Rect, pts: &[Pos2], color: Color32, fill_alpha: f32) {
    if fill_alpha <= 0.005 || pts.len() < 2 {
        return;
    }
    let mut mesh = Mesh::default();
    let top = color.gamma_multiply(fill_alpha.clamp(0.0, 1.0));
    let bot = color.gamma_multiply(0.0);
    for (i, pt) in pts.iter().enumerate() {
        mesh.vertices.push(Vertex {
            pos: *pt,
            uv: WHITE_UV,
            color: top,
        });
        mesh.vertices.push(Vertex {
            pos: pos2(pt.x, rect.bottom()),
            uv: WHITE_UV,
            color: bot,
        });
        if i > 0 {
            let b = (i as u32 - 1) * 2;
            mesh.add_triangle(b, b + 1, b + 2);
            mesh.add_triangle(b + 1, b + 3, b + 2);
        }
    }
    p.add(Shape::mesh(mesh));
}

fn paint_sparkline_pts(
    p: &Painter,
    rect: Rect,
    pts: Vec<Pos2>,
    color: Color32,
    d: &crate::theme::DesignTokens,
) {
    use crate::theme::GraphStyle;
    match d.graph_style {
        GraphStyle::Area => {
            fill_under_pts(p, rect, &pts, color, d.spark_fill_alpha);
            p.add(PathShape::line(
                pts,
                Stroke::new(d.spark_stroke_w.max(0.5), color),
            ));
        }
        GraphStyle::CrispLine => {
            p.line_segment(
                [rect.left_bottom(), rect.right_bottom()],
                Stroke::new(1.0, d.faint.gamma_multiply(0.45)),
            );
            p.add(PathShape::line(
                pts,
                Stroke::new(d.spark_stroke_w.clamp(1.0, 1.5), color),
            ));
        }
        GraphStyle::SteppedGrid => {
            let grid_col = d.accent.gamma_multiply(0.14);
            for frac in [0.33_f32, 0.66, 1.0] {
                let y = rect.bottom() - rect.height() * frac;
                p.line_segment(
                    [pos2(rect.left(), y), pos2(rect.right(), y)],
                    Stroke::new(1.0, grid_col),
                );
            }
            for frac in [0.25_f32, 0.5, 0.75] {
                let x = rect.left() + rect.width() * frac;
                p.line_segment(
                    [pos2(x, rect.top()), pos2(x, rect.bottom())],
                    Stroke::new(1.0, grid_col),
                );
            }
            let mut stepped = Vec::with_capacity(pts.len() * 2);
            for (i, pt) in pts.iter().enumerate() {
                if i > 0 {
                    stepped.push(pos2(pt.x, pts[i - 1].y));
                }
                stepped.push(*pt);
            }
            fill_under_pts(p, rect, &stepped, color, d.spark_fill_alpha);
            p.add(PathShape::line(
                stepped,
                Stroke::new(d.spark_stroke_w.max(1.2), color),
            ));
        }
        GraphStyle::ThickGlow => {
            fill_under_pts(p, rect, &pts, color, d.spark_fill_alpha);
            p.add(PathShape::line(
                pts.clone(),
                Stroke::new(
                    (d.spark_stroke_w * 2.2).max(4.0),
                    color.gamma_multiply(0.18),
                ),
            ));
            p.add(PathShape::line(
                pts,
                Stroke::new(d.spark_stroke_w.max(2.0), color),
            ));
        }
        GraphStyle::HighVis => {
            p.line_segment(
                [rect.left_bottom(), rect.right_bottom()],
                Stroke::new(1.2, d.dim.gamma_multiply(0.7)),
            );
            fill_under_pts(p, rect, &pts, color, d.spark_fill_alpha);
            let last = pts.last().copied();
            p.add(PathShape::line(
                pts,
                Stroke::new(d.spark_stroke_w.max(2.2), color),
            ));
            if let Some(pt) = last {
                p.circle_filled(pt, 3.0, d.accent);
            }
        }
    }
}

/// Fan icon: `angle` is the current rotation (radians).
pub fn fan(p: &Painter, c: Pos2, r: f32, angle: f32, color: Color32, ring_color: Color32) {
    if ring_color != Color32::TRANSPARENT {
        p.circle_stroke(c, r, Stroke::new((r * 0.09).max(1.0), ring_color));
    }
    let blades = 7;
    let hub = r * 0.30;
    let tip = r * 0.84;
    for i in 0..blades {
        let a = angle + i as f32 * TAU / blades as f32;
        let pt = |rad: f32, da: f32| c + Vec2::angled(a + da) * rad;
        let pts = vec![
            pt(hub * 0.95, -0.38),
            pt(hub * 0.95, 0.30),
            pt(r * 0.62, 0.42),
            pt(tip, 0.30),
            pt(tip, -0.10),
        ];
        p.add(Shape::convex_polygon(pts, color, Stroke::NONE));
    }
    p.circle_filled(c, hub, color);
    p.circle_filled(c, hub * 0.45, Color32::from_black_alpha(160));
}

/// Water-pump icon: a volute housing with a tangential outlet, a curved-vane
/// impeller turning at `angle`, and (when big enough) coolant drops carried
/// around the housing, so the flow visibly speeds up with the pump.
pub fn pump(
    p: &Painter,
    c: Pos2,
    r: f32,
    angle: f32,
    color: Color32,
    ring_color: Color32,
    water: Color32,
) {
    let w = (r * 0.09).max(1.0);
    // outlet: a short pipe leaving the housing tangentially at the top
    let o0 = c + vec2(0.0, -r);
    p.line_segment(
        [o0, o0 + vec2(r * 0.62, 0.0)],
        Stroke::new((r * 0.24).max(2.0), ring_color),
    );
    p.circle_stroke(c, r, Stroke::new(w, ring_color));
    // impeller: backward-curved vanes
    let vanes = 6;
    let hub = r * 0.26;
    let tip = r * 0.74;
    let vw = (r * 0.12).max(1.0);
    for i in 0..vanes {
        let a = angle + i as f32 * TAU / vanes as f32;
        let pts: Vec<Pos2> = (0..=4)
            .map(|k| {
                let t = k as f32 / 4.0;
                let rad = hub + (tip - hub) * t;
                c + Vec2::angled(a - t * 0.95) * rad
            })
            .collect();
        p.add(PathShape::line(pts, Stroke::new(vw, color)));
    }
    p.circle_filled(c, hub, color);
    p.circle_filled(c, hub * 0.5, Color32::from_black_alpha(160));
    // coolant drops riding the flow inside the housing rim
    if r >= 10.0 {
        let fr = r * 0.87;
        for i in 0..3 {
            let a = angle * 0.6 + i as f32 * TAU / 3.0;
            p.circle_filled(c + Vec2::angled(a) * fr, (r * 0.07).max(1.2), water);
        }
    }
}

/// Radiator fan icon: a fan inside a square radiator frame.
pub fn radiator(p: &Painter, c: Pos2, r: f32, angle: f32, color: Color32, ring_color: Color32) {
    let rect = Rect::from_center_size(c, Vec2::splat(r * 2.0));
    p.rect_stroke(
        rect,
        (r * 0.22) as u8,
        Stroke::new((r * 0.08).max(1.0), ring_color),
        egui::StrokeKind::Inside,
    );
    // fin ticks along the top and bottom edges
    let n = 5;
    for i in 1..n {
        let x = rect.left() + rect.width() * i as f32 / n as f32;
        for (y0, y1) in [
            (rect.top(), rect.top() + r * 0.14),
            (rect.bottom() - r * 0.14, rect.bottom()),
        ] {
            p.line_segment(
                [pos2(x, y0), pos2(x, y1)],
                Stroke::new((r * 0.05).max(0.8), ring_color),
            );
        }
    }
    fan(p, c, r * 0.76, angle, color, Color32::TRANSPARENT);
}

/// Vector "×" icon (no font glyph needed), `s` = half size.
pub fn icon_close(p: &Painter, c: Pos2, s: f32, color: Color32) {
    let st = Stroke::new((s * 0.32).max(1.2), color);
    p.line_segment([c + vec2(-s, -s), c + vec2(s, s)], st);
    p.line_segment([c + vec2(-s, s), c + vec2(s, -s)], st);
}

/// Vector pencil icon (edit), `s` = half size: a slanted body with a
/// pointed tip at the lower left.
pub fn icon_pencil(p: &Painter, c: Pos2, s: f32, color: Color32) {
    let d = vec2(1.0, -1.0) / 2f32.sqrt(); // along the pencil, towards the top right
    let n = vec2(d.y, -d.x) * -1.0; // across
    let w = s * 0.34;
    let tip = c - d * s * 1.05;
    let base = c - d * s * 0.45;
    let top = c + d * s * 1.0;
    // body
    p.add(Shape::convex_polygon(
        vec![base + n * w, top + n * w, top - n * w, base - n * w],
        color,
        Stroke::NONE,
    ));
    // tip
    p.add(Shape::convex_polygon(
        vec![base + n * w, base - n * w, tip],
        color,
        Stroke::NONE,
    ));
    // eraser band
    let band = top - d * s * 0.32;
    p.line_segment(
        [band + n * w * 1.1, band - n * w * 1.1],
        Stroke::new((s * 0.14).max(1.0), Color32::from_black_alpha(200)),
    );
}

/// Filled status dot that sits on the text baseline of a row.
pub fn status_dot(ui: &mut egui::Ui, color: Color32) {
    let h = ui.text_style_height(&egui::TextStyle::Body);
    let (r, _) = ui.allocate_exact_size(vec2(h * 0.6, h), egui::Sense::hover());
    ui.painter().circle_filled(r.center(), h * 0.22, color);
}

/// Paints text clipped to `max_w` by eliding with "…".
/// Where to draw a galley so that `anchor` at `pos` refers to its letters
/// rather than its line box. For vertically centred anchors the capital
/// height is centred on pos.y, so a label and a value in different fonts or
/// sizes share one line (their baselines line up when the sizes match).
pub fn place(anchor: egui::Align2, pos: Pos2, g: &egui::Galley, size: f32) -> Rect {
    let r = anchor.anchor_size(pos, g.size());
    if anchor.y() != egui::Align::Center {
        return r;
    }
    let base = g
        .rows
        .first()
        .and_then(|row| row.glyphs.first().map(|gl| row.pos.y + gl.pos.y));
    match base {
        // cap height of the UI and number fonts is about 0.72 em
        Some(b) => r.translate(vec2(0.0, (pos.y - (r.top() + b - size * 0.36)).round())),
        None => r,
    }
}

/// Like Painter::text, but placed with place().
pub fn text(
    p: &Painter,
    pos: Pos2,
    anchor: egui::Align2,
    text: impl ToString,
    font: egui::FontId,
    color: Color32,
) -> Rect {
    let size = font.size;
    let g = p.layout_no_wrap(text.to_string(), font, color);
    let r = place(anchor, pos, &g, size);
    p.galley(r.min, g, color);
    r
}

pub fn text_fit(
    p: &Painter,
    pos: Pos2,
    anchor: egui::Align2,
    text: &str,
    font: egui::FontId,
    color: Color32,
    max_w: f32,
) -> Rect {
    let g = p.layout_no_wrap(text.to_owned(), font.clone(), color);
    if g.size().x <= max_w || text.chars().count() < 3 {
        let rect = place(anchor, pos, &g, font.size);
        p.galley(rect.min, g, color);
        return rect;
    }
    // prefer a slightly smaller font over cutting the text
    let scale = max_w / g.size().x.max(1.0);
    if scale >= 0.72 {
        let f = egui::FontId::new((font.size * scale).floor().max(7.0), font.family.clone());
        let g = p.layout_no_wrap(text.to_owned(), f, color);
        if g.size().x <= max_w + 0.5 {
            let rect = place(anchor, pos, &g, (font.size * scale).floor().max(7.0));
            p.galley(rect.min, g, color);
            return rect;
        }
    }
    let mut s: Vec<char> = text.chars().collect();
    while s.len() > 1 {
        s.pop();
        let t: String = s.iter().collect::<String>() + "…";
        let g = p.layout_no_wrap(t, font.clone(), color);
        if g.size().x <= max_w {
            let rect = place(anchor, pos, &g, font.size);
            p.galley(rect.min, g, color);
            return rect;
        }
    }
    Rect::NOTHING
}

/// Gap between a number and its unit, before glyph-ink overhang.
pub fn reading_gap(number_size: f32) -> f32 {
    (number_size * 0.28).clamp(4.0, 10.0)
}

/// How far a galley's ink sticks out past its advance box: (left, right).
pub fn ink_overhang(g: &egui::Galley) -> (f32, f32) {
    let mut left = 0.0f32;
    let mut right = 0.0f32;
    let w = g.size().x;
    for row in &g.rows {
        for gl in &row.glyphs {
            if gl.uv_rect.is_nothing() {
                continue;
            }
            let l = gl.pos.x + gl.uv_rect.offset.x;
            let rgt = l + gl.uv_rect.size.x;
            left = left.max(-l);
            right = right.max(rgt - w);
        }
    }
    (left.max(0.0), right.max(0.0))
}

/// "1.9 KB/s" -> ("1.9", "KB/s"), "45°C" -> ("45", "°C").
/// A phrase such as "~0 sec ago" stays one piece.
pub fn split_reading(text: &str) -> (&str, &str) {
    if let Some((n, u)) = text.rsplit_once(' ')
        && reading_parts(n, u)
    {
        return (n, u);
    }
    let mut end = 0;
    for (idx, c) in text.char_indices() {
        if c.is_ascii_digit() || matches!(c, '.' | '-' | '+') {
            end = idx + c.len_utf8();
        } else {
            break;
        }
    }
    if end > 0 && end < text.len() && reading_parts(&text[..end], &text[end..]) {
        return (&text[..end], &text[end..]);
    }
    (text, "")
}

fn reading_parts(number: &str, unit: &str) -> bool {
    !number.is_empty()
        && !unit.is_empty()
        && !unit.contains(char::is_whitespace)
        && number
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | '~' | ','))
        && unit
            .chars()
            .any(|c| c.is_ascii_alphabetic() || matches!(c, '/' | '%' | '°'))
}

fn y_anchor(y: egui::Align) -> egui::Align2 {
    match y {
        egui::Align::Center => egui::Align2::LEFT_CENTER,
        egui::Align::Max => egui::Align2::LEFT_BOTTOM,
        _ => egui::Align2::LEFT_TOP,
    }
}

/// Number and unit on one line. The gap is the font's own spacing plus
/// whatever ink sticks out past each advance, so the two never touch.
/// `max_w` shrinks both fonts together when the pair is wider than the cell.
#[allow(clippy::too_many_arguments)]
pub fn paint_reading(
    p: &Painter,
    pos: Pos2,
    anchor: egui::Align2,
    number: &str,
    unit: &str,
    mut number_font: egui::FontId,
    mut unit_font: egui::FontId,
    number_color: Color32,
    unit_color: Color32,
    max_w: f32,
) -> Rect {
    if unit.is_empty() {
        return if max_w.is_finite() && max_w > 0.0 {
            text_fit(p, pos, anchor, number, number_font, number_color, max_w)
        } else {
            text(p, pos, anchor, number, number_font, number_color)
        };
    }
    let base_num = number_font.size;
    let base_unit = unit_font.size;
    let mut scale = 1.0f32;
    for _ in 0..8 {
        number_font.size = crate::theme::snap_size((base_num * scale).max(8.0));
        unit_font.size = crate::theme::snap_size((base_unit * scale).max(7.0));
        let ng = p.layout_no_wrap(number.to_owned(), number_font.clone(), number_color);
        let ug = p.layout_no_wrap(unit.to_owned(), unit_font.clone(), unit_color);
        let (nl, nr) = ink_overhang(&ng);
        let (ul, ur) = ink_overhang(&ug);
        let unit_rel = ng.size().x + nr + reading_gap(number_font.size) + ul;
        let vis_left = -nl;
        let vis_right = unit_rel + ug.size().x + ur;
        let vis_w = vis_right - vis_left;
        if !max_w.is_finite() || vis_w <= max_w + 0.5 || number_font.size <= 8.0 {
            let num_origin = match anchor.x() {
                egui::Align::Center => pos.x - (vis_left + vis_right) * 0.5,
                egui::Align::Max => pos.x - vis_right,
                _ => pos.x,
            };
            let y = y_anchor(anchor.y());
            let nrct = place(y, pos2(num_origin, pos.y), &ng, number_font.size);
            p.galley(nrct.min, ng, number_color);
            let urct = place(y, pos2(num_origin + unit_rel, pos.y), &ug, unit_font.size);
            p.galley(urct.min, ug, unit_color);
            return nrct.union(urct);
        }
        let next = scale * (max_w / vis_w.max(1.0)).clamp(0.65, 0.9);
        let snapped = crate::theme::snap_size((base_num * next).max(8.0));
        scale = if (snapped - number_font.size).abs() < 0.1 {
            next * 0.75
        } else {
            next
        };
    }
    text(p, pos, anchor, number, number_font, number_color)
}

#[cfg(test)]
mod tests {
    use super::split_reading;

    #[test]
    fn splits_a_number_from_its_unit() {
        assert_eq!(split_reading("1.9 KB/s"), ("1.9", "KB/s"));
        assert_eq!(split_reading("488 B/s"), ("488", "B/s"));
        assert_eq!(split_reading("12.34 MB/s"), ("12.34", "MB/s"));
        assert_eq!(split_reading("1200 RPM"), ("1200", "RPM"));
        assert_eq!(split_reading("45°C"), ("45", "°C"));
        assert_eq!(split_reading("12%"), ("12", "%"));
        assert_eq!(split_reading("~0 sec ago"), ("~0 sec ago", ""));
        assert_eq!(split_reading("STOP"), ("STOP", ""));
        assert_eq!(split_reading("—"), ("—", ""));
    }
}
