//! Mapulse extension: WireGuard & Tailscale (Extension Protocol v2).
//!
//! Speaks Mapulse's tab-separated stdin/stdout protocol v2 (gracefully handles v1).
//! Polls only while Mapulse is visible, pauses on `visible\t0`, and exits on stdin EOF.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod json;
mod proto;
mod tailscale;
mod wireguard;

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use proto::{FrameBuf, fmt_age, fmt_rate};
use tailscale::{TailscaleState, TailscaleStatus};
use wireguard::{WgStatus, WgTools};

const EXT_NAME: &str = "WireGuard & Tailscale";
const EXT_VERSION: &str = env!("CARGO_PKG_VERSION");

const POLL_CONNECTED: Duration = Duration::from_secs(2);
const POLL_IDLE: Duration = Duration::from_secs(3);
const POLL_MISSING: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackendPref {
    Auto,
    Tailscale,
    WireGuard,
}

impl BackendPref {
    fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "tailscale" => Self::Tailscale,
            "wireguard" => Self::WireGuard,
            _ => Self::Auto,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Tailscale => "tailscale",
            Self::WireGuard => "wireguard",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveBackend {
    Tailscale,
    WireGuard,
    None,
}

/// Computes live RX/TX byte rates (bytes/sec) from monotonic cumulative byte counters.
#[derive(Debug, Clone, Default)]
pub struct RateTracker {
    prev_rx: Option<u64>,
    prev_tx: Option<u64>,
    prev_at: Option<Instant>,
    pub down_bps: f64,
    pub up_bps: f64,
    pub peak_bps: f64,
}

impl RateTracker {
    pub fn reset(&mut self) {
        self.prev_rx = None;
        self.prev_tx = None;
        self.prev_at = None;
        self.down_bps = 0.0;
        self.up_bps = 0.0;
        self.peak_bps = 0.0;
    }

    pub fn update(&mut self, rx_bytes: u64, tx_bytes: u64, now: Instant) {
        if let (Some(prx), Some(ptx), Some(pat)) = (self.prev_rx, self.prev_tx, self.prev_at) {
            let dt = now.saturating_duration_since(pat).as_secs_f64();
            if dt >= 0.1 {
                let drx = rx_bytes.saturating_sub(prx) as f64;
                let dtx = tx_bytes.saturating_sub(ptx) as f64;
                self.down_bps = drx / dt;
                self.up_bps = dtx / dt;
                // Smooth decaying peak so throughput bars remain readable over time.
                let cur_max = self.down_bps.max(self.up_bps);
                self.peak_bps = (self.peak_bps * 0.92).max(cur_max).max(10_240.0);
            }
        }
        self.prev_rx = Some(rx_bytes);
        self.prev_tx = Some(tx_bytes);
        self.prev_at = Some(now);
    }

    pub fn bar_frac(&self, bps: f64) -> f64 {
        if bps <= 0.0 {
            return 0.0;
        }
        let scale = self.peak_bps.max(10_240.0);
        (bps / scale).clamp(0.0, 1.0)
    }
}

enum Msg {
    Line(String),
    ActionDone { ok: bool, detail: String },
    Eof,
}

struct App {
    tx: Sender<Msg>,
    proto_ver: u8,
    visible: bool,
    ready: bool,

    // Settings
    backend_pref: BackendPref,
    wg_config_dir: String,
    alert_disconnect: bool,

    // Discovered tools
    ts_cli: Option<PathBuf>,
    wg_tools: WgTools,
    manual_mode: Option<ActiveBackend>,

    // Live snapshots
    ts_status: Option<TailscaleStatus>,
    wg_status: WgStatus,
    selected_wg_tunnel: String,

    // Rate tracking & transitions
    rates: RateTracker,
    rates_key: String,
    pending_until: Option<(String, Instant)>,
    last_poll: Instant,

