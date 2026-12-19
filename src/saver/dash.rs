//! The tile dashboard without the editing UI: the same tiles, alert glow and
//! OLED options as the main window, drawn from a fixed layout. Used by the
//! idle stats screen (and `--preview`).

use crate::alerts;
use crate::config::Config;
use crate::layout::Tile;
use crate::sensors::{Sampler, SourceOpts};
use crate::theme;
use crate::tiles::{self, Anim};
use egui::{Color32, Pos2, Rect, Stroke, StrokeKind, vec2};
use std::time::{Duration, Instant};

pub struct Dash {
    pub cfg: Config,
    pub sampler: Sampler,
    anim: Anim,
    logo: Option<egui::TextureHandle>,
    last_frame: Instant,
    active: bool,
}

fn ease_to(v: &mut f32, target: f32, tau: f32, dt: f32) -> bool {
    if (*v - target).abs() < 0.002 {
        *v = target;
        return false;
    }
    *v += (target - *v) * (1.0 - (-dt / tau).exp());
    true
}

impl Dash {
    pub fn new(ctx: &egui::Context, cfg: Config) -> Self {
        let opts = SourceOpts {
            hwinfo: cfg.sources.hwinfo,
            nvml: cfg.sources.nvml,
            gpu_counters: cfg.sources.gpu_counters,
            lhm: cfg.sources.lhm,
            lhm_generation: 0,
            sim_pump: std::env::var_os("MAPULSE_SIM_PUMP").is_some_and(|v| v != "0"),
        };
        let sampler = Sampler::spawn(
            ctx.clone(),
            Duration::from_millis(cfg.behavior.refresh_ms as u64),
            opts,
        );
        // the UPS client only when a tile shows it (the tray app may already
        // be talking to the same UPS)
        if cfg
            .tiles
            .iter()
            .any(|t| t.kind == crate::layout::TileKind::Ups)
        {
            crate::ups::spawn(ctx.clone(), cfg.ups.clone(), false);
        }
        Self {
            cfg,
            sampler,
            anim: Anim::default(),
            logo: None,
            last_frame: Instant::now(),
            active: false,
        }
    }

    /// Sensors (and the UPS client) run only while something is shown.
    pub fn set_active(&mut self, on: bool) {
        if on != self.active {
            self.active = on;
            self.sampler.set_active(on);
            if on {
                self.last_frame = Instant::now();
            }
        }
        let want_ups = self
            .cfg
            .tiles
            .iter()
            .any(|t| t.kind == crate::layout::TileKind::Ups);
        crate::ups::sync(on, want_ups, &self.cfg.ups, None);
    }

    /// Textures belong to the egui context of the window: drop them with it.
    pub fn drop_textures(&mut self) {
        self.logo = None;
    }

    pub fn clear_color(&self) -> [f32; 4] {
        let black = self.cfg.oled.enabled && self.cfg.oled.pure_black;
        if black {
            return [0.0, 0.0, 0.0, 1.0];
        }
        let d = theme::design_tokens(self.cfg.appearance.design, false);
        [
            d.window_bg.r() as f32 / 255.0,
            d.window_bg.g() as f32 / 255.0,
            d.window_bg.b() as f32 / 255.0,
            1.0,
        ]
    }

    fn effective_gap(&self) -> f32 {
        let black = self.cfg.oled.enabled && self.cfg.oled.pure_black;
        theme::design_tokens(self.cfg.appearance.design, black)
            .effective_gap(self.cfg.appearance.gap)
    }

    fn margin(&self) -> f32 {
        self.effective_gap().max(4.0)
    }

    /// Zoom so the layout's design size fits the screen (see app.rs).
    fn fit_zoom(&self, ctx: &egui::Context) {
        let a = &self.cfg.appearance;
        let z = ctx.zoom_factor();
        let screen = ctx.content_rect();
        let (w, h) = (screen.width() * z, screen.height() * z);
        let k = if a.fit_window && w > 0.0 && h > 0.0 {
            let m = self.margin() * 2.0;
            let dw = a.grid_cols as f32 * a.grid + m;
            let dh = a.grid_rows as f32 * a.grid + m;
            ((w / dw).min(h / dh).clamp(0.6, 4.0) * 20.0).round() / 20.0
        } else {
            1.0
        };
        let want = (a.ui_scale * k).clamp(0.5, 5.0);
        if (want - z).abs() > 0.001 {
            ctx.set_zoom_factor(want);
            ctx.request_repaint();
        }
    }

