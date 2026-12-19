//! Shared state, settings, volume math, and Extension Protocol v2 frame rendering.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioSnapshot {
    pub available: bool,
    pub volume_pct: u8,
    pub muted: bool,
    pub output_devices: Vec<AudioDevice>,
    pub input_devices: Vec<AudioDevice>,
    pub status_note: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub step: u8,
    pub show_output: bool,
    pub show_input: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            step: 5,
            show_output: true,
            show_input: false,
        }
    }
}

impl Settings {
    pub fn apply(&mut self, key: &str, value: &str) {
        match key {
            "step" => {
                if let Ok(v) = value.trim().parse::<u8>() {
                    self.step = v.clamp(1, 50);
                }
            }
            "show_output" => {
                self.show_output = parse_bool(value, true);
            }
            "show_input" => {
                self.show_input = parse_bool(value, false);
            }
            _ => {}
        }
    }
}

pub fn parse_bool(value: &str, default: bool) -> bool {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "no" | "off" => false,
        _ => default,
    }
}

pub fn clamp_volume_pct(v: i32) -> u8 {
    v.clamp(0, 100) as u8
}

pub fn step_volume(current: u8, delta: i32) -> u8 {
    clamp_volume_pct(i32::from(current) + delta)
}

/// Convert a string into clean printable ASCII so tiles never render tofu glyphs.
pub fn sanitize_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for c in s.chars() {
        let mapped = match c {
            '\t' | '\n' | '\r' | '\u{00A0}' => Some(' '),
            '\u{2013}' | '\u{2014}' | '\u{2212}' => Some('-'),
            '\u{2018}' | '\u{2019}' => Some('\''),
            '\u{201C}' | '\u{201D}' => Some('"'),
            c if c.is_ascii() && !c.is_ascii_control() => Some(c),
            _ => None,
        };
        if let Some(ch) = mapped {
            if ch == ' ' {
                if !prev_space && !out.is_empty() {
                    out.push(' ');
                    prev_space = true;
                }
            } else {
                out.push(ch);
                prev_space = false;
            }
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Sanitize a label for use inside a `select` option (`value=Label|...`).
pub fn sanitize_option_label(prefix: &str, name: &str, max_len: usize) -> String {
    let clean: String = sanitize_ascii(name)
        .chars()
        .map(|c| match c {
            '|' => '/',
            '=' => '-',
            _ => c,
        })
        .collect();
    let base = if clean.is_empty() {
        "Device".to_string()
    } else {
        clean
    };
    let full = if prefix.is_empty() {
        base
    } else {
        format!("{prefix}{base}")
    };
    truncate_ascii(&full, max_len)
}

/// Sanitize an option value so it never breaks `value=Label|...` parsing.
pub fn sanitize_option_value(id: &str) -> String {
    let s: String = id
        .chars()
        .filter(|c| !c.is_control() && *c != '\t' && *c != '|' && *c != '=')
        .collect();
    if s.is_empty() { "0".to_string() } else { s }
}

pub fn truncate_ascii(s: &str, max_len: usize) -> String {
    if s.len() <= max_len {
        return s.to_string();
    }
    if max_len <= 3 {
        return s.chars().take(max_len).collect();
    }
    let mut out: String = s.chars().take(max_len - 3).collect();
    while out.ends_with(' ') {
        out.pop();
    }
    out.push_str("...");
    out
}

/// Format one protocol line with tab-separated fields; tabs/newlines are replaced with spaces.
pub fn format_proto_line(fields: &[&str]) -> String {
    let mut s = String::with_capacity(64);
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            s.push('\t');
        }
        s.extend(f.chars().map(|c| {
            if c == '\t' || c == '\n' || c == '\r' {
                ' '
            } else {
                c
            }
        }));
    }
    s
}

/// Build the `fields` + `field` declarations for Settings.
pub fn build_field_lines(settings: &Settings) -> Vec<Vec<String>> {
    vec![
        vec!["fields".into()],
        vec![
            "field".into(),
            "step".into(),
            "choice".into(),
            "Volume step".into(),
            settings.step.to_string(),
            "1=1%|2=2%|5=5%|10=10%".into(),
            "Amount changed by the - and + buttons".into(),
        ],
        vec![
            "field".into(),
            "show_output".into(),
            "bool".into(),
            "Switch output device".into(),
            if settings.show_output { "1" } else { "0" }.into(),
            String::new(),
            "Show an inline selector to switch the default playback device".into(),
        ],
        vec![
            "field".into(),
            "show_input".into(),
            "bool".into(),
            "Switch input device".into(),
            if settings.show_input { "1" } else { "0" }.into(),
            String::new(),
            "Show an inline selector to switch the default input device".into(),
        ],
    ]
}

fn format_select_options(prefix: &str, devices: &[AudioDevice]) -> (usize, String) {
    let selected = devices.iter().position(|d| d.is_default).unwrap_or(0);
    let opts = devices
        .iter()
        .map(|d| {
            let val = sanitize_option_value(&d.id);
            let label = sanitize_option_label(prefix, &d.name, 120);
            format!("{val}={label}")
        })
        .collect::<Vec<_>>()
        .join("|");
    (selected, opts)
}