    // Unexpected disconnect alert state
    was_connected: bool,
    manual_disconnect: bool,
    alert_active: bool,
}

impl App {
    fn new(tx: Sender<Msg>, ts_cli: Option<PathBuf>, wg_tools: WgTools) -> Self {
        Self {
            tx,
            proto_ver: 2,
            visible: false,
            ready: false,
            backend_pref: BackendPref::Auto,
            wg_config_dir: String::new(),
            alert_disconnect: true,
            ts_cli,
            wg_tools,
            manual_mode: None,
            ts_status: None,
            wg_status: WgStatus::default(),
            selected_wg_tunnel: String::new(),
            rates: RateTracker::default(),
            rates_key: String::new(),
            pending_until: None,
            last_poll: Instant::now() - Duration::from_secs(60),
            was_connected: false,
            manual_disconnect: false,
            alert_active: false,
        }
    }

    fn has_tailscale(&self) -> bool {
        self.ts_cli.is_some()
    }

    fn has_wireguard(&self) -> bool {
        self.wg_tools.available()
    }

    fn active_backend(&self) -> ActiveBackend {
        match self.backend_pref {
            BackendPref::Tailscale => {
                if self.has_tailscale() {
                    ActiveBackend::Tailscale
                } else {
                    ActiveBackend::None
                }
            }
            BackendPref::WireGuard => {
                if self.has_wireguard() {
                    ActiveBackend::WireGuard
                } else {
                    ActiveBackend::None
                }
            }
            BackendPref::Auto => {
                if let Some(m) = self.manual_mode
                    && ((m == ActiveBackend::Tailscale && self.has_tailscale())
                        || (m == ActiveBackend::WireGuard && self.has_wireguard()))
                {
                    return m;
                }
                if self.has_tailscale() && self.has_wireguard() {
                    // Prefer whichever backend is currently connected.
                    let ts_up = self
                        .ts_status
                        .as_ref()
                        .is_some_and(|s| s.state.is_connected());
                    let wg_up = self.wg_status.tunnels.iter().any(|t| t.active);
                    if wg_up && !ts_up {
                        ActiveBackend::WireGuard
                    } else {
                        ActiveBackend::Tailscale
                    }
                } else if self.has_tailscale() {
                    ActiveBackend::Tailscale
                } else if self.has_wireguard() {
                    ActiveBackend::WireGuard
                } else {
                    ActiveBackend::None
                }
            }
        }
    }

    fn emit_fields(&self, buf: &mut FrameBuf) {
        buf.fields_clear();
        buf.field(
            "backend",
            "choice",
            "Backend",
            self.backend_pref.as_str(),
            "auto=Auto|tailscale=Tailscale|wireguard=WireGuard",
            "Auto-detects Tailscale and WireGuard, or locks to one backend.",
        );
        buf.field(
            "wg_config_dir",
            "text",
            "WireGuard config folder",
            &self.wg_config_dir,
            "",
            "Optional folder containing WireGuard .conf files (leave blank for default).",
        );
        buf.field(
            "alert_disconnect",
            "bool",
            "Alert on disconnect",
            if self.alert_disconnect { "1" } else { "0" },
            "",
            "Show a warning alert if an active VPN connection drops unexpectedly.",
        );
        buf.field(
            "refresh",
            "action",
            "Refresh tools",
            "",
            "",
            "Re-scan for installed Tailscale and WireGuard CLIs.",
        );
    }

    fn handle_line(&mut self, line: &str, buf: &mut FrameBuf) {
        let parts: Vec<&str> = line.split('\t').collect();
        match parts.as_slice() {
            ["hello", ver, ..] => {
                if let Ok(v) = ver.parse::<u8>() {
                    self.proto_ver = v.clamp(1, 2);
                }
            }
            ["set", key, value] => self.apply_setting(key, value, buf),
            ["set", key] => self.apply_setting(key, "", buf),
            ["visible", v] => {
                let now_vis = *v == "1";
                if now_vis && !self.visible {
                    self.visible = true;
                    if self.ready {
                        self.poll_now(Instant::now(), buf);
                    }
                } else {
                    self.visible = now_vis;
                }
            }
            ["ready"] => {
                self.ready = true;
                self.emit_fields(buf);
                self.poll_now(Instant::now(), buf);
            }
            ["action", id] => self.handle_action(id, buf),
            ["select", id, _idx, value] => self.handle_select(id, value, buf),
            _ => {}
        }
    }