    fn tile_rect(&self, origin: Pos2, cell: egui::Vec2, t: &Tile) -> Rect {
        let gap = self.cfg.appearance.gap;
        Rect::from_min_size(
            origin + vec2(t.x as f32 * cell.x, t.y as f32 * cell.y),
            vec2(t.w as f32 * cell.x - gap, t.h as f32 * cell.y - gap),
        )
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if self.logo.is_none() {
            static WHITE: &[u8] = include_bytes!("../../assets/logo_white_64.rgba");
            let img = egui::ColorImage::from_rgba_unmultiplied([64, 64], WHITE);
            self.logo = Some(ctx.load_texture("logo", img, egui::TextureOptions::LINEAR));
        }
        let now = Instant::now();
        self.anim.dt = (now - self.last_frame).as_secs_f32().min(0.05);
        self.last_frame = now;
        self.anim.fps = self.cfg.behavior.anim_fps;
        self.anim.animating = false;
        self.anim.fan_fps = 0.0;
        let dt = self.anim.dt;
        // a still picture: no fan spin, no easing, frames only on new data
        let still = self.cfg.behavior.smooth_ms == 0 && !self.cfg.saver.animate;
        self.fit_zoom(&ctx);

        let full = ui.max_rect();
        let o = self.cfg.oled.clone();
        // pixel shift keeps a static screen from burning in (OLED setting)
        let area = if o.enabled && o.pixel_shift {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let step = secs / o.shift_every_s.max(1) as u64;
            let ang = (step % 8) as f32 * std::f32::consts::TAU * 3.0 / 8.0;
            let off = vec2(ang.cos(), ang.sin()) * o.shift_px;
            full.shrink(o.shift_px)
                .translate(vec2(off.x.round(), off.y.round()))
        } else {
            full
        };
        let a = self.cfg.appearance.clone();
        let eff_gap = self.effective_gap();
        let m = self.margin();
        let cw = (area.width() - 2.0 * m + eff_gap) / a.grid_cols.max(1) as f32;
        let ch = (area.height() - 2.0 * m + eff_gap) / a.grid_rows.max(1) as f32;
        let (origin, cell) = (area.min + vec2(m, m), vec2(cw.max(1.0), ch.max(1.0)));
        let painter = ui.painter().clone();

        let mut store = self.sampler.store();
        if store.ease(dt, self.cfg.behavior.smooth_ms as f32 / 1000.0) {
            self.anim.animating = true;
        }
        let black = o.enabled && o.pure_black;
        let design = theme::design_tokens(a.design, black);
        let tile_rgb = design.tile_rgb;
        let border = design.tile_border_color(&a, black);
        let al = self.cfg.alerts.clone();
        let time = ctx.input(|i| i.time) as f32;
        let radius = design.effective_radius(a.radius).round() as u8;
        for t in &self.cfg.tiles {
            let rect = Rect::from_min_size(
                origin + vec2(t.x as f32 * cell.x, t.y as f32 * cell.y),
                vec2(t.w as f32 * cell.x - eff_gap, t.h as f32 * cell.y - eff_gap),
            );
            if !rect.intersects(full) {
                continue;
            }
            let base = design.effective_tile_alpha(t.opacity.unwrap_or(a.tile_opacity));
            let (lvl, raw, acol) = if al.enabled {
                let x = alerts::of_tile(&self.cfg, &store, t);
                let e = self.anim.alert.entry(t.id).or_insert(x.level);
                if still {
                    *e = x.level;
                } else if ease_to(e, x.level, 0.35, dt) {
                    self.anim.animating = true;
                }
                (*e, x.level, x.color)
            } else {
                (0.0, 0.0, Color32::TRANSPARENT)
            };
            let (op, bg_a, bg_rgb) = if al.enabled {
                let op = al.calm_opacity + (1.0 - al.calm_opacity) * lvl;
                let a0 = base * al.calm_opacity;
                let rgb = if lvl > 0.0 {
                    theme::lerp(tile_rgb, acol, 0.16 * lvl)
                } else {
                    tile_rgb
                };
                (op, a0 + (base.max(0.8) - a0) * lvl, rgb)
            } else {
                (1.0, base, tile_rgb)
            };
            painter.rect_filled(
                rect,
                radius,
                Color32::from_rgba_unmultiplied(
                    bg_rgb.r(),
                    bg_rgb.g(),
                    bg_rgb.b(),
                    (bg_a * 255.0) as u8,
                ),
            );
            if al.enabled && al.glow && lvl > 0.02 {
                let pf = if al.pulse && !still && raw >= 0.75 {
                    self.anim.animating = true;
                    0.55 + 0.45 * (0.5 + 0.5 * (time * std::f32::consts::TAU * 0.8).sin())
                } else {
                    1.0
                };
                let g = lvl * pf;
                painter.rect_stroke(
                    rect,
                    radius,
                    Stroke::new(1.5, acol.gamma_multiply(g)),
                    StrokeKind::Inside,
                );
                design.paint_tile_chrome(&painter, rect, radius, border, op, true);
            } else {
                design.paint_tile_chrome(&painter, rect, radius, border, op, false);
            }
            let mut tp = painter.with_clip_rect(rect.intersect(full));
            tp.multiply_opacity(op);
            let mut c = tiles::Ctx {
                cfg: &self.cfg,
                store: &store,
                anim: &mut self.anim,
                logo: self.logo.as_ref().map(|t| t.id()),
                k: 1.0,
                labels: 1.0,
                hovered: false,
                design,
                procs: None,
            };
            tiles::paint(&tp, rect, t, &mut c);
        }
        drop(store);

        // same repaint policy as the window: frames only while something moves
        let fps = if still {
            // only the fans move: frames at the rate they need, nothing else
            self.anim.fan_fps
        } else if self.anim.animating {
            (if self.cfg.behavior.anim_fps > 0 {
                self.cfg.behavior.anim_fps
            } else {
                30
            }) as f32
        } else {
            self.anim.fan_fps
        };
        if fps > 0.0 {
            ctx.request_repaint_after(Duration::from_secs_f32(1.0 / fps));
        }
    }
}
