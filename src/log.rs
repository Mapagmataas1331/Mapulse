//! Opt-in CSV / JSON Lines sensor logger with daily files and size rotation.
//! Zero overhead when disabled: `maybe_log` returns on the first check.

use crate::config::{LogFormat, LoggingCfg};
use crate::sensors::{Role, Sensor, Store};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_ROTATED: usize = 5;

const CSV_COLS: &[(&str, Role)] = &[
    ("cpu_load_pct", Role::CpuLoad),
    ("cpu_temp_c", Role::CpuTemp),
    ("cpu_clock_mhz", Role::CpuClock),
    ("cpu_power_w", Role::CpuPower),
    ("cpu_fan_rpm", Role::CpuFan),
    ("gpu_load_pct", Role::GpuLoad),
    ("gpu_temp_c", Role::GpuTemp),
    ("gpu_hotspot_c", Role::GpuHotspot),
    ("gpu_clock_mhz", Role::GpuClock),
    ("gpu_power_w", Role::GpuPower),
    ("gpu_fan_rpm", Role::GpuFanRpm),
    ("gpu_vram_used_mb", Role::GpuVramUsed),
    ("ram_load_pct", Role::RamLoad),
    ("ram_used_gb", Role::RamUsed),
    ("net_down_bps", Role::NetDown),
    ("net_up_bps", Role::NetUp),
    ("disk_read_bps", Role::DiskRead),
    ("disk_write_bps", Role::DiskWrite),
    ("disk_active_pct", Role::DiskActive),
    ("mb_temp_c", Role::MbTemp),
];

#[derive(Default)]
pub struct Logger {
    last_tick: u64,
    last_write: Option<Instant>,
    buf: String,
}

impl Logger {
    /// Append one row if logging is enabled and the configured interval has
    /// elapsed since the previous write. Does nothing when disabled.
    pub fn maybe_log(&mut self, cfg: &LoggingCfg, store: &Store) {
        if !cfg.enabled || store.tick == 0 || store.tick == self.last_tick {
            return;
        }
        let interval = Duration::from_secs(cfg.interval_s.max(1) as u64);
        let now = Instant::now();
        if let Some(prev) = self.last_write
            && now.duration_since(prev) < interval
        {
            return;
        }
        let t = crate::win::local_time();
        let date = format!("{:04}-{:02}-{:02}", t.year, t.month, t.day);
        let ts = format!("{date} {:02}:{:02}:{:02}", t.hour, t.minute, t.second);
        let dir = crate::config::log_dir(cfg);
        if write_sample(
            &dir,
            &date,
            &ts,
            cfg.format,
            cfg.max_mb,
            store,
            &mut self.buf,
        )
        .is_ok()
        {
            self.last_tick = store.tick;
            self.last_write = Some(now);
        }
    }
}

pub fn active_path(dir: &Path, date: &str, format: LogFormat) -> PathBuf {
    dir.join(format!("mapulse-{date}.{}", format.ext()))
}

fn rotated_path(dir: &Path, date: &str, format: LogFormat, n: usize) -> PathBuf {
    dir.join(format!("mapulse-{date}.{n}.{}", format.ext()))
}

fn csv_header() -> String {
    let mut s = String::from("timestamp");
    for (col, _) in CSV_COLS {
        s.push(',');
        s.push_str(col);
    }
    s
}

fn format_csv_row(ts: &str, store: &Store, out: &mut String) {
    out.clear();
    out.push_str(ts);
    for &(_, role) in CSV_COLS {
        out.push(',');
        if let Some(s) = store.role(role) {
            let v = scale_for_csv(role, s);
            if v.is_finite() {
                let _ = std::fmt::Write::write_fmt(out, format_args!("{v:.2}"));
            }
        }
    }
}

fn scale_for_csv(role: Role, s: &Sensor) -> f32 {
    match role {
        Role::GpuVramUsed => s.target / (1024.0 * 1024.0),
        Role::RamUsed => s.target / (1024.0 * 1024.0 * 1024.0),
        _ => s.target,
    }
}

fn format_jsonl_row(ts: &str, store: &Store, out: &mut String) {
    out.clear();
    out.push_str("{\"ts\":\"");
    push_json_escaped(out, ts);
    out.push_str("\",\"sensors\":{");
    let mut first = true;
    for &(role, key) in crate::sensors::ROLES {
        let Some(s) = store.role(role) else {
            continue;
        };
        if !s.target.is_finite() {
            continue;
        }
        if !first {
            out.push(',');
        }
        first = false;
        out.push('"');
        push_json_escaped(out, key);
        out.push_str("\":{\"v\":");
        let _ = std::fmt::Write::write_fmt(
            out,
            format_args!(
                "{:.2},\"min\":{:.2},\"avg\":{:.2},\"max\":{:.2}}}",
                s.target,
                s.min,
                s.avg(),
                s.max
            ),
        );
    }
    for s in store.fresh().filter(|s| s.id.starts_with("virt/")) {
        if !s.target.is_finite() {
            continue;
        }
        if !first {
            out.push(',');
        }
        first = false;
        out.push('"');
        push_json_escaped(out, &s.id);
        out.push_str("\":{\"v\":");
        let _ = std::fmt::Write::write_fmt(
            out,
            format_args!(
                "{:.2},\"min\":{:.2},\"avg\":{:.2},\"max\":{:.2}}}",
                s.target,
                s.min,
                s.avg(),
                s.max
            ),
        );
    }
    out.push_str("}}");
}

