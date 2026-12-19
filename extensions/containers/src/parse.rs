//! Parsers for Docker and Podman CLI output (`ps -a` and `stats --no-stream`).

use std::cmp::Ordering;

/// Supported container runtimes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeKind {
    Docker,
    Podman,
}

impl RuntimeKind {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Docker => "Docker",
            Self::Podman => "Podman",
        }
    }

    pub fn cli_name(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }
}

/// User preference for which container runtime to query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimePref {
    Auto,
    Docker,
    Podman,
}

impl RuntimePref {
    pub fn from_setting(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "docker" => Self::Docker,
            "podman" => Self::Podman,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }
}

/// Lifecycle state of a container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerState {
    Running,
    Restarting,
    Paused,
    Exited,
    Created,
    Dead,
    Unknown,
}

impl ContainerState {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Running | Self::Restarting | Self::Paused)
    }

    pub fn is_stopped(self) -> bool {
        matches!(self, Self::Exited | Self::Created | Self::Dead)
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Running => "up",
            Self::Restarting => "restarting",
            Self::Paused => "paused",
            Self::Exited => "exited",
            Self::Created => "created",
            Self::Dead => "dead",
            Self::Unknown => "unknown",
        }
    }

    fn sort_rank(self) -> u8 {
        match self {
            Self::Running => 0,
            Self::Restarting => 1,
            Self::Paused => 2,
            Self::Created => 3,
            Self::Exited => 4,
            Self::Dead => 5,
            Self::Unknown => 6,
        }
    }
}

/// Health check status reported in the container status string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthState {
    None,
    Healthy,
    Unhealthy,
    Starting,
}

/// Live resource usage snapshot for a running container.
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerStats {
    pub name: String,
    pub cpu_pct: f64,
    pub mem_pct: f64,
    pub mem_usage: String,
}

/// Combined metadata and optional live stats for a container.
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerInfo {
    pub id: String,
    pub name: String,
    pub state: ContainerState,
    pub status: String,
    pub health: HealthState,
    pub stats: Option<ContainerStats>,
}

impl ContainerInfo {
    /// Short human-readable memory usage prefix (e.g. `256MiB` from `256MiB / 8GiB`).
    pub fn mem_used_short(&self) -> Option<&str> {
        let stats = self.stats.as_ref()?;
        let used = stats.mem_usage.split('/').next()?.trim();
        if used.is_empty() || used == "--" || used.eq_ignore_ascii_case("n/a") {
            None
        } else {
            Some(used)
        }
    }
}

