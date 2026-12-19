#![cfg_attr(not(windows), allow(dead_code))]
//! Windows FanControl backend: installation discovery, configuration scanning,
//! and profile switching via `FanControl.exe -c <config.json>`.

use crate::json::{self, JsonValue};
use std::path::{Path, PathBuf};

/// A discovered FanControl `.json` profile under `Configurations`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FanControlProfile {
    /// File name (e.g. `Balanced.json`), used as the stable selector value.
    pub file_name: String,
    /// Display name (file stem, e.g. `Balanced`).
    pub name: String,
    /// Full path to the configuration file.
    pub path: PathBuf,
    /// Number of fan curves or controls found in the JSON (informational).
    pub control_count: usize,
}

/// Discovered FanControl installation.
#[derive(Debug, Clone)]
pub struct FanControlInstall {
    pub exe: PathBuf,
    pub dir: PathBuf,
    pub configs_dir: PathBuf,
}

/// Resolve a user-supplied path (either a directory or `FanControl.exe`) into an install.
pub fn resolve_install(hint: &Path) -> Option<FanControlInstall> {
    let (dir, exe) = if hint.is_file() {
        let dir = hint.parent()?.to_path_buf();
        (dir, hint.to_path_buf())
    } else if hint.is_dir() {
        let exe = hint.join("FanControl.exe");
        if exe.is_file() {
            (hint.to_path_buf(), exe)
        } else {
            return None;
        }
    } else {
        return None;
    };
    let configs_dir = dir.join("Configurations");
    Some(FanControlInstall {
        exe,
        dir,
        configs_dir,
    })
}

/// Auto-discover FanControl on Windows:
/// 1. User-configured path (if non-empty)
/// 2. Standard install directories
/// 3. Running `FanControl.exe` process executable path (Windows only)
pub fn discover_install(configured_path: &str) -> Option<FanControlInstall> {
    let trimmed = configured_path.trim();
    if !trimmed.is_empty()
        && let Some(found) = resolve_install(Path::new(trimmed))
    {
        return Some(found);
    }

    for candidate in default_candidate_dirs() {
        if let Some(found) = resolve_install(&candidate) {
            return Some(found);
        }
    }

    #[cfg(windows)]
    if let Some(proc_exe) = running_fancontrol_exe()
        && let Some(found) = resolve_install(&proc_exe)
    {
        return Some(found);
    }

    None
}

fn default_candidate_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        dirs.push(PathBuf::from(&local).join("FanControl"));
    }
    if let Ok(pf) = std::env::var("ProgramFiles") {
        dirs.push(PathBuf::from(&pf).join("FanControl"));
    }
    if let Ok(pf86) = std::env::var("ProgramFiles(x86)") {
        dirs.push(PathBuf::from(&pf86).join("FanControl"));
    }
    dirs.push(PathBuf::from(r"C:\FanControl"));
    if let Ok(home) = std::env::var("USERPROFILE") {
        let h = PathBuf::from(home);
        dirs.push(
            h.join("Scoop")
                .join("apps")
                .join("fancontrol")
                .join("current"),
        );
        dirs.push(h.join("Desktop").join("FanControl"));
        dirs.push(h.join("Downloads").join("FanControl"));
    }
    dirs
}

#[cfg(windows)]
fn running_fancontrol_exe() -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "(Get-Process -Name FanControl -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Path)",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if line.is_empty() {
        None
    } else {
        Some(PathBuf::from(line))
    }
}

/// Scan a FanControl `Configurations` directory for saved `.json` profiles.
pub fn list_profiles(configs_dir: &Path) -> Vec<FanControlProfile> {
    let Ok(rd) = std::fs::read_dir(configs_dir) else {
        return Vec::new();
    };
    let mut profiles = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_json = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("json"));
        if !is_json {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()).map(String::from) else {
            continue;
        };
        let Some(stem) = path.file_stem().and_then(|n| n.to_str()).map(String::from) else {
            continue;
        };
        let control_count = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| parse_config_control_count(&raw).ok())
            .unwrap_or(0);
        profiles.push(FanControlProfile {
            file_name,
            name: stem,
            path,
            control_count,
        });
    }
    profiles.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
    });
    profiles
}

/// Parse a FanControl config JSON and count its configured controls / fan curves.
pub fn parse_config_control_count(raw: &str) -> Result<usize, String> {
    let v = json::parse(raw)?;
    let main = v.get("Main").unwrap_or(&v);
    let controls = main
        .get("Controls")
        .and_then(JsonValue::as_array)
        .map_or(0, <[JsonValue]>::len);
    let curves = main
        .get("FanCurves")
        .and_then(JsonValue::as_array)
        .map_or(0, <[JsonValue]>::len);
    Ok(controls.max(curves))
}

/// Try to read the last active configuration name from FanControl's settings file.
pub fn detect_active_profile(install_dir: &Path) -> Option<String> {
    let candidates = [
        install_dir.join("userConfig.json"),
        install_dir.join("Configurations").join("userConfig.json"),
    ];
    for path in candidates {
        if let Ok(raw) = std::fs::read_to_string(&path)
            && let Some(name) = parse_active_config_name(&raw)
        {
            return Some(name);
        }
    }
    None
}

/// Extract `LastConfiguration` / `CurrentConfiguration` / `ConfigPath` from FanControl user config JSON.
pub fn parse_active_config_name(raw: &str) -> Option<String> {
    let v = json::parse(raw).ok()?;
    for key in [
        "LastConfiguration",
        "CurrentConfiguration",
        "ConfigurationPath",
        "ConfigPath",
        "LastConfig",
    ] {
        if let Some(s) = v.get(key).and_then(JsonValue::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                // Normalize either a full path or a bare filename to its filename
                let file_name = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
                if !file_name.is_empty() {
                    return Some(file_name.to_string());
                }
            }
        }
    }
    None
}

/// Switch FanControl to the specified profile via `FanControl.exe -c <config> -m`.
pub fn switch_profile(
    install: &FanControlInstall,
    profile: &FanControlProfile,
) -> Result<(), String> {
    let mut cmd = std::process::Command::new(&install.exe);
    cmd.arg("-c")
        .arg(&profile.path)
        .arg("-m")
        .current_dir(&install.dir);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("failed to launch FanControl: {e}"))
}
