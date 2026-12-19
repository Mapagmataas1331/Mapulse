//! Mapulse extension: Docker & Podman Containers (Extension Protocol v2).
//!
//! Speaks Mapulse's tab-separated stdin/stdout protocol v2 (with graceful v1 fallback).
//! Polls only while Mapulse is visible, pauses on `visible\t0`, and exits cleanly on stdin EOF.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod model;
mod parse;
mod runtime;

use std::io::{BufRead, Write};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use model::{
    AlertTracker, AlertUpdate, render_frames, resolve_selected_index, runtime_display_name,
};
use parse::{RuntimePref, sanitize_ascii};
use runtime::{ContainerAction, DetectedRuntime, PollOutcome, discover_runtimes, poll, run_action};

const EXT_NAME: &str = "Containers";
const EXT_VERSION: &str = env!("CARGO_PKG_VERSION");

const DEFAULT_REFRESH_SECS: u64 = 5;
const MIN_REFRESH_SECS: u64 = 2;
const MAX_REFRESH_SECS: u64 = 60;
const IDLE_BACKOFF_SECS: u64 = 15;

enum Msg {
    Line(String),
    ActionDone { ok: bool, detail: String },
    Eof,
}

fn out(fields: &[&str]) {
    let mut line = String::with_capacity(96);
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            line.push('\t');
        }
        line.push_str(&sanitize_ascii(f));
    }
    line.push('\n');
    let mut stdout = std::io::stdout().lock();
    if stdout
        .write_all(line.as_bytes())
        .and_then(|()| stdout.flush())
        .is_err()
    {
        std::process::exit(0);
    }
}

fn out_owned(fields: &[String]) {
    let refs: Vec<&str> = fields.iter().map(String::as_str).collect();
    out(&refs);
}

fn parse_bool(val: &str, default: bool) -> bool {
    match val.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "no" | "off" => false,
        _ => default,
    }
}

fn parse_refresh_secs(val: &str) -> u64 {
    val.trim()
        .parse::<u64>()
        .unwrap_or(DEFAULT_REFRESH_SECS)
        .clamp(MIN_REFRESH_SECS, MAX_REFRESH_SECS)
}

struct App {
    tx: Sender<Msg>,
    proto_ver: u8,
    hello_sent: bool,
    visible: bool,
    ready: bool,

    // Settings
    runtime_pref: RuntimePref,
    refresh_secs: u64,
    alert_unhealthy: bool,

    // Runtime & live state
    runtimes: Vec<DetectedRuntime>,
    active_runtime: Option<DetectedRuntime>,
    outcome: PollOutcome,
    selected_id: Option<String>,
    action_busy: bool,
    alerts: AlertTracker,
    last_poll: Instant,
}

impl App {
    fn new(tx: Sender<Msg>) -> Self {
        let past = Instant::now()
            .checked_sub(Duration::from_secs(60))
            .unwrap_or_else(Instant::now);
        let runtimes = discover_runtimes(RuntimePref::Auto);
        Self {
            tx,
            proto_ver: 2,
            hello_sent: false,
            visible: false,
            ready: false,
            runtime_pref: RuntimePref::Auto,
            refresh_secs: DEFAULT_REFRESH_SECS,
            alert_unhealthy: true,
            runtimes,
            active_runtime: None,
            outcome: PollOutcome::NotInstalled,
            selected_id: None,
            action_busy: false,
            alerts: AlertTracker::new(),
            last_poll: past,
        }
    }

    fn send_hello(&mut self, host_ver: u32) {
        if self.hello_sent {
            return;
        }
        self.proto_ver = if host_ver >= 2 { 2 } else { 1 };
        let ver_s = self.proto_ver.to_string();
        out(&["hello", &ver_s, EXT_NAME, EXT_VERSION]);
        self.hello_sent = true;
    }

