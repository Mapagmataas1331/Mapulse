//! Linux backend: everything comes from the kernel's text interfaces
//! (/proc, /sys/class/hwmon, cgroups), read with plain file reads into reused
//! buffers. No daemon, no root, no library. The only optional extra is the
//! SMART temperature of disks without a hwmon driver (USB SSDs): a
//! `sudo -n smartctl` run once a minute, only while the stats are shown, and
//! only for disks the user listed (it needs a sudoers rule, see the README).

use super::{Backend, Batch, Info, Kind, Role, SourceState};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Read a small sysfs/proc file into `buf` (reused), trimmed.
fn read_into<'a>(path: &Path, buf: &'a mut String) -> Option<&'a str> {
    buf.clear();
    std::fs::File::open(path).ok()?.read_to_string(buf).ok()?;
    Some(buf.trim())
}

fn read_num(path: &Path, buf: &mut String) -> Option<f64> {
    read_into(path, buf)?.parse().ok()
}

fn read_str(path: &Path) -> Option<String> {
    let s = std::fs::read_to_string(path).ok()?;
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_string())
}

/// applesmc exposes every SMC key; each read is a slow round trip to the SMC,
/// so only these well-known ones are read (Intel MacBook / iMac / Mac mini).
const SMC_TEMPS: &[(&str, &str, Option<Role>)] = &[
    ("TCGC", "GPU (PECI)", Some(Role::GpuTemp)),
    ("TG0D", "GPU die", Some(Role::GpuTemp)),
    ("TG0P", "GPU proximity", Some(Role::GpuTemp)),
    ("TC0P", "CPU proximity", None),
    ("TPCD", "PCH die", Some(Role::MbTemp)),
    ("TM0P", "Memory proximity", None),
    ("Th1H", "Heat pipe", None),
    ("TA0V", "Ambient", None),
    ("TA0P", "Ambient", None),
    ("Ts0P", "Palm rest", None),
    ("TB0T", "Battery", None),
];

struct HwTemp {
    path: PathBuf,
    id: String,
    group: String,
    name: String,
    role: Option<Role>,
    /// millidegrees per degree (1000 for hwmon)
    div: f64,
}

/// Voltage / power / current: (path, id, group, name, kind, divisor, role)
struct HwOther {
    path: PathBuf,
    id: String,
    group: String,
    name: String,
    kind: Kind,
    div: f64,
    role: Option<Role>,
}

/// What a machine has, for picking default tiles.
pub struct Have {
    pub gpu: bool,
    pub temps: bool,
    pub fans: bool,
    pub services: Vec<String>,
}

struct HwFan {
    path: PathBuf,
    id: String,
    group: String,
    name: String,
}

struct Vol {
    mount: String,
    id_pct: String,
    id_used: String,
    id_total: String,
    group: String,
    used: f32,
    total: f32,
}

struct Smart {
    dev: String,
    dtype: String,
    id: String,
    group: String,
    name: String,
    child: Option<std::process::Child>,
    last: Option<Instant>,
    temp: Option<f32>,
    failed: bool,
    /// polls still to skip after a trouble sign (see poll_smart)
    skip: u32,
    /// the back-off was already logged for this streak
    warned: bool,
}

struct Svc {
    events: PathBuf,
    /// /run/systemd/units/invocation:<unit>: a symlink present while the unit is
    /// active, including oneshot units with RemainAfterExit that own no cgroup.
    /// It dangles (points at the bare invocation id), so it is checked with
    /// symlink_metadata, which does not follow the link
    invocation: PathBuf,
    id: String,
    name: String,
}

#[derive(Default, Clone, Copy)]
struct CpuT {
    busy: u64,
    total: u64,
}

pub struct Linux {
    buf: String,
    tick: u64,
    procs: f32,
    last: Option<Instant>,
    cpu: Vec<CpuT>,
    disks: Vec<String>,
    disk_prev: HashMap<String, (u64, u64, u64)>,
    net_prev: HashMap<String, (u64, u64)>,
    temps: Vec<HwTemp>,
    fans: Vec<HwFan>,
    others: Vec<HwOther>,
    cpu_temp: Option<usize>,
    vram: Option<(PathBuf, PathBuf)>,
    freqs: Vec<PathBuf>,
    gpu_clock: Option<PathBuf>,
    gpu_busy: Option<PathBuf>,
    rapl: Option<(PathBuf, f64, Option<Instant>)>,
    bat: Option<PathBuf>,
    vols: Vec<Vol>,
    smart: Vec<Smart>,
    svcs: Vec<Svc>,
}

impl Linux {
    pub fn new() -> Self {
        let cfg = crate::config::Config::load();
        Self::with(&cfg.linux)
    }

