#![cfg_attr(windows, allow(dead_code))]
//! The stats screen shared by the Linux app and the screensaver on both
//! platforms: a winit window, the CPU renderer and softbuffer (GDI on
//! Windows, shared memory on Wayland / X11), so no GPU driver is ever loaded.
//! Nothing exists while nothing is shown: the window, renderer, glyph atlas
//! and pixels are created on show and dropped on hide.

pub mod dash;
pub mod png;

use crate::config::Config;
use crate::render::{IRect, Renderer, Target};
use dash::Dash;
use egui::{ViewportId, ViewportInfo};
use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Fullscreen, Window, WindowId};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    /// a normal window with the dashboard (Linux app)
    Window,
    /// background: show full screen while the session is idle (Linux)
    Idle,
    /// full screen now, any input exits (`--preview`, Windows `/s`)
    Full,
    /// inside another window (Windows Screen Saver Settings preview, `/p`)
    Child(isize),
}

pub enum IdleEvent {
    Idle,
    Active,
    /// the desktop's lock screen came up / went away
    Locked(bool),
    Failed(String),
}

pub type IdleSink = Box<dyn Fn(IdleEvent) + Send>;
/// Starts an idle watcher that reports through the sink.
pub type IdleStarter = Box<dyn FnOnce(IdleSink)>;

/// Extra options for `Mode::Window` (the Linux tray app). Screensaver
/// callers use `run`, which leaves these at defaults.
#[derive(Clone, Copy, Default)]
pub struct WindowOpts {
    pub hidden: bool,
    pub first_run: bool,
}

enum UserEvent {
    Repaint(Instant),
    Idle(IdleEvent),
}

/// The config the stats screen draws: its own tiles if it has some.
pub fn saver_config(cfg: &Config) -> Config {
    let mut c = cfg.clone();
    if !cfg.saver.tiles.is_empty() {
        c.tiles = cfg.saver.tiles.clone();
        let (ex, ey) = crate::layout::extent(&c.tiles);
        c.appearance.grid_cols = if cfg.saver.grid_cols > 0 {
            cfg.saver.grid_cols
        } else {
            ex
        };
        c.appearance.grid_rows = if cfg.saver.grid_rows > 0 {
            cfg.saver.grid_rows
        } else {
            ey
        };
    }
    c.behavior.refresh_ms = cfg.saver.refresh_ms.clamp(500, 10_000);
    c.appearance.bg_opacity = 1.0;
    if !cfg.saver.animate {
        // fans may still turn (a few small rects per frame); values jump
        // to each new sample, alerts don't pulse
        c.behavior.anim_fps = cfg.saver.fan_fps.min(30);
        c.behavior.smooth_ms = 0;
    }
    c
}

// ---- the window ---------------------------------------------------------------

type Surface = softbuffer::Surface<Rc<Window>, Rc<Window>>;

/// One open window with everything needed to draw it. Dropping it frees
/// all of that (pixels, glyph atlas, compositor buffers).
struct View {
    window: Rc<Window>,
    surface: Surface,
    ctx: egui::Context,
    renderer: Renderer,
    pix: Vec<u32>,
    size: (i32, i32),
    prev_damage: Vec<IRect>,
    shown_at: Instant,
    cursor0: Option<(f64, f64)>,
    snapshot: Option<String>,
    /// plain black windows on the other monitors (full-screen saver)
    others: Vec<(Rc<Window>, Surface)>,
    frames: u32,
    #[cfg(target_os = "linux")]
    input: Option<egui_winit::State>,
    #[cfg(target_os = "linux")]
    info: ViewportInfo,
}

struct App {
    mode: Mode,
    cfg: Config,
    dash: Option<Dash>,
    #[cfg(target_os = "linux")]
    ui_app: Option<crate::app::MapulseApp>,
    #[cfg(target_os = "linux")]
    ui_ctx: Option<egui::Context>,
    #[cfg(target_os = "linux")]
    settings: Option<View>,
    #[cfg(target_os = "linux")]
    settings_next: Option<Instant>,
    proxy: EventLoopProxy<UserEvent>,
    view: Option<View>,
    next: Option<Instant>,
    start: Instant,
    locked: bool,
    want_view: bool,
    profile: Option<Profile>,
    window_opts: WindowOpts,
}

#[derive(Default)]
struct Profile {
    since: Option<Instant>,
    t0: (u64, u64),
    frames: u32,
}

pub fn run(mode: Mode, cfg: Config, idle: Option<IdleStarter>) {
    run_ex(mode, cfg, idle, WindowOpts::default());
}

