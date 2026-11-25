//! Fans and pumps: what each tachometer is (CPU fan, case fan, pump, ...),
//! how it is named and drawn. Combines the user's settings (`[fans]` in
//! config.toml) with automatic detection.
//!
//! Pump detection, strongest first:
//! 1. the header/channel name says so: `PUMP`, `AIO_PUMP`, `W_PUMP`,
//!    `Pump Fan`, ... (Super I/O names from LibreHardwareMonitor / HWiNFO);
//! 2. the sensor belongs to an AIO / water-cooling controller LHM supports
//!    (NZXT Kraken, Corsair iCUE/Hydro, Aqua Computer D5 Next / Aquastream,
//!    ...): its "Pump" channel is the pump, the other fans are radiator fans;
//! 3. a *suggestion* only (never applied automatically): an unnamed header
//!    that has run at a steady 1500–5000 rpm for a while looks like a pump
//!    on a fan header (pumps run at a fixed high speed, fans follow load).

use crate::config::{Config, FanIcon, FanRole};
use crate::sensors::{Kind, Role, Sensor, Store};

/// AIO / custom-loop controllers (group = device name in LHM / HWiNFO).
const AIO_GROUPS: &[&str] = &[
    "kraken",
    "nzxt",
    "corsair h",
    "icue h",
    "hydro",
    "commander",
    "d5 next",
    "aquastream",
    "aquaero",
    "octo",
    "quadro",
    "high flow",
    "farbwerk",
    "lian li galahad",
    "asetek",
    "ek-",
    "liquid",
    "aio",
];

/// Detected role of a fan sensor from its names alone.
pub fn detect(group: &str, name: &str, id: &str) -> FanRole {
    let n = name.to_ascii_lowercase();
    let g = group.to_ascii_lowercase();
    let i = id.to_ascii_lowercase();
    if n.contains("pump") || n.contains("w_pump") || n.contains("wpump") || i.contains("/pump") {
        return FanRole::Pump;
    }
    let aio = AIO_GROUPS.iter().any(|k| g.contains(k));
    if aio {
        return FanRole::Radiator;
    }
    if g.contains("geforce")
        || g.contains("radeon")
        || g.contains("nvidia")
        || g.contains("gpu")
        || n.starts_with("gpu")
        || i.starts_with("nvml/")
    {
        return FanRole::Gpu;
    }
    if n.contains("cpu") {
        return FanRole::Cpu;
    }
    if n.contains("sys") || n.contains("chassis") || n.contains("case") || n.contains("cha_") {
        return FanRole::Case;
    }
    FanRole::Auto
}

/// Pump-like by behaviour: steady high rpm. Returns the average rpm.
pub fn pump_like(s: &Sensor) -> Option<f32> {
    if s.kind != Kind::Fan || s.hist.len() < 20 {
        return None;
    }
    let v: Vec<f32> = s.hist.iter().collect();
    let v = &v[v.len() - 20..];
    let mean = v.iter().sum::<f32>() / v.len() as f32;
    if !(1500.0..=5000.0).contains(&mean) {
        return None;
    }
    let var = v.iter().map(|x| (x - mean) * (x - mean)).sum::<f32>() / v.len() as f32;
    (var.sqrt() <= mean * 0.02).then_some(mean)
}

fn is_gpu_fan(st: &Store, s: &Sensor) -> bool {
    [Role::GpuFanRpm, Role::GpuFanPct]
        .iter()
        .any(|r| st.role(*r).is_some_and(|g| g.id == s.id))
}

/// What `Auto` resolves to for this sensor.
pub fn auto_role(st: &Store, s: &Sensor) -> FanRole {
    if is_gpu_fan(st, s) {
        return FanRole::Gpu;
    }
    match detect(&s.group, &s.name, &s.id) {
        FanRole::Auto if st.role(Role::CpuFan).is_some_and(|c| c.id == s.id) => FanRole::Cpu,
        r => r,
    }
}

