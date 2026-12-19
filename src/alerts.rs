//! Alert levels per tile for the "alert opacity" mode: how far the tile's
//! readings are out of range (0 = calm, 1 = critical) and in which colour.
//! Pure functions of the latest readings, evaluated only while drawing.

use crate::config::{Config, FanRole};
use crate::fans;
use crate::layout::{Tile, TileKind};
use crate::sensors::{Kind, Role, Sensor, Store};
use crate::theme::{CRIT, HOT, WARM, load_color, pump_color, temp_color};
use egui::Color32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Alert {
    pub level: f32,
    pub color: Color32,
}

impl Alert {
    pub const CALM: Alert = Alert {
        level: 0.0,
        color: Color32::TRANSPARENT,
    };
    fn max(self, o: Alert) -> Alert {
        if o.level > self.level { o } else { self }
    }
}

/// linear ramp: 0 at `from`, 1 at `to`
fn ramp(v: f32, from: f32, to: f32) -> f32 {
    ((v - from) / (to - from).max(0.001)).clamp(0.0, 1.0)
}

fn temp(cfg: &Config, s: Option<&Sensor>, offset: f32) -> Alert {
    let Some(s) = s else { return Alert::CALM };
    let t = &cfg.thresholds;
    let v = s.target - offset;
    if !(-50.0..150.0).contains(&s.target) || s.target == 0.0 {
        return Alert::CALM;
    }
    // warm → hot maps to 0.35 → 1 so "warm" is already noticeable
    let mut level = if v >= t.temp_warm {
        0.35 + 0.65 * ramp(v, t.temp_warm, t.temp_hot)
    } else {
        0.0
    };
    let mut color = temp_color(t, v);
    // unstable: climbing fast (≈ 5 s window, independent of the refresh rate)
    let n = (5000 / cfg.behavior.refresh_ms.max(250)).max(1) as usize;
    if let Some(old) = s.hist.ago(n)
        && s.target - old >= cfg.alerts.temp_rise_c
        && level < 0.5
    {
        level = 0.5;
        color = WARM;
    }
    Alert { level, color }
}

fn load(cfg: &Config, v: Option<f32>, warn: f32, crit: f32) -> Alert {
    let Some(v) = v else { return Alert::CALM };
    let level = if v >= warn {
        0.3 + 0.7 * ramp(v, warn, crit)
    } else {
        0.0
    };
    Alert {
        level,
        color: load_color(&cfg.thresholds, v.max(cfg.thresholds.load_warn)),
    }
}

fn fan(cfg: &Config, st: &Store, s: &Sensor) -> Alert {
    if s.kind != Kind::Fan {
        return Alert::CALM;
    }
    let a = &cfg.alerts;
    match fans::role(cfg, st, s) {
        FanRole::Pump => {
            if s.target < 1.0 {
                Alert {
                    level: 1.0,
                    color: CRIT,
                }
            } else if s.target < a.pump_rpm_low {
                Alert {
                    level: 0.6,
                    color: pump_color(s.target),
                }
            } else {
                Alert::CALM
            }
        }
        role => {
            // a CPU fan that was turning and stopped is an alarm; other fans
            // may stop on purpose (zero-rpm modes)
            if role == FanRole::Cpu && s.target < 1.0 && s.max > 300.0 {
                return Alert {
                    level: 0.9,
                    color: CRIT,
                };
            }
            if s.target > a.fan_rpm_high {
                Alert {
                    level: 0.35 + 0.65 * ramp(s.target, a.fan_rpm_high, a.fan_rpm_high * 1.4),
                    color: HOT,
                }
            } else {
                Alert::CALM
            }
        }
    }
}

fn disks(cfg: &Config, st: &Store) -> Alert {
    let low = cfg.alerts.disk_free_pct;
    st.fresh()
        .filter(|x| x.id.starts_with("native/vol/") && x.id.ends_with("/load"))
        .map(|x| {
            let free = 100.0 - x.target;
            if free < low {
                Alert {
                    level: 0.4 + 0.6 * ramp(low - free, 0.0, low * 0.5),
                    color: if free < low * 0.5 { CRIT } else { WARM },
                }
            } else {
                Alert::CALM
            }
        })
        .fold(Alert::CALM, Alert::max)
}