pub fn run_ex(mode: Mode, cfg: Config, idle: Option<IdleStarter>, opts: WindowOpts) {
    let el = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(el) => el,
        Err(e) => {
            eprintln!("mapulse: no display available: {e}");
            return;
        }
    };
    let proxy = el.create_proxy();
    #[cfg(target_os = "linux")]
    if mode == Mode::Window {
        let p = proxy.clone();
        crate::win::set_wake(move || {
            let _ = p.send_event(UserEvent::Repaint(Instant::now()));
        });
    }
    // the sampler's repaint requests (new data) wake the loop; this context
    // never draws, so it never loads fonts
    let bg = egui::Context::default();
    let p2 = proxy.clone();
    bg.set_request_repaint_callback(move |info| {
        let when = Instant::now()
            .checked_add(info.delay)
            .unwrap_or_else(|| Instant::now() + Duration::from_secs(86400));
        let _ = p2.send_event(UserEvent::Repaint(when));
    });
    #[cfg(target_os = "linux")]
    let (dash, ui_app, ui_ctx) = if mode == Mode::Window {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        crate::theme::apply_visuals(&ctx);
        let p2 = proxy.clone();
        ctx.set_request_repaint_callback(move |info| {
            let when = Instant::now()
                .checked_add(info.delay)
                .unwrap_or_else(|| Instant::now() + Duration::from_secs(86400));
            let _ = p2.send_event(UserEvent::Repaint(when));
        });
        // start_hidden is handled by dropping the native window (`init_shown`);
        // pending_hide is a Windows first-frame trick and would hide again
        // after a tray Show.
        let app = crate::app::MapulseApp::new(&ctx, 0, cfg.clone(), false, opts.first_run);
        (None, Some(app), Some(ctx))
    } else {
        let dcfg = saver_config(&cfg);
        let dash = Dash::new(&bg, dcfg);
        let p4 = proxy.clone();
        dash.sampler.set_notify(Box::new(move || {
            let _ = p4.send_event(UserEvent::Repaint(Instant::now()));
        }));
        (Some(dash), None, None)
    };
    #[cfg(not(target_os = "linux"))]
    let dash = {
        let dcfg = if mode == Mode::Window {
            cfg.clone()
        } else {
            saver_config(&cfg)
        };
        let dash = Dash::new(&bg, dcfg);
        let p4 = proxy.clone();
        dash.sampler.set_notify(Box::new(move || {
            let _ = p4.send_event(UserEvent::Repaint(Instant::now()));
        }));
        Some(dash)
    };
    if let Some(start) = idle {
        let p3 = proxy.clone();
        start(Box::new(move |e| {
            let _ = p3.send_event(UserEvent::Idle(e));
        }));
    }
    let mut app = App {
        mode,
        cfg,
        dash,
        #[cfg(target_os = "linux")]
        ui_app,
        #[cfg(target_os = "linux")]
        ui_ctx,
        #[cfg(target_os = "linux")]
        settings: None,
        #[cfg(target_os = "linux")]
        settings_next: None,
        proxy,
        view: None,
        next: None,
        start: Instant::now(),
        locked: false,
        want_view: mode != Mode::Idle && !(mode == Mode::Window && opts.hidden),
        profile: std::env::var_os("MAPULSE_PROFILE").map(|_| Profile::default()),
        window_opts: opts,
    };
    crate::win::prof("start");
    let _ = el.run_app(&mut app);
}

fn surface_for(window: &Rc<Window>) -> Option<Surface> {
    let sctx = softbuffer::Context::new(window.clone()).ok()?;
    softbuffer::Surface::new(&sctx, window.clone()).ok()
}

/// Fill a window black once (other monitors under the full-screen saver).
fn paint_black(window: &Window, s: &mut Surface) {
    let size = window.inner_size();
    if let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        && s.resize(w, h).is_ok()
        && let Ok(mut b) = s.buffer_mut()
    {
        b.fill(0);
        let _ = b.present();
    }
}

