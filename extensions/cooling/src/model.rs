//! Shared cooling state, Mapulse v2 `reading` subscription ingestion,
//! zero-RPM / high-temp alert state machine, and Protocol v2 view builder.

use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    #[cfg_attr(not(windows), allow(dead_code))]
    FanControl,
    #[cfg_attr(windows, allow(dead_code))]
    CoolerControl,
    None,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CoolingChannel {
    pub id: String,
    pub label: String,
    pub rpm: Option<f64>,
    pub duty_pct: Option<f64>,
    pub is_pump: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TempChannel {
    pub id: String,
    pub label: String,
    pub temp_c: f64,
    pub is_coolant: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default)]
pub struct CoolingSnapshot {
    pub backend: Option<BackendKind>,
    pub backend_note: String,
    pub profiles: Vec<Profile>,
    pub active_profile_id: Option<String>,
    pub channels: Vec<CoolingChannel>,
    pub temps: Vec<TempChannel>,
}

/// Core Mapulse sensor subscriptions used to populate fan/pump/temp gauges
/// via Extension Protocol v2 `reading` frames.
pub const CORE_SUBSCRIPTIONS: &[&str] = &[
    "@cpu.fan",
    "@gpu.fan.rpm",
    "@gpu.fan.pct",
    "@cpu.temp",
    "@gpu.temp",
    "*fan*",
    "*pump*",
    "*coolant*",
    "*water*",
    "*liquid*",
    "*control*",
];

/// Ingests Mapulse v2 `reading <sensor_id> <value> <unit>` messages and
/// groups RPM / duty / temperature readings into clean channels.
#[derive(Debug, Default)]
pub struct CoreSensorIngestor {
    channels: BTreeMap<String, CoolingChannel>,
    temps: BTreeMap<String, TempChannel>,
}

impl CoreSensorIngestor {
    pub fn ingest(&mut self, sensor_id: &str, value: f64, unit: &str) {
        if !value.is_finite() {
            return;
        }
        let unit_l = unit.trim().to_ascii_lowercase();
        let id_l = sensor_id.to_ascii_lowercase();

        if unit_l == "c" || unit_l == "degc" || id_l.ends_with(".temp") || id_l.contains("temp") {
            let is_coolant = id_l.contains("coolant")
                || id_l.contains("water")
                || id_l.contains("liquid")
                || id_l.contains("aio");
            let label = if is_coolant {
                "Coolant".to_string()
            } else if sensor_id == "@cpu.temp" {
                "CPU".to_string()
            } else if sensor_id == "@gpu.temp" {
                "GPU".to_string()
            } else {
                friendly_sensor_label(sensor_id, false)
            };
            self.temps.insert(
                sensor_id.to_string(),
                TempChannel {
                    id: sensor_id.to_string(),
                    label,
                    temp_c: value,
                    is_coolant,
                },
            );
            return;
        }

        let is_rpm = unit_l == "rpm";
        let is_pct = unit_l == "pct" || unit_l == "%";
        if !is_rpm && !is_pct {
            return;
        }

        let key = canonical_channel_key(sensor_id);
        let is_pump = id_l.contains("pump") || id_l.contains("aio");
        let label = friendly_sensor_label(&key, is_pump);
        let entry = self
            .channels
            .entry(key.clone())
            .or_insert_with(|| CoolingChannel {
                id: key,
                label,
                rpm: None,
                duty_pct: None,
                is_pump,
            });
        if is_pump {
            entry.is_pump = true;
        }
        if is_rpm {
            entry.rpm = Some(value.max(0.0));
        } else if is_pct {
            entry.duty_pct = Some(value.clamp(0.0, 100.0));
        }
    }

    pub fn channels(&self) -> Vec<CoolingChannel> {
        self.channels.values().cloned().collect()
    }

    pub fn temps(&self) -> Vec<TempChannel> {
        self.temps.values().cloned().collect()
    }
}

/// Pair related RPM and duty sensor IDs into one logical channel key.
fn canonical_channel_key(sensor_id: &str) -> String {
    match sensor_id {
        "@gpu.fan.rpm" | "@gpu.fan.pct" | "nvml/0/fan/0/rpm" | "nvml/0/fan/0/pct" => {
            "gpu.fan.0".to_string()
        }
        "@cpu.fan" => "cpu.fan".to_string(),
        other => {
            for suffix in ["/rpm", "/pct", ".rpm", ".pct", "_rpm", "_pct"] {
                if let Some(stem) = other.strip_suffix(suffix) {
                    return stem.to_string();
                }
            }
            other.to_string()
        }
    }
}