    pub fn with(lc: &crate::config::LinuxCfg) -> Self {
        let mut s = Self {
            buf: String::with_capacity(4096),
            tick: 0,
            procs: 0.0,
            last: None,
            cpu: Vec::new(),
            disks: whole_disks(),
            disk_prev: HashMap::new(),
            net_prev: HashMap::new(),
            temps: Vec::new(),
            fans: Vec::new(),
            others: Vec::new(),
            cpu_temp: None,
            vram: None,
            freqs: Vec::new(),
            gpu_clock: None,
            gpu_busy: None,
            rapl: None,
            bat: None,
            vols: Vec::new(),
            smart: Vec::new(),
            svcs: Vec::new(),
        };
        s.discover_hwmon();
        s.discover_thermal();
        s.discover_misc();
        s.volumes();
        for d in &lc.smart {
            // see SmartDisk::allow_usb: a SMART poll can knock a USB disk
            // off the bus, so USB disks are opt-in per disk
            let usb = d.dev.contains("/usb-") || d.dev.contains("usb-");
            if usb && !d.allow_usb {
                continue;
            }
            let key: String = d
                .name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            s.smart.push(Smart {
                dev: d.dev.clone(),
                dtype: d.dtype.clone(),
                id: format!("linux/smart/{key}/temp"),
                group: format!("Disk {}", d.name),
                name: d.name.clone(),
                child: None,
                last: None,
                temp: None,
                failed: false,
                skip: 0,
                warned: false,
            });
        }
        let units = if lc.services.is_empty() {
            detect_services()
        } else {
            lc.services.clone()
        };
        for u in units {
            let unit = if u.contains('.') {
                u.clone()
            } else {
                format!("{u}.service")
            };
            let base = unit.trim_end_matches(".service");
            s.svcs.push(Svc {
                events: PathBuf::from(format!("/sys/fs/cgroup/system.slice/{unit}/cgroup.events")),
                invocation: PathBuf::from(format!("/run/systemd/units/invocation:{unit}")),
                id: format!("linux/svc/{base}"),
                name: service_name(base),
            });
        }
        s
    }

    /// What this machine has (for the default layout).
    pub fn summary(&self) -> Have {
        Have {
            gpu: self.gpu_busy.is_some()
                || self.vram.is_some()
                || self
                    .temps
                    .iter()
                    .any(|t| t.role == Some(Role::GpuTemp) && t.group == "GPU"),
            temps: !self.temps.is_empty(),
            fans: !self.fans.is_empty(),
            services: self.svcs.iter().map(|s| s.id.clone()).collect(),
        }
    }

