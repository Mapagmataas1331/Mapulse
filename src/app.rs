//! The application: window/tray state machine, tile canvas, edit mode,
//! settings and tile editor windows.

mod edit;
pub(crate) mod settings;

use crate::alerts;
use crate::config::{Config, Design, Level, LhmMode, StripDock, StripMetric};
use crate::layout::{self, ALL_KINDS, SensorStyle, Tile, TileKind};
#[cfg(windows)]
use crate::sensors::lhm::{self, SetupError};
use crate::sensors::{Kind, Role, Sampler, SourceOpts};
use crate::strip;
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
    show_in_taskbar: bool,
    scale: f32,
    strip: bool,
}

pub struct MapulseApp {
    pub(crate) cfg: Config,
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
    #[cfg(windows)]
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
    last_visual_design: Option<(Design, bool)>,
    /// eased OLED brightness and title/label opacity, 0..1
    oled_dim: f32,
    oled_labels: f32,
    /// hotkey spec currently registered, and whether that worked
    hotkey_applied: Option<String>,
    hotkey_ok: bool,
    /// Settings → Layouts
    preset_name: String,
    layout_msg: Option<(bool, String)>,
    /// Settings → Presets: the user's own presets
    up: settings::UserPresetsUi,
    /// sample tick the tray tooltip was last built from
    tray_tick: u64,
    logger: crate::log::Logger,
    notifier: crate::alerts::Notifier,
    web: crate::web::WebServer,
    /// hidden at start: give back start-up memory once
    boot_trim: bool,
    settings_page: settings::Page,
    settings_search: String,
    /// welcome banner on Settings → Presets (first run)
    welcome: bool,
    /// bring the Settings window to the front on the next frame
    settings_focus: bool,
    /// the monitor window's egui context (Settings runs in its own)
    main_ctx: egui::Context,
    /// logo for the Settings sidebar (lives in the Settings context)
    logo_tex: Option<egui::TextureHandle>,
    /// setup before the last look switch, and its look id
    undo: Option<(crate::looks::LookCfg, String)>,
    /// layout undo / redo (Ctrl+Z / Ctrl+Y)
    history: Vec<edit::LayoutSnap>,
    redo: Vec<edit::LayoutSnap>,
    /// tile picked in edit mode (keyboard target)
    selected: Option<u64>,
    toast: Option<edit::Toast>,
    /// a destructive Settings button waiting for "Yes"
    confirm: Option<String>,
    ups_ui: settings::UpsUi,
    /// tile waiting for "Remove?" confirmation
    confirm_tile: Option<u64>,
    /// last logical size and docked position applied in compact strip mode
    strip_last_size: Option<[f32; 2]>,
    strip_last_dock_pos: Option<[f32; 2]>,
    /// lazy Top Processes sampler (runs only when a Processes tile is visible)
    procs: crate::procs::ProcSampler,
    /// automatic preset / strip switching state machine
    auto_preset: crate::autopreset::AutoPreset,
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
    pub fn new(
        ctx: &egui::Context,
        hwnd: isize,
        cfg: Config,
        start_hidden: bool,
        first_run: bool,
    ) -> Self {
        let ctx = ctx.clone();
        let actions: Actions = Arc::new(Mutex::new(Vec::new()));
        let tray = tray::create(
            hwnd,
            ctx.clone(),
            actions.clone(),
            cfg.appearance.level == Level::OnTop,
            cfg.appearance.click_through,
            cfg.strip.enabled,
        );
        let sampler = Sampler::spawn(
            ctx.clone(),
            Duration::from_millis(cfg.behavior.refresh_ms as u64),
            opts_of(&cfg, 0),
        );
        sampler.set_virtual_sensors(&cfg.virtual_sensors);
        crate::ups::spawn(ctx.clone(), cfg.ups.clone(), false);
        let mut web = crate::web::WebServer::default();
        web.sync(&cfg.web, &sampler.store_arc(), cfg.fahrenheit);
        if cfg.web.enabled {
            sampler.set_active(true);
        }
        let logo = {
            static WHITE: &[u8] = include_bytes!("../assets/logo_white_64.rgba");
            let img = egui::ColorImage::from_rgba_unmultiplied([64, 64], WHITE);
            Some(ctx.load_texture("logo", img, egui::TextureOptions::LINEAR))
        };
        let init_borderless = cfg.appearance.borderless || cfg.strip.enabled;
        ctx.set_zoom_factor(if cfg.strip.enabled {
            1.0
        } else {
            cfg.appearance.ui_scale
        });
        win::set_frameless(hwnd, init_borderless);
        win::set_click_through(hwnd, cfg.appearance.click_through);
        win::set_skip_taskbar(hwnd, !cfg.appearance.show_in_taskbar);
        if win::autostart_enabled() {
            // keep the Run key pointing at this exe (updates move it) and
            // clear Explorer's "disabled after a failed start" flag
            win::set_autostart(true);
        }
        let applied = Applied {
            borderless: init_borderless,
            level: cfg.appearance.level,
            click_through: cfg.appearance.click_through,
            show_in_taskbar: cfg.appearance.show_in_taskbar,
            scale: cfg.appearance.ui_scale,
            strip: cfg.strip.enabled,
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
            settings_open: std::env::var_os("MAPULSE_OPEN_SETTINGS").is_some()
                || first_run
                || std::env::var_os("MAPULSE_PICKER").is_some(),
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
            #[cfg(windows)]
            setup_job: None,
            // MAPULSE_NO_SETUP=1: never prompt automatically (testing)
            setup_tried: std::env::var_os("MAPULSE_NO_SETUP").is_some(),
            last_visual_design: None,
            setup_msg: None,
            open_fans: std::env::var("MAPULSE_OPEN_SETTINGS").is_ok_and(|v| v == "fans"),
            frame_fix: 3,
            no_save: [
                "MAPULSE_SIZE",
                "MAPULSE_BORDERLESS",
                "MAPULSE_LOOK",
                "MAPULSE_DESIGN",
            ]
            .iter()
            .any(|v| std::env::var_os(v).is_some()),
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
            up: Default::default(),
            tray_tick: 0,
            logger: crate::log::Logger::default(),
            notifier: crate::alerts::Notifier::default(),
            web,
            boot_trim: true,
            settings_page: settings::Page::from_env().unwrap_or_default(),
            settings_search: String::new(),
            welcome: first_run || std::env::var_os("MAPULSE_PICKER").is_some(),
            settings_focus: false,
            history: Vec::new(),
            redo: Vec::new(),
            selected: None,
            toast: None,
            confirm: None,
            ups_ui: Default::default(),
            confirm_tile: None,
            main_ctx: ctx.clone(),
            logo_tex: None,
            undo: None,
            strip_last_size: None,
            strip_last_dock_pos: None,
            procs: crate::procs::ProcSampler::new(),
            auto_preset: crate::autopreset::AutoPreset::new(),
        }
    }

