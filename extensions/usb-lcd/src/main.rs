mod framebuffer;
mod json_serial;
mod model;
mod proto;
mod serial;
mod turing;

use std::io::{self, BufRead, Write};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use model::{ConnectionState, Protocol, SettingChange, Shared, WorkerCommand};
use serial::{DEFAULT_BAUD, SerialPort, discover_ports, resolve_port};

struct App {
    shared: Arc<Shared>,
    proto_ver: u8,
    hello_sent: bool,
    ready: bool,
    visible: bool,
    last_render: Instant,
    last_alert: Option<(String, String, String)>,
}

impl App {
    fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            proto_ver: 2,
            hello_sent: false,
            ready: false,
            visible: true,
            last_render: Instant::now() - Duration::from_secs(10),
            last_alert: None,
        }
    }

    fn handle_line(&mut self, line: &str, out: &mut impl Write) {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            return;
        }
        let parts: Vec<&str> = trimmed.split('\t').collect();
        match parts[0] {
            "hello" => {
                let ver = parts.get(1).and_then(|v| v.parse::<u8>().ok()).unwrap_or(1);
                self.proto_ver = if ver >= 2 { 2 } else { 1 };
                if !self.hello_sent {
                    let _ = proto::send_hello(out, self.proto_ver);
                    self.hello_sent = true;
                }
            }
            "set" => {
                let key = parts.get(1).copied().unwrap_or("");
                let val = parts.get(2).copied().unwrap_or("");
                let change = {
                    let mut st = self.shared.state.lock().unwrap();
                    let ch = st.config.apply_setting(key, val);
                    if ch != SettingChange::None {
                        st.dirty_view = true;
                        match ch {
                            SettingChange::BrightnessChanged => {
                                st.pending_commands.push(WorkerCommand::ApplyBrightness);
                            }
                            SettingChange::ReconnectNeeded | SettingChange::Toggled => {
                                st.pending_commands.push(WorkerCommand::Reconnect);
                            }
                            SettingChange::VisualOnly => {
                                st.pending_commands.push(WorkerCommand::ForceFullRedraw);
                            }
                            SettingChange::None => {}
                        }
                    }
                    ch
                };
                if change != SettingChange::None {
                    self.shared.notify();
                    if self.ready {
                        let st = self.shared.state.lock().unwrap();
                        let _ = proto::send_fields(out, &st.config);
                        drop(st);
                        self.sync_alert_and_view(out, true);
                    }
                }
            }
            "visible" => {
                let vis = parts.get(1).copied().unwrap_or("1") != "0";
                let became_visible = !self.visible && vis;
                self.visible = vis;
                if became_visible && self.ready {
                    self.sync_alert_and_view(out, true);
                }
            }
            "ready" => {
                if !self.hello_sent {
                    let _ = proto::send_hello(out, self.proto_ver);
                    self.hello_sent = true;
                }
                self.ready = true;
                {
                    let mut st = self.shared.state.lock().unwrap();
                    st.detected_ports = discover_ports();
                    let _ = proto::send_fields(out, &st.config);
                }
                let _ = proto::send_subscriptions(out, self.proto_ver);
                self.shared.notify();
                self.sync_alert_and_view(out, true);
            }
            "reading" => {
                if let (Some(&id), Some(&val_s)) = (parts.get(1), parts.get(2))
                    && let Ok(val) = val_s.parse::<f32>()
                {
                    let unit = parts.get(3).copied().unwrap_or("");
                    let mut st = self.shared.state.lock().unwrap();
                    st.telemetry.ingest(id, val, unit);
                }
            }
            "select" => {
                let id = parts.get(1).copied().unwrap_or("");
                let val = parts.get(3).copied().unwrap_or("");
                let changed = {
                    let mut st = self.shared.state.lock().unwrap();
                    let ch = st.config.apply_setting(id, val);
                    if ch != SettingChange::None {
                        st.dirty_view = true;
                        match ch {
                            SettingChange::ReconnectNeeded | SettingChange::Toggled => {
                                st.pending_commands.push(WorkerCommand::Reconnect);
                            }
                            SettingChange::VisualOnly => {
                                st.pending_commands.push(WorkerCommand::ForceFullRedraw);
                            }
                            SettingChange::BrightnessChanged => {
                                st.pending_commands.push(WorkerCommand::ApplyBrightness);
                            }
                            SettingChange::None => {}
                        }
                    }
                    ch != SettingChange::None
                };
                if changed {
                    self.shared.notify();
                    if self.ready {
                        let st = self.shared.state.lock().unwrap();
                        let _ = proto::send_fields(out, &st.config);
                        drop(st);
                        self.sync_alert_and_view(out, true);
                    }
                }
            }
            "action" => {
                let id = parts.get(1).copied().unwrap_or("");
                let cmd = match id {
                    "test_frame" => Some(WorkerCommand::TestFrame),
                    "clear_sleep" => Some(WorkerCommand::ClearSleep),
                    "reconnect" => Some(WorkerCommand::Reconnect),
                    _ => None,
                };
                if let Some(c) = cmd {
                    {
                        let mut st = self.shared.state.lock().unwrap();
                        st.pending_commands.push(c);
                        st.dirty_view = true;
                    }
                    self.shared.notify();
                    let _ = proto::write_msg(out, &["toast", &format!("USB LCD: {id}")]);
                }
            }
            _ => {}
        }
    }

    fn sync_alert_and_view(&mut self, out: &mut impl Write, force_render: bool) {
        if !self.ready {
            return;
        }
        let mut st = self.shared.state.lock().unwrap();
        let next_alert = proto::desired_alert(&st);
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

        let _ = proto::send_values(out, &st);

        let should_render = if self.visible {
            force_render || st.dirty_view
        } else {
            // Throttle tile repaints while hidden; background serial loop keeps running.
            force_render && self.last_render.elapsed() >= Duration::from_secs(10)
        };

        if should_render {
            let _ = proto::send_view(out, self.proto_ver, &st);
            st.dirty_view = false;
            self.last_render = Instant::now();
        }
    }
}