    /// ACPI thermal zones, only when no hwmon driver reports temperatures
    /// (some ARM boards, VMs); skips zones that duplicate a hwmon chip.
    fn discover_thermal(&mut self) {
        if !self.temps.is_empty() {
            return;
        }
        let Ok(rd) = std::fs::read_dir("/sys/class/thermal") else {
            return;
        };
        let mut v: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("thermal_zone"))
            })
            .collect();
        v.sort();
        for z in v {
            let ty = read_str(&z.join("type")).unwrap_or_else(|| "zone".into());
            let n = z
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("tz")
                .to_string();
            let role = (ty.contains("pkg") || ty.contains("cpu") || ty.contains("soc"))
                .then_some(Role::CpuTemp);
            self.temps.push(HwTemp {
                path: z.join("temp"),
                id: format!("linux/thermal/{n}"),
                group: "Thermal zones".into(),
                name: ty,
                role,
                div: 1000.0,
            });
        }
        self.cpu_temp = self
            .temps
            .iter()
            .position(|t| t.role == Some(Role::CpuTemp));
    }

    fn discover_hwmon(&mut self) {
        let Ok(rd) = std::fs::read_dir("/sys/class/hwmon") else {
            return;
        };
        let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        dirs.sort_by_key(|p| {
            let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            n.trim_start_matches("hwmon").parse::<u32>().unwrap_or(0)
        });
        for h in dirs {
            // old-style drivers (applesmc) keep their files on the device
            let (dir, name) = match read_str(&h.join("name")) {
                Some(n) => (h.clone(), n),
                None => {
                    let d = h.join("device");
                    match read_str(&d.join("name")) {
                        Some(n) => (d, n),
                        None => continue,
                    }
                }
            };
            let hw = h
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("hw")
                .to_string();
            let group = match name.as_str() {
                "coretemp" | "k10temp" | "zenpower" => "CPU".to_string(),
                "nvme" => read_str(&h.join("device/model"))
                    .map(|m| format!("NVMe {m}"))
                    .unwrap_or_else(|| "NVMe".into()),
                "applesmc" => "Apple SMC".into(),
                "amdgpu" | "nouveau" | "radeon" | "xe" | "i915" => "GPU".into(),
                "drivetemp" => read_str(&h.join("device/model"))
                    .map(|m| format!("Disk {m}"))
                    .unwrap_or_else(|| "Disk".into()),
                "acpitz" => "ACPI".into(),
                n if n.starts_with("BAT") => "Battery".into(),
                n => n.to_string(),
            };
            let Ok(files) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut names: Vec<String> = files
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|f| {
                    f.ends_with("_input") || (f.starts_with("power") && f.ends_with("_average"))
                })
                .collect();
            names.sort_by_key(|f| {
                let num: String = f.chars().filter(|c| c.is_ascii_digit()).collect();
                (
                    f.chars().take(3).collect::<String>(),
                    num.parse::<u32>().unwrap_or(0),
                )
            });
            for f in names {
                let stem = f.trim_end_matches("_input").trim_end_matches("_average");
                let label = read_str(&dir.join(format!("{stem}_label")));
                if stem.starts_with("temp") {
                    let (nm, role) = if name == "applesmc" {
                        let key = label.clone().unwrap_or_default();
                        match SMC_TEMPS.iter().find(|(k, ..)| *k == key) {
                            Some((_, n, r)) => (n.to_string(), *r),
                            None => continue,
                        }
                    } else {
                        let l = label.unwrap_or_else(|| stem.to_string());
                        let role = match (name.as_str(), l.as_str()) {
                            ("coretemp", l) if l.starts_with("Package") => Some(Role::CpuTemp),
                            ("k10temp" | "zenpower", "Tctl" | "Tdie") => Some(Role::CpuTemp),
                            ("amdgpu", "edge") => Some(Role::GpuTemp),
                            ("amdgpu", "junction") => Some(Role::GpuHotspot),
                            ("amdgpu", "mem") => Some(Role::GpuMemTemp),
                            _ => None,
                        };
                        let l = match (name.as_str(), l.as_str()) {
                            ("coretemp", l) if l.starts_with("Package") => "Package".to_string(),
                            ("nvme", "Composite") => "NVMe".to_string(),
                            ("drivetemp", _) => "Disk".to_string(),
                            (n, l) if n.starts_with("BAT") && l.starts_with("temp") => {
                                "Battery".to_string()
                            }
                            _ => l,
                        };
                        (l, role)
                    };
                    if role == Some(Role::CpuTemp) && self.cpu_temp.is_none() {
                        self.cpu_temp = Some(self.temps.len());
                    }
                    // keep only one GPU temperature role claimant per key order
                    self.temps.push(HwTemp {
                        path: dir.join(&f),
                        id: format!("linux/{hw}/{stem}"),
                        group: group.clone(),
                        name: nm,
                        role,
                        div: 1000.0,
                    });
                } else if stem.starts_with("in")
                    || stem.starts_with("power")
                    || stem.starts_with("curr")
                {
                    // skip a second power reading of the same index
                    if self
                        .others
                        .iter()
                        .any(|o| o.id == format!("linux/{hw}/{stem}"))
                    {
                        continue;
                    }
                    let (kind, div) = if stem.starts_with("in") {
                        (Kind::Voltage, 1000.0)
                    } else if stem.starts_with("power") {
                        (Kind::Power, 1_000_000.0)
                    } else {
                        (Kind::Current, 1000.0)
                    };
                    let l = label.unwrap_or_else(|| stem.to_string());
                    let role = match (name.as_str(), kind) {
                        ("amdgpu", Kind::Power) => Some(Role::GpuPower),
                        ("amdgpu", Kind::Voltage) => Some(Role::GpuVoltage),
                        _ => None,
                    };
                    self.others.push(HwOther {
                        path: dir.join(&f),
                        id: format!("linux/{hw}/{stem}"),
                        group: group.clone(),
                        name: l,
                        kind,
                        div,
                        role,
                    });
                } else if stem.starts_with("freq") && name == "amdgpu" {
                    let l = label.unwrap_or_default();
                    if l == "sclk" || l.is_empty() {
                        self.others.push(HwOther {
                            path: dir.join(&f),
                            id: format!("linux/{hw}/{stem}"),
                            group: group.clone(),
                            name: "Clock".into(),
                            kind: Kind::Clock,
                            div: 1_000_000.0,
                            role: Some(Role::GpuClock),
                        });
                    }
                } else if stem.starts_with("fan") {
                    let l = label
                        .map(|l| l.trim().to_string())
                        .filter(|l| !l.is_empty())
                        .unwrap_or_else(|| stem.replace("fan", "Fan "));
                    let l = if name == "applesmc" && !l.to_lowercase().contains("fan") {
                        // "Left side" -> "Left fan"
                        format!("{} fan", l.trim_end_matches(" side").trim())
                    } else {
                        l
                    };
                    self.fans.push(HwFan {
                        path: dir.join(&f),
                        id: format!("linux/{hw}/{stem}"),
                        group: if name == "applesmc" {
                            "Fans".into()
                        } else {
                            group.clone()
                        },
                        name: l,
                    });
                }
            }
        }
        // the SMC key order is not the preference order: sort applesmc temps
        // so the first GPU candidate in SMC_TEMPS claims the role
        self.temps.sort_by_key(|t| {
            if t.group == "Apple SMC" {
                1 + SMC_TEMPS
                    .iter()
                    .position(|(_, n, _)| *n == t.name)
                    .unwrap_or(99)
            } else {
                0
            }
        });
        self.cpu_temp = self
            .temps
            .iter()
            .position(|t| t.role == Some(Role::CpuTemp));
    }

    fn discover_misc(&mut self) {
        if let Ok(rd) = std::fs::read_dir("/sys/devices/system/cpu/cpufreq") {
            let mut v: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path().join("scaling_cur_freq"))
                .filter(|p| p.exists())
                .collect();
            v.sort();
            self.freqs = v;
        }
        if let Ok(rd) = std::fs::read_dir("/sys/class/drm") {
            for e in rd.flatten() {
                let p = e.path();
                let n = e.file_name().to_string_lossy().to_string();
                if !n.starts_with("card") || n.contains('-') {
                    continue;
                }
                if self.gpu_clock.is_none() && p.join("gt_act_freq_mhz").exists() {
                    self.gpu_clock = Some(p.join("gt_act_freq_mhz"));
                }
                // Intel xe driver
                let xe = p.join("device/tile0/gt0/freq0/act_freq");
                if self.gpu_clock.is_none() && xe.exists() {
                    self.gpu_clock = Some(xe);
                }
                let (vu, vt) = (
                    p.join("device/mem_info_vram_used"),
                    p.join("device/mem_info_vram_total"),
                );
                if self.vram.is_none() && vu.exists() && vt.exists() {
                    self.vram = Some((vu, vt));
                }
                if self.gpu_busy.is_none() && p.join("device/gpu_busy_percent").exists() {
                    self.gpu_busy = Some(p.join("device/gpu_busy_percent"));
                }
            }
        }
        let rapl = PathBuf::from("/sys/class/powercap/intel-rapl:0/energy_uj");
        if std::fs::File::open(&rapl).is_ok() {
            self.rapl = Some((rapl, 0.0, None));
        }
        if let Ok(rd) = std::fs::read_dir("/sys/class/power_supply") {
            for e in rd.flatten() {
                let p = e.path();
                if read_str(&p.join("type")).as_deref() == Some("Battery")
                    && p.join("capacity").exists()
                {
                    self.bat = Some(p);
                    break;
                }
            }
        }
    }

    /// Mounted local filesystems, one per device (btrfs subvolumes share one).
    fn volumes(&mut self) {
        let Ok(m) = std::fs::read_to_string("/proc/self/mounts") else {
            return;
        };
        let labels = labels();
        let mut seen: Vec<String> = Vec::new();
        let mut out = Vec::new();
        for line in m.lines() {
            let mut it = line.split_whitespace();
            let (Some(dev), Some(mnt), Some(fs)) = (it.next(), it.next(), it.next()) else {
                continue;
            };
            let mnt = mnt.replace("\\040", " ");
            if !dev.starts_with("/dev/")
                || !matches!(
                    fs,
                    "ext4"
                        | "ext3"
                        | "ext2"
                        | "btrfs"
                        | "xfs"
                        | "f2fs"
                        | "zfs"
                        | "exfat"
                        | "ntfs3"
                        | "ntfs"
                        | "vfat"
                        | "bcachefs"
                )
                || mnt.starts_with("/boot")
                || mnt.starts_with("/efi")
                || mnt.starts_with("/snap")
                || mnt.starts_with("/var/lib/docker")
                || mnt.starts_with("/run/")
            {
                continue;
            }
            let real = std::fs::canonicalize(dev)
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|_| dev.to_string());
            if seen.contains(&real) {
                continue;
            }
            seen.push(real.clone());
            let name = labels
                .get(&real)
                .cloned()
                .unwrap_or_else(|| match mnt.as_str() {
                    "/" => "root".to_string(),
                    m => m.rsplit('/').next().unwrap_or(m).to_string(),
                });
            let name = if mnt == "/" { "root".to_string() } else { name };
            let key: String = name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            out.push(Vol {
                mount: mnt,
                id_pct: format!("native/vol/{key}/load"),
                id_used: format!("native/vol/{key}/used"),
                id_total: format!("native/vol/{key}/total"),
                group: format!("Volume {name}"),
                used: 0.0,
                total: 0.0,
            });
        }
        self.vols = out;
    }

    fn poll_smart(&mut self, b: &mut Batch) {
        for s in &mut self.smart {
            if let Some(ch) = s.child.as_mut()
                && let Ok(Some(st)) = ch.try_wait()
            {
                let mut out = String::new();
                if let Some(mut o) = ch.stdout.take() {
                    let _ = o.read_to_string(&mut out);
                }
                s.child = None;
                // smartctl's exit code is a bit mask of disk health flags;
                // only "could not run" (sudo refused, bad device) is fatal
                // bits 1-2: the device could not be opened or the command
                // failed. That, a vanished device node or no reading at all
                // may mean the disk (or its USB bridge) is in trouble: leave
                // it alone for SMART_BACKOFF polls instead of retrying
                let code = st.code().unwrap_or(-1);
                let trouble =
                    code < 0 || code & 0b110 != 0 || !std::path::Path::new(&s.dev).exists();
                match parse_smart_temp(&out) {
                    Some(t) if !trouble => {
                        s.temp = Some(t);
                        s.failed = false;
                        s.warned = false;
                    }
                    _ => {
                        s.failed = code == 1 || out.is_empty();
                        s.temp = None;
                        s.skip = SMART_BACKOFF;
                        if !s.warned {
                            s.warned = true;
                            eprintln!(
                                "mapulse: SMART read of {} failed (exit {code}); pausing it for {SMART_BACKOFF} min",
                                s.dev
                            );
                        }
                    }
                }
            }
            let mut due = s.last.is_none_or(|t| t.elapsed().as_secs() >= 60);
            if due && s.skip > 0 {
                s.skip -= 1;
                s.last = Some(Instant::now());
                due = false;
            }
            // never knock on a device that is not there
            if due && !std::path::Path::new(&s.dev).exists() {
                s.last = Some(Instant::now());
                s.temp = None;
                due = false;
            }
            if due && s.child.is_none() {
                s.last = Some(Instant::now());
                // exactly the command line the sudoers rule allows
                s.child = std::process::Command::new("sudo")
                    .args(["-n", "/usr/bin/smartctl", "-j", "-A", "-d"])
                    .arg(&s.dtype)
                    .arg(&s.dev)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .ok();
            }
            if let Some(t) = s.temp {
                b.push(&s.id, &s.group, &s.name, Kind::Temperature, t);
            }
        }
        if let Some(f) = self.smart.iter().find(|s| s.failed) {
            b.status(
                "SMART",
                SourceState::Unavailable,
                format!("sudo smartctl not allowed for {}", f.dev),
            );
        } else if !self.smart.is_empty() {
            b.status("SMART", SourceState::Active, "smartctl via sudo");
        }
    }
}

