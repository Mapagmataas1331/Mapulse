use std::collections::BTreeMap;

use crate::model::{Config, Preset, SensorReading};

pub const RTSS_STD_MAX_BYTES: usize = 255;
pub const RTSS_EX_MAX_BYTES: usize = 4095;
pub const PREVIEW_MAX_BYTES: usize = 64;

/// Format the current sensor readings according to the active preset and options.
/// Guaranteed to return strict printable ASCII (plus optional '\n') bounded to `max_bytes`.
pub fn format_osd(
    cfg: &Config,
    readings: &BTreeMap<String, SensorReading>,
    use_rtss_colors: bool,
    max_bytes: usize,
) -> String {
    let raw = match cfg.preset {
        Preset::Compact => format_compact(readings, use_rtss_colors),
        Preset::Gaming => format_gaming(readings, use_rtss_colors),
        Preset::Thermals => format_thermals(readings, use_rtss_colors),
        Preset::Custom => format_custom(&cfg.custom_template, readings, use_rtss_colors),
    };
    let clean = sanitize_ascii_multiline(&raw);
    truncate_bytes(&clean, max_bytes)
}

/// Produce a single-line ASCII preview for the Mapulse tile.
pub fn format_preview(osd_text: &str) -> String {
    if osd_text.is_empty() {
        return "Waiting for sensors".to_string();
    }
    let stripped = strip_rtss_tags(osd_text);
    let single_line: Vec<&str> = stripped
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let joined = single_line.join(" | ");
    let clean = sanitize_ascii_single_line(&joined);
    if clean.len() <= PREVIEW_MAX_BYTES {
        clean
    } else {
        let mut s = truncate_bytes(&clean, PREVIEW_MAX_BYTES.saturating_sub(3));
        s.push_str("...");
        s
    }
}

fn tag_label(label: &str, colors: bool) -> String {
    if colors {
        format!("<C0>{label}<C>")
    } else {
        label.to_string()
    }
}

fn tag_temp(text: &str, val_c: f64, colors: bool) -> String {
    if colors && val_c >= 80.0 {
        format!("<C2>{text}<C>")
    } else if colors && val_c >= 65.0 {
        format!("<C1>{text}<C>")
    } else {
        text.to_string()
    }
}

fn format_compact(readings: &BTreeMap<String, SensorReading>, colors: bool) -> String {
    let mut segs = Vec::new();

    // CPU
    let mut cpu_parts = Vec::new();
    if let Some(r) = readings.get("@cpu.load") {
        cpu_parts.push(format_value(r));
    }
    if let Some(r) = readings.get("@cpu.temp") {
        cpu_parts.push(tag_temp(&format_value(r), r.value, colors));
    }
    if !cpu_parts.is_empty() {
        segs.push(format!(
            "{} {}",
            tag_label("CPU", colors),
            cpu_parts.join(" ")
        ));
    }

    // GPU
    let mut gpu_parts = Vec::new();
    if let Some(r) = readings.get("@gpu.load") {
        gpu_parts.push(format_value(r));
    }
    if let Some(r) = readings.get("@gpu.temp") {
        gpu_parts.push(tag_temp(&format_value(r), r.value, colors));
    }
    if !gpu_parts.is_empty() {
        segs.push(format!(
            "{} {}",
            tag_label("GPU", colors),
            gpu_parts.join(" ")
        ));
    }

    // RAM
    if let Some(r) = readings.get("@ram.used") {
        segs.push(format!("{} {}", tag_label("RAM", colors), format_value(r)));
    } else if let Some(r) = readings.get("@ram.load") {
        segs.push(format!("{} {}", tag_label("RAM", colors), format_value(r)));
    }

    segs.join(" | ")
}

