use std::io::{self, Write};

use crate::model::{Config, ConnectionState, EXT_NAME, EXT_VERSION, Protocol, SharedState, Theme};

/// Sanitize a protocol field to ASCII-only without tabs or newlines.
pub fn clean_field(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\t' | '\r' | '\n' => ' ',
            c if c.is_ascii() && !c.is_ascii_control() => c,
            _ => '?',
        })
        .collect()
}

pub fn write_msg(out: &mut impl Write, parts: &[&str]) -> io::Result<()> {
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            out.write_all(b"\t")?;
        }
        let cleaned = clean_field(p);
        out.write_all(cleaned.as_bytes())?;
    }
    out.write_all(b"\n")?;
    out.flush()
}

pub fn send_hello(out: &mut impl Write, proto_ver: u8) -> io::Result<()> {
    let ver = if proto_ver >= 2 { "2" } else { "1" };
    write_msg(out, &["hello", ver, EXT_NAME, EXT_VERSION])
}

pub fn send_subscriptions(out: &mut impl Write, proto_ver: u8) -> io::Result<()> {
    if proto_ver < 2 {
        return Ok(());
    }
    for pat in [
        "@cpu.temp",
        "@cpu.load",
        "@cpu.power",
        "@gpu.temp",
        "@gpu.load",
        "@gpu.power",
        "@ram.pct",
        "@ram.used",
        "@ram.total",
        "*",
    ] {
        write_msg(out, &["sub", pat])?;
    }
    Ok(())
}

pub fn send_fields(out: &mut impl Write, cfg: &Config) -> io::Result<()> {
    write_msg(out, &["fields"])?;
    write_msg(
        out,
        &[
            "field",
            "enabled",
            "bool",
            "Enable USB LCD",
            if cfg.enabled { "1" } else { "0" },
            "",
            "Off by default so Mapulse never opens serial ports until enabled",
        ],
    )?;
    write_msg(
        out,
        &[
            "field",
            "port",
            "text",
            "Serial port",
            &cfg.port,
            "",
            "auto, COM3, /dev/ttyACM0, or /dev/ttyUSB0",
        ],
    )?;
    write_msg(
        out,
        &[
            "field",
            "protocol",
            "choice",
            "Protocol",
            cfg.protocol.as_str(),
            "turing_a=Turing Smart Screen Rev A|json_line=Generic JSON Serial",
            "Display protocol over 115200 8N1 serial",
        ],
    )?;
    write_msg(
        out,
        &[
            "field",
            "theme",
            "choice",
            "Theme",
            cfg.theme.as_str(),
            "dark=Dark|amber=Amber|cyan=Cyan",
            "Color palette for Turing Rev A display",
        ],
    )?;
    write_msg(
        out,
        &[
            "field",
            "orientation",
            "choice",
            "Orientation",
            cfg.orientation.as_str(),
            "portrait=Portrait (320x480)|landscape=Landscape (480x320)",
            "Screen orientation for Turing Rev A",
        ],
    )?;
    let bright = cfg.brightness.to_string();
    write_msg(
        out,
        &[
            "field",
            "brightness",
            "text",
            "Brightness (%)",
            &bright,
            "",
            "Backlight level 0 to 100",
        ],
    )?;
    let refresh = cfg.refresh_ms.to_string();
    write_msg(
        out,
        &[
            "field",
            "refresh_ms",
            "choice",
            "Refresh interval",
            &refresh,
            "500=500 ms|1000=1000 ms|2000=2000 ms",
            "Frame or telemetry update interval",
        ],
    )?;
    write_msg(
        out,
        &[
            "field",
            "sleep_on_exit",
            "bool",
            "Sleep on exit",
            if cfg.sleep_on_exit { "1" } else { "0" },
            "",
            "Clear and turn off screen when disabled or exiting",
        ],
    )
}

pub fn send_values(out: &mut impl Write, st: &SharedState) -> io::Result<()> {
    let connected = if st.status == ConnectionState::Connected {
        "1"
    } else {
        "0"
    };
    let frames = st.frames_sent.to_string();
    let bright = st.config.brightness.to_string();
    write_msg(out, &["val", "connected", "Connected", "", connected])?;
    write_msg(out, &["val", "frames", "Frames", "", &frames])?;
    write_msg(
        out,
        &["val", "brightness_pct", "Brightness", "pct", &bright],
    )
}