impl Drop for Linux {
    fn drop(&mut self) {
        for s in &mut self.smart {
            // let a read in flight finish: killing smartctl half way through
            // an ATA pass-through is exactly what a USB bridge dislikes
            if let Some(mut c) = s.child.take() {
                let _ = c.wait();
            }
        }
    }
}

/// polls (minutes) to skip after a failed or suspicious SMART read
const SMART_BACKOFF: u32 = 10;

fn parse_smart_temp(json: &str) -> Option<f32> {
    // {"temperature": {"current": 33, ...}} — no JSON parser needed
    let i = json.find("\"temperature\"")?;
    let rest = &json[i..];
    let j = rest.find("\"current\"")?;
    let v = rest[j + 9..].trim_start_matches([' ', ':', '\n', '\t']);
    let end = v.find(|c: char| !c.is_ascii_digit() && c != '-' && c != '.')?;
    v[..end]
        .parse()
        .ok()
        .filter(|t: &f32| *t > -40.0 && *t < 150.0)
}

/// /dev/disk/by-label: device path -> label
fn labels() -> HashMap<String, String> {
    let mut m = HashMap::new();
    if let Ok(rd) = std::fs::read_dir("/dev/disk/by-label") {
        for e in rd.flatten() {
            if let Ok(t) = std::fs::canonicalize(e.path()) {
                let l = e.file_name().to_string_lossy().replace("\\x20", " ");
                m.insert(t.to_string_lossy().to_string(), l);
            }
        }
    }
    m
}

