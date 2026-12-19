//! Alert tracking and Extension Protocol v2/v1 frame rendering for Containers.

use std::collections::{HashMap, HashSet};

use crate::parse::{
    ContainerInfo, ContainerState, HealthState, RuntimeKind, sanitize_ascii, sanitize_option_part,
};
use crate::runtime::PollOutcome;

/// Alert emission update (outside `begin` ... `end`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlertUpdate {
    Warn { title: String, message: String },
    Clear,
}

#[derive(Debug, Clone, Copy, Default)]
struct PrevState {
    was_running: bool,
}

/// Tracks container health and unexpected exits, suppressing alerts for manually stopped containers.
#[derive(Debug, Default)]
pub struct AlertTracker {
    prev: HashMap<String, PrevState>,
    manual_stops: HashSet<String>,
    unexpected_exits: HashMap<String, String>,
    active_alert: Option<(String, String)>,
}

impl AlertTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record that the user manually initiated Stop or Restart on a container so an expected exit
    /// does not raise an alert.
    pub fn mark_manual_stop(&mut self, container_id: &str) {
        self.manual_stops.insert(container_id.to_string());
        self.unexpected_exits.remove(container_id);
    }

    /// Clear manual-stop tracking when the user manually starts a container.
    pub fn mark_manual_start(&mut self, container_id: &str) {
        self.manual_stops.remove(container_id);
        self.unexpected_exits.remove(container_id);
    }

    /// Reset transient alert state (e.g. when switching runtime or daemon stops).
    pub fn reset(&mut self) -> Option<AlertUpdate> {
        self.prev.clear();
        self.manual_stops.clear();
        self.unexpected_exits.clear();
        if self.active_alert.take().is_some() {
            Some(AlertUpdate::Clear)
        } else {
            None
        }
    }

    /// Evaluate the latest container list and return an `AlertUpdate` if the alert state changed.
    pub fn evaluate(&mut self, containers: &[ContainerInfo], enabled: bool) -> Option<AlertUpdate> {
        let mut current_ids: HashSet<&str> = HashSet::with_capacity(containers.len());
        let mut unhealthy_names: Vec<String> = Vec::new();
        let mut restarting_names: Vec<String> = Vec::new();

        for c in containers {
            current_ids.insert(c.id.as_str());
            let prev = self.prev.get(&c.id).copied().unwrap_or_default();

            if c.state == ContainerState::Running {
                // Container is running again; clear any prior manual-stop or unexpected-exit flag.
                self.manual_stops.remove(&c.id);
                self.unexpected_exits.remove(&c.id);
            } else if c.state.is_stopped() && prev.was_running && !self.manual_stops.contains(&c.id)
            {
                self.unexpected_exits.insert(c.id.clone(), c.name.clone());
            }

            if c.health == HealthState::Unhealthy {
                unhealthy_names.push(c.name.clone());
            } else if c.state == ContainerState::Restarting {
                restarting_names.push(c.name.clone());
            }

            self.prev.insert(
                c.id.clone(),
                PrevState {
                    was_running: c.state == ContainerState::Running,
                },
            );
        }

        // Prune containers that were removed.
        self.prev.retain(|id, _| current_ids.contains(id.as_str()));
        self.manual_stops
            .retain(|id| current_ids.contains(id.as_str()));
        self.unexpected_exits
            .retain(|id, _| current_ids.contains(id.as_str()));

        if !enabled {
            return if self.active_alert.take().is_some() {
                Some(AlertUpdate::Clear)
            } else {
                None
            };
        }

        let mut exited_names: Vec<String> = self.unexpected_exits.values().cloned().collect();
        exited_names.sort();
        unhealthy_names.sort();
        restarting_names.sort();

        let next_alert = if !unhealthy_names.is_empty() {
            let title = if unhealthy_names.len() == 1 {
                "Container unhealthy".to_string()
            } else {
                format!("{} containers unhealthy", unhealthy_names.len())
            };
            Some((title, join_names(&unhealthy_names)))
        } else if !exited_names.is_empty() {
            let title = if exited_names.len() == 1 {
                "Container exited".to_string()
            } else {
                format!("{} containers exited", exited_names.len())
            };
            Some((title, join_names(&exited_names)))
        } else if !restarting_names.is_empty() {
            let title = if restarting_names.len() == 1 {
                "Container restarting".to_string()
            } else {
                format!("{} containers restarting", restarting_names.len())
            };
            Some((title, join_names(&restarting_names)))
        } else {
            None
        };

        match next_alert {
            Some((title, message)) => {
                let candidate = (title.clone(), message.clone());
                if self.active_alert.as_ref() != Some(&candidate) {
                    self.active_alert = Some(candidate);
                    Some(AlertUpdate::Warn { title, message })
                } else {
                    None
                }
            }
            None => {
                if self.active_alert.take().is_some() {
                    Some(AlertUpdate::Clear)
                } else {
                    None
                }
            }
        }
    }

    pub fn has_active_alert(&self) -> bool {
        self.active_alert.is_some()
    }
}