pub fn desired_alert(st: &SharedState) -> Option<(String, String, String)> {
    if st.config.enabled && st.consecutive_disconnects >= 2 {
        let port = st.active_port.as_deref().unwrap_or(st.config.port.as_str());
        Some((
            "warn".to_owned(),
            "USB LCD disconnected".to_owned(),
            format!(
                "{} failed {} times ({})",
                port, st.consecutive_disconnects, st.status_detail
            ),
        ))
    } else {
        None
    }
}

pub fn build_port_select(st: &SharedState) -> (usize, String) {
    let mut opts: Vec<(String, String)> = vec![("auto".to_owned(), "Auto".to_owned())];
    for p in &st.detected_ports {
        opts.push((p.clone(), p.clone()));
    }
    if !st.config.port.eq_ignore_ascii_case("auto")
        && !opts.iter().any(|(v, _)| v == &st.config.port)
    {
        opts.push((st.config.port.clone(), st.config.port.clone()));
    }
    let selected = opts
        .iter()
        .position(|(v, _)| v.eq_ignore_ascii_case(&st.config.port))
        .unwrap_or(0);
    let encoded = opts
        .iter()
        .map(|(v, l)| format!("{v}={l}"))
        .collect::<Vec<_>>()
        .join("|");
    (selected, encoded)
}

pub fn send_view(out: &mut impl Write, proto_ver: u8, st: &SharedState) -> io::Result<()> {
    write_msg(out, &["begin"])?;

    let (head_tone, head_text) = match st.status {
        ConnectionState::Connected => ("ok", "USB LCD Connected"),
        ConnectionState::Error => ("warn", "USB LCD Error"),
        ConnectionState::Idle => ("idle", "USB LCD Waiting"),
    };
    write_msg(out, &["head", head_tone, head_text])?;

    if proto_ver >= 2 {
        let (port_idx, port_opts) = build_port_select(st);
        let port_idx_s = port_idx.to_string();
        write_msg(out, &["select", "port", &port_idx_s, &port_opts])?;

        let proto_idx = match st.config.protocol {
            Protocol::TuringA => "0",
            Protocol::JsonLine => "1",
        };
        write_msg(
            out,
            &[
                "select",
                "protocol",
                proto_idx,
                "turing_a=Turing Rev A|json_line=JSON Serial",
            ],
        )?;

        let theme_idx = match st.config.theme {
            Theme::Dark => "0",
            Theme::Amber => "1",
            Theme::Cyan => "2",
        };
        write_msg(
            out,
            &[
                "select",
                "theme",
                theme_idx,
                "dark=Dark|amber=Amber|cyan=Cyan",
            ],
        )?;

        let frac = format!("{:.2}", (st.config.brightness as f32) / 100.0);
        let pct_label = format!("{}%", st.config.brightness);
        write_msg(out, &["bar", "Brightness", &frac, &pct_label, "accent"])?;
    } else {
        let bright_line = format!("{}%", st.config.brightness);
        write_msg(out, &["line", &bright_line, "Brightness"])?;
    }

    let port_display = if !st.config.enabled {
        "Disabled (turn on in Settings)".to_owned()
    } else if let Some(active) = &st.active_port {
        active.clone()
    } else if st.detected_ports.is_empty() {
        "No USB display".to_owned()
    } else {
        st.config.port.clone()
    };
    write_msg(out, &["line", &port_display, "Port"])?;

    let mode_line = match st.config.protocol {
        Protocol::TuringA => format!(
            "{} / {}",
            st.config.protocol.label(),
            st.config.orientation.label()
        ),
        Protocol::JsonLine => format!("{} / 115200 8N1", st.config.protocol.label()),
    };
    write_msg(out, &["line", &mode_line, "Mode"])?;

    let frames_line = format!("{} ({})", st.frames_sent, st.status_detail);
    write_msg(out, &["line", &frames_line, "Frames"])?;

    let btn_style = if st.config.enabled { "normal" } else { "off" };
    write_msg(out, &["button", "test_frame", "Test frame", btn_style])?;
    write_msg(out, &["button", "clear_sleep", "Clear / Sleep", btn_style])?;
    write_msg(out, &["button", "reconnect", "Reconnect", btn_style])?;

    write_msg(out, &["end"])
}
