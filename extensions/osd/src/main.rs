mod format;
mod mangohud;
mod model;
mod proto;
mod rtss;

use std::io::{self, BufRead, Write};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use format::{RTSS_EX_MAX_BYTES, RTSS_STD_MAX_BYTES, format_osd};
use model::{AppState, BackendKind, BackendState, Preset, SettingChange, ingest_reading};

enum StdinMsg {
    Line(String),
    Eof,
}

#[cfg(windows)]
struct PlatformBackend {
    rtss: rtss::RtssBackend,
}

#[cfg(windows)]
impl PlatformBackend {
    fn new(owner: &str) -> Self {
        Self {
            rtss: rtss::RtssBackend::new(owner.to_string()),
        }
    }

    fn kind() -> BackendKind {
        BackendKind::Rtss
    }

    fn set_owner(&mut self, owner: &str) {
        self.rtss.set_owner(owner.to_string());
    }

    fn update(&mut self, state: &mut AppState, force_now: bool) {
        if !state.config.enabled {
            self.rtss.clear();
            state.backend_state = BackendState::Disabled;
            return;
        }
        let max_bytes = match self.rtss.active_slot() {
            Some(info) if !info.extended => RTSS_STD_MAX_BYTES,
            _ => RTSS_EX_MAX_BYTES,
        };
        let text = format_osd(
            &state.config,
            &state.readings,
            state.config.rtss_colors,
            max_bytes,
        );
        state.last_preview = text.clone();
        if text.is_empty() {
            state.backend_state = BackendState::Waiting("Waiting for sensors".to_string());
            return;
        }

        match self.rtss.update(&text, force_now) {
            Ok(info) => {
                state.updates = state.updates.saturating_add(1);
                let mode = if info.extended { "ext" } else { "std" };
                state.backend_state = BackendState::Active {
                    detail: format!(
                        "RTSS v{}.{} ({mode})",
                        info.version_major, info.version_minor
                    ),
                    location: format!("{} (slot {})", state.config.rtss_owner, info.slot),
                };
            }
            Err(err) => {
                state.backend_state = BackendState::Waiting(err.to_string());
            }
        }
    }

    fn clear(&mut self, state: &mut AppState) {
        self.rtss.clear();
        state.last_preview.clear();
        if !state.config.enabled {
            state.backend_state = BackendState::Disabled;
        } else {
            state.backend_state = BackendState::Waiting("OSD cleared".to_string());
        }
    }
}

#[cfg(not(windows))]
struct PlatformBackend {
    mangohud: mangohud::MangoHudBackend,
}

#[cfg(not(windows))]
impl PlatformBackend {
    fn new(_owner: &str) -> Self {
        Self {
            mangohud: mangohud::MangoHudBackend::new(),
        }
    }

    fn kind() -> BackendKind {
        BackendKind::MangoHud
    }

    fn set_owner(&mut self, _owner: &str) {}

    fn update(&mut self, state: &mut AppState, _force_now: bool) {
        if !state.config.enabled {
            self.mangohud.clear();
            state.backend_state = BackendState::Disabled;
            return;
        }
        let text = format_osd(&state.config, &state.readings, false, RTSS_EX_MAX_BYTES);
        state.last_preview = text.clone();
        if text.is_empty() {
            let st = self.mangohud.status();
            let reason = if st.detected {
                "Waiting for sensors".to_string()
            } else {
                "MangoHud not found (waiting for sensors)".to_string()
            };
            state.backend_state = BackendState::Waiting(reason);
            return;
        }

        match self.mangohud.update(&text) {
            Ok(st) => {
                state.updates = state.updates.saturating_add(1);
                let detail = if st.detected {
                    format!(
                        "MangoHud (MANGOHUD_CONFIGFILE={})",
                        st.snippet_file.display()
                    )
                } else {
                    format!(
                        "File ready (MANGOHUD_CONFIGFILE={})",
                        st.snippet_file.display()
                    )
                };
                state.backend_state = BackendState::Active {
                    detail,
                    location: st.runtime_file.display().to_string(),
                };
            }
            Err(e) => {
                state.backend_state = BackendState::Waiting(format!("Write failed: {e}"));
            }
        }
    }

    fn clear(&mut self, state: &mut AppState) {
        self.mangohud.clear();
        state.last_preview.clear();
        if !state.config.enabled {
            state.backend_state = BackendState::Disabled;
        } else {
            state.backend_state = BackendState::Waiting("OSD cleared".to_string());
        }
    }
}

struct App {
    state: AppState,
    backend: PlatformBackend,
    proto_ver: u32,
    hello_sent: bool,
    ready: bool,
    visible: bool,
    dirty_view: bool,
    dirty_osd: bool,
    last_render: Instant,
    last_osd_push: Instant,
}

impl App {
    fn new() -> Self {
        let state = AppState::new(PlatformBackend::kind());
        let backend = PlatformBackend::new(&state.config.rtss_owner);
        let past = Instant::now() - Duration::from_secs(10);
        Self {
            state,
            backend,
            proto_ver: 2,
            hello_sent: false,
            ready: false,
            visible: true,
            dirty_view: false,
            dirty_osd: false,
            last_render: past,
            last_osd_push: past,
        }
    }

