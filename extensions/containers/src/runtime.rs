//! Docker and Podman CLI discovery, polling, and container lifecycle actions.

use std::env;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::parse::{
    ContainerInfo, RuntimeKind, RuntimePref, merge_stats, parse_ps, parse_stats, sanitize_ascii,
};

const PS_FORMAT: &str = "{{.ID}}\t{{.Names}}\t{{.State}}\t{{.Status}}";
const STATS_FORMAT: &str = "{{.Name}}\t{{.CPUPerc}}\t{{.MemPerc}}\t{{.MemUsage}}";

/// A discovered container runtime CLI binary.
#[derive(Debug, Clone)]
pub struct DetectedRuntime {
    pub kind: RuntimeKind,
    pub path: PathBuf,
}

/// Container lifecycle action invoked from a tile button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerAction {
    Start,
    Stop,
    Restart,
}

impl ContainerAction {
    pub fn subcommand(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
        }
    }

    pub fn past_tense(self) -> &'static str {
        match self {
            Self::Start => "Started",
            Self::Stop => "Stopped",
            Self::Restart => "Restarted",
        }
    }
}

/// Outcome of polling container state.
#[derive(Debug, Clone)]
pub enum PollOutcome {
    Ok {
        runtime: RuntimeKind,
        containers: Vec<ContainerInfo>,
    },
    DaemonStopped {
        runtime: RuntimeKind,
        detail: String,
    },
    NotInstalled,
}

fn configure_cmd(cmd: &mut Command) {
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

fn find_in_path(exe_name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(exe_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_runtime_cli(kind: RuntimeKind) -> Option<PathBuf> {
    #[cfg(windows)]
    let exe = match kind {
        RuntimeKind::Docker => "docker.exe",
        RuntimeKind::Podman => "podman.exe",
    };
    #[cfg(not(windows))]
    let exe = kind.cli_name();

    if let Some(p) = find_in_path(exe) {
        return Some(p);
    }

    #[cfg(windows)]
    {
        let mut fallbacks: Vec<PathBuf> = match kind {
            RuntimeKind::Docker => vec![
                PathBuf::from(r"C:\Program Files\Docker\Docker\resources\bin\docker.exe"),
                PathBuf::from(r"C:\ProgramData\DockerDesktop\version-bin\docker.exe"),
            ],
            RuntimeKind::Podman => {
                vec![PathBuf::from(r"C:\Program Files\RedHat\Podman\podman.exe")]
            }
        };
        if let Ok(local) = env::var("LOCALAPPDATA") {
            match kind {
                RuntimeKind::Docker => {
                    fallbacks.push(
                        PathBuf::from(&local)
                            .join(r"Programs\Docker\Docker\resources\bin\docker.exe"),
                    );
                }
                RuntimeKind::Podman => {
                    fallbacks.push(PathBuf::from(&local).join(r"Programs\Podman\podman.exe"));
                }
            }
        }
        for p in fallbacks {
            if p.is_file() {
                return Some(p);
            }
        }
    }

    #[cfg(not(windows))]
    {
        let fallbacks = [
            std::path::Path::new("/usr/bin").join(exe),
            std::path::Path::new("/usr/local/bin").join(exe),
            std::path::Path::new("/opt/homebrew/bin").join(exe),
        ];
        for p in fallbacks {
            if p.is_file() {
                return Some(p);
            }
        }
    }

    None
}

/// Discover available container runtime CLIs according to user preference.
pub fn discover_runtimes(pref: RuntimePref) -> Vec<DetectedRuntime> {
    let order: &[RuntimeKind] = match pref {
        RuntimePref::Auto => &[RuntimeKind::Docker, RuntimeKind::Podman],
        RuntimePref::Docker => &[RuntimeKind::Docker],
        RuntimePref::Podman => &[RuntimeKind::Podman],
    };

    let mut found = Vec::new();
    for &kind in order {
        if let Some(path) = find_runtime_cli(kind) {
            found.push(DetectedRuntime { kind, path });
        }
    }
    found
}

fn short_stderr(bytes: &[u8]) -> String {
    let raw = String::from_utf8_lossy(bytes);
    let first_line = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("daemon unavailable");
    let clean = sanitize_ascii(first_line);
    if clean.len() > 80 {
        format!("{}...", &clean[..77])
    } else {
        clean
    }
}

fn poll_one(rt: &DetectedRuntime) -> Result<Vec<ContainerInfo>, String> {
    let mut ps = Command::new(&rt.path);
    ps.args(["ps", "-a", "--format", PS_FORMAT]);
    configure_cmd(&mut ps);
    let ps_out = ps
        .output()
        .map_err(|e| format!("failed to run {}: {e}", rt.kind.cli_name()))?;
    if !ps_out.status.success() {
        return Err(short_stderr(&ps_out.stderr));
    }

    let ps_text = String::from_utf8_lossy(&ps_out.stdout);
    let mut containers = parse_ps(&ps_text);

    // Only invoke `stats --no-stream` when at least one container is active.
    if containers.iter().any(|c| c.state.is_active()) {
        let mut st = Command::new(&rt.path);
        st.args(["stats", "--no-stream", "--format", STATS_FORMAT]);
        configure_cmd(&mut st);
        if let Ok(st_out) = st.output()
            && st_out.status.success()
        {
            let st_text = String::from_utf8_lossy(&st_out.stdout);
            let stats = parse_stats(&st_text);
            merge_stats(&mut containers, stats);
        }
    }

    Ok(containers)
}

/// Poll the preferred runtime(s). In `Auto` mode, falls back to the second runtime if the first
/// daemon is stopped.
pub fn poll(runtimes: &[DetectedRuntime]) -> (PollOutcome, Option<DetectedRuntime>) {
    if runtimes.is_empty() {
        return (PollOutcome::NotInstalled, None);
    }

    let mut first_stopped: Option<(DetectedRuntime, String)> = None;
    for rt in runtimes {
        match poll_one(rt) {
            Ok(containers) => {
                return (
                    PollOutcome::Ok {
                        runtime: rt.kind,
                        containers,
                    },
                    Some(rt.clone()),
                );
            }
            Err(detail) => {
                if first_stopped.is_none() {
                    first_stopped = Some((rt.clone(), detail));
                }
            }
        }
    }

    if let Some((rt, detail)) = first_stopped {
        let kind = rt.kind;
        (
            PollOutcome::DaemonStopped {
                runtime: kind,
                detail,
            },
            Some(rt),
        )
    } else {
        (PollOutcome::NotInstalled, None)
    }
}

/// Execute `start`, `stop`, or `restart` on a container.
pub fn run_action(
    rt: &DetectedRuntime,
    action: ContainerAction,
    container_id: &str,
    container_name: &str,
) -> Result<String, String> {
    let mut cmd = Command::new(&rt.path);
    cmd.args([action.subcommand(), container_id]);
    configure_cmd(&mut cmd);
    let out = cmd
        .output()
        .map_err(|e| format!("{} {} failed: {e}", rt.kind.cli_name(), action.subcommand()))?;
    if out.status.success() {
        Ok(format!(
            "{} {}",
            action.past_tense(),
            sanitize_ascii(container_name)
        ))
    } else {
        Err(format!(
            "{} {} failed: {}",
            action.subcommand(),
            sanitize_ascii(container_name),
            short_stderr(&out.stderr)
        ))
    }
}