fn format_gaming(readings: &BTreeMap<String, SensorReading>, colors: bool) -> String {
    let mut lines = Vec::new();

    // CPU line
    let mut cpu = Vec::new();
    if let Some(r) = readings.get("@cpu.load") {
        cpu.push(format_value(r));
    }
    if let Some(r) = readings.get("@cpu.temp") {
        cpu.push(tag_temp(&format_value(r), r.value, colors));
    }
    if let Some(r) = readings.get("@cpu.power") {
        cpu.push(format_value(r));
    }
    if !cpu.is_empty() {
        lines.push(format!("{}  {}", tag_label("CPU", colors), cpu.join("  ")));
    }

    // GPU line
    let mut gpu = Vec::new();
    if let Some(r) = readings.get("@gpu.load") {
        gpu.push(format_value(r));
    }
    if let Some(r) = readings.get("@gpu.temp") {
        gpu.push(tag_temp(&format_value(r), r.value, colors));
    }
    if let Some(r) = readings.get("@gpu.power") {
        gpu.push(format_value(r));
    }
    if let Some(r) = readings.get("@gpu.vram.used") {
        gpu.push(format!("VRAM {}", format_value(r)));
    }
    if !gpu.is_empty() {
        lines.push(format!("{}  {}", tag_label("GPU", colors), gpu.join("  ")));
    }

    // RAM line
    let ram_str = match (
        readings.get("@ram.used"),
        readings.get("@ram.total"),
        readings.get("@ram.load"),
    ) {
        (Some(used), Some(total), Some(load)) => Some(format!(
            "{}/{} ({})",
            format_value(used),
            format_value(total),
            format_value(load)
        )),
        (Some(used), Some(total), None) => {
            Some(format!("{}/{}", format_value(used), format_value(total)))
        }
        (Some(used), None, Some(load)) => {
            Some(format!("{} ({})", format_value(used), format_value(load)))
        }
        (Some(used), None, None) => Some(format_value(used)),
        (None, _, Some(load)) => Some(format_value(load)),
        _ => None,
    };
    if let Some(ram) = ram_str {
        lines.push(format!("{}  {ram}", tag_label("RAM", colors)));
    }

    // Network or Fan line
    let mut net = Vec::new();
    if let Some(r) = readings.get("@net.down") {
        net.push(format!("DN {}", format_value(r)));
    }
    if let Some(r) = readings.get("@net.up") {
        net.push(format!("UP {}", format_value(r)));
    }
    if !net.is_empty() {
        lines.push(format!("{}  {}", tag_label("NET", colors), net.join("  ")));
    } else {
        let mut fans = Vec::new();
        if let Some(r) = readings.get("@cpu.fan") {
            fans.push(format!("CPU {}", format_value(r)));
        }
        if let Some(r) = readings.get("@gpu.fan.rpm") {
            fans.push(format!("GPU {}", format_value(r)));
        }
        if !fans.is_empty() {
            lines.push(format!("{}  {}", tag_label("FAN", colors), fans.join("  ")));
        }
    }

    lines.join("\n")
}

fn format_thermals(readings: &BTreeMap<String, SensorReading>, colors: bool) -> String {
    let mut lines = Vec::new();

    // Temps
    let mut temps = Vec::new();
    for (key, lbl) in [
        ("@cpu.temp", "CPU"),
        ("@gpu.temp", "GPU"),
        ("@gpu.hotspot", "HS"),
        ("@mb.temp", "MB"),
    ] {
        if let Some(r) = readings.get(key) {
            temps.push(format!(
                "{lbl} {}",
                tag_temp(&format_value(r), r.value, colors)
            ));
        }
    }
    if !temps.is_empty() {
        lines.push(format!(
            "{} {}",
            tag_label("TEMP", colors),
            temps.join("  ")
        ));
    }

    // Fans
    let mut fans = Vec::new();
    if let Some(r) = readings.get("@cpu.fan") {
        fans.push(format!("CPU {}", format_value(r)));
    }
    if let Some(r) = readings.get("@gpu.fan.rpm") {
        fans.push(format!("GPU {}", format_value(r)));
    }
    if !fans.is_empty() {
        lines.push(format!("{}  {}", tag_label("FAN", colors), fans.join("  ")));
    }

    // Power
    let mut pwr = Vec::new();
    for (key, lbl) in [
        ("@cpu.power", "CPU"),
        ("@gpu.power", "GPU"),
        ("@dram.power", "DRAM"),
    ] {
        if let Some(r) = readings.get(key) {
            pwr.push(format!("{lbl} {}", format_value(r)));
        }
    }
    if !pwr.is_empty() {
        lines.push(format!("{}  {}", tag_label("PWR", colors), pwr.join("  ")));
    }

    lines.join("\n")
}

