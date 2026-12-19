//! Storage health state model, alert evaluation, and Extension Protocol v2/v1 frame rendering.

use crate::backend::PollOutcome;
use crate::parse::{
    DriveInfo, DriveSource, ZpoolInfo, format_bytes, format_hours, sanitize_ascii,
    sanitize_option_part, truncate_ascii,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
    pub temp_warn_c: f64,
    pub wear_warn_pct: f64,
    pub alert_errors: bool,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            temp_warn_c: 60.0,
            wear_warn_pct: 85.0,
            alert_errors: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertLevel {
    Warn,
    Crit,
}

impl AlertLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            AlertLevel::Warn => "warn",
            AlertLevel::Crit => "crit",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlertUpdate {
    Raise {
        level: AlertLevel,
        title: String,
        message: String,
    },
    Clear,
}

#[derive(Debug, Default)]
pub struct AlertTracker {
    active: Option<(AlertLevel, String, String)>,
}

impl AlertTracker {
    pub fn new() -> Self {
        Self { active: None }
    }

    pub fn has_active_alert(&self) -> bool {
        self.active.is_some()
    }

    pub fn reset(&mut self) -> Option<AlertUpdate> {
        if self.active.take().is_some() {
            Some(AlertUpdate::Clear)
        } else {
            None
        }
    }

    pub fn evaluate(
        &mut self,
        drives: &[DriveInfo],
        pools: &[ZpoolInfo],
        thresholds: &Thresholds,
    ) -> Option<AlertUpdate> {
        let mut crit_issues: Vec<String> = Vec::new();
        let mut warn_issues: Vec<String> = Vec::new();

        for d in drives {
            let name = short_drive_name(d);
            if d.smart_passed == Some(false) {
                crit_issues.push(format!("{name} SMART FAILED"));
            } else if d.critical_warning.unwrap_or(0) > 0 {
                crit_issues.push(format!("{name} NVMe critical warning"));
            }

            if let Some(t) = d.temp_c {
                if t >= thresholds.temp_warn_c + 15.0 {
                    crit_issues.push(format!("{name} {t:.0} C"));
                } else if t >= thresholds.temp_warn_c {
                    warn_issues.push(format!("{name} {t:.0} C"));
                }
            }

            if let Some(w) = d.wear_pct {
                if w >= 98.0 {
                    crit_issues.push(format!("{name} wear {w:.0}%"));
                } else if w >= thresholds.wear_warn_pct {
                    warn_issues.push(format!("{name} wear {w:.0}%"));
                }
            }

            if thresholds.alert_errors && d.total_error_count() > 0 {
                warn_issues.push(format!("{name} {} errors", d.total_error_count()));
            }
        }

        for p in pools {
            if !p.health.is_online() {
                let entry = format!("ZFS {} {}", p.name, p.health.as_str());
                if p.health.is_critical() {
                    crit_issues.push(entry);
                } else {
                    warn_issues.push(entry);
                }
            }
        }

        let candidate = if !crit_issues.is_empty() {
            let title = if crit_issues.len() == 1 {
                "Storage critical".to_string()
            } else {
                format!("{} storage critical issues", crit_issues.len())
            };
            Some((AlertLevel::Crit, title, join_issues(&crit_issues)))
        } else if !warn_issues.is_empty() {
            let title = if warn_issues.len() == 1 {
                "Storage warning".to_string()
            } else {
                format!("{} storage warnings", warn_issues.len())
            };
            Some((AlertLevel::Warn, title, join_issues(&warn_issues)))
        } else {
            None
        };

        match candidate {
            Some(next) => {
                if self.active.as_ref() != Some(&next) {
                    self.active = Some(next.clone());
                    Some(AlertUpdate::Raise {
                        level: next.0,
                        title: next.1,
                        message: next.2,
                    })
                } else {
                    None
                }
            }
            None => self.reset(),
        }
    }
}

pub fn is_drive_unhealthy(d: &DriveInfo, thresholds: &Thresholds) -> bool {
    d.smart_passed == Some(false)
        || d.critical_warning.unwrap_or(0) > 0
        || (thresholds.alert_errors && d.total_error_count() > 0)
        || d.temp_c.is_some_and(|t| t >= thresholds.temp_warn_c)
        || d.wear_pct.is_some_and(|w| w >= thresholds.wear_warn_pct)
}

pub fn is_pool_unhealthy(p: &ZpoolInfo) -> bool {
    !p.health.is_online()
}

fn short_drive_name(d: &DriveInfo) -> String {
    let raw = if d.model.is_empty() {
        &d.device
    } else {
        &d.model
    };
    truncate_ascii(raw, 20)
}

fn join_issues(issues: &[String]) -> String {
    if issues.len() <= 2 {
        issues.join(", ")
    } else {
        format!("{}, {}, +{} more", issues[0], issues[1], issues.len() - 2)
    }
}

enum SelectedItem<'a> {
    Drive(&'a DriveInfo),
    Pool(&'a ZpoolInfo),
}

fn resolve_selected<'a>(
    drives: &'a [DriveInfo],
    pools: &'a [ZpoolInfo],
    selected_id: Option<&str>,
) -> Option<(usize, SelectedItem<'a>)> {
    let mut all: Vec<(&str, SelectedItem<'a>)> = Vec::with_capacity(drives.len() + pools.len());
    for d in drives {
        all.push((d.id.as_str(), SelectedItem::Drive(d)));
    }
    for p in pools {
        all.push((p.id.as_str(), SelectedItem::Pool(p)));
    }
    if all.is_empty() {
        return None;
    }
    if let Some(target) = selected_id
        && let Some(pos) = all.iter().position(|(id, _)| *id == target)
    {
        return Some((pos, all.swap_remove(pos).1));
    }
    Some((0, all.remove(0).1))
}

fn temp_tone(temp_c: f64, warn_c: f64) -> &'static str {
    if temp_c >= warn_c + 15.0 {
        "crit"
    } else if temp_c >= warn_c {
        "warn"
    } else if temp_c >= warn_c - 10.0 {
        "hot"
    } else {
        "ok"
    }
}

fn wear_tone(wear_pct: f64, warn_pct: f64) -> &'static str {
    if wear_pct >= 98.0 {
        "crit"
    } else if wear_pct >= warn_pct {
        "warn"
    } else if wear_pct >= warn_pct - 15.0 {
        "hot"
    } else {
        "ok"
    }
}

