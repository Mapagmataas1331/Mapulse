//! CSV log of UPS readings, event markers ("dust filter cleaned"), and a
//! before/after comparison of temperature over ambient per load bin.
//! The file is opened, appended and closed per row (one row a minute).

use super::Reading;
use std::io::Write;
use std::path::Path;

const MAX_BYTES: u64 = 8 << 20;

pub const HEADER: &str =
    "time,input_v,fault_v,output_v,load_pct,hz,battery_v,temp_c,flags,battery_pct,ambient_c,marker";

pub fn now() -> String {
    let t = crate::win::local_time();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

fn opt(v: Option<f32>) -> String {
    v.map(|v| format!("{v:.1}")).unwrap_or_default()
}

/// One CSV line (no newline). A marker row has no reading.
pub fn row(time: &str, r: Option<&Reading>, ambient: Option<f32>, marker: &str) -> String {
    let m: String = marker
        .chars()
        .map(|c| {
            if matches!(c, ',' | '\n' | '\r' | '"') {
                ' '
            } else {
                c
            }
        })
        .collect();
    match r {
        Some(r) => format!(
            "{time},{:.1},{},{:.1},{:.0},{:.1},{:.2},{},{:08b},{},{},{}",
            r.in_v,
            opt(r.fault_v),
            r.out_v,
            r.load,
            r.hz,
            r.batt_v,
            opt(r.temp),
            r.flags.0,
            r.charge.map(|c| format!("{c:.0}")).unwrap_or_default(),
            opt(ambient),
            m.trim()
        ),
        None => format!("{time},,,,,,,,,,,{}", m.trim()),
    }
}

pub fn append(path: &Path, line: &str) -> Result<(), String> {
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    // keep one old file: 8 MB is about 60 000 rows (40 days at one a minute)
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = std::fs::rename(path, path.with_extension("old.csv"));
    }
    let new = std::fs::metadata(path)
        .map(|m| m.len() == 0)
        .unwrap_or(true);
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    let mut s = String::with_capacity(line.len() + HEADER.len() + 4);
    if new {
        s.push_str(HEADER);
        s.push_str("\r\n");
    }
    s.push_str(line);
    s.push_str("\r\n");
    f.write_all(s.as_bytes()).map_err(|e| e.to_string())
}

/// Markers in file order, with their timestamps.
pub fn markers(text: &str) -> Vec<(String, String)> {
    text.lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split(',').collect();
            (f.len() >= 12 && !f[11].trim().is_empty())
                .then(|| (f[0].to_string(), f[11].trim().to_string()))
        })
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bin {
    /// lower edge of the load bin (%), 10 % wide
    pub lo: u32,
    pub before: Option<(f32, usize)>,
    pub after: Option<(f32, usize)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Compare {
    pub marker: String,
    pub at: String,
    /// true: temperature minus room temperature; false: raw UPS temperature
    pub over_ambient: bool,
    pub bins: Vec<Bin>,
    pub before_n: usize,
    pub after_n: usize,
}

/// Compare readings before and after the `idx`-th marker.
pub fn compare(text: &str, idx: usize) -> Option<Compare> {
    struct R {
        load: f32,
        temp: f32,
        amb: Option<f32>,
        after: bool,
    }
    let mut rows = Vec::new();
    let mut seen = 0usize;
    let mut cmp = Compare::default();
    for l in text.lines().skip(1) {
        let f: Vec<&str> = l.split(',').collect();
        if f.len() < 12 {
            continue;
        }
        if !f[11].trim().is_empty() {
            if seen == idx {
                cmp.marker = f[11].trim().to_string();
                cmp.at = f[0].to_string();
            }
            seen += 1;
            continue;
        }
        let (Ok(load), Ok(temp)) = (f[4].parse::<f32>(), f[7].parse::<f32>()) else {
            continue;
        };
        rows.push(R {
            load,
            temp,
            amb: f[10].parse().ok(),
            after: seen > idx,
        });
    }
    if seen <= idx {
        return None;
    }
    let with_amb = rows.iter().filter(|r| r.amb.is_some()).count();
    cmp.over_ambient = with_amb * 2 >= rows.len() && with_amb > 0;
    let mut acc = [[(0.0f64, 0usize); 2]; 11];
    for r in &rows {
        let v = match (cmp.over_ambient, r.amb) {
            (true, Some(a)) => r.temp - a,
            (true, None) => continue,
            (false, _) => r.temp,
        };
        let b = ((r.load / 10.0) as usize).min(10);
        let side = &mut acc[b][r.after as usize];
        side.0 += v as f64;
        side.1 += 1;
        if r.after {
            cmp.after_n += 1;
        } else {
            cmp.before_n += 1;
        }
    }
    let mean = |(s, n): (f64, usize)| (n > 0).then(|| ((s / n as f64) as f32, n));
    cmp.bins = acc
        .iter()
        .enumerate()
        .filter(|(_, a)| a[0].1 + a[1].1 > 0)
        .map(|(i, a)| Bin {
            lo: i as u32 * 10,
            before: mean(a[0]),
            after: mean(a[1]),
        })
        .collect();
    Some(cmp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ups::megatec::parse_q1;

    #[test]
    fn rows_markers_and_before_after() {
        let r = parse_q1("(225.0 000.0 226.0 014 50.0 26.9 33.0 00001001").unwrap();
        let line = row("2026-12-05 14:00:00", Some(&r), Some(24.0), "");
        assert_eq!(
            line,
            "2026-12-05 14:00:00,225.0,0.0,226.0,14,50.0,26.90,33.0,00001001,,24.0,"
        );
        let mut csv = String::from(HEADER);
        csv.push('\n');
        for (load, temp, amb) in [(14, 33.0, 24.0), (16, 34.0, 24.0), (25, 36.0, 25.0)] {
            let r = Reading {
                load: load as f32,
                temp: Some(temp),
                ..r
            };
            csv += &row("t0", Some(&r), Some(amb), "");
            csv.push('\n');
        }
        csv += &row("t1", None, None, "fan, swapped");
        csv.push('\n');
        for (load, temp) in [(15, 31.0), (12, 30.0)] {
            let r = Reading {
                load: load as f32,
                temp: Some(temp),
                ..r
            };
            csv += &row("t2", Some(&r), Some(24.0), "");
            csv.push('\n');
        }
        assert_eq!(
            markers(&csv),
            [("t1".to_string(), "fan  swapped".to_string())]
        );
        let c = compare(&csv, 0).unwrap();
        assert!(c.over_ambient);
        assert_eq!((c.before_n, c.after_n), (3, 2));
        let b10 = c.bins.iter().find(|b| b.lo == 10).unwrap();
        assert_eq!(b10.before, Some((9.5, 2)));
        assert_eq!(b10.after, Some((6.5, 2)));
        assert!(compare(&csv, 1).is_none());
    }

    #[test]
    fn append_writes_header_once() {
        let p = std::env::temp_dir().join(format!("mapulse-ups-{}.csv", std::process::id()));
        let _ = std::fs::remove_file(&p);
        append(&p, "a").unwrap();
        append(&p, "b").unwrap();
        let s = std::fs::read_to_string(&p).unwrap();
        assert_eq!(s, format!("{HEADER}\r\na\r\nb\r\n"));
        let _ = std::fs::remove_file(&p);
    }
}