    fn handle_line(&mut self, line: &str, out: &mut impl Write) {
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
                self.proto_ver = ver.min(2);
                if !self.hello_sent {
                    let _ = proto::send_hello(out, self.proto_ver);
                    self.hello_sent = true;
                }
            }
            "set" => {
                let key = parts.get(1).copied().unwrap_or("");
                let val = parts.get(2).copied().unwrap_or("");
                let change = self.state.config.apply_setting(key, val);
                if self.ready {
                    match change {
                        SettingChange::Owner => {
                            self.backend.set_owner(&self.state.config.rtss_owner);
                            self.dirty_osd = true;
                        }
                        SettingChange::Enabled => {
                            if !self.state.config.enabled {
                                self.backend.clear(&mut self.state);
                            } else {
                                self.dirty_osd = true;
                            }
                        }
                        SettingChange::Subscriptions => {
                            let _ =
                                proto::send_subscriptions(out, self.proto_ver, &self.state.config);
                            self.dirty_osd = true;
                        }
                        SettingChange::Refresh => {
                            self.dirty_osd = true;
                        }
                        SettingChange::None => {}
                    }
                    self.dirty_view = true;
                } else if change == SettingChange::Owner {
                    self.backend.set_owner(&self.state.config.rtss_owner);
                }
            }
            "visible" => {
                let vis = parts.get(1).copied().unwrap_or("1") != "0";
                let became_visible = !self.visible && vis;
                self.visible = vis;
                if became_visible && self.ready {
                    self.dirty_view = true;
                }
            }
            "ready" => {
                if !self.hello_sent {
                    let _ = proto::send_hello(out, self.proto_ver);
                    self.hello_sent = true;
                }
                self.ready = true;
                let _ = proto::send_fields(out, &self.state.config);
                let _ = proto::send_subscriptions(out, self.proto_ver, &self.state.config);
                if !self.state.config.enabled {
                    self.state.backend_state = BackendState::Disabled;
                } else {
                    self.backend.update(&mut self.state, true);
                }
                self.last_osd_push = Instant::now();
                self.dirty_view = true;
            }
            "reading" => {
                if ingest_reading(&mut self.state, &parts) {
                    self.dirty_osd = true;
                    self.dirty_view = true;
                }
            }
            "select" => {
                let id = parts.get(1).copied().unwrap_or("");
                if id == "preset" {
                    let next = parts
                        .get(3)
                        .filter(|s| !s.is_empty())
                        .map(|s| Preset::from_key(s))
                        .or_else(|| {
                            parts
                                .get(2)
                                .and_then(|s| s.parse::<usize>().ok())
                                .and_then(Preset::from_index)
                        });
                    if let Some(preset) = next
                        && preset != self.state.config.preset
                    {
                        self.state.config.preset = preset;
                        let _ = proto::send_fields(out, &self.state.config);
                        let _ = proto::send_subscriptions(out, self.proto_ver, &self.state.config);
                        self.backend.update(&mut self.state, true);
                        self.last_osd_push = Instant::now();
                        self.dirty_osd = false;
                        self.dirty_view = true;
                    }
                }
            }
            "action" => {
                let id = parts.get(1).copied().unwrap_or("");
                match id {
                    "toggle" => {
                        self.state.config.enabled = !self.state.config.enabled;
                        let _ = proto::send_fields(out, &self.state.config);
                        if self.state.config.enabled {
                            self.backend.update(&mut self.state, true);
                            self.last_osd_push = Instant::now();
                            let _ = proto::write_msg(out, &["toast", "OSD enabled"]);
                        } else {
                            self.backend.clear(&mut self.state);
                            let _ = proto::write_msg(out, &["toast", "OSD disabled"]);
                        }
                        self.dirty_osd = false;
                        self.dirty_view = true;
                    }
                    "clear" => {
                        self.backend.clear(&mut self.state);
                        let _ = proto::write_msg(out, &["toast", "OSD cleared"]);
                        self.dirty_osd = false;
                        self.dirty_view = true;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn tick(&mut self, out: &mut impl Write, force_render: bool) {
        if !self.ready {
            return;
        }

        // Keep updating the OSD even when the Mapulse window is hidden (visible 0).
        let interval = Duration::from_millis(self.state.config.refresh_ms);
        if self.state.config.enabled
            && (self.last_osd_push.elapsed() >= interval
                || (self.dirty_osd && self.last_osd_push.elapsed() >= Duration::from_millis(200)))
        {
            self.backend.update(&mut self.state, false);
            self.last_osd_push = Instant::now();
            self.dirty_osd = false;
            self.dirty_view = true;
        }

        if self.visible
            && (force_render
                || (self.dirty_view && self.last_render.elapsed() >= Duration::from_millis(500)))
        {
            let _ = proto::send_tile_view(out, &self.state, self.proto_ver);
            self.last_render = Instant::now();
            self.dirty_view = false;
        }
    }

    fn shutdown(&mut self) {
        self.backend.clear(&mut self.state);
    }
}

fn main() {
    let (tx, rx) = mpsc::channel::<StdinMsg>();
    thread::Builder::new()
        .name("osd-stdin".to_string())
        .spawn(move || {
            let stdin = io::stdin();
            let mut lock = stdin.lock();
            let mut line = String::new();
            loop {
                line.clear();
                match lock.read_line(&mut line) {
                    Ok(0) | Err(_) => {
                        let _ = tx.send(StdinMsg::Eof);
                        break;
                    }
                    Ok(_) => {
                        let trimmed = line.trim_end_matches(['\r', '\n']).to_string();
                        if tx.send(StdinMsg::Line(trimmed)).is_err() {
                            break;
                        }
                    }
                }
            }
        })
        .ok();

    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let mut app = App::new();

    loop {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(StdinMsg::Line(line)) => {
                app.handle_line(&line, &mut out);
                let mut eof = false;
                while let Ok(msg) = rx.try_recv() {
                    match msg {
                        StdinMsg::Line(l) => app.handle_line(&l, &mut out),
                        StdinMsg::Eof => {
                            eof = true;
                            break;
                        }
                    }
                }
                app.tick(&mut out, true);
                if eof {
                    break;
                }
            }
            Ok(StdinMsg::Eof) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                app.tick(&mut out, false);
            }
        }
    }

    app.shutdown();
}