fn join_names(names: &[String]) -> String {
    if names.len() <= 3 {
        names.join(", ")
    } else {
        format!("{}, {}, +{} more", names[0], names[1], names.len() - 2)
    }
}

fn pct_tone(pct: f64) -> &'static str {
    if pct >= 85.0 {
        "hot"
    } else if pct >= 60.0 {
        "warn"
    } else if pct > 0.0 {
        "ok"
    } else {
        "idle"
    }
}

fn pct_frac(pct: f64) -> f64 {
    if !pct.is_finite() || pct <= 0.0 {
        0.0
    } else {
        (pct / 100.0).clamp(0.0, 1.0)
    }
}

fn fmt_num(v: f64) -> String {
    if !v.is_finite() || v <= 0.0 {
        "0".to_string()
    } else if (v - v.round()).abs() < 0.05 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.1}")
    }
}

fn fmt_frac(v: f64) -> String {
    format!("{:.3}", v.clamp(0.0, 1.0))
}

/// Resolve the active container index from the saved `selected_id`.
pub fn resolve_selected_index(containers: &[ContainerInfo], selected_id: Option<&str>) -> usize {
    if let Some(sel) = selected_id
        && let Some(idx) = containers.iter().position(|c| c.id == sel || c.name == sel)
    {
        return idx;
    }
    0
}