fn sensor(cfg: &Config, st: &Store, s: &Sensor) -> Alert {
    let t = &cfg.thresholds;
    match s.kind {
        Kind::Temperature => temp(cfg, Some(s), 0.0),
        Kind::Load => load(cfg, Some(s.target), t.load_warn, t.load_crit),
        Kind::Fan => fan(cfg, st, s),
        // a stopped service (Linux server view) is always critical
        Kind::Other if s.unit == crate::theme::SERVICE_UNIT && s.target < 0.5 => Alert {
            level: 1.0,
            color: CRIT,
        },
        _ => Alert::CALM,
    }
}

/// Alert level of one tile.
pub fn of_tile(cfg: &Config, st: &Store, tile: &Tile) -> Alert {
    let t = &cfg.thresholds;
    let r = |role| st.role(role);
    match tile.kind {
        TileKind::Extension => crate::ext::tile_alert(&tile.ext),
        TileKind::Cpu | TileKind::CpuDetail => {
            let mut a = temp(cfg, r(Role::CpuTemp), 0.0).max(load(
                cfg,
                st.val(Role::CpuLoad),
                t.load_warn,
                t.load_crit,
            ));
            if let Some(f) = fans::cpu_fan(cfg, st) {
                a = a.max(fan(cfg, st, f));
            }
            if cfg.fans.pump_in_cpu_tile {
                for p in fans::all(st) {
                    if fans::role(cfg, st, p) == FanRole::Pump && !fans::hidden(cfg, &p.id) {
                        a = a.max(fan(cfg, st, p));
                    }
                }
            }
            a
        }
        TileKind::Gpu | TileKind::GpuDetail => temp(cfg, r(Role::GpuTemp), 0.0)
            // the hotspot normally runs 10–15 °C above the edge temperature
            .max(temp(cfg, r(Role::GpuHotspot), 12.0))
            .max(load(
                cfg,
                st.val(Role::GpuLoad),
                t.load_warn.max(90.0),
                100.0,
            )),
        TileKind::Memory => load(
            cfg,
            st.val(Role::RamLoad),
            cfg.alerts.ram_pct,
            cfg.alerts.ram_pct + (100.0 - cfg.alerts.ram_pct) * 0.7,
        ),
        TileKind::Disk => disks(cfg, st),
        TileKind::Fans => fans::all(st)
            .into_iter()
            .filter(|x| tile.sensors.is_empty() || tile.sensors.contains(&x.id))
            .filter(|x| !fans::hidden(cfg, &x.id))
            .map(|x| fan(cfg, st, x))
            .fold(Alert::CALM, Alert::max),
        TileKind::Temps => {
            if tile.sensors.is_empty() {
                [Role::CpuTemp, Role::GpuTemp, Role::MbTemp]
                    .iter()
                    .map(|&x| temp(cfg, r(x), 0.0))
                    .fold(Alert::CALM, Alert::max)
            } else {
                tile.sensors
                    .iter()
                    .filter_map(|k| st.get(k))
                    .map(|x| temp(cfg, Some(x), 0.0))
                    .fold(Alert::CALM, Alert::max)
            }
        }
        TileKind::Sensor | TileKind::List => tile
            .sensors
            .iter()
            .filter_map(|k| st.get(k))
            .map(|x| sensor(cfg, st, x))
            .fold(Alert::CALM, Alert::max),
        TileKind::Network
        | TileKind::Clock
        | TileKind::System
        | TileKind::Power
        | TileKind::Processes
        | TileKind::Audio => Alert::CALM,
        TileKind::Ups => match crate::ups::alert(&cfg.ups) {
            (l, _) if l <= 0.0 => Alert::CALM,
            (l, c) => Alert {
                level: l,
                color: if c >= 2 { CRIT } else { WARM },
            },
        },
    }
}

// ---- Native OS toast & sound notifications -------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Severity {
    #[default]
    Calm,
    Warning,
    Critical,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlertEvent {
    pub key: String,
    pub title: String,
    pub body: String,
    pub severity: Severity,
}