fn format_custom(
    template: &str,
    readings: &BTreeMap<String, SensorReading>,
    colors: bool,
) -> String {
    // Allow literal `\n` in single-line settings to create multi-line OSDs.
    let expanded = template.replace("\\n", "\n");
    let mut out_lines = Vec::new();

    for raw_line in expanded.lines() {
        let mut segs_out = Vec::new();
        for raw_seg in raw_line.split('|') {
            let mut rendered = String::with_capacity(raw_seg.len());
            let bytes = raw_seg.as_bytes();
            let mut i = 0;
            let mut had_placeholder = false;
            let mut resolved_any = false;

            while i < bytes.len() {
                if bytes[i] == b'{'
                    && let Some(rel_end) = raw_seg[i + 1..].find('}')
                {
                    let key = raw_seg[i + 1..i + 1 + rel_end].trim();
                    if !key.is_empty() && !key.contains('{') {
                        had_placeholder = true;
                        if let Some(r) = readings.get(key) {
                            let val_str = format_value(r);
                            if colors && is_temp_unit(&r.unit) {
                                rendered.push_str(&tag_temp(&val_str, r.value, true));
                            } else {
                                rendered.push_str(&val_str);
                            }
                            resolved_any = true;
                        }
                        i += rel_end + 2;
                        continue;
                    }
                }
                if let Some(ch) = raw_seg[i..].chars().next() {
                    rendered.push(ch);
                    i += ch.len_utf8();
                } else {
                    break;
                }
            }

            if had_placeholder && !resolved_any {
                continue;
            }
            let cleaned = rendered.split_whitespace().collect::<Vec<_>>().join(" ");
            if !cleaned.is_empty() {
                segs_out.push(cleaned);
            }
        }
        if !segs_out.is_empty() {
            out_lines.push(segs_out.join(" | "));
        }
    }

    out_lines.join("\n")
}

fn is_temp_unit(unit: &str) -> bool {
    let u = unit.trim().trim_start_matches('°');
    u.eq_ignore_ascii_case("c") || u.eq_ignore_ascii_case("f")
}

pub fn format_value(r: &SensorReading) -> String {
    let v = r.value;
    let unit = r.unit.trim().trim_start_matches('°');
    match unit.to_ascii_lowercase().as_str() {
        "c" => format!("{v:.0}C"),
        "f" => format!("{v:.0}F"),
        "pct" | "%" => format!("{v:.0}%"),
        "w" => {
            if v.abs() < 10.0 && v.fract().abs() > 0.05 {
                format!("{v:.1}W")
            } else {
                format!("{v:.0}W")
            }
        }
        "rpm" => format!("{v:.0}RPM"),
        "mhz" => format!("{v:.0}MHz"),
        "ghz" => format!("{v:.2}GHz"),
        "v" => format!("{v:.2}V"),
        "a" => format!("{v:.1}A"),
        "bytes" | "b" => format_bytes(v),
        "gb" | "gib" => format!("{v:.1}G"),
        "mb" | "mib" => {
            if v >= 1024.0 {
                format!("{:.1}G", v / 1024.0)
            } else {
                format!("{v:.0}M")
            }
        }
        "bps" => format_throughput(v),
        "s" => format!("{v:.0}s"),
        "" => {
            if v.fract().abs() < 0.05 {
                format!("{v:.0}")
            } else {
                format!("{v:.1}")
            }
        }
        other => {
            let safe_unit = sanitize_ascii_single_line(other);
            if v.fract().abs() < 0.05 {
                format!("{v:.0}{safe_unit}")
            } else {
                format!("{v:.1}{safe_unit}")
            }
        }
    }
}

fn format_bytes(bytes: f64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    const TIB: f64 = GIB * 1024.0;
    let abs = bytes.abs();
    if abs >= TIB {
        format!("{:.1}T", bytes / TIB)
    } else if abs >= GIB {
        format!("{:.1}G", bytes / GIB)
    } else if abs >= MIB {
        format!("{:.0}M", bytes / MIB)
    } else if abs >= KIB {
        format!("{:.0}K", bytes / KIB)
    } else {
        format!("{bytes:.0}B")
    }
}

fn format_throughput(bps: f64) -> String {
    const KB: f64 = 1000.0;
    const MB: f64 = KB * 1000.0;
    const GB: f64 = MB * 1000.0;
    let abs = bps.abs();
    if abs >= GB {
        format!("{:.1}G/s", bps / GB)
    } else if abs >= MB {
        format!("{:.1}M/s", bps / MB)
    } else if abs >= KB {
        format!("{:.0}K/s", bps / KB)
    } else {
        format!("{bps:.0}B/s")
    }
}

pub fn sanitize_ascii_multiline(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch == '\n' {
            out.push('\n');
        } else if ch == '\r' || ch == '°' {
            // Strip CR and degree sign cleanly.
        } else if ch.is_ascii() && !ch.is_ascii_control() {
            out.push(ch);
        } else {
            out.push(' ');
        }
    }
    out
}