fn unix_timestamp_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn sleep_display(port: &mut SerialPort, protocol: Protocol) {
    if protocol == Protocol::TuringA {
        let _ = port.write_all(&turing::cmd_clear());
        let _ = port.write_all(&turing::cmd_screen_off());
        let _ = port.flush();
    }
}

fn worker_loop(shared: Arc<Shared>) {
    let mut port_handle: Option<SerialPort> = None;
    let mut connected_port_name: Option<String> = None;
    let mut connected_protocol = Protocol::TuringA;
    let mut prev_fb: Option<framebuffer::Framebuffer> = None;
    let mut backoff_secs: u64 = 1;
    let mut next_connect_at = Instant::now();
    let mut last_port_scan = Instant::now() - Duration::from_secs(10);
    let mut last_frame_at = Instant::now() - Duration::from_secs(10);

    loop {
        let (cfg, telemetry, cmds, shutdown) = {
            let mut st = shared.state.lock().unwrap();
            let cmds = std::mem::take(&mut st.pending_commands);
            (st.config.clone(), st.telemetry.clone(), cmds, st.shutdown)
        };

        if shutdown {
            if let Some(mut p) = port_handle.take()
                && cfg.sleep_on_exit
            {
                sleep_display(&mut p, connected_protocol);
            }
            break;
        }

        // Periodically refresh detected ports without opening any COM port.
        if last_port_scan.elapsed() >= Duration::from_secs(5) {
            let ports = discover_ports();
            let mut st = shared.state.lock().unwrap();
            if st.detected_ports != ports {
                st.detected_ports = ports;
                st.dirty_view = true;
            }
            last_port_scan = Instant::now();
        }

        // If disabled, close any active display cleanly and stay idle.
        if !cfg.enabled {
            if let Some(mut p) = port_handle.take() {
                if cfg.sleep_on_exit {
                    sleep_display(&mut p, connected_protocol);
                }
                connected_port_name = None;
                prev_fb = None;
            }
            {
                let mut st = shared.state.lock().unwrap();
                if st.status != ConnectionState::Idle || st.status_detail != "Disabled" {
                    st.status = ConnectionState::Idle;
                    st.active_port = None;
                    st.status_detail = "Disabled".to_owned();
                    st.consecutive_disconnects = 0;
                    st.dirty_view = true;
                }
            }
            let st = shared.state.lock().unwrap();
            let _ = shared
                .wake
                .wait_timeout(st, Duration::from_millis(500))
                .unwrap();
            continue;
        }

        // Handle explicit reconnect / clear / brightness / test commands.
        let mut force_reconnect = false;
        let mut send_test = false;
        let mut send_clear_sleep = false;
        let mut apply_brightness = false;
        for cmd in cmds {
            match cmd {
                WorkerCommand::Reconnect => force_reconnect = true,
                WorkerCommand::TestFrame => send_test = true,
                WorkerCommand::ClearSleep => send_clear_sleep = true,
                WorkerCommand::ApplyBrightness => apply_brightness = true,
                WorkerCommand::ForceFullRedraw => prev_fb = None,
            }
        }

        if force_reconnect {
            if let Some(mut p) = port_handle.take()
                && cfg.sleep_on_exit
            {
                sleep_display(&mut p, connected_protocol);
            }
            connected_port_name = None;
            prev_fb = None;
            backoff_secs = 1;
            next_connect_at = Instant::now();
        }

        // Open serial port if not connected yet.
        if port_handle.is_none() && Instant::now() >= next_connect_at {
            let discovered = {
                let st = shared.state.lock().unwrap();
                st.detected_ports.clone()
            };
            if let Some(target_port) = resolve_port(&cfg.port, &discovered) {
                match SerialPort::open(&target_port, DEFAULT_BAUD) {
                    Ok(mut sp) => {
                        let init_res = if cfg.protocol == Protocol::TuringA {
                            sp.write_all(&turing::cmd_screen_on())
                                .and_then(|()| {
                                    sp.write_all(&turing::cmd_set_orientation(cfg.orientation))
                                })
                                .and_then(|()| {
                                    sp.write_all(&turing::cmd_set_brightness(cfg.brightness))
                                })
                                .and_then(|()| sp.write_all(&turing::cmd_clear()))
                                .and_then(|()| sp.flush())
                        } else {
                            Ok(())
                        };
                        match init_res {
                            Ok(()) => {
                                port_handle = Some(sp);
                                connected_port_name = Some(target_port.clone());
                                connected_protocol = cfg.protocol;
                                prev_fb = None;
                                backoff_secs = 1;
                                last_frame_at = Instant::now() - Duration::from_secs(10);
                                let mut st = shared.state.lock().unwrap();
                                st.status = ConnectionState::Connected;
                                st.active_port = Some(target_port);
                                st.status_detail = "Ready".to_owned();
                                st.consecutive_disconnects = 0;
                                st.dirty_view = true;
                            }
                            Err(e) => {
                                let mut st = shared.state.lock().unwrap();
                                st.status = ConnectionState::Error;
                                st.active_port = Some(target_port);
                                st.status_detail = format!("Init failed: {e}");
                                st.consecutive_disconnects =
                                    st.consecutive_disconnects.saturating_add(1);
                                st.dirty_view = true;
                                next_connect_at =
                                    Instant::now() + Duration::from_secs(backoff_secs);
                                backoff_secs = (backoff_secs * 2).min(15);
                            }
                        }
                    }
                    Err(e) => {
                        let mut st = shared.state.lock().unwrap();
                        st.status = ConnectionState::Error;
                        st.active_port = Some(target_port);
                        st.status_detail = format!("Open failed: {e}");
                        st.consecutive_disconnects = st.consecutive_disconnects.saturating_add(1);
                        st.dirty_view = true;
                        next_connect_at = Instant::now() + Duration::from_secs(backoff_secs);
                        backoff_secs = (backoff_secs * 2).min(15);
                    }
                }
            } else {
                let mut st = shared.state.lock().unwrap();
                if st.status != ConnectionState::Idle || st.status_detail != "No USB display" {
                    st.status = ConnectionState::Idle;
                    st.active_port = None;
                    st.status_detail = "No USB display".to_owned();
                    st.dirty_view = true;
                }
                next_connect_at = Instant::now() + Duration::from_secs(2);
            }
        }

        // Drive the connected display.
        if let Some(sp) = port_handle.as_mut() {
            let mut io_err: Option<io::Error> = None;

            if apply_brightness
                && cfg.protocol == Protocol::TuringA
                && let Err(e) = sp
                    .write_all(&turing::cmd_set_brightness(cfg.brightness))
                    .and_then(|()| sp.flush())
            {
                io_err = Some(e);
            }

            if io_err.is_none() && send_clear_sleep && cfg.protocol == Protocol::TuringA {
                if let Err(e) = sp
                    .write_all(&turing::cmd_clear())
                    .and_then(|()| sp.write_all(&turing::cmd_screen_off()))
                    .and_then(|()| sp.flush())
                {
                    io_err = Some(e);
                } else {
                    prev_fb = None;
                    let mut st = shared.state.lock().unwrap();
                    st.status_detail = "Sleeping".to_owned();
                    st.dirty_view = true;
                }
            }

            if io_err.is_none() && send_test {
                match cfg.protocol {
                    Protocol::TuringA => {
                        let fb = turing::render_test_frame(cfg.theme, cfg.orientation);
                        let full = framebuffer::Rect::new(0, 0, fb.width, fb.height);
                        let res = sp.write_all(&turing::cmd_screen_on()).and_then(|()| {
                            if let Some(pkt) = turing::encode_bitmap_rect(&fb, full) {
                                sp.write_all(&pkt)?;
                            }
                            sp.flush()
                        });
                        if let Err(e) = res {
                            io_err = Some(e);
                        } else {
                            prev_fb = Some(fb);
                            let mut st = shared.state.lock().unwrap();
                            st.frames_sent = st.frames_sent.saturating_add(1);
                            st.status_detail = "Test frame".to_owned();
                            st.dirty_view = true;
                            last_frame_at = Instant::now();
                        }
                    }
                    Protocol::JsonLine => {
                        let line = json_serial::format_json_line(&telemetry, unix_timestamp_secs());
                        if let Err(e) = sp.write_all(line.as_bytes()).and_then(|()| sp.flush()) {
                            io_err = Some(e);
                        } else {
                            let mut st = shared.state.lock().unwrap();
                            st.frames_sent = st.frames_sent.saturating_add(1);
                            st.status_detail = "Test JSON sent".to_owned();
                            st.dirty_view = true;
                            last_frame_at = Instant::now();
                        }
                    }
                }
            }

            let interval = Duration::from_millis(cfg.refresh_ms.max(250));
            if io_err.is_none() && !send_clear_sleep && last_frame_at.elapsed() >= interval {
                let next_frame_num = {
                    let st = shared.state.lock().unwrap();
                    st.frames_sent.saturating_add(1)
                };
                match cfg.protocol {
                    Protocol::TuringA => {
                        let fb = turing::render_dashboard(
                            &telemetry,
                            cfg.theme,
                            cfg.orientation,
                            next_frame_num,
                        );
                        let rects = match &prev_fb {
                            Some(prev) => fb.diff_rects(prev),
                            None => vec![framebuffer::Rect::new(0, 0, fb.width, fb.height)],
                        };
                        let mut res = Ok(());
                        for rect in rects {
                            if let Some(pkt) = turing::encode_bitmap_rect(&fb, rect) {
                                res = sp.write_all(&pkt);
                                if res.is_err() {
                                    break;
                                }
                            }
                        }
                        if res.is_ok() {
                            res = sp.flush();
                        }
                        if let Err(e) = res {
                            io_err = Some(e);
                        } else {
                            prev_fb = Some(fb);
                            let mut st = shared.state.lock().unwrap();
                            st.frames_sent = next_frame_num;
                            st.status_detail = "Streaming".to_owned();
                            st.dirty_view = true;
                            last_frame_at = Instant::now();
                        }
                    }
                    Protocol::JsonLine => {
                        let line = json_serial::format_json_line(&telemetry, unix_timestamp_secs());
                        if let Err(e) = sp.write_all(line.as_bytes()).and_then(|()| sp.flush()) {
                            io_err = Some(e);
                        } else {
                            let mut st = shared.state.lock().unwrap();
                            st.frames_sent = next_frame_num;
                            st.status_detail = "JSON streaming".to_owned();
                            st.dirty_view = true;
                            last_frame_at = Instant::now();
                        }
                    }
                }
            }

            if let Some(err) = io_err {
                port_handle = None;
                prev_fb = None;
                let mut st = shared.state.lock().unwrap();
                st.status = ConnectionState::Error;
                st.active_port = connected_port_name.clone();
                st.status_detail = format!("Write error: {err}");
                st.consecutive_disconnects = st.consecutive_disconnects.saturating_add(1);
                st.dirty_view = true;
                next_connect_at = Instant::now() + Duration::from_secs(backoff_secs);
                backoff_secs = (backoff_secs * 2).min(15);
            }
        }

        let st = shared.state.lock().unwrap();
        let wait_ms = cfg.refresh_ms.clamp(100, 500);
        let _ = shared
            .wake
            .wait_timeout(st, Duration::from_millis(wait_ms))
            .unwrap();
    }
}