/// Whole disks worth showing (no partitions, loops, zram, device-mapper).
fn whole_disks() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir("/sys/block")
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| {
                    !(n.starts_with("loop")
                        || n.starts_with("ram")
                        || n.starts_with("zram")
                        || n.starts_with("dm-")
                        || n.starts_with("sr")
                        || n.starts_with("md"))
                        // tiny namespaces (Apple's 8 KB NVMe one) are not disks
                        && std::fs::read_to_string(format!("/sys/block/{n}/size"))
                            .ok()
                            .and_then(|s| s.trim().parse::<u64>().ok())
                            .is_some_and(|sectors| sectors > 2048)
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

const KNOWN_SERVICES: &[(&str, &str)] = &[
    ("smb", "Samba"),
    ("nmb", "Samba NetBIOS"),
    ("sftpgo", "SFTPGo"),
    ("caddy", "Caddy"),
    ("nginx", "nginx"),
    ("httpd", "Apache"),
    ("docker", "Docker"),
    ("immich", "Immich"),
    ("fail2ban", "fail2ban"),
    ("jellyfin", "Jellyfin"),
    ("plexmediaserver", "Plex"),
    ("syncthing", "Syncthing"),
    ("nfs-server", "NFS"),
    ("sshd", "SSH"),
];

fn service_name(unit: &str) -> String {
    KNOWN_SERVICES
        .iter()
        .find(|(u, _)| *u == unit)
        .map(|(_, n)| n.to_string())
        .unwrap_or_else(|| unit.to_string())
}

/// Well-known server units that exist on this machine (running or not).
fn detect_services() -> Vec<String> {
    KNOWN_SERVICES
        .iter()
        .filter(|(u, _)| {
            [
                "/usr/lib/systemd/system",
                "/etc/systemd/system",
                "/lib/systemd/system",
            ]
            .iter()
            .any(|d| Path::new(&format!("{d}/{u}.service")).exists())
                && Path::new(&format!(
                    "/etc/systemd/system/multi-user.target.wants/{u}.service"
                ))
                .exists()
        })
        .map(|(u, _)| u.to_string())
        .collect()
}

impl Backend for Linux {
    fn poll(&mut self, b: &mut Batch) {
        self.tick += 1;
        let now = Instant::now();
        let dt = self
            .last
            .replace(now)
            .map(|t| (now - t).as_secs_f64())
            .unwrap_or(0.0);
        b.status("Linux kernel", SourceState::Active, "/proc, /sys");
        let mut buf = std::mem::take(&mut self.buf);

        // ---- CPU: /proc/stat ------------------------------------------------
        if read_into(Path::new("/proc/stat"), &mut buf).is_some() {
            let mut i = 0;
            for line in buf.lines() {
                if !line.starts_with("cpu") {
                    break;
                }
                let v: Vec<u64> = line
                    .split_whitespace()
                    .skip(1)
                    .filter_map(|x| x.parse().ok())
                    .collect();
                if v.len() < 5 {
                    continue;
                }
                // user nice system idle iowait irq softirq steal
                let idle = v[3] + v[4];
                let total: u64 = v.iter().take(8).sum();
                let cur = CpuT {
                    busy: total - idle,
                    total,
                };
                if self.cpu.len() <= i {
                    self.cpu.push(cur);
                    i += 1;
                    continue;
                }
                let p = self.cpu[i];
                self.cpu[i] = cur;
                let dtot = cur.total.saturating_sub(p.total);
                if dtot > 0 {
                    let load =
                        (cur.busy.saturating_sub(p.busy) as f32 / dtot as f32 * 100.0).min(100.0);
                    if i == 0 {
                        b.push_role(
                            Role::CpuLoad,
                            "native/cpu/load",
                            "CPU",
                            "Total load",
                            Kind::Load,
                            load,
                        );
                    } else {
                        let t = i - 1;
                        b.push(
                            &format!("native/cpu/core/{t}"),
                            "CPU threads",
                            &format!("Thread #{t}"),
                            Kind::Load,
                            load,
                        );
                    }
                }
                i += 1;
            }
        }
        if !self.freqs.is_empty() {
            let (mut sum, mut n) = (0.0, 0);
            for f in &self.freqs {
                if let Some(k) = read_num(f, &mut buf) {
                    sum += k;
                    n += 1;
                }
            }
            if n > 0 {
                b.push_role(
                    Role::CpuClock,
                    "native/cpu/clock",
                    "CPU",
                    "Average clock",
                    Kind::Clock,
                    (sum / n as f64 / 1000.0) as f32,
                );
            }
        }
        if let Some((p, prev, at)) = self.rapl.as_mut()
            && let Some(e) = read_num(p, &mut buf)
        {
            if let Some(t) = at
                && e >= *prev
            {
                let s = t.elapsed().as_secs_f64();
                if s > 0.0 {
                    b.push_role(
                        Role::CpuPower,
                        "linux/rapl/package",
                        "CPU",
                        "Package power",
                        Kind::Power,
                        ((e - *prev) / 1e6 / s) as f32,
                    );
                }
            }
            *prev = e;
            *at = Some(Instant::now());
        }

        // ---- memory: /proc/meminfo ----------------------------------------------
        if read_into(Path::new("/proc/meminfo"), &mut buf).is_some() {
            let (mut total, mut avail, mut stot, mut sfree) = (0f64, 0f64, 0f64, 0f64);
            for line in buf.lines() {
                let mut it = line.split_whitespace();
                let (Some(k), Some(v)) = (it.next(), it.next()) else {
                    continue;
                };
                let v = v.parse::<f64>().unwrap_or(0.0) * 1024.0;
                match k {
                    "MemTotal:" => total = v,
                    "MemAvailable:" => avail = v,
                    "SwapTotal:" => stot = v,
                    "SwapFree:" => sfree = v,
                    _ => {}
                }
            }
            if total > 0.0 {
                let used = total - avail;
                b.push_role(
                    Role::RamLoad,
                    "native/ram/load",
                    "Memory",
                    "Load",
                    Kind::Load,
                    (used / total * 100.0) as f32,
                );
                b.push_role(
                    Role::RamUsed,
                    "native/ram/used",
                    "Memory",
                    "Used",
                    Kind::Data,
                    used as f32,
                );
                b.push_role(
                    Role::RamTotal,
                    "native/ram/total",
                    "Memory",
                    "Total",
                    Kind::Data,
                    total as f32,
                );
                b.push(
                    "native/ram/avail",
                    "Memory",
                    "Available",
                    Kind::Data,
                    avail as f32,
                );
                // RAM + swap in use against RAM + swap: the Linux "commit" view
                b.push_role(
                    Role::CommitUsed,
                    "native/commit/used",
                    "Memory",
                    "RAM + swap used",
                    Kind::Data,
                    (used + stot - sfree) as f32,
                );
                b.push_role(
                    Role::CommitLimit,
                    "native/commit/limit",
                    "Memory",
                    "RAM + swap",
                    Kind::Data,
                    (total + stot) as f32,
                );
                if stot > 0.0 {
                    b.push(
                        "linux/swap/used",
                        "Memory",
                        "Swap used",
                        Kind::Data,
                        (stot - sfree) as f32,
                    );
                }
            }
        }

        // ---- disks: /proc/diskstats ------------------------------------------------
        if read_into(Path::new("/proc/diskstats"), &mut buf).is_some() {
            let (mut tr, mut tw, mut max_act) = (0.0f64, 0.0f64, 0.0f32);
            for line in buf.lines() {
                let f: Vec<&str> = line.split_whitespace().collect();
                if f.len() < 13 || !self.disks.iter().any(|d| d == f[2]) {
                    continue;
                }
                let name = f[2];
                let rs: u64 = f[5].parse().unwrap_or(0);
                let ws: u64 = f[9].parse().unwrap_or(0);
                let io: u64 = f[12].parse().unwrap_or(0);
                if let Some((pr, pw, pio)) = self.disk_prev.insert(name.to_string(), (rs, ws, io))
                    && dt > 0.0
                {
                    let r = rs.saturating_sub(pr) as f64 * 512.0 / dt;
                    let w = ws.saturating_sub(pw) as f64 * 512.0 / dt;
                    let act = (io.saturating_sub(pio) as f64 / (dt * 10.0)).min(100.0) as f32;
                    tr += r;
                    tw += w;
                    max_act = max_act.max(act);
                    let g = format!("Disk {name}");
                    b.push(
                        &format!("native/disk/{name}/read"),
                        &g,
                        "Read",
                        Kind::Throughput,
                        r as f32,
                    );
                    b.push(
                        &format!("native/disk/{name}/write"),
                        &g,
                        "Write",
                        Kind::Throughput,
                        w as f32,
                    );
                    b.push(
                        &format!("native/disk/{name}/active"),
                        &g,
                        "Active time",
                        Kind::Load,
                        act,
                    );
                }
            }
            if dt > 0.0 {
                b.push_role(
                    Role::DiskRead,
                    "native/disk/total/read",
                    "Disks",
                    "Read",
                    Kind::Throughput,
                    tr as f32,
                );
                b.push_role(
                    Role::DiskWrite,
                    "native/disk/total/write",
                    "Disks",
                    "Write",
                    Kind::Throughput,
                    tw as f32,
                );
                b.push_role(
                    Role::DiskActive,
                    "native/disk/active",
                    "Disks",
                    "Active time (busiest)",
                    Kind::Load,
                    max_act,
                );
            }
        }
        if self.tick % 30 == 1 && self.tick > 1 {
            self.volumes();
        }
        if self.tick % 10 == 1 {
            for v in &mut self.vols {
                let Ok(c) = std::ffi::CString::new(v.mount.as_str()) else {
                    continue;
                };
                let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
                if unsafe { libc::statvfs(c.as_ptr(), &mut st) } == 0 && st.f_blocks > 0 {
                    let fr = st.f_frsize as f64;
                    v.total = (st.f_blocks as f64 * fr) as f32;
                    v.used = ((st.f_blocks - st.f_bfree) as f64 * fr) as f32;
                }
            }
        }
        for v in &self.vols {
            if v.total > 0.0 {
                b.push(
                    &v.id_pct,
                    &v.group,
                    "Used space",
                    Kind::Load,
                    v.used / v.total * 100.0,
                );
                b.push(&v.id_used, &v.group, "Used", Kind::Data, v.used);
                b.push(&v.id_total, &v.group, "Size", Kind::Data, v.total);
            }
        }

        // ---- network: /proc/net/dev ------------------------------------------------
        if read_into(Path::new("/proc/net/dev"), &mut buf).is_some() {
            let (mut rx, mut tx) = (0.0f64, 0.0f64);
            for line in buf.lines().skip(2) {
                let Some((name, rest)) = line.split_once(':') else {
                    continue;
                };
                let name = name.trim();
                // physical NICs only (tunnels, bridges, veths double count)
                if name == "lo" || !Path::new(&format!("/sys/class/net/{name}/device")).exists() {
                    continue;
                }
                let f: Vec<u64> = rest
                    .split_whitespace()
                    .filter_map(|x| x.parse().ok())
                    .collect();
                if f.len() < 9 {
                    continue;
                }
                let (r, t) = (f[0], f[8]);
                if let Some((pr, pt)) = self.net_prev.insert(name.to_string(), (r, t))
                    && dt > 0.0
                {
                    let (dr, dtx) = (
                        r.saturating_sub(pr) as f64 / dt,
                        t.saturating_sub(pt) as f64 / dt,
                    );
                    rx += dr;
                    tx += dtx;
                    let g = format!("NIC {name}");
                    b.push(
                        &format!("native/net/{name}/down"),
                        &g,
                        "Download",
                        Kind::Throughput,
                        dr as f32,
                    );
                    b.push(
                        &format!("native/net/{name}/up"),
                        &g,
                        "Upload",
                        Kind::Throughput,
                        dtx as f32,
                    );
                }
            }
            if dt > 0.0 {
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
            }
        }

        // ---- hwmon temperatures and fans ----------------------------------------
        for (i, t) in self.temps.iter().enumerate() {
            let Some(v) = read_num(&t.path, &mut buf) else {
                continue;
            };
            let c = (v / t.div) as f32;
            // SMC reports missing sensors as large negatives
            if !(-30.0..=150.0).contains(&c) || c == 0.0 {
                continue;
            }
            match t.role {
                Some(r) if Some(i) == self.cpu_temp || r != Role::CpuTemp => {
                    b.push_role(r, &t.id, &t.group, &t.name, Kind::Temperature, c)
                }
                _ => {
                    b.push(&t.id, &t.group, &t.name, Kind::Temperature, c);
                }
            }
        }
        for f in &self.fans {
            if let Some(v) = read_num(&f.path, &mut buf) {
                b.push(&f.id, &f.group, &f.name, Kind::Fan, v as f32);
            }
        }

        for o in &self.others {
            let Some(v) = read_num(&o.path, &mut buf) else {
                continue;
            };
            let v = (v / o.div) as f32;
            match o.role {
                Some(r) => b.push_role(r, &o.id, &o.group, &o.name, o.kind, v),
                None => {
                    b.push(&o.id, &o.group, &o.name, o.kind, v);
                }
            }
        }

        // ---- GPU ------------------------------------------------------------------
        if let Some((u, t)) = &self.vram
            && let (Some(u), Some(t)) = (read_num(u, &mut buf), read_num(t, &mut buf))
        {
            b.push_role(
                Role::GpuVramUsed,
                "linux/gpu/vram/used",
                "GPU",
                "VRAM used",
                Kind::Data,
                u as f32,
            );
            b.push_role(
                Role::GpuVramTotal,
                "linux/gpu/vram/total",
                "GPU",
                "VRAM total",
                Kind::Data,
                t as f32,
            );
        }
        if let Some(p) = &self.gpu_clock
            && let Some(v) = read_num(p, &mut buf)
        {
            b.push_role(
                Role::GpuClock,
                "linux/gpu/clock",
                "GPU",
                "Clock",
                Kind::Clock,
                v as f32,
            );
        }
        if let Some(p) = &self.gpu_busy
            && let Some(v) = read_num(p, &mut buf)
        {
            b.push_role(
                Role::GpuLoad,
                "linux/gpu/load",
                "GPU",
                "Load",
                Kind::Load,
                v as f32,
            );
        }

        // ---- battery ----------------------------------------------------------------
        if let Some(p) = &self.bat
            && let Some(v) = read_num(&p.join("capacity"), &mut buf)
        {
            b.push(
                "linux/battery/charge",
                "Battery",
                "Charge",
                Kind::Load,
                v as f32,
            );
        }

        // ---- services: systemd cgroups or invocation files (no D-Bus, no spawn) ----
        for s in &self.svcs {
            let up = (read_into(&s.events, &mut buf)
                .is_some_and(|t| t.lines().any(|l| l == "populated 1"))
                || s.invocation.symlink_metadata().is_ok());
            // no group: the list would read "Services · Samba" under a
            // "Services" title
            b.push_unit(&s.id, "", &s.name, "svc", if up { 1.0 } else { 0.0 });
        }

        // ---- system -------------------------------------------------------------------
        if let Some(up) = read_into(Path::new("/proc/uptime"), &mut buf)
            .and_then(|s| s.split_whitespace().next()?.parse::<f32>().ok())
        {
            b.push_role(
                Role::Uptime,
                "native/uptime",
                "System",
                "Uptime",
                Kind::Duration,
                up,
            );
        }
        if let Some(l) = read_into(Path::new("/proc/loadavg"), &mut buf) {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() >= 4 {
                for (k, n) in [
                    (0, "Load average 1 min"),
                    (1, "Load average 5 min"),
                    (2, "Load average 15 min"),
                ] {
                    if let Ok(v) = f[k].parse::<f32>() {
                        b.push_unit(&format!("linux/loadavg/{k}"), "System", n, "", v);
                    }
                }
                if let Some(t) = f[3].split('/').nth(1).and_then(|x| x.parse::<f32>().ok()) {
                    b.push_role(
                        Role::Threads,
                        "native/threads",
                        "System",
                        "Threads",
                        Kind::Other,
                        t,
                    );
                }
            }
        }
        if self.tick % 5 == 1 || self.tick < 3 {
            let n = std::fs::read_dir("/proc")
                .map(|rd| {
                    rd.flatten()
                        .filter(|e| {
                            e.file_name()
                                .as_encoded_bytes()
                                .first()
                                .is_some_and(u8::is_ascii_digit)
                        })
                        .count()
                })
                .unwrap_or(0);
            if n > 0 {
                self.procs = n as f32;
            }
        }
        // counted every 5th tick (a /proc walk), reported every tick
        if self.procs > 0.0 {
            b.push_role(
                Role::Processes,
                "native/procs",
                "System",
                "Processes",
                Kind::Other,
                self.procs,
            );
        }
        self.buf = buf;
        self.poll_smart(b);
    }
}

/// One-shot names for the System tile.
pub fn collect() -> Info {
    let cpu_name = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("model name"))
                .and_then(|l| l.split_once(':'))
                .map(|(_, v)| clean_cpu(v.trim()))
        })
        .unwrap_or_default();
    let os = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("PRETTY_NAME="))
                .map(|v| v.trim_matches('"').to_string())
        })
        .unwrap_or_else(|| "Linux".into());
    let kernel = read_str(Path::new("/proc/sys/kernel/osrelease")).unwrap_or_default();
    let host = read_str(Path::new("/proc/sys/kernel/hostname")).unwrap_or_default();
    Info {
        cpu_name,
        gpu_name: gpu_name(),
        os: if kernel.is_empty() {
            os
        } else {
            format!("{os}, kernel {kernel}")
        },
        host,
    }
}