    /// Start the one-time elevated setup (PawnIO driver + sensor service).
    #[cfg(windows)]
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

    #[cfg(windows)]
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
            self.auto_preset.config_for_save(&self.cfg).save();
        }
        self.web.stop();
        self.procs.shutdown();
        self.sampler.shutdown();
        crate::ups::shutdown();
        crate::audio::shutdown();
        crate::ext::shutdown();
        win::cleanup_notification(self.hwnd);
        self.tray = None; // removes the tray icon
        // give the sampler a moment to stop the helper process cleanly
        std::thread::sleep(Duration::from_millis(60));
        std::process::exit(0);
    }

    fn handle_actions(&mut self, ctx: &egui::Context) {
        let acts: Vec<Action> = std::mem::take(&mut *self.actions.lock().unwrap());
        for a in acts {
            match a {
                Action::Settings => {
                    self.settings_open = true;
                    self.settings_focus = true;
                }
                Action::ToggleEdit => self.edit = !self.edit,
                Action::OnTopToggled => {
                    let on = self.tray.as_ref().is_some_and(|t| t.ontop_checked());
                    self.cfg.appearance.level = if on { Level::OnTop } else { Level::Normal };
                }
                Action::ClickThroughToggled => {
                    self.cfg.appearance.click_through =
                        self.tray.as_ref().is_some_and(|t| t.click_checked());
                }
                Action::StripToggled => {
                    self.cfg.strip.enabled = self.tray.as_ref().is_some_and(|t| t.strip_checked());
                }
                Action::Quit => self.quit(),
                Action::Look(i) => self.apply_look(ctx, i),
                Action::CheckUpdates => {
                    crate::update::check_now(ctx);
                    self.settings_page = settings::Page::About;
                    self.settings_open = true;
                    self.settings_focus = true;
                }
            }
            ctx.request_repaint();
        }
    }

    fn sync_window(&mut self, ctx: &egui::Context) {
        let a = &self.cfg.appearance;
        let strip_on = self.cfg.strip.enabled;
        if strip_on && (self.edit || self.editing_tile.is_some()) {
            self.edit = false;
            self.editing_tile = None;
            self.selected = None;
        }
        // Layout editing needs clicks on the tiles. The saved setting stays;
        // only the window stops passing clicks through until edit mode ends.
        let editing = self.edit || self.editing_tile.is_some();
        let want = Applied {
            borderless: a.borderless || strip_on,
            level: a.level,
            click_through: a.click_through && !editing,
            show_in_taskbar: a.show_in_taskbar,
            scale: a.ui_scale,
            strip: strip_on,
        };
        if want == self.applied {
            return;
        }
        if want.strip != self.applied.strip {
            if let Some(t) = &self.tray {
                t.set_strip_checked(want.strip);
            }
            self.strip_last_size = None;
            self.strip_last_dock_pos = None;
            if want.strip {
                ctx.set_zoom_factor(1.0);
                ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(vec2(
                    strip::MIN_STRIP_W,
                    strip::STRIP_MIN_H,
                )));
                if self.cfg.strip.dock == StripDock::Float
                    && let (Some(x), Some(y)) = (self.cfg.strip.x, self.cfg.strip.y)
                    && win::position_visible(x, y)
                {
                    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(x, y)));
                }
            } else {
                let z = ctx.zoom_factor().max(0.1);
                ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(strip::NORMAL_MIN_SIZE / z));
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(
                    vec2(self.cfg.window.w, self.cfg.window.h) / z,
                ));
                if let (Some(x), Some(y)) = (self.cfg.window.x, self.cfg.window.y)
                    && win::position_visible(x, y)
                {
                    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(x, y) / z));
                }
            }
            self.frame_fix = 3;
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
                t.set_ontop_checked(want.level == Level::OnTop);
            }
        }
        if want.click_through != self.applied.click_through {
            // Windows: layered + transparent with interactive regions (see
            // win::set_click_through); winit's MousePassthrough has no regions.
            #[cfg(windows)]
            win::set_click_through(self.hwnd, want.click_through);
            #[cfg(not(windows))]
            ctx.send_viewport_cmd(ViewportCommand::MousePassthrough(want.click_through));
            if !editing && let Some(t) = &self.tray {
                t.set_click_checked(a.click_through);
            }
        }
        if want.show_in_taskbar != self.applied.show_in_taskbar {
            win::set_skip_taskbar(self.hwnd, !want.show_in_taskbar);
        }
        self.applied = want;
    }

    /// Live click-through (off while the layout editor is open).
    pub fn mouse_passthrough(&self) -> bool {
        self.applied.click_through
    }

    pub fn show_in_taskbar(&self) -> bool {
        self.applied.show_in_taskbar
    }

    /// The window's renderer is new, so the logo texture has to be uploaded again.
    #[cfg(target_os = "linux")]
    pub fn reload_logo(&mut self, ctx: &egui::Context) {
        static WHITE: &[u8] = include_bytes!("../assets/logo_white_64.rgba");
        let img = egui::ColorImage::from_rgba_unmultiplied([64, 64], WHITE);
        self.logo = Some(ctx.load_texture("logo", img, egui::TextureOptions::LINEAR));
    }

    /// The native window was created again (first show, or after hide-to-tray).
    /// Decorations and window level are set on the new window; click-through
    /// is not, so the next `sync_window` must send it.
    #[cfg(target_os = "linux")]
    pub(crate) fn note_window_rebuilt(&mut self) {
        let pass = self.cfg.appearance.click_through && !self.edit && self.editing_tile.is_none();
        self.applied.click_through = !pass;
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
            let (x, y) = (Some((o.min.x * z).round()), Some((o.min.y * z).round()));
            if self.cfg.strip.enabled {
                // Keep normal dashboard geometry untouched while in strip mode;
                // only remember the floating strip's position.
                if self.cfg.strip.dock == StripDock::Float
                    && (self.cfg.strip.x != x || self.cfg.strip.y != y)
                {
                    self.cfg.strip.x = x;
                    self.cfg.strip.y = y;
                }
                return;
            }
            let w = &mut self.cfg.window;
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
        let save_cfg = self.auto_preset.config_for_save(&self.cfg);
        if save_cfg != self.saved {
            if self.dirty_at.is_none() && !self.auto_preset.is_active() {
                self.track_look();
            }
            let t = *self.dirty_at.get_or_insert_with(Instant::now);
            if t.elapsed() > Duration::from_millis(1200) && self.drag.is_none() {
                if !self.auto_preset.is_active() {
                    self.track_look();
                }
                let final_cfg = self.auto_preset.config_for_save(&self.cfg);
                final_cfg.save();
                self.saved = final_cfg;
                self.dirty_at = None;
            }
        } else {
            self.dirty_at = None;
        }
    }

    pub(crate) fn design_tokens(&self) -> theme::DesignTokens {
        let black = self.cfg.oled.enabled && self.cfg.oled.pure_black;
        theme::design_tokens(self.cfg.appearance.design, black)
    }

    pub(crate) fn sync_visuals(&mut self, ctx: &egui::Context) {
        let black = self.cfg.oled.enabled && self.cfg.oled.pure_black;
        let key = (self.cfg.appearance.design, black);
        if self.last_visual_design != Some(key) {
            let d = theme::design_tokens(key.0, key.1);
            theme::apply_visuals_for(ctx, &d);
            self.last_visual_design = Some(key);
        }
    }

    fn effective_gap(&self) -> f32 {
        let black = self.cfg.oled.enabled && self.cfg.oled.pure_black;
        theme::design_tokens(self.cfg.appearance.design, black)
            .effective_gap(self.cfg.appearance.gap)
    }

    /// Outer margin = tile gap, so the spacing is the same everywhere.
    fn margin(&self) -> f32 {
        self.effective_gap().max(4.0)
    }

    /// The grid always fills the window: origin and cell size for `full`.
    fn grid(&self, full: Rect) -> (Pos2, egui::Vec2) {
        let a = &self.cfg.appearance;
        let gap = self.effective_gap();
        let m = self.margin();
        let cw = (full.width() - 2.0 * m + gap) / a.grid_cols.max(1) as f32;
        let ch = (full.height() - 2.0 * m + gap) / a.grid_rows.max(1) as f32;
        (full.min + vec2(m, m), vec2(cw.max(1.0), ch.max(1.0)))
    }

    fn tile_rect(&self, origin: Pos2, cell: egui::Vec2, t: &Tile) -> Rect {
        let gap = self.effective_gap();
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
        if self.cfg.strip.enabled {
            if (ctx.zoom_factor() - 1.0).abs() > 0.001 {
                ctx.set_zoom_factor(1.0);
                ctx.request_repaint();
            }
            return;
        }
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
            self.selected = None;
            ui.close();
        }
        if ui.button("Compact strip mode").clicked() {
            self.cfg.strip.enabled = true;
            ui.close();
        }
        if ui.button("Settings…").on_hover_text("Ctrl+,").clicked() {
            self.open_settings_window();
            ui.close();
        }
        self.add_tile_menu(ui);
        ui.menu_button("Design", |ui| {
            for d in Design::ALL {
                if ui
                    .radio_value(&mut self.cfg.appearance.design, d, d.name())
                    .on_hover_text(d.desc())
                    .changed()
                {
                    ui.close();
                }
            }
        });
        if self.can_undo()
            && ui
                .button("Undo layout change")
                .on_hover_text("Ctrl+Z")
                .clicked()
        {
            self.undo_layout();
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
        ui.checkbox(&mut a.borderless, "Borderless")
            .on_hover_text("Hide the title bar and frame");
        if ui
            .checkbox(&mut a.click_through, "Click-through")
            .on_hover_text(
                "Clicks, scrolls and drags pass through. Hold Ctrl+Alt over the window to use it. Turn off from the tray menu.",
            )
            .changed()
        {
            ui.close();
        }
        #[cfg(windows)]
        ui.checkbox(&mut a.show_in_taskbar, "Show in taskbar")
            .on_hover_text("Off = tray icon only, no taskbar button or Alt-Tab entry");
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

    fn strip_menu(&mut self, ui: &mut egui::Ui) {
        if ui.button("Exit compact strip mode").clicked() {
            self.cfg.strip.enabled = false;
            ui.close();
        }
        if ui.button("Settings…").on_hover_text("Ctrl+,").clicked() {
            self.open_settings_window();
            ui.close();
        }
        ui.menu_button("Design", |ui| {
            for d in Design::ALL {
                if ui
                    .radio_value(&mut self.cfg.appearance.design, d, d.name())
                    .on_hover_text(d.desc())
                    .changed()
                {
                    ui.close();
                }
            }
        });
        ui.separator();
        for dock in [StripDock::Float, StripDock::Top, StripDock::Bottom] {
            if ui
                .radio_value(&mut self.cfg.strip.dock, dock, dock.label())
                .changed()
            {
                self.strip_last_dock_pos = None;
                ui.close();
            }
        }
        ui.separator();
        let a = &mut self.cfg.appearance;
        let mut top = a.level == Level::OnTop;
        if ui.checkbox(&mut top, "Always on top").changed() {
            a.level = if top { Level::OnTop } else { Level::Normal };
        }
        if ui
            .checkbox(&mut a.click_through, "Click-through")
            .on_hover_text(
                "Clicks, scrolls and drags pass through. Hold Ctrl+Alt over the window to use it. Turn off from the tray menu.",
            )
            .changed()
        {
            ui.close();
        }
        #[cfg(windows)]
        ui.checkbox(&mut a.show_in_taskbar, "Show in taskbar")
            .on_hover_text("Off = tray icon only, no taskbar button or Alt-Tab entry");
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

fn update_tray_tooltip(
    tray: &mut Option<tray::Tray>,
    tray_tick: &mut u64,
    cfg: &Config,
    store: &crate::sensors::Store,
) {
    if store.tick != *tray_tick
        && let Some(tray) = tray
    {
        *tray_tick = store.tick;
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
        if let Some(u) = crate::ups::summary() {
            tip += &format!("\n{u}");
        }
        tray.set_tooltip(tip);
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
        let black = self.cfg.oled.enabled && self.cfg.oled.pure_black;
        let d = theme::design_tokens(self.cfg.appearance.design, black);
        let a = d.effective_bg_alpha(self.cfg.appearance.bg_opacity);
        if black {
            return [0.0, 0.0, 0.0, a];
        }
        // premultiplied base tint from the active design
        [
            d.window_bg.r() as f32 / 255.0 * a,
            d.window_bg.g() as f32 / 255.0 * a,
            d.window_bg.b() as f32 / 255.0 * a,
            a,
        ]
    }

    fn apply_auto_preset_action(
        &mut self,
        ctx: &egui::Context,
        action: crate::autopreset::AutoAction,
    ) {
        use crate::autopreset::{AutoAction, Baseline, STRIP_TARGET};
        match action {
            AutoAction::None => {}
            AutoAction::Activate { target, .. } => {
                if self.auto_preset.baseline().is_none() {
                    self.auto_preset.set_baseline(Baseline::capture(&self.cfg));
                }
                self.apply_auto_target(ctx, &target);
            }
            AutoAction::Switch { target, .. } => {
                self.apply_auto_target(ctx, &target);
            }
            AutoAction::Restore => {
                if let Some(base) = self.auto_preset.take_baseline() {
                    base.restore(&mut self.cfg);
                    self.anim.alert.clear();
                    if !self.cfg.strip.enabled && base.look_cfg.w > 0.0 && base.look_cfg.h > 0.0 {
                        let z = ctx.zoom_factor();
                        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                            egui::vec2(base.look_cfg.w, base.look_cfg.h) / z,
                        ));
                    }
                    ctx.request_repaint();
                }
            }
        }
        let _ = STRIP_TARGET;
    }

    fn apply_auto_target(&mut self, ctx: &egui::Context, target: &str) {
        let target = target.trim();
        if target.eq_ignore_ascii_case(crate::autopreset::STRIP_TARGET) {
            self.cfg.strip.enabled = true;
            ctx.request_repaint();
            return;
        }
        // Built-in look id
        if let Some(look) = crate::looks::find(target) {
            self.cfg.strip.enabled = false;
            look.cfg.apply(&mut self.cfg);
            self.cfg.look = look.id.to_owned();
            self.anim.alert.clear();
            if look.cfg.w > 0.0 && look.cfg.h > 0.0 {
                self.cfg.window.w = look.cfg.w;
                self.cfg.window.h = look.cfg.h;
                let z = ctx.zoom_factor();
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                    egui::vec2(look.cfg.w, look.cfg.h) / z,
                ));
            }
            ctx.request_repaint();
            return;
        }
        // Saved user preset (by "user:<slug>" id or display name)
        let found = self
            .up
            .list()
            .iter()
            .find(|p| p.id() == target || p.name.eq_ignore_ascii_case(target))
            .map(|p| (p.cfg.clone(), p.id()));
        if let Some((lc, id)) = found {
            self.cfg.strip.enabled = false;
            lc.apply(&mut self.cfg);
            self.cfg.look = id;
            self.anim.alert.clear();
            if lc.w > 0.0 && lc.h > 0.0 {
                self.cfg.window.w = lc.w;
                self.cfg.window.h = lc.h;
                let z = ctx.zoom_factor();
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(lc.w, lc.h) / z));
            }
            ctx.request_repaint();
        }
    }

    pub fn logic(&mut self, ctx: &egui::Context) {
        self.sync_visuals(ctx);
        self.handle_actions(ctx);
        if self.hotkey_applied.as_deref() != Some(self.cfg.behavior.hotkey.as_str()) {
            self.hotkey_ok = win::set_hotkey(self.hwnd, &self.cfg.behavior.hotkey);
            self.hotkey_applied = Some(self.cfg.behavior.hotkey.clone());
        }

        // Close button -> tray (if enabled). Click-through, pin-to-desktop
        // and a hidden window also swallow WM_CLOSE: Explorer posts it when
        // a desktop click goes through a pinned overlay, and again at logon
        // while we sit in the tray. Treating those as quit is why
        // click-through "exited" and Start with Windows looked broken.
        if ctx.input(|i| i.viewport().close_requested()) {
            let pass =
                self.cfg.appearance.click_through && !self.edit && self.editing_tile.is_none();
            let pinned = self.cfg.appearance.level == Level::OnBottom;
            if pass || pinned || !win::is_shown(self.hwnd) {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            } else if self.cfg.behavior.close_to_tray && self.tray.is_some() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                win::hide(self.hwnd);
            }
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
            if shown {
                self.last_frame = Instant::now();
                self.shown_at = Instant::now();
            } else {
                self.tray_tick = 0;
                // Hand RAM back to Windows while we sit in the tray.
                win::trim_working_set();
            }
        }
        if !shown && self.boot_trim && self.pending_hide == 0 {
            // started in the tray: nothing will ever transition shown -> hidden
            self.boot_trim = false;
            win::trim_working_set();
        }
        if !shown && let Some(t) = &mut self.tray {
            // UPS summary on hover (the tray's hover event wakes this pass)
            let mut tip = String::from(if self.cfg.web.enabled {
                "Mapulse (hidden, web dashboard active)"
            } else {
                "Mapulse (hidden, sensors paused)"
            });
            if let Some(u) = crate::ups::summary() {
                tip += &format!("\n{u}");
            }
            t.set_tooltip(tip);
        }
        self.sampler.set_active(shown || self.cfg.web.enabled);
        self.sampler
            .set_interval(Duration::from_millis(self.cfg.behavior.refresh_ms as u64));
        self.sampler
            .set_history_secs(self.cfg.behavior.history_secs);
        self.web.sync(
            &self.cfg.web,
            &self.sampler.store_arc(),
            self.cfg.fahrenheit,
        );
        #[cfg(windows)]
        self.poll_setup(ctx);
        self.sampler
            .set_opts(opts_of(&self.cfg, self.lhm_generation));
        self.sampler.set_virtual_sensors(&self.cfg.virtual_sensors);
        {
            let want_procs = !self.cfg.strip.enabled
                && self.cfg.tiles.iter().any(|t| t.kind == TileKind::Processes);
            self.procs.sync(ctx, self.active && want_procs);

            let auto_wants_ups = self.cfg.auto_preset.enabled
                && self.cfg.auto_preset.rules.iter().any(|r| {
                    r.enabled && matches!(r.trigger, crate::config::AutoTrigger::OnBattery)
                });
            let want = self.cfg.tiles.iter().any(|t| t.kind == TileKind::Ups)
                || (self.cfg.strip.enabled && self.cfg.strip.has_metric(StripMetric::Ups))
                || auto_wants_ups
                || self.settings_open && self.settings_page == settings::Page::Ups;
            let amb = if self.active && !self.cfg.ups.ambient.is_empty() {
                self.sampler
                    .store()
                    .get(&self.cfg.ups.ambient)
                    .map(|s| s.value)
            } else {
                None
            };
            crate::ups::sync(self.active, want, &self.cfg.ups, amb);

            let want_audio =
                !self.cfg.strip.enabled && self.cfg.tiles.iter().any(|t| t.kind == TileKind::Audio);
            crate::audio::sync(ctx, self.active, want_audio, &self.cfg.audio);
        }
        // update check: only while visible, at most once a day (src/update.rs)
        crate::update::tick(ctx, self.active);
        crate::ext::auto_update(ctx, self.active);
        // automatic preset switching (polled every ~2.5s only when enabled with active rules)
        let auto_action = self.auto_preset.tick(&self.cfg.auto_preset, self.hwnd);
        self.apply_auto_preset_action(ctx, auto_action);
        // extensions: started / stopped to match Settings, paused while hidden
        crate::ext::sync(ctx, self.active, &self.cfg.extensions);
        for t in crate::ext::take_toasts() {
            self.show_toast(t, false);
        }
        if let Some(v) = crate::update::take_notice() {
            self.show_toast(format!("Mapulse {v} is available: Settings > About"), false);
        }
        if crate::update::take_restart() && crate::update::relaunch() {
            self.quit();
        }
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
        self.shortcuts(&ctx);
        let now = Instant::now();
        // after an idle stretch (no frames between samples) start the glide
        // from a normal frame step instead of jumping most of the way at once
        self.anim.dt = (now - self.last_frame).as_secs_f32().min(0.05);
        self.last_frame = now;
        self.anim.fps = self.cfg.behavior.anim_fps;
        self.anim.animating = false;
        self.anim.fan_fps = 0.0;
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
            win::set_frameless(self.hwnd, self.applied.borderless);
            win::set_click_through(self.hwnd, self.applied.click_through);
            win::set_skip_taskbar(self.hwnd, !self.applied.show_in_taskbar);
            ctx.request_repaint();
        }
        if self.cfg.strip.enabled {
            let work = win::work_area(ctx.pixels_per_point()).or_else(|| {
                ctx.input(|i| i.viewport().monitor_size).map(|s| {
                    let z = ctx.zoom_factor();
                    [0.0, 0.0, s.x * z, s.y * z]
                })
            });
            let max_w = work.map(|w| w[2]).unwrap_or(strip::MAX_STRIP_W);
            let cfg_snap = self.cfg.clone();
            let click_through = self.applied.click_through;
            let oled_dim = self.oled_dim;
            let items = {
                let store = self.sampler.store();
                self.logger.maybe_log(&self.cfg.logging, &store);
                self.notifier.poll(self.hwnd, &self.cfg, &store);
                update_tray_tooltip(&mut self.tray, &mut self.tray_tick, &self.cfg, &store);
                strip::build_items(&cfg_snap, &store)
            };
            let outcome = strip::draw(ui, &cfg_snap, items, click_through, oled_dim, max_w, |ui| {
                self.strip_menu(ui)
            });

            let want_h = self.cfg.strip.clamped_height().round();
            let want_w = outcome.target_width;
            let need_resize = self
                .strip_last_size
                .is_none_or(|[lw, lh]| (lw - want_w).abs() > 2.0 || (lh - want_h).abs() > 1.0);
            if need_resize {
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(want_w, want_h)));
                self.strip_last_size = Some([want_w, want_h]);
            }
            if let Some(wa) = work
                && let Some(pos) = strip::dock_position(wa, want_w, want_h, self.cfg.strip.dock)
            {
                let need_move = self
                    .strip_last_dock_pos
                    .is_none_or(|[lx, ly]| (lx - pos[0]).abs() > 1.5 || (ly - pos[1]).abs() > 1.5);
                if need_move {
                    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(pos[0], pos[1])));
                    self.strip_last_dock_pos = Some(pos);
                }
            }
            if outcome.exit_strip {
                self.cfg.strip.enabled = false;
                ctx.request_repaint();
            }
            if self.active && self.anim.animating {
                let fps = (if self.cfg.behavior.anim_fps > 0 {
                    self.cfg.behavior.anim_fps
                } else {
                    30
                }) as f32;
                ctx.request_repaint_after(Duration::from_secs_f32(1.0 / fps));
            }
            return;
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
            && !self.applied.click_through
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
        if bg.drag_started() && !edge_hit && !self.applied.click_through {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if bg.clicked() {
            self.selected = None;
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
        let design = theme::design_tokens(a.design, black);
        let tile_rgb = design.tile_rgb;
        let border = design.tile_border_color(&a, black);
        let al = self.cfg.alerts.clone();
        let time = ctx.input(|i| i.time) as f32;
        let mut reset_minmax = false;
        let radius = design.effective_radius(a.radius).round() as u8;
        let eff_gap = design.effective_gap(a.gap);
        let mut remove: Option<u64> = None;
        let mut duplicate: Option<u64> = None;
        let mut select: Option<u64> = None;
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
            let base = design.effective_tile_alpha(t.opacity.unwrap_or(a.tile_opacity));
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
                let reach = (eff_gap * 0.5).clamp(1.5, 4.5);
                for i in 1..=3 {
                    let d = reach * i as f32 / 3.0;
                    painter.rect_stroke(
                        rect.expand(d - 0.75),
                        radius.saturating_add(d as u8),
                        Stroke::new(1.5, acol.gamma_multiply(g * 0.4 / i as f32)),
                        StrokeKind::Inside,
                    );
                }
                design.paint_tile_chrome(&painter, rect, radius, border, op, true);
            } else {
                design.paint_tile_chrome(&painter, rect, radius, border, op, false);
            }
            let mut tp = painter.with_clip_rect(rect.intersect(full));
            tp.multiply_opacity(op);
            let proc_snap = if t.kind == TileKind::Processes {
                self.procs.snap()
            } else {
                None
            };
            let mut c = tiles::Ctx {
                cfg: &self.cfg,
                store: &store,
                anim: &mut self.anim,
                logo: self.logo.as_ref().map(|t| t.id()),
                k: 1.0,
                labels: self.oled_labels,
                hovered: resp.hovered(),
                design,
                procs: proc_snap.as_deref(),
            };
            let hint = tiles::paint(&tp, rect, t, &mut c);

            if resp.hovered() && scroll != 0.0 {
                let s = self.anim.scroll.entry(t.id).or_insert(0.0);
                *s = (*s - scroll / 19.0).max(0.0);
            }

            if self.edit {
                let accent = design.accent;
                let sel = self.selected == Some(t.id);
                painter.rect_stroke(
                    rect,
                    radius,
                    if sel {
                        Stroke::new(2.5, accent)
                    } else {
                        Stroke::new(1.5, accent.gamma_multiply(0.55))
                    },
                    StrokeKind::Inside,
                );
                if resp.clicked() {
                    select = Some(t.id);
                }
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
                    .on_hover_text("Remove tile (Del) — undo with Ctrl+Z");
                let gr = ui
                    .interact(gear, Id::unique(("gear", t.id)), Sense::click())
                    .on_hover_text("Edit tile (Enter or double-click)");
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
                    select = Some(t.id);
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
                if resp.drag_started() && !edge_hit && !self.applied.click_through {
                    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }
                if resp.double_clicked() {
                    edit_tile = Some(t.id);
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
                if ui
                    .button("Duplicate")
                    .on_hover_text("Ctrl+D in edit mode")
                    .clicked()
                {
                    duplicate = Some(t.id);
                    ui.close();
                }
                if ui
                    .button("Remove this tile")
                    .on_hover_text("Undo with Ctrl+Z")
                    .clicked()
                {
                    remove = Some(t.id);
                    ui.close();
                }
                if ui.button("Reset min / avg / max").clicked() {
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
                    self.settings_focus = true;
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
        self.logger.maybe_log(&self.cfg.logging, &store);
        self.notifier.poll(self.hwnd, &self.cfg, &store);
        // built-in Audio tile slider, device selectors & buttons (click-through safe)
        crate::tiles::audio::interact(ui, !self.edit, &self.cfg.audio);
        // extension tile buttons (they also stay clickable in click-through)
        crate::ext::interact(ui, !self.edit);
        // tray tooltip with the key readings (only while visible: hidden
        // means no sampling at all)
        update_tray_tooltip(&mut self.tray, &mut self.tray_tick, &self.cfg, &store);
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
        if stop_drag && let Some(d) = self.drag.take() {
            self.checkpoint_drag(d.id, d.orig);
        }
        if let Some(id) = select {
            self.selected = Some(id);
        }
        if let Some(id) = remove {
            self.request_remove(id);
        }
        if let Some(id) = duplicate {
            self.duplicate_tile(id);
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
                            self.add_tile_menu(ui);
                            if ui
                                .add_enabled(self.can_undo(), egui::Button::new("Undo"))
                                .on_hover_text("Ctrl+Z (Ctrl+Y redoes)")
                                .clicked()
                            {
                                self.undo_layout();
                            }
                            if ui
                                .button("Reset layout")
                                .on_hover_text("Back to the default tiles (undoable)")
                                .clicked()
                            {
                                self.reset_layout();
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
                            if ui
                                .button("Settings")
                                .on_hover_text("Ctrl+,")
                                .clicked()
                            {
                                self.open_settings_window();
                            }
                            if ui
                                .button("Done")
                                .on_hover_text("Esc or Ctrl+E")
                                .clicked()
                            {
                                self.edit = false;
                                self.selected = None;
                            }
                        });
                        let hint = if self.selected.is_some() {
                            "arrows move · Shift+arrows resize · Del removes · Ctrl+D duplicates · Enter edits"
                        } else {
                            "click to select · drag to move · drag corner to resize · double-click to configure"
                        };
                        ui.label(egui::RichText::new(hint).small().color(DIM));
                    });
                });
        }

        if self.editing_tile.is_some() {
            self.tile_window(&ctx);
        }
        if self.cfg.tiles.is_empty() {
            self.empty_state(&ctx);
        }
        self.toast_ui(&ctx);
        self.confirm_ui(&ctx);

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
        if self.active {
            let fps = if self.anim.animating {
                // values gliding / fades: full animation rate
                (if self.cfg.behavior.anim_fps > 0 {
                    self.cfg.behavior.anim_fps
                } else {
                    30
                }) as f32
            } else {
                // only fans spinning: just as many frames as they need
                self.anim.fan_fps
            };
            if fps > 0.0 {
                ctx.request_repaint_after(Duration::from_secs_f32(1.0 / fps));
            }
        }
    }
}