    fn apply_setting(&mut self, key: &str, value: &str, buf: &mut FrameBuf) {
        match key {
            "backend" => {
                self.backend_pref = BackendPref::from_str(value);
                self.manual_mode = None;
                self.rates.reset();
            }
            "wg_config_dir" => {
                self.wg_config_dir = value.trim().to_string();
            }
            "alert_disconnect" => {
                self.alert_disconnect = value != "0" && value != "false";
                if !self.alert_disconnect && self.alert_active {
                    self.alert_active = false;
                    if self.proto_ver >= 2 {
                        buf.alert_clear();
                    }
                }
            }
            _ => {}
        }
        if self.ready {
            self.emit_fields(buf);
            self.poll_now(Instant::now(), buf);
        }
    }

    fn handle_select(&mut self, id: &str, value: &str, buf: &mut FrameBuf) {
        match id {
            "mode" => {
                self.manual_mode = match value {
                    "tailscale" => Some(ActiveBackend::Tailscale),
                    "wireguard" => Some(ActiveBackend::WireGuard),
                    _ => None,
                };
                self.rates.reset();
                self.was_connected = false;
                self.render(buf);
            }
            "exit" => {
                if let Some(cli) = self.ts_cli.clone() {
                    let target = value.to_string();
                    let tx = self.tx.clone();
                    self.pending_until = Some((
                        "Switching exit node...".to_string(),
                        Instant::now() + Duration::from_secs(6),
                    ));
                    self.render(buf);
                    std::thread::spawn(move || {
                        let res = tailscale::set_exit_node(&cli, &target);
                        let _ = tx.send(match res {
                            Ok(()) => Msg::ActionDone {
                                ok: true,
                                detail: "Exit node updated".to_string(),
                            },
                            Err(e) => Msg::ActionDone {
                                ok: false,
                                detail: e,
                            },
                        });
                    });
                }
            }
            "tunnel" => {
                self.selected_wg_tunnel = value.to_string();
                self.rates.reset();
                self.was_connected = false;
                self.render(buf);
            }
            _ => {}
        }
    }

    fn handle_action(&mut self, id: &str, buf: &mut FrameBuf) {
        match id {
            "refresh" => {
                self.ts_cli = tailscale::find_cli();
                self.wg_tools = wireguard::find_tools();
                self.poll_now(Instant::now(), buf);
            }
            "toggle" => match self.active_backend() {
                ActiveBackend::Tailscale => {
                    let Some(cli) = self.ts_cli.clone() else {
                        return;
                    };
                    let is_up = self
                        .ts_status
                        .as_ref()
                        .is_some_and(|s| s.state.is_connected());
                    if is_up {
                        self.manual_disconnect = true;
                        if self.alert_active {
                            self.alert_active = false;
                            if self.proto_ver >= 2 {
                                buf.alert_clear();
                            }
                        }
                    } else {
                        self.manual_disconnect = false;
                    }
                    let label = if is_up {
                        "Disconnecting..."
                    } else {
                        "Connecting..."
                    };
                    self.pending_until =
                        Some((label.to_string(), Instant::now() + Duration::from_secs(8)));
                    self.render(buf);
                    let tx = self.tx.clone();
                    std::thread::spawn(move || {
                        let res = if is_up {
                            tailscale::disconnect(&cli)
                        } else {
                            tailscale::connect(&cli)
                        };
                        let _ = tx.send(match res {
                            Ok(()) => Msg::ActionDone {
                                ok: true,
                                detail: String::new(),
                            },
                            Err(e) => Msg::ActionDone {
                                ok: false,
                                detail: e,
                            },
                        });
                    });
                }
                ActiveBackend::WireGuard => {
                    let Some(tunnel) = self.current_wg_tunnel().cloned() else {
                        return;
                    };
                    let tools = self.wg_tools.clone();
                    let is_up = tunnel.active;
                    if is_up {
                        self.manual_disconnect = true;
                        if self.alert_active {
                            self.alert_active = false;
                            if self.proto_ver >= 2 {
                                buf.alert_clear();
                            }
                        }
                    } else {
                        self.manual_disconnect = false;
                    }
                    let label = if is_up {
                        "Disconnecting..."
                    } else {
                        "Connecting..."
                    };
                    self.pending_until =
                        Some((label.to_string(), Instant::now() + Duration::from_secs(8)));
                    self.render(buf);
                    let tx = self.tx.clone();
                    std::thread::spawn(move || {
                        let res = if is_up {
                            wireguard::disconnect(
                                &tools,
                                &tunnel.name,
                                tunnel.config_path.as_deref(),
                            )
                        } else {
                            wireguard::connect(&tools, &tunnel.name, tunnel.config_path.as_deref())
                        };
                        let _ = tx.send(match res {
                            Ok(()) => Msg::ActionDone {
                                ok: true,
                                detail: String::new(),
                            },
                            Err(e) => Msg::ActionDone {
                                ok: false,
                                detail: e,
                            },
                        });
                    });
                }
                ActiveBackend::None => {
                    self.ts_cli = tailscale::find_cli();
                    self.wg_tools = wireguard::find_tools();
                    self.poll_now(Instant::now(), buf);
                }
            },
            _ => {}
        }
    }

