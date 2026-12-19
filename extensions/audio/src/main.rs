//! Mapulse extension: Audio & Volume Control.
//!
//! Speaks Extension Protocol v2 over stdin / stdout (docs/extensions.md).
//! Polls only while Mapulse is visible (`visible 1`), pauses when hidden
//! (`visible 0`), and exits cleanly on stdin EOF.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::io::{BufRead, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

mod model;
mod parse;

#[cfg(not(windows))]
mod linux;
#[cfg(windows)]
mod win;

#[cfg(not(windows))]
use linux::Backend;
#[cfg(windows)]
use win::Backend;

use model::{
    AudioSnapshot, Settings, build_field_lines, build_frame_lines, format_proto_line, step_volume,
};

const POLL_INTERVAL: Duration = Duration::from_secs(1);

enum Msg {
    Line(String),
    Eof,
}

fn send(fields: &[&str]) {
    let mut line = format_proto_line(fields);
    line.push('\n');
    let mut o = std::io::stdout().lock();
    if o.write_all(line.as_bytes())
        .and_then(|_| o.flush())
        .is_err()
    {
        std::process::exit(0);
    }
}

fn send_lines(lines: &[Vec<String>]) {
    let mut buf = String::with_capacity(lines.len() * 48);
    for fields in lines {
        let refs: Vec<&str> = fields.iter().map(String::as_str).collect();
        buf.push_str(&format_proto_line(&refs));
        buf.push('\n');
    }
    let mut o = std::io::stdout().lock();
    if o.write_all(buf.as_bytes()).and_then(|_| o.flush()).is_err() {
        std::process::exit(0);
    }
}

struct State {
    backend: Backend,
    settings: Settings,
    snapshot: AudioSnapshot,
    visible: bool,
    ready: bool,
    last_poll: Instant,
    last_frame: Vec<Vec<String>>,
}

impl State {
    fn new() -> Self {
        Self {
            backend: Backend::new(),
            settings: Settings::default(),
            snapshot: AudioSnapshot::default(),
            visible: false,
            ready: false,
            last_poll: Instant::now() - Duration::from_secs(10),
            last_frame: Vec::new(),
        }
    }

    fn declare_fields(&self) {
        let lines = build_field_lines(&self.settings);
        send_lines(&lines);
    }

    fn refresh(&mut self, force_emit: bool) {
        self.snapshot = self
            .backend
            .snapshot(self.settings.show_output, self.settings.show_input);
        self.last_poll = Instant::now();
        let frame = build_frame_lines(&self.snapshot, &self.settings);
        if force_emit || frame != self.last_frame {
            send_lines(&frame);
            self.last_frame = frame;
        }
    }

    fn handle_line(&mut self, line: &str) {
        let f: Vec<&str> = line.split('\t').collect();
        match f.as_slice() {
            ["hello", _ver, ..] => {}
            ["set", key, value] => {
                self.settings.apply(key, value);
                if self.ready {
                    self.declare_fields();
                    self.refresh(true);
                }
            }
            ["set", key] => {
                self.settings.apply(key, "");
                if self.ready {
                    self.declare_fields();
                    self.refresh(true);
                }
            }
            ["visible", v] => {
                let now_visible = *v == "1";
                let became_visible = now_visible && !self.visible;
                self.visible = now_visible;
                if became_visible && self.ready {
                    self.refresh(true);
                }
            }
            ["ready"] => {
                self.ready = true;
                self.declare_fields();
                self.refresh(true);
            }
            ["action", id] => self.handle_action(id),
            ["select", id, idx, value] => self.handle_select(id, idx, value),
            ["select", id, idx] => self.handle_select(id, idx, ""),
            _ => {}
        }
    }

    fn handle_action(&mut self, id: &str) {
        match id {
            "vol_down" => {
                let next = step_volume(self.snapshot.volume_pct, -i32::from(self.settings.step));
                if self.backend.set_volume(next) {
                    self.refresh(true);
                }
            }
            "vol_up" => {
                let next = step_volume(self.snapshot.volume_pct, i32::from(self.settings.step));
                if self.backend.set_volume(next) {
                    self.refresh(true);
                }
            }
            "mute" if self.backend.toggle_mute() => {
                self.refresh(true);
            }
            _ => {}
        }
    }

    fn handle_select(&mut self, id: &str, idx_str: &str, value: &str) {
        let idx = idx_str.parse::<usize>().ok();
        match id {
            "out" => {
                let target_id = self
                    .snapshot
                    .output_devices
                    .iter()
                    .find(|d| d.id == value)
                    .or_else(|| idx.and_then(|i| self.snapshot.output_devices.get(i)))
                    .map(|d| d.id.clone());
                if let Some(dev_id) = target_id {
                    if self.backend.set_default_output(&dev_id) {
                        self.refresh(true);
                    } else {
                        send(&["toast", "Could not switch output device"]);
                    }
                }
            }
            "in" => {
                let target_id = self
                    .snapshot
                    .input_devices
                    .iter()
                    .find(|d| d.id == value)
                    .or_else(|| idx.and_then(|i| self.snapshot.input_devices.get(i)))
                    .map(|d| d.id.clone());
                if let Some(dev_id) = target_id {
                    if self.backend.set_default_input(&dev_id) {
                        self.refresh(true);
                    } else {
                        send(&["toast", "Could not switch input device"]);
                    }
                }
            }
            _ => {}
        }
    }
}

fn main() {
    send(&["hello", "2", "Audio", env!("CARGO_PKG_VERSION")]);

    let (tx, rx) = mpsc::channel::<Msg>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(l) => {
                    if tx.send(Msg::Line(l)).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = tx.send(Msg::Eof);
    });

    let mut state = State::new();

    loop {
        let msg = if state.visible && state.ready {
            let wait = POLL_INTERVAL.saturating_sub(state.last_poll.elapsed());
            match rx.recv_timeout(wait) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(m) => Some(m),
                Err(_) => break,
            }
        };

        match msg {
            Some(Msg::Line(l)) => state.handle_line(&l),
            Some(Msg::Eof) => break,
            None => {
                if state.visible && state.ready {
                    state.refresh(false);
                }
            }
        }
    }
}