fn cap_tone(cap_pct: f64) -> &'static str {
    if cap_pct >= 90.0 {
        "crit"
    } else if cap_pct >= 80.0 {
        "warn"
    } else {
        "ok"
    }
}

fn fmt_frac(frac: f64) -> String {
    format!("{:.3}", frac.clamp(0.0, 1.0))
}

fn fmt_num(v: f64) -> String {
    if !v.is_finite() {
        return "0".into();
    }
    format!("{v:.1}")
}

#[allow(clippy::too_many_arguments)]
fn push_vals(
    frames: &mut Vec<Vec<String>>,
    drives_total: usize,
    drives_unhealthy: usize,
    max_temp_c: f64,
    max_wear_pct: f64,
    selected_temp_c: f64,
    selected_wear_pct: f64,
    zpool_unhealthy: usize,
) {
    frames.push(vec![
        "val".into(),
        "drives_total".into(),
        "Drives".into(),
        "".into(),
        drives_total.to_string(),
    ]);
    frames.push(vec![
        "val".into(),
        "drives_unhealthy".into(),
        "Drives Unhealthy".into(),
        "".into(),
        drives_unhealthy.to_string(),
    ]);
    frames.push(vec![
        "val".into(),
        "max_temp_c".into(),
        "Max Drive Temp".into(),
        "C".into(),
        fmt_num(max_temp_c),
    ]);
    frames.push(vec![
        "val".into(),
        "max_wear_pct".into(),
        "Max Drive Wear".into(),
        "pct".into(),
        fmt_num(max_wear_pct),
    ]);
    frames.push(vec![
        "val".into(),
        "selected_temp_c".into(),
        "Selected Drive Temp".into(),
        "C".into(),
        fmt_num(selected_temp_c),
    ]);
    frames.push(vec![
        "val".into(),
        "selected_wear_pct".into(),
        "Selected Wear / Cap".into(),
        "pct".into(),
        fmt_num(selected_wear_pct),
    ]);
    frames.push(vec![
        "val".into(),
        "zpool_unhealthy".into(),
        "ZFS Unhealthy".into(),
        "".into(),
        zpool_unhealthy.to_string(),
    ]);
}

