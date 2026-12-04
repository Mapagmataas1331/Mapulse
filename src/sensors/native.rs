//! Native Windows counters: CPU, memory, disks, network, generic GPU usage,
//! ACPI thermal zones. Everything goes through ONE PDH query, so one
//! `PdhCollectQueryData` call per tick refreshes all counters at once.
//! English counter names are used, so it works on any Windows language.

use super::{Backend, Batch, Kind, Role, SourceState};
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives};
use windows::Win32::System::Performance::*;
use windows::Win32::System::SystemInformation::{
    GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows::core::{HSTRING, PCWSTR};

const FMT: PDH_FMT = PDH_FMT(PDH_FMT_DOUBLE.0 | 0x0000_8000); // DOUBLE | NOCAP100

struct Vol {
    root: HSTRING,
    letter: char,
    id_used: String,
    id_pct: String,
    id_total: String,
    used: f32,
    total: f32,
}

pub struct Native {
    q: PDH_HQUERY,
    cpu_total: Option<PDH_HCOUNTER>,
    cpu_inst: Option<PDH_HCOUNTER>,
    cpu_freq: Option<PDH_HCOUNTER>,
    cpu_perf: Option<PDH_HCOUNTER>,
    disk_r: Option<PDH_HCOUNTER>,
    disk_w: Option<PDH_HCOUNTER>,
    disk_idle: Option<PDH_HCOUNTER>,
    net_rx: Option<PDH_HCOUNTER>,
    net_tx: Option<PDH_HCOUNTER>,
    gpu3d: Option<PDH_HCOUNTER>,
    gpumem: Option<PDH_HCOUNTER>,
    thermal: Option<PDH_HCOUNTER>,
    procs: Option<PDH_HCOUNTER>,
    threads: Option<PDH_HCOUNTER>,
    buf: Vec<u64>,
    names: Vec<(String, f64)>,
    tmp: Vec<(String, f64)>,
    vols: Vec<Vol>,
    tick: u64,
    /// configured memory speed (MT/s) and DDR generation, read once
    ram_speed: Option<(u32, u8)>,
    gpu_vram_total: Option<f32>,
    gpu_name: String,
}

unsafe impl Send for Native {}

fn add(q: PDH_HQUERY, path: &str) -> Option<PDH_HCOUNTER> {
    let mut c = PDH_HCOUNTER::default();
    let st = unsafe { PdhAddEnglishCounterW(q, &HSTRING::from(path), 0, &mut c) };
    (st == 0).then_some(c)
}

fn single(c: Option<PDH_HCOUNTER>) -> Option<f64> {
    let c = c?;
    let mut v = PDH_FMT_COUNTERVALUE::default();
    let st = unsafe { PdhGetFormattedCounterValue(c, FMT, None, &mut v) };
    if st == 0 && (v.CStatus == PDH_CSTATUS_VALID_DATA || v.CStatus == PDH_CSTATUS_NEW_DATA) {
        Some(unsafe { v.Anonymous.doubleValue })
    } else {
        None
    }
}

/// Reads a wildcard counter. If `out` is Some, instance names are collected.
fn array(c: Option<PDH_HCOUNTER>, buf: &mut Vec<u64>, out: Option<&mut Vec<(String, f64)>>) -> f64 {
    let Some(c) = c else { return 0.0 };
    let mut size = 0u32;
    let mut count = 0u32;
    let st = unsafe { PdhGetFormattedCounterArrayW(c, FMT, &mut size, &mut count, None) };
    if st != PDH_MORE_DATA || size == 0 {
        return 0.0;
    }
    let words = (size as usize).div_ceil(8) + 1;
    if buf.len() < words {
        buf.resize(words, 0);
    }
    let ptr = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
    let st = unsafe { PdhGetFormattedCounterArrayW(c, FMT, &mut size, &mut count, Some(ptr)) };
    if st != 0 {
        return 0.0;
    }
    let mut sum = 0.0;
    let mut out = out;
    for i in 0..count as usize {
        let it = unsafe { &*ptr.add(i) };
        if it.FmtValue.CStatus != PDH_CSTATUS_VALID_DATA
            && it.FmtValue.CStatus != PDH_CSTATUS_NEW_DATA
        {
            continue;
        }
        let v = unsafe { it.FmtValue.Anonymous.doubleValue };
        sum += v;
        if let Some(o) = out.as_deref_mut() {
            let name = unsafe { it.szName.to_string() }.unwrap_or_default();
            o.push((name, v));
        }
    }
    sum
}

impl Native {
    pub fn new(gpu_counters: bool) -> Self {
        let mut q = PDH_HQUERY::default();
        unsafe {
            PdhOpenQueryW(PCWSTR::null(), 0, &mut q);
        }
        let (gpu3d, gpumem) = if gpu_counters {
            (
                add(q, "\\GPU Engine(*engtype_3D)\\Utilization Percentage"),
                add(q, "\\GPU Adapter Memory(*)\\Dedicated Usage"),
            )
        } else {
            (None, None)
        };
        let g = super::sysinfo::gpus();
        let s = Self {
            cpu_total: add(q, "\\Processor Information(_Total)\\% Processor Utility"),
            cpu_inst: add(q, "\\Processor Information(*)\\% Processor Utility"),
            cpu_freq: add(q, "\\Processor Information(_Total)\\Processor Frequency"),
            cpu_perf: add(
                q,
                "\\Processor Information(_Total)\\% Processor Performance",
            ),
            disk_r: add(q, "\\PhysicalDisk(*)\\Disk Read Bytes/sec"),
            disk_w: add(q, "\\PhysicalDisk(*)\\Disk Write Bytes/sec"),
            disk_idle: add(q, "\\PhysicalDisk(*)\\% Idle Time"),
            net_rx: add(q, "\\Network Interface(*)\\Bytes Received/sec"),
            net_tx: add(q, "\\Network Interface(*)\\Bytes Sent/sec"),
            thermal: add(q, "\\Thermal Zone Information(*)\\Temperature"),
            procs: add(q, "\\System\\Processes"),
            threads: add(q, "\\System\\Threads"),
            gpu3d,
            gpumem,
            q,
            buf: Vec::new(),
            names: Vec::new(),
            tmp: Vec::new(),
            vols: Vec::new(),
            tick: 0,
            ram_speed: smbios_ram_speed(),
            gpu_vram_total: g.first().and_then(|g| g.vram).map(|v| v as f32),
            gpu_name: g
                .first()
                .map(|g| g.name.clone())
                .unwrap_or_else(|| "GPU".into()),
        };
        unsafe {
            PdhCollectQueryData(q); // prime rate counters
        }
        s
    }

    fn volumes(&mut self) {
        self.vols.retain(|_| false);
        let mask = unsafe { GetLogicalDrives() };
        for i in 0..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let letter = (b'A' + i as u8) as char;
            let root = HSTRING::from(format!("{letter}:\\"));
            if unsafe { GetDriveTypeW(&root) }
                != windows::Win32::System::WindowsProgramming::DRIVE_FIXED
            {
                continue;
            }
            self.vols.push(Vol {
                root,
                letter,
                id_used: format!("native/vol/{letter}/used"),
                id_pct: format!("native/vol/{letter}/load"),
                id_total: format!("native/vol/{letter}/total"),
                used: 0.0,
                total: 0.0,
            });
        }
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.q);
        }
    }
}