    fn current_wg_tunnel(&self) -> Option<&wireguard::WgTunnel> {
        if self.wg_status.tunnels.is_empty() {
            return None;
        }
        if !self.selected_wg_tunnel.is_empty()
            && let Some(t) = self
                .wg_status
                .tunnels
                .iter()
                .find(|t| t.name == self.selected_wg_tunnel)
        {
            return Some(t);
        }
        self.wg_status
            .tunnels
            .iter()
            .find(|t| t.active)
            .or_else(|| self.wg_status.tunnels.first())
    }

    fn poll_interval(&self) -> Duration {
        match self.active_backend() {
            ActiveBackend::None => POLL_MISSING,
            ActiveBackend::Tailscale => {
                if self
                    .ts_status
                    .as_ref()
                    .is_some_and(|s| s.state.is_connected())
                {
                    POLL_CONNECTED
                } else {
                    POLL_IDLE
                }
            }
            ActiveBackend::WireGuard => {
                if self.current_wg_tunnel().is_some_and(|t| t.active) {
                    POLL_CONNECTED
                } else {
                    POLL_IDLE
                }
            }
        }
    }

    fn poll_now(&mut self, now: Instant, buf: &mut FrameBuf) {
        self.last_poll = now;
        if let Some((_, until)) = &self.pending_until
            && now >= *until
        {
            self.pending_until = None;
        }

        // Re-check missing CLIs periodically in case the user installs one while Mapulse runs.
        if !self.has_tailscale() && !self.has_wireguard() {
            self.ts_cli = tailscale::find_cli();
            self.wg_tools = wireguard::find_tools();
        }

        if let Some(cli) = &self.ts_cli {
            match tailscale::poll(cli) {
                Ok(st) => self.ts_status = Some(st),
                Err(_) => self.ts_status = None,
            }
        }

        if self.wg_tools.available() {
            self.wg_status = wireguard::poll(&self.wg_tools, &self.wg_config_dir);
            if self.selected_wg_tunnel.is_empty()
                && let Some(t) = self.current_wg_tunnel()
            {
                self.selected_wg_tunnel = t.name.clone();
            }
        }

        self.update_metrics_and_alerts(now, buf);
        self.render(buf);
    }

