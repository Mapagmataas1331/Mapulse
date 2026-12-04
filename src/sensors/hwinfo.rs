//! HWiNFO shared memory reader ("Global\HWiNFO_SENS_SM2").
//! When HWiNFO is running with "Shared Memory Support" enabled this is the
//! cheapest and most complete source: HWiNFO already polls the hardware, we
//! just copy numbers out of a memory-mapped view (no driver calls at all).

use super::{Backend, Batch, Kind, Role, SourceState};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Memory::{
    FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile,
};
use windows::core::HSTRING;

const NAME: &str = "Global\\HWiNFO_SENS_SM2";
const SIG: u32 = 0x5369_5748; // "HWiS"
const SIG_DEAD: u32 = 0x4441_4544; // "DEAD"

pub struct HwInfo {
    h: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    sensors: Vec<(String, String)>, // (id prefix, display name)
    ids: Vec<String>,
}

unsafe impl Send for HwInfo {}

fn rd_u32(p: *const u8, off: usize) -> u32 {
    unsafe { std::ptr::read_unaligned(p.add(off) as *const u32) }
}
fn rd_f64(p: *const u8, off: usize) -> f64 {
    unsafe { std::ptr::read_unaligned(p.add(off) as *const f64) }
}
/// HWiNFO strings are fixed-size ANSI (Windows-1252 ~ Latin-1) buffers.
fn rd_str(p: *const u8, off: usize, max: usize) -> String {
    let s = unsafe { std::slice::from_raw_parts(p.add(off), max) };
    let end = s.iter().position(|&c| c == 0).unwrap_or(max);
    s[..end].iter().map(|&c| c as char).collect()
}

impl HwInfo {
    pub fn available() -> bool {
        unsafe {
            match OpenFileMappingW(FILE_MAP_READ.0, false, &HSTRING::from(NAME)) {
                Ok(h) => {
                    let _ = CloseHandle(h);
                    true
                }
                Err(_) => false,
            }
        }
    }

    pub fn open() -> Option<Self> {
        unsafe {
            let h = OpenFileMappingW(FILE_MAP_READ.0, false, &HSTRING::from(NAME)).ok()?;
            let view = MapViewOfFile(h, FILE_MAP_READ, 0, 0, 0);
            if view.Value.is_null() {
                let _ = CloseHandle(h);
                return None;
            }
            let s = Self {
                h,
                view,
                sensors: Vec::new(),
                ids: Vec::new(),
            };
            if rd_u32(s.base(), 0) != SIG {
                return None;
            }
            Some(s)
        }
    }

    fn base(&self) -> *const u8 {
        self.view.Value as *const u8
    }
}

impl Drop for HwInfo {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.h);
        }
    }
}

fn role_for(group: &str, label: &str, kind: Kind) -> Option<Role> {
    let g = group.to_ascii_lowercase();
    let l = label.to_ascii_lowercase();
    let is_cpu = g.starts_with("cpu [#0]") || g.contains("cpu [#0]") || g.contains("enhanced");
    let is_gpu = g.starts_with("gpu [#0]");
    match kind {
        Kind::Temperature
            if is_cpu
                && (l == "cpu package" || l.starts_with("cpu (tctl/tdie)") || l == "core max") =>
        {
            Some(Role::CpuTemp)
        }
        Kind::Temperature if is_gpu && l == "gpu temperature" => Some(Role::GpuTemp),
        Kind::Temperature if is_gpu && l.contains("hot spot") => Some(Role::GpuHotspot),
        Kind::Temperature if is_gpu && l.contains("memory junction") => Some(Role::GpuMemTemp),
        Kind::Temperature
            if (l == "motherboard" || l == "system" || l == "systin") && !is_cpu && !is_gpu =>
        {
            Some(Role::MbTemp)
        }
        Kind::Power if is_cpu && l == "cpu package power" => Some(Role::CpuPower),
        Kind::Power
            if is_gpu && (l == "gpu power" || l == "total board power (tbp)" || l == "gpu ppt") =>
        {
            Some(Role::GpuPower)
        }
        Kind::Load if l == "total cpu usage" => Some(Role::CpuLoad),
        Kind::Load if is_gpu && (l == "gpu core load" || l == "gpu utilization") => {
            Some(Role::GpuLoad)
        }
        Kind::Clock if is_gpu && l == "gpu clock" => Some(Role::GpuClock),
        Kind::Clock if is_gpu && l == "gpu memory clock" => Some(Role::GpuMemClock),
        Kind::Fan if is_gpu => Some(Role::GpuFanRpm),
        Kind::Fan if l.contains("cpu") => Some(Role::CpuFan),
        Kind::Voltage if l == "vcore" || (is_cpu && l == "cpu core voltage (svi2 tfn)") => {
            Some(Role::CpuVcore)
        }
        Kind::Voltage if is_gpu && l == "gpu core voltage" => Some(Role::GpuVoltage),
        Kind::Power if is_cpu && l == "dram power" => Some(Role::DramPower),
        _ => None,
    }
}

