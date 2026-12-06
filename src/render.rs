//! Software renderer for egui: rasterizes egui's triangle meshes on the CPU
//! straight into a GDI DIB section that is blitted to the window.
//!
//! Why not OpenGL/D3D? A GPU API pulls the vendor's user-mode driver into the
//! process (~90 MB private on NVIDIA OpenGL). Mapulse draws a few hundred
//! simple shapes, so the CPU does it in well under a millisecond, and with
//! damage tracking most animation frames only touch the one tile that moved.
//!
//! * colors are premultiplied sRGB bytes, blended in gamma space exactly like
//!   egui_glow does (so it looks identical);
//! * pixel-center sampling with a consistent fill rule, so the 1 px feathered
//!   anti-aliasing strips egui emits blend correctly without seams;
//! * damage tracking: every clipped mesh is hashed; only the screen areas of
//!   meshes that appeared, changed or disappeared are redrawn and blitted.
//!
//! The window stays transparent per pixel because DWM honours the alpha
//! channel of the redirection surface of a window with blur-behind enabled
//! (winit's `with_transparent`), and BitBlt of a 32-bit DIB copies alpha.

use egui::epaint::{ClippedPrimitive, Primitive, Vertex};
use egui::{Color32, ImageData, Rect, TextureFilter, TextureId, TexturesDelta};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl IRect {
    fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
    fn intersect(&self, o: &IRect) -> IRect {
        IRect {
            x0: self.x0.max(o.x0),
            y0: self.y0.max(o.y0),
            x1: self.x1.min(o.x1),
            y1: self.y1.min(o.y1),
        }
    }
    fn union(&self, o: &IRect) -> IRect {
        IRect {
            x0: self.x0.min(o.x0),
            y0: self.y0.min(o.y0),
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
        }
    }
    fn area(&self) -> i64 {
        if self.is_empty() {
            0
        } else {
            (self.x1 - self.x0) as i64 * (self.y1 - self.y0) as i64
        }
    }
    fn overlaps(&self, o: &IRect) -> bool {
        !self.intersect(o).is_empty()
    }
}

struct Tex {
    w: usize,
    h: usize,
    /// premultiplied RGBA
    px: Vec<[u8; 4]>,
    linear: bool,
}

/// The pixel target: premultiplied 0xAARRGGBB, top-down rows (a DIB section).
pub struct Target<'a> {
    pub px: &'a mut [u32],
    pub w: i32,
    pub h: i32,
}

struct Prim {
    hash: u64,
    bbox: IRect,
}

/// Triangles per damage-tracking chunk.
const CHUNK: usize = 24;

#[derive(Default)]
pub struct Renderer {
    tex: HashMap<TextureId, Tex>,
    prev: Vec<Prim>,
    prev_clear: u32,
    prev_size: (i32, i32),
    full: bool,
    cur: Vec<Prim>,
    prev_set: rustc_hash::FxHashSet<u64>,
    cur_set: rustc_hash::FxHashSet<u64>,
}

impl Renderer {
    /// Apply texture uploads. Call every frame, even when nothing is drawn.
    pub fn set_textures(&mut self, d: &TexturesDelta) {
        for (id, deltas) in &d.set {
            for delta in deltas {
                let ImageData::Color(img) = &delta.image;
                let [w, h] = img.size;
                let linear = delta.options.magnification == TextureFilter::Linear
                    && !matches!(id, TextureId::Managed(0));
                match delta.pos {
                    None => {
                        // a whole new image (atlas reset/resize): uvs of what
                        // is on screen may now point elsewhere
                        self.full = true;
                        self.tex.insert(
                            *id,
                            Tex {
                                w,
                                h,
                                px: img.pixels.iter().map(|c| c.to_array()).collect(),
                                linear,
                            },
                        );
                    }
                    Some([x, y]) => {
                        if let Some(t) = self.tex.get_mut(id) {
                            for row in 0..h {
                                let dst = (y + row) * t.w + x;
                                if y + row >= t.h || x + w > t.w {
                                    continue;
                                }
                                for col in 0..w {
                                    t.px[dst + col] = img.pixels[row * w + col].to_array();
                                }
                            }
                        }
                    }
                }
            }
            // a partial update only fills unused atlas space (new glyphs);
            // everything already on screen samples unchanged texels, and the
            // new glyphs arrive in new meshes the damage tracker already sees
        }
    }

