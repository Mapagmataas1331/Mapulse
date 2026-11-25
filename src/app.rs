//! The application: window/tray state machine, tile canvas, edit mode,
//! settings and tile editor windows.

use crate::alerts;
use crate::config::{Config, FanIcon, FanRole, Level, LhmMode, Preset};
use crate::fans;
use crate::layout::{self, ALL_KINDS, SensorStyle, Tile, TileKind};
use crate::sensors::lhm::{self, SetupError};
use crate::sensors::{Kind, Role, Sampler, SourceOpts, SourceState};
use crate::theme::{self, *};
use crate::tiles::{self, Anim};
use crate::tray::{self, Action, Actions};
use crate::win;
use egui::{
    Align2, Color32, CursorIcon, Id, Pos2, Rect, ResizeDirection, Sense, Stroke, StrokeKind,
    ViewportCommand, pos2, vec2,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub fn level(l: Level) -> egui::WindowLevel {
    match l {
        Level::Normal => egui::WindowLevel::Normal,
        Level::OnTop => egui::WindowLevel::AlwaysOnTop,
        Level::OnBottom => egui::WindowLevel::AlwaysOnBottom,
    }
}

pub fn winit_level(l: Level) -> winit::window::WindowLevel {
    match l {
        Level::Normal => winit::window::WindowLevel::Normal,
        Level::OnTop => winit::window::WindowLevel::AlwaysOnTop,
        Level::OnBottom => winit::window::WindowLevel::AlwaysOnBottom,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum DragMode {
    Move,
    Resize,
}

struct Drag {
    id: u64,
    mode: DragMode,
    orig: (i32, i32, i32, i32),
    acc: egui::Vec2,
}

/// What we last told the OS window, to only send commands on change.
#[derive(PartialEq, Clone)]
struct Applied {
    borderless: bool,
    level: Level,
    click_through: bool,
    scale: f32,
}

pub struct MapulseApp {
    cfg: Config,
    saved: Config,
    dirty_at: Option<Instant>,
    sampler: Sampler,
    hwnd: isize,
    active: bool,
    tray: Option<tray::Tray>,
    actions: Actions,
    edit: bool,
    settings_open: bool,
    editing_tile: Option<u64>,
    drag: Option<Drag>,
    anim: Anim,
    last_frame: Instant,
    logo: Option<egui::TextureHandle>,
    applied: Applied,
    pending_hide: u8,
    lhm_generation: u32,
    filter: String,
    autostart: bool,
    frames: u64,
    shown_at: Instant,
    snapshot: Option<String>,
    snapshot_now: Option<String>,
    dump: Option<String>,
    /// one-time sensor setup (UAC) running on a worker thread
    setup_job: Option<std::sync::mpsc::Receiver<Result<String, SetupError>>>,
    setup_tried: bool,
    setup_msg: Option<(bool, String)>,
    /// expand the "Fans & pumps" settings section on the next frame
    open_fans: bool,
    /// re-apply the DWM frame attributes for a few frames after a style change
    frame_fix: u8,
    /// test overrides active: never write config.toml
    no_save: bool,
    /// last pointer/keyboard activity over the window (OLED idle timers)
    last_input: Instant,
    /// eased OLED brightness and title/label opacity, 0..1
    oled_dim: f32,
    oled_labels: f32,
    /// hotkey spec currently registered, and whether that worked
    hotkey_applied: Option<String>,
    hotkey_ok: bool,
    /// Settings → Layouts
    preset_name: String,
    layout_msg: Option<(bool, String)>,
    /// sample tick the tray tooltip was last built from
    tray_tick: u64,
}

/// Exponential approach of `v` to `target` with time constant `tau`;
/// returns true while still moving.
fn ease_to(v: &mut f32, target: f32, tau: f32, dt: f32) -> bool {
    let d = target - *v;
    if d.abs() < 0.004 {
        *v = target;
        return false;
    }
    *v += d * (1.0 - (-dt / tau.max(0.01)).exp());
    true
}

impl MapulseApp {
    pub fn new(ctx: &egui::Context, hwnd: isize, cfg: Config, start_hidden: bool) -> Self {
        let ctx = ctx.clone();
        let actions: Actions = Arc::new(Mutex::new(Vec::new()));
        let tray = tray::create(
            hwnd,
            ctx.clone(),
            actions.clone(),
            cfg.appearance.level == Level::OnTop,
            cfg.appearance.click_through,
        );
        let sampler = Sampler::spawn(
            ctx.clone(),
            Duration::from_millis(cfg.behavior.refresh_ms as u64),
            opts_of(&cfg, 0),
        );
        let logo = {
            static WHITE: &[u8] = include_bytes!("../assets/logo_white_64.rgba");
            let img = egui::ColorImage::from_rgba_unmultiplied([64, 64], WHITE);
            Some(ctx.load_texture("logo", img, egui::TextureOptions::LINEAR))
        };
        ctx.set_zoom_factor(cfg.appearance.ui_scale);
        win::set_frameless(hwnd, cfg.appearance.borderless);
        let applied = Applied {
            borderless: cfg.appearance.borderless,
            level: cfg.appearance.level,
            click_through: cfg.appearance.click_through,
            scale: cfg.appearance.ui_scale,
        };
        Self {
            saved: cfg.clone(),
            cfg,
            dirty_at: None,
            sampler,
            hwnd,
            active: false,
            tray,
            actions,
            edit: std::env::var_os("MAPULSE_EDIT").is_some(),
            // MAPULSE_OPEN_SETTINGS=fans: open Settings → Fans & pumps (docs screenshots)
            settings_open: std::env::var_os("MAPULSE_OPEN_SETTINGS").is_some(),
            editing_tile: None,
            drag: None,
            anim: Anim {
                debug_spin: std::env::var_os("MAPULSE_DEBUG_SPIN").is_some(),
                ..Default::default()
            },
            last_frame: Instant::now(),
            logo,
            applied,
            pending_hide: if start_hidden { 2 } else { 0 },
            lhm_generation: 0,
            filter: String::new(),
            autostart: win::autostart_enabled(),
            frames: 0,
            shown_at: Instant::now(),
            snapshot: std::env::var("MAPULSE_SNAPSHOT").ok(),
            snapshot_now: None,
            dump: std::env::var("MAPULSE_DUMP").ok(),
            setup_job: None,
            // MAPULSE_NO_SETUP=1: never prompt automatically (testing)
            setup_tried: std::env::var_os("MAPULSE_NO_SETUP").is_some(),
            setup_msg: None,
            open_fans: std::env::var("MAPULSE_OPEN_SETTINGS").is_ok_and(|v| v == "fans"),
            frame_fix: 3,
            no_save: std::env::var_os("MAPULSE_SIZE").is_some()
                || std::env::var_os("MAPULSE_BORDERLESS").is_some(),
            // MAPULSE_IDLE=<s>: pretend the user has been away this long (screenshots)
            last_input: std::env::var("MAPULSE_IDLE")
                .ok()
                .and_then(|v| v.parse().ok())
                .and_then(|s| Instant::now().checked_sub(Duration::from_secs(s)))
                .unwrap_or_else(Instant::now),
            oled_dim: 1.0,
            oled_labels: 1.0,
            hotkey_applied: None,
            hotkey_ok: true,
            preset_name: String::new(),
            layout_msg: None,
            tray_tick: 0,
        }
    }

    /// Start the one-time elevated setup (PawnIO driver + sensor service).
    fn start_setup(&mut self, uninstall: bool, ctx: &egui::Context) {
        if self.setup_job.is_some() {
            return;
        }
        self.setup_tried = true;
        self.setup_msg = Some((
            true,
            if uninstall {
                "Removing sensor service…"
            } else {
                "Setting up sensors… (accept the Windows prompt)"
            }
            .into(),
        ));
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(lhm::run_setup(uninstall));
            ctx.request_repaint();
        });
        self.setup_job = Some(rx);
    }

    fn poll_setup(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.setup_job {
            if let Ok(r) = rx.try_recv() {
                self.setup_job = None;
                match r {
                    Ok(msg) => {
                        self.cfg.sources.setup_declined = false;
                        self.setup_msg = Some((true, msg));
                    }
                    Err(SetupError::Declined) => {
                        self.cfg.sources.setup_declined = true;
                        self.setup_msg = Some((false, "Setup was cancelled. CPU/board temperatures stay unavailable until you run it.".into()));
                    }
                    Err(SetupError::Failed(e)) => self.setup_msg = Some((false, e)),
                }
                self.lhm_generation += 1; // reconnect with whatever is installed now
            }
            return;
        }
        // first need: ask once (single UAC prompt), only while the window is visible
        if self.active
            && !self.setup_tried
            && !self.cfg.sources.setup_declined
            && self.cfg.sources.lhm == LhmMode::Auto
            && self.shown_at.elapsed() > Duration::from_secs(2)
        {
            let need = self.sampler.store().setup_needed.is_some();
            if need {
                self.start_setup(false, ctx);
            }
        }
    }

    pub fn quit(&mut self) {
        if !self.no_save {
            self.cfg.save();
        }
        self.sampler.shutdown();
        self.tray = None; // removes the tray icon
        // give the sampler a moment to stop the helper process cleanly
        std::thread::sleep(Duration::from_millis(60));
        std::process::exit(0);
    }

    fn handle_actions(&mut self, ctx: &egui::Context) {
        let acts: Vec<Action> = std::mem::take(&mut *self.actions.lock().unwrap());
        for a in acts {
            match a {
                Action::Settings => self.settings_open = true,
                Action::ToggleEdit => self.edit = !self.edit,
                Action::OnTopToggled => {
                    let on = self.tray.as_ref().is_some_and(|t| t.ontop.is_checked());
                    self.cfg.appearance.level = if on { Level::OnTop } else { Level::Normal };
                }
                Action::ClickThroughToggled => {
                    self.cfg.appearance.click_through =
                        self.tray.as_ref().is_some_and(|t| t.click.is_checked());
                }
                Action::Quit => self.quit(),
            }
            ctx.request_repaint();
        }
    }

    fn sync_window(&mut self, ctx: &egui::Context) {
        let a = &self.cfg.appearance;
        let want = Applied {
            borderless: a.borderless,
            level: a.level,
            click_through: a.click_through,
            scale: a.ui_scale,
        };
        if want == self.applied {
            return;
        }
        if want.borderless != self.applied.borderless {
            ctx.send_viewport_cmd(ViewportCommand::Decorations(!want.borderless));
            // winit restyles the window when it applies the command; set the
            // DWM frame attributes again afterwards
            self.frame_fix = 3;
        }
        if want.level != self.applied.level {
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(level(want.level)));
            if let Some(t) = &self.tray {
                t.ontop.set_checked(want.level == Level::OnTop);
            }
        }
        if want.click_through != self.applied.click_through {
            ctx.send_viewport_cmd(ViewportCommand::MousePassthrough(want.click_through));
            if let Some(t) = &self.tray {
                t.click.set_checked(want.click_through);
            }
        }
        self.applied = want;
    }

    fn track_geometry(&mut self, ctx: &egui::Context) {
        let (outer, inner, min) = ctx.input(|i| {
            let v = i.viewport();
            (v.outer_rect, v.inner_rect, v.minimized.unwrap_or(false))
        });
        if min || !self.active {
            return;
        }
        if let (Some(o), Some(i)) = (outer, inner) {
            // viewport rects are in zoomed points; the window is created in
            // unzoomed logical units
            let z = ctx.zoom_factor();
            let w = &mut self.cfg.window;
            let (x, y) = (Some((o.min.x * z).round()), Some((o.min.y * z).round()));
            let (iw, ih) = ((i.width() * z).round(), (i.height() * z).round());
            if w.x != x || w.y != y || (w.w - iw).abs() > 0.5 || (w.h - ih).abs() > 0.5 {
                w.x = x;
                w.y = y;
                w.w = iw;
                w.h = ih;
            }
        }
    }

    fn maybe_save(&mut self) {
        if self.no_save {
            return;
        }
        if self.cfg != self.saved {
            let t = *self.dirty_at.get_or_insert_with(Instant::now);
            if t.elapsed() > Duration::from_millis(1200) && self.drag.is_none() {
                self.cfg.save();
                self.saved = self.cfg.clone();
                self.dirty_at = None;
            }
        } else {
            self.dirty_at = None;
        }
    }

    /// Outer margin = tile gap, so the spacing is the same everywhere.
    fn margin(&self) -> f32 {
        self.cfg.appearance.gap.max(4.0)
    }

    /// The grid always fills the window: origin and cell size for `full`.
    fn grid(&self, full: Rect) -> (Pos2, egui::Vec2) {
        let a = &self.cfg.appearance;
        let m = self.margin();
        let cw = (full.width() - 2.0 * m + a.gap) / a.grid_cols.max(1) as f32;
        let ch = (full.height() - 2.0 * m + a.gap) / a.grid_rows.max(1) as f32;
        (full.min + vec2(m, m), vec2(cw.max(1.0), ch.max(1.0)))
    }

    fn tile_rect(&self, origin: Pos2, cell: egui::Vec2, t: &Tile) -> Rect {
        let gap = self.cfg.appearance.gap;
        Rect::from_min_size(
            origin + vec2(t.x as f32 * cell.x, t.y as f32 * cell.y),
            vec2(t.w as f32 * cell.x - gap, t.h as f32 * cell.y - gap),
        )
    }

    /// Zoom so the layout's design size (cols × rows grid cells) fits the
    /// window: text, rings and icons grow and shrink with the window, the
    /// grid stretches to fill the rest. Quantized so resizing doesn't
    /// re-rasterize the font atlas at every pixel.
    fn fit_zoom(&self, ctx: &egui::Context) {
        let a = &self.cfg.appearance;
        let z = ctx.zoom_factor();
        let screen = ctx.content_rect();
        let (w, h) = (screen.width() * z, screen.height() * z);
        let k = if a.fit_window && w > 0.0 && h > 0.0 {
            let m = self.margin() * 2.0;
            let dw = a.grid_cols as f32 * a.grid + m;
            let dh = a.grid_rows as f32 * a.grid + m;
            ((w / dw).min(h / dh).clamp(0.6, 3.0) * 20.0).round() / 20.0
        } else {
            1.0
        };
        let want = (a.ui_scale * k).clamp(0.5, 4.0);
        if (want - z).abs() > 0.001 {
            ctx.set_zoom_factor(want);
            ctx.request_repaint();
        }
    }

    fn add_tile(&mut self, kind: TileKind, sensors: Vec<String>) -> u64 {
        let (w, h) = kind.default_size();
        let cols = self.cfg.appearance.grid_cols;
        let (w, h) = (w.min(cols), h);
        let (x, y) = layout::find_free(&self.cfg.tiles, w, h, cols);
        let id = self.cfg.tiles.iter().map(|t| t.id).max().unwrap_or(0) + 1;
        // no free spot inside the grid: grow it downwards
        let a = &mut self.cfg.appearance;
        a.grid_rows = a.grid_rows.max(y + h);
        let mut t = Tile::new(id, kind, x, y, w, h);
        t.sensors = sensors;
        self.cfg.tiles.push(t);
        id
    }

    fn main_menu(&mut self, ui: &mut egui::Ui) {
        if ui
            .button(if self.edit {
                "Done editing"
            } else {
                "Edit layout"
            })
            .clicked()
        {
            self.edit = !self.edit;
            ui.close();
        }
        if ui.button("Settings…").clicked() {
            self.settings_open = true;
            ui.close();
        }
        ui.separator();
        let a = &mut self.cfg.appearance;
        let mut top = a.level == Level::OnTop;
        if ui.checkbox(&mut top, "Always on top").changed() {
            a.level = if top { Level::OnTop } else { Level::Normal };
        }
        let mut bottom = a.level == Level::OnBottom;
        if ui
            .checkbox(&mut bottom, "Pin to desktop (stay below)")
            .changed()
        {
            a.level = if bottom {
                Level::OnBottom
            } else {
                Level::Normal
            };
        }
        ui.checkbox(&mut a.borderless, "Borderless");
        if ui
            .checkbox(&mut a.click_through, "Click-through (undo from tray)")
            .changed()
        {
            ui.close();
        }
        ui.horizontal(|ui| {
            ui.label("Background");
            ui.add(egui::Slider::new(&mut a.bg_opacity, 0.0..=1.0).show_value(false));
        });
        ui.separator();
        if ui.button("Hide to tray").clicked() {
            win::hide(self.hwnd);
            ui.close();
        }
        if ui.button("Quit").clicked() {
            self.quit();
        }
    }
}