fn is_virtual_nic(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    [
        "isatap",
        "teredo",
        "loopback",
        "pseudo",
        "vethernet",
        "hyper-v",
        "virtual",
        "vmware",
        "virtualbox",
        "tap-",
        "wan miniport",
        "6to4",
    ]
    .iter()
    .any(|k| l.contains(k))
}

impl Backend for Native {
    fn poll(&mut self, b: &mut Batch) {
        self.tick += 1;
        unsafe {
            PdhCollectQueryData(self.q);
        }
        b.status("Windows counters", SourceState::Active, "PDH / kernel32");

        // ---- CPU ------------------------------------------------------------
        if let Some(v) = single(self.cpu_total) {
            b.push_role(
                Role::CpuLoad,
                "native/cpu/load",
                "CPU",
                "Total load",
                Kind::Load,
                v.min(100.0) as f32,
            );
        }
        if let (Some(f), Some(p)) = (single(self.cpu_freq), single(self.cpu_perf)) {
            b.push_role(
                Role::CpuClock,
                "native/cpu/clock",
                "CPU",
                "Effective clock",
                Kind::Clock,
                (f * p / 100.0) as f32,
            );
        }
        self.names.clear();
        array(self.cpu_inst, &mut self.buf, Some(&mut self.names));
        // instance names look like "0,5" (group,core); skip totals
        let mut cores: Vec<(u32, f64)> = self
            .names
            .iter()
            .filter(|(n, _)| !n.contains("_Total"))
            .filter_map(|(n, v)| {
                let (g, c) = n.split_once(',')?;
                Some((g.parse::<u32>().ok()? * 64 + c.parse::<u32>().ok()?, *v))
            })
            .collect();
        cores.sort_by_key(|c| c.0);
        for (i, (_, v)) in cores.iter().enumerate() {
            let v = v.min(100.0) as f32;
            let id = format!("native/cpu/core/{i}");
            b.push(&id, "CPU threads", &format!("Thread #{i}"), Kind::Load, v);
        }

        // ---- memory -----------------------------------------------------------
        let mut m = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() {
            let used = (m.ullTotalPhys - m.ullAvailPhys) as f32;
            b.push_role(
                Role::RamLoad,
                "native/ram/load",
                "Memory",
                "Load",
                Kind::Load,
                used / m.ullTotalPhys as f32 * 100.0,
            );
            b.push_role(
                Role::RamUsed,
                "native/ram/used",
                "Memory",
                "Used",
                Kind::Data,
                used,
            );
            b.push_role(
                Role::RamTotal,
                "native/ram/total",
                "Memory",
                "Total",
                Kind::Data,
                m.ullTotalPhys as f32,
            );
            b.push(
                "native/ram/avail",
                "Memory",
                "Available",
                Kind::Data,
                m.ullAvailPhys as f32,
            );
            if let Some((mts, ddr)) = self.ram_speed {
                let unit = match ddr {
                    3 => "MT/s DDR3",
                    4 => "MT/s DDR4",
                    5 => "MT/s DDR5",
                    _ => "MT/s",
                };
                b.push_unit("native/ram/speed", "Memory", "Speed", unit, mts as f32);
                b.role_last(Role::RamSpeed);
            }
            let cu = (m.ullTotalPageFile - m.ullAvailPageFile) as f32;
            b.push_role(
                Role::CommitUsed,
                "native/commit/used",
                "Memory",
                "Committed",
                Kind::Data,
                cu,
            );
            b.push_role(
                Role::CommitLimit,
                "native/commit/limit",
                "Memory",
                "Commit limit",
                Kind::Data,
                m.ullTotalPageFile as f32,
            );
        }

        // ---- disks ------------------------------------------------------------
        self.names.clear();
        array(self.disk_r, &mut self.buf, Some(&mut self.names));
        self.tmp.clear();
        array(self.disk_w, &mut self.buf, Some(&mut self.tmp));
        let reads = std::mem::take(&mut self.names);
        let writes = std::mem::take(&mut self.tmp);
        let mut idle = Vec::new();
        array(self.disk_idle, &mut self.buf, Some(&mut idle));
        let mut max_active = 0.0f32;
        for (name, r) in &reads {
            let w = writes
                .iter()
                .find(|(n, _)| n == name)
                .map(|x| x.1)
                .unwrap_or(0.0);
            let act = idle
                .iter()
                .find(|(n, _)| n == name)
                .map(|x| (100.0 - x.1).clamp(0.0, 100.0))
                .unwrap_or(0.0) as f32;
            if name == "_Total" {
                b.push_role(
                    Role::DiskRead,
                    "native/disk/total/read",
                    "Disks",
                    "Read",
                    Kind::Throughput,
                    *r as f32,
                );
                b.push_role(
                    Role::DiskWrite,
                    "native/disk/total/write",
                    "Disks",
                    "Write",
                    Kind::Throughput,
                    w as f32,
                );
                continue;
            }
            max_active = max_active.max(act);
            let group = format!("Disk {name}");
            b.push(
                &format!("native/disk/{name}/read"),
                &group,
                "Read",
                Kind::Throughput,
                *r as f32,
            );
            b.push(
                &format!("native/disk/{name}/write"),
                &group,
                "Write",
                Kind::Throughput,
                w as f32,
            );
            b.push(
                &format!("native/disk/{name}/active"),
                &group,
                "Active time",
                Kind::Load,
                act,
            );
        }
        b.push_role(
            Role::DiskActive,
            "native/disk/active",
            "Disks",
            "Active time (busiest)",
            Kind::Load,
            max_active,
        );
        self.names = reads;
        self.tmp = writes;

        // volumes: free space changes slowly, refresh every 10 ticks
        if self.tick % 30 == 1 {
            self.volumes();
        }
        if self.tick % 10 == 1 {
            for v in &mut self.vols {
                let (mut free, mut total) = (0u64, 0u64);
                if unsafe { GetDiskFreeSpaceExW(&v.root, Some(&mut free), Some(&mut total), None) }
                    .is_ok()
                    && total > 0
                {
                    v.used = (total - free) as f32;
                    v.total = total as f32;
                }
            }
        }
        for v in &self.vols {
            if v.total > 0.0 {
                let g = format!("Volume {}:", v.letter);
                b.push(
                    &v.id_pct,
                    &g,
                    "Used space",
                    Kind::Load,
                    v.used / v.total * 100.0,
                );
                b.push(&v.id_used, &g, "Used", Kind::Data, v.used);
                b.push(&v.id_total, &g, "Size", Kind::Data, v.total);
            }
        }

        // ---- network ----------------------------------------------------------
        self.names.clear();
        array(self.net_rx, &mut self.buf, Some(&mut self.names));
        self.tmp.clear();
        array(self.net_tx, &mut self.buf, Some(&mut self.tmp));
        let (mut rx, mut tx, mut any) = (0.0, 0.0, false);
        for (name, r) in &self.names {
            if is_virtual_nic(name) {
                continue;
            }
            let t = self
                .tmp
                .iter()
                .find(|(n, _)| n == name)
                .map(|x| x.1)
                .unwrap_or(0.0);
            rx += r;
            tx += t;
            any = true;
            b.push(
                &format!("native/net/{name}/down"),
                &format!("NIC {name}"),
                "Download",
                Kind::Throughput,
                *r as f32,
            );
            b.push(
                &format!("native/net/{name}/up"),
                &format!("NIC {name}"),
                "Upload",
                Kind::Throughput,
                t as f32,
            );
        }
        if !any {
            rx = self.names.iter().map(|x| x.1).sum();
            tx = self.tmp.iter().map(|x| x.1).sum();
        }
        b.push_role(
            Role::NetDown,
            "native/net/down",
            "Network",
            "Download",
            Kind::Throughput,
            rx as f32,
        );
        b.push_role(
            Role::NetUp,
            "native/net/up",
            "Network",
            "Upload",
            Kind::Throughput,
            tx as f32,
        );

        // ---- generic GPU (AMD / Intel / any WDDM GPU when NVML is absent) ------
        if self.gpu3d.is_some() {
            let u = array(self.gpu3d, &mut self.buf, None).min(100.0) as f32;
            let name = self.gpu_name.clone();
            b.push_role(
                Role::GpuLoad,
                "native/gpu/load3d",
                &name,
                "3D load",
                Kind::Load,
                u,
            );
            let used = array(self.gpumem, &mut self.buf, None) as f32;
            b.push_role(
                Role::GpuVramUsed,
                "native/gpu/vram/used",
                &name,
                "VRAM used",
                Kind::Data,
                used,
            );
            if let Some(t) = self.gpu_vram_total {
                b.push_role(
                    Role::GpuVramTotal,
                    "native/gpu/vram/total",
                    &name,
                    "VRAM total",
                    Kind::Data,
                    t,
                );
            }
        }

        // ---- ACPI thermal zones (no driver needed, quality varies by board) -----
        self.names.clear();
        array(self.thermal, &mut self.buf, Some(&mut self.names));
        for (name, k) in &self.names {
            if *k > 200.0 && *k < 400.0 {
                let short = name.rsplit('.').next().unwrap_or(name);
                b.push(
                    &format!("native/acpi/{name}"),
                    "ACPI",
                    &format!("Thermal zone {short}"),
                    Kind::Temperature,
                    (*k - 273.15) as f32,
                );
            }
        }

        // ---- system -------------------------------------------------------------
        let up = unsafe { GetTickCount64() } as f32 / 1000.0;
        b.push_role(
            Role::Uptime,
            "native/uptime",
            "System",
            "Uptime",
            Kind::Duration,
            up,
        );
        if let Some(p) = single(self.procs) {
            b.push_role(
                Role::Processes,
                "native/procs",
                "System",
                "Processes",
                Kind::Other,
                p as f32,
            );
        }
        if let Some(t) = single(self.threads) {
            b.push_role(
                Role::Threads,
                "native/threads",
                "System",
                "Threads",
                Kind::Other,
                t as f32,
            );
        }
    }
}

