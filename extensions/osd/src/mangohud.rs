#![cfg_attr(windows, allow(dead_code))]

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub struct MangoHudBackend {
    runtime_file: PathBuf,
    snippet_file: PathBuf,
    snippet_written: bool,
}

#[derive(Debug, Clone)]
pub struct MangoHudStatus {
    pub detected: bool,
    pub runtime_file: PathBuf,
    pub snippet_file: PathBuf,
}

impl MangoHudBackend {
    pub fn new() -> Self {
        Self::with_paths(default_runtime_file(), default_snippet_file())
    }

    pub fn with_paths(runtime_file: PathBuf, snippet_file: PathBuf) -> Self {
        Self {
            runtime_file,
            snippet_file,
            snippet_written: false,
        }
    }

    pub fn detect(&self) -> bool {
        let config_dir = self.snippet_file.parent().unwrap_or_else(|| Path::new(""));
        detect_mangohud(config_dir)
    }

    pub fn status(&self) -> MangoHudStatus {
        MangoHudStatus {
            detected: self.detect(),
            runtime_file: self.runtime_file.clone(),
            snippet_file: self.snippet_file.clone(),
        }
    }

    /// Atomically write the formatted OSD text to the runtime telemetry file and ensure the
    /// dedicated `mapulse.conf` snippet exists (never touching `MangoHud.conf`).
    pub fn update(&mut self, text: &str) -> io::Result<MangoHudStatus> {
        write_atomic(&self.runtime_file, &format!("{text}\n"))?;
        if !self.snippet_written {
            let _ = write_snippet_conf(&self.snippet_file, &self.runtime_file);
            self.snippet_written = true;
        }
        Ok(self.status())
    }

    /// Remove the runtime telemetry file cleanly. Leaves `mapulse.conf` intact and never touches
    /// `MangoHud.conf`.
    pub fn clear(&mut self) {
        let _ = fs::remove_file(&self.runtime_file);
        let mut tmp = self.runtime_file.as_os_str().to_os_string();
        tmp.push(".tmp");
        let _ = fs::remove_file(PathBuf::from(tmp));
    }
}

impl Default for MangoHudBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for MangoHudBackend {
    fn drop(&mut self) {
        self.clear();
    }
}

pub fn default_runtime_file() -> PathBuf {
    if let Ok(dir) = env::var("XDG_RUNTIME_DIR")
        && !dir.trim().is_empty()
    {
        return PathBuf::from(dir).join("mapulse-osd.txt");
    }
    env::temp_dir().join("mapulse-osd.txt")
}

pub fn default_snippet_file() -> PathBuf {
    if let Ok(xdg) = env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("MangoHud").join("mapulse.conf");
    }
    if let Ok(home) = env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home)
            .join(".config")
            .join("MangoHud")
            .join("mapulse.conf");
    }
    env::temp_dir().join("mapulse-mangohud.conf")
}

pub fn detect_mangohud(config_dir: &Path) -> bool {
    if !config_dir.as_os_str().is_empty() && config_dir.is_dir() {
        return true;
    }
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join("mangohud");
            if candidate.is_file() {
                return true;
            }
        }
    }
    false
}

fn write_atomic(path: &Path, content: &str) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp_path = PathBuf::from(tmp);
    fs::write(&tmp_path, content.as_bytes())?;
    fs::rename(&tmp_path, path)?;
    Ok(())
}

fn write_snippet_conf(snippet_path: &Path, runtime_file: &Path) -> io::Result<()> {
    // Never touch MangoHud.conf.
    if snippet_path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("MangoHud.conf"))
    {
        return Ok(());
    }
    let runtime_display = runtime_file.display();
    let snippet_display = snippet_path.display();
    let body = format!(
        "# Mapulse In-Game OSD snippet for MangoHud (auto-managed; MangoHud.conf is never modified)\n         # Use directly: MANGOHUD_CONFIGFILE={snippet_display} mangohud %command%\n         # Or copy the exec line below into your own MangoHud.conf.\n         custom_text=Mapulse\n         exec=cat {runtime_display}\n"
    );
    write_atomic(snippet_path, &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_cleans_up_runtime_file_and_snippet() {
        let base = env::temp_dir().join(format!("mapulse-osd-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let runtime = base.join("mapulse-osd.txt");
        let snippet = base.join("MangoHud").join("mapulse.conf");
        let user_conf = base.join("MangoHud").join("MangoHud.conf");

        fs::create_dir_all(user_conf.parent().unwrap()).unwrap();
        fs::write(&user_conf, "fps_limit=144\n").unwrap();

        {
            let mut backend = MangoHudBackend::with_paths(runtime.clone(), snippet.clone());
            let status = backend.update("CPU 42% 61C | GPU 78% 68C").unwrap();
            assert!(status.detected);
            assert_eq!(
                fs::read_to_string(&runtime).unwrap().trim(),
                "CPU 42% 61C | GPU 78% 68C"
            );
            let conf = fs::read_to_string(&snippet).unwrap();
            assert!(conf.contains("exec=cat"));
            assert!(conf.contains("mapulse-osd.txt"));
            // User's MangoHud.conf must remain untouched.
            assert_eq!(fs::read_to_string(&user_conf).unwrap(), "fps_limit=144\n");
        }

        // Drop cleans up the runtime file cleanly.
        assert!(!runtime.exists());
        assert!(snippet.exists());
        let _ = fs::remove_dir_all(&base);
    }
}