fn opts_of(cfg: &Config, generation: u32) -> SourceOpts {
    SourceOpts {
        hwinfo: cfg.sources.hwinfo,
        nvml: cfg.sources.nvml,
        gpu_counters: cfg.sources.gpu_counters,
        lhm: cfg.sources.lhm,
        lhm_generation: generation,
        sim_pump: std::env::var_os("MAPULSE_SIM_PUMP").is_some_and(|v| v != "0"),
    }
}

impl MapulseApp {
    /// A pending MAPULSE_SNAPSHOT path, taken by the shell right after drawing.
    pub fn take_snapshot(&mut self) -> Option<String> {
        self.snapshot_now.take()
    }

    pub fn clear_color(&self) -> [f32; 4] {
        if self.pending_hide > 0 {
            return [0.0; 4];
        }
        let a = self.cfg.appearance.bg_opacity;
        if self.cfg.oled.enabled && self.cfg.oled.pure_black {
            return [0.0, 0.0, 0.0, a];
        }
        // premultiplied near-black
        let g = 8.0 / 255.0 * a;
        [g, g, g * 1.2, a]
    }

    pub fn logic(&mut self, ctx: &egui::Context) {
        self.handle_actions(ctx);
        if self.hotkey_applied.as_deref() != Some(self.cfg.behavior.hotkey.as_str()) {
            self.hotkey_ok = win::set_hotkey(self.hwnd, &self.cfg.behavior.hotkey);
            self.hotkey_applied = Some(self.cfg.behavior.hotkey.clone());
        }

        // Close button -> tray (if enabled)
        if ctx.input(|i| i.viewport().close_requested())
            && self.cfg.behavior.close_to_tray
            && self.tray.is_some()
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            win::hide(self.hwnd);
        }
        if self.cfg.behavior.minimize_to_tray
            && win::is_minimized(self.hwnd)
            && win::is_visible(self.hwnd)
        {
            win::hide(self.hwnd);
        }
        if self.pending_hide == 1 {
            win::hide(self.hwnd);
            self.pending_hide = 0;
        }