/// Build the `val` exports and `begin` ... `end` tile view frames for the current poll outcome.
pub fn render_frames(
    proto_ver: u8,
    outcome: &PollOutcome,
    selected_id: Option<&str>,
    action_busy: bool,
    alert_active: bool,
) -> Vec<Vec<String>> {
    let mut frames: Vec<Vec<String>> = Vec::with_capacity(16);

    match outcome {
        PollOutcome::NotInstalled => {
            push_vals(&mut frames, 0, 0, 0.0, 0.0);
            frames.push(vec!["begin".into()]);
            frames.push(vec![
                "head".into(),
                "idle".into(),
                "Containers unavailable".into(),
            ]);
            frames.push(vec![
                "line".into(),
                "Docker or Podman CLI not found".into(),
                "".into(),
            ]);
            frames.push(vec!["end".into()]);
            frames
        }
        PollOutcome::DaemonStopped { runtime, detail } => {
            push_vals(&mut frames, 0, 0, 0.0, 0.0);
            frames.push(vec!["begin".into()]);
            frames.push(vec![
                "head".into(),
                "idle".into(),
                format!("{} daemon stopped", runtime.display_name()),
            ]);
            let subtitle = if detail.is_empty() {
                format!("Start {} to monitor containers", runtime.display_name())
            } else {
                sanitize_ascii(detail)
            };
            frames.push(vec!["line".into(), subtitle, "".into()]);
            frames.push(vec![
                "button".into(),
                "refresh".into(),
                "Retry".into(),
                if action_busy { "off" } else { "normal" }.into(),
            ]);
            frames.push(vec!["end".into()]);
            frames
        }
        PollOutcome::Ok {
            runtime,
            containers,
        } => {
            let total = containers.len();
            let running = containers
                .iter()
                .filter(|c| c.state == ContainerState::Running)
                .count();

            if containers.is_empty() {
                push_vals(&mut frames, 0, 0, 0.0, 0.0);
                frames.push(vec!["begin".into()]);
                frames.push(vec![
                    "head".into(),
                    "idle".into(),
                    format!("{} 0/0 running", runtime.display_name()),
                ]);
                frames.push(vec!["line".into(), "No containers found".into(), "".into()]);
                frames.push(vec![
                    "button".into(),
                    "refresh".into(),
                    "Refresh".into(),
                    if action_busy { "off" } else { "normal" }.into(),
                ]);
                frames.push(vec!["end".into()]);
                return frames;
            }

            let sel_idx = resolve_selected_index(containers, selected_id);
            let sel = &containers[sel_idx];

            // Determine CPU/Mem metrics to display and export:
            // Prefer selected container's live stats; if selected is stopped, fall back to the
            // highest-CPU running container for overview gauges.
            let (bar_prefix, display_container) = if sel.stats.is_some() {
                ("", sel)
            } else if let Some(top) = top_running_container(containers) {
                ("Top ", top)
            } else {
                ("", sel)
            };

            let (cpu_pct, mem_pct) = display_container
                .stats
                .as_ref()
                .map(|s| (s.cpu_pct, s.mem_pct))
                .unwrap_or((0.0, 0.0));

            push_vals(&mut frames, running, total, cpu_pct, mem_pct);

            let any_unhealthy_or_restarting = containers.iter().any(|c| {
                c.health == HealthState::Unhealthy || c.state == ContainerState::Restarting
            });
            let head_tone = if any_unhealthy_or_restarting || alert_active {
                "warn"
            } else if running > 0 {
                "ok"
            } else {
                "idle"
            };

            frames.push(vec!["begin".into()]);
            frames.push(vec![
                "head".into(),
                head_tone.into(),
                format!("{} {}/{} running", runtime.display_name(), running, total),
            ]);

            if proto_ver >= 2 {
                let opts = containers
                    .iter()
                    .map(|c| {
                        let key = sanitize_option_part(&c.id);
                        let label = format!(
                            "{} ({})",
                            sanitize_option_part(&c.name),
                            c.state.short_label()
                        );
                        format!("{key}={label}")
                    })
                    .collect::<Vec<_>>()
                    .join("|");
                frames.push(vec![
                    "select".into(),
                    "container".into(),
                    sel_idx.to_string(),
                    opts,
                ]);
            }

            let status_dim = truncate_ascii(&sel.status, 36);
            frames.push(vec!["line".into(), sel.name.clone(), status_dim]);

            let mem_val = match display_container.mem_used_short() {
                Some(used) => format!("{used} ({mem_pct:.1}%)"),
                None => format!("{mem_pct:.1}%"),
            };

            if proto_ver >= 2 {
                let cpu_label = if bar_prefix.is_empty() {
                    "CPU".to_string()
                } else {
                    format!(
                        "{bar_prefix}CPU ({})",
                        truncate_ascii(&display_container.name, 12)
                    )
                };
                let mem_label = if bar_prefix.is_empty() {
                    "Mem".to_string()
                } else {
                    format!("{bar_prefix}Mem")
                };

                frames.push(vec![
                    "bar".into(),
                    cpu_label,
                    fmt_frac(pct_frac(cpu_pct)),
                    format!("{cpu_pct:.1}%"),
                    pct_tone(cpu_pct).into(),
                ]);
                frames.push(vec![
                    "bar".into(),
                    mem_label,
                    fmt_frac(pct_frac(mem_pct)),
                    mem_val,
                    pct_tone(mem_pct).into(),
                ]);
            } else {
                frames.push(vec![
                    "row".into(),
                    "CPU".into(),
                    format!("{cpu_pct:.1}%"),
                    "".into(),
                ]);
                frames.push(vec!["row".into(), "Mem".into(), mem_val, "".into()]);
            }

            // Contextual Start / Stop + Restart buttons
            if sel.state.is_active() {
                frames.push(vec![
                    "button".into(),
                    "stop".into(),
                    "Stop".into(),
                    if action_busy { "off" } else { "danger" }.into(),
                ]);
            } else {
                frames.push(vec![
                    "button".into(),
                    "start".into(),
                    "Start".into(),
                    if action_busy { "off" } else { "primary" }.into(),
                ]);
            }
            frames.push(vec![
                "button".into(),
                "restart".into(),
                "Restart".into(),
                if action_busy { "off" } else { "normal" }.into(),
            ]);

            frames.push(vec!["end".into()]);
            frames
        }
    }
}

fn push_vals(
    frames: &mut Vec<Vec<String>>,
    running: usize,
    total: usize,
    cpu_pct: f64,
    mem_pct: f64,
) {
    frames.push(vec![
        "val".into(),
        "running".into(),
        "Running".into(),
        "".into(),
        running.to_string(),
    ]);
    frames.push(vec![
        "val".into(),
        "total".into(),
        "Total".into(),
        "".into(),
        total.to_string(),
    ]);
    frames.push(vec![
        "val".into(),
        "cpu_pct".into(),
        "CPU".into(),
        "pct".into(),
        fmt_num(cpu_pct),
    ]);
    frames.push(vec![
        "val".into(),
        "mem_pct".into(),
        "Memory".into(),
        "pct".into(),
        fmt_num(mem_pct),
    ]);
}