// ------------------------------------------------------------------ windows

impl MapulseApp {
    fn tile_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.editing_tile else { return };
        let Some(idx) = self.cfg.tiles.iter().position(|t| t.id == id) else {
            self.editing_tile = None;
            return;
        };
        let mut open = true;
        let mut remove = false;
        let mut duplicate = false;
        let mut open_fans = false;
        let store = self.sampler.store();
        let view_cfg = self.cfg.clone();
        let mut name_draft: Vec<(String, String)> = view_cfg
            .temp_names
            .iter()
            .map(|n| (n.id.clone(), n.name.clone()))
            .collect();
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
                    if t.kind == TileKind::Processes {
                        ui.label("Sort by");
                        egui::ComboBox::from_id_salt("proc_sort")
                            .selected_text(t.proc_sort.label())
                            .show_ui(ui, |ui| {
                                for s in [
                                    crate::layout::ProcSort::Cpu,
                                    crate::layout::ProcSort::Memory,
                                ] {
                                    ui.selectable_value(&mut t.proc_sort, s, s.label());
                                }
                            });
                        ui.end_row();
                    }
                    if t.kind == TileKind::Audio {
                        ui.label("Selectors");
                        ui.vertical(|ui| {
                            ui.checkbox(
                                &mut self.cfg.audio.show_output,
                                "Show output device selector",
                            );
                            ui.checkbox(
                                &mut self.cfg.audio.show_input,
                                "Show input device selector",
                            );
                        });
                        ui.end_row();
                        ui.label("Volume step");
                        ui.add(egui::Slider::new(&mut self.cfg.audio.step, 1..=25).suffix("%"));
                        ui.end_row();
                    }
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
                    if t.kind == TileKind::Temps {
                        let rows = temp_rows(&store, &view_cfg);
                        edit_temp_rows(ui, &mut self.filter, &mut name_draft, t, &rows);
                    } else {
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
                                        TileKind::Fans => {
                                            matches!(s.kind, Kind::Fan | Kind::Control)
                                        }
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
                                            t.sensors =
                                                if on { vec![s.id.clone()] } else { vec![] };
                                        } else if on {
                                            t.sensors.push(s.id.clone());
                                        } else {
                                            t.sensors.retain(|x| x != &s.id);
                                        }
                                    }
                                }
                            });
                    }
                }
                if t.kind == TileKind::Fans && ui.button("Fan names, roles & pumps…").clicked() {
                    open_fans = true;
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if ui
                        .button("Duplicate")
                        .on_hover_text("Copy this tile into the next free spot")
                        .clicked()
                    {
                        duplicate = true;
                    }
                    if ui
                        .button("Remove tile")
                        .on_hover_text("Undo with Ctrl+Z")
                        .clicked()
                    {
                        remove = true;
                    }
                });
            });
        drop(store);
        commit_temp_draft(&mut self.cfg, name_draft);
        if open_fans {
            self.open_fans = true;
            self.settings_open = true;
            self.settings_focus = true;
        }
        if duplicate && let Some(n) = self.duplicate_tile(id) {
            self.editing_tile = Some(n);
            return;
        }
        if remove {
            self.request_remove(id);
        }
        if !open {
            self.editing_tile = None;
        }
    }
}