    fn declare_fields(&self) {
        out(&["fields"]);
        out(&[
            "field",
            "runtime",
            "choice",
            "Runtime",
            self.runtime_pref.as_str(),
            "auto=Auto (Docker / Podman)|docker=Docker|podman=Podman",
            "Container runtime CLI to query",
        ]);
        let refresh_s = self.refresh_secs.to_string();
        out(&[
            "field",
            "refresh",
            "choice",
            "Refresh interval",
            &refresh_s,
            "2=2 s|5=5 s|10=10 s|30=30 s",
            "How often to poll container status and live resource usage",
        ]);
        out(&[
            "field",
            "alert_unhealthy",
            "bool",
            "Alert on exit or unhealthy",
            if self.alert_unhealthy { "1" } else { "0" },
            "",
            "Raise a warning alert if a running container exits unexpectedly or becomes unhealthy",
        ]);
    }

    fn poll_interval(&self) -> Duration {
        match &self.outcome {
            PollOutcome::Ok { .. } => Duration::from_secs(self.refresh_secs),
            PollOutcome::DaemonStopped { .. } | PollOutcome::NotInstalled => {
                Duration::from_secs(self.refresh_secs.max(IDLE_BACKOFF_SECS))
            }
        }
    }

    fn emit_alert(&self, update: Option<AlertUpdate>) {
        if self.proto_ver < 2 {
            return;
        }
        match update {
            Some(AlertUpdate::Warn { title, message }) => {
                out(&["alert", "warn", &title, &message]);
            }
            Some(AlertUpdate::Clear) => {
                out(&["alert", "clear"]);
            }
            None => {}
        }
    }

    fn redraw(&self) {
        let frames = render_frames(
            self.proto_ver,
            &self.outcome,
            self.selected_id.as_deref(),
            self.action_busy,
            self.alerts.has_active_alert(),
        );
        for f in &frames {
            out_owned(f);
        }
    }

    fn poll_now(&mut self) {
        if self.runtimes.is_empty() {
            self.runtimes = discover_runtimes(self.runtime_pref);
        }
        let prev_rt = runtime_display_name(&self.outcome);
        let (outcome, active_rt) = poll(&self.runtimes);
        let next_rt = runtime_display_name(&outcome);
        self.active_runtime = active_rt;
        self.last_poll = Instant::now();

        if prev_rt != next_rt {
            let clear = self.alerts.reset();
            self.emit_alert(clear);
        }

        match &outcome {
            PollOutcome::Ok { containers, .. } => {
                // Keep selected_id synced to a valid container if present.
                if !containers.is_empty() {
                    let idx = resolve_selected_index(containers, self.selected_id.as_deref());
                    self.selected_id = Some(containers[idx].id.clone());
                } else {
                    self.selected_id = None;
                }
                let update = self.alerts.evaluate(containers, self.alert_unhealthy);
                self.emit_alert(update);
            }
            PollOutcome::DaemonStopped { .. } | PollOutcome::NotInstalled => {
                let clear = self.alerts.reset();
                self.emit_alert(clear);
            }
        }

        self.outcome = outcome;
        self.redraw();
    }

