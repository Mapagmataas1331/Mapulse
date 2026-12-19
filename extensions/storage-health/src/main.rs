//! Mapulse extension: Storage Health (NVMe/SATA SMART & ZFS pools, Extension Protocol v2).
//!
//! Speaks Mapulse's tab-separated stdin/stdout protocol v2 (with graceful v1 fallback).
//! Polls only while Mapulse is visible, pauses immediately on `visible\t0`, and exits cleanly on EOF.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod backend;
mod json;
mod model;
mod parse;

use std::io::{BufRead, Write};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use backend::{PollOutcome, poll_storage};
use model::{AlertTracker, AlertUpdate, Thresholds, render_frames};
use parse::sanitize_ascii;

const EXT_NAME: &str = "Storage Health";
const EXT_VERSION: &str = env!("CARGO_PKG_VERSION");

const DEFAULT_REFRESH_SECS: u64 = 60;
const IDLE_BACKOFF_SECS: u64 = 300;

enum Msg {
    Line(String),
    PollDone(PollOutcome),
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
    match val.trim().parse::<u64>() {
        Ok(30) => 30,
        Ok(60) => 60,
        Ok(300) => 300,
        Ok(600) => 600,
        Ok(other) => other.clamp(30, 600),
        Err(_) => DEFAULT_REFRESH_SECS,
    }
}

fn parse_temp_warn(val: &str) -> f64 {
    val.trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .unwrap_or(60.0)
        .clamp(30.0, 110.0)
}

fn parse_wear_warn(val: &str) -> f64 {
    val.trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .unwrap_or(85.0)
        .clamp(10.0, 100.0)
}

struct App {
    tx: Sender<Msg>,
    proto_ver: u8,
    hello_sent: bool,
    visible: bool,
    ready: bool,

    // Settings
    refresh_secs: u64,
    thresholds: Thresholds,
    include_zfs: bool,

    // Live state
    outcome: PollOutcome,
    selected_id: Option<String>,
    poll_in_flight: bool,
    alerts: AlertTracker,
    last_poll: Instant,
    has_polled: bool,
}