/// Configured memory speed from the SMBIOS tables (type 17 "Memory Device"):
/// the fastest populated module's configured speed in MT/s, and the DDR
/// generation. One firmware-table read at startup, nothing per tick.
fn smbios_ram_speed() -> Option<(u32, u8)> {
    use windows::Win32::System::SystemInformation::{
        FIRMWARE_TABLE_PROVIDER, GetSystemFirmwareTable,
    };
    let rsmb = FIRMWARE_TABLE_PROVIDER(u32::from_be_bytes(*b"RSMB"));
    let n = unsafe { GetSystemFirmwareTable(rsmb, 0, None) } as usize;
    if n < 8 {
        return None;
    }
    let mut buf = vec![0u8; n];
    let got = unsafe { GetSystemFirmwareTable(rsmb, 0, Some(&mut buf)) } as usize;
    parse_smbios_ram(buf.get(8..got.min(n))?)
}

/// `t` is the raw structure table (after the 8-byte RawSMBIOSData header).
fn parse_smbios_ram(t: &[u8]) -> Option<(u32, u8)> {
    let mut best: Option<(u32, u8)> = None;
    let mut i = 0;
    while i + 4 <= t.len() {
        let typ = t[i];
        let len = t[i + 1] as usize;
        if len < 4 || i + len > t.len() {
            break;
        }
        let s = &t[i..i + len];
        let w = |o: usize| {
            s.get(o..o + 2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]) as u32)
        };
        let d = |o: usize| {
            s.get(o..o + 4)
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        };
        if typ == 17 && w(0x0C).is_some_and(|size| size != 0) {
            // configured speed (2.7+), else the module's rated speed
            let mut mts = w(0x20).filter(|&v| v != 0).or(w(0x15)).unwrap_or(0);
            if mts == 0xFFFF {
                mts = d(0x58).filter(|&v| v != 0).or(d(0x54)).unwrap_or(0);
            }
            let ddr = match s.get(0x12) {
                Some(0x18) => 3,
                Some(0x1A) => 4,
                Some(0x22) => 5,
                Some(0x1B) | Some(0x1D) => 3, // LPDDR3 variants
                Some(0x1E) => 4,              // LPDDR4
                Some(0x23) => 5,              // LPDDR5
                _ => 0,
            };
            if mts > 0 && best.is_none_or(|b| mts > b.0) {
                best = Some((mts, ddr));
            }
        }
        if typ == 127 {
            break;
        }
        // skip the formatted area, then the string set (ends with 00 00)
        let mut j = i + len;
        while j + 1 < t.len() && !(t[j] == 0 && t[j + 1] == 0) {
            j += 1;
        }
        i = j + 2;
    }
    best
}

#[cfg(test)]
mod smbios_tests {
    #[test]
    fn parses_type17() {
        // one type-17 record (len 0x28) with size 16 GB, DDR4, configured 3200
        let mut r = vec![0u8; 0x28];
        r[0] = 17;
        r[1] = 0x28;
        r[0x0C] = 0x00;
        r[0x0D] = 0x40; // 16384 MB
        r[0x12] = 0x1A;
        r[0x15..0x17].copy_from_slice(&2666u16.to_le_bytes());
        r[0x20..0x22].copy_from_slice(&3200u16.to_le_bytes());
        r.extend_from_slice(&[0, 0]);
        r.extend_from_slice(&[127, 4, 0, 0, 0, 0]);
        assert_eq!(super::parse_smbios_ram(&r), Some((3200, 4)));
    }
}