    pub fn free_textures(&mut self, d: &TexturesDelta) {
        for id in &d.free {
            self.tex.remove(id);
        }
    }

    /// Forget what's on screen (window was hidden, resized, ...).
    pub fn invalidate(&mut self) {
        self.full = true;
    }

    pub fn has(&self, id: TextureId) -> bool {
        self.tex.contains_key(&id)
    }

    /// Draw a frame. Returns the damaged rectangles that must be blitted.
    pub fn render(
        &mut self,
        t: &mut Target,
        prims: &[ClippedPrimitive],
        ppp: f32,
        clear: [f32; 4],
    ) -> Vec<IRect> {
        let screen = IRect {
            x0: 0,
            y0: 0,
            x1: t.w,
            y1: t.h,
        };
        let clear_px = pack(
            (clear[0] * 255.0).round() as u32,
            (clear[1] * 255.0).round() as u32,
            (clear[2] * 255.0).round() as u32,
            (clear[3] * 255.0).round() as u32,
        );
        if clear_px != self.prev_clear || (t.w, t.h) != self.prev_size {
            self.full = true;
        }

        // ---- hash + bbox per chunk of triangles. A whole tile is usually one
        // mesh, so hashing whole meshes would repaint the full tile when one
        // bar moves; chunks of CHUNK triangles keep the damage to the bar.
        self.cur.clear();
        for p in prims {
            let Primitive::Mesh(m) = &p.primitive else {
                continue;
            };
            if m.indices.is_empty() {
                continue;
            }
            let clip = to_px(p.clip_rect, ppp).intersect(&screen);
            for tris in m.indices.chunks(CHUNK * 3) {
                let mut h = rustc_hash::FxHasher::default();
                m.texture_id.hash(&mut h);
                clip.x0.hash(&mut h);
                clip.y0.hash(&mut h);
                clip.x1.hash(&mut h);
                clip.y1.hash(&mut h);
                let (mut minx, mut miny, mut maxx, mut maxy) =
                    (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
                for &i in tris {
                    let Some(v) = m.vertices.get(i as usize) else {
                        continue;
                    };
                    h.write_u32(v.pos.x.to_bits());
                    h.write_u32(v.pos.y.to_bits());
                    h.write_u32(v.uv.x.to_bits());
                    h.write_u32(v.uv.y.to_bits());
                    h.write_u32(u32::from_ne_bytes(v.color.to_array()));
                    minx = minx.min(v.pos.x);
                    miny = miny.min(v.pos.y);
                    maxx = maxx.max(v.pos.x);
                    maxy = maxy.max(v.pos.y);
                }
                let bb = IRect {
                    x0: (minx * ppp).floor() as i32 - 1,
                    y0: (miny * ppp).floor() as i32 - 1,
                    x1: (maxx * ppp).ceil() as i32 + 1,
                    y1: (maxy * ppp).ceil() as i32 + 1,
                };
                self.cur.push(Prim {
                    hash: h.finish(),
                    bbox: bb.intersect(&clip),
                });
            }
        }

        // ---- damage
        let mut damage: Vec<IRect> = Vec::new();
        if self.full {
            damage.push(screen);
        } else {
            // reused sets: no allocation per frame once warmed up
            let prev_set = &mut self.prev_set;
            prev_set.clear();
            prev_set.extend(self.prev.iter().map(|p| p.hash));
            let cur_set = &mut self.cur_set;
            cur_set.clear();
            cur_set.extend(self.cur.iter().map(|p| p.hash));
            for p in &self.cur {
                if !prev_set.contains(&p.hash) && !p.bbox.is_empty() {
                    damage.push(p.bbox);
                }
            }
            for p in &self.prev {
                if !cur_set.contains(&p.hash) && !p.bbox.is_empty() {
                    damage.push(p.bbox);
                }
            }
            damage = merge(damage);
        }
        self.full = false;
        self.prev_clear = clear_px;
        self.prev_size = (t.w, t.h);

        // ---- draw damaged areas
        for d in &damage {
            let d = d.intersect(&screen);
            if d.is_empty() {
                continue;
            }
            for y in d.y0..d.y1 {
                let row = (y * t.w) as usize;
                t.px[row + d.x0 as usize..row + d.x1 as usize].fill(clear_px);
            }
            let mut ci = 0;
            for p in prims {
                let Primitive::Mesh(m) = &p.primitive else {
                    continue;
                };
                if m.indices.is_empty() {
                    continue;
                }
                let clip = to_px(p.clip_rect, ppp).intersect(&d);
                let tex = self.tex.get(&m.texture_id);
                for tris in m.indices.chunks(CHUNK * 3) {
                    let info = &self.cur[ci];
                    ci += 1;
                    if clip.is_empty() || !info.bbox.overlaps(&d) {
                        continue;
                    }
                    for tri in tris.chunks_exact(3) {
                        let v = [
                            m.vertices[tri[0] as usize],
                            m.vertices[tri[1] as usize],
                            m.vertices[tri[2] as usize],
                        ];
                        raster_tri(t, &clip, &v, ppp, tex);
                    }
                }
            }
        }
        std::mem::swap(&mut self.prev, &mut self.cur);
        damage
    }
}

fn to_px(r: Rect, ppp: f32) -> IRect {
    IRect {
        x0: (r.min.x * ppp).round().max(-1e6) as i32,
        y0: (r.min.y * ppp).round().max(-1e6) as i32,
        x1: (r.max.x * ppp).round().min(1e6) as i32,
        y1: (r.max.y * ppp).round().min(1e6) as i32,
    }
}

/// Merge overlapping / nearby damage so we draw a few compact areas.
fn merge(mut v: Vec<IRect>) -> Vec<IRect> {
    let mut changed = true;
    while changed {
        changed = false;
        'outer: for i in 0..v.len() {
            for j in i + 1..v.len() {
                let u = v[i].union(&v[j]);
                if v[i].overlaps(&v[j]) || u.area() <= (v[i].area() + v[j].area()) * 5 / 4 {
                    v[i] = u;
                    v.swap_remove(j);
                    changed = true;
                    break 'outer;
                }
            }
        }
    }
    // too many pieces: merge the cheapest pairs until 24 remain
    while v.len() > 24 {
        let mut best = (0, 1, i64::MAX);
        for i in 0..v.len() {
            for j in i + 1..v.len() {
                let cost = v[i].union(&v[j]).area() - v[i].area() - v[j].area();
                if cost < best.2 {
                    best = (i, j, cost);
                }
            }
        }
        v[best.0] = v[best.0].union(&v[best.1]);
        v.swap_remove(best.1);
    }
    v
}