impl App {
    fn open(&mut self, el: &ActiveEventLoop) {
        if self.view.is_some() {
            return;
        }
        let full = matches!(self.mode, Mode::Idle | Mode::Full);
        let mut attrs = Window::default_attributes()
            .with_title(crate::win::WINDOW_TITLE)
            .with_window_icon(winit::window::Icon::from_rgba(crate::BADGE.to_vec(), 64, 64).ok());
        #[cfg(target_os = "linux")]
        {
            use winit::platform::wayland::WindowAttributesExtWayland;
            attrs = WindowAttributesExtWayland::with_name(attrs, "mapulse", "mapulse");
        }
        let primary = el.primary_monitor();
        match self.mode {
            Mode::Window => {
                let geom_of = |c: &Config| {
                    if c.strip.enabled {
                        let (sx, sy) = if c.strip.dock == crate::config::StripDock::Float {
                            (c.strip.x, c.strip.y)
                        } else {
                            (None, None)
                        };
                        (
                            460.0,
                            c.strip.clamped_height(),
                            crate::strip::MIN_STRIP_W,
                            crate::strip::STRIP_MIN_H,
                            sx,
                            sy,
                            true,
                            c.appearance.level,
                        )
                    } else {
                        (
                            c.window.w,
                            c.window.h,
                            crate::strip::NORMAL_MIN_SIZE.x,
                            crate::strip::NORMAL_MIN_SIZE.y,
                            c.window.x,
                            c.window.y,
                            c.appearance.borderless,
                            c.appearance.level,
                        )
                    }
                };
                #[allow(unused_mut)]
                let mut geom = geom_of(&self.cfg);
                #[cfg(target_os = "linux")]
                if let Some(a) = self.ui_app.as_ref() {
                    geom = geom_of(&a.cfg);
                }
                let (ww, hh, min_w, min_h, wx, wy, borderless, level) = geom;
                attrs = attrs
                    .with_inner_size(winit::dpi::LogicalSize::new(ww, hh))
                    .with_min_inner_size(winit::dpi::LogicalSize::new(min_w, min_h))
                    .with_decorations(!borderless)
                    .with_transparent(true)
                    .with_window_level(crate::app::winit_level(level));
                if let (Some(x), Some(y)) = (wx, wy)
                    && crate::win::position_visible(x, y)
                {
                    attrs = attrs.with_position(winit::dpi::LogicalPosition::new(x, y));
                }
            }
            Mode::Child(parent) => {
                let Some(h) = std::num::NonZeroIsize::new(parent) else {
                    return;
                };
                let raw = raw_window_handle::RawWindowHandle::Win32(
                    raw_window_handle::Win32WindowHandle::new(h),
                );
                let (w, hgt) = parent_size(parent);
                attrs = attrs
                    .with_decorations(false)
                    .with_inner_size(winit::dpi::PhysicalSize::new(w, hgt))
                    .with_position(winit::dpi::PhysicalPosition::new(0, 0));
                // SAFETY: the handle is the live preview window Windows gave us
                attrs = unsafe { attrs.with_parent_window(Some(raw)) };
            }
            _ => {
                attrs = attrs
                    .with_decorations(false)
                    .with_fullscreen(Some(Fullscreen::Borderless(primary.clone())));
            }
        }
        let window = match el.create_window(attrs) {
            Ok(w) => Rc::new(w),
            Err(e) => {
                eprintln!("mapulse: cannot open a window: {e}");
                return;
            }
        };
        if full {
            window.set_cursor_visible(false);
        }
        let Some(surface) = surface_for(&window) else {
            eprintln!("mapulse: no software surface");
            return;
        };
        // the full-screen saver blanks the other monitors (black, drawn once)
        let mut others = Vec::new();
        if full && let Some(p) = primary.as_ref() {
            for m in el.available_monitors().filter(|m| m != p) {
                let a = Window::default_attributes()
                    .with_title(crate::win::WINDOW_TITLE)
                    .with_decorations(false)
                    .with_fullscreen(Some(Fullscreen::Borderless(Some(m))));
                if let Ok(w) = el.create_window(a) {
                    let w = Rc::new(w);
                    w.set_cursor_visible(false);
                    if let Some(mut s) = surface_for(&w) {
                        paint_black(&w, &mut s);
                        others.push((w, s));
                    }
                }
            }
        }
        #[cfg(target_os = "linux")]
        let (ctx, input) = if self.mode == Mode::Window {
            let ctx = self.ui_ctx.clone().unwrap_or_else(egui::Context::default);
            let mut info = ViewportInfo::default();
            let mut state = egui_winit::State::new(
                ctx.clone(),
                ViewportId::ROOT,
                el,
                Some(window.scale_factor() as f32),
                window.theme(),
                Some(8192),
            );
            egui_winit::update_viewport_info(&mut info, &ctx, &window, true);
            let _ = info;
            (ctx, Some(state))
        } else {
            let ctx = egui::Context::default();
            crate::theme::install_fonts(&ctx);
            crate::theme::apply_visuals(&ctx);
            ctx.set_zoom_factor(self.cfg.appearance.ui_scale);
            (ctx, None)
        };
        #[cfg(not(target_os = "linux"))]
        let ctx = {
            let ctx = egui::Context::default();
            crate::theme::install_fonts(&ctx);
            crate::theme::apply_visuals(&ctx);
            ctx.set_zoom_factor(self.cfg.appearance.ui_scale);
            ctx
        };
        self.view = Some(View {
            window,
            surface,
            ctx,
            renderer: Renderer::default(),
            pix: Vec::new(),
            size: (0, 0),
            prev_damage: Vec::new(),
            shown_at: Instant::now(),
            cursor0: None,
            snapshot: std::env::var("MAPULSE_SNAPSHOT").ok(),
            others,
            frames: 0,
            #[cfg(target_os = "linux")]
            input,
            #[cfg(target_os = "linux")]
            info: ViewportInfo::default(),
        });
        if let Some(d) = self.dash.as_mut() {
            d.set_active(true);
        }
        self.next = Some(Instant::now());
        #[cfg(target_os = "linux")]
        if self.mode == Mode::Window
            && let Some(app) = self.ui_app.as_mut()
        {
            app.note_window_rebuilt();
            if let Some(v) = &self.view {
                app.reload_logo(&v.ctx);
            }
        }
        crate::win::prof("window open");
    }

    fn close(&mut self) {
        if self.view.take().is_some() {
            if let Some(d) = self.dash.as_mut() {
                d.drop_textures();
                d.set_active(false);
            }
            self.next = None;
            crate::win::trim_working_set();
            crate::win::prof("window closed");
        }
    }