pub fn sanitize_ascii_single_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch == '°' {
            continue;
        }
        if ch.is_ascii() && !ch.is_ascii_control() {
            out.push(ch);
        } else {
            out.push(' ');
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn truncate_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

fn strip_rtss_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<'
            && let Some(rel) = s[i + 1..].find('>')
        {
            let inner = &s[i + 1..i + 1 + rel];
            if inner == "C"
                || (inner.starts_with('C')
                    && inner.len() <= 3
                    && inner[1..].bytes().all(|b| b.is_ascii_digit()))
            {
                i += rel + 2;
                continue;
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_readings() -> BTreeMap<String, SensorReading> {
        let mut map = BTreeMap::new();
        for (id, value, unit) in [
            ("@cpu.load", 42.3, "pct"),
            ("@cpu.temp", 61.2, "C"),
            ("@cpu.power", 65.0, "W"),
            ("@cpu.fan", 1150.0, "rpm"),
            ("@gpu.load", 78.4, "pct"),
            ("@gpu.temp", 68.1, "C"),
            ("@gpu.hotspot", 81.0, "C"),
            ("@gpu.power", 210.0, "W"),
            ("@gpu.vram.used", 8.4 * 1024.0 * 1024.0 * 1024.0, "bytes"),
            ("@gpu.fan.rpm", 1450.0, "rpm"),
            ("@ram.used", 16.2 * 1024.0 * 1024.0 * 1024.0, "bytes"),
            ("@ram.total", 32.0 * 1024.0 * 1024.0 * 1024.0, "bytes"),
            ("@ram.load", 51.0, "pct"),
            ("@mb.temp", 38.0, "C"),
        ] {
            map.insert(
                id.to_string(),
                SensorReading {
                    value,
                    unit: unit.to_string(),
                },
            );
        }
        map
    }

    #[test]
    fn formats_compact_preset() {
        let cfg = Config::default();
        let text = format_osd(&cfg, &sample_readings(), false, RTSS_STD_MAX_BYTES);
        assert_eq!(text, "CPU 42% 61C | GPU 78% 68C | RAM 16.2G");
        assert!(text.is_ascii());
    }

    #[test]
    fn formats_gaming_and_thermals_presets() {
        let readings = sample_readings();

        let gaming_cfg = Config {
            preset: Preset::Gaming,
            ..Config::default()
        };
        let gaming = format_osd(&gaming_cfg, &readings, false, RTSS_EX_MAX_BYTES);
        assert!(gaming.contains("CPU  42%  61C  65W"));
        assert!(gaming.contains("GPU  78%  68C  210W  VRAM 8.4G"));
        assert!(gaming.contains("RAM  16.2G/32.0G (51%)"));

        let therm_cfg = Config {
            preset: Preset::Thermals,
            ..Config::default()
        };
        let therm = format_osd(&therm_cfg, &readings, true, RTSS_EX_MAX_BYTES);
        assert!(therm.contains("<C0>TEMP<C>"));
        assert!(therm.contains("<C2>81C<C>"));
        assert!(therm.contains("FAN"));
        assert!(therm.contains("PWR"));
    }

    #[test]
    fn custom_template_omits_missing_sensors_cleanly() {
        let mut readings = BTreeMap::new();
        readings.insert(
            "@cpu.temp".to_string(),
            SensorReading {
                value: 55.0,
                unit: "C".to_string(),
            },
        );
        let cfg = Config {
            preset: Preset::Custom,
            custom_template: "CPU {@cpu.temp} | GPU {@gpu.temp} | Missing {@nope}".to_string(),
            ..Config::default()
        };
        let text = format_osd(&cfg, &readings, false, RTSS_STD_MAX_BYTES);
        assert_eq!(text, "CPU 55C");
        assert!(!text.contains('{'));
        assert!(!text.contains('}'));

        let cfg2 = Config {
            preset: Preset::Custom,
            custom_template: "CPU {@cpu.temp}\\n{@gpu.temp}".to_string(),
            ..Config::default()
        };
        let text2 = format_osd(&cfg2, &readings, false, RTSS_STD_MAX_BYTES);
        assert_eq!(text2, "CPU 55C");
    }

    #[test]
    fn enforces_strict_ascii_and_byte_truncation() {
        let mut readings = BTreeMap::new();
        readings.insert(
            "custom/sensor".to_string(),
            SensorReading {
                value: 42.0,
                unit: "°C".to_string(),
            },
        );
        let cfg = Config {
            preset: Preset::Custom,
            custom_template: "Temp—{custom/sensor}—".to_string() + &"X".repeat(300),
            ..Config::default()
        };
        let text = format_osd(&cfg, &readings, false, RTSS_STD_MAX_BYTES);
        assert!(text.is_ascii());
        assert!(text.len() <= RTSS_STD_MAX_BYTES);
        assert!(text.contains("42C"));
    }

    #[test]
    fn preview_strips_rtss_tags_and_truncates() {
        let prev = format_preview("<C0>CPU<C> 42% <C1>68C<C>\n<C0>GPU<C> 99% <C2>82C<C>");
        assert_eq!(prev, "CPU 42% 68C | GPU 99% 82C");
    }
}