#[derive(Default)]
struct SensorAlertState {
    active: Severity,
    last_sent: Option<std::time::Instant>,
}

/// Evaluates sensor thresholds once per sample tick and fires OS notifications
/// with per-sensor hysteresis and cooldown. Zero overhead when disabled.
#[derive(Default)]
pub struct Notifier {
    last_tick: u64,
    states: std::collections::HashMap<String, SensorAlertState>,
}

impl Notifier {
    pub fn poll(&mut self, hwnd: isize, cfg: &Config, store: &Store) {
        if !cfg.alerts.notify || store.tick == 0 || store.tick == self.last_tick {
            return;
        }
        self.last_tick = store.tick;
        let events = self.check(cfg, store, std::time::Instant::now());
        for ev in events.into_iter().take(2) {
            crate::win::send_notification(
                hwnd,
                &ev.title,
                &ev.body,
                ev.severity == Severity::Critical,
                cfg.alerts.notify_sound,
            );
        }
    }

    pub fn check(
        &mut self,
        cfg: &Config,
        store: &Store,
        now: std::time::Instant,
    ) -> Vec<AlertEvent> {
        if !cfg.alerts.notify {
            return Vec::new();
        }
        let cooldown = std::time::Duration::from_secs(cfg.alerts.notify_cooldown_s.max(1) as u64);
        let min_sev = if cfg.alerts.notify_critical_only {
            Severity::Critical
        } else {
            Severity::Warning
        };
        let t = &cfg.thresholds;
        let a = &cfg.alerts;
        let mut out = Vec::new();

        // Key temperatures
        let temps: &[(&str, &str, Role, f32)] = &[
            ("cpu.temp", "CPU temperature", Role::CpuTemp, 0.0),
            ("gpu.temp", "GPU temperature", Role::GpuTemp, 0.0),
            ("gpu.hotspot", "GPU hotspot", Role::GpuHotspot, 12.0),
            ("mb.temp", "Motherboard temperature", Role::MbTemp, 0.0),
        ];
        for &(key, label, role, offset) in temps {
            if let Some(s) = store.role(role)
                && (-50.0..150.0).contains(&s.target)
                && s.target != 0.0
            {
                let v = s.target - offset;
                let prev = self.states.get(key).map_or(Severity::Calm, |x| x.active);
                let next = eval_high(v, t.temp_warm, t.temp_hot, 3.0, prev);
                let body = format!("{label} reached {}", fmt_temp(cfg, s.target));
                self.transition(key, label, body, next, min_sev, cooldown, now, &mut out);
            }
        }

        // CPU / GPU / RAM load
        if let Some(s) = store.role(Role::CpuLoad) {
            let key = "cpu.load";
            let prev = self.states.get(key).map_or(Severity::Calm, |x| x.active);
            let next = eval_high(s.target, t.load_warn, t.load_crit, 5.0, prev);
            let body = format!("CPU load reached {:.0}%", s.target);
            self.transition(
                key, "CPU load", body, next, min_sev, cooldown, now, &mut out,
            );
        }
        if let Some(s) = store.role(Role::GpuLoad) {
            let key = "gpu.load";
            let prev = self.states.get(key).map_or(Severity::Calm, |x| x.active);
            let next = eval_high(s.target, t.load_warn.max(90.0), 100.0, 5.0, prev);
            let body = format!("GPU load reached {:.0}%", s.target);
            self.transition(
                key, "GPU load", body, next, min_sev, cooldown, now, &mut out,
            );
        }
        if let Some(s) = store.role(Role::RamLoad) {
            let key = "ram.load";
            let crit = a.ram_pct + (100.0 - a.ram_pct) * 0.7;
            let prev = self.states.get(key).map_or(Severity::Calm, |x| x.active);
            let next = eval_high(s.target, a.ram_pct, crit, 3.0, prev);
            let body = format!("Memory usage reached {:.0}%", s.target);
            self.transition(
                key,
                "Memory usage",
                body,
                next,
                min_sev,
                cooldown,
                now,
                &mut out,
            );
        }

        // Low disk free space
        for s in store
            .fresh()
            .filter(|x| x.id.starts_with("native/vol/") && x.id.ends_with("/load"))
        {
            let free = 100.0 - s.target;
            let prev = self.states.get(&s.id).map_or(Severity::Calm, |x| x.active);
            let next = eval_low(free, a.disk_free_pct, a.disk_free_pct * 0.5, 2.0, prev);
            let title = format!("Low disk space ({})", s.name);
            let body = format!("{} has {:.1}% free space remaining", s.name, free.max(0.0));
            self.transition(&s.id, &title, body, next, min_sev, cooldown, now, &mut out);
        }

        // Fans & pumps
        for s in fans::all(store) {
            if fans::hidden(cfg, &s.id) {
                continue;
            }
            let prev = self.states.get(&s.id).map_or(Severity::Calm, |x| x.active);
            let role = fans::role(cfg, store, s);
            let (next, body) = match role {
                FanRole::Pump => {
                    if s.target < 1.0 {
                        (Severity::Critical, format!("{} stopped (0 rpm)", s.name))
                    } else if s.target < a.pump_rpm_low
                        || (prev >= Severity::Warning && s.target < a.pump_rpm_low + 50.0)
                    {
                        (
                            Severity::Warning,
                            format!("{} speed is low ({:.0} rpm)", s.name, s.target),
                        )
                    } else {
                        (Severity::Calm, String::new())
                    }
                }
                FanRole::Cpu if s.target < 1.0 && s.max > 300.0 => {
                    (Severity::Critical, format!("{} stopped (0 rpm)", s.name))
                }
                _ => {
                    if s.target > a.fan_rpm_high
                        || (prev >= Severity::Warning && s.target > a.fan_rpm_high - 100.0)
                    {
                        (
                            Severity::Warning,
                            format!("{} speed is high ({:.0} rpm)", s.name, s.target),
                        )
                    } else {
                        (Severity::Calm, String::new())
                    }
                }
            };
            self.transition(&s.id, &s.name, body, next, min_sev, cooldown, now, &mut out);
        }

        out
    }

