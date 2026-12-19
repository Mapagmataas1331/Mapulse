use crate::model::Telemetry;

/// Escape a string for safe JSON emission.
pub fn escape_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// Format one compact newline-delimited JSON object for DIY serial displays (ESP32 / Arduino / RP2040).
pub fn format_json_line(telemetry: &Telemetry, unix_ts_secs: u64) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(192);
    out.push('{');
    let mut first = true;

    let mut push_opt = |key: &str, val: Option<f32>| {
        if let Some(v) = val
            && v.is_finite()
        {
            if !first {
                out.push(',');
            }
            first = false;
            let _ = write!(out, "\"{}\":{:.1}", escape_json_str(key), v);
        }
    };

    push_opt("cpu_temp", telemetry.cpu_temp);
    push_opt("cpu_load", telemetry.cpu_load);
    push_opt("cpu_power", telemetry.cpu_power);
    push_opt("gpu_temp", telemetry.gpu_temp);
    push_opt("gpu_load", telemetry.gpu_load);
    push_opt("gpu_power", telemetry.gpu_power);
    push_opt("ram_pct", telemetry.ram_pct);
    push_opt("ram_used_gb", telemetry.ram_used_gb);
    push_opt("ram_total_gb", telemetry.ram_total_gb);

    if !first {
        out.push(',');
    }
    let _ = writeln!(out, "\"ts\":{unix_ts_secs}}}");
    out
}