struct TempPick {
    id: String,
    group: String,
    name: String,
    value: String,
}

/// Temperatures the tile would list on its own: same skips and the same
/// key-role-first order as `tiles::temps` when nothing is picked.
fn temp_rows(store: &crate::sensors::Store, cfg: &Config) -> Vec<TempPick> {
    let key: Vec<String> = [Role::CpuTemp, Role::GpuTemp, Role::GpuHotspot, Role::MbTemp]
        .into_iter()
        .filter_map(|r| store.role(r).map(|s| s.id.clone()))
        .collect();
    let mut v: Vec<TempPick> = store
        .fresh()
        .filter(|s| {
            s.kind == Kind::Temperature
                && s.target > -50.0
                && s.target < 150.0
                && s.target != 0.0
                && !s.name.contains("Distance to TjMax")
        })
        .map(|s| TempPick {
            id: s.id.clone(),
            group: s.group.clone(),
            name: s.name.clone(),
            value: fmt_value(cfg, s),
        })
        .collect();
    v.sort_by_key(|p| key.iter().position(|k| k == &p.id).unwrap_or(usize::MAX));
    v
}

fn commit_temp_draft(cfg: &mut Config, draft: Vec<(String, String)>) {
    let next: Vec<crate::config::TempName> = draft
        .into_iter()
        .filter_map(|(id, name)| {
            let name = name.trim().to_string();
            (!id.is_empty() && !name.is_empty()).then_some(crate::config::TempName { id, name })
        })
        .collect();
    if cfg.temp_names != next {
        cfg.temp_names = next;
    }
}