/// Effective role: the user's choice, else detection.
pub fn role(cfg: &Config, st: &Store, s: &Sensor) -> FanRole {
    match cfg.fans.get(&s.id).map(|f| f.role) {
        Some(r) if r != FanRole::Auto => r,
        _ => auto_role(st, s),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Fan,
    Pump,
    Radiator,
}

pub fn icon(cfg: &Config, st: &Store, s: &Sensor) -> Icon {
    match cfg.fans.get(&s.id).map(|f| f.icon).unwrap_or_default() {
        FanIcon::Fan => Icon::Fan,
        FanIcon::Pump => Icon::Pump,
        FanIcon::Radiator => Icon::Radiator,
        FanIcon::Auto => match role(cfg, st, s) {
            FanRole::Pump => Icon::Pump,
            FanRole::Radiator => Icon::Radiator,
            _ => Icon::Fan,
        },
    }
}

/// Automatic short name ("CPU", "Fan 2", "Pump", "GPU").
pub fn auto_name(st: &Store, s: &Sensor) -> String {
    if is_gpu_fan(st, s) {
        return "GPU".into();
    }
    let n = s
        .name
        .replace("Fan #", "Fan ")
        .replace(" Fan", "")
        .replace('_', " ");
    let n = n.trim();
    if n.is_empty() {
        s.name.clone()
    } else {
        n.to_string()
    }
}

pub fn name(cfg: &Config, st: &Store, s: &Sensor) -> String {
    match cfg.fans.get(&s.id) {
        Some(f) if !f.name.trim().is_empty() => f.name.trim().to_string(),
        _ => auto_name(st, s),
    }
}

pub fn hidden(cfg: &Config, id: &str) -> bool {
    cfg.fans.get(id).is_some_and(|f| f.hidden)
}

/// Every fan-like sensor (tachometers, the GPU fan, duty-only GPU fan),
/// including stopped ones that have turned before. Not filtered by `hidden`.
pub fn all(st: &Store) -> Vec<&Sensor> {
    let gpu = st
        .role(Role::GpuFanRpm)
        .or_else(|| st.role(Role::GpuFanPct));
    let mut v: Vec<&Sensor> = st
        .fresh()
        .filter(|x| {
            x.kind == Kind::Fan
                && (x.target > 0.0
                    || x.max > 0.0
                    || detect(&x.group, &x.name, &x.id) == FanRole::Pump)
        })
        .collect();
    if let Some(g) = gpu
        && !v.iter().any(|x| x.id == g.id)
    {
        v.push(g);
    }
    v
}

/// The fan shown in the CPU tile: the user's pick, else a fan with role CPU.
pub fn cpu_fan<'a>(cfg: &Config, st: &'a Store) -> Option<&'a Sensor> {
    if !cfg.fans.cpu_fan.is_empty()
        && let Some(s) = st.get(&cfg.fans.cpu_fan)
    {
        return Some(s);
    }
    st.role(Role::CpuFan)
        .filter(|s| {
            cfg.fans
                .get(&s.id)
                .is_none_or(|f| f.role == FanRole::Auto || f.role == FanRole::Cpu)
        })
        .or_else(|| {
            all(st)
                .into_iter()
                .find(|s| role(cfg, st, s) == FanRole::Cpu)
        })
}

pub fn pumps<'a>(cfg: &Config, st: &'a Store) -> Vec<&'a Sensor> {
    all(st)
        .into_iter()
        .filter(|s| role(cfg, st, s) == FanRole::Pump)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pump_names() {
        for n in [
            "PUMP",
            "AIO_PUMP",
            "W_PUMP",
            "W_PUMP+",
            "Pump Fan",
            "AIO Pump",
            "Fan #7 (Pump)",
        ] {
            assert_eq!(
                detect("ASUS ROG STRIX Z790-E", n, "lhm/x"),
                FanRole::Pump,
                "{n}"
            );
        }
        assert_eq!(
            detect("NZXT Kraken X63", "Pump", "lhm/kraken/fan/0"),
            FanRole::Pump
        );
        assert_eq!(
            detect("Corsair H150i Elite", "Pump", "lhm/x"),
            FanRole::Pump
        );
        assert_eq!(detect("D5 Next", "Pump Speed", "lhm/x"), FanRole::Pump);
    }

    #[test]
    fn other_roles() {
        assert_eq!(detect("NZXT Kraken X63", "Fan", "lhm/x"), FanRole::Radiator);
        assert_eq!(
            detect("Corsair H100i", "Fan #1", "lhm/x"),
            FanRole::Radiator
        );
        assert_eq!(detect("Nuvoton NCT6798D", "CPU Fan", "lhm/x"), FanRole::Cpu);
        assert_eq!(
            detect("Nuvoton NCT6798D", "SYS_FAN1", "lhm/x"),
            FanRole::Case
        );
        assert_eq!(
            detect("Nuvoton NCT6798D", "Chassis Fan #2", "lhm/x"),
            FanRole::Case
        );
        assert_eq!(
            detect("NVIDIA GeForce RTX 5070 Ti", "GPU Fan 1", "lhm/x"),
            FanRole::Gpu
        );
        assert_eq!(detect("Nuvoton NCT6798D", "Fan #3", "lhm/x"), FanRole::Auto);
    }

    fn sensor(vals: &[f32]) -> Sensor {
        let mut s = crate::sensors::test_sensor("x", "Board", "Fan #3", Kind::Fan);
        for v in vals {
            s.hist.push(*v);
        }
        s
    }

    #[test]
    fn steady_high_rpm_looks_like_a_pump() {
        let steady: Vec<f32> = (0..30).map(|i| 2700.0 + (i % 3) as f32 * 8.0).collect();
        assert!(pump_like(&sensor(&steady)).is_some_and(|m| (m - 2708.0).abs() < 10.0));
        // a case fan following load
        let varying: Vec<f32> = (0..30).map(|i| 900.0 + i as f32 * 40.0).collect();
        assert!(pump_like(&sensor(&varying)).is_none());
        // steady but slow: a quiet fan, not a pump
        assert!(pump_like(&sensor(&[800.0; 30])).is_none());
        // too little history to tell
        assert!(pump_like(&sensor(&[2700.0; 10])).is_none());
    }
}