    fn frame(&mut self) {
        let t = self.profile.as_ref().map(|_| crate::win::thread_times_us());
        self.frame_inner();
        if let (Some((k0, u0)), Some(p)) = (t, self.profile.as_mut()) {
            let (k1, u1) = crate::win::thread_times_us();
            let now = Instant::now();
            let since = *p.since.get_or_insert_with(|| {
                p.t0 = (k0, u0);
                now
            });
            p.frames += 1;
            let secs = (now - since).as_secs_f64();
            if secs >= 10.0 {
                let cpu = ((k1 - p.t0.0) + (u1 - p.t0.1)) as f64 / 1e6 / secs * 100.0;
                crate::win::prof(format!(
                    "stats {secs:.1}s: {} frames, ui thread {cpu:.2}% of a core",
                    p.frames
                ));
                p.since = Some(now);
                p.t0 = (k1, u1);
                p.frames = 0;
            }
        }
    }

    fn frame_inner(&mut self) {
        let Some(v) = self.view.as_mut() else { return };
        let size = v.window.inner_size();
        let (w, h) = (size.width.max(1) as i32, size.height.max(1) as i32);
        let ppp = v.window.scale_factor() as f32;
        let t = self.start.elapsed().as_secs_f64();
        #[cfg(target_os = "linux")]
        let mut raw = if let Some(state) = v.input.as_mut() {
            egui_winit::update_viewport_info(&mut v.info, &v.ctx, &v.window, false);
            let mut raw = state.take_egui_input(&v.window);
            raw.time = Some(t);
            raw.viewports = std::iter::once((ViewportId::ROOT, v.info.clone())).collect();
            v.info.events.clear();
            raw
        } else {
            let z = v.ctx.zoom_factor();
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(w as f32 / (ppp * z), h as f32 / (ppp * z)),
                )),
                time: Some(t),
                viewports: std::iter::once((
                    ViewportId::ROOT,
                    ViewportInfo {
                        native_pixels_per_point: Some(ppp),
                        focused: Some(true),
                        ..Default::default()
                    },
                ))
                .collect(),
                ..Default::default()
            }
        };
        #[cfg(not(target_os = "linux"))]
        let raw = {
            let z = v.ctx.zoom_factor();
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(w as f32 / (ppp * z), h as f32 / (ppp * z)),
                )),
                time: Some(t),
                viewports: std::iter::once((
                    ViewportId::ROOT,
                    ViewportInfo {
                        native_pixels_per_point: Some(ppp),
                        focused: Some(true),
                        ..Default::default()
                    },
                ))
                .collect(),
                ..Default::default()
            }
        };
        #[cfg(target_os = "linux")]
        let close_requested = raw.viewport().close_requested();
        let mut full = {
            #[cfg(target_os = "linux")]
            if let Some(app) = self.ui_app.as_mut() {
                v.ctx.run_ui(raw, |ui| {
                    app.logic(ui.ctx());
                    app.ui(ui);
                })
            } else if let Some(d) = self.dash.as_mut() {
                v.ctx.run_ui(raw, |ui| d.ui(ui))
            } else {
                v.ctx.run_ui(raw, |_| {})
            }
            #[cfg(not(target_os = "linux"))]
            if let Some(d) = self.dash.as_mut() {
                v.ctx.run_ui(raw, |ui| d.ui(ui))
            } else {
                v.ctx.run_ui(raw, |_| {})
            }
        };
        if let Some(d) = full
            .viewport_output
            .get(&ViewportId::ROOT)
            .map(|o| o.repaint_delay)
            && d < Duration::from_secs(86400)
        {
            let when = Instant::now() + d;
            self.next = Some(self.next.map_or(when, |n| n.min(when)));
        }
        #[cfg(target_os = "linux")]
        {
            if let Some(state) = v.input.as_mut() {
                state.handle_platform_output(&v.window, full.platform_output.clone());
            }
            let cmds = full
                .viewport_output
                .get(&ViewportId::ROOT)
                .map(|o| o.commands.clone())
                .unwrap_or_default();
            let cancel = cmds.contains(&egui::ViewportCommand::CancelClose);
            let mut actions = Vec::new();
            egui_winit::process_viewport_commands(
                &v.ctx,
                &mut v.info,
                cmds,
                &v.window,
                &mut actions,
            );
            if close_requested
                && !cancel
                && let Some(app) = self.ui_app.as_mut()
            {
                app.quit();
            }
        }
        if !v.renderer.has(egui::TextureId::default()) {
            // The egui context outlives this renderer: hide drops the window
            // and show builds a new one. egui then sends only glyphs added
            // since the last frame, and every character draws as an empty box.
            let img = v.ctx.fonts(|f| f.image());
            full.textures_delta.push(
                egui::TextureId::default(),
                egui::epaint::ImageDelta::full(
                    egui::epaint::ImageData::Color(std::sync::Arc::new(img)),
                    egui::TextureOptions::LINEAR,
                ),
            );
        }
        v.renderer.set_textures(&full.textures_delta);
        let resized = v.size != (w, h);
        if resized {
            v.size = (w, h);
            v.pix = vec![0; (w * h) as usize];
            v.renderer.invalidate();
            if let (Some(nw), Some(nh)) = (NonZeroU32::new(w as u32), NonZeroU32::new(h as u32)) {
                let _ = v.surface.resize(nw, nh);
            }
        }
        let prims = v.ctx.tessellate(full.shapes, full.pixels_per_point);
        let damage = {
            let mut tgt = Target {
                px: &mut v.pix,
                w,
                h,
            };
            v.renderer.render(&mut tgt, &prims, full.pixels_per_point, {
                #[cfg(target_os = "linux")]
                {
                    if let Some(a) = self.ui_app.as_ref() {
                        a.clear_color()
                    } else if let Some(d) = self.dash.as_ref() {
                        d.clear_color()
                    } else {
                        [0.0; 4]
                    }
                }
                #[cfg(not(target_os = "linux"))]
                {
                    self.dash
                        .as_ref()
                        .map(|d| d.clear_color())
                        .unwrap_or([0.0; 4])
                }
            })
        };
        v.renderer.free_textures(&full.textures_delta);
        if let Some(path) = v.snapshot.as_ref()
            && v.shown_at.elapsed() > Duration::from_secs(4)
        {
            png::write(path, &v.pix, w as u32, h as u32);
            v.snapshot = None;
        }
        if damage.is_empty() && !resized {
            return;
        }
        present(v, &damage, resized);
        // font loading and the first full frame leave freed heap behind:
        // hand it back once the picture is up
        v.frames += 1;
        if v.frames == 3 {
            crate::win::trim_working_set();
        }
    }

    #[cfg(target_os = "linux")]
    fn sync_visibility(&mut self, el: &ActiveEventLoop) {
        if self.mode != Mode::Window {
            return;
        }
        if crate::win::is_shown(0) {
            self.open(el);
        } else {
            self.close();
        }
    }

    #[cfg(target_os = "linux")]
    fn sync_settings(&mut self, el: &ActiveEventLoop) {
        let want = self.ui_app.as_ref().is_some_and(|a| a.settings_wanted());
        match (self.settings.is_some(), want) {
            (false, true) => self.settings = self.open_settings(el),
            (true, false) => {
                self.settings = None;
                if let Some(c) = &self.ui_ctx {
                    c.request_repaint();
                }
            }
            (true, true) => {
                if self
                    .ui_app
                    .as_mut()
                    .is_some_and(|a| a.take_settings_focus())
                    && let Some(sv) = self.settings.as_ref()
                {
                    sv.window.focus_window();
                }
            }
            _ => {}
        }
    }

    #[cfg(target_os = "linux")]
    fn open_settings(&mut self, el: &ActiveEventLoop) -> Option<View> {
        let g = self.ui_app.as_ref()?.settings_geometry();
        let mut attrs = Window::default_attributes()
            .with_title("Mapulse Settings")
            .with_inner_size(winit::dpi::LogicalSize::new(g.w, g.h))
            .with_min_inner_size(winit::dpi::LogicalSize::new(560.0, 400.0))
            .with_window_icon(winit::window::Icon::from_rgba(crate::BADGE.to_vec(), 64, 64).ok());
        #[cfg(target_os = "linux")]
        {
            use winit::platform::wayland::WindowAttributesExtWayland;
            attrs = WindowAttributesExtWayland::with_name(attrs, "mapulse", "mapulse-settings");
        }
        if let (Some(x), Some(y)) = (g.x, g.y)
            && crate::win::position_visible(x, y)
        {
            attrs = attrs.with_position(winit::dpi::LogicalPosition::new(x, y));
        }
        let window = Rc::new(el.create_window(attrs).ok()?);
        let surface = surface_for(&window)?;
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        crate::theme::apply_visuals(&ctx);
        let p = self.proxy.clone();
        ctx.set_request_repaint_callback(move |info| {
            let when = Instant::now()
                .checked_add(info.delay)
                .unwrap_or_else(|| Instant::now() + Duration::from_secs(86400));
            let _ = p.send_event(UserEvent::Repaint(when));
        });
        let mut info = ViewportInfo::default();
        let state = egui_winit::State::new(
            ctx.clone(),
            ViewportId::ROOT,
            el,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(8192),
        );
        egui_winit::update_viewport_info(&mut info, &ctx, &window, true);
        self.settings_next = Some(Instant::now());
        Some(View {
            window,
            surface,
            ctx,
            renderer: Renderer::default(),
            pix: Vec::new(),
            size: (0, 0),
            prev_damage: Vec::new(),
            shown_at: Instant::now(),
            cursor0: None,
            snapshot: std::env::var("MAPULSE_SNAPSHOT_SETTINGS").ok(),
            others: Vec::new(),
            frames: 0,
            input: Some(state),
            info,
        })
    }

    #[cfg(target_os = "linux")]
    fn settings_frame(&mut self) {
        let Some(v) = self.settings.as_mut() else {
            return;
        };
        let Some(app) = self.ui_app.as_mut() else {
            return;
        };
        let size = v.window.inner_size();
        let (w, h) = (size.width.max(1) as i32, size.height.max(1) as i32);
        let t = self.start.elapsed().as_secs_f64();
        let Some(state) = v.input.as_mut() else {
            return;
        };
        egui_winit::update_viewport_info(&mut v.info, &v.ctx, &v.window, false);
        let mut raw = state.take_egui_input(&v.window);
        raw.time = Some(t);
        raw.viewports = std::iter::once((ViewportId::ROOT, v.info.clone())).collect();
        v.info.events.clear();
        let full = v.ctx.run_ui(raw, |ui| app.settings_root(ui));
        state.handle_platform_output(&v.window, full.platform_output.clone());
        let cmds = full
            .viewport_output
            .get(&ViewportId::ROOT)
            .map(|o| o.commands.clone())
            .unwrap_or_default();
        let mut actions = Vec::new();
        egui_winit::process_viewport_commands(&v.ctx, &mut v.info, cmds, &v.window, &mut actions);
        if let Some(d) = full
            .viewport_output
            .get(&ViewportId::ROOT)
            .map(|o| o.repaint_delay)
        {
            if d < Duration::from_secs(86400) {
                let when = Instant::now() + d;
                self.settings_next = Some(self.settings_next.map_or(when, |n| n.min(when)));
            }
            // A change in Settings should reach the dashboard on the next
            // frame. An idle Settings timer must not keep the dashboard drawing.
            if d < Duration::from_millis(50)
                && let Some(c) = &self.ui_ctx
            {
                c.request_repaint();
            }
        }
        const SETTINGS_BG: [f32; 4] = [14.0 / 255.0, 14.0 / 255.0, 18.0 / 255.0, 1.0];
        v.renderer.set_textures(&full.textures_delta);
        let resized = v.size != (w, h);
        if resized {
            v.size = (w, h);
            v.pix = vec![0; (w * h) as usize];
            v.renderer.invalidate();
            if let (Some(nw), Some(nh)) = (NonZeroU32::new(w as u32), NonZeroU32::new(h as u32)) {
                let _ = v.surface.resize(nw, nh);
            }
        }
        let prims = v.ctx.tessellate(full.shapes, full.pixels_per_point);
        let damage = {
            let mut tgt = Target {
                px: &mut v.pix,
                w,
                h,
            };
            v.renderer
                .render(&mut tgt, &prims, full.pixels_per_point, SETTINGS_BG)
        };
        v.renderer.free_textures(&full.textures_delta);
        if let Some(path) = v.snapshot.as_ref()
            && v.shown_at.elapsed() > Duration::from_secs(4)
        {
            png::write(path, &v.pix, w as u32, h as u32);
            v.snapshot = None;
        }
        if !damage.is_empty() || resized {
            present(v, &damage, resized);
        }
    }

    #[cfg(target_os = "linux")]
    fn settings_event(&mut self, event: WindowEvent) {
        let Some(v) = self.settings.as_mut() else {
            return;
        };
        match &event {
            WindowEvent::RedrawRequested => {
                if v.size.0 > 0 {
                    let d = [IRect {
                        x0: 0,
                        y0: 0,
                        x1: v.size.0,
                        y1: v.size.1,
                    }];
                    present(v, &d, true);
                }
                self.settings_next = Some(Instant::now());
                return;
            }
            WindowEvent::CloseRequested => {
                if let Some(app) = self.ui_app.as_mut() {
                    app.close_settings();
                }
                self.settings_next = Some(Instant::now());
                return;
            }
            WindowEvent::Resized(_) | WindowEvent::Moved(_) => {
                let k = v.window.scale_factor() as f32;
                let size = v.window.inner_size();
                let pos = v.window.outer_position().ok();
                if let Some(app) = self.ui_app.as_mut()
                    && size.width > 0
                    && !v.window.is_minimized().unwrap_or(false)
                {
                    app.set_settings_geometry(
                        pos.map(|p| (p.x as f32 / k, p.y as f32 / k)),
                        size.width as f32 / k,
                        size.height as f32 / k,
                    );
                }
                self.settings_next = Some(Instant::now());
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                self.settings_next = Some(Instant::now());
            }
            _ => {}
        }
        if let Some(state) = v.input.as_mut() {
            let r = state.on_window_event(&v.window, &event);
            if r.repaint {
                self.settings_next = Some(Instant::now());
            }
        }
    }
}

