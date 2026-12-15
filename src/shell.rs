//! Minimal native shell replacing eframe: winit window + egui-winit input +
//! the CPU renderer (`render.rs`) presenting through a GDI DIB section.
//!
//! Frames are produced only when egui asks for one (input, data from the
//! sampler, an animation in flight). When the window is hidden or minimized
//! the app still gets `logic()` calls on demand (tray actions), but nothing is
//! laid out, tessellated or drawn.

use crate::app::MapulseApp;
use crate::render::{IRect, Renderer, Target};
use egui::{ViewportId, ViewportInfo};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HBITMAP, HDC, HGDIOBJ, ReleaseDC, SRCCOPY,
    SelectObject,
};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowAttributes, WindowId};

pub enum UserEvent {
    Repaint(Instant),
    /// from the Settings window's own egui context
    RepaintSettings(Instant),
}

/// The Settings window: a normal decorated window with its own egui context,
/// renderer and surface. It only exists while Settings is open; closing it
/// drops all of it (fonts, textures, pixels).
struct SettingsView {
    window: Window,
    hwnd: HWND,
    ctx: egui::Context,
    state: egui_winit::State,
    info: ViewportInfo,
    renderer: Renderer,
    surface: Option<Surface>,
    next: Option<Instant>,
    was_drawn: bool,
    opened: Instant,
    snapshot: Option<String>,
}

/// Rasterize one egui frame into `surface` and blit the damaged parts.
/// Returns the pixel data when `snapshot` is set.
#[allow(clippy::too_many_arguments)]
fn present(
    renderer: &mut Renderer,
    surface: &mut Option<Surface>,
    ctx: &egui::Context,
    window: &Window,
    hwnd: HWND,
    full: egui::FullOutput,
    clear: [f32; 4],
    was_drawn: &mut bool,
    snapshot: Option<String>,
) {
    renderer.set_textures(&full.textures_delta);
    let size = window.inner_size();
    let (w, h) = (size.width.max(1) as i32, size.height.max(1) as i32);
    if surface.as_ref().is_none_or(|s| s.w != w || s.h != h) {
        *surface = Surface::new(w, h);
        renderer.invalidate();
    }
    if !*was_drawn {
        renderer.invalidate();
    }
    if let Some(surf) = surface.as_mut() {
        let prims = ctx.tessellate(full.shapes, full.pixels_per_point);
        let mut tgt = Target {
            px: surf.pixels(),
            w,
            h,
        };
        let damage = renderer.render(&mut tgt, &prims, full.pixels_per_point, clear);
        if let Some(path) = snapshot {
            write_snapshot(&path, surf.pixels(), w, h);
        }
        surf.blit(hwnd, &damage);
        *was_drawn = true;
    }
    renderer.free_textures(&full.textures_delta);
}

/// Merge a pass's requested repaint delay into the next frame time.
fn schedule(next: &mut Option<Instant>, delay: Option<Duration>) {
    if let Some(d) = delay
        && d < Duration::from_secs(86400)
    {
        let when = Instant::now() + d;
        *next = Some(next.map_or(when, |n| n.min(when)));
    }
}

fn write_snapshot(path: &str, px: &[u32], w: i32, h: i32) {
    let mut out = format!("{w} {h}\n").into_bytes();
    for p in px.iter() {
        out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]);
    }
    let _ = std::fs::write(path, out);
}

thread_local! {
    /// Set on the UI thread while the main context runs a pass. Requests from
    /// other threads (the sampler) always post.
    static IN_PASS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
static PROFILE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
static PROFILE_ALL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

const SETTINGS_BG: [f32; 4] = [14.0 / 255.0, 14.0 / 255.0, 18.0 / 255.0, 1.0];

/// A 32-bit top-down DIB section selected into a memory DC: the renderer
/// draws straight into its bits and BitBlt hands them to DWM (alpha included).
struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    h: i32,
}