fn clean_cpu(s: &str) -> String {
    s.replace("(R)", "")
        .replace("(TM)", "")
        .replace(" CPU", "")
        .split(" @ ")
        .next()
        .unwrap_or(s)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// GPU name from `lspci -mm` (once, at start); falls back to the driver name.
fn gpu_name() -> String {
    if let Ok(o) = std::process::Command::new("lspci").arg("-mm").output() {
        let s = String::from_utf8_lossy(&o.stdout);
        for line in s.lines() {
            let f: Vec<&str> = line.split('"').collect();
            // slot "class" "vendor" "device" ...
            if f.len() > 5
                && (f[1].contains("VGA") || f[1].contains("3D") || f[1].contains("Display"))
            {
                let vendor = f[3].split_whitespace().next().unwrap_or("");
                let dev = f[5];
                let dev = match (dev.find('['), dev.rfind(']')) {
                    (Some(a), Some(b)) if b > a => &dev[a + 1..b],
                    _ => dev,
                };
                return format!("{vendor} {dev}");
            }
        }
    }
    std::fs::read_dir("/sys/class/drm")
        .ok()
        .and_then(|rd| {
            rd.flatten().find_map(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                if n.starts_with("card") && !n.contains('-') {
                    std::fs::read_link(e.path().join("device/driver"))
                        .ok()
                        .and_then(|p| p.file_name().map(|x| x.to_string_lossy().to_string()))
                } else {
                    None
                }
            })
        })
        .map(|d| format!("GPU ({d})"))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_json_temperature() {
        let j =
            r#"{"smartctl":{"exit_status":0},"temperature": {"current": 33, "lifetime_max": 68}}"#;
        assert_eq!(parse_smart_temp(j), Some(33.0));
        assert_eq!(parse_smart_temp("{}"), None);
    }

    #[test]
    fn cpu_names_are_tidied() {
        assert_eq!(
            clean_cpu("Intel(R) Core(TM) i5-6267U CPU @ 2.90GHz"),
            "Intel Core i5-6267U"
        );
    }
}
