use std::io::{self, Write};

use crate::format::{format_preview, sanitize_ascii_single_line};
use crate::model::{AppState, BackendState, Config, Preset};

const EXT_NAME: &str = "In-Game OSD";
const EXT_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn sanitize_field(s: &str) -> String {
    sanitize_ascii_single_line(s)
}

pub fn write_msg(out: &mut impl Write, fields: &[&str]) -> io::Result<()> {
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            out.write_all(b"\t")?;
        }
        let clean = sanitize_field(f);
        out.write_all(clean.as_bytes())?;
    }
    out.write_all(b"\n")?;
    out.flush()
}

pub fn send_hello(out: &mut impl Write, proto_ver: u32) -> io::Result<()> {
    let ver = if proto_ver >= 2 { "2" } else { "1" };
    write_msg(out, &["hello", ver, EXT_NAME, EXT_VERSION])
}

pub fn send_fields(out: &mut impl Write, cfg: &Config) -> io::Result<()> {
    write_msg(out, &["fields"])?;
    write_msg(
        out,
        &[
            "field",
            "enabled",
            "bool",
            "Enable OSD",
            if cfg.enabled { "1" } else { "0" },
            "",
            "Push live Mapulse sensors to RTSS (Windows) or MangoHud (Linux).",
        ],
    )?;
    write_msg(
        out,
        &[
            "field",
            "preset",
            "choice",
            "Layout preset",
            cfg.preset.key(),
            Preset::options_str(),
            "Choose a built-in OSD layout or use a custom template.",
        ],
    )?;
    let refresh_str = cfg.refresh_ms.to_string();
    write_msg(
        out,
        &[
            "field",
            "refresh_ms",
            "choice",
            "Refresh interval",
            &refresh_str,
            "250=250 ms|500=500 ms|1000=1000 ms|2000=2000 ms",
            "How often the OSD output is refreshed.",
        ],
    )?;
    write_msg(
        out,
        &[
            "field",
            "rtss_owner",
            "text",
            "RTSS slot owner",
            &cfg.rtss_owner,
            "",
            "Owner ID used to claim a dedicated RTSS shared memory slot on Windows.",
        ],
    )?;
    write_msg(
        out,
        &[
            "field",
            "custom_template",
            "text",
            "Custom template",
            &cfg.custom_template,
            "",
            "Used with Custom preset. Placeholders: {@cpu.temp}, {@gpu.load}, {@ram.used}; use \\n for new lines.",
        ],
    )?;
    write_msg(
        out,
        &[
            "field",
            "rtss_colors",
            "bool",
            "RTSS color tags",
            if cfg.rtss_colors { "1" } else { "0" },
            "",
            "Wrap labels and warm temps in RTSS <C0>/<C1>/<C2> color tags.",
        ],
    )?;
    Ok(())
}

pub fn send_subscriptions(out: &mut impl Write, proto_ver: u32, cfg: &Config) -> io::Result<()> {
    if proto_ver < 2 {
        return Ok(());
    }
    write_msg(out, &["unsub", "*"])?;
    for pat in cfg.subscription_patterns() {
        write_msg(out, &["sub", &pat])?;
    }
    Ok(())
}

pub fn send_values(out: &mut impl Write, state: &AppState) -> io::Result<()> {
    let active = if state.is_active() { "1" } else { "0" };
    let updates = state.updates.to_string();
    let sensors = state.readings.len().to_string();
    write_msg(out, &["val", "active", "OSD Active", "", active])?;
    write_msg(out, &["val", "updates", "OSD Updates", "", &updates])?;
    write_msg(out, &["val", "sensors", "OSD Sensors", "", &sensors])?;
    Ok(())
}