impl Backend for HwInfo {
    fn poll(&mut self, b: &mut Batch) {
        let p = self.base();
        let sig = rd_u32(p, 0);
        if sig != SIG {
            let why = if sig == SIG_DEAD {
                "HWiNFO closed"
            } else {
                "bad signature"
            };
            b.status("HWiNFO", SourceState::Unavailable, why);
            return;
        }
        let s_off = rd_u32(p, 20) as usize;
        let s_size = rd_u32(p, 24) as usize;
        let s_num = rd_u32(p, 28) as usize;
        let r_off = rd_u32(p, 32) as usize;
        let r_size = rd_u32(p, 36) as usize;
        let r_num = rd_u32(p, 40) as usize;
        if s_num > 4096 || r_num > 65536 || s_size < 264 || r_size < 316 {
            b.status("HWiNFO", SourceState::Unavailable, "unsupported layout");
            return;
        }
        if self.sensors.len() != s_num {
            self.sensors.clear();
            for i in 0..s_num {
                let e = unsafe { p.add(s_off + i * s_size) };
                let id = rd_u32(e, 0);
                let inst = rd_u32(e, 4);
                let user = rd_str(e, 8 + 128, 128);
                let name = if user.is_empty() {
                    rd_str(e, 8, 128)
                } else {
                    user
                };
                self.sensors.push((format!("hwi/{id:x}.{inst:x}"), name));
            }
        }
        b.status(
            "HWiNFO",
            SourceState::Active,
            format!("{s_num} sensors, {r_num} readings"),
        );
        if self.ids.len() < r_num {
            self.ids.resize(r_num, String::new());
        }
        for i in 0..r_num {
            let e = unsafe { p.add(r_off + i * r_size) };
            let ty = rd_u32(e, 0);
            let si = rd_u32(e, 4) as usize;
            let rid = rd_u32(e, 8);
            let Some((sp, group)) = self.sensors.get(si) else {
                continue;
            };
            let user = rd_str(e, 12 + 128, 128);
            let label = if user.is_empty() {
                rd_str(e, 12, 128)
            } else {
                user
            };
            let unit = rd_str(e, 268, 16);
            let mut v = rd_f64(e, 284) as f32;
            let kind = match ty {
                1 => Kind::Temperature,
                2 => Kind::Voltage,
                3 => Kind::Fan,
                4 => Kind::Current,
                5 => Kind::Power,
                6 => Kind::Clock,
                7 => Kind::Load,
                _ => Kind::Other,
            };
            // Normalise units the UI understands natively.
            let kind = match (kind, unit.as_str()) {
                (Kind::Temperature, u) if u.ends_with('F') => {
                    v = (v - 32.0) / 1.8;
                    kind
                }
                (Kind::Other, "MB") => {
                    v *= 1024.0 * 1024.0;
                    Kind::Data
                }
                (Kind::Other, "GB") => {
                    v *= 1024.0 * 1024.0 * 1024.0;
                    Kind::Data
                }
                (Kind::Other, "KB/s") => {
                    v *= 1024.0;
                    Kind::Throughput
                }
                (Kind::Other, "MB/s") => {
                    v *= 1024.0 * 1024.0;
                    Kind::Throughput
                }
                (Kind::Load, u) if u != "%" => Kind::Other,
                (Kind::Fan, "%") => Kind::Control,
                (k, _) => k,
            };
            let id = &mut self.ids[i];
            id.clear();
            use std::fmt::Write;
            let _ = write!(id, "{sp}/{rid:x}");
            if kind == Kind::Other {
                b.push_unit(id, group, &label, &unit, v);
            } else {
                b.push(id, group, &label, kind, v);
            }
            if v.is_finite()
                && let Some(r) = role_for(group, &label, kind)
            {
                b.role_last(r);
            }
        }
    }
}

pub struct Missing(pub bool);

impl Backend for Missing {
    fn poll(&mut self, b: &mut Batch) {
        if self.0 {
            b.status(
                "HWiNFO",
                SourceState::Unavailable,
                "not running / shared memory off",
            );
        } else {
            b.status("HWiNFO", SourceState::Off, "disabled");
        }
    }
}