#[cfg(windows)]
fn parent_size(parent: isize) -> (u32, u32) {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(HWND(parent as *mut _), &mut r);
    }
    (
        (r.right - r.left).max(1) as u32,
        (r.bottom - r.top).max(1) as u32,
    )
}

#[cfg(not(windows))]
fn parent_size(_parent: isize) -> (u32, u32) {
    (320, 200)
}

/// Copy the changed parts of our retained frame into the compositor buffer.
/// softbuffer hands out one of two (or more) buffers; its age says how many
/// frames old its contents are, so older buffers get earlier damage too.
fn present(v: &mut View, damage: &[IRect], resized: bool) {
    let (w, h) = v.size;
    let Ok(mut buf) = v.surface.buffer_mut() else {
        return;
    };
    let whole = IRect {
        x0: 0,
        y0: 0,
        x1: w,
        y1: h,
    };
    let rects: Vec<IRect> = match buf.age() {
        _ if resized => vec![whole],
        1 => damage.to_vec(),
        2 => damage.iter().chain(v.prev_damage.iter()).copied().collect(),
        _ => vec![whole],
    };
    for r in &rects {
        let (x0, x1) = (r.x0.clamp(0, w) as usize, r.x1.clamp(0, w) as usize);
        for y in r.y0.clamp(0, h)..r.y1.clamp(0, h) {
            let o = y as usize * w as usize;
            buf[o + x0..o + x1].copy_from_slice(&v.pix[o + x0..o + x1]);
        }
    }
    let sb: Vec<softbuffer::Rect> = rects
        .iter()
        .filter_map(|r| {
            Some(softbuffer::Rect {
                x: r.x0.max(0) as u32,
                y: r.y0.max(0) as u32,
                width: NonZeroU32::new((r.x1.min(w) - r.x0.max(0)).max(0) as u32)?,
                height: NonZeroU32::new((r.y1.min(h) - r.y0.max(0)).max(0) as u32)?,
            })
        })
        .collect();
    let _ = buf.present_with_damage(&sb);
    v.prev_damage = damage.to_vec();
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.want_view {
            self.open(el);
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, ev: UserEvent) {
        match ev {
            UserEvent::Repaint(when) => {
                if self.view.is_some() || self.mode == Mode::Window {
                    self.next = Some(self.next.map_or(when, |n| n.min(when)));
                }
                #[cfg(target_os = "linux")]
                if self.settings.is_some() {
                    self.settings_next = Some(self.settings_next.map_or(when, |n| n.min(when)));
                }
            }
            UserEvent::Idle(e) => match e {
                IdleEvent::Idle => {
                    self.want_view = true;
                    if !self.locked {
                        self.open(el);
                    }
                }
                IdleEvent::Active => {
                    self.want_view = false;
                    self.close();
                }
                IdleEvent::Locked(l) => {
                    // never fight the lock screen: hide under it, come back
                    // only if still idle once it is gone
                    self.locked = l;
                    if l {
                        self.close();
                    } else if self.want_view {
                        self.open(el);
                    }
                }
                IdleEvent::Failed(msg) => {
                    eprintln!("mapulse: no idle detection available ({msg})");
                    el.exit();
                }
            },
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        #[cfg(target_os = "linux")]
        if self.settings.as_ref().is_some_and(|s| s.window.id() == id) {
            self.settings_event(event);
            return;
        }
        let Some(v) = self.view.as_mut() else { return };
        let saver = matches!(self.mode, Mode::Idle | Mode::Full);
        if let Some((w, s)) = v.others.iter_mut().find(|(w, _)| w.id() == id)
            && matches!(
                event,
                WindowEvent::RedrawRequested | WindowEvent::Resized(_)
            )
        {
            paint_black(w, s);
            return;
        }
        // Settings (and the blank extra monitors) are other windows. A close
        // or destroy for one of them must not hide or quit the dashboard.
        if v.window.id() != id {
            return;
        }
        // a short grace period: the compositor sends enter / focus / motion
        // events as the window appears, which are not the user
        let settled = v.shown_at.elapsed() > Duration::from_millis(800);
        let mut dismiss = false;
        match &event {
            WindowEvent::Destroyed if self.mode == Mode::Window => {
                crate::win::hide(0);
                self.view.take();
                self.next = Some(Instant::now());
                return;
            }
            WindowEvent::CloseRequested | WindowEvent::Destroyed => {
                if saver {
                    dismiss = true;
                } else {
                    self.next = Some(Instant::now());
                }
            }
            WindowEvent::RedrawRequested => {
                // the compositor wants pixels: resend everything we have
                if v.size.0 > 0 {
                    let d = [IRect {
                        x0: 0,
                        y0: 0,
                        x1: v.size.0,
                        y1: v.size.1,
                    }];
                    present(v, &d, true);
                }
                self.next = Some(self.next.unwrap_or_else(Instant::now));
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.next = Some(Instant::now());
            }
            WindowEvent::Occluded(o) if self.mode == Mode::Window => {
                if let Some(d) = self.dash.as_mut() {
                    d.set_active(!o);
                }
            }
            WindowEvent::KeyboardInput { event, .. }
                if saver && settled && event.state == ElementState::Pressed =>
            {
                dismiss = true
            }
            WindowEvent::MouseInput { .. }
            | WindowEvent::MouseWheel { .. }
            | WindowEvent::Touch(_)
                if saver && settled =>
            {
                dismiss = true
            }
            WindowEvent::CursorMoved { position, .. } if saver => {
                let p = (position.x, position.y);
                match v.cursor0 {
                    None => v.cursor0 = Some(p),
                    Some(c) if settled && ((c.0 - p.0).abs() > 8.0 || (c.1 - p.1).abs() > 8.0) => {
                        dismiss = true
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        #[cfg(target_os = "linux")]
        if !saver && let Some(state) = v.input.as_mut() {
            let r = state.on_window_event(&v.window, &event);
            if r.repaint {
                self.next = Some(Instant::now());
            }
        }
        if dismiss {
            if self.mode == Mode::Idle {
                self.want_view = false;
                self.close();
            } else {
                el.exit();
            }
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        #[cfg(target_os = "linux")]
        if self.mode == Mode::Window {
            self.sync_visibility(el);
            if self.view.is_none()
                && let (Some(app), Some(ctx)) = (self.ui_app.as_mut(), self.ui_ctx.as_ref())
            {
                let raw = egui::RawInput {
                    time: Some(self.start.elapsed().as_secs_f64()),
                    ..Default::default()
                };
                let _ = ctx.run_logic(&raw, |c| app.logic(c));
            }
            self.sync_settings(el);
        }
        if let Some(n) = self.next
            && n <= Instant::now()
        {
            self.next = None;
            self.frame();
        }
        #[cfg(target_os = "linux")]
        if let Some(n) = self.settings_next
            && n <= Instant::now()
        {
            self.settings_next = None;
            self.settings_frame();
        }
        #[cfg(target_os = "linux")]
        let sn = self.settings_next;
        #[cfg(not(target_os = "linux"))]
        let sn: Option<Instant> = None;
        match [self.next, sn].into_iter().flatten().min() {
            Some(n) => el.set_control_flow(ControlFlow::WaitUntil(n)),
            None => el.set_control_flow(ControlFlow::Wait),
        }
        let _ = &self.proxy;
        let _ = &self.window_opts;
    }
}

// ---- headless ------------------------------------------------------------------

/// `--render out.png [WxH] [scale]`: draw the dashboard once, offscreen.
/// MAPULSE_SAVER=1 draws the screensaver layout instead.
pub fn render_cmd(args: &[String], cfg: Config) {
    let Some(path) = args.first() else {
        eprintln!("usage: mapulse --render FILE.png [WxH] [SCALE]");
        return;
    };
    let (w, h) = args
        .get(1)
        .and_then(|s| s.split_once('x'))
        .and_then(|(a, b)| Some((a.parse::<i32>().ok()?, b.parse::<i32>().ok()?)))
        .unwrap_or((1640, 1040));
    let ppp: f32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(2.0);

    let mut c = if std::env::var_os("MAPULSE_SAVER").is_some() {
        saver_config(&cfg)
    } else {
        cfg
    };
    c.behavior.smooth_ms = 0;
    let wait = Duration::from_millis(c.behavior.refresh_ms as u64 * 2 + 400);
    let bg = egui::Context::default();
    let mut dash = Dash::new(&bg, c);
    dash.set_active(true);
    std::thread::sleep(wait);
    let ctx = egui::Context::default();
    crate::theme::install_fonts(&ctx);
    crate::theme::apply_visuals(&ctx);
    let mut renderer = Renderer::default();
    let mut pix = vec![0u32; (w * h) as usize];
    let start = Instant::now();
    // a few passes: zoom settles, glyphs get uploaded
    for _ in 0..4 {
        let info = ViewportInfo {
            native_pixels_per_point: Some(ppp),
            inner_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w as f32 / ppp, h as f32 / ppp),
            )),
            ..Default::default()
        };
        let z = ctx.zoom_factor();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w as f32 / (ppp * z), h as f32 / (ppp * z)),
            )),
            time: Some(start.elapsed().as_secs_f64()),
            viewports: std::iter::once((ViewportId::ROOT, info)).collect(),
            ..Default::default()
        };
        let full = ctx.run_ui(raw, |ui| dash.ui(ui));
        renderer.set_textures(&full.textures_delta);
        let prims = ctx.tessellate(full.shapes, full.pixels_per_point);
        let mut tgt = Target { px: &mut pix, w, h };
        renderer.render(&mut tgt, &prims, full.pixels_per_point, dash.clear_color());
        renderer.free_textures(&full.textures_delta);
    }
    dash.set_active(false);
    if png::write(path, &pix, w as u32, h as u32) {
        eprintln!("wrote {path} ({w}x{h})");
    } else {
        eprintln!("mapulse: cannot write {path}");
        std::process::exit(1);
    }
}

/// `--sensors`: every reading with its id, for hand-editing tile lists.
pub fn sensors_cmd(cfg: Config) {
    let wait = Duration::from_millis(cfg.behavior.refresh_ms as u64 * 2 + 400);
    let bg = egui::Context::default();
    let mut dash = Dash::new(&bg, cfg.clone());
    dash.set_active(true);
    std::thread::sleep(wait);
    {
        let st = dash.sampler.store();
        for s in st.fresh() {
            println!(
                "{:<34} {:<22} {:<24} {}",
                s.id,
                s.group,
                s.name,
                crate::theme::fmt_value(&cfg, s)
            );
        }
    }
    dash.set_active(false);
}