fn main() {
    let shared = Shared::new();
    let worker_shared = Arc::clone(&shared);
    let worker = thread::spawn(move || worker_loop(worker_shared));

    let (tx, rx) = mpsc::channel::<String>();
    thread::spawn(move || {
        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(l) => {
                    if tx.send(l).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let mut app = App::new(Arc::clone(&shared));

    loop {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(line) => {
                app.handle_line(&line, &mut out);
                app.sync_alert_and_view(&mut out, false);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let periodic = app.visible && app.last_render.elapsed() >= Duration::from_secs(1);
                app.sync_alert_and_view(&mut out, periodic);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break;
            }
        }
    }

    {
        let mut st = shared.state.lock().unwrap();
        st.shutdown = true;
    }
    shared.notify();
    let _ = worker.join();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framebuffer::{Framebuffer, Rect, rgb565};
    use crate::model::{Orientation, Telemetry, Theme};

    #[test]
    fn turing_command_packet_encoding() {
        assert_eq!(turing::cmd_reset(), [0, 0, 0, 0, 0, turing::CMD_RESET]);
        assert_eq!(turing::cmd_clear(), [0, 0, 0, 0, 0, turing::CMD_CLEAR]);
        assert_eq!(
            turing::cmd_screen_off(),
            [0, 0, 0, 0, 0, turing::CMD_SCREEN_OFF]
        );
        assert_eq!(
            turing::cmd_screen_on(),
            [0, 0, 0, 0, 0, turing::CMD_SCREEN_ON]
        );

        // Verify coordinate bit-packing for DISPLAY_BITMAP (x=10, y=20, ex=319, ey=479)
        let pkt = turing::encode_command(turing::CMD_DISPLAY_BITMAP, 10, 20, 319, 479);
        assert_eq!(pkt[5], 197);
        let dec_x = ((pkt[0] as u16) << 2) | ((pkt[1] as u16) >> 6);
        let dec_y = (((pkt[1] as u16) & 0x3F) << 4) | ((pkt[2] as u16) >> 4);
        let dec_ex = (((pkt[2] as u16) & 0x0F) << 6) | ((pkt[3] as u16) >> 2);
        let dec_ey = (((pkt[3] as u16) & 0x03) << 8) | (pkt[4] as u16);
        assert_eq!((dec_x, dec_y, dec_ex, dec_ey), (10, 20, 319, 479));
    }

    #[test]
    fn turing_brightness_inverted_mapping() {
        assert_eq!(turing::brightness_pct_to_level(100), 0);
        assert_eq!(turing::brightness_pct_to_level(0), 255);
        assert_eq!(turing::brightness_pct_to_level(50), 128);
        let pkt = turing::cmd_set_brightness(100);
        assert_eq!(pkt, [0, 0, 0, 0, 0, turing::CMD_SET_BRIGHTNESS]);
    }

    #[test]
    fn turing_orientation_packet() {
        let p = turing::cmd_set_orientation(Orientation::Portrait);
        assert_eq!(p[5], turing::CMD_SET_ORIENTATION);
        assert_eq!(p[6], 100);
        assert_eq!(u16::from_be_bytes([p[7], p[8]]), 320);
        assert_eq!(u16::from_be_bytes([p[9], p[10]]), 480);

        let l = turing::cmd_set_orientation(Orientation::Landscape);
        assert_eq!(l[5], turing::CMD_SET_ORIENTATION);
        assert_eq!(l[6], 102);
        assert_eq!(u16::from_be_bytes([l[7], l[8]]), 480);
        assert_eq!(u16::from_be_bytes([l[9], l[10]]), 320);
    }

    #[test]
    fn rgb565_packing_and_font_rendering() {
        assert_eq!(rgb565(255, 0, 0), 0xF800);
        assert_eq!(rgb565(0, 255, 0), 0x07E0);
        assert_eq!(rgb565(0, 0, 255), 0x001F);
        assert_eq!(rgb565(255, 255, 255), 0xFFFF);
        assert_eq!(rgb565(0, 0, 0), 0x0000);

        let mut fb = Framebuffer::new(64, 32, 0);
        let fg = rgb565(255, 255, 255);
        fb.draw_text(2, 2, "0A%", 2, fg);
        let lit = fb.pixels.iter().filter(|&&p| p == fg).count();
        assert!(
            lit > 40,
            "expected scaled 5x7 glyphs to light pixels, got {lit}"
        );
    }

    #[test]
    fn dirty_rect_clipping_and_diffing() {
        assert_eq!(
            Rect::new(300, 470, 50, 50).clip(320, 480),
            Some(Rect::new(300, 470, 20, 10))
        );
        assert_eq!(Rect::new(320, 0, 10, 10).clip(320, 480), None);
        assert_eq!(Rect::new(0, 0, 0, 10).clip(320, 480), None);

        let prev = Framebuffer::new(80, 60, 0);
        let mut curr = prev.clone();
        curr.fill_rect(Rect::new(10, 12, 20, 8), rgb565(255, 128, 0));
        curr.fill_rect(Rect::new(40, 45, 15, 6), rgb565(0, 255, 128));

        let rects = curr.diff_rects(&prev);
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0], Rect::new(10, 12, 20, 8));
        assert_eq!(rects[1], Rect::new(40, 45, 15, 6));

        let pkt = turing::encode_bitmap_rect(&curr, rects[0]).unwrap();
        assert_eq!(pkt.len(), 6 + 20 * 8 * 2);
        assert_eq!(pkt[5], turing::CMD_DISPLAY_BITMAP);
    }

    #[test]
    fn json_line_formatting_and_escaping() {
        assert_eq!(
            json_serial::escape_json_str("a\"b\\c\nd\t"),
            "a\\\"b\\\\c\\nd\\t"
        );

        let mut tel = Telemetry::default();
        tel.ingest("@cpu.temp", 61.5, "C");
        tel.ingest("@cpu.load", 42.0, "pct");
        tel.ingest("@gpu.temp", 68.0, "C");
        tel.ingest("@gpu.load", 78.0, "pct");
        tel.ingest("@ram.pct", 51.2, "pct");

        let line = json_serial::format_json_line(&tel, 1_700_000_000);
        assert!(line.ends_with('\n'));
        assert!(line.contains("\"cpu_temp\":61.5"));
        assert!(line.contains("\"cpu_load\":42.0"));
        assert!(line.contains("\"gpu_temp\":68.0"));
        assert!(line.contains("\"gpu_load\":78.0"));
        assert!(line.contains("\"ram_pct\":51.2"));
        assert!(line.contains("\"ts\":1700000000"));
    }

    #[test]
    fn protocol_v2_and_v1_frame_emission() {
        // Protocol v2
        let shared = Shared::new();
        let mut app = App::new(Arc::clone(&shared));
        let mut out = Vec::new();
        app.handle_line("hello\t2", &mut out);
        app.handle_line("ready", &mut out);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("hello\t2\tUSB LCD\t"));
        assert!(text.contains("sub\t@cpu.temp\n"));
        assert!(text.contains("field\tenabled\tbool\tEnable USB LCD\t0\t"));
        assert!(text.contains("head\tidle\tUSB LCD Waiting\n"));
        assert!(text.contains("select\tport\t0\tauto=Auto"));
        assert!(text.contains("bar\tBrightness\t0.75\t75%\taccent\n"));
        assert!(text.contains("button\ttest_frame\tTest frame\toff\n"));
        assert!(text.contains("val\tconnected\tConnected\t\t0\n"));

        // Protocol v1 fallback
        let shared_v1 = Shared::new();
        let mut app_v1 = App::new(Arc::clone(&shared_v1));
        let mut out_v1 = Vec::new();
        app_v1.handle_line("hello\t1", &mut out_v1);
        app_v1.handle_line("ready", &mut out_v1);
        let text_v1 = String::from_utf8(out_v1).unwrap();
        assert!(text_v1.contains("hello\t1\tUSB LCD\t"));
        assert!(!text_v1.contains("sub\t"));
        assert!(!text_v1.contains("select\t"));
        assert!(!text_v1.contains("bar\t"));
        assert!(text_v1.contains("line\t75%\tBrightness\n"));
    }

    #[test]
    fn turing_dashboard_renders_both_orientations_and_themes() {
        let mut tel = Telemetry::default();
        tel.ingest("@cpu.temp", 55.0, "C");
        tel.ingest("@cpu.load", 35.0, "pct");
        tel.ingest("@gpu.temp", 62.0, "C");
        tel.ingest("@gpu.load", 80.0, "pct");
        tel.ingest("@ram.used", 16.0, "GB");
        tel.ingest("@ram.total", 32.0, "GB");
        assert_eq!(tel.ram_pct, Some(50.0));

        for theme in [Theme::Dark, Theme::Amber, Theme::Cyan] {
            for orient in [Orientation::Portrait, Orientation::Landscape] {
                let fb = turing::render_dashboard(&tel, theme, orient, 42);
                assert_eq!((fb.width, fb.height), orient.dimensions());
                let test_fb = turing::render_test_frame(theme, orient);
                assert_eq!((test_fb.width, test_fb.height), orient.dimensions());
            }
        }
    }
}