fn friendly_sensor_label(key: &str, is_pump: bool) -> String {
    match key {
        "cpu.fan" | "@cpu.fan" => return "CPU Fan".to_string(),
        "gpu.fan.0" => return "GPU Fan".to_string(),
        _ => {}
    }
    if is_pump {
        return "Pump".to_string();
    }
    let last = key
        .rsplit(['/', '.', '_'])
        .find(|s| !s.is_empty())
        .unwrap_or(key);
    let cleaned = if last.chars().all(|c| c.is_ascii_digit()) {
        // e.g. "nvml/0/fan/1" -> "Fan 2" or "lhm/.../fan/0"
        let prev = key.rsplit(['/', '.', '_']).nth(1).unwrap_or("Fan");
        let num = last.parse::<usize>().map_or(1, |n| n + 1);
        format!("{} {num}", title_word(prev))
    } else {
        title_word(last)
    };
    short_label(&cleaned, 12)
}

fn title_word(w: &str) -> String {
    let mut chars = w.chars();
    match chars.next() {
        Some(first) => {
            let mut s = String::with_capacity(w.len());
            s.push(first.to_ascii_uppercase());
            s.push_str(chars.as_str());
            s
        }
        None => String::new(),
    }
}

/// Sanitize text to printable ASCII only (no tabs, newlines, or tofu glyphs).
pub fn sanitize_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\t' | '\n' | '\r' => out.push(' '),
            '\u{2013}' | '\u{2014}' => out.push('-'),
            '\u{00b0}' => {} // omit degree symbol; we use "C"
            c if c.is_ascii() && (0x20..=0x7E).contains(&(c as u32)) => out.push(c),
            _ => {}
        }
    }
    out.trim().to_string()
}

pub fn short_label(s: &str, max_len: usize) -> String {
    let clean = sanitize_ascii(s);
    if clean.len() <= max_len {
        clean
    } else {
        clean[..max_len].trim_end().to_string()
    }
}

// ---- Alert state machine ----------------------------------------------------

pub const COOLANT_WARN_C: f64 = 42.0;
pub const COOLANT_CRIT_C: f64 = 50.0;
const SPIN_THRESHOLD_RPM: f64 = 100.0;
const ZERO_STREAK_REQUIRED: u32 = 2;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum AlertState {
    #[default]
    Clear,
    Warn {
        title: String,
        message: String,
    },
    Crit {
        title: String,
        message: String,
    },
}

#[derive(Debug, Default)]
pub struct AlertTracker {
    ever_spun: HashSet<String>,
    zero_streak: HashMap<String, u32>,
    active: AlertState,
    faulted_ids: HashSet<String>,
}

impl AlertTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn active(&self) -> &AlertState {
        &self.active
    }

    pub fn is_channel_faulted(&self, id: &str) -> bool {
        self.faulted_ids.contains(id)
    }

    /// Evaluate the latest snapshot. Returns `Some(fields)` when an `alert`
    /// protocol frame should be emitted (either a new/changed alert or `clear`).
    pub fn evaluate(
        &mut self,
        channels: &[CoolingChannel],
        temps: &[TempChannel],
        alert_zero_rpm: bool,
    ) -> Option<Vec<String>> {
        self.faulted_ids.clear();
        let mut next = AlertState::Clear;

        // 1. Zero-RPM fault detection for fans/pumps that were previously spinning
        for ch in channels {
            if let Some(rpm) = ch.rpm {
                if rpm >= SPIN_THRESHOLD_RPM {
                    self.ever_spun.insert(ch.id.clone());
                    self.zero_streak.insert(ch.id.clone(), 0);
                } else if rpm < 1.0 && self.ever_spun.contains(&ch.id) {
                    let streak = self.zero_streak.entry(ch.id.clone()).or_insert(0);
                    *streak = streak.saturating_add(1);
                    if alert_zero_rpm && *streak >= ZERO_STREAK_REQUIRED {
                        self.faulted_ids.insert(ch.id.clone());
                        if !matches!(next, AlertState::Crit { .. }) {
                            let title = if ch.is_pump {
                                "Pump stopped"
                            } else {
                                "Fan stopped"
                            };
                            next = AlertState::Crit {
                                title: title.to_string(),
                                message: format!("{} 0 RPM", sanitize_ascii(&ch.label)),
                            };
                        }
                    }
                }
            }
        }

        // 2. Coolant temperature threshold alerts
        if !matches!(next, AlertState::Crit { .. })
            && let Some(coolant) = temps.iter().find(|t| t.is_coolant)
        {
            if coolant.temp_c >= COOLANT_CRIT_C {
                next = AlertState::Crit {
                    title: "Critical coolant temp".to_string(),
                    message: format!("{:.1} C", coolant.temp_c),
                };
            } else if coolant.temp_c >= COOLANT_WARN_C {
                next = AlertState::Warn {
                    title: "High coolant temp".to_string(),
                    message: format!("{:.1} C", coolant.temp_c),
                };
            }
        }

        if next == self.active {
            return None;
        }
        self.active = next.clone();
        match next {
            AlertState::Clear => Some(vec!["alert".into(), "clear".into()]),
            AlertState::Warn { title, message } => Some(vec![
                "alert".into(),
                "warn".into(),
                sanitize_ascii(&title),
                sanitize_ascii(&message),
            ]),
            AlertState::Crit { title, message } => Some(vec![
                "alert".into(),
                "crit".into(),
                sanitize_ascii(&title),
                sanitize_ascii(&message),
            ]),
        }
    }
}

