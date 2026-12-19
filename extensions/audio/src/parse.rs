//! Parsers for Linux `wpctl` (PipeWire) and `pactl` (PulseAudio) CLI outputs.
//! Kept target-independent so unit tests always run on every platform.

#![allow(dead_code)]

use crate::model::{AudioDevice, clamp_volume_pct};

/// Parse `wpctl get-volume @DEFAULT_AUDIO_SINK@` output, e.g.:
/// `Volume: 0.65` or `Volume: 0.65 [MUTED]`.
pub fn parse_wpctl_volume(output: &str) -> Option<(u8, bool)> {
    let line = output.lines().find(|l| l.contains("Volume:"))?;
    let muted = line.contains("[MUTED]");
    let after = line.split("Volume:").nth(1)?.trim();
    let num_str = after.split_whitespace().next()?;
    let val: f32 = num_str.parse().ok()?;
    let pct = clamp_volume_pct((val * 100.0).round() as i32);
    Some((pct, muted))
}

/// Parse `wpctl status` output into `(output_sinks, input_sources)`.
pub fn parse_wpctl_status(output: &str) -> (Vec<AudioDevice>, Vec<AudioDevice>) {
    let mut sinks = Vec::new();
    let mut sources = Vec::new();
    let mut in_audio = false;
    let mut subsection = "";

    for raw in output.lines() {
        if raw.trim().is_empty() {
            continue;
        }
        // Top-level section header has no leading whitespace (e.g. "Audio", "Video", "Settings")
        if !raw.starts_with(char::is_whitespace) {
            in_audio = raw.trim() == "Audio";
            subsection = "";
            continue;
        }
        if !in_audio {
            continue;
        }

        let stripped = strip_tree_prefix(raw);
        if stripped.is_empty() {
            continue;
        }

        if let Some(header) = stripped.strip_suffix(':') {
            let h = header.trim();
            if matches!(
                h,
                "Devices"
                    | "Sinks"
                    | "Sources"
                    | "Filters"
                    | "Streams"
                    | "Sink endpoints"
                    | "Source endpoints"
            ) {
                subsection = h;
                continue;
            }
        }

        if subsection != "Sinks" && subsection != "Sources" {
            continue;
        }

        if let Some(dev) = parse_wpctl_node_line(stripped) {
            if subsection == "Sinks" {
                sinks.push(dev);
            } else {
                sources.push(dev);
            }
        }
    }

    (sinks, sources)
}

fn strip_tree_prefix(line: &str) -> &str {
    line.trim_start_matches(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '\u{2502}' | '\u{251C}' | '\u{2514}' | '\u{2500}' | '|' | '+' | '-'
            )
    })
}

fn parse_wpctl_node_line(line: &str) -> Option<AudioDevice> {
    let (is_default, rest) = if let Some(r) = line.strip_prefix('*') {
        (true, r.trim_start())
    } else {
        (false, line.trim_start())
    };
    let dot = rest.find('.')?;
    let id = rest[..dot].trim();
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let after_dot = rest[dot + 1..].trim();
    let name = match after_dot.find("[vol:") {
        Some(idx) => after_dot[..idx].trim(),
        None => after_dot.trim(),
    };
    if name.is_empty() {
        return None;
    }
    Some(AudioDevice {
        id: id.to_string(),
        name: name.to_string(),
        is_default,
    })
}

/// Parse `pactl get-sink-volume @DEFAULT_SINK@` output, e.g.:
/// `Volume: front-left: 42598 /  65% / -11.24 dB,   front-right: 42598 /  65% / -11.24 dB`.
pub fn parse_pactl_volume(output: &str) -> Option<u8> {
    for token in output.split_whitespace() {
        if let Some(num) = token.strip_suffix('%')
            && let Ok(v) = num.parse::<i32>()
        {
            return Some(clamp_volume_pct(v));
        }
    }
    None
}

/// Parse `pactl get-sink-mute @DEFAULT_SINK@` output, e.g. `Mute: yes` or `Mute: no`.
pub fn parse_pactl_mute(output: &str) -> Option<bool> {
    let lower = output.to_ascii_lowercase();
    if lower.contains("yes") {
        Some(true)
    } else if lower.contains("no") {
        Some(false)
    } else {
        None
    }
}

/// Parse `pactl list sinks` or `pactl list sources` output.
/// When `skip_monitors` is true, ignores `.monitor` loopback sources.
pub fn parse_pactl_devices(
    output: &str,
    default_name: &str,
    skip_monitors: bool,
) -> Vec<AudioDevice> {
    let mut devices = Vec::new();
    let mut cur_name: Option<String> = None;
    let mut cur_desc: Option<String> = None;

    let flush = |devices: &mut Vec<AudioDevice>,
                 cur_name: &mut Option<String>,
                 cur_desc: &mut Option<String>| {
        if let Some(name) = cur_name.take() {
            let desc = cur_desc.take().unwrap_or_else(|| name.clone());
            if !(skip_monitors && name.ends_with(".monitor")) {
                devices.push(AudioDevice {
                    is_default: !default_name.is_empty() && name == default_name,
                    id: name,
                    name: desc,
                });
            }
        } else {
            cur_desc.take();
        }
    };

    for raw in output.lines() {
        let trimmed = raw.trim();
        if raw.starts_with("Sink #") || raw.starts_with("Source #") {
            flush(&mut devices, &mut cur_name, &mut cur_desc);
            continue;
        }
        if let Some(val) = trimmed.strip_prefix("Name:") {
            cur_name = Some(val.trim().to_string());
        } else if let Some(val) = trimmed.strip_prefix("Description:") {
            cur_desc = Some(val.trim().to_string());
        }
    }
    flush(&mut devices, &mut cur_name, &mut cur_desc);

    devices
}