impl App {
    fn new(tx: Sender<Msg>) -> Self {
        let past = Instant::now()
            .checked_sub(Duration::from_secs(600))
            .unwrap_or_else(Instant::now);
        Self {
            tx,
            proto_ver: 2,
            hello_sent: false,
            visible: false,
            ready: false,
            refresh_secs: DEFAULT_REFRESH_SECS,
            thresholds: Thresholds::default(),
            include_zfs: true,
            outcome: PollOutcome::Unavailable,
            selected_id: None,
            poll_in_flight: false,
            alerts: AlertTracker::new(),
            last_poll: past,
            has_polled: false,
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
        let refresh_s = self.refresh_secs.to_string();
        out(&[
            "field",
            "refresh",
            "choice",
            "Refresh interval",
            &refresh_s,
            "30=30 s|60=60 s|300=5 min|600=10 min",
            "How often to query SMART and ZFS pool health while visible",
        ]);
        let temp_s = format!("{:.0}", self.thresholds.temp_warn_c);
        out(&[
            "field",
            "temp_warn_c",
            "text",
            "Temp warning (C)",
            &temp_s,
            "",
            "Raise a warning alert when any drive reaches this temperature in C",
        ]);
        let wear_s = format!("{:.0}", self.thresholds.wear_warn_pct);
        out(&[
            "field",
            "wear_warn_pct",
            "text",
            "Wear warning (%)",
            &wear_s,
            "",
            "Raise a warning alert when SSD wear reaches this percentage",
        ]);
        out(&[
            "field",
            "include_zfs",
            "bool",
            "Monitor ZFS pools",
            if self.include_zfs { "1" } else { "0" },
            "",
            "Query zpool list when OpenZFS is installed",
        ]);
        out(&[
            "field",
            "alert_errors",
            "bool",
            "Alert on media/sector errors",
            if self.thresholds.alert_errors {
                "1"
            } else {
                "0"
            },
            "",
            "Raise a warning alert when reallocated, pending, uncorrectable, or media errors exceed 0",
        ]);
    }

    fn poll_interval(&self) -> Duration {
        match self.outcome {
            PollOutcome::Unavailable if self.has_polled => {
                Duration::from_secs(IDLE_BACKOFF_SECS.max(self.refresh_secs))
            }
            _ => Duration::from_secs(self.refresh_secs),
        }
    }

    fn emit_alert(&self, update: Option<AlertUpdate>) {
        match update {
            Some(AlertUpdate::Raise {
                level,
                title,
                message,
            }) => {
                out(&["alert", level.as_str(), &title, &message]);
            }
            Some(AlertUpdate::Clear) => {
                out(&["alert", "clear"]);
            }
            None => {}
        }
    }

    fn render(&self) {
        let frames = render_frames(
            self.proto_ver,
            &self.outcome,
            self.selected_id.as_deref(),
            &self.thresholds,
            self.poll_in_flight,
            self.alerts.has_active_alert(),
        );
        for frame in &frames {
            out_owned(frame);
        }
    }

    fn start_poll(&mut self) {
        if self.poll_in_flight {
            return;
        }
        self.poll_in_flight = true;
        self.last_poll = Instant::now();
        let include_zfs = self.include_zfs;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let outcome = poll_storage(include_zfs);
            let _ = tx.send(Msg::PollDone(outcome));
        });
    }

    fn on_poll_done(&mut self, outcome: PollOutcome) {
        self.poll_in_flight = false;
        self.has_polled = true;
        self.last_poll = Instant::now();
        self.outcome = outcome;

        let update = match &self.outcome {
            PollOutcome::Ok { drives, pools, .. } => {
                self.alerts.evaluate(drives, pools, &self.thresholds)
            }
            PollOutcome::Unavailable => self.alerts.reset(),
        };
        self.emit_alert(update);
        self.render();
    }

    fn reevaluate_alerts(&mut self) {
        let update = match &self.outcome {
            PollOutcome::Ok { drives, pools, .. } => {
                self.alerts.evaluate(drives, pools, &self.thresholds)
            }
            PollOutcome::Unavailable => self.alerts.reset(),
        };
        self.emit_alert(update);
    }

    fn handle_line(&mut self, line: &str) {
        let parts: Vec<&str> = line.split('\t').collect();
        let Some(&cmd) = parts.first() else {
            return;
        };
        match cmd {
            "hello" => {
                let host_ver = parts
                    .get(1)
                    .and_then(|v| v.trim().parse::<u32>().ok())
                    .unwrap_or(1);
                self.send_hello(host_ver);
            }
            "set" => {
                let key = parts.get(1).copied().unwrap_or("");
                let val = parts.get(2).copied().unwrap_or("");
                let mut repoll = false;
                let mut reeval = false;
                match key {
                    "refresh" => {
                        self.refresh_secs = parse_refresh_secs(val);
                    }
                    "temp_warn_c" => {
                        self.thresholds.temp_warn_c = parse_temp_warn(val);
                        reeval = true;
                    }
                    "wear_warn_pct" => {
                        self.thresholds.wear_warn_pct = parse_wear_warn(val);
                        reeval = true;
                    }
                    "include_zfs" => {
                        let next = parse_bool(val, true);
                        if next != self.include_zfs {
                            self.include_zfs = next;
                            repoll = true;
                        }
                    }
                    "alert_errors" => {
                        self.thresholds.alert_errors = parse_bool(val, true);
                        reeval = true;
                    }
                    _ => {}
                }
                if self.ready {
                    self.declare_fields();
                    if reeval {
                        self.reevaluate_alerts();
                        self.render();
                    }
                    if repoll && self.visible {
                        self.start_poll();
                    }
                }
            }
            "visible" => {
                let was_visible = self.visible;
                self.visible = parts.get(1).copied() == Some("1");
                if self.ready && self.visible && !was_visible {
                    self.start_poll();
                }
            }
            "ready" => {
                if !self.hello_sent {
                    self.send_hello(2);
                }
                self.ready = true;
                self.declare_fields();
                if self.visible {
                    self.start_poll();
                } else {
                    self.render();
                }
            }
            "select" => {
                let id = parts.get(1).copied().unwrap_or("");
                let val = parts.get(3).copied().unwrap_or("");
                if id == "item" && !val.is_empty() {
                    self.selected_id = Some(val.to_string());
                    self.render();
                }
            }
            "action" => {
                let id = parts.get(1).copied().unwrap_or("");
                if id == "refresh" {
                    self.start_poll();
                    self.render();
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
        let mut reader = stdin.lock();
        let mut buf = String::new();
        loop {
            buf.clear();
            match reader.read_line(&mut buf) {
                Ok(0) => {
                    let _ = stdin_tx.send(Msg::Eof);
                    break;
                }
                Ok(_) => {
                    let trimmed = buf.trim_end_matches(['\r', '\n']).to_string();
                    if stdin_tx.send(Msg::Line(trimmed)).is_err() {
                        break;
                    }
                }
                Err(_) => {
                    let _ = stdin_tx.send(Msg::Eof);
                    break;
                }
            }
        }
    });

    let mut app = App::new(tx);

    loop {
        let msg = if app.ready && app.visible && !app.poll_in_flight {
            let interval = app.poll_interval();
            let elapsed = app.last_poll.elapsed();
            let wait = interval.saturating_sub(elapsed);
            match rx.recv_timeout(wait) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => {
                    app.start_poll();
                    None
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            // Hidden, not yet ready, or waiting for in-flight poll: zero polling overhead.
            match rx.recv() {
                Ok(m) => Some(m),
                Err(_) => break,
            }
        };

        if let Some(m) = msg {
            match m {
                Msg::Line(line) => app.handle_line(&line),
                Msg::PollDone(outcome) => app.on_poll_done(outcome),
                Msg::Eof => break,
            }
        }
    }
}
