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
}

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
    };
    let _ = el.run_app(&mut shell);
}

impl Shell {
    fn frame(&mut self) {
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
            self.ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            })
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
            if close_requested && !cancel {
                app.quit();
            }
            self.renderer.invalidate();
            self.was_drawn = false;
            return;
        };
        let t_ui = t0.elapsed();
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
                let px = surf.pixels();
                let mut out = format!("{w} {h}\n").into_bytes();
                for p in px.iter() {
                    out.extend_from_slice(&[
                        (p >> 16) as u8,
                        (p >> 8) as u8,
                        *p as u8,
                        (p >> 24) as u8,
                    ]);
                }
                let _ = std::fs::write(path, out);
            }
            let t3 = Instant::now();
            surf.blit(self.hwnd, &damage);
            self.was_drawn = true;
            self.frames += 1;
            if self.frames <= 3
                || self.frames.is_multiple_of(300)
                || std::env::var_os("MAPULSE_PROFILE_ALL").is_some()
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
        }
    }

    fn window_event(&mut self, _el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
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
        let now = Instant::now();
        if let Some(n) = self.next
            && n <= now
        {
            self.next = None;
            self.frame();
        }
        match self.next {
            Some(n) => el.set_control_flow(ControlFlow::WaitUntil(n)),
            None => el.set_control_flow(ControlFlow::Wait),
        }
        let _ = &self.proxy;
    }
}
