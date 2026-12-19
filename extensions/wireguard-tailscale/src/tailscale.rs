//! Tailscale CLI backend: status JSON parsing, exit node selection, connect/disconnect.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::json::Json;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TailscaleState {
    Running,
    Stopped,
    Starting,
    NeedsLogin,
    Other(String),
}

impl TailscaleState {
    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Running)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitNode {
    pub id: String,
    pub label: String,
    pub online: bool,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleStatus {
    pub state: TailscaleState,
    pub tailnet: String,
    pub self_name: String,
    pub self_ip: String,
    pub active_exit_node: Option<String>,
    pub exit_nodes: Vec<ExitNode>,
    pub peers_online: usize,
    pub peers_total: usize,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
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

/// Locate the `tailscale` CLI binary on PATH or standard install locations.
pub fn find_cli() -> Option<PathBuf> {
    if let Some(p) = find_in_path(if cfg!(windows) {
        "tailscale.exe"
    } else {
        "tailscale"
    }) {
        return Some(p);
    }

    #[cfg(windows)]
    let candidates = [
        r"C:Program FilesTailscale	ailscale.exe",
        r"C:Program Files (x86)Tailscale	ailscale.exe",
    ];
    #[cfg(not(windows))]
    let candidates = [
        "/usr/bin/tailscale",
        "/usr/local/bin/tailscale",
        "/opt/homebrew/bin/tailscale",
    ];

    candidates.iter().map(PathBuf::from).find(|p| p.is_file())
}

pub(crate) fn find_in_path(exe: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Parse the output of `tailscale status --json`.
pub fn parse_status_json(raw: &str) -> Result<TailscaleStatus, String> {
    let root = Json::parse(raw)?;
    let state_str = root
        .get("BackendState")
        .and_then(Json::as_str)
        .unwrap_or("Unknown");
    let state = match state_str {
        "Running" => TailscaleState::Running,
        "Stopped" => TailscaleState::Stopped,
        "Starting" => TailscaleState::Starting,
        "NeedsLogin" | "NeedsMachineAuth" => TailscaleState::NeedsLogin,
        other => TailscaleState::Other(other.to_string()),
    };

    let tailnet = root
        .get("CurrentTailnet")
        .and_then(|t| t.get("Name"))
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| root.get("MagicDNSSuffix").and_then(Json::as_str))
        .unwrap_or("")
        .to_string();

    let self_obj = root.get("Self");
    let self_name = self_obj
        .and_then(|s| s.get("HostName"))
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            self_obj
                .and_then(|s| s.get("DNSName"))
                .and_then(Json::as_str)
                .map(|d| d.split('.').next().unwrap_or(d))
        })
        .unwrap_or("")
        .to_string();

    let self_ip = self_obj
        .and_then(|s| s.get("TailscaleIPs"))
        .and_then(Json::as_array)
        .and_then(|arr| arr.first())
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string();

    let exit_status_id = root
        .get("ExitNodeStatus")
        .and_then(|e| e.get("ID"))
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let mut peers_total = 0usize;
    let mut peers_online = 0usize;
    let mut rx_bytes = 0u64;
    let mut tx_bytes = 0u64;
    let mut exit_nodes = Vec::new();
    let mut active_exit_node = exit_status_id.clone();

    if let Some(peers) = root.get("Peer").and_then(Json::as_object) {
        for peer in peers.values() {
            peers_total += 1;
            let online = peer.get("Online").and_then(Json::as_bool).unwrap_or(false);
            if online {
                peers_online += 1;
            }
            rx_bytes =
                rx_bytes.saturating_add(peer.get("RxBytes").and_then(Json::as_u64).unwrap_or(0));
            tx_bytes =
                tx_bytes.saturating_add(peer.get("TxBytes").and_then(Json::as_u64).unwrap_or(0));

            let is_exit_opt = peer
                .get("ExitNodeOption")
                .and_then(Json::as_bool)
                .unwrap_or(false);
            let is_active_exit = peer
                .get("ExitNode")
                .and_then(Json::as_bool)
                .unwrap_or(false);

            if is_exit_opt || is_active_exit {
                let id = peer
                    .get("ID")
                    .and_then(Json::as_str)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        peer.get("TailscaleIPs")
                            .and_then(Json::as_array)
                            .and_then(|a| a.first())
                            .and_then(Json::as_str)
                    })
                    .unwrap_or("")
                    .to_string();
                let label = peer
                    .get("HostName")
                    .and_then(Json::as_str)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        peer.get("DNSName")
                            .and_then(Json::as_str)
                            .map(|d| d.split('.').next().unwrap_or(d))
                    })
                    .unwrap_or(&id)
                    .to_string();
                if !id.is_empty() {
                    let active = is_active_exit || exit_status_id.as_deref() == Some(id.as_str());
                    if active {
                        active_exit_node = Some(id.clone());
                    }
                    exit_nodes.push(ExitNode {
                        id,
                        label,
                        online,
                        active,
                    });
                }
            }
        }
    }

    if rx_bytes == 0 && tx_bytes == 0 {
        rx_bytes = self_obj
            .and_then(|s| s.get("RxBytes"))
            .and_then(Json::as_u64)
            .unwrap_or(0);
        tx_bytes = self_obj
            .and_then(|s| s.get("TxBytes"))
            .and_then(Json::as_u64)
            .unwrap_or(0);
    }

    exit_nodes.sort_by(|a, b| a.label.cmp(&b.label).then_with(|| a.id.cmp(&b.id)));

    Ok(TailscaleStatus {
        state,
        tailnet,
        self_name,
        self_ip,
        active_exit_node,
        exit_nodes,
        peers_online,
        peers_total,
        rx_bytes,
        tx_bytes,
    })
}