        // The heart of the "no work when hidden" rule.
        let shown = win::is_shown(self.hwnd) && self.pending_hide == 0;
        if shown != self.active {
            self.active = shown;
            self.sampler.set_active(shown);
            if shown {
                self.last_frame = Instant::now();
                self.shown_at = Instant::now();
            } else {
                if let Some(t) = &mut self.tray {
                    t.set_tooltip("Mapulse (hidden, sensors paused)".into());
                }
                self.tray_tick = 0;
                // Hand RAM back to Windows while we sit in the tray.
                win::trim_working_set();
            }
        }
        self.sampler
            .set_interval(Duration::from_millis(self.cfg.behavior.refresh_ms as u64));
        self.poll_setup(ctx);
        self.sampler
            .set_opts(opts_of(&self.cfg, self.lhm_generation));
        self.sync_window(ctx);
        self.track_geometry(ctx);
        self.maybe_save();
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.frames += 1;
        if self.pending_hide > 0 {
            // first frame must be painted for eframe to finish init; keep it empty
            self.pending_hide = 1;
            ctx.request_repaint();
            return;
        }
        let now = Instant::now();
        // after an idle stretch (no frames between samples) start the glide
        // from a normal frame step instead of jumping most of the way at once
        self.anim.dt = (now - self.last_frame).as_secs_f32().min(0.05);
        self.last_frame = now;
        self.anim.fps = self.cfg.behavior.anim_fps;
        self.anim.animating = false;
        let dt = self.anim.dt;

        // ---- OLED: idle dimming / label fade / pixel shift -------------------
        let o = self.cfg.oled.clone();
        let input = ctx.input(|i| {
            i.pointer.delta() != egui::Vec2::ZERO
                || i.pointer.any_down()
                || i.smooth_scroll_delta != egui::Vec2::ZERO
                || !i.keys_down.is_empty()
        });
        if input || self.edit || self.settings_open || self.editing_tile.is_some() {
            self.last_input = now;
        }
        let idle = (now - self.last_input).as_secs_f32();
        let after = |s: u32| o.enabled && s > 0 && idle > s as f32;
        let (dim_t, lab_t) = (
            if after(o.dim_after_s) { o.dim_to } else { 1.0 },
            if after(o.hide_labels_after_s) {
                0.0
            } else {
                1.0
            },
        );
        // wake up quickly, fall asleep slowly
        let tau = |cur: f32, t: f32| if t > cur { 0.12 } else { 1.2 };
        let (td, tl) = (tau(self.oled_dim, dim_t), tau(self.oled_labels, lab_t));
        if ease_to(&mut self.oled_dim, dim_t, td, dt)
            | ease_to(&mut self.oled_labels, lab_t, tl, dt)
        {
            self.anim.animating = true;
        }