/// Build the `val` and `begin` ... `end` protocol lines for the current snapshot and settings.
pub fn build_frame_lines(snapshot: &AudioSnapshot, settings: &Settings) -> Vec<Vec<String>> {
    let mut lines: Vec<Vec<String>> = Vec::with_capacity(12);

    if snapshot.available {
        lines.push(vec![
            "val".into(),
            "volume".into(),
            "Master Volume".into(),
            "%".into(),
            snapshot.volume_pct.to_string(),
        ]);
    }

    lines.push(vec!["begin".into()]);

    if !snapshot.available {
        lines.push(vec![
            "head".into(),
            "idle".into(),
            "Audio unavailable".into(),
        ]);
        if !snapshot.status_note.is_empty() {
            lines.push(vec![
                "line".into(),
                String::new(),
                sanitize_ascii(&snapshot.status_note),
            ]);
        }
        lines.push(vec![
            "button".into(),
            "vol_down".into(),
            "-".into(),
            "off".into(),
        ]);
        lines.push(vec![
            "button".into(),
            "mute".into(),
            "Mute".into(),
            "off".into(),
        ]);
        lines.push(vec![
            "button".into(),
            "vol_up".into(),
            "+".into(),
            "off".into(),
        ]);
        lines.push(vec!["end".into()]);
        return lines;
    }

    let (head_tone, head_text) = if snapshot.muted {
        ("warn", "Audio (Muted)")
    } else {
        ("ok", "Audio")
    };
    lines.push(vec!["head".into(), head_tone.into(), head_text.into()]);

    let bar_tone = if snapshot.muted {
        "idle"
    } else if snapshot.volume_pct > 90 {
        "warn"
    } else {
        "ok"
    };
    let bar_frac = format!("{:.3}", f32::from(snapshot.volume_pct) / 100.0);
    let bar_val = if snapshot.muted {
        format!("{}% Muted", snapshot.volume_pct)
    } else {
        format!("{}%", snapshot.volume_pct)
    };
    lines.push(vec![
        "bar".into(),
        "Volume".into(),
        bar_frac,
        bar_val,
        bar_tone.into(),
    ]);

    if settings.show_output && !snapshot.output_devices.is_empty() {
        let (sel, opts) = format_select_options("Out: ", &snapshot.output_devices);
        lines.push(vec!["select".into(), "out".into(), sel.to_string(), opts]);
    }

    if settings.show_input && !snapshot.input_devices.is_empty() {
        let (sel, opts) = format_select_options("In: ", &snapshot.input_devices);
        lines.push(vec!["select".into(), "in".into(), sel.to_string(), opts]);
    }

    lines.push(vec![
        "button".into(),
        "vol_down".into(),
        "-".into(),
        "normal".into(),
    ]);
    if snapshot.muted {
        lines.push(vec![
            "button".into(),
            "mute".into(),
            "Unmute".into(),
            "primary".into(),
        ]);
    } else {
        lines.push(vec![
            "button".into(),
            "mute".into(),
            "Mute".into(),
            "normal".into(),
        ]);
    }
    lines.push(vec![
        "button".into(),
        "vol_up".into(),
        "+".into(),
        "normal".into(),
    ]);
    lines.push(vec!["end".into()]);

    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot() -> AudioSnapshot {
        AudioSnapshot {
            available: true,
            volume_pct: 60,
            muted: false,
            output_devices: vec![
                AudioDevice {
                    id: "out-1".into(),
                    name: "Speakers (Realtek)".into(),
                    is_default: true,
                },
                AudioDevice {
                    id: "out-2".into(),
                    name: "Headphones (USB)".into(),
                    is_default: false,
                },
            ],
            input_devices: vec![
                AudioDevice {
                    id: "in-1".into(),
                    name: "USB Microphone".into(),
                    is_default: true,
                },
                AudioDevice {
                    id: "in-2".into(),
                    name: "Webcam Mic".into(),
                    is_default: false,
                },
            ],
            status_note: String::new(),
        }
    }

    #[test]
    fn volume_clamping_and_stepping() {
        assert_eq!(clamp_volume_pct(-10), 0);
        assert_eq!(clamp_volume_pct(0), 0);
        assert_eq!(clamp_volume_pct(55), 55);
        assert_eq!(clamp_volume_pct(150), 100);

        assert_eq!(step_volume(50, 5), 55);
        assert_eq!(step_volume(50, -5), 45);
        assert_eq!(step_volume(3, -5), 0);
        assert_eq!(step_volume(98, 5), 100);
    }

    #[test]
    fn default_settings_show_output_only() {
        let settings = Settings::default();
        assert!(settings.show_output);
        assert!(!settings.show_input);
        assert_eq!(settings.step, 5);

        let frame = build_frame_lines(&sample_snapshot(), &settings);
        let has_out = frame.iter().any(|l| {
            l.first().map(String::as_str) == Some("select")
                && l.get(1).map(String::as_str) == Some("out")
        });
        let has_in = frame.iter().any(|l| {
            l.first().map(String::as_str) == Some("select")
                && l.get(1).map(String::as_str) == Some("in")
        });
        assert!(has_out, "output select should be emitted by default");
        assert!(!has_in, "input select should be omitted by default");
    }

    #[test]
    fn toggling_output_and_input_selectors() {
        let mut settings = Settings::default();
        settings.apply("show_output", "0");
        settings.apply("show_input", "1");
        assert!(!settings.show_output);
        assert!(settings.show_input);

        let frame = build_frame_lines(&sample_snapshot(), &settings);
        let has_out = frame.iter().any(|l| {
            l.first().map(String::as_str) == Some("select")
                && l.get(1).map(String::as_str) == Some("out")
        });
        let has_in = frame.iter().any(|l| {
            l.first().map(String::as_str) == Some("select")
                && l.get(1).map(String::as_str) == Some("in")
        });
        assert!(!has_out, "output select should be hidden when disabled");
        assert!(has_in, "input select should be emitted when enabled");
    }

    #[test]
    fn bar_tones_and_mute_button() {
        let settings = Settings::default();
        let mut snap = sample_snapshot();

        // Normal volume -> ok
        let f1 = build_frame_lines(&snap, &settings);
        let bar1 = f1.iter().find(|l| l[0] == "bar").unwrap();
        assert_eq!(bar1[4], "ok");
        assert!(
            f1.iter()
                .any(|l| l[0] == "button" && l[1] == "mute" && l[2] == "Mute")
        );

        // High volume (>90) -> warn
        snap.volume_pct = 95;
        let f2 = build_frame_lines(&snap, &settings);
        let bar2 = f2.iter().find(|l| l[0] == "bar").unwrap();
        assert_eq!(bar2[4], "warn");

        // Muted -> idle bar, Unmute button
        snap.muted = true;
        let f3 = build_frame_lines(&snap, &settings);
        let bar3 = f3.iter().find(|l| l[0] == "bar").unwrap();
        assert_eq!(bar3[4], "idle");
        assert!(
            f3.iter().any(|l| l[0] == "button"
                && l[1] == "mute"
                && l[2] == "Unmute"
                && l[3] == "primary")
        );
    }

    #[test]
    fn unavailable_audio_degrades_gracefully() {
        let snap = AudioSnapshot {
            available: false,
            status_note: "No audio endpoint".into(),
            ..Default::default()
        };
        let frame = build_frame_lines(&snap, &Settings::default());
        assert!(frame.iter().any(|l| l[0] == "head" && l[1] == "idle"));
        assert!(frame.iter().all(|l| l[0] != "val"));
        assert!(
            frame
                .iter()
                .filter(|l| l[0] == "button")
                .all(|l| l[3] == "off")
        );
    }

    #[test]
    fn proto_line_and_ascii_sanitization() {
        assert_eq!(
            format_proto_line(&["head", "ok", "Audio\tTest\nLine"]),
            "head\tok\tAudio Test Line"
        );
        assert_eq!(
            sanitize_option_label("Out: ", "Headphones \u{2014} USB | A=B \u{1F50A}", 40),
            "Out: Headphones - USB / A-B"
        );
    }

    #[test]
    fn windows_device_ids_and_long_names_survive_framing() {
        let out_id = "{0.0.0.00000000}.{78830516-79ad-4cb2-9a04-1ff747297439}";
        let in_id = "{0.0.1.00000000}.{208f6f99-b9bc-4441-9ef6-d225314c3526}";
        let snap = AudioSnapshot {
            available: true,
            volume_pct: 50,
            muted: false,
            output_devices: vec![AudioDevice {
                id: out_id.into(),
                name: "Speakers (EDIFIER QR65)".into(),
                is_default: true,
            }],
            input_devices: vec![AudioDevice {
                id: in_id.into(),
                name: "Microphone (Virtual Desktop Audio)".into(),
                is_default: true,
            }],
            status_note: String::new(),
        };
        let settings = Settings {
            show_output: true,
            show_input: true,
            ..Settings::default()
        };
        let frame = build_frame_lines(&snap, &settings);
        let out_line = frame
            .iter()
            .find(|l| {
                l.first().map(String::as_str) == Some("select")
                    && l.get(1).map(String::as_str) == Some("out")
            })
            .expect("out select line");
        assert_eq!(
            out_line[3],
            format!("{out_id}=Out: Speakers (EDIFIER QR65)")
        );

        let in_line = frame
            .iter()
            .find(|l| {
                l.first().map(String::as_str) == Some("select")
                    && l.get(1).map(String::as_str) == Some("in")
            })
            .expect("in select line");
        assert_eq!(
            in_line[3],
            format!("{in_id}=In: Microphone (Virtual Desktop Audio)")
        );
    }
}