#[inline]
fn pack(r: u32, g: u32, b: u32, a: u32) -> u32 {
    (a.min(255) << 24) | (r.min(255) << 16) | (g.min(255) << 8) | b.min(255)
}

/// premultiplied "over": dst = src + dst * (1 - src.a), two channels per
/// multiply (SWAR), `src` already packed as 0xAARRGGBB.
#[inline(always)]
fn over(dst: u32, src: u32, inv: u32) -> u32 {
    let rb = (dst & 0x00FF_00FF) * inv + 0x0080_0080;
    let rb = ((rb + ((rb >> 8) & 0x00FF_00FF)) >> 8) & 0x00FF_00FF;
    let ag = ((dst >> 8) & 0x00FF_00FF) * inv + 0x0080_0080;
    let ag = (ag + ((ag >> 8) & 0x00FF_00FF)) & 0xFF00_FF00;
    src.wrapping_add(rb | ag)
}

#[inline(always)]
fn blend(dst: &mut u32, r: u32, g: u32, b: u32, a: u32) {
    if a >= 255 {
        *dst = pack(r, g, b, 255);
        return;
    }
    if (r | g | b | a) == 0 {
        return;
    }
    // premultiplied input: clamp so the sum can't overflow a channel
    *dst = over(*dst, pack(r.min(a), g.min(a), b.min(a), a), 255 - a);
}