    fn spawn_container_action(&mut self, action: ContainerAction) {
        if self.action_busy {
            return;
        }
        let Some(rt) = self.active_runtime.clone() else {
            out(&["toast", "Container runtime not available"]);
            return;
        };
        let PollOutcome::Ok { containers, .. } = &self.outcome else {
            return;
        };
        if containers.is_empty() {
            return;
        }
        let idx = resolve_selected_index(containers, self.selected_id.as_deref());
        let target = &containers[idx];
        let id = target.id.clone();
        let name = target.name.clone();

        match action {
            ContainerAction::Stop | ContainerAction::Restart => {
                self.alerts.mark_manual_stop(&id);
            }
            ContainerAction::Start => {
                self.alerts.mark_manual_start(&id);
            }
        }

        self.action_busy = true;
        self.redraw();

        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = run_action(&rt, action, &id, &name);
            let msg = match res {
                Ok(detail) => Msg::ActionDone { ok: true, detail },
                Err(detail) => Msg::ActionDone { ok: false, detail },
            };
            let _ = tx.send(msg);
        });
    }

    fn handle_line(&mut self, line: &str) {
        let parts: Vec<&str> = line.split('\t').collect();
        let Some(&cmd) = parts.first() else {
            return;
        };
        match cmd {
            "hello" => {
                let ver = parts
                    .get(1)
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(1);
                self.send_hello(ver);
            }
            "set" => {
                let key = parts.get(1).copied().unwrap_or("");
                let val = parts.get(2).copied().unwrap_or("");
                let mut repoll = false;
                match key {
                    "runtime" => {
                        let next = RuntimePref::from_setting(val);
                        if next != self.runtime_pref {
                            self.runtime_pref = next;
                            self.runtimes = discover_runtimes(self.runtime_pref);
                            let clear = self.alerts.reset();
                            self.emit_alert(clear);
                            repoll = true;
                        }
                    }
                    "refresh" => {
                        self.refresh_secs = parse_refresh_secs(val);
                    }
                    "alert_unhealthy" => {
                        let next = parse_bool(val, true);
                        if next != self.alert_unhealthy {
                            self.alert_unhealthy = next;
                            if let PollOutcome::Ok { containers, .. } = &self.outcome {
                                let update = self.alerts.evaluate(containers, self.alert_unhealthy);
                                self.emit_alert(update);
                            }
                            if self.ready {
                                self.redraw();
                            }
                        }
                    }
                    _ => {}
                }
                if self.ready {
                    self.declare_fields();
                    if repoll && self.visible {
                        self.poll_now();
                    }
                }
            }
            "visible" => {
                let was_visible = self.visible;
                self.visible = parts.get(1).copied() == Some("1");
                if self.ready && self.visible && !was_visible {
                    self.poll_now();
                }
            }
            "ready" => {
                if !self.hello_sent {
                    self.send_hello(2);
                }
                self.ready = true;
                self.declare_fields();
                if self.visible {
                    self.poll_now();
                } else {
                    self.redraw();
                }
            }
            "select" => {
                let id = parts.get(1).copied().unwrap_or("");
                if id == "container" {
                    let val = parts.get(3).copied().unwrap_or("");
                    if !val.is_empty() {
                        self.selected_id = Some(val.to_string());
                    } else if let Some(idx) = parts.get(2).and_then(|s| s.parse::<usize>().ok())
                        && let PollOutcome::Ok { containers, .. } = &self.outcome
                        && let Some(c) = containers.get(idx)
                    {
                        self.selected_id = Some(c.id.clone());
                    }
                    self.redraw();
                }
            }
            "action" => {
                let id = parts.get(1).copied().unwrap_or("");
                match id {
                    "start" => self.spawn_container_action(ContainerAction::Start),
                    "stop" => self.spawn_container_action(ContainerAction::Stop),
                    "restart" => self.spawn_container_action(ContainerAction::Restart),
                    "refresh" => {
                        self.runtimes = discover_runtimes(self.runtime_pref);
                        self.poll_now();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

fn main() {
    let (tx, rx) = mpsc::channel::<Msg>();
    let stdin_tx = tx.clone();

    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(l) => {
                    if stdin_tx.send(Msg::Line(l)).is_err() {
                        return;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = stdin_tx.send(Msg::Eof);
    });

    let mut app = App::new(tx);

    loop {
        let msg = if app.ready && app.visible {
            let interval = app.poll_interval();
            let elapsed = app.last_poll.elapsed();
            let wait = interval.saturating_sub(elapsed);
            match rx.recv_timeout(wait) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => {
                    app.poll_now();
                    None
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            // Hidden or not yet ready: block with zero polling.
            match rx.recv() {
                Ok(m) => Some(m),
                Err(_) => break,
            }
        };

        if let Some(m) = msg {
            match m {
                Msg::Line(l) => app.handle_line(&l),
                Msg::ActionDone { ok, detail } => {
                    app.action_busy = false;
                    if !detail.is_empty() {
                        out(&["toast", &detail]);
                    }
                    if ok || app.visible {
                        app.poll_now();
                    } else {
                        app.redraw();
                    }
                }
                Msg::Eof => break,
            }
        }
    }
}