/// Sanitize text to strict printable ASCII with no tabs or newlines.
pub fn sanitize_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for ch in s.chars() {
        let mapped = match ch {
            '\t' | '\r' | '\n' => ' ',
            c if c.is_ascii() && !c.is_ascii_control() => c,
            '\u{2013}' | '\u{2014}' => '-',
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{201c}' | '\u{201d}' => '"',
            '\u{00a0}' => ' ',
            _ => continue,
        };
        if mapped == ' ' {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(mapped);
            prev_space = false;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Sanitize a value/label used inside a `select` option (`value=Label|...`).
pub fn sanitize_option_part(s: &str) -> String {
    sanitize_ascii(s)
        .chars()
        .map(|c| match c {
            '|' | '=' => '-',
            other => other,
        })
        .collect()
}

fn parse_state(state_raw: &str, status_raw: &str) -> ContainerState {
    match state_raw.trim().to_ascii_lowercase().as_str() {
        "running" | "up" => ContainerState::Running,
        "restarting" => ContainerState::Restarting,
        "paused" => ContainerState::Paused,
        "exited" | "stopped" | "stopping" => ContainerState::Exited,
        "created" | "configured" | "initialized" => ContainerState::Created,
        "dead" | "removing" => ContainerState::Dead,
        _ => {
            let st = status_raw.trim().to_ascii_lowercase();
            if st.starts_with("up") {
                if st.contains("(paused)") {
                    ContainerState::Paused
                } else {
                    ContainerState::Running
                }
            } else if st.starts_with("restarting") {
                ContainerState::Restarting
            } else if st.starts_with("exited") || st.starts_with("stopped") {
                ContainerState::Exited
            } else if st.starts_with("created") {
                ContainerState::Created
            } else if st.starts_with("dead") {
                ContainerState::Dead
            } else {
                ContainerState::Unknown
            }
        }
    }
}

fn parse_health(status_raw: &str) -> HealthState {
    let lower = status_raw.to_ascii_lowercase();
    if lower.contains("(unhealthy)") || lower.contains("health: unhealthy") {
        HealthState::Unhealthy
    } else if lower.contains("(healthy)") || lower.contains("health: healthy") {
        HealthState::Healthy
    } else if lower.contains("(health: starting)") || lower.contains("(starting)") {
        HealthState::Starting
    } else {
        HealthState::None
    }
}

/// Parse output of:
/// `<cli> ps -a --format "{{.ID}}\t{{.Names}}\t{{.State}}\t{{.Status}}"`
pub fn parse_ps(output: &str) -> Vec<ContainerInfo> {
    let mut list = Vec::new();
    for raw_line in output.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let mut cols = line.split('\t');
        let id_raw = cols.next().unwrap_or("").trim();
        let name_raw = cols.next().unwrap_or("").trim();
        let state_raw = cols.next().unwrap_or("").trim();
        let status_raw = cols.next().unwrap_or("").trim();

        let id = sanitize_ascii(id_raw);
        let name_trimmed = name_raw.trim_start_matches('/');
        let name = sanitize_ascii(if name_trimmed.is_empty() {
            &id
        } else {
            name_trimmed
        });
        if id.is_empty() && name.is_empty() {
            continue;
        }

        let state = parse_state(state_raw, status_raw);
        let health = parse_health(status_raw);
        let status = sanitize_ascii(if status_raw.is_empty() {
            state.short_label()
        } else {
            status_raw
        });

        list.push(ContainerInfo {
            id: if id.is_empty() { name.clone() } else { id },
            name,
            state,
            status,
            health,
            stats: None,
        });
    }

    list.sort_by(|a, b| {
        a.state
            .sort_rank()
            .cmp(&b.state.sort_rank())
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| Ordering::Equal)
    });
    list
}

/// Parse a percentage string such as `"12.45%"`, `"0.00%"`, `"--"`, or `"N/A"`.
pub fn parse_pct(raw: &str) -> f64 {
    let trimmed = raw.trim().trim_end_matches('%').trim();
    if trimmed.is_empty()
        || trimmed == "--"
        || trimmed.eq_ignore_ascii_case("n/a")
        || trimmed.eq_ignore_ascii_case("nan")
    {
        return 0.0;
    }
    match trimmed.parse::<f64>() {
        Ok(v) if v.is_finite() && v >= 0.0 => v,
        _ => 0.0,
    }
}

/// Parse output of:
/// `<cli> stats --no-stream --format "{{.Name}}\t{{.CPUPerc}}\t{{.MemPerc}}\t{{.MemUsage}}"`
pub fn parse_stats(output: &str) -> Vec<ContainerStats> {
    let mut list = Vec::new();
    for raw_line in output.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let mut cols = line.split('\t');
        let name_raw = cols.next().unwrap_or("").trim().trim_start_matches('/');
        let cpu_raw = cols.next().unwrap_or("");
        let mem_pct_raw = cols.next().unwrap_or("");
        let mem_usage_raw = cols.next().unwrap_or("");

        let name = sanitize_ascii(name_raw);
        if name.is_empty() {
            continue;
        }

        let cpu_pct = parse_pct(cpu_raw);
        let mem_pct = parse_pct(mem_pct_raw);
        let mem_usage = sanitize_ascii(mem_usage_raw);

        list.push(ContainerStats {
            name,
            cpu_pct,
            mem_pct,
            mem_usage,
        });
    }
    list
}