// ---- Protocol v2 frame builder ----------------------------------------------

/// Build `val` export lines + `begin ... end` tile view lines for a snapshot.
pub fn render_frames(snap: &CoolingSnapshot, alerts: &AlertTracker) -> Vec<Vec<String>> {
    let mut frames: Vec<Vec<String>> = Vec::new();

    // Export key cooling metrics as Mapulse readings (ext.cooling.<key>)
    if let Some(max_rpm) = snap.channels.iter().filter_map(|c| c.rpm).reduce(f64::max) {
        frames.push(vec![
            "val".into(),
            "max_rpm".into(),
            "Peak Fan RPM".into(),
            "rpm".into(),
            format!("{max_rpm:.0}"),
        ]);
    }
    if let Some(max_duty) = snap
        .channels
        .iter()
        .filter_map(|c| c.duty_pct)
        .reduce(f64::max)
    {
        frames.push(vec![
            "val".into(),
            "max_duty".into(),
            "Peak Fan Duty".into(),
            "pct".into(),
            format!("{max_duty:.1}"),
        ]);
    }
    if let Some(coolant) = snap.temps.iter().find(|t| t.is_coolant) {
        frames.push(vec![
            "val".into(),
            "coolant".into(),
            "Coolant Temp".into(),
            "C".into(),
            format!("{:.1}", coolant.temp_c),
        ]);
    }

    frames.push(vec!["begin".into()]);

    // 1. Header
    let (head_tone, head_text) = build_header(snap, alerts.active());
    frames.push(vec!["head".into(), head_tone.into(), head_text]);

    // 2. Ring gauges (up to 4: pumps first, then highest activity fans)
    let mut ranked: Vec<&CoolingChannel> = snap.channels.iter().collect();
    ranked.sort_by(|a, b| {
        b.is_pump
            .cmp(&a.is_pump)
            .then_with(|| {
                let sa = channel_frac(a);
                let sb = channel_frac(b);
                sb.total_cmp(&sa)
            })
            .then_with(|| a.label.cmp(&b.label))
    });
    for ch in ranked.into_iter().take(4) {
        let frac = channel_frac(ch);
        let value = match ch.rpm {
            Some(rpm) => format!("{rpm:.0}"),
            None => String::new(), // empty value lets Mapulse draw percentage
        };
        let tone = if alerts.is_channel_faulted(&ch.id) {
            "bad"
        } else if ch.is_pump {
            "cool"
        } else if frac >= 0.90 {
            "hot"
        } else if frac >= 0.70 {
            "warn"
        } else {
            "ok"
        };
        frames.push(vec![
            "ring".into(),
            short_label(&ch.label, 12),
            format!("{frac:.2}"),
            value,
            tone.into(),
        ]);
    }

    // 3. Bar gauge: Coolant temp preferred, else peak fan duty, else primary temp
    if let Some(coolant) = snap.temps.iter().find(|t| t.is_coolant) {
        let frac = ((coolant.temp_c - 20.0) / 35.0).clamp(0.0, 1.0);
        let tone = if coolant.temp_c >= COOLANT_CRIT_C {
            "bad"
        } else if coolant.temp_c >= COOLANT_WARN_C {
            "warn"
        } else {
            "cool"
        };
        frames.push(vec![
            "bar".into(),
            "Coolant".into(),
            format!("{frac:.2}"),
            format!("{:.1} C", coolant.temp_c),
            tone.into(),
        ]);
    } else if let Some(max_duty) = snap
        .channels
        .iter()
        .filter_map(|c| c.duty_pct)
        .reduce(f64::max)
    {
        let frac = (max_duty / 100.0).clamp(0.0, 1.0);
        let tone = if frac >= 0.90 {
            "hot"
        } else if frac >= 0.70 {
            "warn"
        } else {
            "ok"
        };
        frames.push(vec![
            "bar".into(),
            "Peak Duty".into(),
            format!("{frac:.2}"),
            format!("{max_duty:.0}%"),
            tone.into(),
        ]);
    } else if let Some(temp) = snap.temps.first() {
        let frac = ((temp.temp_c - 25.0) / 70.0).clamp(0.0, 1.0);
        let tone = if temp.temp_c >= 85.0 {
            "hot"
        } else if temp.temp_c >= 70.0 {
            "warn"
        } else {
            "ok"
        };
        frames.push(vec![
            "bar".into(),
            short_label(&temp.label, 12),
            format!("{frac:.2}"),
            format!("{:.0} C", temp.temp_c),
            tone.into(),
        ]);
    }

    // Idle helper line if neither backend nor live sensors are present
    if snap.backend == Some(BackendKind::None) && snap.channels.is_empty() && snap.temps.is_empty()
    {
        let note = if snap.backend_note.is_empty() {
            "Install FanControl (Windows) or start coolercontrold (Linux)".to_string()
        } else {
            sanitize_ascii(&snap.backend_note)
        };
        frames.push(vec!["line".into(), note, String::new()]);
    } else if !snap.backend_note.is_empty() && snap.profiles.is_empty() {
        frames.push(vec![
            "line".into(),
            sanitize_ascii(&snap.backend_note),
            String::new(),
        ]);
    }

    // 4. Inline profile / mode selector
    if !snap.profiles.is_empty() {
        let selected_idx = snap
            .active_profile_id
            .as_deref()
            .and_then(|active| snap.profiles.iter().position(|p| p.id == active))
            .unwrap_or(0);
        let opts: Vec<String> = snap
            .profiles
            .iter()
            .map(|p| {
                let id = sanitize_ascii(&p.id).replace(['|', '='], "_");
                let name = sanitize_ascii(&p.name).replace(['|', '='], " ");
                format!("{id}={name}")
            })
            .collect();
        frames.push(vec![
            "select".into(),
            "profile".into(),
            selected_idx.to_string(),
            opts.join("|"),
        ]);
    }

    // 5. Refresh button
    frames.push(vec![
        "button".into(),
        "refresh".into(),
        "Sync".into(),
        "normal".into(),
    ]);

    frames.push(vec!["end".into()]);
    frames
}