        self.fit_zoom(&ctx);
        if self.frame_fix > 0 {
            self.frame_fix -= 1;
            win::set_frameless(self.hwnd, self.cfg.appearance.borderless);
            ctx.request_repaint();
        }
        let full = ui.max_rect();
        // pixel shift: the layout walks a small orbit (8 positions, visited
        // in a star pattern so consecutive steps are far apart)
        let area = if o.enabled && o.pixel_shift && !self.edit {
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
        let (origin, cell) = self.grid(area);
        let mut painter = ui.painter().clone();
        painter.multiply_opacity(self.oled_dim);

        // ---- borderless window resizing via edges ---------------------------
        let mut edge_hit = false;
        if self.cfg.appearance.borderless
            && !self.edit
            && let Some(pos) = ctx.input(|i| i.pointer.hover_pos())
        {
            let m = 6.0;
            let (l, r, t, b) = (
                pos.x < full.left() + m,
                pos.x > full.right() - m,
                pos.y < full.top() + m,
                pos.y > full.bottom() - m,
            );
            let dir = match (l, r, t, b) {
                (true, _, true, _) => {
                    Some((ResizeDirection::NorthWest, CursorIcon::ResizeNorthWest))
                }
                (_, true, true, _) => {
                    Some((ResizeDirection::NorthEast, CursorIcon::ResizeNorthEast))
                }
                (true, _, _, true) => {
                    Some((ResizeDirection::SouthWest, CursorIcon::ResizeSouthWest))
                }
                (_, true, _, true) => {
                    Some((ResizeDirection::SouthEast, CursorIcon::ResizeSouthEast))
                }
                (true, ..) => Some((ResizeDirection::West, CursorIcon::ResizeWest)),
                (_, true, ..) => Some((ResizeDirection::East, CursorIcon::ResizeEast)),
                (_, _, true, _) => Some((ResizeDirection::North, CursorIcon::ResizeNorth)),
                (.., true) => Some((ResizeDirection::South, CursorIcon::ResizeSouth)),
                _ => None,
            };
            if let Some((d, icon)) = dir {
                edge_hit = true;
                ctx.set_cursor_icon(icon);
                if ctx.input(|i| i.pointer.primary_pressed()) {
                    ctx.send_viewport_cmd(ViewportCommand::BeginResize(d));
                }
            }
        }

        // ---- background: drag window, context menu ---------------------------
        let bg = ui.interact(full, Id::unique("bg"), Sense::click_and_drag());
        if bg.drag_started() && !edge_hit {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        bg.context_menu(|ui| self.main_menu(ui));

        if self.edit {
            let dot = Color32::from_white_alpha(26);
            let a = &self.cfg.appearance;
            for r in 0..=a.grid_rows {
                for c in 0..=a.grid_cols {
                    painter.circle_filled(
                        origin + vec2(c as f32 * cell.x, r as f32 * cell.y)
                            - vec2(a.gap, a.gap) * 0.5 * (r.min(1).min(c.min(1)) as f32),
                        1.0,
                        dot,
                    );
                }
            }
        }

        // ---- tiles ------------------------------------------------------------
        let mut store = self.sampler.store();
        if store.ease(self.anim.dt, self.cfg.behavior.smooth_ms as f32 / 1000.0) {
            self.anim.animating = true;
        }
        let a = self.cfg.appearance.clone();
        let black = o.enabled && o.pure_black;
        let tile_rgb = if black {
            Color32::BLACK
        } else {
            Color32::from_rgb(22, 22, 28)
        };
        let border = Color32::from_white_alpha(if a.tile_border && !black { 16 } else { 0 });
        let al = self.cfg.alerts.clone();
        let time = ctx.input(|i| i.time) as f32;
        let mut reset_minmax = false;
        let radius = a.radius.clamp(0.0, 40.0) as u8;
        let mut remove: Option<u64> = None;
        let mut edit_tile: Option<u64> = None;
        let mut moved: Option<(u64, (i32, i32, i32, i32))> = None;
        let mut start_drag: Option<Drag> = None;
        let mut stop_drag = false;
        let mut drag_delta = egui::Vec2::ZERO;
        let scroll = ctx.input(|i| i.smooth_scroll_delta.y);

        for t in &self.cfg.tiles {
            let rect = self.tile_rect(origin, cell, t);
            if !rect.intersects(full) {
                continue;
            }
            let resp = ui.interact(rect, Id::unique(("tile", t.id)), Sense::click_and_drag());
            let base = t.opacity.unwrap_or(a.tile_opacity);
            // alert mode: calm tiles fade back, tiles with problems come
            // forward (more opaque, tinted, glowing in their status colour)
            let (lvl, raw, acol) = if al.enabled {
                let x = alerts::of_tile(&self.cfg, &store, t);
                let e = self.anim.alert.entry(t.id).or_insert(x.level);
                if ease_to(e, x.level, 0.35, dt) {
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
                let pf = if al.pulse && raw >= 0.75 {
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
                // soft outer glow into the gap
                let reach = (a.gap * 0.5).clamp(1.5, 4.5);
                for i in 1..=3 {
                    let d = reach * i as f32 / 3.0;
                    painter.rect_stroke(
                        rect.expand(d - 0.75),
                        radius.saturating_add(d as u8),
                        Stroke::new(1.5, acol.gamma_multiply(g * 0.4 / i as f32)),
                        StrokeKind::Inside,
                    );
                }
            } else if border.a() > 0 {
                painter.rect_stroke(
                    rect,
                    radius,
                    Stroke::new(1.0, border.gamma_multiply(op)),
                    StrokeKind::Inside,
                );
            }
            let mut tp = painter.with_clip_rect(rect.intersect(full));
            tp.multiply_opacity(op);
            let mut c = tiles::Ctx {
                cfg: &self.cfg,
                store: &store,
                anim: &mut self.anim,
                logo: self.logo.as_ref().map(|t| t.id()),
                k: 1.0,
                labels: self.oled_labels,
            };
            let hint = tiles::paint(&tp, rect, t, &mut c);

            if resp.hovered() && scroll != 0.0 {
                let s = self.anim.scroll.entry(t.id).or_insert(0.0);
                *s = (*s - scroll / 19.0).max(0.0);
            }

            if self.edit {
                let accent = theme::ACCENT;
                painter.rect_stroke(
                    rect,
                    radius,
                    Stroke::new(1.5, accent.gamma_multiply(0.8)),
                    StrokeKind::Inside,
                );
                // resize grip
                let grip = Rect::from_min_max(rect.max - vec2(16.0, 16.0), rect.max);
                for k in 0..3 {
                    let o = 4.0 + k as f32 * 4.0;
                    painter.line_segment(
                        [
                            pos2(rect.right() - o, rect.bottom() - 3.0),
                            pos2(rect.right() - 3.0, rect.bottom() - o),
                        ],
                        Stroke::new(1.5, accent),
                    );
                }
                // buttons
                let close = Rect::from_center_size(
                    pos2(rect.right() - 14.0, rect.top() + 14.0),
                    vec2(20.0, 20.0),
                );
                let gear = Rect::from_center_size(
                    pos2(rect.right() - 38.0, rect.top() + 14.0),
                    vec2(20.0, 20.0),
                );
                let cr = ui
                    .interact(close, Id::unique(("close", t.id)), Sense::click())
                    .on_hover_text("Remove tile");
                let gr = ui
                    .interact(gear, Id::unique(("gear", t.id)), Sense::click())
                    .on_hover_text("Edit tile");
                painter.circle_filled(
                    close.center(),
                    10.0,
                    if cr.hovered() {
                        CRIT
                    } else {
                        Color32::from_black_alpha(200)
                    },
                );
                crate::widgets::icon_close(&painter, close.center(), 3.6, TEXT);
                painter.circle_filled(
                    gear.center(),
                    10.0,
                    if gr.hovered() {
                        accent
                    } else {
                        Color32::from_black_alpha(200)
                    },
                );
                crate::widgets::icon_pencil(&painter, gear.center(), 5.0, TEXT);
                if cr.clicked() {
                    remove = Some(t.id);
                }
                if gr.clicked() || resp.double_clicked() {
                    edit_tile = Some(t.id);
                }
                if resp.drag_started() {
                    let p = resp.interact_pointer_pos().unwrap_or(rect.center());
                    let mode = if grip.expand(4.0).contains(p) {
                        DragMode::Resize
                    } else {
                        DragMode::Move
                    };
                    start_drag = Some(Drag {
                        id: t.id,
                        mode,
                        orig: (t.x, t.y, t.w, t.h),
                        acc: egui::Vec2::ZERO,
                    });
                    ctx.set_cursor_icon(CursorIcon::Grabbing);
                }
                if resp.dragged() {
                    drag_delta = resp.drag_delta();
                }
                if resp.drag_stopped() {
                    stop_drag = true;
                }
                if resp.hovered() {
                    let p = ctx.input(|i| i.pointer.hover_pos()).unwrap_or_default();
                    ctx.set_cursor_icon(if grip.expand(4.0).contains(p) {
                        CursorIcon::ResizeNwSe
                    } else {
                        CursorIcon::Grab
                    });
                }
            } else {
                if resp.drag_started() && !edge_hit {
                    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }
                if let Some(h) = hint
                    && !h.is_empty()
                {
                    resp.clone().on_hover_text(h);
                }
            }
            resp.context_menu(|ui| {
                if ui.button("Edit this tile…").clicked() {
                    edit_tile = Some(t.id);
                    ui.close();
                }
                if ui.button("Remove this tile").clicked() {
                    remove = Some(t.id);
                    ui.close();
                }
                if ui.button("Reset min / max").clicked() {
                    reset_minmax = true;
                    ui.close();
                }
                ui.separator();
                if ui
                    .button(if self.edit {
                        "Done editing"
                    } else {
                        "Edit layout"
                    })
                    .clicked()
                {
                    self.edit = !self.edit;
                    ui.close();
                }
                if ui.button("Settings…").clicked() {
                    self.settings_open = true;
                    ui.close();
                }
                if ui.button("Hide to tray").clicked() {
                    win::hide(self.hwnd);
                    ui.close();
                }
            });
        }
        if reset_minmax {
            store.reset_minmax();
        }
        // tray tooltip with the key readings (only while visible: hidden
        // means no sampling at all)
        if store.tick != self.tray_tick
            && let Some(tray) = &mut self.tray
        {
            self.tray_tick = store.tick;
            let cfg = &self.cfg;
            let mut tip = String::from("Mapulse");
            let mut line = |name: &str, load: Option<f32>, temp: Option<f32>| {
                let mut parts = Vec::new();
                if let Some(l) = load {
                    parts.push(format!("{l:.0}%"));
                }
                if let Some(t) = temp {
                    parts.push(theme::fmt_temp(cfg, t));
                }
                if !parts.is_empty() {
                    tip += &format!("\n{name} {}", parts.join(" · "));
                }
            };
            line("CPU", store.val(Role::CpuLoad), store.val(Role::CpuTemp));
            line("GPU", store.val(Role::GpuLoad), store.val(Role::GpuTemp));
            line("RAM", store.val(Role::RamLoad), None);
            tray.set_tooltip(tip);
        }
        drop(store);

        // apply drag (snap to grid live)
        if let Some(d) = start_drag {
            self.drag = Some(d);
        }
        if let Some(d) = &mut self.drag {
            d.acc += drag_delta;
            let (dx, dy) = (
                (d.acc.x / cell.x).round() as i32,
                (d.acc.y / cell.y).round() as i32,
            );
            let (x, y, w, h) = d.orig;
            let (gc, gr) = (self.cfg.appearance.grid_cols, self.cfg.appearance.grid_rows);
            let n = match d.mode {
                DragMode::Move => (
                    (x + dx).clamp(0, (gc - w).max(0)),
                    (y + dy).clamp(0, (gr - h).max(0)),
                    w,
                    h,
                ),
                DragMode::Resize => (
                    x,
                    y,
                    (w + dx).clamp(2, (gc - x).max(2)),
                    (h + dy).clamp(2, (gr - y).max(2)),
                ),
            };
            moved = Some((d.id, n));
        }
        if let Some((id, (x, y, w, h))) = moved
            && let Some(t) = self.cfg.tiles.iter_mut().find(|t| t.id == id)
        {
            (t.x, t.y, t.w, t.h) = (x, y, w, h);
        }
        if stop_drag {
            self.drag = None;
        }
        if let Some(id) = remove {
            self.cfg.tiles.retain(|t| t.id != id);
            if self.editing_tile == Some(id) {
                self.editing_tile = None;
            }
        }
        if let Some(id) = edit_tile {
            self.editing_tile = Some(id);
        }

        // ---- edit toolbar -------------------------------------------------------
        if self.edit {
            egui::Area::new(Id::unique("edit_bar"))
                .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -10.0))
                .show(&ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.menu_button("Add tile", |ui| {
                                for k in ALL_KINDS {
                                    if ui.button(k.label()).clicked() {
                                        let id = self.add_tile(*k, Vec::new());
                                        if matches!(k, TileKind::Sensor | TileKind::List) {
                                            self.editing_tile = Some(id);
                                        }
                                        ui.close();
                                    }
                                }
                            });
                            if ui.button("Reset layout").clicked() {
                                self.cfg.tiles = layout::default_tiles();
                                let (c, r) = layout::extent(&self.cfg.tiles);
                                self.cfg.appearance.grid_cols = c;
                                self.cfg.appearance.grid_rows = r;
                            }
                            // grid size: tiles keep their cells, the grid still fills the window
                            let (ex, ey) = layout::extent(&self.cfg.tiles);
                            let a = &mut self.cfg.appearance;
                            ui.add(
                                egui::DragValue::new(&mut a.grid_cols)
                                    .range(ex.max(4)..=120)
                                    .prefix("cols "),
                            );
                            ui.add(
                                egui::DragValue::new(&mut a.grid_rows)
                                    .range(ey.max(4)..=120)
                                    .prefix("rows "),
                            );
                            if ui.button("Settings").clicked() {
                                self.settings_open = true;
                            }
                            if ui.button("Done").clicked() {
                                self.edit = false;
                            }
                        });
                        ui.label(
                            egui::RichText::new(
                                "drag to move · drag corner to resize · double-click to configure",
                            )
                            .small()
                            .color(DIM),
                        );
                    });
                });
        }

        if self.settings_open {
            self.settings_window(&ctx);
        }
        if self.editing_tile.is_some() {
            self.tile_window(&ctx);
        }

        // ---- debug: MAPULSE_SNAPSHOT=<file> dumps our own frame (RGBA) once
        if self.active
            && self.snapshot.is_some()
            && self.shown_at.elapsed()
                > Duration::from_secs(
                    std::env::var("MAPULSE_SNAPSHOT_DELAY")
                        .ok()
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(4),
                )
        {
            self.snapshot_now = self.snapshot.take();
            ctx.request_repaint();
        }

        // ---- debug: MAPULSE_DUMP=<file> writes sources + all sensors once
        if self.active && self.dump.is_some() && self.shown_at.elapsed() > Duration::from_secs(5) {
            let path = self.dump.take().unwrap();
            let st = self.sampler.store();
            let mut out = String::new();
            for x in &st.sources {
                out += &format!("[source] {} {:?}: {}\n", x.name, x.state, x.detail);
            }
            for x in st.fresh() {
                out += &format!(
                    "{}\t{}\t{}\t{:?}\t{}\n",
                    x.id,
                    x.group,
                    x.name,
                    x.kind,
                    fmt_value(&self.cfg, x)
                );
            }
            let _ = std::fs::write(path, out);
        }

        // ---- repaint policy ----------------------------------------------------
        // Data-driven repaints come from the sampler thread. Extra frames are
        // only requested while something moves (spinning fans, values gliding
        // to a new reading) and stop as soon as everything has settled.
        if self.active && self.anim.animating {
            let fps = if self.cfg.behavior.anim_fps > 0 {
                self.cfg.behavior.anim_fps
            } else {
                30
            };
            ctx.request_repaint_after(Duration::from_secs_f32(1.0 / fps as f32));
        }
    }
}

