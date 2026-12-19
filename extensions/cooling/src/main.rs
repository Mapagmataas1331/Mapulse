//! Mapulse extension: Cooling (FanControl on Windows, CoolerControl on Linux).
//!
//! Speaks Extension Protocol v2 over stdin / stdout (see docs/extensions.md).
//! Pauses all polling when hidden (`visible 0`) and exits cleanly on stdin EOF.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod coolercontrol;
mod fancontrol;
mod json;
mod model;

use model::{
    AlertTracker, BackendKind, CORE_SUBSCRIPTIONS, CoolingSnapshot, CoreSensorIngestor, Profile,
    render_frames, sanitize_ascii,
};
use std::io::{BufRead, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

const EXT_NAME: &str = "Cooling";
const EXT_VERSION: &str = env!("CARGO_PKG_VERSION");
const POLL_INTERVAL: Duration = Duration::from_secs(2);
const READING_MIN_REDRAW: Duration = Duration::from_millis(500);

enum Msg {
    Line(String),
    Eof,
}

fn out(fields: &[&str]) {
    let mut line = String::with_capacity(64);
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

struct App {
    proto_ver: u32,
    hello_sent: bool,
    visible: bool,
    ready: bool,
    fancontrol_path: String,
    cc_url: String,
    alert_zero_rpm: bool,
    selected_profile: Option<String>,
    fc_install: Option<fancontrol::FanControlInstall>,
    fc_profiles: Vec<fancontrol::FanControlProfile>,
    core_sensors: CoreSensorIngestor,
    alerts: AlertTracker,
    snapshot: CoolingSnapshot,
    last_poll: Instant,
    last_draw: Instant,
    dirty_from_readings: bool,
}

impl App {
    fn new() -> Self {
        let past = Instant::now()
            .checked_sub(Duration::from_secs(60))
            .unwrap_or_else(Instant::now);
        Self {
            proto_ver: 2,
            hello_sent: false,
            visible: false,
            ready: false,
            fancontrol_path: String::new(),
            cc_url: coolercontrol::DEFAULT_URL.to_string(),
            alert_zero_rpm: true,
            selected_profile: None,
            fc_install: None,
            fc_profiles: Vec::new(),
            core_sensors: CoreSensorIngestor::default(),
            alerts: AlertTracker::new(),
            snapshot: CoolingSnapshot::default(),
            last_poll: past,
            last_draw: past,
            dirty_from_readings: false,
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
        #[cfg(windows)]
        out(&[
            "field",
            "fancontrol_path",
            "text",
            "FanControl path",
            &self.fancontrol_path,
            "",
            "Optional folder or FanControl.exe path (leave blank to auto-detect)",
        ]);
        #[cfg(not(windows))]
        out(&[
            "field",
            "cc_url",
            "text",
            "CoolerControl URL",
            &self.cc_url,
            "",
            "Local coolercontrold HTTP address (default http://127.0.0.1:11987)",
        ]);
        out(&[
            "field",
            "alert_zero_rpm",
            "bool",
            "Alert on 0 RPM",
            if self.alert_zero_rpm { "1" } else { "0" },
            "",
            "Raise a critical tile alert if a previously spinning fan or pump drops to 0 RPM",
        ]);
    }

    fn subscribe_core_sensors(&self) {
        if self.proto_ver < 2 {
            return;
        }
        for pat in CORE_SUBSCRIPTIONS {
            out(&["sub", pat]);
        }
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
                match key {
                    "fancontrol_path" => {
                        self.fancontrol_path = val.trim().to_string();
                        self.fc_install = None;
                    }
                    "cc_url" => {
                        let v = val.trim();
                        self.cc_url = if v.is_empty() {
                            coolercontrol::DEFAULT_URL.to_string()
                        } else {
                            v.to_string()
                        };
                    }
                    "alert_zero_rpm" => {
                        self.alert_zero_rpm = val != "0" && !val.eq_ignore_ascii_case("false");
                    }
                    _ => {}
                }
                if self.ready && self.visible {
                    self.poll_and_render();
                }
            }
            "ready" => {
                if !self.hello_sent {
                    self.send_hello(2);
                }
                self.ready = true;
                self.declare_fields();
                self.subscribe_core_sensors();
                self.poll_and_render();
            }
            "visible" => {
                let vis = parts.get(1).copied().unwrap_or("0") == "1";
                let became_visible = vis && !self.visible;
                self.visible = vis;
                if became_visible && self.ready {
                    self.poll_and_render();
                }
            }
            "select" => {
                let id = parts.get(1).copied().unwrap_or("");
                let val = parts.get(3).copied().unwrap_or("");
                if id == "profile" && !val.is_empty() {
                    self.switch_profile(val);
                }
            }
            "action" => {
                let id = parts.get(1).copied().unwrap_or("");
                if id == "refresh" {
                    self.fc_install = None;
                    self.poll_and_render();
                    out(&["toast", "Cooling synced"]);
                }
            }
            "reading" => {
                if let (Some(&sensor_id), Some(&val_str)) = (parts.get(1), parts.get(2))
                    && let Ok(val) = val_str.parse::<f64>()
                {
                    let unit = parts.get(3).copied().unwrap_or("");
                    self.core_sensors.ingest(sensor_id, val, unit);
                    self.dirty_from_readings = true;
                    if self.ready && self.visible && self.last_draw.elapsed() >= READING_MIN_REDRAW
                    {
                        self.apply_core_sensors_if_needed();
                        self.emit_view();
                    }
                }
            }
            _ => {}
        }
    }

    fn switch_profile(&mut self, value: &str) {
        #[cfg(windows)]
        {
            let install = match self.fc_install.clone() {
                Some(i) => Some(i),
                None => fancontrol::discover_install(&self.fancontrol_path),
            };
            let Some(install) = install else {
                out(&["toast", "FanControl not found"]);
                return;
            };
            let Some(profile) = self
                .fc_profiles
                .iter()
                .find(|p| p.file_name == value)
                .cloned()
            else {
                out(&["toast", "Profile not found"]);
                return;
            };
            match fancontrol::switch_profile(&install, &profile) {
                Ok(()) => {
                    self.selected_profile = Some(profile.file_name.clone());
                    let msg = format!("FanControl: {}", sanitize_ascii(&profile.name));
                    out(&["toast", &msg]);
                }
                Err(e) => {
                    let msg = format!("Switch failed: {}", sanitize_ascii(&e));
                    out(&["toast", &msg]);
                }
            }
            self.poll_and_render();
        }
        #[cfg(not(windows))]
        {
            let Ok(ep) = coolercontrol::parse_base_url(&self.cc_url) else {
                out(&["toast", "Invalid CoolerControl URL"]);
                return;
            };
            match coolercontrol::activate_mode(&ep, value) {
                Ok(()) => {
                    self.selected_profile = Some(value.to_string());
                    let name = self
                        .snapshot
                        .profiles
                        .iter()
                        .find(|p| p.id == value)
                        .map_or(value, |p| p.name.as_str());
                    let msg = format!("CoolerControl: {}", sanitize_ascii(name));
                    out(&["toast", &msg]);
                }
                Err(e) => {
                    let msg = format!("Mode switch failed: {}", sanitize_ascii(&e));
                    out(&["toast", &msg]);
                }
            }
            self.poll_and_render();
        }
    }

    fn poll_and_render(&mut self) {
        self.last_poll = Instant::now();
        self.poll_backend();
        self.apply_core_sensors_if_needed();
        self.emit_view();
    }

    fn poll_backend(&mut self) {
        #[cfg(windows)]
        {
            if self.fc_install.is_none() {
                self.fc_install = fancontrol::discover_install(&self.fancontrol_path);
            }
            if let Some(install) = &self.fc_install {
                self.fc_profiles = fancontrol::list_profiles(&install.configs_dir);
                let detected = fancontrol::detect_active_profile(&install.dir);
                let active = self
                    .selected_profile
                    .clone()
                    .or(detected)
                    .or_else(|| self.fc_profiles.first().map(|p| p.file_name.clone()));
                self.snapshot.backend = Some(BackendKind::FanControl);
                self.snapshot.backend_note = if self.fc_profiles.is_empty() {
                    "No .json profiles in Configurations folder".to_string()
                } else {
                    String::new()
                };
                self.snapshot.profiles = self
                    .fc_profiles
                    .iter()
                    .map(|p| Profile {
                        id: p.file_name.clone(),
                        name: p.name.clone(),
                    })
                    .collect();
                self.snapshot.active_profile_id = active;
                self.snapshot.channels.clear();
                self.snapshot.temps.clear();
            } else {
                self.fc_profiles.clear();
                self.snapshot.backend = Some(BackendKind::None);
                self.snapshot.backend_note =
                    "FanControl not detected (set path in Settings)".to_string();
                self.snapshot.profiles.clear();
                self.snapshot.active_profile_id = None;
                self.snapshot.channels.clear();
                self.snapshot.temps.clear();
            }
        }
        #[cfg(not(windows))]
        {
            match coolercontrol::parse_base_url(&self.cc_url) {
                Ok(ep) => {
                    let modes = coolercontrol::fetch_modes(&ep);
                    let status = coolercontrol::fetch_status(&ep);
                    if modes.is_ok() || status.is_ok() {
                        let active = coolercontrol::fetch_active_mode(&ep).ok().flatten();
                        self.snapshot.backend = Some(BackendKind::CoolerControl);
                        self.snapshot.backend_note.clear();
                        if let Ok(ms) = modes {
                            self.snapshot.profiles = ms
                                .into_iter()
                                .map(|m| Profile {
                                    id: m.uid,
                                    name: m.name,
                                })
                                .collect();
                        }
                        self.snapshot.active_profile_id = active.or_else(|| {
                            self.selected_profile
                                .clone()
                                .or_else(|| self.snapshot.profiles.first().map(|p| p.id.clone()))
                        });
                        if let Ok(st) = status {
                            self.snapshot.channels = st.channels;
                            self.snapshot.temps = st.temps;
                        }
                    } else {
                        self.snapshot.backend = Some(BackendKind::None);
                        self.snapshot.backend_note =
                            "coolercontrold not reachable on configured URL".to_string();
                        self.snapshot.profiles.clear();
                        self.snapshot.active_profile_id = None;
                        self.snapshot.channels.clear();
                        self.snapshot.temps.clear();
                    }
                }
                Err(e) => {
                    self.snapshot.backend = Some(BackendKind::None);
                    self.snapshot.backend_note = e;
                    self.snapshot.profiles.clear();
                    self.snapshot.active_profile_id = None;
                    self.snapshot.channels.clear();
                    self.snapshot.temps.clear();
                }
            }
        }
    }

    /// Fill channels/temps from Mapulse v2 core sensor subscriptions whenever
    /// the active backend did not provide them directly (e.g. FanControl on
    /// Windows, or Linux fallback when coolercontrold is stopped).
    fn apply_core_sensors_if_needed(&mut self) {
        if self.snapshot.channels.is_empty() {
            self.snapshot.channels = self.core_sensors.channels();
        }
        if self.snapshot.temps.is_empty() {
            self.snapshot.temps = self.core_sensors.temps();
        }
    }

    fn emit_view(&mut self) {
        self.last_draw = Instant::now();
        self.dirty_from_readings = false;
        if let Some(alert_frame) = self.alerts.evaluate(
            &self.snapshot.channels,
            &self.snapshot.temps,
            self.alert_zero_rpm,
        ) {
            out_owned(&alert_frame);
        }
        for frame in render_frames(&self.snapshot, &self.alerts) {
            out_owned(&frame);
        }
    }
}

fn main() {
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

    let mut app = App::new();
    loop {
        let msg = if app.visible && app.ready {
            let wait = POLL_INTERVAL.saturating_sub(app.last_poll.elapsed());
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
            Some(Msg::Line(l)) => app.handle_line(&l),
            Some(Msg::Eof) => break,
            None => {
                if app.visible && app.ready {
                    app.poll_and_render();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::{AlertState, CoolingChannel, TempChannel};

    #[test]
    fn json_parser_handles_objects_arrays_escapes_and_bom() {
        let raw = concat!(
            "\u{feff}",
            r#"{"name":"Quiet \"v2\"","num":42.5,"ok":true,"arr":[1,null,false]}"#
        );
        let v = json::parse(raw).expect("valid json");
        assert_eq!(
            v.get("name").and_then(json::JsonValue::as_str),
            Some(r#"Quiet "v2""#)
        );
        assert_eq!(v.get("num").and_then(json::JsonValue::as_f64), Some(42.5));
        assert_eq!(
            v.get("arr")
                .and_then(json::JsonValue::as_array)
                .map(<[json::JsonValue]>::len),
            Some(3)
        );
    }

    #[test]
    fn fancontrol_discovers_and_parses_json_configs() {
        let base = std::env::temp_dir().join(format!("mapulse_fc_test_{}", std::process::id()));
        let cfg_dir = base.join("Configurations");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(base.join("FanControl.exe"), b"").unwrap();
        std::fs::write(
            cfg_dir.join("Silent.json"),
            r#"{"Main":{"Controls":[{"Name":"Case"}],"FanCurves":[{"Name":"C1"},{"Name":"C2"}]}}"#,
        )
        .unwrap();
        std::fs::write(
            cfg_dir.join("Performance.json"),
            r#"{"Main":{"Controls":[]}}"#,
        )
        .unwrap();
        std::fs::write(cfg_dir.join("notes.txt"), "ignore me").unwrap();
        std::fs::write(
            base.join("userConfig.json"),
            r#"{"LastConfiguration":"C:\\FanControl\\Configurations\\Silent.json"}"#,
        )
        .unwrap();

        let install = fancontrol::resolve_install(&base).expect("install resolved");
        assert_eq!(install.configs_dir, cfg_dir);

        let profiles = fancontrol::list_profiles(&install.configs_dir);
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles[0].name, "Performance");
        assert_eq!(profiles[1].name, "Silent");
        assert_eq!(profiles[1].control_count, 2);

        let active = fancontrol::detect_active_profile(&install.dir);
        assert_eq!(active.as_deref(), Some("Silent.json"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn coolercontrol_parses_modes_active_and_status() {
        let modes_json = r#"{"modes":[{"uid":"m1","name":"Silent"},{"uid":"m2","name":"Gaming"}]}"#;
        let modes = coolercontrol::parse_modes(modes_json).expect("modes");
        assert_eq!(modes.len(), 2);
        assert_eq!(modes[0].uid, "m1");
        assert_eq!(modes[1].name, "Gaming");

        let active_json = r#"{"current_mode_uid":"m2","previous_mode_uid":"m1"}"#;
        assert_eq!(
            coolercontrol::parse_active_mode(active_json)
                .unwrap()
                .as_deref(),
            Some("m2")
        );

        let status_json = r#"[
          {
            "d_uid": "aio0",
            "name": "Kraken",
            "status_history": [
              {"channels": [{"name": "pump", "rpm": 1900, "duty": 60.0}], "temps": [{"name": "Liquid", "temp": 31.0}]},
              {
                "channels": [
                  {"name": "pump", "rpm": 2150, "duty": 72.0},
                  {"name": "fan1", "rpm": 1100, "duty": 45.0}
                ],
                "temps": [
                  {"name": "Liquid", "temp": 34.5}
                ]
              }
            ]
          }
        ]"#;
        let st = coolercontrol::parse_status(status_json).expect("status");
        assert_eq!(st.channels.len(), 2);
        assert!(st.channels[0].is_pump);
        assert_eq!(st.channels[0].rpm, Some(2150.0));
        assert_eq!(st.channels[0].duty_pct, Some(72.0));
        assert_eq!(st.temps.len(), 1);
        assert!(st.temps[0].is_coolant);
        assert_eq!(st.temps[0].temp_c, 34.5);
    }

    #[test]
    fn coolercontrol_http_chunked_and_url_parsing() {
        let ep = coolercontrol::parse_base_url("http://127.0.0.1:11987/api/").unwrap();
        assert_eq!(ep.host, "127.0.0.1");
        assert_eq!(ep.port, 11987);
        assert_eq!(ep.base_path, "/api");

        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let (code, body) = coolercontrol::parse_http_response(raw).unwrap();
        assert_eq!(code, 200);
        assert_eq!(body, "hello world");
    }

    #[test]
    fn v2_reading_subscription_ingestion_pairs_rpm_and_duty() {
        let mut ing = CoreSensorIngestor::default();
        ing.ingest("@gpu.fan.rpm", 1650.0, "rpm");
        ing.ingest("@gpu.fan.pct", 55.0, "pct");
        ing.ingest("sim/aio/pump", 2200.0, "rpm");
        ing.ingest("lhm/aio/coolant/temp", 35.2, "C");

        let chs = ing.channels();
        assert_eq!(chs.len(), 2);
        let gpu = chs.iter().find(|c| c.label == "GPU Fan").expect("gpu fan");
        assert_eq!(gpu.rpm, Some(1650.0));
        assert_eq!(gpu.duty_pct, Some(55.0));

        let pump = chs.iter().find(|c| c.is_pump).expect("pump");
        assert_eq!(pump.rpm, Some(2200.0));

        let temps = ing.temps();
        assert_eq!(temps.len(), 1);
        assert!(temps[0].is_coolant);
    }

    #[test]
    fn zero_rpm_alert_state_machine_triggers_and_clears() {
        let mut tracker = AlertTracker::new();
        let spinning = vec![CoolingChannel {
            id: "sim/aio/pump".into(),
            label: "Pump".into(),
            rpm: Some(2100.0),
            duty_pct: Some(70.0),
            is_pump: true,
        }];
        let stopped = vec![CoolingChannel {
            id: "sim/aio/pump".into(),
            label: "Pump".into(),
            rpm: Some(0.0),
            duty_pct: Some(70.0),
            is_pump: true,
        }];

        // Spinning establishes baseline
        assert_eq!(tracker.evaluate(&spinning, &[], true), None);
        // First 0 RPM sample: hysteresis waits for second consecutive sample
        assert_eq!(tracker.evaluate(&stopped, &[], true), None);
        // Second 0 RPM sample: fires critical alert
        let crit = tracker.evaluate(&stopped, &[], true).expect("crit alert");
        assert_eq!(crit, vec!["alert", "crit", "Pump stopped", "Pump 0 RPM"]);
        assert!(matches!(tracker.active(), AlertState::Crit { .. }));
        // Repeated fault does not re-emit
        assert_eq!(tracker.evaluate(&stopped, &[], true), None);
        // Recovery emits clear once
        let clear = tracker.evaluate(&spinning, &[], true).expect("clear alert");
        assert_eq!(clear, vec!["alert", "clear"]);
        assert_eq!(tracker.evaluate(&spinning, &[], true), None);
    }

    #[test]
    fn v2_protocol_frame_emission_has_ring_bar_select_button_ascii_only() {
        let snap = CoolingSnapshot {
            backend: Some(BackendKind::CoolerControl),
            backend_note: String::new(),
            profiles: vec![
                Profile {
                    id: "m1".into(),
                    name: "Silent".into(),
                },
                Profile {
                    id: "m2".into(),
                    name: "Balanced".into(),
                },
            ],
            active_profile_id: Some("m2".into()),
            channels: vec![
                CoolingChannel {
                    id: "cc/0/pump".into(),
                    label: "Pump".into(),
                    rpm: Some(2150.0),
                    duty_pct: Some(72.0),
                    is_pump: true,
                },
                CoolingChannel {
                    id: "cc/0/fan1".into(),
                    label: "Case".into(),
                    rpm: None,
                    duty_pct: Some(45.0),
                    is_pump: false,
                },
            ],
            temps: vec![TempChannel {
                id: "cc/0/liquid".into(),
                label: "Coolant".into(),
                temp_c: 34.5,
                is_coolant: true,
            }],
        };

        let tracker = AlertTracker::new();
        let frames = render_frames(&snap, &tracker);

        assert!(frames.iter().any(|f| f[0] == "val" && f[1] == "max_rpm"));
        assert!(
            frames
                .iter()
                .any(|f| f[0] == "head" && f[1] == "ok" && f[2] == "CoolerControl - Balanced")
        );
        assert!(
            frames
                .iter()
                .any(|f| f == &["ring", "Pump", "0.72", "2150", "cool"])
        );
        assert!(
            frames
                .iter()
                .any(|f| f == &["ring", "Case", "0.45", "", "ok"])
        );
        assert!(
            frames
                .iter()
                .any(|f| f == &["bar", "Coolant", "0.41", "34.5 C", "cool"])
        );
        assert!(
            frames
                .iter()
                .any(|f| f == &["select", "profile", "1", "m1=Silent|m2=Balanced"])
        );
        assert!(
            frames
                .iter()
                .any(|f| f == &["button", "refresh", "Sync", "normal"])
        );

        // Verify strictly ASCII output (no tofu glyphs)
        for frame in &frames {
            for field in frame {
                assert!(
                    field.bytes().all(|b| (0x20..=0x7E).contains(&b)),
                    "non-ASCII in {field:?}"
                );
            }
        }
    }
}