pub fn send_tile_view(out: &mut impl Write, state: &AppState, proto_ver: u32) -> io::Result<()> {
    send_values(out, state)?;
    write_msg(out, &["begin"])?;

    let backend_name = state.backend_kind.clone().name();
    let (tone, head_text) = if !state.config.enabled {
        ("idle", "OSD Disabled".to_string())
    } else {
        match &state.backend_state {
            BackendState::Active { .. } => ("ok", format!("OSD Active ({backend_name})")),
            BackendState::Waiting(_) => ("idle", "OSD Waiting".to_string()),
            BackendState::Disabled => ("idle", "OSD Disabled".to_string()),
        }
    };
    write_msg(out, &["head", tone, &head_text])?;

    if proto_ver >= 2 {
        let idx = state.config.preset.index().to_string();
        write_msg(out, &["select", "preset", &idx, Preset::options_str()])?;
    } else {
        write_msg(out, &["line", "Preset", state.config.preset.label()])?;
    }

    match &state.backend_state {
        BackendState::Active { detail, location } => {
            write_msg(out, &["line", "Backend", detail])?;
            write_msg(out, &["line", "Target", location])?;
        }
        BackendState::Waiting(reason) => {
            write_msg(out, &["line", "Backend", reason])?;
        }
        BackendState::Disabled => {
            write_msg(out, &["line", "Backend", "Paused (OSD cleared)"])?;
        }
    }

    let preview = format_preview(&state.last_preview);
    write_msg(out, &["line", "Preview", &preview])?;

    let toggle_label = if state.config.enabled {
        "Disable"
    } else {
        "Enable"
    };
    let toggle_style = if state.config.enabled {
        "normal"
    } else {
        "primary"
    };
    write_msg(out, &["button", "toggle", toggle_label, toggle_style])?;
    write_msg(out, &["button", "clear", "Clear OSD", "normal"])?;
    write_msg(out, &["end"])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BackendKind, ingest_reading};

    #[test]
    fn emits_v2_and_v1_tile_views_strict_ascii() {
        let mut st = AppState::new(BackendKind::Rtss);
        st.backend_state = BackendState::Active {
            detail: "RTSS v2.20".to_string(),
            location: "Mapulse (slot 1)".to_string(),
        };
        st.last_preview = "CPU 42% 61C | GPU 78% 68C".to_string();
        st.updates = 5;
        ingest_reading(&mut st, &["reading", "@cpu.temp", "61", "C"]);

        let mut v2 = Vec::new();
        send_tile_view(&mut v2, &st, 2).unwrap();
        let s2 = String::from_utf8(v2).unwrap();
        assert!(s2.is_ascii());
        assert!(s2.contains("val\tactive\tOSD Active\t\t1\n"));
        assert!(s2.contains("val\tupdates\tOSD Updates\t\t5\n"));
        assert!(s2.contains("val\tsensors\tOSD Sensors\t\t1\n"));
        assert!(s2.contains("head\tok\tOSD Active (RTSS)\n"));
        assert!(s2.contains("select\tpreset\t0\tcompact=Compact|"));
        assert!(s2.contains("button\ttoggle\tDisable\tnormal\n"));
        assert!(s2.contains("button\tclear\tClear OSD\tnormal\n"));

        let mut v1 = Vec::new();
        send_tile_view(&mut v1, &st, 1).unwrap();
        let s1 = String::from_utf8(v1).unwrap();
        assert!(s1.is_ascii());
        assert!(!s1.contains("select\t"));
        assert!(s1.contains("line\tPreset\tCompact\n"));
    }

    #[test]
    fn hello_falls_back_to_v1_when_host_is_v1() {
        let mut buf = Vec::new();
        send_hello(&mut buf, 1).unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.starts_with("hello\t1\tIn-Game OSD\t"));

        let mut buf2 = Vec::new();
        send_hello(&mut buf2, 2).unwrap();
        let s2 = String::from_utf8(buf2).unwrap();
        assert!(s2.starts_with("hello\t2\tIn-Game OSD\t"));
    }

    #[test]
    fn emits_mangohud_waiting_and_disabled_states() {
        let mut st = AppState::new(BackendKind::MangoHud);
        st.backend_state = BackendState::Active {
            detail: "MangoHud".to_string(),
            location: "/tmp/mapulse-osd.txt".to_string(),
        };
        let mut buf = Vec::new();
        send_tile_view(&mut buf, &st, 2).unwrap();
        assert!(
            String::from_utf8(buf)
                .unwrap()
                .contains("head\tok\tOSD Active (MangoHud)\n")
        );

        st.backend_state = BackendState::Waiting("RTSS not running".to_string());
        let mut buf2 = Vec::new();
        send_tile_view(&mut buf2, &st, 2).unwrap();
        assert!(
            String::from_utf8(buf2)
                .unwrap()
                .contains("head\tidle\tOSD Waiting\n")
        );

        st.config.enabled = false;
        let mut buf3 = Vec::new();
        send_tile_view(&mut buf3, &st, 2).unwrap();
        assert!(
            String::from_utf8(buf3)
                .unwrap()
                .contains("head\tidle\tOSD Disabled\n")
        );
    }
}
