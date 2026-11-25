#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Mapulse — a tiny, efficient hardware monitor.

mod app;
mod config;
mod layout;
mod sensors;
mod theme;
mod tiles;
mod tray;
mod widgets;
mod win;

use std::sync::Arc;

static BADGE: &[u8] = include_bytes!("../assets/logo_badge_64.rgba");

fn main() -> eframe::Result {
    let tray_only = std::env::args().any(|a| a == "--tray" || a == "--hidden");
    if !win::single_instance() {
        return Ok(());
    }
    let cfg = config::Config::load();
    let start_hidden = tray_only || cfg.behavior.start_hidden;
    let a = &cfg.appearance;

    let mut vp = egui::ViewportBuilder::default()
        .with_title(win::WINDOW_TITLE)
        .with_app_id("Mapulse")
        .with_inner_size([cfg.window.w, cfg.window.h])
        .with_min_inner_size([180.0, 110.0])
        .with_transparent(true)
        .with_decorations(!a.borderless)
        .with_taskbar(a.show_in_taskbar)
        .with_mouse_passthrough(a.click_through)
        .with_window_level(app::level(a.level))
        .with_icon(Arc::new(egui::IconData { rgba: BADGE.to_vec(), width: 64, height: 64 }));
    if let (Some(x), Some(y)) = (cfg.window.x, cfg.window.y) {
        vp = vp.with_position([x, y]);
    }

    let mut opts = eframe::NativeOptions {
        viewport: vp,
        renderer: eframe::Renderer::Glow,
        multisampling: 0,
        depth_buffer: 0,
        stencil_buffer: 0,
        centered: cfg.window.x.is_none(),
        ..Default::default()
    };
    opts.glow_options.vsync = true;

    eframe::run_native(
        "Mapulse",
        opts,
        Box::new(move |cc| {
            theme::install_fonts(&cc.egui_ctx);
            theme::apply_visuals(&cc.egui_ctx);
            Ok(Box::new(app::MapulseApp::new(cc, cfg, start_hidden)))
        }),
    )
}
