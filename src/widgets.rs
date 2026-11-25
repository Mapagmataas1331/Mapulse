//! Custom painted primitives: ring gauges, bars, sparklines, animated fans.
//! Everything is drawn with the painter directly (no layout passes).

use crate::sensors::History;
use egui::epaint::{Mesh, PathShape, Vertex, WHITE_UV};
use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, Vec2, pos2};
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
    let start = 0.75 * PI;
    let sweep = 1.5 * PI;
    p.add(PathShape::line(arc(c, r, start, start + sweep), Stroke::new(thick, track)));
    let f = frac.clamp(0.0, 1.0);
    if f > 0.003 {
        let end = start + sweep * f;
        p.add(PathShape::line(arc(c, r, start, end), Stroke::new(thick, color)));
        // round caps
        p.circle_filled(c + Vec2::angled(start) * r, thick * 0.5, color);
        p.circle_filled(c + Vec2::angled(end) * r, thick * 0.5, color);
    }
}

pub fn bar(p: &Painter, rect: Rect, frac: f32, color: Color32, track: Color32) {
    let r = (rect.height() * 0.5) as u8;
    p.rect_filled(rect, r, track);
    let f = frac.clamp(0.0, 1.0);
    if f > 0.0 {
        let mut fill = rect;
        fill.set_width((rect.width() * f).max(rect.height()));
        p.rect_filled(fill, r, color);
    }
}

/// Vertical mini bar (per-core loads).
pub fn vbar(p: &Painter, rect: Rect, frac: f32, color: Color32, track: Color32) {
    let r = (rect.width() * 0.5).min(3.0) as u8;
    p.rect_filled(rect, r, track);
    let f = frac.clamp(0.0, 1.0);
    if f > 0.01 {
        let h = (rect.height() * f).max(rect.width().min(2.0));
        let fill = Rect::from_min_max(pos2(rect.left(), rect.bottom() - h), rect.max);
        p.rect_filled(fill, r, color);
    }
}

/// Sparkline with a vertical gradient fill. `max` <= 0 means auto-scale.
pub fn sparkline(p: &Painter, rect: Rect, h: &History, max: f32, color: Color32) {
    let n = h.len();
    if n < 2 || rect.width() < 4.0 {
        return;
    }
    let max = if max > 0.0 { max } else { h.max().max(1e-6) * 1.15 };
    let cap = crate::sensors::HIST;
    let dx = rect.width() / (cap - 1) as f32;
    let x0 = rect.right() - dx * (n - 1) as f32;
    let pts: Vec<Pos2> = h
        .iter()
        .enumerate()
        .map(|(i, v)| pos2(x0 + dx * i as f32, rect.bottom() - (v / max).clamp(0.0, 1.0) * rect.height()))
        .collect();
    let mut mesh = Mesh::default();
    let top = color.gamma_multiply(0.38);
    let bot = color.gamma_multiply(0.0);
    for (i, pt) in pts.iter().enumerate() {
        mesh.vertices.push(Vertex { pos: *pt, uv: WHITE_UV, color: top });
        mesh.vertices.push(Vertex { pos: pos2(pt.x, rect.bottom()), uv: WHITE_UV, color: bot });
        if i > 0 {
            let b = (i as u32 - 1) * 2;
            mesh.add_triangle(b, b + 1, b + 2);
            mesh.add_triangle(b + 1, b + 3, b + 2);
        }
    }
    p.add(Shape::mesh(mesh));
    p.add(PathShape::line(pts, Stroke::new(1.5, color)));
}

/// Fan icon: `angle` is the current rotation (radians).
pub fn fan(p: &Painter, c: Pos2, r: f32, angle: f32, color: Color32, ring_color: Color32) {
    p.circle_stroke(c, r, Stroke::new((r * 0.09).max(1.0), ring_color));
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

/// Paints text clipped to `max_w` by eliding with "…".
pub fn text_fit(p: &Painter, pos: Pos2, anchor: egui::Align2, text: &str, font: egui::FontId, color: Color32, max_w: f32) -> Rect {
    let g = p.layout_no_wrap(text.to_owned(), font.clone(), color);
    if g.size().x <= max_w || text.chars().count() < 3 {
        let rect = anchor.anchor_size(pos, g.size());
        p.galley(rect.min, g, color);
        return rect;
    }
    let mut s: Vec<char> = text.chars().collect();
    while s.len() > 1 {
        s.pop();
        let t: String = s.iter().collect::<String>() + "…";
        let g = p.layout_no_wrap(t, font.clone(), color);
        if g.size().x <= max_w {
            let rect = anchor.anchor_size(pos, g.size());
            p.galley(rect.min, g, color);
            return rect;
        }
    }
    Rect::NOTHING
}
