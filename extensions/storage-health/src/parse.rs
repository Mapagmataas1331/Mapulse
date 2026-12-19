//! Parsers for smartctl JSON, ZFS zpool list output, and ASCII formatting helpers.

use crate::json::{self, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveProtocol {
    Nvme,
    Sata,
    Scsi,
    Unknown,
}

impl DriveProtocol {
    pub fn short_label(self) -> &'static str {
        match self {
            DriveProtocol::Nvme => "NVMe",
            DriveProtocol::Sata => "SATA",
            DriveProtocol::Scsi => "SCSI",
            DriveProtocol::Unknown => "Disk",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveSource {
    Smartctl,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Sysfs,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SmartScanDevice {
    pub name: String,
    pub dev_type: Option<String>,
    pub protocol: DriveProtocol,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DriveInfo {
    pub id: String,
    pub device: String,
    pub model: String,
    pub protocol: DriveProtocol,
    pub source: DriveSource,
    pub smart_passed: Option<bool>,
    pub temp_c: Option<f64>,
    pub wear_pct: Option<f64>,
    pub available_spare_pct: Option<f64>,
    pub media_errors: Option<u64>,
    pub reallocated_sectors: Option<u64>,
    pub pending_sectors: Option<u64>,
    pub uncorrectable_sectors: Option<u64>,
    pub power_on_hours: Option<u64>,
    pub critical_warning: Option<u64>,
}

impl DriveInfo {
    pub fn total_error_count(&self) -> u64 {
        self.media_errors.unwrap_or(0)
            + self.reallocated_sectors.unwrap_or(0)
            + self.pending_sectors.unwrap_or(0)
            + self.uncorrectable_sectors.unwrap_or(0)
    }

    pub fn display_label(&self) -> String {
        let model = if self.model.is_empty() {
            &self.device
        } else {
            &self.model
        };
        format!(
            "{}: {}",
            self.protocol.short_label(),
            truncate_ascii(model, 24)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZpoolHealth {
    Online,
    Degraded,
    Faulted,
    Offline,
    Unavail,
    Other(String),
}

impl ZpoolHealth {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_uppercase().as_str() {
            "ONLINE" => ZpoolHealth::Online,
            "DEGRADED" => ZpoolHealth::Degraded,
            "FAULTED" => ZpoolHealth::Faulted,
            "OFFLINE" => ZpoolHealth::Offline,
            "UNAVAIL" => ZpoolHealth::Unavail,
            other => ZpoolHealth::Other(sanitize_ascii(other)),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            ZpoolHealth::Online => "ONLINE",
            ZpoolHealth::Degraded => "DEGRADED",
            ZpoolHealth::Faulted => "FAULTED",
            ZpoolHealth::Offline => "OFFLINE",
            ZpoolHealth::Unavail => "UNAVAIL",
            ZpoolHealth::Other(s) => s.as_str(),
        }
    }

    pub fn is_online(&self) -> bool {
        matches!(self, ZpoolHealth::Online)
    }

    pub fn is_critical(&self) -> bool {
        matches!(
            self,
            ZpoolHealth::Faulted | ZpoolHealth::Offline | ZpoolHealth::Unavail
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ZpoolInfo {
    pub id: String,
    pub name: String,
    pub size_bytes: u64,
    pub alloc_bytes: u64,
    pub free_bytes: u64,
    pub cap_pct: f64,
    pub frag_pct: Option<f64>,
    pub health: ZpoolHealth,
}

impl ZpoolInfo {
    pub fn display_label(&self) -> String {
        format!("ZFS: {}", truncate_ascii(&self.name, 24))
    }
}

/// Sanitize arbitrary text to strict printable ASCII (0x20..=0x7E) without tabs/newlines.
pub fn sanitize_ascii(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\t' | '\r' | '\n' => out.push(' '),
            ' '..='~' => out.push(ch),
            '\u{2013}' | '\u{2014}' | '\u{2212}' => out.push('-'),
            '\u{00B0}' => {}
            _ => {}
        }
    }
    out
}

/// Sanitize a value/label placed inside a pipe-and-equals `select` option list.
pub fn sanitize_option_part(input: &str) -> String {
    sanitize_ascii(input)
        .chars()
        .map(|c| match c {
            '|' | '=' => ' ',
            other => other,
        })
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn truncate_ascii(input: &str, max_chars: usize) -> String {
    let clean = sanitize_ascii(input).trim().to_string();
    if clean.len() <= max_chars {
        return clean;
    }
    if max_chars <= 3 {
        return clean[..max_chars].to_string();
    }
    format!("{}...", &clean[..max_chars - 3])
}

pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    const TIB: f64 = GIB * 1024.0;
    let b = bytes as f64;
    if b >= TIB {
        format!("{:.2} TB", b / TIB)
    } else if b >= GIB {
        format!("{:.1} GB", b / GIB)
    } else if b >= MIB {
        format!("{:.0} MB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_hours(hours: u64) -> String {
    if hours >= 8760 {
        let years = hours as f64 / 8760.0;
        format!("{hours} h ({years:.1} yr)")
    } else {
        format!("{hours} h")
    }
}

fn classify_protocol(
    protocol: Option<&str>,
    dev_type: Option<&str>,
    dev_name: &str,
) -> DriveProtocol {
    if let Some(p) = protocol {
        let lower = p.to_ascii_lowercase();
        if lower.contains("nvme") {
            return DriveProtocol::Nvme;
        }
        if lower.contains("ata") || lower.contains("sata") {
            return DriveProtocol::Sata;
        }
        if lower.contains("scsi") || lower.contains("sas") {
            return DriveProtocol::Scsi;
        }
    }
    if let Some(t) = dev_type {
        let lower = t.to_ascii_lowercase();
        if lower.contains("nvme") {
            return DriveProtocol::Nvme;
        }
        if lower.contains("ata") || lower.contains("sat") {
            return DriveProtocol::Sata;
        }
        if lower.contains("scsi") {
            return DriveProtocol::Scsi;
        }
    }
    if dev_name.to_ascii_lowercase().contains("nvme") {
        DriveProtocol::Nvme
    } else {
        DriveProtocol::Unknown
    }
}

/// Parse `smartctl --scan-open --json=c` output into a list of candidate devices.
pub fn parse_smartctl_scan(json_str: &str) -> Vec<SmartScanDevice> {
    let Ok(root) = json::parse(json_str) else {
        return Vec::new();
    };
    let Some(devices) = root.get("devices").and_then(Value::as_array) else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(devices.len());
    for item in devices {
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let dev_type = item
            .get("type")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let protocol_str = item.get("protocol").and_then(Value::as_str);
        let protocol = classify_protocol(protocol_str, dev_type.as_deref(), name);

        if !out.iter().any(|d: &SmartScanDevice| d.name == name) {
            out.push(SmartScanDevice {
                name: name.to_string(),
                dev_type,
                protocol,
            });
        }
    }
    out
}

fn parse_leading_u64(s: &str) -> Option<u64> {
    let trimmed = s.trim_start();
    let end = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if end == 0 {
        return None;
    }
    trimmed[..end].parse::<u64>().ok()
}

/// Parse `smartctl -H -A -i --json=c <device>` output for both NVMe and SATA/ATA drives.
pub fn parse_smartctl_drive(json_str: &str, fallback_dev: &str) -> Option<DriveInfo> {
    let root = json::parse(json_str).ok()?;

    let dev_obj = root.get("device");
    let device = dev_obj
        .and_then(|d| d.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_dev)
        .trim()
        .to_string();
    let dev_type = dev_obj.and_then(|d| d.get("type")).and_then(Value::as_str);
    let dev_protocol = dev_obj
        .and_then(|d| d.get("protocol"))
        .and_then(Value::as_str);

    let nvme_log = root.get("nvme_smart_health_information_log");
    let ata_table = root
        .get("ata_smart_attributes")
        .and_then(|a| a.get("table"))
        .and_then(Value::as_array);

    let smart_passed = root
        .get("smart_status")
        .and_then(|s| s.get("passed"))
        .and_then(Value::as_bool);

    let model_raw = root
        .get("model_name")
        .and_then(Value::as_str)
        .or_else(|| root.get("scsi_model_name").and_then(Value::as_str))
        .or_else(|| root.get("model_family").and_then(Value::as_str))
        .unwrap_or(&device);
    let model = sanitize_ascii(model_raw).trim().to_string();

    let mut temp_c = root
        .get("temperature")
        .and_then(|t| t.get("current"))
        .and_then(Value::as_f64);

    let mut wear_pct = root
        .get("endurance_used")
        .and_then(|e| e.get("current_percent"))
        .and_then(Value::as_f64);

    let mut available_spare_pct = root
        .get("spare_available")
        .and_then(|s| s.get("current_percent"))
        .and_then(Value::as_f64);

    let mut power_on_hours = root
        .get("power_on_time")
        .and_then(|p| p.get("hours"))
        .and_then(Value::as_u64);

    let mut media_errors = None;
    let mut critical_warning = None;
    if let Some(nvme) = nvme_log {
        if wear_pct.is_none() {
            wear_pct = nvme.get("percentage_used").and_then(Value::as_f64);
        }
        if available_spare_pct.is_none() {
            available_spare_pct = nvme.get("available_spare").and_then(Value::as_f64);
        }
        if temp_c.is_none() {
            temp_c = nvme.get("temperature").and_then(Value::as_f64);
        }
        if power_on_hours.is_none() {
            power_on_hours = nvme.get("power_on_hours").and_then(Value::as_u64);
        }
        media_errors = nvme.get("media_errors").and_then(Value::as_u64);
        critical_warning = nvme.get("critical_warning").and_then(Value::as_u64);
    }

    let mut reallocated_sectors = None;
    let mut pending_sectors = None;
    let mut uncorrectable_sectors = None;
    let mut ata_wear_fallback = None;
    let mut ata_temp_fallback = None;
    let mut ata_poh_fallback = None;

    if let Some(rows) = ata_table {
        for row in rows {
            let id = row.get("id").and_then(Value::as_u64).unwrap_or(0);
            let name = row.get("name").and_then(Value::as_str).unwrap_or("");
            let value = row.get("value").and_then(Value::as_f64);
            let raw_obj = row.get("raw");
            let raw_val = raw_obj.and_then(|r| r.get("value")).and_then(Value::as_u64);
            let raw_str = raw_obj
                .and_then(|r| r.get("string"))
                .and_then(Value::as_str);

            match (id, name) {
                (5, _) | (_, "Reallocated_Sector_Ct") => {
                    reallocated_sectors = raw_val;
                }
                (197, _) | (_, "Current_Pending_Sector") => {
                    pending_sectors = raw_val;
                }
                (198, _) | (_, "Offline_Uncorrectable") => {
                    uncorrectable_sectors = raw_val;
                }
                (9, _) | (_, "Power_On_Hours") => {
                    ata_poh_fallback = raw_str
                        .and_then(parse_leading_u64)
                        .or_else(|| raw_val.filter(|&v| v < 1_000_000));
                }
                (194, _)
                | (190, _)
                | (_, "Temperature_Celsius")
                | (_, "Airflow_Temperature_Cel") => {
                    if ata_temp_fallback.is_none() {
                        let parsed = raw_str
                            .and_then(parse_leading_u64)
                            .or_else(|| raw_val.map(|v| v & 0xFF));
                        if let Some(t) = parsed
                            && (1..=120).contains(&t)
                        {
                            ata_temp_fallback = Some(t as f64);
                        }
                    }
                }
                (
                    _,
                    "Wear_Leveling_Count"
                    | "Media_Wearout_Indicator"
                    | "SSD_Life_Left"
                    | "Percent_Lifetime_Remain"
                    | "Remaining_Lifetime_Perc"
                    | "Drive_Life_Protection_Status",
                ) => {
                    if ata_wear_fallback.is_none()
                        && let Some(v) = value
                        && (0.0..=100.0).contains(&v)
                    {
                        ata_wear_fallback = Some((100.0 - v).clamp(0.0, 100.0));
                    }
                }
                (_, "Percentage_Used_Endurance_Indicator" | "Percent_Life_Used") => {
                    if ata_wear_fallback.is_none()
                        && let Some(r) = raw_val
                    {
                        ata_wear_fallback = Some((r as f64).clamp(0.0, 100.0));
                    }
                }
                _ => {}
            }
        }
    }

    if temp_c.is_none() {
        temp_c = ata_temp_fallback;
    }
    if wear_pct.is_none() {
        wear_pct = ata_wear_fallback;
    }
    if power_on_hours.is_none() {
        power_on_hours = ata_poh_fallback;
    }

    // Reject empty/error JSON payloads that carried no useful drive information.
    let has_any_data = smart_passed.is_some()
        || temp_c.is_some()
        || wear_pct.is_some()
        || nvme_log.is_some()
        || ata_table.is_some()
        || root.get("model_name").is_some();
    if !has_any_data {
        return None;
    }

    let protocol = if nvme_log.is_some() {
        DriveProtocol::Nvme
    } else if ata_table.is_some() {
        DriveProtocol::Sata
    } else {
        classify_protocol(dev_protocol, dev_type, &device)
    };

    Some(DriveInfo {
        id: format!("drive:{}", sanitize_option_part(&device)),
        device: sanitize_ascii(&device),
        model,
        protocol,
        source: DriveSource::Smartctl,
        smart_passed,
        temp_c: temp_c.filter(|t| t.is_finite() && *t > -50.0 && *t < 150.0),
        wear_pct: wear_pct.map(|w| w.clamp(0.0, 100.0)),
        available_spare_pct: available_spare_pct.map(|s| s.clamp(0.0, 100.0)),
        media_errors,
        reallocated_sectors,
        pending_sectors,
        uncorrectable_sectors,
        power_on_hours,
        critical_warning,
    })
}

/// Parse `zpool list -H -p -o name,size,alloc,free,cap,frag,health` output.
pub fn parse_zpool_list(stdout: &str) -> Vec<ZpoolInfo> {
    let mut pools = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('\t').collect();
        let cols: Vec<&str> = if cols.len() >= 7 {
            cols
        } else {
            trimmed.split_whitespace().collect()
        };
        if cols.len() < 7 {
            continue;
        }
        let name = sanitize_ascii(cols[0]).trim().to_string();
        if name.is_empty() {
            continue;
        }
        let size_bytes = cols[1].trim().parse::<u64>().unwrap_or(0);
        let alloc_bytes = cols[2].trim().parse::<u64>().unwrap_or(0);
        let free_bytes = cols[3].trim().parse::<u64>().unwrap_or(0);
        let cap_pct = cols[4]
            .trim()
            .trim_end_matches('%')
            .parse::<f64>()
            .unwrap_or_else(|_| {
                if size_bytes > 0 {
                    (alloc_bytes as f64 / size_bytes as f64) * 100.0
                } else {
                    0.0
                }
            })
            .clamp(0.0, 100.0);
        let frag_raw = cols[5].trim().trim_end_matches('%');
        let frag_pct = if frag_raw == "-" || frag_raw.is_empty() {
            None
        } else {
            frag_raw.parse::<f64>().ok().map(|f| f.clamp(0.0, 100.0))
        };
        let health = ZpoolHealth::parse(cols[6]);

        pools.push(ZpoolInfo {
            id: format!("zpool:{}", sanitize_option_part(&name)),
            name,
            size_bytes,
            alloc_bytes,
            free_bytes,
            cap_pct,
            frag_pct,
            health,
        });
    }
    pools
}
