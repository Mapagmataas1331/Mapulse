//! WireGuard CLI backend: `wg show all dump` parsing, config discovery, connect/disconnect.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::tailscale::find_in_path;

/// WireGuard rekeys every 120s and rejects sessions after 180s without a handshake.
pub const STALE_HANDSHAKE_SECS: u64 = 180;

#[derive(Debug, Clone, Default)]
pub struct WgTools {
    pub wg: Option<PathBuf>,
    pub wg_quick: Option<PathBuf>,
    pub wireguard_exe: Option<PathBuf>,
}

impl WgTools {
    pub fn available(&self) -> bool {
        self.wg.is_some() || self.wg_quick.is_some() || self.wireguard_exe.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WgPeer {
    pub public_key: String,
    pub endpoint: String,
    pub latest_handshake: u64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WgInterface {
    pub name: String,
    pub listen_port: u16,
    pub peers: Vec<WgPeer>,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub latest_handshake: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WgTunnel {
    pub name: String,
    pub config_path: Option<PathBuf>,
    pub active: bool,
    pub peers: usize,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub handshake_age_s: Option<u64>,
    pub handshake_stale: bool,
}

#[derive(Debug, Clone, Default)]
pub struct WgStatus {
    pub tunnels: Vec<WgTunnel>,
}

fn configure_cmd(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let _ = cmd;
}

/// Locate installed WireGuard CLI tools.
pub fn find_tools() -> WgTools {
    let wg = find_in_path(if cfg!(windows) { "wg.exe" } else { "wg" }).or_else(|| {
        #[cfg(windows)]
        let cands = [r"C:Program FilesWireGuardwg.exe"];
        #[cfg(not(windows))]
        let cands = ["/usr/bin/wg", "/usr/local/bin/wg", "/sbin/wg"];
        cands.iter().map(PathBuf::from).find(|p| p.is_file())
    });

    let wg_quick = if cfg!(windows) {
        None
    } else {
        find_in_path("wg-quick").or_else(|| {
            ["/usr/bin/wg-quick", "/usr/local/bin/wg-quick"]
                .iter()
                .map(PathBuf::from)
                .find(|p| p.is_file())
        })
    };

    let wireguard_exe = if cfg!(windows) {
        find_in_path("wireguard.exe").or_else(|| {
            [r"C:Program FilesWireGuardwireguard.exe"]
                .iter()
                .map(PathBuf::from)
                .find(|p| p.is_file())
        })
    } else {
        None
    };

    WgTools {
        wg,
        wg_quick,
        wireguard_exe,
    }
}

/// Parse the tab-separated output of `wg show all dump`.
///
/// Format:
/// - Interface line (5 fields): interface, private_key, public_key, listen_port, fwmark
/// - Peer line (9 fields): interface, public_key, preshared_key, endpoint, allowed_ips,
///   latest_handshake, transfer_rx, transfer_tx, persistent_keepalive
pub fn parse_wg_dump(raw: &str) -> Vec<WgInterface> {
    let mut map: BTreeMap<String, WgInterface> = BTreeMap::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        match cols.len() {
            5 => {
                let name = cols[0].trim().to_string();
                if name.is_empty() {
                    continue;
                }
                let listen_port = cols[3].trim().parse::<u16>().unwrap_or(0);
                map.entry(name.clone()).or_insert_with(|| WgInterface {
                    name,
                    listen_port,
                    peers: Vec::new(),
                    rx_bytes: 0,
                    tx_bytes: 0,
                    latest_handshake: 0,
                });
            }
            9 => {
                let name = cols[0].trim().to_string();
                if name.is_empty() {
                    continue;
                }
                let latest_handshake = cols[5].trim().parse::<u64>().unwrap_or(0);
                let rx_bytes = cols[6].trim().parse::<u64>().unwrap_or(0);
                let tx_bytes = cols[7].trim().parse::<u64>().unwrap_or(0);
                let peer = WgPeer {
                    public_key: cols[1].trim().to_string(),
                    endpoint: cols[3].trim().to_string(),
                    latest_handshake,
                    rx_bytes,
                    tx_bytes,
                };
                let entry = map.entry(name.clone()).or_insert_with(|| WgInterface {
                    name,
                    listen_port: 0,
                    peers: Vec::new(),
                    rx_bytes: 0,
                    tx_bytes: 0,
                    latest_handshake: 0,
                });
                entry.rx_bytes = entry.rx_bytes.saturating_add(rx_bytes);
                entry.tx_bytes = entry.tx_bytes.saturating_add(tx_bytes);
                if latest_handshake > entry.latest_handshake {
                    entry.latest_handshake = latest_handshake;
                }
                entry.peers.push(peer);
            }
            _ => {}
        }
    }

    map.into_values().collect()
}

/// Compute handshake age and staleness given `now_epoch` seconds since UNIX_EPOCH.
pub fn handshake_health(
    latest_handshake: u64,
    peer_count: usize,
    now_epoch: u64,
) -> (Option<u64>, bool) {
    if latest_handshake == 0 {
        return (None, peer_count > 0);
    }
    let age = now_epoch.saturating_sub(latest_handshake);
    (Some(age), age > STALE_HANDSHAKE_SECS)
}

/// Build merged tunnel list from active `wg show all dump` interfaces and discovered config files.
pub fn merge_tunnels(
    active_ifaces: &[WgInterface],
    configs: &[(String, PathBuf)],
    running_services: &BTreeSet<String>,
    now_epoch: u64,
) -> Vec<WgTunnel> {
    let mut cfg_map: BTreeMap<String, PathBuf> = BTreeMap::new();
    for (name, path) in configs {
        cfg_map.insert(name.clone(), path.clone());
    }

    let mut iface_map: BTreeMap<String, &WgInterface> = BTreeMap::new();
    for iface in active_ifaces {
        iface_map.insert(iface.name.clone(), iface);
    }

    let mut names: BTreeSet<String> = BTreeSet::new();
    names.extend(cfg_map.keys().cloned());
    names.extend(iface_map.keys().cloned());
    names.extend(running_services.iter().cloned());

    names
        .into_iter()
        .map(|name| {
            let config_path = cfg_map.get(&name).cloned();
            if let Some(iface) = iface_map.get(&name) {
                let (age, stale) =
                    handshake_health(iface.latest_handshake, iface.peers.len(), now_epoch);
                WgTunnel {
                    name,
                    config_path,
                    active: true,
                    peers: iface.peers.len(),
                    rx_bytes: iface.rx_bytes,
                    tx_bytes: iface.tx_bytes,
                    handshake_age_s: age,
                    handshake_stale: stale,
                }
            } else {
                let svc_running = running_services.contains(&name);
                WgTunnel {
                    name,
                    config_path,
                    active: svc_running,
                    peers: 0,
                    rx_bytes: 0,
                    tx_bytes: 0,
                    handshake_age_s: None,
                    handshake_stale: false,
                }
            }
        })
        .collect()
}

/// Extract tunnel name from a WireGuard configuration filename (`.conf` or `.conf.dpapi`).
pub fn tunnel_name_from_filename(file_name: &str) -> Option<String> {
    if let Some(stem) = file_name.strip_suffix(".conf.dpapi")
        && !stem.is_empty()
    {
        return Some(stem.to_string());
    }
    if let Some(stem) = file_name.strip_suffix(".conf")
        && !stem.is_empty()
    {
        return Some(stem.to_string());
    }
    None
}

pub fn discover_configs(override_dir: &str) -> Vec<(String, PathBuf)> {
    let dir = if !override_dir.trim().is_empty() {
        PathBuf::from(override_dir.trim())
    } else if cfg!(windows) {
        PathBuf::from(r"C:Program FilesWireGuardDataConfigurations")
    } else {
        PathBuf::from("/etc/wireguard")
    };

    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if let Some(fname) = path.file_name().and_then(|s| s.to_str())
            && let Some(name) = tunnel_name_from_filename(fname)
        {
            out.push((name, path));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[cfg(windows)]
fn query_windows_service_running(tunnel_name: &str) -> bool {
    let svc = format!("WireGuardTunnel${tunnel_name}");
    let mut cmd = Command::new("sc.exe");
    cmd.args(["query", &svc]);
    configure_cmd(&mut cmd);
    let Ok(out) = cmd.output() else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.contains("RUNNING")
}

pub fn poll(tools: &WgTools, config_dir: &str) -> WgStatus {
    let now_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let active_ifaces = if let Some(wg) = &tools.wg {
        let mut cmd = Command::new(wg);
        cmd.args(["show", "all", "dump"]);
        configure_cmd(&mut cmd);
        match cmd.output() {
            Ok(out) if out.status.success() => {
                let text = String::from_utf8_lossy(&out.stdout);
                parse_wg_dump(&text)
            }
            _ => Vec::new(),
        }
    } else {
        Vec::new()
    };

    let configs = discover_configs(config_dir);

    #[cfg(windows)]
    let running_services: BTreeSet<String> = {
        let active_names: BTreeSet<&str> = active_ifaces.iter().map(|i| i.name.as_str()).collect();
        configs
            .iter()
            .filter(|(name, _)| !active_names.contains(name.as_str()))
            .filter(|(name, _)| query_windows_service_running(name))
            .map(|(name, _)| name.clone())
            .collect()
    };
    #[cfg(not(windows))]
    let running_services: BTreeSet<String> = BTreeSet::new();

    let tunnels = merge_tunnels(&active_ifaces, &configs, &running_services, now_epoch);
    WgStatus { tunnels }
}

pub fn connect(
    tools: &WgTools,
    tunnel_name: &str,
    config_path: Option<&Path>,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        // Try starting an already-installed WireGuard tunnel service first.
        let svc = format!("WireGuardTunnel${tunnel_name}");
        let mut sc = Command::new("sc.exe");
        sc.args(["start", &svc]);
        configure_cmd(&mut sc);
        if let Ok(out) = sc.output()
            && out.status.success()
        {
            return Ok(());
        }
        if let (Some(wg_exe), Some(cfg)) = (&tools.wireguard_exe, config_path) {
            let mut cmd = Command::new(wg_exe);
            cmd.arg("/installtunnelservice").arg(cfg);
            configure_cmd(&mut cmd);
            let out = cmd
                .output()
                .map_err(|e| format!("wireguard.exe failed: {e}"))?;
            if out.status.success() {
                return Ok(());
            }
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("wireguard start failed: {}", err.trim()));
        }
        Err(
            "Unable to start WireGuard tunnel service (check permissions or config path)"
                .to_string(),
        )
    }

    #[cfg(not(windows))]
    {
        let wg_quick = tools
            .wg_quick
            .as_ref()
            .ok_or_else(|| "wg-quick not found".to_string())?;
        let mut cmd = Command::new(wg_quick);
        cmd.arg("up");
        if let Some(cfg) = config_path {
            cmd.arg(cfg);
        } else {
            cmd.arg(tunnel_name);
        }
        configure_cmd(&mut cmd);
        let out = cmd
            .output()
            .map_err(|e| format!("wg-quick up failed: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            let err = String::from_utf8_lossy(&out.stderr);
            Err(format!("wg-quick up: {}", err.trim()))
        }
    }
}

pub fn disconnect(
    tools: &WgTools,
    tunnel_name: &str,
    config_path: Option<&Path>,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        let svc = format!("WireGuardTunnel${tunnel_name}");
        let mut sc = Command::new("sc.exe");
        sc.args(["stop", &svc]);
        configure_cmd(&mut sc);
        if let Ok(out) = sc.output()
            && out.status.success()
        {
            return Ok(());
        }
        if let Some(wg_exe) = &tools.wireguard_exe {
            let mut cmd = Command::new(wg_exe);
            cmd.args(["/uninstalltunnelservice", tunnel_name]);
            configure_cmd(&mut cmd);
            let out = cmd
                .output()
                .map_err(|e| format!("wireguard.exe failed: {e}"))?;
            if out.status.success() {
                return Ok(());
            }
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("wireguard stop failed: {}", err.trim()));
        }
        let _ = config_path;
        Err("Unable to stop WireGuard tunnel service".to_string())
    }

    #[cfg(not(windows))]
    {
        let wg_quick = tools
            .wg_quick
            .as_ref()
            .ok_or_else(|| "wg-quick not found".to_string())?;
        let mut cmd = Command::new(wg_quick);
        cmd.arg("down");
        if let Some(cfg) = config_path {
            cmd.arg(cfg);
        } else {
            cmd.arg(tunnel_name);
        }
        configure_cmd(&mut cmd);
        let out = cmd
            .output()
            .map_err(|e| format!("wg-quick down failed: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            let err = String::from_utf8_lossy(&out.stderr);
            Err(format!("wg-quick down: {}", err.trim()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wg_show_all_dump_with_multiple_tunnels_and_peers() {
        let dump = concat!(
            "wg0\tpriv0\tpub0\t51820\toff\n",
            "wg0\tpeerA\t(none)\t203.0.113.10:51820\t10.0.0.2/32\t1700000050\t1048576\t524288\t25\n",
            "wg0\tpeerB\t(none)\t203.0.113.11:51820\t10.0.0.3/32\t1700000090\t2048\t1024\t25\n",
            "office\tpriv1\tpub1\t51821\toff\n",
            "office\tpeerC\t(none)\t198.51.100.5:51820\t10.1.0.0/24\t1699999500\t500\t200\t0\n"
        );

        let ifaces = parse_wg_dump(dump);
        assert_eq!(ifaces.len(), 2);

        let office = &ifaces[0];
        assert_eq!(office.name, "office");
        assert_eq!(office.listen_port, 51821);
        assert_eq!(office.peers.len(), 1);
        assert_eq!(office.rx_bytes, 500);
        assert_eq!(office.tx_bytes, 200);
        assert_eq!(office.latest_handshake, 1_699_999_500);

        let wg0 = &ifaces[1];
        assert_eq!(wg0.name, "wg0");
        assert_eq!(wg0.peers.len(), 2);
        assert_eq!(wg0.rx_bytes, 1_048_576 + 2048);
        assert_eq!(wg0.tx_bytes, 524_288 + 1024);
        assert_eq!(wg0.latest_handshake, 1_700_000_090);

        // Fresh vs stale handshake detection at now = 1700000100
        let merged = merge_tunnels(
            &ifaces,
            &[(
                "backup".to_string(),
                PathBuf::from("/etc/wireguard/backup.conf"),
            )],
            &BTreeSet::new(),
            1_700_000_100,
        );
        assert_eq!(merged.len(), 3);
        let backup = merged.iter().find(|t| t.name == "backup").unwrap();
        assert!(!backup.active);

        let wg0_t = merged.iter().find(|t| t.name == "wg0").unwrap();
        assert!(wg0_t.active);
        assert_eq!(wg0_t.handshake_age_s, Some(10));
        assert!(!wg0_t.handshake_stale);

        let office_t = merged.iter().find(|t| t.name == "office").unwrap();
        assert!(office_t.active);
        assert_eq!(office_t.handshake_age_s, Some(600));
        assert!(office_t.handshake_stale);
    }

    #[test]
    fn extracts_tunnel_names_from_conf_and_dpapi() {
        assert_eq!(tunnel_name_from_filename("home.conf"), Some("home".into()));
        assert_eq!(
            tunnel_name_from_filename("work-eu.conf.dpapi"),
            Some("work-eu".into())
        );
        assert_eq!(tunnel_name_from_filename("notes.txt"), None);
        assert_eq!(tunnel_name_from_filename(".conf"), None);
    }
}