/// Fallback parser for `pactl list short sinks` / `pactl list short sources`.
pub fn parse_pactl_short_devices(
    output: &str,
    default_name: &str,
    skip_monitors: bool,
) -> Vec<AudioDevice> {
    let mut devices = Vec::new();
    for line in output.lines() {
        let mut cols = line.split('\t');
        let _idx = cols.next();
        if let Some(name) = cols.next().map(str::trim).filter(|s| !s.is_empty()) {
            if skip_monitors && name.ends_with(".monitor") {
                continue;
            }
            devices.push(AudioDevice {
                is_default: !default_name.is_empty() && name == default_name,
                id: name.to_string(),
                name: name.to_string(),
            });
        }
    }
    devices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wpctl_volume_parsing() {
        assert_eq!(parse_wpctl_volume("Volume: 0.65\n"), Some((65, false)));
        assert_eq!(
            parse_wpctl_volume("Volume: 0.40 [MUTED]\n"),
            Some((40, true))
        );
        assert_eq!(parse_wpctl_volume("Volume: 1.25\n"), Some((100, false)));
        assert_eq!(parse_wpctl_volume("Volume: 0.00\n"), Some((0, false)));
        assert_eq!(parse_wpctl_volume("error"), None);
    }

    #[test]
    fn wpctl_status_parsing() {
        let sample = "PipeWire 'pipewire-0' [1.2.3]

Audio
 ├─ Devices:
 │      42. Built-in Audio [alsa]
 ├─ Sinks:
 │  *   47. Built-in Audio Analog Stereo        [vol: 0.65]
 │      53. HDMI / DisplayPort Stereo           [vol: 1.00]
 ├─ Sources:
 │      48. Built-in Audio Analog Stereo        [vol: 0.80]
 │  *   55. USB Condenser Microphone            [vol: 0.90]
 ├─ Streams:
 │      61. Firefox

Video
 ├─ Sinks:
 │      99. Dummy Video
";
        let (sinks, sources) = parse_wpctl_status(sample);
        assert_eq!(sinks.len(), 2);
        assert_eq!(sinks[0].id, "47");
        assert_eq!(sinks[0].name, "Built-in Audio Analog Stereo");
        assert!(sinks[0].is_default);
        assert_eq!(sinks[1].id, "53");
        assert!(!sinks[1].is_default);

        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0].id, "48");
        assert!(!sources[0].is_default);
        assert_eq!(sources[1].id, "55");
        assert_eq!(sources[1].name, "USB Condenser Microphone");
        assert!(sources[1].is_default);
    }

    #[test]
    fn pactl_volume_and_mute_parsing() {
        let vol = "Volume: front-left: 42598 /  65% / -11.24 dB,   front-right: 42598 /  65% / -11.24 dB\n";
        assert_eq!(parse_pactl_volume(vol), Some(65));
        assert_eq!(
            parse_pactl_volume("Volume: mono: 99999 / 140% / +8 dB"),
            Some(100)
        );
        assert_eq!(parse_pactl_mute("Mute: yes\n"), Some(true));
        assert_eq!(parse_pactl_mute("Mute: no\n"), Some(false));
    }

    #[test]
    fn pactl_device_list_parsing() {
        let sources_out = "Source #1
	State: SUSPENDED
	Name: alsa_output.pci-0000_00_1f.3.analog-stereo.monitor
	Description: Monitor of Built-in Audio Analog Stereo

Source #2
	State: RUNNING
	Name: alsa_input.usb-Mic-00.mono-fallback
	Description: USB Studio Mic
";
        let devs = parse_pactl_devices(sources_out, "alsa_input.usb-Mic-00.mono-fallback", true);
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].id, "alsa_input.usb-Mic-00.mono-fallback");
        assert_eq!(devs[0].name, "USB Studio Mic");
        assert!(devs[0].is_default);

        let short_out = "1\talsa_output.pci.analog\tpipewire\ts32le\tRUNNING\n2\talsa_output.usb.iec958\tpipewire\ts32le\tIDLE\n";
        let short_devs = parse_pactl_short_devices(short_out, "alsa_output.usb.iec958", false);
        assert_eq!(short_devs.len(), 2);
        assert!(!short_devs[0].is_default);
        assert!(short_devs[1].is_default);
    }
}