// ------------------------------------------------------------------ windows

impl MapulseApp {
    fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = self.settings_open;
        egui::Window::new("Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([470.0, 520.0])
            .show(ctx, |ui| {
                egui::ScrollArea::both().show(ui, |ui| {
                    self.settings_ui(ui);
                });
            });
        self.settings_open = open;
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new("Appearance")
            .default_open(section_open("appearance"))
            .show(ui, |ui| {
                let a = &mut self.cfg.appearance;
                ui.add(egui::Slider::new(&mut a.bg_opacity, 0.0..=1.0).text("Window background"));
                ui.add(egui::Slider::new(&mut a.tile_opacity, 0.0..=1.0).text("Tile background"));
                ui.checkbox(&mut a.borderless, "Borderless (hide title bar and frame)");
                ui.horizontal(|ui| {
                    ui.label("Window level");
                    ui.selectable_value(&mut a.level, Level::Normal, "Normal");
                    ui.selectable_value(&mut a.level, Level::OnTop, "On top");
                    ui.selectable_value(&mut a.level, Level::OnBottom, "Desktop");
                });
                ui.checkbox(
                    &mut a.click_through,
                    "Click-through (turn off again from the tray menu)",
                );
                ui.checkbox(
                    &mut a.show_in_taskbar,
                    "Show in taskbar (applies after restart)",
                );
                ui.checkbox(&mut a.tile_titles, "Tile titles");
                ui.checkbox(&mut a.tile_border, "Tile borders");
                ui.add(egui::Slider::new(&mut a.ui_scale, 0.6..=2.0).text("UI scale"));
                ui.checkbox(&mut a.fit_window, "Scale contents with the window size");
                ui.add(
                    egui::Slider::new(&mut a.grid, 12.0..=48.0)
                        .step_by(1.0)
                        .text("Grid cell (px)"),
                );
                ui.add(
                    egui::Slider::new(&mut a.gap, 0.0..=16.0)
                        .step_by(1.0)
                        .text("Tile gap"),
                );
                ui.add(
                    egui::Slider::new(&mut a.radius, 0.0..=24.0)
                        .step_by(1.0)
                        .text("Corner radius"),
                );
            });
        let hotkey_ok = self.hotkey_ok;
        egui::CollapsingHeader::new("Behavior")
            .default_open(section_open("behavior"))
            .show(ui, |ui| {
                let b = &mut self.cfg.behavior;
                ui.add(
                    egui::Slider::new(&mut b.refresh_ms, 250..=5000)
                        .step_by(250.0)
                        .text("Refresh (ms)"),
                );
                ui.add(
                    egui::Slider::new(&mut b.anim_fps, 0..=60)
                        .text("Animation fps (0 = fans don't spin)"),
                );
                ui.add(
                    egui::Slider::new(&mut b.smooth_ms, 0..=1000)
                        .step_by(50.0)
                        .text("Smooth value changes, ms (0 = jump)"),
                );
                ui.checkbox(&mut b.close_to_tray, "Close button hides to tray");
                ui.checkbox(&mut b.minimize_to_tray, "Minimize hides to tray");
                ui.checkbox(&mut b.start_hidden, "Start hidden in tray");
                ui.horizontal(|ui| {
                    ui.label("Show / hide hotkey");
                    ui.add(
                        egui::TextEdit::singleline(&mut b.hotkey)
                            .desired_width(120.0)
                            .hint_text("off"),
                    )
                    .on_hover_text(
                        "e.g. Ctrl+Alt+M, Win+Shift+F9. Works from anywhere; empty = off.",
                    );
                });
                if !hotkey_ok && !b.hotkey.trim().is_empty() {
                    ui.label(
                        egui::RichText::new(
                            "Hotkey not active: not a valid combination or used by another app.",
                        )
                        .small()
                        .color(CRIT),
                    );
                }
                if ui
                    .checkbox(&mut self.autostart, "Start with Windows")
                    .changed()
                {
                    win::set_autostart(self.autostart);
                    self.autostart = win::autostart_enabled();
                }
                ui.label(
                    egui::RichText::new(
                        "While hidden or minimized Mapulse reads no sensors and draws nothing.",
                    )
                    .small()
                    .color(DIM),
                );
            });
        self.fans_ui(ui);
        self.alerts_ui(ui);
        self.oled_ui(ui);
        self.layouts_ui(ui);
        egui::CollapsingHeader::new("Units & colors").show(ui, |ui| {
            ui.checkbox(&mut self.cfg.fahrenheit, "Fahrenheit");
            let t = &mut self.cfg.thresholds;
            ui.add(egui::Slider::new(&mut t.temp_cool, 20.0..=70.0).text("Cool below °C"));
            ui.add(egui::Slider::new(&mut t.temp_warm, 40.0..=95.0).text("Warm from °C"));
            ui.add(egui::Slider::new(&mut t.temp_hot, 50.0..=110.0).text("Hot from °C"));
            ui.add(egui::Slider::new(&mut t.load_warn, 30.0..=95.0).text("Load warning %"));
            ui.add(egui::Slider::new(&mut t.load_crit, 50.0..=100.0).text("Load critical %"));
        });
        egui::CollapsingHeader::new("Sensor sources").default_open(section_open("sources")).show(ui, |ui| {
            let s = &mut self.cfg.sources;
            ui.checkbox(&mut s.hwinfo, "Use HWiNFO shared memory when available (cheapest, most sensors)");
            ui.checkbox(&mut s.nvml, "NVIDIA GPU via NVML");
            ui.checkbox(&mut s.gpu_counters, "Generic GPU usage via Windows counters (AMD/Intel)");
            ui.horizontal(|ui| {
                ui.label("Driver sensors (CPU/board temps, fans, voltages):");
                ui.selectable_value(&mut s.lhm, LhmMode::Auto, "On");
                ui.selectable_value(&mut s.lhm, LhmMode::Off, "Off");
            });
            let installed = lhm::service_status().is_some();
            let store_needs = self.sampler.store().setup_needed;
            ui.horizontal_wrapped(|ui| {
                let busy = self.setup_job.is_some();
                let label = if installed { "Repair / update sensor service" } else { "Set up sensors (one admin prompt)" };
                if ui.add_enabled(!busy, egui::Button::new(label)).on_hover_text(
                    "Installs the PawnIO driver (official signed installer, downloaded from its GitHub release and verified) if it is missing, \
                     and the small Mapulse Sensor Service. After that Mapulse reads CPU/board sensors without any prompt.").clicked() {
                    self.start_setup(false, ui.ctx());
                }
                if installed && ui.add_enabled(!busy, egui::Button::new("Remove sensor service")).clicked() {
                    self.start_setup(true, ui.ctx());
                }
                if ui.button("Reconnect").clicked() {
                    self.lhm_generation += 1;
                }
            });
            if let Some(why) = store_needs {
                ui.label(egui::RichText::new(format!("Needed: {why}.")).small().color(WARM));
            }
            if let Some((ok, m)) = &self.setup_msg {
                ui.label(egui::RichText::new(m).small().color(if *ok { GOOD } else { CRIT }));
            }
            let store = self.sampler.store();
            ui.add_space(4.0);
            for x in &store.sources {
                let col = match x.state {
                    SourceState::Active => GOOD,
                    SourceState::Waiting => WARM,
                    SourceState::Off => DIM,
                    SourceState::Unavailable => CRIT,
                };
                ui.horizontal_wrapped(|ui| {
                    crate::widgets::status_dot(ui, col);
                    ui.label(egui::RichText::new(x.name).strong());
                    ui.label(egui::RichText::new(&x.detail).small().color(DIM));
                });
            }
        });
        let mut add: Option<String> = None;
        let mut reset_mm = false;
        egui::CollapsingHeader::new("All sensors").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Filter");
                ui.text_edit_singleline(&mut self.filter);
                reset_mm = ui.button("Reset min / max").clicked();
            });
            let store = self.sampler.store();
            let f = self.filter.to_lowercase();
            let mut last_group = "";
            egui::Grid::new("sensors")
                .num_columns(4)
                .striped(true)
                .show(ui, |ui| {
                    for s in store.fresh() {
                        if !f.is_empty()
                            && !s.name.to_lowercase().contains(&f)
                            && !s.group.to_lowercase().contains(&f)
                        {
                            continue;
                        }
                        if s.group != last_group {
                            ui.label(egui::RichText::new(&s.group).strong().color(ACCENT));
                            ui.label("");
                            ui.label("");
                            ui.label("");
                            ui.end_row();
                            last_group = &s.group;
                        }
                        ui.label(&s.name).on_hover_text(&s.id);
                        ui.colored_label(sensor_color(&self.cfg, s), fmt_value(&self.cfg, s));
                        ui.label(
                            egui::RichText::new(format!(
                                "{} – {}",
                                fmt_at(&self.cfg, s, s.min),
                                fmt_at(&self.cfg, s, s.max)
                            ))
                            .small()
                            .color(DIM),
                        )
                        .on_hover_text("min – max since start");
                        if ui.small_button("+ tile").clicked() {
                            add = Some(s.id.clone());
                        }
                        ui.end_row();
                    }
                });
        });
        if let Some(id) = add {
            self.add_tile(TileKind::Sensor, vec![id]);
        }
        if reset_mm {
            self.sampler.store().reset_minmax();
        }
        egui::CollapsingHeader::new("About").show(ui, |ui| {
            ui.label(format!("Mapulse {}", env!("CARGO_PKG_VERSION")));
            ui.label(format!("Config: {}", crate::config::path().display()));
            if ui.button("Open config folder").clicked() {
                let _ = std::process::Command::new("explorer")
                    .arg(crate::config::dir())
                    .spawn();
            }
            if ui.button("Reset all settings").clicked() {
                self.cfg = Config::fresh();
            }
        });
    }

    /// Settings → Fans & pumps: rename, role, icon, visibility and tile
    /// placement per fan; CPU tile fan; pump detection hints.
    fn fans_ui(&mut self, ui: &mut egui::Ui) {
        let mut h = egui::CollapsingHeader::new("Fans & pumps").id_salt("fans_section");
        let jump = std::mem::take(&mut self.open_fans);
        if jump {
            h = h.open(Some(true));
        }
        let resp = h.show(ui, |ui| {
            struct View {
                id: String,
                where_: String,
                auto_name: String,
                value: String,
                detected: FanRole,
                pump_like: Option<f32>,
            }
            let (views, all_names) = {
                let store = self.sampler.store();
                let list = fans::all(&store);
                let views: Vec<View> = list
                    .iter()
                    .map(|s| {
                        View {
                            id: s.id.clone(),
                            where_: s.group.clone(),
                            auto_name: fans::auto_name(&store, s),
                            value: if s.kind == Kind::Control { format!("{:.0}%", s.value) } else { format!("{:.0} rpm", s.value) },
                            detected: fans::auto_role(&store, s),
                            pump_like: fans::pump_like(s),
                        }
                    })
                    .collect();
                let names: Vec<(String, String)> = list.iter().map(|s| (s.id.clone(), fans::name(&self.cfg, &store, s))).collect();
                (views, names)
            };
            if views.is_empty() {
                ui.label(egui::RichText::new("No fan sensors yet. Board fans and pumps need the driver sensors (Sensor sources).").small().color(DIM));
            }
            let Config { fans: fcfg, tiles, .. } = &mut self.cfg;
            ui.horizontal(|ui| {
                ui.label("CPU tile fan");
                let cur = if fcfg.cpu_fan.is_empty() {
                    "Automatic".to_string()
                } else {
                    all_names.iter().find(|(i, _)| *i == fcfg.cpu_fan).map(|(_, n)| n.clone()).unwrap_or_else(|| "(not present)".into())
                };
                egui::ComboBox::from_id_salt("cpu_fan").selected_text(cur).show_ui(ui, |ui| {
                    ui.selectable_value(&mut fcfg.cpu_fan, String::new(), "Automatic");
                    for (id, n) in &all_names {
                        ui.selectable_value(&mut fcfg.cpu_fan, id.clone(), n);
                    }
                });
            });
            ui.checkbox(&mut fcfg.pump_in_cpu_tile, "Show the pump in the CPU tile");
            ui.add_space(4.0);
            let fan_tiles: Vec<(u64, String)> = tiles
                .iter()
                .filter(|t| t.kind == TileKind::Fans)
                .enumerate()
                .map(|(n, t)| (t.id, if t.title.is_empty() { format!("Fans tile {}", n + 1) } else { t.title.clone() }))
                .collect();
            let visible_ids: Vec<String> = views.iter().filter(|v| !fcfg.get(&v.id).is_some_and(|f| f.hidden)).map(|v| v.id.clone()).collect();
            egui::Grid::new("fans_grid").num_columns(5).spacing([8.0, 6.0]).striped(true).show(ui, |ui| {
                for h in ["Show", "Sensor", "Name", "Role", "Icon"] {
                    ui.label(egui::RichText::new(h).small().color(DIM));
                }
                ui.end_row();
                for v in &views {
                    let e = fcfg.entry(&v.id);
                    let mut show = !e.hidden;
                    if ui.checkbox(&mut show, "").on_hover_text("Show in Fans tiles").changed() {
                        e.hidden = !show;
                    }
                    ui.vertical(|ui| {
                        ui.add(egui::Label::new(egui::RichText::new(format!("{}  {}", v.auto_name, v.value)).strong()).wrap_mode(egui::TextWrapMode::Extend)).on_hover_text(&v.id);
                        ui.add(egui::Label::new(egui::RichText::new(&v.where_).small().color(DIM)).wrap_mode(egui::TextWrapMode::Extend));
                        if let Some(m) = v.pump_like
                            && e.role == FanRole::Auto && v.detected != FanRole::Pump {
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new(format!("steady {m:.0} rpm: a pump?")).small().color(WARM));
                                    if ui.small_button("Mark as pump").clicked() {
                                        e.role = FanRole::Pump;
                                    }
                                });
                            }
                    });
                    ui.add_sized([92.0, 20.0], egui::TextEdit::singleline(&mut e.name).hint_text(&v.auto_name));
                    let role_txt = |r: FanRole| if r == FanRole::Auto { format!("Auto ({})", if v.detected == FanRole::Auto { "fan" } else { v.detected.label() }) } else { r.label().to_string() };
                    egui::ComboBox::from_id_salt(("role", &v.id)).width(118.0).selected_text(role_txt(e.role)).show_ui(ui, |ui| {
                        for r in FanRole::ALL {
                            ui.selectable_value(&mut e.role, r, role_txt(r));
                        }
                    });
                    egui::ComboBox::from_id_salt(("icon", &v.id)).width(72.0).selected_text(e.icon.label()).show_ui(ui, |ui| {
                        for i in FanIcon::ALL {
                            ui.selectable_value(&mut e.icon, i, i.label());
                        }
                    });
                    ui.end_row();
                    // which Fans tiles show it (only worth asking with several)
                    if fan_tiles.len() > 1 {
                        ui.label("");
                        ui.horizontal_wrapped(|ui| {
                            ui.label(egui::RichText::new("in").small().color(DIM));
                            for (tid, tname) in &fan_tiles {
                                let Some(t) = tiles.iter_mut().find(|t| t.id == *tid) else { continue };
                                let mut on = if t.sensors.is_empty() { show } else { t.sensors.contains(&v.id) };
                                if ui.checkbox(&mut on, egui::RichText::new(tname).small()).changed() {
                                    if t.sensors.is_empty() {
                                        // "all fans" until now: pin the current set, then toggle
                                        t.sensors = visible_ids.clone();
                                    }
                                    t.sensors.retain(|x| x != &v.id);
                                    if on {
                                        t.sensors.push(v.id.clone());
                                    }
                                }
                            }
                        });
                        ui.end_row();
                    }
                }
            });
            fcfg.prune();
            ui.label(
                egui::RichText::new(
                    "Pumps are found by name (PUMP, AIO_PUMP, W_PUMP…) and on AIO coolers; a fan header that runs at a steady high speed is suggested. \
                     Any fan can be marked as a pump.",
                )
                .small()
                .color(DIM),
            );
        });
        if jump {
            resp.header_response.scroll_to_me(Some(egui::Align::TOP));
        }
    }

    fn tile_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.editing_tile else { return };
        let Some(idx) = self.cfg.tiles.iter().position(|t| t.id == id) else {
            self.editing_tile = None;
            return;
        };
        let mut open = true;
        let mut remove = false;
        let mut open_fans = false;
        let store = self.sampler.store();
        let view_cfg = self.cfg.clone();
        let t = &mut self.cfg.tiles[idx];
        egui::Window::new("Tile")
            .id(Id::unique("tile_editor"))
            .open(&mut open)
            .collapsible(false)
            .default_size([360.0, 420.0])
            .show(ctx, |ui| {
                egui::Grid::new("tile_props").num_columns(2).show(ui, |ui| {
                    ui.label("Type");
                    egui::ComboBox::from_id_salt("kind")
                        .selected_text(t.kind.label())
                        .show_ui(ui, |ui| {
                            for k in ALL_KINDS {
                                ui.selectable_value(&mut t.kind, *k, k.label());
                            }
                        });
                    ui.end_row();
                    ui.label("Title");
                    ui.add(egui::TextEdit::singleline(&mut t.title).hint_text("automatic"));
                    ui.end_row();
                    ui.label("Size");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut t.w).range(2..=80).prefix("w "));
                        ui.add(egui::DragValue::new(&mut t.h).range(2..=80).prefix("h "));
                    });
                    ui.end_row();
                    ui.label("Background");
                    ui.horizontal(|ui| {
                        let mut own = t.opacity.is_some();
                        if ui.checkbox(&mut own, "own").changed() {
                            t.opacity = own.then_some(view_cfg.appearance.tile_opacity);
                        }
                        match &mut t.opacity {
                            Some(o) => {
                                ui.add(egui::Slider::new(o, 0.0..=1.0));
                            }
                            None => {
                                ui.label(egui::RichText::new("as in Settings").color(DIM));
                            }
                        }
                    });
                    ui.end_row();
                    if t.kind == TileKind::Sensor {
                        ui.label("Style");
                        egui::ComboBox::from_id_salt("style")
                            .selected_text(format!("{:?}", t.style))
                            .show_ui(ui, |ui| {
                                for s in [
                                    SensorStyle::Auto,
                                    SensorStyle::Ring,
                                    SensorStyle::Graph,
                                    SensorStyle::Number,
                                ] {
                                    ui.selectable_value(&mut t.style, s, format!("{s:?}"));
                                }
                            });
                        ui.end_row();
                    }
                });
                let picks = matches!(
                    t.kind,
                    TileKind::Sensor | TileKind::List | TileKind::Temps | TileKind::Fans
                );
                if picks {
                    ui.separator();
                    let single = t.kind == TileKind::Sensor;
                    ui.label(match t.kind {
                        TileKind::Sensor => "Sensor",
                        TileKind::List => "Sensors to show",
                        _ => "Only show these (none = all)",
                    });
                    ui.horizontal(|ui| {
                        ui.label("Filter");
                        ui.text_edit_singleline(&mut self.filter);
                    });
                    let f = self.filter.to_lowercase();
                    egui::ScrollArea::vertical()
                        .max_height(300.0)
                        .show(ui, |ui| {
                            for s in store.fresh() {
                                let kind_ok = match t.kind {
                                    TileKind::Temps => s.kind == Kind::Temperature,
                                    TileKind::Fans => matches!(s.kind, Kind::Fan | Kind::Control),
                                    _ => true,
                                };
                                if !kind_ok {
                                    continue;
                                }
                                if !f.is_empty()
                                    && !s.name.to_lowercase().contains(&f)
                                    && !s.group.to_lowercase().contains(&f)
                                {
                                    continue;
                                }
                                let mut on = t.sensors.iter().any(|x| x == &s.id);
                                let label = format!(
                                    "{} · {}  ({})",
                                    s.group,
                                    s.name,
                                    fmt_value(&view_cfg, s)
                                );
                                if ui.checkbox(&mut on, label).changed() {
                                    if single {
                                        t.sensors = if on { vec![s.id.clone()] } else { vec![] };
                                    } else if on {
                                        t.sensors.push(s.id.clone());
                                    } else {
                                        t.sensors.retain(|x| x != &s.id);
                                    }
                                }
                            }
                        });
                }
                if t.kind == TileKind::Fans && ui.button("Fan names, roles & pumps…").clicked() {
                    open_fans = true;
                }
                ui.separator();
                if ui.button("Remove tile").clicked() {
                    remove = true;
                }
            });
        drop(store);
        if open_fans {
            self.open_fans = true;
            self.settings_open = true;
        }
        if remove {
            self.cfg.tiles.retain(|t| t.id != id);
            open = false;
        }
        if !open {
            self.editing_tile = None;
        }
    }
}