    #[allow(clippy::too_many_arguments)]
    fn transition(
        &mut self,
        key: &str,
        label: &str,
        body: String,
        next: Severity,
        min_sev: Severity,
        cooldown: std::time::Duration,
        now: std::time::Instant,
        out: &mut Vec<AlertEvent>,
    ) {
        let st = self.states.entry(key.to_owned()).or_default();
        let prev = st.active;
        st.active = next;
        if next < min_sev || next <= prev {
            return;
        }
        let escalated_to_crit = prev == Severity::Warning && next == Severity::Critical;
        let cooled_down = st
            .last_sent
            .is_none_or(|t| now.duration_since(t) >= cooldown);
        if escalated_to_crit || cooled_down {
            st.last_sent = Some(now);
            let prefix = if next == Severity::Critical {
                "Critical"
            } else {
                "Warning"
            };
            out.push(AlertEvent {
                key: key.to_owned(),
                title: format!("Mapulse {prefix}: {label}"),
                body,
                severity: next,
            });
        }
    }
}

fn eval_high(v: f32, warn: f32, crit: f32, hyst: f32, prev: Severity) -> Severity {
    if v >= crit || (prev == Severity::Critical && v >= crit - hyst) {
        Severity::Critical
    } else if v >= warn || (prev >= Severity::Warning && v >= warn - hyst) {
        Severity::Warning
    } else {
        Severity::Calm
    }
}

fn eval_low(v: f32, warn: f32, crit: f32, hyst: f32, prev: Severity) -> Severity {
    if v < crit || (prev == Severity::Critical && v < crit + hyst) {
        Severity::Critical
    } else if v < warn || (prev >= Severity::Warning && v < warn + hyst) {
        Severity::Warning
    } else {
        Severity::Calm
    }
}