pub fn render_frames(
    proto_ver: u8,
    outcome: &PollOutcome,
    selected_id: Option<&str>,
    thresholds: &Thresholds,
    poll_busy: bool,
    alert_active: bool,
) -> Vec<Vec<String>> {
    let mut frames: Vec<Vec<String>> = Vec::with_capacity(20);

    match outcome {
        PollOutcome::Unavailable => {
            push_vals(&mut frames, 0, 0, 0.0, 0.0, 0.0, 0.0, 0);
            frames.push(vec!["begin".into()]);
            frames.push(vec!["head".into(), "idle".into(), "Storage IDLE".into()]);
            frames.push(vec![
                "line".into(),
                "Install smartmontools for SMART".into(),
                "".into(),
            ]);
            frames.push(vec![
                "button".into(),
                "refresh".into(),
                "Refresh now".into(),
                if poll_busy { "off" } else { "normal" }.into(),
            ]);
            frames.push(vec!["end".into()]);
            frames
        }
        PollOutcome::Ok {
            drives,
            pools,
            smartctl_available,
            zpool_available,
        } => {
            let drives_total = drives.len();
            let drives_unhealthy = drives
                .iter()
                .filter(|d| is_drive_unhealthy(d, thresholds))
                .count();
            let zpool_unhealthy = pools.iter().filter(|p| is_pool_unhealthy(p)).count();
            let max_temp_c = drives
                .iter()
                .filter_map(|d| d.temp_c)
                .fold(0.0_f64, f64::max);
            let max_wear_pct = drives
                .iter()
                .filter_map(|d| d.wear_pct)
                .fold(0.0_f64, f64::max);

            let Some((sel_idx, selected)) = resolve_selected(drives, pools, selected_id) else {
                push_vals(&mut frames, 0, 0, 0.0, 0.0, 0.0, 0.0, 0);
                frames.push(vec!["begin".into()]);
                frames.push(vec!["head".into(), "idle".into(), "Storage IDLE".into()]);
                let hint = if !smartctl_available && !zpool_available {
                    "Install smartmontools for SMART"
                } else {
                    "No drives or ZFS pools detected"
                };
                frames.push(vec!["line".into(), hint.into(), "".into()]);
                frames.push(vec![
                    "button".into(),
                    "refresh".into(),
                    "Refresh now".into(),
                    if poll_busy { "off" } else { "normal" }.into(),
                ]);
                frames.push(vec!["end".into()]);
                return frames;
            };

            let (selected_temp_c, selected_wear_pct) = match selected {
                SelectedItem::Drive(d) => (d.temp_c.unwrap_or(0.0), d.wear_pct.unwrap_or(0.0)),
                SelectedItem::Pool(p) => (0.0, p.cap_pct),
            };

            push_vals(
                &mut frames,
                drives_total,
                drives_unhealthy,
                max_temp_c,
                max_wear_pct,
                selected_temp_c,
                selected_wear_pct,
                zpool_unhealthy,
            );

            let total_items = drives.len() + pools.len();
            let unhealthy_items = drives_unhealthy + zpool_unhealthy;
            let (head_tone, head_text) = if unhealthy_items > 0 || alert_active {
                let n = unhealthy_items.max(1);
                ("warn", format!("Storage {n} WARN"))
            } else {
                ("ok", format!("Storage {total_items} OK"))
            };

            frames.push(vec!["begin".into()]);
            frames.push(vec!["head".into(), head_tone.into(), head_text]);

            if proto_ver >= 2 {
                let mut opts: Vec<String> = Vec::with_capacity(total_items);
                for d in drives {
                    let key = sanitize_option_part(&d.id);
                    let label = sanitize_option_part(&d.display_label());
                    opts.push(format!("{key}={label}"));
                }
                for p in pools {
                    let key = sanitize_option_part(&p.id);
                    let label = sanitize_option_part(&p.display_label());
                    opts.push(format!("{key}={label}"));
                }
                frames.push(vec![
                    "select".into(),
                    "item".into(),
                    sel_idx.to_string(),
                    opts.join("|"),
                ]);
            }

            match selected {
                SelectedItem::Drive(d) => {
                    render_drive_body(&mut frames, proto_ver, d, thresholds);
                }
                SelectedItem::Pool(p) => {
                    render_pool_body(&mut frames, proto_ver, p);
                }
            }

            frames.push(vec![
                "button".into(),
                "refresh".into(),
                "Refresh now".into(),
                if poll_busy { "off" } else { "normal" }.into(),
            ]);
            frames.push(vec!["end".into()]);
            frames
        }
    }
}