fn fmt_at(cfg: &Config, s: &crate::sensors::Sensor, v: f32) -> String {
    let mut x = s.clone();
    x.value = v;
    fmt_value(cfg, &x)
}

impl MapulseApp {
    /// Settings → Alert highlighting.
    fn alerts_ui(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new("Alert highlighting")
            .default_open(section_open("alerts") && sections_env().is_some())
            .show(ui, |ui| {
                let al = &mut self.cfg.alerts;
                ui.checkbox(
                    &mut al.enabled,
                    "Fade calm tiles, bring tiles with problems forward",
                );
                ui.add_enabled_ui(al.enabled, |ui| {
                    ui.add(
                        egui::Slider::new(&mut al.calm_opacity, 0.05..=1.0)
                            .text("Calm tile opacity"),
                    );
                    ui.checkbox(&mut al.glow, "Glow in the status colour");
                    ui.checkbox(&mut al.pulse, "Pulse while critical");
                    ui.add(
                        egui::Slider::new(&mut al.temp_rise_c, 2.0..=20.0)
                            .step_by(0.5)
                            .text("Unstable: °C rise within 5 s"),
                    );
                    ui.add(
                        egui::Slider::new(&mut al.fan_rpm_high, 800.0..=5000.0)
                            .step_by(100.0)
                            .text("Fan high above rpm"),
                    );
                    ui.add(
                        egui::Slider::new(&mut al.pump_rpm_low, 100.0..=3000.0)
                            .step_by(50.0)
                            .text("Pump low below rpm"),
                    );
                    ui.add(
                        egui::Slider::new(&mut al.disk_free_pct, 1.0..=50.0)
                            .step_by(1.0)
                            .text("Disk low below % free"),
                    );
                    ui.add(
                        egui::Slider::new(&mut al.ram_pct, 50.0..=99.0)
                            .step_by(1.0)
                            .text("Memory high from %"),
                    );
                    ui.label(
                        egui::RichText::new(
                            "Temperatures and load use the warm/hot and load thresholds under \
                         Units & colors. A stopped pump or CPU fan is always critical.",
                        )
                        .small()
                        .color(DIM),
                    );
                });
            });
    }