    fn update_metrics_and_alerts(&mut self, now: Instant, buf: &mut FrameBuf) {
        let (connected, conn_label, key, rx, tx, peers) = match self.active_backend() {
            ActiveBackend::Tailscale => {
                if let Some(st) = &self.ts_status {
                    let up = st.state.is_connected();
                    let label = if st.tailnet.is_empty() {
                        "Tailscale".to_string()
                    } else {
                        format!("Tailscale ({})", st.tailnet)
                    };
                    (
                        up,
                        label,
                        "ts".to_string(),
                        st.rx_bytes,
                        st.tx_bytes,
                        st.peers_online,
                    )
                } else {
                    (false, "Tailscale".to_string(), "ts".to_string(), 0, 0, 0)
                }
            }
            ActiveBackend::WireGuard => {
                if let Some(t) = self.current_wg_tunnel() {
                    (
                        t.active,
                        format!("WireGuard ({})", t.name),
                        format!("wg:{}", t.name),
                        t.rx_bytes,
                        t.tx_bytes,
                        t.peers,
                    )
                } else {
                    (false, "WireGuard".to_string(), "wg".to_string(), 0, 0, 0)
                }
            }
            ActiveBackend::None => (false, String::new(), String::new(), 0, 0, 0),
        };

        if key != self.rates_key {
            self.rates.reset();
            self.rates_key = key;
        }

        if connected {
            self.rates.update(rx, tx, now);
            self.manual_disconnect = false;
            if self.alert_active {
                self.alert_active = false;
                if self.proto_ver >= 2 {
                    buf.alert_clear();
                }
            }
        } else {
            self.rates.reset();
            if self.was_connected && !self.manual_disconnect && self.alert_disconnect {
                self.alert_active = true;
                if self.proto_ver >= 2 {
                    buf.alert(
                        "warn",
                        "VPN disconnected",
                        &format!("{conn_label} connection dropped"),
                    );
                }
            }
        }
        self.was_connected = connected;

        buf.val("down", "VPN Down", "bps", self.rates.down_bps);
        buf.val("up", "VPN Up", "bps", self.rates.up_bps);
        buf.val(
            "connected",
            "VPN Connected",
            "",
            if connected { 1.0 } else { 0.0 },
        );
        buf.val("peers", "VPN Peers", "", peers as f64);
    }

    fn render(&self, buf: &mut FrameBuf) {
        let is_v2 = self.proto_ver >= 2;
        buf.begin();

        let backend = self.active_backend();
        let show_mode_select = is_v2
            && self.backend_pref == BackendPref::Auto
            && self.has_tailscale()
            && self.has_wireguard();

        match backend {
            ActiveBackend::None => {
                buf.head("idle", "No VPN CLI found");
                buf.line(
                    "Neither Tailscale nor WireGuard CLI found",
                    "Install tailscale or wireguard-tools",
                );
                buf.button("refresh", "Refresh", "normal");
            }
            ActiveBackend::Tailscale => {
                self.render_tailscale(buf, is_v2, show_mode_select);
            }
            ActiveBackend::WireGuard => {
                self.render_wireguard(buf, is_v2, show_mode_select);
            }
        }

        buf.end();
    }

    fn render_tailscale(&self, buf: &mut FrameBuf, is_v2: bool, show_mode_select: bool) {
        let Some(st) = &self.ts_status else {
            buf.head("warn", "Tailscale unavailable");
            buf.line("Daemon not responding", "Check tailscaled service");
            if show_mode_select {
                buf.select(
                    "mode",
                    0,
                    &[
                        ("tailscale".into(), "Tailscale".into()),
                        ("wireguard".into(), "WireGuard".into()),
                    ],
                );
            }
            buf.button("toggle", "Connect", "primary");
            return;
        };

        let (tone, title) = match &st.state {
            TailscaleState::Running => {
                if !st.tailnet.is_empty() {
                    ("ok", format!("Tailscale - {}", st.tailnet))
                } else {
                    ("ok", "Tailscale Connected".to_string())
                }
            }
            TailscaleState::Starting => ("warn", "Tailscale Starting".to_string()),
            TailscaleState::NeedsLogin => ("warn", "Tailscale Needs Login".to_string()),
            TailscaleState::Stopped => ("idle", "Tailscale Disconnected".to_string()),
            TailscaleState::Other(s) => ("warn", format!("Tailscale ({s})")),
        };
        buf.head(tone, &title);

        if show_mode_select {
            buf.select(
                "mode",
                0,
                &[
                    ("tailscale".into(), "Tailscale".into()),
                    ("wireguard".into(), "WireGuard".into()),
                ],
            );
        }

        if !st.self_name.is_empty() || !st.self_ip.is_empty() {
            buf.line(&st.self_name, &st.self_ip);
        }

        if is_v2 && !st.exit_nodes.is_empty() {
            let mut opts: Vec<(String, String)> = vec![("none".into(), "Exit: Direct".into())];
            let mut selected_idx = 0usize;
            for (i, node) in st.exit_nodes.iter().enumerate() {
                let lbl = if node.online {
                    format!("Exit: {}", node.label)
                } else {
                    format!("Exit: {} (offline)", node.label)
                };
                if node.active || st.active_exit_node.as_deref() == Some(node.id.as_str()) {
                    selected_idx = i + 1;
                }
                opts.push((node.id.clone(), lbl));
            }
            buf.select("exit", selected_idx, &opts);
        }

        if st.state.is_connected() {
            if is_v2 {
                buf.bar(
                    "Down",
                    self.rates.bar_frac(self.rates.down_bps),
                    &fmt_rate(self.rates.down_bps),
                    "down",
                );
                buf.bar(
                    "Up",
                    self.rates.bar_frac(self.rates.up_bps),
                    &fmt_rate(self.rates.up_bps),
                    "up",
                );
            } else {
                buf.row("Down", &fmt_rate(self.rates.down_bps), "down");
                buf.row("Up", &fmt_rate(self.rates.up_bps), "up");
            }
            buf.graph(&["down", "up"]);
            buf.row(
                "Peers",
                &format!("{}/{} online", st.peers_online, st.peers_total),
                "",
            );
        }

        if let Some((pending_label, _)) = &self.pending_until {
            buf.button("toggle", pending_label, "off");
        } else if st.state.is_connected() {
            buf.button("toggle", "Disconnect", "danger");
        } else {
            buf.button("toggle", "Connect", "primary");
        }
    }