/// Poll live status via `tailscale status --json`.
pub fn poll(cli: &Path) -> Result<TailscaleStatus, String> {
    let mut cmd = Command::new(cli);
    cmd.args(["status", "--json"]);
    configure_cmd(&mut cmd);
    let out = cmd
        .output()
        .map_err(|e| format!("tailscale status failed: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    if stdout.trim().is_empty() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("tailscale status empty: {}", stderr.trim()));
    }
    #[allow(unused_mut)]
    let mut status = parse_status_json(&stdout)?;

    // Linux fallback: read tailscale0 sysfs counters if JSON counters are zero.
    #[cfg(target_os = "linux")]
    if status.state.is_connected() && status.rx_bytes == 0 && status.tx_bytes == 0 {
        if let Some((rx, tx)) = read_linux_iface_bytes("tailscale0") {
            status.rx_bytes = rx;
            status.tx_bytes = tx;
        }
    }

    Ok(status)
}

#[cfg(target_os = "linux")]
fn read_linux_iface_bytes(iface: &str) -> Option<(u64, u64)> {
    let rx = std::fs::read_to_string(format!("/sys/class/net/{iface}/statistics/rx_bytes"))
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    let tx = std::fs::read_to_string(format!("/sys/class/net/{iface}/statistics/tx_bytes"))
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    Some((rx, tx))
}

pub fn connect(cli: &Path) -> Result<(), String> {
    let mut cmd = Command::new(cli);
    cmd.arg("up");
    configure_cmd(&mut cmd);
    let out = cmd
        .output()
        .map_err(|e| format!("tailscale up failed: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!("tailscale up: {}", err.trim()))
    }
}

pub fn disconnect(cli: &Path) -> Result<(), String> {
    let mut cmd = Command::new(cli);
    cmd.arg("down");
    configure_cmd(&mut cmd);
    let out = cmd
        .output()
        .map_err(|e| format!("tailscale down failed: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!("tailscale down: {}", err.trim()))
    }
}

pub fn set_exit_node(cli: &Path, node_id: &str) -> Result<(), String> {
    let mut cmd = Command::new(cli);
    let arg = if node_id.is_empty() || node_id == "none" {
        "--exit-node=".to_string()
    } else {
        format!("--exit-node={node_id}")
    };
    cmd.args(["set", &arg]);
    configure_cmd(&mut cmd);
    let out = cmd
        .output()
        .map_err(|e| format!("tailscale set exit-node failed: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!("tailscale set: {}", err.trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_connected_status_with_exit_nodes() {
        let sample = r#"{
            "BackendState": "Running",
            "CurrentTailnet": { "Name": "acme.ts.net" },
            "Self": {
                "HostName": "workstation",
                "DNSName": "workstation.acme.ts.net.",
                "TailscaleIPs": ["100.64.0.10"],
                "Online": true
            },
            "ExitNodeStatus": {
                "ID": "node-fra",
                "Online": true
            },
            "Peer": {
                "key1": {
                    "ID": "node-fra",
                    "HostName": "eu-fra-1",
                    "Online": true,
                    "ExitNodeOption": true,
                    "ExitNode": true,
                    "RxBytes": 12000,
                    "TxBytes": 4500
                },
                "key2": {
                    "ID": "node-nyc",
                    "HostName": "us-nyc-1",
                    "Online": true,
                    "ExitNodeOption": true,
                    "ExitNode": false,
                    "RxBytes": 3000,
                    "TxBytes": 1500
                },
                "key3": {
                    "ID": "node-nas",
                    "HostName": "home-nas",
                    "Online": false,
                    "ExitNodeOption": false,
                    "RxBytes": 0,
                    "TxBytes": 0
                }
            }
        }"#;

        let st = parse_status_json(sample).unwrap();
        assert_eq!(st.state, TailscaleState::Running);
        assert_eq!(st.tailnet, "acme.ts.net");
        assert_eq!(st.self_name, "workstation");
        assert_eq!(st.self_ip, "100.64.0.10");
        assert_eq!(st.peers_total, 3);
        assert_eq!(st.peers_online, 2);
        assert_eq!(st.rx_bytes, 15000);
        assert_eq!(st.tx_bytes, 6000);
        assert_eq!(st.active_exit_node.as_deref(), Some("node-fra"));
        assert_eq!(st.exit_nodes.len(), 2);
        assert_eq!(st.exit_nodes[0].label, "eu-fra-1");
        assert!(st.exit_nodes[0].active);
        assert_eq!(st.exit_nodes[1].label, "us-nyc-1");
        assert!(!st.exit_nodes[1].active);
    }

    #[test]
    fn parses_disconnected_and_needs_login_states() {
        let stopped = r#"{
            "BackendState": "Stopped",
            "Self": { "HostName": "laptop" },
            "Peer": null
        }"#;
        let st = parse_status_json(stopped).unwrap();
        assert_eq!(st.state, TailscaleState::Stopped);
        assert!(!st.state.is_connected());
        assert_eq!(st.peers_total, 0);
        assert!(st.exit_nodes.is_empty());

        let login = r#"{ "BackendState": "NeedsLogin", "Self": {} }"#;
        let st2 = parse_status_json(login).unwrap();
        assert_eq!(st2.state, TailscaleState::NeedsLogin);
    }
}