    /// Settings → Burn-in protection (OLED).
    fn oled_ui(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new("Burn-in protection (OLED)")
            .default_open(section_open("oled") && sections_env().is_some())
            .show(ui, |ui| {
                let o = &mut self.cfg.oled;
                ui.checkbox(&mut o.enabled, "Protect OLED screens");
                ui.add_enabled_ui(o.enabled, |ui| {
                    ui.checkbox(
                        &mut o.pixel_shift,
                        "Shift the layout a few pixels over time",
                    );
                    ui.add_enabled_ui(o.pixel_shift, |ui| {
                        ui.add(
                            egui::Slider::new(&mut o.shift_px, 1.0..=8.0)
                                .step_by(1.0)
                                .text("Shift radius, px"),
                        );
                        ui.add(
                            egui::Slider::new(&mut o.shift_every_s, 10..=600)
                                .step_by(10.0)
                                .text("Move every, s"),
                        );
                    });
                    ui.add(
                        egui::Slider::new(&mut o.dim_after_s, 0..=1800)
                            .step_by(10.0)
                            .text("Dim after idle, s (0 = never)"),
                    );
                    ui.add(egui::Slider::new(&mut o.dim_to, 0.1..=1.0).text("Dimmed brightness"));
                    ui.add(
                        egui::Slider::new(&mut o.hide_labels_after_s, 0..=3600)
                            .step_by(10.0)
                            .text("Fade titles & labels after idle, s (0 = never)"),
                    );
                    ui.checkbox(&mut o.pure_black, "Pure black background, no tile borders");
                    ui.label(
                        egui::RichText::new(
                            "Idle = no mouse or keyboard over the Mapulse window; moving the \
                         mouse over it wakes it up. Values keep updating while dimmed.",
                        )
                        .small()
                        .color(DIM),
                    );
                });
            });
    }