fn render_drive_body(
    frames: &mut Vec<Vec<String>>,
    proto_ver: u8,
    d: &DriveInfo,
    thresholds: &Thresholds,
) {
    if let Some(temp) = d.temp_c {
        let frac = (temp / 85.0).clamp(0.0, 1.0);
        let val_str = format!("{temp:.0} C");
        if proto_ver >= 2 {
            frames.push(vec![
                "bar".into(),
                "Temp".into(),
                fmt_frac(frac),
                val_str,
                temp_tone(temp, thresholds.temp_warn_c).into(),
            ]);
        } else {
            frames.push(vec!["row".into(), "Temp".into(), val_str, "".into()]);
        }
    }

    if let Some(wear) = d.wear_pct {
        let frac = (wear / 100.0).clamp(0.0, 1.0);
        let val_str = format!("{wear:.0}%");
        if proto_ver >= 2 {
            frames.push(vec![
                "bar".into(),
                "Wear".into(),
                fmt_frac(frac),
                val_str,
                wear_tone(wear, thresholds.wear_warn_pct).into(),
            ]);
        } else {
            frames.push(vec!["row".into(), "Wear".into(), val_str, "".into()]);
        }
    }

    let status_text = match (d.smart_passed, d.source) {
        (Some(true), _) => "SMART PASSED".to_string(),
        (Some(false), _) => "SMART FAILED".to_string(),
        (None, DriveSource::Sysfs) => "Sysfs sensors".to_string(),
        (None, DriveSource::Smartctl) => "SMART N/A".to_string(),
    };
    let dev_dim = format!("{} {}", d.protocol.short_label(), sanitize_ascii(&d.device));
    frames.push(vec!["line".into(), status_text, dev_dim]);

    // Spare / error counters line
    if d.media_errors.is_some()
        || (d.protocol == crate::parse::DriveProtocol::Nvme && d.available_spare_pct.is_some())
    {
        let left = match d.available_spare_pct {
            Some(sp) => format!("Spare {sp:.0}%"),
            None => "NVMe health".to_string(),
        };
        let right = match d.media_errors {
            Some(m) => format!("Media err {m}"),
            None => String::new(),
        };
        frames.push(vec!["line".into(), left, right]);
    } else if d.reallocated_sectors.is_some()
        || d.pending_sectors.is_some()
        || d.uncorrectable_sectors.is_some()
    {
        let r = d.reallocated_sectors.unwrap_or(0);
        let p = d.pending_sectors.unwrap_or(0);
        let u = d.uncorrectable_sectors.unwrap_or(0);
        frames.push(vec![
            "line".into(),
            format!("Realloc {r}  Pend {p}"),
            format!("Uncorr {u}"),
        ]);
    } else if let Some(sp) = d.available_spare_pct {
        frames.push(vec![
            "line".into(),
            format!("Spare {sp:.0}%"),
            String::new(),
        ]);
    }

    if let Some(hours) = d.power_on_hours {
        frames.push(vec!["line".into(), "Power-on".into(), format_hours(hours)]);
    }
}