#[inline]
fn sample(t: &Tex, u: f32, v: f32) -> [f32; 4] {
    if t.linear {
        let x = u * t.w as f32 - 0.5;
        let y = v * t.h as f32 - 0.5;
        let x0 = x.floor();
        let y0 = y.floor();
        let fx = x - x0;
        let fy = y - y0;
        let cl = |i: f32, n: usize| (i.max(0.0) as usize).min(n - 1);
        let (xa, xb) = (cl(x0, t.w), cl(x0 + 1.0, t.w));
        let (ya, yb) = (cl(y0, t.h), cl(y0 + 1.0, t.h));
        let p = |x: usize, y: usize| t.px[y * t.w + x];
        let (a, b, c, d) = (p(xa, ya), p(xb, ya), p(xa, yb), p(xb, yb));
        let mut o = [0f32; 4];
        for k in 0..4 {
            let top = a[k] as f32 + (b[k] as f32 - a[k] as f32) * fx;
            let bot = c[k] as f32 + (d[k] as f32 - c[k] as f32) * fx;
            o[k] = top + (bot - top) * fy;
        }
        o
    } else {
        let x = ((u * t.w as f32) as isize).clamp(0, t.w as isize - 1) as usize;
        let y = ((v * t.h as f32) as isize).clamp(0, t.h as isize - 1) as usize;
        let p = t.px[y * t.w + x];
        [p[0] as f32, p[1] as f32, p[2] as f32, p[3] as f32]
    }
}