/// Merge parsed `stats --no-stream` entries into the matching `ContainerInfo` items.
pub fn merge_stats(containers: &mut [ContainerInfo], stats: Vec<ContainerStats>) {
    for stat in stats {
        if let Some(c) = containers
            .iter_mut()
            .find(|c| c.name == stat.name || c.id == stat.name || c.id.starts_with(&stat.name))
        {
            c.stats = Some(stat);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ps_running_exited_restarting_unhealthy() {
        let sample = concat!(
            "a1b2c3d4e5f6\t/nginx-proxy\trunning\tUp 3 hours (healthy)\n",
            "b2c3d4e5f6a1\tredis-cache\texited\tExited (0) 10 minutes ago\n",
            "c3d4e5f6a1b2\tapi-worker\trestarting\tRestarting (1) 5 seconds ago\n",
            "d4e5f6a1b2c3\tdb-primary\trunning\tUp 2 days (unhealthy)\r\n",
            "e5f6a1b2c3d4\tpaused-job\tpaused\tUp 1 hour (Paused)\n",
        );
        let items = parse_ps(sample);
        assert_eq!(items.len(), 5);

        // Running containers sorted alphabetically first
        assert_eq!(items[0].name, "db-primary");
        assert_eq!(items[0].state, ContainerState::Running);
        assert_eq!(items[0].health, HealthState::Unhealthy);

        assert_eq!(items[1].name, "nginx-proxy");
        assert_eq!(items[1].state, ContainerState::Running);
        assert_eq!(items[1].health, HealthState::Healthy);

        assert_eq!(items[2].name, "api-worker");
        assert_eq!(items[2].state, ContainerState::Restarting);
        assert_eq!(items[2].health, HealthState::None);

        assert_eq!(items[3].name, "paused-job");
        assert_eq!(items[3].state, ContainerState::Paused);

        assert_eq!(items[4].name, "redis-cache");
        assert_eq!(items[4].state, ContainerState::Exited);
    }

    #[test]
    fn parses_ps_podman_status_fallback() {
        let sample = "112233445566\tpostgres\t\tUp 4 minutes (health: starting)\n";
        let items = parse_ps(sample);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].state, ContainerState::Running);
        assert_eq!(items[0].health, HealthState::Starting);
    }

    #[test]
    fn parses_stats_and_edge_cases() {
        let sample = concat!(
            "nginx-proxy\t12.45%\t3.20%\t256MiB / 8GiB\n",
            "db-primary\t142.8%\t48.10%\t3.85GiB / 8GiB\r\n",
            "idle-box\t--\tN/A\t-- / --\n",
            "nan-box\tNaN%\t-1.0%\t0B / 0B\n",
        );
        let stats = parse_stats(sample);
        assert_eq!(stats.len(), 4);

        assert_eq!(stats[0].name, "nginx-proxy");
        assert!((stats[0].cpu_pct - 12.45).abs() < 1e-6);
        assert!((stats[0].mem_pct - 3.20).abs() < 1e-6);
        assert_eq!(stats[0].mem_usage, "256MiB / 8GiB");

        assert!((stats[1].cpu_pct - 142.8).abs() < 1e-6);
        assert!((stats[1].mem_pct - 48.10).abs() < 1e-6);

        assert_eq!(stats[2].cpu_pct, 0.0);
        assert_eq!(stats[2].mem_pct, 0.0);

        assert_eq!(stats[3].cpu_pct, 0.0);
        assert_eq!(stats[3].mem_pct, 0.0);
    }

    #[test]
    fn merges_stats_into_containers() {
        let mut containers = parse_ps("abc123\tweb\trunning\tUp 1h\n");
        let stats = parse_stats("web\t5.50%\t1.25%\t100MiB / 8GiB\n");
        merge_stats(&mut containers, stats);
        let st = containers[0].stats.as_ref().expect("merged stats");
        assert!((st.cpu_pct - 5.5).abs() < 1e-6);
        assert_eq!(containers[0].mem_used_short(), Some("100MiB"));
    }

    #[test]
    fn sanitizes_non_ascii_and_delimiters() {
        assert_eq!(sanitize_ascii("web\tapp\n—v1"), "web app -v1");
        assert_eq!(sanitize_option_part("a|b=c"), "a-b-c");
    }
}
