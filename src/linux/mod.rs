//! Linux front end: a plain window with the dashboard, and an idle stats
//! screen ("screensaver") for machines whose screen nobody watches, such as
//! a home server. Drawing is shared with the Windows screensaver
//! (`crate::saver`); this module adds the command line, a default layout
//! built from the sensors this machine actually has, idle detection and the
//! systemd user service.

pub(crate) mod dbus;
mod idle;
pub mod tray;

use crate::config::Config;
use crate::layout::{Tile, TileKind};
use crate::saver::{self, Mode};

const HELP: &str = "Mapulse - a tiny, efficient hardware monitor

usage: mapulse [option]
  (none)                 open the dashboard (window + tray; hide does no work)
  --tray, --hidden       start in the tray
  --screensaver          run in the background and show the stats full screen
                         when the session is idle (GNOME, KDE, wlroots, X11);
                         any input hides it
  --preview              show the full-screen stats now (any input closes)
  --install-screensaver  set up the screensaver as a systemd user service
  --remove-screensaver   stop it and remove the user service
  --render FILE.png [WxH] [SCALE]
                         draw the dashboard once into a PNG (no display needed;
                         FILE \"-\" = standard output)
  --sensors              list every sensor id (for tiles in the config)
  --version
config: ~/.config/mapulse/config.toml
tray: a StatusNotifier host (GNOME: AppIndicator / KStatusNotifierItem extension)";

pub fn main() {
    crate::update::startup();
    let args: Vec<String> = crate::update::passthrough_args();
    let tray_only = args.iter().any(|a| a == "--tray" || a == "--hidden");
    let mode = match args.first().map(String::as_str) {
        None | Some("--tray") | Some("--hidden") => Mode::Window,
        Some("--screensaver") => Mode::Idle,
        Some("--preview") => Mode::Full,
        Some("--render") => return saver::render_cmd(&args[1..], load_config()),
        Some("--sensors") => return saver::sensors_cmd(load_config()),
        Some("--install-screensaver") => return install(true),
        Some("--remove-screensaver") => return install(false),
        Some("--version" | "-V") => {
            println!("mapulse {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        Some(_) => {
            println!("{HELP}");
            return;
        }
    };
    let first_run = !crate::config::path().exists();
    let mut cfg = load_config();
    if let Some(l) = std::env::var("MAPULSE_LOOK")
        .ok()
        .and_then(|id| crate::looks::find(&id))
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
        .and_then(|id| crate::config::Design::from_id(&id))
    {
        cfg.appearance.design = d;
    }
    if std::env::var_os("MAPULSE_BORDERLESS").is_some() {
        cfg.appearance.borderless = true;
    }
    if mode == Mode::Idle && !cfg.saver.enabled {
        eprintln!("mapulse: the screensaver is off ([saver] enabled = false)");
        return;
    }
    let idle: Option<saver::IdleStarter> = (mode == Mode::Idle).then(|| {
        let ms = cfg.saver.idle_s.max(10) as u64 * 1000;
        Box::new(move |sink| idle::spawn(ms, sink)) as saver::IdleStarter
    });
    let hidden = tray_only || (mode == Mode::Window && cfg.behavior.start_hidden);
    crate::win::init_shown(mode != Mode::Window || !hidden);
    if matches!(mode, Mode::Window | Mode::Idle) {
        crate::win::install_launcher();
    }
    saver::run_ex(
        mode,
        cfg,
        idle,
        saver::WindowOpts {
            hidden,
            first_run: first_run && mode == Mode::Window,
        },
    );
}

/// The config, with a default built for this machine written on first run
/// so the user has a file to edit.
fn load_config() -> Config {
    let path = crate::config::path();
    if path.exists() {
        return Config::load();
    }
    let cfg = default_config();
    if std::env::var_os("MAPULSE_CONFIG").is_none() {
        cfg.save();
    }
    cfg
}

/// Tiles for what this machine has: a GPU tile only with a GPU that reports
/// something, fans only when there are fans, services when well-known
/// server units are installed.
fn default_config() -> Config {
    use TileKind::*;
    let mut c = Config::fresh();
    let probe = crate::sensors::linux::Linux::with(&c.linux);
    let have = probe.summary();
    drop(probe);
    let nvidia = crate::sensors::nvml::Nv::new().is_some();
    let mut kinds: Vec<(TileKind, &str, Vec<String>)> =
        vec![(Cpu, "", vec![]), (Memory, "", vec![])];
    if have.gpu || nvidia {
        kinds.push((Gpu, "", vec![]));
    }
    if have.temps {
        kinds.push((Temps, "", vec![]));
    }
    if have.fans {
        kinds.push((Fans, "", vec![]));
    }
    kinds.push((Network, "", vec![]));
    kinds.push((Disk, "", vec![]));
    if !have.services.is_empty() {
        kinds.push((List, "Services", have.services.clone()));
    }
    kinds.push((Clock, "", vec![]));
    kinds.push((System, "", vec![]));
    // three columns; the first row is taller (rings), a short last row widens
    let widths = [11, 10, 11];
    let mut tiles = Vec::new();
    for (i, (k, title, sensors)) in kinds.into_iter().enumerate() {
        let (r, col) = (i / 3, i % 3);
        // 7 rows leave the Disks tile room for its volume list
        let y = if r == 0 { 0 } else { 8 + (r as i32 - 1) * 7 };
        let h = if r == 0 { 8 } else { 7 };
        let x: i32 = widths[..col].iter().sum();
        let mut t = Tile::new(i as u64 + 1, k, x, y, widths[col], h);
        t.title = title.into();
        t.sensors = sensors;
        tiles.push(t);
    }
    // stretch the last tile over a short last row
    if let Some(last) = tiles.last_mut() {
        last.w = 32 - last.x;
    }
    let (ex, ey) = crate::layout::extent(&tiles);
    c.tiles = tiles;
    c.appearance.grid_cols = ex;
    c.appearance.grid_rows = ey;
    c.appearance.bg_opacity = 1.0;
    c.look = String::new();
    c.window.w = 820.0;
    c.window.h = 520.0;
    c
}

// ---- systemd user service -------------------------------------------------

fn install(on: bool) {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    let dir = std::path::PathBuf::from(&home).join(".config/systemd/user");
    let unit = dir.join("mapulse-saver.service");
    let systemctl = |args: &[&str]| {
        std::process::Command::new("systemctl")
            .arg("--user")
            .args(args)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };
    if !on {
        systemctl(&["disable", "--now", "mapulse-saver.service"]);
        let _ = std::fs::remove_file(&unit);
        systemctl(&["daemon-reload"]);
        println!("screensaver service removed");
        return;
    }
    let exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| "mapulse".into());
    let text = format!(
        "[Unit]
Description=Mapulse idle stats screen
PartOf=graphical-session.target
After=graphical-session.target

[Service]
ExecStart={exe} --screensaver
Restart=on-failure
RestartSec=10
# it only draws while the session is idle; keep it out of the way otherwise
Nice=10

[Install]
WantedBy=graphical-session.target
"
    );
    if std::fs::create_dir_all(&dir).is_err() || std::fs::write(&unit, text).is_err() {
        eprintln!("mapulse: cannot write {}", unit.display());
        std::process::exit(1);
    }
    systemctl(&["daemon-reload"]);
    if systemctl(&["enable", "--now", "mapulse-saver.service"]) {
        println!(
            "screensaver installed: {} (turn off: mapulse --remove-screensaver)",
            unit.display()
        );
    }
}