/// Scanline rasterizer with pixel-center sampling (a pixel is covered when its
/// center is inside the triangle; half-open spans give a consistent fill rule).
fn raster_tri(t: &mut Target, clip: &IRect, v: &[Vertex; 3], ppp: f32, tex: Option<&Tex>) {
    if clip.is_empty() {
        return;
    }
    let p = [
        (v[0].pos.x * ppp, v[0].pos.y * ppp),
        (v[1].pos.x * ppp, v[1].pos.y * ppp),
        (v[2].pos.x * ppp, v[2].pos.y * ppp),
    ];
    let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[2].0 - p[0].0) * (p[1].1 - p[0].1);
    if area.abs() < 1e-6 {
        return;
    }
    let ymin = p[0].1.min(p[1].1).min(p[2].1);
    let ymax = p[0].1.max(p[1].1).max(p[2].1);
    let xmin = p[0].0.min(p[1].0).min(p[2].0);
    let xmax = p[0].0.max(p[1].0).max(p[2].0);
    let ys = ((ymin - 0.5).ceil() as i32).max(clip.y0);
    let ye = ((ymax - 0.5).ceil() as i32).min(clip.y1);
    if ys >= ye || (xmax - 0.5).ceil() as i32 <= clip.x0 || ((xmin - 0.5).ceil() as i32) >= clip.x1
    {
        return;
    }

    // attribute planes: a(x, y) = a0 + dx * (x - x0) + dy * (y - y0)
    let inv = 1.0 / area;
    let plane = |a0: f32, a1: f32, a2: f32| -> (f32, f32) {
        let dx = ((a1 - a0) * (p[2].1 - p[0].1) - (a2 - a0) * (p[1].1 - p[0].1)) * inv;
        let dy = ((a2 - a0) * (p[1].0 - p[0].0) - (a1 - a0) * (p[2].0 - p[0].0)) * inv;
        (dx, dy)
    };
    let c = [
        v[0].color.to_array(),
        v[1].color.to_array(),
        v[2].color.to_array(),
    ];
    let flat_color = c[0] == c[1] && c[1] == c[2];
    let flat_uv = v[0].uv == v[1].uv && v[1].uv == v[2].uv;

    // constant texel for solid shapes (they all sample egui's white pixel)
    let mut tex_const = [255f32; 4];
    let textured = match tex {
        Some(tx) if !flat_uv => Some(tx),
        Some(tx) => {
            tex_const = sample(tx, v[0].uv.x, v[0].uv.y);
            None
        }
        None => None,
    };

    let mut cp = [(0f32, 0f32); 4];
    if !flat_color {
        for k in 0..4 {
            cp[k] = plane(c[0][k] as f32, c[1][k] as f32, c[2][k] as f32);
        }
    }
    let up = plane(v[0].uv.x, v[1].uv.x, v[2].uv.x);
    let vp = plane(v[0].uv.y, v[1].uv.y, v[2].uv.y);

    // solid color fast path
    let solid = if flat_color && textured.is_none() {
        let m = |k: usize| (c[0][k] as f32 * tex_const[k] / 255.0).round() as u32;
        Some((m(0), m(1), m(2), m(3)))
    } else {
        None
    };
    if let Some((_, _, _, 0)) = solid
        && solid == Some((0, 0, 0, 0))
    {
        return;
    }

    // sort by y for edge walking
    let mut s = [p[0], p[1], p[2]];
    s.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let edge_x = |a: (f32, f32), b: (f32, f32), y: f32| -> f32 {
        if (b.1 - a.1).abs() < 1e-12 {
            a.0.min(b.0)
        } else {
            a.0 + (b.0 - a.0) * (y - a.1) / (b.1 - a.1)
        }
    };

    for y in ys..ye {
        let yc = y as f32 + 0.5;
        let xa = edge_x(s[0], s[2], yc);
        let xb = if yc < s[1].1 {
            edge_x(s[0], s[1], yc)
        } else {
            edge_x(s[1], s[2], yc)
        };
        let (xl, xr) = if xa < xb { (xa, xb) } else { (xb, xa) };
        let xs = ((xl - 0.5).ceil() as i32).max(clip.x0);
        let xe = ((xr - 0.5).ceil() as i32).min(clip.x1);
        if xs >= xe {
            continue;
        }
        let row = (y * t.w) as usize;
        let span = &mut t.px[row + xs as usize..row + xe as usize];
        if let Some((r, g, b, a)) = solid {
            if a >= 255 {
                span.fill(pack(r, g, b, 255));
            } else {
                let src = pack(r.min(a), g.min(a), b.min(a), a);
                let inv = 255 - a;
                for d in span.iter_mut() {
                    *d = over(*d, src, inv);
                }
            }
            continue;
        }
        let fx = xs as f32 + 0.5 - p[0].0;
        let fy = yc - p[0].1;
        if flat_color && let Some(tx) = textured.filter(|t| !t.linear) {
            // text: constant color * nearest texel
            let (cr, cg, cb, ca) = (
                c[0][0] as u32,
                c[0][1] as u32,
                c[0][2] as u32,
                c[0][3] as u32,
            );
            let mut u = v[0].uv.x + up.0 * fx + up.1 * fy;
            let vv = v[0].uv.y + vp.0 * fx + vp.1 * fy;
            let ty = ((vv * tx.h as f32) as isize).clamp(0, tx.h as isize - 1) as usize * tx.w;
            let wmax = tx.w as isize - 1;
            for d in span.iter_mut() {
                let tx_x = ((u * tx.w as f32) as isize).clamp(0, wmax) as usize;
                let tp = tx.px[ty + tx_x];
                u += up.0;
                // white premultiplied atlas: every channel scaled by its texel
                let m = |c: u32, t: u8| (c * t as u32 + 127) / 255;
                let a = m(ca, tp[3]);
                if a == 0 {
                    continue;
                }
                blend(d, m(cr, tp[0]), m(cg, tp[1]), m(cb, tp[2]), a);
            }
            continue;
        }
        let mut col = [0f32; 4];
        for k in 0..4 {
            col[k] = c[0][k] as f32 + cp[k].0 * fx + cp[k].1 * fy;
        }
        let mut u = v[0].uv.x + up.0 * fx + up.1 * fy;
        let mut vv = v[0].uv.y + vp.0 * fx + vp.1 * fy;
        for d in span.iter_mut() {
            let tx = match textured {
                Some(tx) => sample(tx, u, vv),
                None => tex_const,
            };
            let m = |k: usize| (col[k].clamp(0.0, 255.0) * tx[k] * (1.0 / 255.0) + 0.5) as u32;
            blend(d, m(0), m(1), m(2), m(3));
            for k in 0..4 {
                col[k] += cp[k].0;
            }
            u += up.0;
            vv += vp.0;
        }
    }
}

/// Unused-color helper so the type is referenced (keeps imports tidy).
fn _c(_: Color32) {}