    fn render_wireguard(&self, buf: &mut FrameBuf, is_v2: bool, show_mode_select: bool) {
        if self.wg_status.tunnels.is_empty() {
            buf.head("idle", "WireGuard - No tunnels");
            if show_mode_select {
                buf.select(
                    "mode",
                    1,
                    &[
                        ("tailscale".into(), "Tailscale".into()),
                        ("wireguard".into(), "WireGuard".into()),
                    ],
                );
            }
            buf.line(
                "No WireGuard tunnels configured",
                "Add .conf files or set config folder in Settings",
            );
            buf.button("refresh", "Refresh", "normal");
            return;
        }

        let tunnel = self.current_wg_tunnel().unwrap();
        let (tone, title) = if tunnel.active {
            if tunnel.handshake_stale {
                ("warn", format!("WireGuard - {} (stale)", tunnel.name))
            } else {
                ("ok", format!("WireGuard - {}", tunnel.name))
            }
        } else {
            ("idle", format!("WireGuard - {} (off)", tunnel.name))
        };
        buf.head(tone, &title);

        if show_mode_select {
            buf.select(
                "mode",
                1,
                &[
                    ("tailscale".into(), "Tailscale".into()),
                    ("wireguard".into(), "WireGuard".into()),
                ],
            );
        }

        if is_v2 {
            let opts: Vec<(String, String)> = self
                .wg_status
                .tunnels
                .iter()
                .map(|t| {
                    let lbl = if t.active {
                        format!("{} (on)", t.name)
                    } else {
                        t.name.clone()
                    };
                    (t.name.clone(), lbl)
                })
                .collect();
            let sel = self
                .wg_status
                .tunnels
                .iter()
                .position(|t| t.name == tunnel.name)
                .unwrap_or(0);
            buf.select("tunnel", sel, &opts);
        }

        if tunnel.active {
            if is_v2 {
                buf.bar(
                    "Down",
                    self.rates.bar_frac(self.rates.down_bps),
                    &fmt_rate(self.rates.down_bps),
                    "down",
                );
                buf.bar(
                    "Up",
                    self.rates.bar_frac(self.rates.up_bps),
                    &fmt_rate(self.rates.up_bps),
                    "up",
                );
            } else {
                buf.row("Down", &fmt_rate(self.rates.down_bps), "down");
                buf.row("Up", &fmt_rate(self.rates.up_bps), "up");
            }
            buf.graph(&["down", "up"]);

            let hs_text = match tunnel.handshake_age_s {
                Some(age) => format!("{} ago", fmt_age(age)),
                None => "none".to_string(),
            };
            buf.row("Peers", &tunnel.peers.to_string(), "");
            buf.row("Handshake", &hs_text, "");
        } else {
            buf.line("Tunnel disconnected", &tunnel.name);
        }

        if let Some((pending_label, _)) = &self.pending_until {
            buf.button("toggle", pending_label, "off");
        } else if tunnel.active {
            buf.button("toggle", "Disconnect", "danger");
        } else {
            buf.button("toggle", "Connect", "primary");
        }
    }
}

fn flush_buf(buf: &mut FrameBuf) {
    if buf.lines().is_empty() {
        return;
    }
    let mut out = std::io::stdout().lock();
    for line in buf.lines() {
        if out
            .write_all(line.as_bytes())
            .and_then(|_| out.write_all(b"\n"))
            .is_err()
        {
            std::process::exit(0);
        }
    }
    if out.flush().is_err() {
        std::process::exit(0);
    }
    *buf = FrameBuf::default();
}

fn main() {
    let mut buf = FrameBuf::default();
    buf.hello(2, EXT_NAME, EXT_VERSION);
    flush_buf(&mut buf);

    let (tx, rx) = mpsc::channel();
    let tx_stdin = tx.clone();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(l) => {
                    if tx_stdin.send(Msg::Line(l)).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = tx_stdin.send(Msg::Eof);
    });

