//! Cross-platform storage health backends: smartctl, Linux sysfs fallback, and ZFS zpool.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::parse::{
    DriveInfo, ZpoolInfo, parse_smartctl_drive, parse_smartctl_scan, parse_zpool_list,
};
#[cfg(target_os = "linux")]
use crate::parse::{DriveProtocol, DriveSource, sanitize_ascii, sanitize_option_part};

#[derive(Debug, Clone, PartialEq)]
pub enum PollOutcome {
    Unavailable,
    Ok {
        drives: Vec<DriveInfo>,
        pools: Vec<ZpoolInfo>,
        smartctl_available: bool,
        zpool_available: bool,
    },
}

fn configure_cmd(cmd: &mut Command) {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

fn find_on_path(exe_name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(exe_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub fn find_smartctl() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(p) = find_on_path("smartctl.exe") {
            return Some(p);
        }
        for fallback in [
            r"C:\Program Files\smartmontools\bin\smartctl.exe",
            r"C:\Program Files (x86)\smartmontools\bin\smartctl.exe",
        ] {
            let p = PathBuf::from(fallback);
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }

    #[cfg(not(windows))]
    {
        if let Some(p) = find_on_path("smartctl") {
            return Some(p);
        }
        for fallback in ["/usr/sbin/smartctl", "/sbin/smartctl", "/usr/bin/smartctl"] {
            let p = PathBuf::from(fallback);
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }
}

pub fn find_zpool() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(p) = find_on_path("zpool.exe") {
            return Some(p);
        }
        for fallback in [
            r"C:\Program Files\OpenZFS On Windows\zpool.exe",
            r"C:\Program Files\OpenZFS\zpool.exe",
        ] {
            let p = PathBuf::from(fallback);
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }

    #[cfg(not(windows))]
    {
        if let Some(p) = find_on_path("zpool") {
            return Some(p);
        }
        for fallback in ["/sbin/zpool", "/usr/sbin/zpool", "/usr/bin/zpool"] {
            let p = PathBuf::from(fallback);
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }
}

fn run_command_stdout(bin: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.args(args);
    configure_cmd(&mut cmd);
    let output = cmd.output().ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if stdout.trim().is_empty() {
        None
    } else {
        Some(stdout)
    }
}

fn poll_smartctl(smartctl: &Path) -> Vec<DriveInfo> {
    let Some(scan_json) = run_command_stdout(smartctl, &["--scan-open", "--json=c"]) else {
        return Vec::new();
    };
    let devices = parse_smartctl_scan(&scan_json);
    let mut drives = Vec::with_capacity(devices.len());

    for dev in devices {
        // Read-only SMART health, attributes, and device identity.
        let mut parsed = None;
        if let Some(ref dev_type) = dev.dev_type
            && let Some(stdout) = run_command_stdout(
                smartctl,
                &["-d", dev_type, "-H", "-A", "-i", "--json=c", &dev.name],
            )
        {
            parsed = parse_smartctl_drive(&stdout, &dev.name);
        }
        if parsed.is_none()
            && let Some(stdout) =
                run_command_stdout(smartctl, &["-H", "-A", "-i", "--json=c", &dev.name])
        {
            parsed = parse_smartctl_drive(&stdout, &dev.name);
        }
        if let Some(mut drive) = parsed {
            if drive.protocol == crate::parse::DriveProtocol::Unknown {
                drive.protocol = dev.protocol;
            }
            drives.push(drive);
        }
    }
    drives
}

fn poll_zpool(zpool: &Path) -> Vec<ZpoolInfo> {
    let Some(stdout) = run_command_stdout(
        zpool,
        &[
            "list",
            "-H",
            "-p",
            "-o",
            "name,size,alloc,free,cap,frag,health",
        ],
    ) else {
        return Vec::new();
    };
    parse_zpool_list(&stdout)
}

#[cfg(target_os = "linux")]
fn read_trimmed(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(target_os = "linux")]
fn read_hwmon_temp_dir(dir: &Path) -> Option<f64> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        if name_s.starts_with("temp") && name_s.ends_with("_input") {
            if let Some(raw) = read_trimmed(&entry.path())
                && let Ok(milli_c) = raw.parse::<f64>()
            {
                let c = milli_c / 1000.0;
                if c > -50.0 && c < 150.0 {
                    return Some(c);
                }
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn find_hwmon_temp_under(parent: &Path) -> Option<f64> {
    let hwmon_root = parent.join("hwmon");
    if let Ok(entries) = std::fs::read_dir(&hwmon_root) {
        for entry in entries.flatten() {
            if let Some(t) = read_hwmon_temp_dir(&entry.path()) {
                return Some(t);
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(parent) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("hwmon")
                && let Some(t) = read_hwmon_temp_dir(&entry.path())
            {
                return Some(t);
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn poll_linux_sysfs() -> Vec<DriveInfo> {
    let mut drives = Vec::new();
    let mut seen_names: Vec<String> = Vec::new();

    // 1. NVMe controllers from /sys/class/nvme/nvme*
    if let Ok(entries) = std::fs::read_dir("/sys/class/nvme") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("nvme") {
                continue;
            }
            let path = entry.path();
            let model = read_trimmed(&path.join("model"))
                .map(|m| sanitize_ascii(&m))
                .unwrap_or_else(|| name.clone());
            let temp_c = find_hwmon_temp_under(&path);
            seen_names.push(name.clone());
            drives.push(DriveInfo {
                id: format!("drive:{}", sanitize_option_part(&name)),
                device: format!("/dev/{name}"),
                model,
                protocol: DriveProtocol::Nvme,
                source: DriveSource::Sysfs,
                smart_passed: None,
                temp_c,
                wear_pct: None,
                available_spare_pct: None,
                media_errors: None,
                reallocated_sectors: None,
                pending_sectors: None,
                uncorrectable_sectors: None,
                power_on_hours: None,
                critical_warning: None,
            });
        }
    }

    // 2. Block devices from /sys/block/* (SATA/SAS/SCSI)
    if let Ok(entries) = std::fs::read_dir("/sys/block") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("loop")
                || name.starts_with("ram")
                || name.starts_with("zram")
                || name.starts_with("dm-")
                || name.starts_with("md")
                || name.starts_with("sr")
                || name.starts_with("fd")
            {
                continue;
            }
            if name.starts_with("nvme") && seen_names.iter().any(|n| name.starts_with(n)) {
                continue;
            }
            let dev_dir = entry.path().join("device");
            let Some(model) = read_trimmed(&dev_dir.join("model")).map(|m| sanitize_ascii(&m))
            else {
                continue;
            };
            let temp_c = find_hwmon_temp_under(&dev_dir);
            seen_names.push(name.clone());
            drives.push(DriveInfo {
                id: format!("drive:{}", sanitize_option_part(&name)),
                device: format!("/dev/{name}"),
                model,
                protocol: DriveProtocol::Sata,
                source: DriveSource::Sysfs,
                smart_passed: None,
                temp_c,
                wear_pct: None,
                available_spare_pct: None,
                media_errors: None,
                reallocated_sectors: None,
                pending_sectors: None,
                uncorrectable_sectors: None,
                power_on_hours: None,
                critical_warning: None,
            });
        }
    }

    // 3. Standalone drivetemp / nvme hwmon entries if not yet captured
    if drives.is_empty()
        && let Ok(entries) = std::fs::read_dir("/sys/class/hwmon")
    {
        for entry in entries.flatten() {
            let path = entry.path();
            let hw_name = read_trimmed(&path.join("name")).unwrap_or_default();
            if hw_name != "drivetemp" && hw_name != "nvme" {
                continue;
            }
            let Some(temp_c) = read_hwmon_temp_dir(&path) else {
                continue;
            };
            let dev_name = entry.file_name().to_string_lossy().into_owned();
            let model = read_trimmed(&path.join("device").join("model"))
                .map(|m| sanitize_ascii(&m))
                .unwrap_or_else(|| format!("{hw_name} ({dev_name})"));
            let protocol = if hw_name == "nvme" {
                DriveProtocol::Nvme
            } else {
                DriveProtocol::Sata
            };
            drives.push(DriveInfo {
                id: format!("drive:{}", sanitize_option_part(&dev_name)),
                device: dev_name,
                model,
                protocol,
                source: DriveSource::Sysfs,
                smart_passed: None,
                temp_c: Some(temp_c),
                wear_pct: None,
                available_spare_pct: None,
                media_errors: None,
                reallocated_sectors: None,
                pending_sectors: None,
                uncorrectable_sectors: None,
                power_on_hours: None,
                critical_warning: None,
            });
        }
    }

    drives.sort_by(|a, b| a.device.cmp(&b.device));
    drives
}

#[cfg(not(target_os = "linux"))]
fn poll_linux_sysfs() -> Vec<DriveInfo> {
    Vec::new()
}

pub fn poll_storage(include_zfs: bool) -> PollOutcome {
    let smartctl = find_smartctl();
    let zpool = if include_zfs { find_zpool() } else { None };

    let mut drives = match smartctl.as_deref() {
        Some(bin) => poll_smartctl(bin),
        None => Vec::new(),
    };

    if drives.is_empty() {
        drives = poll_linux_sysfs();
    }

    let pools = match zpool.as_deref() {
        Some(bin) => poll_zpool(bin),
        None => Vec::new(),
    };

    let smartctl_available = smartctl.is_some();
    let zpool_available = zpool.is_some();

    if drives.is_empty() && pools.is_empty() && !smartctl_available && !zpool_available {
        return PollOutcome::Unavailable;
    }

    PollOutcome::Ok {
        drives,
        pools,
        smartctl_available,
        zpool_available,
    }
}