fn draft_name(draft: &[(String, String)], id: &str) -> String {
    draft
        .iter()
        .find(|(i, _)| i == id)
        .map(|(_, n)| n.clone())
        .unwrap_or_default()
}

fn set_draft(draft: &mut Vec<(String, String)>, id: &str, name: String) {
    if let Some((_, n)) = draft.iter_mut().find(|(i, _)| i == id) {
        *n = name;
    } else {
        draft.push((id.to_owned(), name));
    }
}

fn move_sensor(ids: &mut Vec<String>, from: &str, to: &str) {
    if from == to {
        return;
    }
    let Some(i) = ids.iter().position(|x| x == from) else {
        return;
    };
    let id = ids.remove(i);
    let j = ids.iter().position(|x| x == to).unwrap_or(ids.len());
    ids.insert(j, id);
}

/// Checked temperatures, in tile order, with a name and a way to reorder.
/// Unchecked ones stay below. An empty name keeps the sensor's own name.
/// Names are shared by every temperature tile; the order is this tile only.
fn edit_temp_rows(
    ui: &mut egui::Ui,
    filter: &mut String,
    names: &mut Vec<(String, String)>,
    t: &mut crate::layout::Tile,
    picks: &[TempPick],
) {
    ui.label("Only these, in this order (none = all)");
    ui.horizontal(|ui| {
        ui.label("Filter");
        ui.add(
            egui::TextEdit::singleline(filter)
                .desired_width(160.0)
                .hint_text("name"),
        );
    });
    let f = filter.to_lowercase();
    let can_move = f.is_empty();
    ui.label(
        egui::RichText::new(if can_move {
            "Drag the handle, or use Up and Down. An empty name keeps the sensor name."
        } else {
            "Clear the filter to reorder. An empty name keeps the sensor name."
        })
        .small()
        .color(DIM),
    );
    let tile_id = t.id;
    let mut shift: Option<(usize, isize)> = None;
    let mut dropped_on: Option<(String, String)> = None;
    let zone = egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(4, 1))
        .fill(Color32::from_white_alpha(1));

    egui::ScrollArea::vertical()
        .max_height(300.0)
        .show(ui, |ui| {
            if t.sensors.is_empty() {
                ui.label("Every temperature, key ones first.");
                if ui.button("Arrange by hand").clicked() {
                    t.sensors = picks.iter().map(|p| p.id.clone()).collect();
                }
            }
            let order: Vec<String> = t.sensors.clone();
            if !order.is_empty() {
                ui.label(egui::RichText::new("Shown").small().color(DIM));
            }
            for (i, id) in order.iter().enumerate() {
                let pick = picks.iter().find(|p| &p.id == id);
                let auto = pick.map(|p| p.name.as_str()).unwrap_or("not present");
                let group = pick.map(|p| p.group.as_str()).unwrap_or("");
                let value = pick.map(|p| p.value.as_str()).unwrap_or("");
                let hint = if group.is_empty() {
                    auto.to_string()
                } else {
                    format!("{group} · {auto}")
                };
                if !f.is_empty() {
                    let custom = draft_name(names, id);
                    let blob = format!("{hint} {custom}").to_lowercase();
                    if !blob.contains(&f) {
                        continue;
                    }
                }
                let row_id = id.clone();
                let (_inner, dropped) = ui.dnd_drop_zone::<String, _>(zone, |ui| {
                    ui.horizontal(|ui| {
                        if can_move {
                            ui.dnd_drag_source(
                                Id::unique(("temp-order", tile_id, row_id.as_str())),
                                row_id.clone(),
                                |ui| {
                                    ui.label(egui::RichText::new("drag").small().color(DIM))
                                        .on_hover_text("Drag to reorder");
                                },
                            );
                            if ui
                                .add_enabled(i > 0, egui::Button::new("Up").small())
                                .clicked()
                            {
                                shift = Some((i, -1));
                            }
                            if ui
                                .add_enabled(i + 1 < order.len(), egui::Button::new("Down").small())
                                .clicked()
                            {
                                shift = Some((i, 1));
                            }
                        }
                        let mut on = true;
                        if ui.checkbox(&mut on, "").changed() && !on {
                            t.sensors.retain(|x| x != &row_id);
                        }
                        let mut name = draft_name(names, &row_id);
                        let w = (ui.available_width() - 56.0).max(80.0);
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut name)
                                    .id(Id::unique(("temp-name", tile_id, row_id.as_str())))
                                    .hint_text(&hint)
                                    .desired_width(w),
                            )
                            .on_hover_text(&hint)
                            .changed()
                        {
                            set_draft(names, &row_id, name);
                        }
                        ui.label(value);
                    });
                });
                if let Some(src) = dropped {
                    dropped_on = Some(((*src).clone(), row_id));
                }
            }
            let rest: Vec<&TempPick> = picks.iter().filter(|p| !order.contains(&p.id)).collect();
            if !rest.is_empty() && !order.is_empty() {
                ui.label(egui::RichText::new("Others").small().color(DIM));
            }
            for p in rest {
                let hint = if p.group.is_empty() {
                    p.name.clone()
                } else {
                    format!("{} · {}", p.group, p.name)
                };
                if !f.is_empty() {
                    let custom = draft_name(names, &p.id);
                    let blob = format!("{hint} {custom}").to_lowercase();
                    if !blob.contains(&f) {
                        continue;
                    }
                }
                ui.horizontal(|ui| {
                    let mut on = false;
                    if ui.checkbox(&mut on, "").changed() && on {
                        t.sensors.push(p.id.clone());
                    }
                    let mut name = draft_name(names, &p.id);
                    let w = (ui.available_width() - 56.0).max(80.0);
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut name)
                                .id(Id::unique(("temp-name", tile_id, p.id.as_str())))
                                .hint_text(&hint)
                                .desired_width(w),
                        )
                        .on_hover_text(&hint)
                        .changed()
                    {
                        set_draft(names, &p.id, name);
                    }
                    ui.label(&p.value);
                });
            }
        });
    if let Some((i, d)) = shift {
        let j = i as isize + d;
        if j >= 0 && (j as usize) < t.sensors.len() {
            t.sensors.swap(i, j as usize);
        }
    }
    if let Some((src, dst)) = dropped_on {
        move_sensor(&mut t.sensors, &src, &dst);
    }
}