fn top_running_container(containers: &[ContainerInfo]) -> Option<&ContainerInfo> {
    containers
        .iter()
        .filter(|c| c.state == ContainerState::Running && c.stats.is_some())
        .max_by(|a, b| {
            let ca = a.stats.as_ref().map(|s| s.cpu_pct).unwrap_or(0.0);
            let cb = b.stats.as_ref().map(|s| s.cpu_pct).unwrap_or(0.0);
            ca.total_cmp(&cb)
        })
}

fn truncate_ascii(s: &str, max_len: usize) -> String {
    let clean = sanitize_ascii(s);
    if clean.len() <= max_len {
        clean
    } else if max_len > 3 {
        format!("{}...", &clean[..max_len - 3])
    } else {
        clean[..max_len].to_string()
    }
}

pub fn runtime_display_name(outcome: &PollOutcome) -> Option<&'static str> {
    match outcome {
        PollOutcome::Ok { runtime, .. } | PollOutcome::DaemonStopped { runtime, .. } => {
            Some(runtime.display_name())
        }
        PollOutcome::NotInstalled => None,
    }
}

#[allow(dead_code)]
fn _keep_runtime_kind_import(_: RuntimeKind) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::ContainerStats;

    fn make_container(
        id: &str,
        name: &str,
        state: ContainerState,
        health: HealthState,
        stats: Option<(f64, f64, &str)>,
    ) -> ContainerInfo {
        ContainerInfo {
            id: id.to_string(),
            name: name.to_string(),
            state,
            status: match state {
                ContainerState::Running => "Up 10 minutes".to_string(),
                ContainerState::Exited => "Exited (0) 1 minute ago".to_string(),
                ContainerState::Restarting => "Restarting (1) 2 seconds ago".to_string(),
                _ => state.short_label().to_string(),
            },
            health,
            stats: stats.map(|(cpu, mem, usage)| ContainerStats {
                name: name.to_string(),
                cpu_pct: cpu,
                mem_pct: mem,
                mem_usage: usage.to_string(),
            }),
        }
    }

    #[test]
    fn alert_on_unexpected_exit_and_clear_on_recovery() {
        let mut tracker = AlertTracker::new();

        // Initial poll: web is running -> no alert.
        let c1 = vec![make_container(
            "c1",
            "web",
            ContainerState::Running,
            HealthState::Healthy,
            None,
        )];
        assert_eq!(tracker.evaluate(&c1, true), None);

        // Next poll: web unexpectedly exited -> warn alert.
        let c2 = vec![make_container(
            "c1",
            "web",
            ContainerState::Exited,
            HealthState::None,
            None,
        )];
        assert_eq!(
            tracker.evaluate(&c2, true),
            Some(AlertUpdate::Warn {
                title: "Container exited".into(),
                message: "web".into(),
            })
        );

        // Repeating same exited state -> no duplicate emission.
        assert_eq!(tracker.evaluate(&c2, true), None);

        // Container recovers -> clear alert.
        assert_eq!(tracker.evaluate(&c1, true), Some(AlertUpdate::Clear));
        assert!(!tracker.has_active_alert());
    }

    #[test]
    fn manual_stop_does_not_raise_alert() {
        let mut tracker = AlertTracker::new();

        let running = vec![make_container(
            "c1",
            "postgres",
            ContainerState::Running,
            HealthState::None,
            None,
        )];
        assert_eq!(tracker.evaluate(&running, true), None);

        // User clicked Stop -> mark manual stop before container transitions to Exited.
        tracker.mark_manual_stop("c1");
        let stopped = vec![make_container(
            "c1",
            "postgres",
            ContainerState::Exited,
            HealthState::None,
            None,
        )];
        assert_eq!(tracker.evaluate(&stopped, true), None);
        assert!(!tracker.has_active_alert());
    }

    #[test]
    fn alert_on_unhealthy_and_clears_when_disabled() {
        let mut tracker = AlertTracker::new();
        let bad = vec![make_container(
            "c1",
            "api",
            ContainerState::Running,
            HealthState::Unhealthy,
            None,
        )];
        assert_eq!(
            tracker.evaluate(&bad, true),
            Some(AlertUpdate::Warn {
                title: "Container unhealthy".into(),
                message: "api".into(),
            })
        );
        // Disabling alerts clears active alert.
        assert_eq!(tracker.evaluate(&bad, false), Some(AlertUpdate::Clear));
    }

    #[test]
    fn renders_v2_frames_with_select_bars_buttons_and_vals() {
        let containers = vec![
            make_container(
                "id1",
                "nginx",
                ContainerState::Running,
                HealthState::Healthy,
                Some((12.5, 4.2, "256MiB / 8GiB")),
            ),
            make_container(
                "id2",
                "redis",
                ContainerState::Exited,
                HealthState::None,
                None,
            ),
        ];
        let outcome = PollOutcome::Ok {
            runtime: RuntimeKind::Docker,
            containers,
        };

        let frames = render_frames(2, &outcome, Some("id1"), false, false);
        assert!(
            frames
                .iter()
                .any(|f| f == &["val", "running", "Running", "", "1"])
        );
        assert!(
            frames
                .iter()
                .any(|f| f == &["val", "total", "Total", "", "2"])
        );
        assert!(
            frames
                .iter()
                .any(|f| f == &["val", "cpu_pct", "CPU", "pct", "12.5"])
        );
        assert!(
            frames
                .iter()
                .any(|f| f == &["val", "mem_pct", "Memory", "pct", "4.2"])
        );
        assert!(
            frames
                .iter()
                .any(|f| f == &["head", "ok", "Docker 1/2 running"])
        );
        assert!(frames.iter().any(|f| {
            f.first().map(String::as_str) == Some("select")
                && f.get(1).map(String::as_str) == Some("container")
                && f.get(2).map(String::as_str) == Some("0")
        }));
        assert!(
            frames
                .iter()
                .any(|f| f[0] == "bar" && f[1] == "CPU" && f[3] == "12.5%")
        );
        assert!(
            frames
                .iter()
                .any(|f| { f[0] == "bar" && f[1] == "Mem" && f[3] == "256MiB (4.2%)" })
        );
        assert!(
            frames
                .iter()
                .any(|f| f == &["button", "stop", "Stop", "danger"])
        );
        assert!(
            frames
                .iter()
                .any(|f| f == &["button", "restart", "Restart", "normal"])
        );
    }

    #[test]
    fn renders_start_button_when_selected_container_is_stopped() {
        let containers = vec![
            make_container(
                "id1",
                "nginx",
                ContainerState::Running,
                HealthState::Healthy,
                Some((8.0, 2.0, "128MiB / 8GiB")),
            ),
            make_container(
                "id2",
                "redis",
                ContainerState::Exited,
                HealthState::None,
                None,
            ),
        ];
        let outcome = PollOutcome::Ok {
            runtime: RuntimeKind::Podman,
            containers,
        };

        let frames = render_frames(2, &outcome, Some("id2"), false, false);
        assert!(
            frames
                .iter()
                .any(|f| f == &["head", "ok", "Podman 1/2 running"])
        );
        assert!(
            frames
                .iter()
                .any(|f| f == &["button", "start", "Start", "primary"])
        );
        assert!(
            frames
                .iter()
                .any(|f| f == &["button", "restart", "Restart", "normal"])
        );
    }

    #[test]
    fn renders_v1_fallback_without_select_or_bar() {
        let containers = vec![make_container(
            "id1",
            "nginx",
            ContainerState::Running,
            HealthState::None,
            Some((10.0, 5.0, "100MiB / 2GiB")),
        )];
        let outcome = PollOutcome::Ok {
            runtime: RuntimeKind::Docker,
            containers,
        };

        let frames = render_frames(1, &outcome, Some("id1"), false, false);
        assert!(!frames.iter().any(|f| f[0] == "select" || f[0] == "bar"));
        assert!(frames.iter().any(|f| f[0] == "row" && f[1] == "CPU"));
        assert!(frames.iter().any(|f| f[0] == "row" && f[1] == "Mem"));
    }

    #[test]
    fn renders_daemon_stopped_gracefully() {
        let outcome = PollOutcome::DaemonStopped {
            runtime: RuntimeKind::Docker,
            detail: "Cannot connect to the Docker daemon".into(),
        };
        let frames = render_frames(2, &outcome, None, false, false);
        assert!(
            frames
                .iter()
                .any(|f| f == &["head", "idle", "Docker daemon stopped"])
        );
        assert!(
            frames
                .iter()
                .any(|f| f == &["button", "refresh", "Retry", "normal"])
        );
    }
}
