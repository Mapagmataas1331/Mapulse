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
    let max = if max > 0.0 {
        max
    } else {
        h.max().max(1e-6) * 1.15
    };
    let cap = crate::sensors::HIST;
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
    let mut mesh = Mesh::default();
    let top = color.gamma_multiply(0.38);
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
    p.add(PathShape::line(pts, Stroke::new(1.5, color)));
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
