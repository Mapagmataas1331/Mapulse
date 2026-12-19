mod model;
mod mqtt;
mod prom;
mod proto;

use std::io::{self, BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use model::{SettingChange, Shared, SharedState, ingest_reading};
use mqtt::MqttController;
use prom::PromController;

enum StdinMsg {
    Line(String),
    Eof,
}

struct App {
    shared: Shared,
    prom: PromController,
    mqtt: MqttController,
    proto_ver: u32,
    hello_sent: bool,
    ready: bool,
    visible: bool,
    last_alert: Option<(String, String, String)>,
    last_render: Instant,
    dirty_view: bool,
}

impl App {
    fn new(shared: Shared, prom: PromController, mqtt: MqttController) -> Self {
        Self {
            shared,
            prom,
            mqtt,
            proto_ver: 2,
            hello_sent: false,
            ready: false,
            visible: true,
            last_alert: None,
            last_render: Instant::now() - Duration::from_secs(10),
            dirty_view: false,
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
                let change = {
                    if let Ok(mut st) = self.shared.lock() {
                        st.config.apply_setting(key, val)
                    } else {
                        SettingChange::None
                    }
                };
                if self.ready {
                    match change {
                        SettingChange::Prom => self.prom.reload(),
                        SettingChange::Mqtt => self.mqtt.reload(),
                        SettingChange::Filter => {
                            if let Ok(mut st) = self.shared.lock() {
                                st.readings.clear();
                                let _ = proto::send_subscriptions(out, self.proto_ver, &st.config);
                            }
                        }
                        SettingChange::None => {}
                    }
                    self.dirty_view = true;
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
                if let Ok(st) = self.shared.lock() {
                    let _ = proto::send_fields(out, &st.config);
                    let _ = proto::send_subscriptions(out, self.proto_ver, &st.config);
                }
                self.prom.reload();
                self.mqtt.reload();
                self.dirty_view = true;
            }
            "reading" => {
                if let Ok(mut st) = self.shared.lock()
                    && ingest_reading(&mut st, &parts)
                {
                    self.dirty_view = true;
                }
            }
            "action" => {
                let id = parts.get(1).copied().unwrap_or("");
                match id {
                    "publish" => {
                        self.mqtt.publish_now();
                        let _ = proto::write_msg(out, &["toast", "MQTT publish triggered"]);
                        self.dirty_view = true;
                    }
                    "reconnect" => {
                        self.prom.reload();
                        self.mqtt.reconnect();
                        let _ = proto::write_msg(out, &["toast", "Reconnecting exporters"]);
                        self.dirty_view = true;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn sync_alert_and_view(&mut self, out: &mut impl Write, force_render: bool) {
        if !self.ready {
            return;
        }
        let Ok(st) = self.shared.lock() else {
            return;
        };

        let next_alert = proto::desired_alert(&st)
            .map(|(lvl, title, msg)| (lvl.to_string(), title.to_string(), msg));
        if next_alert != self.last_alert {
            match &next_alert {
                Some((lvl, title, msg)) => {
                    let _ = proto::write_msg(out, &["alert", lvl, title, msg]);
                }
                None => {
                    let _ = proto::write_msg(out, &["alert", "clear"]);
                }
            }
            self.last_alert = next_alert;
        }

        if self.visible
            && (force_render
                || (self.dirty_view && self.last_render.elapsed() >= Duration::from_millis(500)))
        {
            let _ = proto::send_tile_view(out, &st, self.proto_ver);
            self.last_render = Instant::now();
            self.dirty_view = false;
        }
    }
}

fn main() {
    let shared: Shared = Arc::new(Mutex::new(SharedState::default()));
    let shutdown = Arc::new(AtomicBool::new(false));

    let prom = PromController::spawn(Arc::clone(&shared), Arc::clone(&shutdown));
    let mqtt = MqttController::spawn(Arc::clone(&shared), Arc::clone(&shutdown));

    let (tx, rx) = mpsc::channel::<StdinMsg>();
    thread::Builder::new()
        .name("exporter-stdin".to_string())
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
    let mut app = App::new(Arc::clone(&shared), prom, mqtt);

    loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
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
                if eof {
                    break;
                }
                app.sync_alert_and_view(&mut out, false);
            }
            Ok(StdinMsg::Eof) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let periodic = app.visible && app.last_render.elapsed() >= Duration::from_secs(1);
                app.sync_alert_and_view(&mut out, periodic);
            }
        }
    }

    shutdown.store(true, Ordering::Release);
    app.mqtt.join();
    app.prom.join();
}
