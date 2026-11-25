//! NVIDIA GPUs through NVML (nvml.dll ships with every NVIDIA driver).
//! Loaded dynamically: on machines without an NVIDIA GPU this backend is
//! simply absent. NVML calls are cheap driver queries (no polling threads).

use super::{Backend, Batch, Kind, Role, SourceState};
use nvml_wrapper::Nvml;
use nvml_wrapper::enum_wrappers::device::{Clock, TemperatureSensor};

struct Dev {
    name: String,
    p: String, // id prefix "nvml/0"
    fans: u32,
    rpm_ok: bool,
    power_ok: bool,
    codec_ok: bool,
}

pub struct Nv {
    nvml: Nvml,
    devs: Vec<Dev>,
}

impl Nv {
    pub fn new() -> Option<Self> {
        let nvml = Nvml::init().ok()?;
        let n = nvml.device_count().ok()?;
        let mut devs = Vec::new();
        for i in 0..n {
            let Ok(d) = nvml.device_by_index(i) else {
                continue;
            };
            devs.push(Dev {
                name: d.name().unwrap_or_else(|_| format!("NVIDIA GPU {i}")),
                p: format!("nvml/{i}"),
                fans: d.num_fans().unwrap_or(0),
                rpm_ok: true,
                power_ok: true,
                codec_ok: true,
            });
        }
        if devs.is_empty() {
            return None;
        }
        Some(Self { nvml, devs })
    }
}

impl Backend for Nv {
    fn poll(&mut self, b: &mut Batch) {
        b.status(
            "NVIDIA NVML",
            SourceState::Active,
            format!("{} GPU(s)", self.devs.len()),
        );
        for (i, dv) in self.devs.iter_mut().enumerate() {
            let Ok(d) = self.nvml.device_by_index(i as u32) else {
                continue;
            };
            let first = i == 0;
            let g = dv.name.as_str();
            let p = dv.p.as_str();
            let mut push = |role: Option<Role>, suffix: &str, name: &str, kind: Kind, v: f32| {
                let id = format!("{p}/{suffix}");
                match role {
                    Some(r) if first => b.push_role(r, &id, g, name, kind, v),
                    _ => {
                        b.push(&id, g, name, kind, v);
                    }
                }
            };
            if let Ok(t) = d.temperature(TemperatureSensor::Gpu) {
                push(
                    Some(Role::GpuTemp),
                    "temp",
                    "GPU temperature",
                    Kind::Temperature,
                    t as f32,
                );
            }
            if let Ok(u) = d.utilization_rates() {
                push(
                    Some(Role::GpuLoad),
                    "load",
                    "GPU load",
                    Kind::Load,
                    u.gpu as f32,
                );
                push(
                    Some(Role::GpuMemCtrlLoad),
                    "memctrl",
                    "Memory controller",
                    Kind::Load,
                    u.memory as f32,
                );
            }
            if let Ok(m) = d.memory_info() {
                push(
                    Some(Role::GpuVramUsed),
                    "vram/used",
                    "VRAM used",
                    Kind::Data,
                    m.used as f32,
                );
                push(
                    Some(Role::GpuVramTotal),
                    "vram/total",
                    "VRAM total",
                    Kind::Data,
                    m.total as f32,
                );
                if m.total > 0 {
                    push(
                        None,
                        "vram/load",
                        "VRAM load",
                        Kind::Load,
                        m.used as f32 / m.total as f32 * 100.0,
                    );
                }
            }
            if let Ok(c) = d.clock_info(Clock::Graphics) {
                push(
                    Some(Role::GpuClock),
                    "clock/core",
                    "Core clock",
                    Kind::Clock,
                    c as f32,
                );
            }
            if let Ok(c) = d.clock_info(Clock::Memory) {
                push(
                    Some(Role::GpuMemClock),
                    "clock/mem",
                    "Memory clock",
                    Kind::Clock,
                    c as f32,
                );
            }
            if let Ok(c) = d.clock_info(Clock::Video) {
                push(None, "clock/video", "Video clock", Kind::Clock, c as f32);
            }
            if dv.power_ok {
                match d.power_usage() {
                    Ok(mw) => push(
                        Some(Role::GpuPower),
                        "power",
                        "Board power",
                        Kind::Power,
                        mw as f32 / 1000.0,
                    ),
                    Err(_) => dv.power_ok = false,
                }
                if let Ok(l) = d.power_management_limit() {
                    push(
                        None,
                        "power/limit",
                        "Power limit",
                        Kind::Power,
                        l as f32 / 1000.0,
                    );
                }
            }
            for f in 0..dv.fans {
                if let Ok(pct) = d.fan_speed(f) {
                    let role = (f == 0).then_some(Role::GpuFanPct);
                    push(
                        role,
                        &format!("fan/{f}/pct"),
                        &format!("Fan {} duty", f + 1),
                        Kind::Control,
                        pct as f32,
                    );
                }
                if dv.rpm_ok {
                    match d.fan_speed_rpm(f) {
                        Ok(rpm) => {
                            let role = (f == 0).then_some(Role::GpuFanRpm);
                            push(
                                role,
                                &format!("fan/{f}/rpm"),
                                &format!("GPU fan {}", f + 1),
                                Kind::Fan,
                                rpm as f32,
                            );
                        }
                        Err(_) => dv.rpm_ok = false,
                    }
                }
            }
            if dv.codec_ok {
                match d.encoder_utilization() {
                    Ok(e) => push(
                        None,
                        "encoder",
                        "Video encoder",
                        Kind::Load,
                        e.utilization as f32,
                    ),
                    Err(_) => dv.codec_ok = false,
                }
                if let Ok(e) = d.decoder_utilization() {
                    push(
                        None,
                        "decoder",
                        "Video decoder",
                        Kind::Load,
                        e.utilization as f32,
                    );
                }
            }
        }
    }
}

/// Placeholder that only reports status when NVML is disabled/absent.
pub struct Missing(pub bool);

impl Backend for Missing {
    fn poll(&mut self, b: &mut Batch) {
        if self.0 {
            b.status(
                "NVIDIA NVML",
                SourceState::Unavailable,
                "no NVIDIA GPU / driver",
            );
        } else {
            b.status("NVIDIA NVML", SourceState::Off, "disabled");
        }
    }
}