fn fmt_temp(cfg: &Config, c: f32) -> String {
    if cfg.fahrenheit {
        format!("{:.0} °F", c * 9.0 / 5.0 + 32.0)
    } else {
        format!("{:.0} °C", c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::test_sensor;

    fn temp_sensor(v: f32, hist: &[f32]) -> Sensor {
        let mut s = test_sensor("t", "CPU", "Package", Kind::Temperature);
        for h in hist {
            s.hist.push(*h);
        }
        s.target = v;
        s.value = v;
        s
    }

    #[test]
    fn temperature_levels() {
        let cfg = Config::fresh();
        assert_eq!(
            temp(&cfg, Some(&temp_sensor(50.0, &[50.0])), 0.0).level,
            0.0
        );
        let warm = temp(&cfg, Some(&temp_sensor(75.0, &[75.0])), 0.0).level;
        assert!(warm > 0.35 && warm < 1.0);
        assert_eq!(
            temp(&cfg, Some(&temp_sensor(95.0, &[95.0])), 0.0).level,
            1.0
        );
    }

    #[test]
    fn fast_rise_is_unstable() {
        let cfg = Config::fresh(); // refresh 1 s → 5-sample window
        let hist = [40.0, 41.0, 44.0, 47.0, 50.0, 52.0];
        let a = temp(&cfg, Some(&temp_sensor(52.0, &hist)), 0.0);
        assert_eq!(a.level, 0.5);
        let steady = [50.0, 50.5, 51.0, 51.5, 52.0, 52.0];
        assert_eq!(
            temp(&cfg, Some(&temp_sensor(52.0, &steady)), 0.0).level,
            0.0
        );
    }

    #[test]
    fn stopped_pump_is_critical() {
        let cfg = Config::fresh();
        let st = Store::default();
        let mut p = test_sensor("lhm/pump", "Board", "Pump", Kind::Fan);
        p.target = 0.0;
        assert_eq!(fan(&cfg, &st, &p).level, 1.0);
        p.target = 2800.0;
        assert_eq!(fan(&cfg, &st, &p).level, 0.0);
    }

    #[test]
    fn notifier_hysteresis_cooldown_and_escalation() {
        let mut cfg = Config::fresh();
        cfg.alerts.notify = true;
        cfg.alerts.notify_cooldown_s = 60;
        let mut notifier = Notifier::default();
        let t0 = std::time::Instant::now();

        let make_store = |temp_c: f32| {
            let mut st = Store::default();
            let mut b = crate::sensors::Batch::default();
            b.push_role(
                Role::CpuTemp,
                "cpu/t",
                "CPU",
                "Temp",
                Kind::Temperature,
                temp_c,
            );
            st.apply_for_test(&b);
            st
        };

        // Calm -> no alert
        assert!(notifier.check(&cfg, &make_store(55.0), t0).is_empty());

        // Crosses warm (70 C) -> fires warning once
        let evs = notifier.check(
            &cfg,
            &make_store(72.0),
            t0 + std::time::Duration::from_secs(1),
        );
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].severity, Severity::Warning);

        // Stays warm or dips inside hysteresis band (68 C > 70 - 3) -> no spam
        assert!(
            notifier
                .check(
                    &cfg,
                    &make_store(68.5),
                    t0 + std::time::Duration::from_secs(5)
                )
                .is_empty()
        );
        assert!(
            notifier
                .check(
                    &cfg,
                    &make_store(73.0),
                    t0 + std::time::Duration::from_secs(10)
                )
                .is_empty()
        );

        // Drops below hysteresis (65 C < 67 C), then re-crosses within cooldown -> suppressed
        assert!(
            notifier
                .check(
                    &cfg,
                    &make_store(65.0),
                    t0 + std::time::Duration::from_secs(15)
                )
                .is_empty()
        );
        assert!(
            notifier
                .check(
                    &cfg,
                    &make_store(72.0),
                    t0 + std::time::Duration::from_secs(20)
                )
                .is_empty()
        );

        // Escalates to critical (85 C) -> fires immediately even inside cooldown
        let evs = notifier.check(
            &cfg,
            &make_store(88.0),
            t0 + std::time::Duration::from_secs(25),
        );
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].severity, Severity::Critical);

        // Drops to calm, waits past cooldown -> fires again on next crossing
        assert!(
            notifier
                .check(
                    &cfg,
                    &make_store(60.0),
                    t0 + std::time::Duration::from_secs(90)
                )
                .is_empty()
        );
        let evs = notifier.check(
            &cfg,
            &make_store(72.0),
            t0 + std::time::Duration::from_secs(95),
        );
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].severity, Severity::Warning);
    }
}