fn channel_frac(ch: &CoolingChannel) -> f64 {
    if let Some(duty) = ch.duty_pct {
        return (duty / 100.0).clamp(0.0, 1.0);
    }
    if let Some(rpm) = ch.rpm {
        let scale = if ch.is_pump { 3000.0 } else { 2000.0 };
        return (rpm / scale).clamp(0.0, 1.0);
    }
    0.0
}

fn build_header(snap: &CoolingSnapshot, alert: &AlertState) -> (&'static str, String) {
    let active_name = snap
        .active_profile_id
        .as_deref()
        .and_then(|id| snap.profiles.iter().find(|p| p.id == id))
        .map(|p| sanitize_ascii(&p.name));

    let (base_tone, text) = match snap.backend.unwrap_or(BackendKind::None) {
        BackendKind::FanControl => match active_name {
            Some(name) => ("ok", format!("FanControl - {name}")),
            None if !snap.profiles.is_empty() => ("ok", "FanControl".to_string()),
            None => ("warn", "FanControl - No profiles".to_string()),
        },
        BackendKind::CoolerControl => match active_name {
            Some(name) => ("ok", format!("CoolerControl - {name}")),
            None => ("ok", "CoolerControl".to_string()),
        },
        BackendKind::None => {
            if !snap.channels.is_empty() {
                ("idle", "Cooling (Sensors only)".to_string())
            } else {
                ("idle", "Cooling - Idle".to_string())
            }
        }
    };

    let tone = match alert {
        AlertState::Crit { .. } => "bad",
        AlertState::Warn { .. } => "warn",
        AlertState::Clear => base_tone,
    };
    (tone, text)
}