fn render_pool_body(frames: &mut Vec<Vec<String>>, proto_ver: u8, p: &ZpoolInfo) {
    let frac = (p.cap_pct / 100.0).clamp(0.0, 1.0);
    let val_str = format!("{:.0}%", p.cap_pct);
    if proto_ver >= 2 {
        frames.push(vec![
            "bar".into(),
            "Pool Cap".into(),
            fmt_frac(frac),
            val_str,
            cap_tone(p.cap_pct).into(),
        ]);
    } else {
        frames.push(vec!["row".into(), "Pool Cap".into(), val_str, "".into()]);
    }

    frames.push(vec![
        "line".into(),
        format!("ZFS {}", p.health.as_str()),
        sanitize_ascii(&p.name),
    ]);

    let alloc_str = format_bytes(p.alloc_bytes);
    let free_str = format_bytes(p.free_bytes);
    frames.push(vec![
        "line".into(),
        format!("{alloc_str} used"),
        format!("{free_str} free"),
    ]);

    if let Some(frag) = p.frag_pct {
        frames.push(vec![
            "line".into(),
            "Fragmentation".into(),
            format!("{frag:.0}%"),
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::{
        DriveProtocol, ZpoolHealth, parse_smartctl_drive, parse_smartctl_scan, parse_zpool_list,
    };

    const SAMPLE_SCAN_JSON: &str = r#"{
        "json_format_version": [1, 0],
        "devices": [
            {"name": "/dev/sda", "info_name": "/dev/sda", "type": "ata", "protocol": "ATA"},
            {"name": "/dev/nvme0", "info_name": "/dev/nvme0", "type": "nvme", "protocol": "NVMe"}
        ]
    }"#;

    const SAMPLE_NVME_JSON: &str = r#"{
        "device": {"name": "/dev/nvme0", "type": "nvme", "protocol": "NVMe"},
        "model_name": "Kingston Fury Renegade 4TB",
        "smart_status": {"passed": true},
        "temperature": {"current": 42},
        "nvme_smart_health_information_log": {
            "critical_warning": 0,
            "temperature": 42,
            "available_spare": 100,
            "percentage_used": 7,
            "power_on_hours": 13843,
            "media_errors": 0
        },
        "power_on_time": {"hours": 13843}
    }"#;

    const SAMPLE_SATA_JSON: &str = r#"{
        "device": {"name": "/dev/sda", "type": "ata", "protocol": "ATA"},
        "model_name": "Samsung SSD 870 EVO 1TB",
        "smart_status": {"passed": true},
        "temperature": {"current": 34},
        "power_on_time": {"hours": 9120},
        "ata_smart_attributes": {
            "table": [
                {"id": 5, "name": "Reallocated_Sector_Ct", "value": 100, "raw": {"value": 0, "string": "0"}},
                {"id": 9, "name": "Power_On_Hours", "value": 98, "raw": {"value": 9120, "string": "9120"}},
                {"id": 177, "name": "Wear_Leveling_Count", "value": 88, "raw": {"value": 12, "string": "12"}},
                {"id": 197, "name": "Current_Pending_Sector", "value": 100, "raw": {"value": 0, "string": "0"}},
                {"id": 198, "name": "Offline_Uncorrectable", "value": 100, "raw": {"value": 0, "string": "0"}}
            ]
        }
    }"#;

    #[test]
    fn parses_smartctl_scan_json() {
        let devs = parse_smartctl_scan(SAMPLE_SCAN_JSON);
        assert_eq!(devs.len(), 2);
        assert_eq!(devs[0].name, "/dev/sda");
        assert_eq!(devs[0].protocol, DriveProtocol::Sata);
        assert_eq!(devs[1].name, "/dev/nvme0");
        assert_eq!(devs[1].protocol, DriveProtocol::Nvme);
    }

    #[test]
    fn parses_nvme_smart_json() {
        let d = parse_smartctl_drive(SAMPLE_NVME_JSON, "/dev/nvme0").expect("nvme drive");
        assert_eq!(d.protocol, DriveProtocol::Nvme);
        assert_eq!(d.model, "Kingston Fury Renegade 4TB");
        assert_eq!(d.smart_passed, Some(true));
        assert_eq!(d.temp_c, Some(42.0));
        assert_eq!(d.wear_pct, Some(7.0));
        assert_eq!(d.available_spare_pct, Some(100.0));
        assert_eq!(d.media_errors, Some(0));
        assert_eq!(d.power_on_hours, Some(13843));
    }

    #[test]
    fn parses_sata_smart_json() {
        let d = parse_smartctl_drive(SAMPLE_SATA_JSON, "/dev/sda").expect("sata drive");
        assert_eq!(d.protocol, DriveProtocol::Sata);
        assert_eq!(d.model, "Samsung SSD 870 EVO 1TB");
        assert_eq!(d.smart_passed, Some(true));
        assert_eq!(d.temp_c, Some(34.0));
        assert_eq!(d.wear_pct, Some(12.0));
        assert_eq!(d.reallocated_sectors, Some(0));
        assert_eq!(d.pending_sectors, Some(0));
        assert_eq!(d.uncorrectable_sectors, Some(0));
        assert_eq!(d.power_on_hours, Some(9120));
    }

    #[test]
    fn parses_seagate_packed_poh_string() {
        let json = r#"{
            "device": {"name": "/dev/sda", "type": "ata", "protocol": "ATA"},
            "model_name": "ST3000DM007-1WY10G",
            "smart_status": {"passed": true},
            "ata_smart_attributes": {
                "table": [
                    {"id": 9, "name": "Power_On_Hours", "value": 78, "raw": {"value": 14780820711558169, "string": "19481h+57m+21.428s"}},
                    {"id": 194, "name": "Temperature_Celsius", "value": 33, "raw": {"value": 33, "string": "33"}}
                ]
            }
        }"#;
        let d = parse_smartctl_drive(json, "/dev/sda").expect("seagate drive");
        assert_eq!(d.power_on_hours, Some(19481));
        assert_eq!(d.temp_c, Some(33.0));
    }

    #[test]
    fn parses_zpool_list_output() {
        let stdout = "tank\t4000000000000\t1500000000000\t2500000000000\t37\t12\tONLINE\nbackup\t2000000000000\t1800000000000\t200000000000\t90%\t-\tDEGRADED\n";
        let pools = parse_zpool_list(stdout);
        assert_eq!(pools.len(), 2);
        assert_eq!(pools[0].name, "tank");
        assert_eq!(pools[0].cap_pct, 37.0);
        assert_eq!(pools[0].frag_pct, Some(12.0));
        assert_eq!(pools[0].health, ZpoolHealth::Online);
        assert_eq!(pools[1].name, "backup");
        assert_eq!(pools[1].cap_pct, 90.0);
        assert_eq!(pools[1].frag_pct, None);
        assert_eq!(pools[1].health, ZpoolHealth::Degraded);
    }

    #[test]
    fn alert_thresholds_and_recovery_clear() {
        let mut tracker = AlertTracker::new();
        let thresholds = Thresholds::default();
        let mut drive = parse_smartctl_drive(SAMPLE_NVME_JSON, "/dev/nvme0").unwrap();

        // Healthy baseline -> no alert
        assert_eq!(tracker.evaluate(&[drive.clone()], &[], &thresholds), None);

        // Temperature crosses 60 C -> warn alert
        drive.temp_c = Some(63.0);
        let upd = tracker.evaluate(&[drive.clone()], &[], &thresholds);
        assert!(matches!(
            upd,
            Some(AlertUpdate::Raise {
                level: AlertLevel::Warn,
                ..
            })
        ));

        // Same state -> deduplicated (None)
        assert_eq!(tracker.evaluate(&[drive.clone()], &[], &thresholds), None);

        // SMART failure -> escalates to crit
        drive.smart_passed = Some(false);
        let upd = tracker.evaluate(&[drive.clone()], &[], &thresholds);
        assert!(matches!(
            upd,
            Some(AlertUpdate::Raise {
                level: AlertLevel::Crit,
                ..
            })
        ));

        // Full recovery -> clears alert
        drive.smart_passed = Some(true);
        drive.temp_c = Some(41.0);
        assert_eq!(
            tracker.evaluate(&[drive], &[], &thresholds),
            Some(AlertUpdate::Clear)
        );
        assert!(!tracker.has_active_alert());
    }

    #[test]
    fn zpool_degraded_and_faulted_alerts() {
        let mut tracker = AlertTracker::new();
        let thresholds = Thresholds::default();
        let mut pools = parse_zpool_list("tank\t1000\t400\t600\t40\t5\tDEGRADED\n");

        let upd = tracker.evaluate(&[], &pools, &thresholds);
        assert!(matches!(
            upd,
            Some(AlertUpdate::Raise {
                level: AlertLevel::Warn,
                ..
            })
        ));

        pools[0].health = ZpoolHealth::Faulted;
        let upd = tracker.evaluate(&[], &pools, &thresholds);
        assert!(matches!(
            upd,
            Some(AlertUpdate::Raise {
                level: AlertLevel::Crit,
                ..
            })
        ));

        pools[0].health = ZpoolHealth::Online;
        assert_eq!(
            tracker.evaluate(&[], &pools, &thresholds),
            Some(AlertUpdate::Clear)
        );
    }

    #[test]
    fn renders_v2_and_v1_strict_ascii_frames() {
        let mut drive = parse_smartctl_drive(SAMPLE_NVME_JSON, "/dev/nvme0").unwrap();
        // Inject non-ASCII characters to verify strict ASCII sanitization
        drive.model = "Kingston\u{2014}Fury\u{00B0} SSD".into();
        let pools =
            parse_zpool_list("tank\t4000000000000\t1500000000000\t2500000000000\t37\t12\tONLINE\n");
        let outcome = PollOutcome::Ok {
            drives: vec![drive],
            pools,
            smartctl_available: true,
            zpool_available: true,
        };
        let thresholds = Thresholds::default();

        // Protocol v2
        let v2 = render_frames(2, &outcome, None, &thresholds, false, false);
        assert!(
            v2.iter()
                .any(|f| f[0] == "head" && f[1] == "ok" && f[2] == "Storage 2 OK")
        );
        assert!(v2.iter().any(|f| f[0] == "select" && f[1] == "item"));
        assert!(v2.iter().any(|f| f[0] == "bar" && f[1] == "Temp"));
        assert!(v2.iter().any(|f| f[0] == "bar" && f[1] == "Wear"));
        assert!(v2.iter().any(|f| f[0] == "button" && f[1] == "refresh"));
        assert!(
            v2.iter()
                .any(|f| f[0] == "val" && f[1] == "drives_total" && f[4] == "1")
        );
        assert!(
            v2.iter()
                .any(|f| f[0] == "val" && f[1] == "zpool_unhealthy" && f[4] == "0")
        );

        for frame in &v2 {
            for field in frame {
                assert!(
                    field.bytes().all(|b| (0x20..=0x7E).contains(&b)),
                    "non-ASCII field in v2 frame: {field:?}"
                );
            }
        }

        // Protocol v1 fallback (no select, row instead of bar)
        let v1 = render_frames(1, &outcome, None, &thresholds, false, false);
        assert!(!v1.iter().any(|f| f[0] == "select"));
        assert!(!v1.iter().any(|f| f[0] == "bar"));
        assert!(v1.iter().any(|f| f[0] == "row" && f[1] == "Temp"));
        assert!(v1.iter().any(|f| f[0] == "row" && f[1] == "Wear"));
    }

    #[test]
    fn renders_unavailable_idle_state() {
        let frames = render_frames(
            2,
            &PollOutcome::Unavailable,
            None,
            &Thresholds::default(),
            false,
            false,
        );
        assert!(
            frames
                .iter()
                .any(|f| f[0] == "head" && f[1] == "idle" && f[2] == "Storage IDLE")
        );
        assert!(
            frames
                .iter()
                .any(|f| f[0] == "line" && f[1] == "Install smartmontools for SMART")
        );
    }

    #[test]
    fn renders_sysfs_fallback_drive_and_pool_selection() {
        let drive = DriveInfo {
            id: "drive:nvme0".into(),
            device: "/dev/nvme0".into(),
            model: "WD Black SN850X".into(),
            protocol: DriveProtocol::Nvme,
            source: DriveSource::Sysfs,
            smart_passed: None,
            temp_c: Some(46.0),
            wear_pct: None,
            available_spare_pct: None,
            media_errors: None,
            reallocated_sectors: None,
            pending_sectors: None,
            uncorrectable_sectors: None,
            power_on_hours: None,
            critical_warning: None,
        };
        let pools =
            parse_zpool_list("tank\t4000000000000\t1500000000000\t2500000000000\t37\t12\tONLINE\n");
        let outcome = PollOutcome::Ok {
            drives: vec![drive],
            pools,
            smartctl_available: false,
            zpool_available: true,
        };
        let frames_drive = render_frames(
            2,
            &outcome,
            Some("drive:nvme0"),
            &Thresholds::default(),
            false,
            false,
        );
        assert!(
            frames_drive
                .iter()
                .any(|f| f[0] == "line" && f[1] == "Sysfs sensors")
        );
        assert!(frames_drive.iter().any(|f| f[0] == "bar" && f[1] == "Temp"));

        let frames_pool = render_frames(
            2,
            &outcome,
            Some("zpool:tank"),
            &Thresholds::default(),
            false,
            false,
        );
        assert!(
            frames_pool
                .iter()
                .any(|f| f[0] == "bar" && f[1] == "Pool Cap")
        );
        assert!(
            frames_pool
                .iter()
                .any(|f| f[0] == "line" && f[1] == "ZFS ONLINE")
        );
    }
}