    let ts_cli = tailscale::find_cli();
    let wg_tools = wireguard::find_tools();
    let mut app = App::new(tx, ts_cli, wg_tools);

    loop {
        let msg = if app.visible && app.ready {
            let wait = app.poll_interval().saturating_sub(app.last_poll.elapsed());
            match rx.recv_timeout(wait) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => {
                    app.poll_now(Instant::now(), &mut buf);
                    flush_buf(&mut buf);
                    None
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(m) => Some(m),
                Err(_) => break,
            }
        };

        if let Some(m) = msg {
            match m {
                Msg::Line(l) => {
                    app.handle_line(&l, &mut buf);
                    flush_buf(&mut buf);
                }
                Msg::ActionDone { ok, detail } => {
                    app.pending_until = None;
                    if !ok && !detail.is_empty() {
                        buf.toast(&detail);
                    }
                    app.poll_now(Instant::now(), &mut buf);
                    flush_buf(&mut buf);
                }
                Msg::Eof => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tailscale::ExitNode;
    use wireguard::WgTunnel;

    #[test]
    fn rate_tracker_computes_deltas_and_handles_resets() {
        let mut rt = RateTracker::default();
        let t0 = Instant::now();
        rt.update(1000, 500, t0);
        assert_eq!(rt.down_bps, 0.0);
        assert_eq!(rt.up_bps, 0.0);

        let t1 = t0 + Duration::from_secs(2);
        rt.update(11_000, 2_500, t1);
        assert!((rt.down_bps - 5000.0).abs() < 1e-6);
        assert!((rt.up_bps - 1000.0).abs() < 1e-6);
        assert!(rt.bar_frac(rt.down_bps) > 0.0 && rt.bar_frac(rt.down_bps) <= 1.0);

        // Counter reset (lower byte value) should saturate to 0 rather than underflow.
        let t2 = t1 + Duration::from_secs(2);
        rt.update(100, 50, t2);
        assert_eq!(rt.down_bps, 0.0);
        assert_eq!(rt.up_bps, 0.0);
    }

    #[test]
    fn emits_full_v2_frames_and_disconnect_alert_for_tailscale() {
        let (tx, _rx) = mpsc::channel();
        let mut app = App::new(tx, Some(PathBuf::from("tailscale")), WgTools::default());
        app.proto_ver = 2;
        app.ready = true;
        app.ts_status = Some(TailscaleStatus {
            state: TailscaleState::Running,
            tailnet: "corp.ts.net".into(),
            self_name: "desk".into(),
            self_ip: "100.64.1.2".into(),
            active_exit_node: Some("exit1".into()),
            exit_nodes: vec![ExitNode {
                id: "exit1".into(),
                label: "nl-ams-1".into(),
                online: true,
                active: true,
            }],
            peers_online: 4,
            peers_total: 5,
            rx_bytes: 50_000,
            tx_bytes: 10_000,
        });

        let mut buf = FrameBuf::default();
        let t0 = Instant::now();
        app.update_metrics_and_alerts(t0, &mut buf);
        app.render(&mut buf);

        let lines = buf.lines();
        assert!(lines.iter().any(|l| l == "begin"));
        assert!(
            lines
                .iter()
                .any(|l| l == "head\tok\tTailscale - corp.ts.net")
        );
        assert!(
            lines
                .iter()
                .any(|l| l == "select\texit\t1\tnone=Exit: Direct|exit1=Exit: nl-ams-1")
        );
        assert!(lines.iter().any(|l| l.starts_with("bar\tDown\t")));
        assert!(lines.iter().any(|l| l.starts_with("bar\tUp\t")));
        assert!(
            lines
                .iter()
                .any(|l| l == "button\ttoggle\tDisconnect\tdanger")
        );
        assert!(lines.iter().any(|l| l == "end"));
        // All emitted lines must be strict ASCII (no tofu glyphs).
        assert!(lines.iter().all(|l| l.is_ascii()));

        // Simulate unexpected disconnect -> should raise warn alert.
        app.ts_status.as_mut().unwrap().state = TailscaleState::Stopped;
        let mut buf2 = FrameBuf::default();
        app.update_metrics_and_alerts(t0 + Duration::from_secs(2), &mut buf2);
        assert!(
            buf2.lines()
                .iter()
                .any(|l| l.starts_with("alert\twarn\tVPN disconnected\t"))
        );

        // Reconnect -> should clear alert.
        app.ts_status.as_mut().unwrap().state = TailscaleState::Running;
        let mut buf3 = FrameBuf::default();
        app.update_metrics_and_alerts(t0 + Duration::from_secs(4), &mut buf3);
        assert!(buf3.lines().iter().any(|l| l == "alert\tclear"));
    }

    #[test]
    fn emits_wireguard_v2_frames_and_v1_fallback() {
        let (tx, _rx) = mpsc::channel();
        let tools = WgTools {
            wg: Some(PathBuf::from("wg")),
            wg_quick: None,
            wireguard_exe: None,
        };
        let mut app = App::new(tx, None, tools);
        app.ready = true;
        app.wg_status = WgStatus {
            tunnels: vec![
                WgTunnel {
                    name: "home".into(),
                    config_path: None,
                    active: true,
                    peers: 2,
                    rx_bytes: 2048,
                    tx_bytes: 1024,
                    handshake_age_s: Some(25),
                    handshake_stale: false,
                },
                WgTunnel {
                    name: "office".into(),
                    config_path: None,
                    active: false,
                    peers: 0,
                    rx_bytes: 0,
                    tx_bytes: 0,
                    handshake_age_s: None,
                    handshake_stale: false,
                },
            ],
        };
        app.selected_wg_tunnel = "home".into();

        // Protocol v2
        let mut v2 = FrameBuf::default();
        app.proto_ver = 2;
        app.render(&mut v2);
        assert!(v2.lines().iter().any(|l| l == "head\tok\tWireGuard - home"));
        assert!(
            v2.lines()
                .iter()
                .any(|l| l == "select\ttunnel\t0\thome=home (on)|office=office")
        );
        assert!(v2.lines().iter().any(|l| l.starts_with("bar\tDown\t")));
        assert!(
            v2.lines()
                .iter()
                .any(|l| l == "button\ttoggle\tDisconnect\tdanger")
        );

        // Protocol v1 fallback omits v2-only select and bar frames
        let mut v1 = FrameBuf::default();
        app.proto_ver = 1;
        app.render(&mut v1);
        assert!(!v1.lines().iter().any(|l| l.starts_with("select\t")));
        assert!(!v1.lines().iter().any(|l| l.starts_with("bar\t")));
        assert!(v1.lines().iter().any(|l| l.starts_with("row\tDown\t")));
    }

    #[test]
    fn degrades_gracefully_when_no_cli_found() {
        let (tx, _rx) = mpsc::channel();
        let app = App::new(tx, None, WgTools::default());
        let mut buf = FrameBuf::default();
        app.render(&mut buf);
        assert!(
            buf.lines()
                .iter()
                .any(|l| l == "head\tidle\tNo VPN CLI found")
        );
        assert!(
            buf.lines()
                .iter()
                .any(|l| l.contains("Neither Tailscale nor WireGuard CLI found"))
        );
    }
}