fn push_json_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = std::fmt::Write::write_fmt(out, format_args!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
}

fn rotate_if_needed(
    dir: &Path,
    date: &str,
    format: LogFormat,
    max_bytes: u64,
) -> std::io::Result<()> {
    let active = active_path(dir, date, format);
    let Ok(meta) = fs::metadata(&active) else {
        return Ok(());
    };
    if meta.len() < max_bytes {
        return Ok(());
    }
    let last = rotated_path(dir, date, format, MAX_ROTATED);
    let _ = fs::remove_file(&last);
    for i in (1..MAX_ROTATED).rev() {
        let from = rotated_path(dir, date, format, i);
        let to = rotated_path(dir, date, format, i + 1);
        if from.exists() {
            let _ = fs::rename(&from, &to);
        }
    }
    let _ = fs::rename(&active, rotated_path(dir, date, format, 1));
    Ok(())
}

fn write_sample(
    dir: &Path,
    date: &str,
    ts: &str,
    format: LogFormat,
    max_mb: u32,
    store: &Store,
    buf: &mut String,
) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let max_bytes = (max_mb.max(1) as u64) * 1024 * 1024;
    rotate_if_needed(dir, date, format, max_bytes)?;
    let path = active_path(dir, date, format);
    let need_header =
        format == LogFormat::Csv && fs::metadata(&path).map(|m| m.len() == 0).unwrap_or(true);
    let mut f = OpenOptions::new().create(true).append(true).open(&path)?;
    if need_header {
        writeln!(f, "{}", csv_header())?;
    }
    match format {
        LogFormat::Csv => format_csv_row(ts, store, buf),
        LogFormat::Jsonl => format_jsonl_row(ts, store, buf),
    }
    writeln!(f, "{buf}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::{Batch, Kind};

    fn sample_store() -> Store {
        let mut st = Store::default();
        let mut b = Batch::default();
        b.push_role(Role::CpuLoad, "cpu/load", "CPU", "Load", Kind::Load, 42.5);
        b.push_role(
            Role::CpuTemp,
            "cpu/temp",
            "CPU",
            "Temp",
            Kind::Temperature,
            63.0,
        );
        b.push_role(
            Role::RamUsed,
            "ram/used",
            "RAM",
            "Used",
            Kind::Data,
            8.0 * 1024.0 * 1024.0 * 1024.0,
        );
        st.apply_for_test(&b);
        st
    }

    #[test]
    fn csv_writes_header_once_and_values() {
        let dir = std::env::temp_dir().join(format!("mapulse-log-csv-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let st = sample_store();
        let mut buf = String::new();
        write_sample(
            &dir,
            "2026-12-19",
            "2026-12-19 12:00:00",
            LogFormat::Csv,
            10,
            &st,
            &mut buf,
        )
        .unwrap();
        write_sample(
            &dir,
            "2026-12-19",
            "2026-12-19 12:00:05",
            LogFormat::Csv,
            10,
            &st,
            &mut buf,
        )
        .unwrap();
        let text = fs::read_to_string(active_path(&dir, "2026-12-19", LogFormat::Csv)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("timestamp,cpu_load_pct,cpu_temp_c,"));
        assert!(lines[1].starts_with("2026-12-19 12:00:00,42.50,63.00,"));
        assert!(lines[1].contains(",8.00,"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn jsonl_contains_v_min_avg_max() {
        let dir = std::env::temp_dir().join(format!("mapulse-log-jsonl-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let st = sample_store();
        let mut buf = String::new();
        write_sample(
            &dir,
            "2026-12-19",
            "2026-12-19 12:00:00",
            LogFormat::Jsonl,
            10,
            &st,
            &mut buf,
        )
        .unwrap();
        let text = fs::read_to_string(active_path(&dir, "2026-12-19", LogFormat::Jsonl)).unwrap();
        let line = text.lines().next().unwrap();
        assert!(line.starts_with("{\"ts\":\"2026-12-19 12:00:00\",\"sensors\":{"));
        assert!(
            line.contains("\"cpu.load\":{\"v\":42.50,\"min\":42.50,\"avg\":42.50,\"max\":42.50}")
        );
        assert!(
            line.contains("\"cpu.temp\":{\"v\":63.00,\"min\":63.00,\"avg\":63.00,\"max\":63.00}")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotation_moves_oversized_file() {
        let dir = std::env::temp_dir().join(format!("mapulse-log-rot-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let active = active_path(&dir, "2026-12-19", LogFormat::Csv);
        fs::write(&active, "0123456789").unwrap();
        rotate_if_needed(&dir, "2026-12-19", LogFormat::Csv, 5).unwrap();
        assert!(!active.exists());
        assert!(rotated_path(&dir, "2026-12-19", LogFormat::Csv, 1).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn disabled_logger_does_nothing() {
        let dir = std::env::temp_dir().join(format!("mapulse-log-off-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let st = sample_store();
        let mut l = Logger::default();
        let cfg = LoggingCfg {
            enabled: false,
            dir: dir.display().to_string(),
            ..Default::default()
        };
        l.maybe_log(&cfg, &st);
        assert!(!dir.exists());
    }
}
