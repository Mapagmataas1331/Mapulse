#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Mapulse — a tiny, efficient hardware monitor.
#![cfg_attr(not(windows), allow(dead_code))]

mod alerts;
mod app;
mod audio;
mod autopreset;
mod config;
mod ext;
mod fans;
mod interact;
mod layout;
#[cfg(target_os = "linux")]
mod linux;
mod log;
mod looks;
mod procs;
mod render;
mod saver;
#[cfg(windows)]
mod scr;
mod sensors;
#[cfg(windows)]
mod shell;
mod strip;
mod theme;
mod tiles;
mod tray;
mod update;
mod ups;
mod userpresets;
mod virtual_sensors;
mod web;
mod widgets;
#[cfg(windows)]
mod win;
// the few platform helpers shared code needs (time, profiling, fonts)
#[cfg(target_os = "linux")]
#[path = "linux/win.rs"]
mod win;

#[cfg_attr(not(windows), allow(dead_code))]
pub static BADGE: &[u8] = include_bytes!("../assets/logo_badge_64.rgba");

#[cfg(target_os = "linux")]
fn main() {
    linux::main();
}

#[cfg(windows)]
fn main() {
    // started as mapulse.scr by Windows: no tray, no updater, no single
    // instance (the preview and the real saver may run next to the app)
    match scr::parse() {
        Some(scr::Arg::Show) => {
            saver::run(saver::Mode::Full, config::Config::load(), None);
            return;
        }
        Some(scr::Arg::Preview(h)) => {
            saver::run(saver::Mode::Child(h), config::Config::load(), None);
            return;
        }
        Some(scr::Arg::Config) => {
            // SAFETY: single-threaded here, before anything reads the env
            unsafe { std::env::set_var("MAPULSE_OPEN_SETTINGS", "1") };
        }
        None => {}
    }
    update::startup();
    let tray_only = std::env::args().any(|a| a == "--tray" || a == "--hidden");
    // MAPULSE_CONFIG points at a throwaway file (screenshots, tests) and may
    // run beside the real instance.
    if std::env::var_os("MAPULSE_CONFIG").is_none() && !win::single_instance() {
        return;
    }
    scr::keep_fresh();
    let first_run = !config::path().exists();
    let mut cfg = config::Config::load();
    // test/screenshot overrides (nothing is saved while they are set):
    // MAPULSE_LOOK=<preset id>, MAPULSE_SIZE=WxH, MAPULSE_BORDERLESS=1
    if let Some(l) = std::env::var("MAPULSE_LOOK")
        .ok()
        .and_then(|id| looks::find(&id))
    {
        l.cfg.apply(&mut cfg);
        cfg.look = l.id.into();
        cfg.window.w = l.cfg.w;
        cfg.window.h = l.cfg.h;
    }
    if let Some((w, h)) = std::env::var("MAPULSE_SIZE").ok().and_then(|v| {
        v.split_once('x')
            .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
    }) {
        cfg.window.w = w;
        cfg.window.h = h;
    }
    if let Some(d) = std::env::var("MAPULSE_DESIGN")
        .ok()
        .and_then(|id| config::Design::from_id(&id))
    {
        cfg.appearance.design = d;
    }
    if std::env::var_os("MAPULSE_BORDERLESS").is_some() {
        cfg.appearance.borderless = true;
    }
    let start_hidden = tray_only || cfg.behavior.start_hidden;
    let a = &cfg.appearance;

    use winit::dpi::{LogicalPosition, LogicalSize};
    use winit::platform::windows::WindowAttributesExtWindows;
    let icon = winit::window::Icon::from_rgba(BADGE.to_vec(), 64, 64).ok();
    let (init_w, init_h, min_w, min_h, init_borderless, init_pos) = if cfg.strip.enabled {
        (
            460.0,
            cfg.strip.clamped_height(),
            strip::MIN_STRIP_W,
            strip::STRIP_MIN_H,
            true,
            if cfg.strip.dock == config::StripDock::Float {
                (cfg.strip.x, cfg.strip.y)
            } else {
                (None, None)
            },
        )
    } else {
        (
            cfg.window.w,
            cfg.window.h,
            strip::NORMAL_MIN_SIZE.x,
            strip::NORMAL_MIN_SIZE.y,
            a.borderless,
            (cfg.window.x, cfg.window.y),
        )
    };
    let mut attrs = winit::window::Window::default_attributes()
        .with_title(win::WINDOW_TITLE)
        .with_inner_size(LogicalSize::new(init_w, init_h))
        .with_min_inner_size(LogicalSize::new(min_w, min_h))
        .with_transparent(true)
        .with_decorations(!init_borderless)
        .with_skip_taskbar(!a.show_in_taskbar)
        .with_window_level(app::winit_level(a.level))
        .with_window_icon(icon.clone())
        .with_taskbar_icon(icon);
    if let (Some(x), Some(y)) = init_pos {
        // saved on a monitor that is gone (unplugged, layout changed): let
        // Windows place the window instead of opening it off-screen
        if win::position_visible(x, y) {
            attrs = attrs.with_position(LogicalPosition::new(x, y));
        }
    }
    win::prof("start");
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    win::prof("fonts installed");
    theme::apply_visuals(&ctx);
    shell::run(
        shell::Options {
            attrs,
            show: !start_hidden,
        },
        ctx,
        Box::new(move |ctx, hwnd| app::MapulseApp::new(ctx, hwnd, cfg, false, first_run)),
    );
}