    /// Settings → Layouts: built-in and saved presets, clipboard export/import.
    fn layouts_ui(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new("Layouts")
            .default_open(section_open("layouts") && sections_env().is_some())
            .show(ui, |ui| {
                let mut apply: Option<Preset> = None;
                let mut delete: Option<usize> = None;
                egui::Grid::new("presets").num_columns(3).show(ui, |ui| {
                    for p in layout::builtin_presets() {
                        ui.label(&p.name);
                        if ui.button("Apply").clicked() {
                            apply = Some(p.clone());
                        }
                        ui.label(egui::RichText::new("built-in").small().color(DIM));
                        ui.end_row();
                    }
                    for (i, p) in self.cfg.presets.iter().enumerate() {
                        ui.label(&p.name);
                        if ui.button("Apply").clicked() {
                            apply = Some(p.clone());
                        }
                        if ui.button("Delete").clicked() {
                            delete = Some(i);
                        }
                        ui.end_row();
                    }
                });
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.preset_name)
                            .desired_width(150.0)
                            .hint_text("name"),
                    );
                    let name = self.preset_name.trim().to_owned();
                    if ui
                        .add_enabled(!name.is_empty(), egui::Button::new("Save current layout"))
                        .clicked()
                    {
                        let p = Preset::of(&name, &self.cfg);
                        match self.cfg.presets.iter_mut().find(|x| x.name == name) {
                            Some(x) => *x = p,
                            None => self.cfg.presets.push(p),
                        }
                        self.preset_name.clear();
                    }
                });
                ui.horizontal(|ui| {
                    if ui
                        .button("Copy layout")
                        .on_hover_text("as text, to share or back up")
                        .clicked()
                    {
                        ui.ctx()
                            .copy_text(Preset::of("Mapulse layout", &self.cfg).to_text());
                        self.layout_msg = Some((true, "Layout copied to the clipboard.".into()));
                    }
                    if ui.button("Paste layout").clicked() {
                        let text = arboard::Clipboard::new().and_then(|mut c| c.get_text());
                        match text.ok().as_deref().and_then(Preset::from_text) {
                            Some(p) => {
                                apply = Some(p);
                                self.layout_msg = Some((true, "Layout pasted.".into()));
                            }
                            None => {
                                self.layout_msg =
                                    Some((false, "The clipboard holds no Mapulse layout.".into()))
                            }
                        }
                    }
                });
                if let Some((ok, m)) = &self.layout_msg {
                    ui.label(
                        egui::RichText::new(m)
                            .small()
                            .color(if *ok { GOOD } else { CRIT }),
                    );
                }
                if let Some(p) = apply {
                    p.apply(&mut self.cfg);
                    self.anim.alert.clear();
                }
                if let Some(i) = delete {
                    self.cfg.presets.remove(i);
                }
            });
    }
}

/// MAPULSE_OPEN_SETTINGS=<a,b,..> (docs screenshots): which Settings sections
/// start expanded. Unset or "1": the usual ones.
fn sections_env() -> Option<String> {
    std::env::var("MAPULSE_OPEN_SETTINGS")
        .ok()
        .filter(|v| !v.is_empty() && v != "1")
}

fn section_open(name: &str) -> bool {
    sections_env().is_none_or(|v| v.split(',').any(|x| x == name))
}