impl Surface {
    fn new(w: i32, h: i32) -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            let old = SelectObject(dc, bmp.into());
            Some(Self {
                dc,
                bmp,
                old,
                bits: bits as *mut u32,
                w,
                h,
            })
        }
    }
    fn pixels(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize) }
    }
    fn blit(&self, hwnd: HWND, rects: &[IRect]) {
        unsafe {
            let wdc = GetDC(Some(hwnd));
            for r in rects {
                let _ = BitBlt(
                    wdc,
                    r.x0,
                    r.y0,
                    r.x1 - r.x0,
                    r.y1 - r.y0,
                    Some(self.dc),
                    r.x0,
                    r.y0,
                    SRCCOPY,
                );
            }
            ReleaseDC(Some(hwnd), wdc);
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

pub struct Options {
    pub attrs: WindowAttributes,
    pub show: bool,
}

type MakeApp = Box<dyn FnOnce(&egui::Context, isize) -> MapulseApp>;

struct Shell {
    opts: Option<Options>,
    make: Option<MakeApp>,
    ctx: egui::Context,
    proxy: EventLoopProxy<UserEvent>,
    window: Option<Window>,
    hwnd: HWND,
    state: Option<egui_winit::State>,
    app: Option<MapulseApp>,
    info: ViewportInfo,
    renderer: Renderer,
    surface: Option<Surface>,
    next: Option<Instant>,
    start: Instant,
    show_after_first: bool,
    was_drawn: bool,
    frames: u64,
    settings: Option<SettingsView>,
    stats: Stats,
}

/// MAPULSE_PROFILE: main-thread cost split into frames vs. the rest.
#[derive(Default)]
struct Stats {
    since: Option<Instant>,
    t0: (u64, u64),
    frames: u32,
    wakes: u32,
    frame_k: u64,
    frame_u: u64,
}

pub fn run(opts: Options, ctx: egui::Context, make: MakeApp) {
    use winit::platform::windows::EventLoopBuilderExtWindows;
    // the global show/hide hotkey arrives as WM_HOTKEY in our queue; handle it
    // right in the message loop so it works while nothing else runs
    let hk = ctx.clone();
    let el = EventLoop::<UserEvent>::with_user_event()
        .with_msg_hook(move |msg| {
            if let Some(h) = crate::win::is_hotkey_msg(msg) {
                crate::win::toggle(h);
                hk.request_repaint();
                return true;
            }
            false
        })
        .build()
        .expect("event loop");
    let proxy = el.create_proxy();
    let p2 = proxy.clone();
    ctx.set_request_repaint_callback(move |info| {
        // requests made while our own pass runs are read from its output
        // afterwards; posting them would only wake the loop a second time
        if IN_PASS.with(|c| c.get()) {
            return;
        }
        let when = Instant::now()
            .checked_add(info.delay)
            .unwrap_or_else(|| Instant::now() + Duration::from_secs(86400));
        let _ = p2.send_event(UserEvent::Repaint(when));
    });
    let show = opts.show;
    let mut shell = Shell {
        opts: Some(opts),
        make: Some(make),
        ctx,
        proxy,
        window: None,
        hwnd: HWND::default(),
        state: None,
        app: None,
        info: ViewportInfo::default(),
        renderer: Renderer::default(),
        surface: None,
        next: Some(Instant::now()),
        start: Instant::now(),
        show_after_first: show,
        was_drawn: false,
        frames: 0,
        settings: None,
        stats: Stats::default(),
    };
    let _ = el.run_app(&mut shell);
}

impl Shell {
    fn frame(&mut self) {
        if !*PROFILE.get_or_init(|| std::env::var_os("MAPULSE_PROFILE").is_some()) {
            return self.frame_inner();
        }
        let (k0, u0) = crate::win::thread_times_us();
        self.frame_inner();
        let (k1, u1) = crate::win::thread_times_us();
        let st = &mut self.stats;
        st.frames += 1;
        st.frame_k += k1 - k0;
        st.frame_u += u1 - u0;
        let now = Instant::now();
        let since = *st.since.get_or_insert_with(|| {
            st.t0 = (k0, u0);
            now
        });
        let secs = (now - since).as_secs_f64();
        if secs >= 10.0 {
            let (tk, tu) = (k1 - st.t0.0, u1 - st.t0.1);
            let atlas = self.ctx.fonts(|f| f.font_image_size());
            crate::win::prof(format!(
                "stats {:.1}s: {} frames, {} wakeups; main thread {:.2}% core (kernel {:.2}%), in frames user {} us + kernel {} us per frame; atlas {:?}",
                secs,
                st.frames,
                st.wakes,
                (tk + tu) as f64 / (secs * 1e4),
                tk as f64 / (secs * 1e4),
                st.frame_u / st.frames.max(1) as u64,
                st.frame_k / st.frames.max(1) as u64,
                atlas,
            ));
            *st = Stats::default();
        }
    }

    fn frame_inner(&mut self) {
        let (Some(window), Some(state), Some(app)) =
            (self.window.as_ref(), self.state.as_mut(), self.app.as_mut())
        else {
            return;
        };
        egui_winit::update_viewport_info(&mut self.info, &self.ctx, window, false);
        let mut raw = state.take_egui_input(window);
        raw.time = Some(self.start.elapsed().as_secs_f64());
        raw.viewports = std::iter::once((ViewportId::ROOT, self.info.clone())).collect();
        self.info.events.clear();
        let close_requested = raw.viewport().close_requested();

        let visible = crate::win::is_shown(self.hwnd.0 as isize) || self.show_after_first;
        let t0 = Instant::now();
        let full = if visible {
            IN_PASS.with(|c| c.set(true));
            crate::interact::begin_frame();
            let full = self.ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            crate::interact::end_frame();
            IN_PASS.with(|c| c.set(false));
            full
        } else {
            // hidden: tick the app logic only (tray actions, visibility state)
            let out = self.ctx.run_logic(&raw, |ctx| app.logic(ctx));
            let mut actions = Vec::new();
            let cmds = out
                .viewport_commands
                .get(&ViewportId::ROOT)
                .cloned()
                .unwrap_or_default();
            let cancel = cmds.contains(&egui::ViewportCommand::CancelClose);
            egui_winit::process_viewport_commands(
                &self.ctx,
                &mut self.info,
                cmds,
                window,
                &mut actions,
            );
            crate::win::set_click_through(self.hwnd.0 as isize, app.mouse_passthrough());
            crate::win::set_skip_taskbar(self.hwnd.0 as isize, !app.show_in_taskbar());
            if close_requested && !cancel {
                app.quit();
            }
            self.renderer.invalidate();
            self.was_drawn = false;
            return;
        };
        let t_ui = t0.elapsed();
        schedule(
            &mut self.next,
            full.viewport_output
                .get(&ViewportId::ROOT)
                .map(|v| v.repaint_delay),
        );
        state.handle_platform_output(window, full.platform_output);
        let cmds = full
            .viewport_output
            .get(&ViewportId::ROOT)
            .map(|v| v.commands.clone())
            .unwrap_or_default();
        let cancel = cmds.contains(&egui::ViewportCommand::CancelClose);
        let mut actions = Vec::new();
        egui_winit::process_viewport_commands(
            &self.ctx,
            &mut self.info,
            cmds,
            window,
            &mut actions,
        );
        crate::win::set_click_through(self.hwnd.0 as isize, app.mouse_passthrough());
        crate::win::set_skip_taskbar(self.hwnd.0 as isize, !app.show_in_taskbar());
        if close_requested && !cancel {
            app.quit();
        }

        self.renderer.set_textures(&full.textures_delta);
        let size = window.inner_size();
        let (w, h) = (size.width.max(1) as i32, size.height.max(1) as i32);
        if self.surface.as_ref().is_none_or(|s| s.w != w || s.h != h) {
            self.surface = Surface::new(w, h);
            self.renderer.invalidate();
        }
        if !self.was_drawn {
            self.renderer.invalidate();
        }
        let clear = app.clear_color();
        if let Some(surf) = self.surface.as_mut() {
            let t1 = Instant::now();
            let prims = self.ctx.tessellate(full.shapes, full.pixels_per_point);
            let t_tess = t1.elapsed();
            let mut tgt = Target {
                px: surf.pixels(),
                w,
                h,
            };
            let t2 = Instant::now();
            let damage = self
                .renderer
                .render(&mut tgt, &prims, full.pixels_per_point, clear);
            let t_raster = t2.elapsed();
            if let Some(path) = app.take_snapshot() {
                write_snapshot(&path, surf.pixels(), w, h);
            }
            let t3 = Instant::now();
            surf.blit(self.hwnd, &damage);
            self.was_drawn = true;
            self.frames += 1;
            if self.frames <= 3
                || self.frames.is_multiple_of(300)
                || *PROFILE_ALL.get_or_init(|| std::env::var_os("MAPULSE_PROFILE_ALL").is_some())
            {
                let px: i64 = damage
                    .iter()
                    .map(|d| ((d.x1 - d.x0) as i64) * ((d.y1 - d.y0) as i64))
                    .sum();
                crate::win::prof(format!(
                    "frame {} ui {:?} tess {:?} raster {:?} blit {:?} prims {} damage {} rects {} px",
                    self.frames,
                    t_ui,
                    t_tess,
                    t_raster,
                    t3.elapsed(),
                    prims.len(),
                    damage.len(),
                    px
                ));
            }
        }
        self.renderer.free_textures(&full.textures_delta);
        if self.show_after_first {
            self.show_after_first = false;
            window.set_visible(true);
            self.ctx.request_repaint();
        }
    }
}

impl Shell {
    /// Open / close / focus the Settings window to match the app's wish.
    fn sync_settings(&mut self, el: &ActiveEventLoop) {
        let Some(app) = self.app.as_mut() else { return };
        let want = app.settings_wanted();
        match (&self.settings, want) {
            (None, true) => {
                self.settings = Self::open_settings(el, &self.proxy, app);
            }
            (Some(_), false) => {
                self.settings = None; // window, context, renderer: all gone
                self.ctx.request_repaint();
            }
            (Some(sv), true) => {
                if app.take_settings_focus() {
                    crate::win::bring_to_front(sv.hwnd.0 as isize);
                    sv.window.focus_window();
                }
            }
            (None, false) => {}
        }
    }

    fn open_settings(
        el: &ActiveEventLoop,
        proxy: &EventLoopProxy<UserEvent>,
        app: &mut MapulseApp,
    ) -> Option<SettingsView> {
        use winit::dpi::{LogicalPosition, LogicalSize};
        use winit::platform::windows::WindowAttributesExtWindows;
        let g = app.settings_geometry();
        let icon = winit::window::Icon::from_rgba(crate::BADGE.to_vec(), 64, 64).ok();
        let mut attrs = Window::default_attributes()
            .with_title("Mapulse Settings")
            .with_inner_size(LogicalSize::new(g.w, g.h))
            .with_min_inner_size(LogicalSize::new(560.0, 400.0))
            .with_window_icon(icon.clone())
            .with_taskbar_icon(icon)
            .with_visible(false);
        if let (Some(x), Some(y)) = (g.x, g.y)
            && crate::win::position_visible(x, y)
        {
            attrs = attrs.with_position(LogicalPosition::new(x, y));
        }
        let window = el.create_window(attrs).ok()?;
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let hwnd = match window.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => HWND(h.hwnd.get() as *mut _),
            _ => HWND::default(),
        };
        crate::win::set_dark_titlebar(hwnd.0 as isize);
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        crate::theme::apply_visuals(&ctx);
        let p = proxy.clone();
        ctx.set_request_repaint_callback(move |info| {
            let when = Instant::now()
                .checked_add(info.delay)
                .unwrap_or_else(|| Instant::now() + Duration::from_secs(86400));
            let _ = p.send_event(UserEvent::RepaintSettings(when));
        });
        let state = egui_winit::State::new(
            ctx.clone(),
            ViewportId::ROOT,
            el,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(8192),
        );
        let mut info = ViewportInfo::default();
        egui_winit::update_viewport_info(&mut info, &ctx, &window, true);
        Some(SettingsView {
            window,
            hwnd,
            ctx,
            state,
            info,
            renderer: Renderer::default(),
            surface: None,
            next: Some(Instant::now()),
            was_drawn: false,
            opened: Instant::now(),
            // MAPULSE_SNAPSHOT_SETTINGS=<file>: dump the Settings window once
            snapshot: std::env::var("MAPULSE_SNAPSHOT_SETTINGS").ok(),
        })
    }

    fn settings_frame(&mut self) {
        let (Some(sv), Some(app)) = (self.settings.as_mut(), self.app.as_mut()) else {
            return;
        };
        egui_winit::update_viewport_info(&mut sv.info, &sv.ctx, &sv.window, false);
        let mut raw = sv.state.take_egui_input(&sv.window);
        raw.time = Some(self.start.elapsed().as_secs_f64());
        raw.viewports = std::iter::once((ViewportId::ROOT, sv.info.clone())).collect();
        sv.info.events.clear();
        let full = sv.ctx.run_ui(raw, |ui| app.settings_root(ui));
        sv.state
            .handle_platform_output(&sv.window, full.platform_output.clone());
        let cmds = full
            .viewport_output
            .get(&ViewportId::ROOT)
            .map(|v| v.commands.clone())
            .unwrap_or_default();
        let mut actions = Vec::new();
        egui_winit::process_viewport_commands(
            &sv.ctx,
            &mut sv.info,
            cmds,
            &sv.window,
            &mut actions,
        );
        let delay = std::env::var("MAPULSE_SNAPSHOT_DELAY")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(4);
        let snap = if sv.snapshot.is_some() && sv.opened.elapsed() > Duration::from_secs(delay) {
            sv.snapshot.take()
        } else {
            if sv.snapshot.is_some() {
                sv.ctx.request_repaint_after(Duration::from_millis(500));
            }
            None
        };
        present(
            &mut sv.renderer,
            &mut sv.surface,
            &sv.ctx,
            &sv.window,
            sv.hwnd,
            full,
            SETTINGS_BG,
            &mut sv.was_drawn,
            snap,
        );
        if !sv.window.is_visible().unwrap_or(true) {
            sv.window.set_visible(true);
            sv.window.focus_window();
            sv.ctx.request_repaint();
        }
        // settings change what the monitor window shows
        self.ctx.request_repaint();
    }

    fn settings_event(&mut self, event: WindowEvent) {
        let Some(sv) = self.settings.as_mut() else {
            return;
        };
        match &event {
            WindowEvent::RedrawRequested => {
                if let Some(s) = &sv.surface {
                    s.blit(
                        sv.hwnd,
                        &[IRect {
                            x0: 0,
                            y0: 0,
                            x1: s.w,
                            y1: s.h,
                        }],
                    );
                }
                return;
            }
            WindowEvent::CloseRequested => {
                if let Some(app) = self.app.as_mut() {
                    app.close_settings();
                }
                self.ctx.request_repaint();
                return;
            }
            WindowEvent::Resized(_) | WindowEvent::Moved(_) => {
                let k = sv.window.scale_factor() as f32;
                let size = sv.window.inner_size();
                let pos = sv.window.outer_position().ok();
                if let Some(app) = self.app.as_mut()
                    && size.width > 0
                    && !sv.window.is_minimized().unwrap_or(false)
                {
                    app.set_settings_geometry(
                        pos.map(|p| (p.x as f32 / k, p.y as f32 / k)),
                        size.width as f32 / k,
                        size.height as f32 / k,
                    );
                }
                sv.next = Some(Instant::now());
            }
            WindowEvent::ScaleFactorChanged { .. } => sv.next = Some(Instant::now()),
            _ => {}
        }
        let r = sv.state.on_window_event(&sv.window, &event);
        if r.repaint {
            sv.next = Some(Instant::now());
        }
    }
}

impl ApplicationHandler<UserEvent> for Shell {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let Some(opts) = self.opts.take() else { return };
        let window = el
            .create_window(opts.attrs.with_visible(false))
            .expect("create window");
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(RawWindowHandle::Win32(h)) = window.window_handle().map(|h| h.as_raw()) {
            self.hwnd = HWND(h.hwnd.get() as *mut _);
        }
        let ppp = window.scale_factor() as f32;
        let state = egui_winit::State::new(
            self.ctx.clone(),
            ViewportId::ROOT,
            el,
            Some(ppp),
            window.theme(),
            Some(8192),
        );
        egui_winit::update_viewport_info(&mut self.info, &self.ctx, &window, true);
        crate::win::prof("window created");
        if let Some(make) = self.make.take() {
            self.app = Some(make(&self.ctx, self.hwnd.0 as isize));
        }
        crate::win::prof("app created");
        self.state = Some(state);
        self.window = Some(window);
        self.next = Some(Instant::now());
    }

    fn user_event(&mut self, _el: &ActiveEventLoop, ev: UserEvent) {
        match ev {
            UserEvent::Repaint(when) => {
                self.next = Some(self.next.map_or(when, |n| n.min(when)));
            }
            UserEvent::RepaintSettings(when) => {
                if let Some(sv) = self.settings.as_mut() {
                    sv.next = Some(sv.next.map_or(when, |n| n.min(when)));
                }
            }
        }
    }

    fn window_event(&mut self, _el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self
            .settings
            .as_ref()
            .is_some_and(|sv| sv.window.id() == id)
        {
            self.settings_event(event);
            return;
        }
        let (Some(window), Some(state)) = (self.window.as_ref(), self.state.as_mut()) else {
            return;
        };
        match &event {
            WindowEvent::RedrawRequested => {
                // the OS wants pixels (expose / resize): re-blit what we have
                if let Some(s) = &self.surface {
                    s.blit(
                        self.hwnd,
                        &[IRect {
                            x0: 0,
                            y0: 0,
                            x1: s.w,
                            y1: s.h,
                        }],
                    );
                }
                let size = window.inner_size();
                if !self.was_drawn
                    || self
                        .surface
                        .as_ref()
                        .is_none_or(|s| s.w != size.width as i32 || s.h != size.height as i32)
                {
                    self.next = Some(Instant::now());
                }
                return;
            }
            WindowEvent::CloseRequested => {
                self.info.events.push(egui::ViewportEvent::Close);
                self.next = Some(Instant::now());
                return;
            }
            WindowEvent::Resized(_)
            | WindowEvent::ScaleFactorChanged { .. }
            | WindowEvent::Occluded(_) => {
                self.next = Some(Instant::now());
            }
            _ => {}
        }
        let r = state.on_window_event(window, &event);
        if r.repaint {
            self.next = Some(Instant::now());
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.stats.wakes += 1;
        let now = Instant::now();
        if let Some(n) = self.next
            && n <= now
        {
            self.next = None;
            self.frame();
        }
        self.sync_settings(el);
        let now = Instant::now();
        if let Some(sv) = self.settings.as_mut()
            && sv.next.is_some_and(|n| n <= now)
        {
            sv.next = None;
            self.settings_frame();
        }
        let sn = self.settings.as_ref().and_then(|s| s.next);
        match [self.next, sn].into_iter().flatten().min() {
            Some(n) => el.set_control_flow(ControlFlow::WaitUntil(n)),
            None => el.set_control_flow(ControlFlow::Wait),
        }
        let _ = &self.proxy;
    }
}
