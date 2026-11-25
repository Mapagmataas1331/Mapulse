//! One-shot static system information (names, OS), read from the registry.

use super::Info;
use crate::win::reg_str;
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

pub struct GpuReg {
    pub name: String,
    pub vram: Option<u64>,
}

/// Physical GPUs via DXGI (accurate names + dedicated VRAM, no driver load).
pub fn gpus() -> Vec<GpuReg> {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
    };
    let mut v = Vec::new();
    unsafe {
        let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return v;
        };
        let mut i = 0;
        while let Ok(a) = f.EnumAdapters1(i) {
            i += 1;
            let Ok(d) = a.GetDesc1() else { continue };
            if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 || d.DedicatedVideoMemory == 0 {
                continue;
            }
            let n = d
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(d.Description.len());
            let name = String::from_utf16_lossy(&d.Description[..n])
                .trim()
                .to_string();
            if v.iter().any(|g: &GpuReg| g.name == name) {
                continue;
            }
            v.push(GpuReg {
                name,
                vram: Some(d.DedicatedVideoMemory as u64),
            });
        }
    }
    // discrete (largest VRAM) first
    v.sort_by_key(|g| std::cmp::Reverse(g.vram));
    v
}

pub fn collect() -> Info {
    let cpu_name = reg_str(
        HKEY_LOCAL_MACHINE,
        "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0",
        "ProcessorNameString",
    )
    .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
    .unwrap_or_else(|| "CPU".into());
    let nt = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
    let mut os = reg_str(HKEY_LOCAL_MACHINE, nt, "ProductName").unwrap_or_else(|| "Windows".into());
    let build: u32 = reg_str(HKEY_LOCAL_MACHINE, nt, "CurrentBuild")
        .and_then(|b| b.parse().ok())
        .unwrap_or(0);
    if build >= 22000 {
        os = os.replace("Windows 10", "Windows 11");
    }
    if let Some(dv) = reg_str(HKEY_LOCAL_MACHINE, nt, "DisplayVersion") {
        os = format!("{os} {dv}");
    }
    if build > 0 {
        os = format!("{os} (build {build})");
    }
    let gpu_name = gpus()
        .into_iter()
        .next()
        .map(|g| g.name)
        .unwrap_or_default();
    Info {
        cpu_name,
        gpu_name,
        os,
        host: std::env::var("COMPUTERNAME").unwrap_or_default(),
        elevated: crate::win::is_elevated(),
    }
}
