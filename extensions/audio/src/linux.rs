//! Linux audio backend: prefers PipeWire (`wpctl`) and falls back to PulseAudio (`pactl`).

use std::process::Command;

use crate::model::AudioSnapshot;
use crate::parse::{
    parse_pactl_devices, parse_pactl_mute, parse_pactl_short_devices, parse_pactl_volume,
    parse_wpctl_status, parse_wpctl_volume,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Wpctl,
    Pactl,
    None,
}

pub struct Backend {
    tool: Tool,
}

impl Backend {
    pub fn new() -> Self {
        Self {
            tool: detect_tool(),
        }
    }

    pub fn snapshot(&self, include_output: bool, include_input: bool) -> AudioSnapshot {
        match self.tool {
            Tool::Wpctl => snapshot_wpctl(include_output, include_input),
            Tool::Pactl => snapshot_pactl(include_output, include_input),
            Tool::None => AudioSnapshot {
                available: false,
                status_note: "wpctl / pactl not found".into(),
                ..Default::default()
            },
        }
    }

    pub fn set_volume(&self, pct: u8) -> bool {
        let arg = format!("{}%", pct.min(100));
        match self.tool {
            Tool::Wpctl => run_ok("wpctl", &["set-volume", "@DEFAULT_AUDIO_SINK@", &arg]),
            Tool::Pactl => run_ok("pactl", &["set-sink-volume", "@DEFAULT_SINK@", &arg]),
            Tool::None => false,
        }
    }

    pub fn toggle_mute(&self) -> bool {
        match self.tool {
            Tool::Wpctl => run_ok("wpctl", &["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"]),
            Tool::Pactl => run_ok("pactl", &["set-sink-mute", "@DEFAULT_SINK@", "toggle"]),
            Tool::None => false,
        }
    }

    pub fn set_default_output(&self, device_id: &str) -> bool {
        if device_id.is_empty() {
            return false;
        }
        match self.tool {
            Tool::Wpctl => run_ok("wpctl", &["set-default", device_id]),
            Tool::Pactl => run_ok("pactl", &["set-default-sink", device_id]),
            Tool::None => false,
        }
    }

    pub fn set_default_input(&self, device_id: &str) -> bool {
        if device_id.is_empty() {
            return false;
        }
        match self.tool {
            Tool::Wpctl => run_ok("wpctl", &["set-default", device_id]),
            Tool::Pactl => run_ok("pactl", &["set-default-source", device_id]),
            Tool::None => false,
        }
    }
}

fn detect_tool() -> Tool {
    if run_output("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"]).is_some() {
        return Tool::Wpctl;
    }
    if run_output("pactl", &["get-sink-volume", "@DEFAULT_SINK@"]).is_some() {
        return Tool::Pactl;
    }
    if run_ok("wpctl", &["--version"]) {
        return Tool::Wpctl;
    }
    if run_ok("pactl", &["--version"]) {
        return Tool::Pactl;
    }
    Tool::None
}

fn run_output(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

fn run_ok(cmd: &str, args: &[&str]) -> bool {
    Command::new(cmd)
        .args(args)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn snapshot_wpctl(include_output: bool, include_input: bool) -> AudioSnapshot {
    let Some(vol_out) = run_output("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"]) else {
        return AudioSnapshot {
            available: false,
            status_note: "No active audio sink".into(),
            ..Default::default()
        };
    };
    let Some((volume_pct, muted)) = parse_wpctl_volume(&vol_out) else {
        return AudioSnapshot {
            available: false,
            status_note: "Could not read volume".into(),
            ..Default::default()
        };
    };

    let (output_devices, input_devices) = if include_output || include_input {
        let (sinks, sources) = run_output("wpctl", &["status"])
            .map(|s| parse_wpctl_status(&s))
            .unwrap_or_default();
        (
            if include_output { sinks } else { Vec::new() },
            if include_input { sources } else { Vec::new() },
        )
    } else {
        (Vec::new(), Vec::new())
    };

    AudioSnapshot {
        available: true,
        volume_pct,
        muted,
        output_devices,
        input_devices,
        status_note: String::new(),
    }
}

fn snapshot_pactl(include_output: bool, include_input: bool) -> AudioSnapshot {
    let Some(vol_out) = run_output("pactl", &["get-sink-volume", "@DEFAULT_SINK@"]) else {
        return AudioSnapshot {
            available: false,
            status_note: "No active audio sink".into(),
            ..Default::default()
        };
    };
    let Some(volume_pct) = parse_pactl_volume(&vol_out) else {
        return AudioSnapshot {
            available: false,
            status_note: "Could not read volume".into(),
            ..Default::default()
        };
    };
    let muted = run_output("pactl", &["get-sink-mute", "@DEFAULT_SINK@"])
        .and_then(|s| parse_pactl_mute(&s))
        .unwrap_or(false);

    let output_devices = if include_output {
        let def = run_output("pactl", &["get-default-sink"])
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        run_output("pactl", &["list", "sinks"])
            .map(|s| parse_pactl_devices(&s, &def, false))
            .filter(|v| !v.is_empty())
            .or_else(|| {
                run_output("pactl", &["list", "short", "sinks"])
                    .map(|s| parse_pactl_short_devices(&s, &def, false))
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let input_devices = if include_input {
        let def = run_output("pactl", &["get-default-source"])
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        run_output("pactl", &["list", "sources"])
            .map(|s| parse_pactl_devices(&s, &def, true))
            .filter(|v| !v.is_empty())
            .or_else(|| {
                run_output("pactl", &["list", "short", "sources"])
                    .map(|s| parse_pactl_short_devices(&s, &def, true))
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    AudioSnapshot {
        available: true,
        volume_pct,
        muted,
        output_devices,
        input_devices,
        status_note: String::new(),
    }
}
