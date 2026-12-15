//! Update check and self-update.
//!
//! Releases live in the public Mapagmataas1331/Mapulse repo (like PocketCam).
//! The release workflow attaches a tiny manifest (`latest.toml`) to every
//! release, and the app reads it through the stable `releases/latest` link:
//!
//! ```toml
//! version = "0.8.0"
//! url = "https://github.com/Mapagmataas1331/Mapulse/releases/tag/v0.8.0"
//! [[files]]
//! name = "mapulse.exe"
//! url = "https://github.com/.../releases/download/v0.8.0/mapulse.exe"
//! sha256 = "…"
//! size = 5549056
//! ```
//!
//! Cost model: one HTTPS GET of a few hundred bytes on a short-lived thread,
//! at most once a day, only while the window is visible (never while hidden
//! or in the tray), and never when turned off. Nothing is downloaded until
//! the user confirms. Files are SHA-256 checked. Windows swaps `mapulse.exe`
//! (and the sensor helper) via WinHTTP; Linux downloads the arch tarball
//! with `curl`, checks `SHA256SUMS`, and renames over the running binary.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const MANIFEST_URL: &str =
    "https://github.com/Mapagmataas1331/Mapulse/releases/latest/download/latest.toml";
pub const RELEASES_PAGE: &str = "https://github.com/Mapagmataas1331/Mapulse/releases/latest";
#[cfg(target_os = "linux")]
const SUMS_URL: &str =
    "https://github.com/Mapagmataas1331/Mapulse/releases/latest/download/SHA256SUMS";
#[cfg(target_os = "linux")]
const LINUX_DL: &str = "https://github.com/Mapagmataas1331/Mapulse/releases/latest/download";

const DAY: u64 = 24 * 3600;
/// first automatic check this long after the window was first shown, so it
/// never competes with startup
const SETTLE: Duration = Duration::from_secs(20);
const MAX_MANIFEST: usize = 64 * 1024;
const MAX_FILE: usize = 96 << 20;
/// files the updater may replace (anything else in a manifest is ignored)
#[cfg(windows)]
const FILES: [&str; 2] = ["mapulse.exe", "mapulse-sensord.exe"];
const UPDATED_ARG: &str = "--updated-from";

// ------------------------------------------------------------------ model

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub files: Vec<Asset>,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    /// downloaded bytes, total bytes
    Downloading(u64, u64),
    /// files swapped, waiting for the app to restart
    Restarting,
    Failed(String),
}

/// `%APPDATA%\Mapulse\update.toml` (kept out of config.toml so a daily
/// timestamp never rewrites the user's settings)
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
struct Saved {
    /// check automatically (startup + once a day, only while visible)
    auto: bool,
    /// unix seconds of the last check attempt
    last_check: u64,
    /// a version the user chose to skip
    skip: String,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            auto: true,
            last_check: 0,
            skip: String::new(),
        }
    }
}

#[derive(Default)]
struct State {
    status: Status,
    saved: Option<Saved>,
    /// "Download and install?" is showing
    confirm: bool,
    /// a found version not yet announced with a toast
    notice: Option<String>,
    restart: bool,
    first_shown: Option<Instant>,
}

static ST: LazyLock<Mutex<State>> = LazyLock::new(Default::default);
/// unix second before which `tick` does nothing (lock-free fast path)
static NEXT_DUE: AtomicU64 = AtomicU64::new(0);

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn state_path() -> PathBuf {
    crate::config::dir().join("update.toml")
}

fn saved(st: &mut State) -> &mut Saved {
    st.saved.get_or_insert_with(|| {
        std::fs::read_to_string(state_path())
            .ok()
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default()
    })
}

fn store(s: &Saved) {
    if let Ok(t) = toml::to_string(s) {
        let _ = std::fs::create_dir_all(crate::config::dir());
        let _ = std::fs::write(state_path(), t);
    }
}

/// "0.10.2" > "0.9.9"; anything after `-` or `+` is ignored
pub fn newer(remote: &str, local: &str) -> bool {
    fn parts(v: &str) -> Vec<u64> {
        v.trim()
            .trim_start_matches('v')
            .split(['-', '+'])
            .next()
            .unwrap_or("")
            .split('.')
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    }
    let (r, l) = (parts(remote), parts(local));
    for i in 0..r.len().max(l.len()) {
        let (a, b) = (
            r.get(i).copied().unwrap_or(0),
            l.get(i).copied().unwrap_or(0),
        );
        if a != b {
            return a > b;
        }
    }
    false
}

// ------------------------------------------------------------------ hooks

/// Call first thing in `main`: after a self-update, wait for the old process
/// to exit (it holds the single-instance mutex) and delete the `*.old` files.
pub fn startup() {
    let mut args = std::env::args();
    while let Some(a) = args.next() {
        if a == UPDATED_ARG
            && let Some(pid) = args.next().and_then(|p| p.parse::<u32>().ok())
        {
            wait_for_exit(pid, 10_000);
        }
    }
    if let Some(dir) = exe_dir() {
        #[cfg(windows)]
        for f in FILES {
            let _ = std::fs::remove_file(dir.join(format!("{f}.old")));
            let _ = std::fs::remove_file(dir.join(format!("{f}.new")));
        }
        #[cfg(target_os = "linux")]
        {
            let _ = std::fs::remove_file(dir.join(".mapulse.new"));
            let _ = std::fs::remove_dir_all(dir.join(".mapulse-update"));
        }
    }
}

/// The command line for the restarted process, without our own marker.
pub fn passthrough_args() -> Vec<String> {
    let mut out = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == UPDATED_ARG {
            args.next();
        } else {
            out.push(a);
        }
    }
    out
}

/// App logic tick. Does nothing (one atomic load) unless a check is due and
/// the window is visible.
pub fn tick(ctx: &egui::Context, visible: bool) {
    if !visible {
        return;
    }
    let t = now();
    if t < NEXT_DUE.load(Ordering::Relaxed) {
        return;
    }
    let mut st = ST.lock().unwrap();
    let first = *st.first_shown.get_or_insert_with(Instant::now);
    if first.elapsed() < SETTLE {
        return;
    }
    let s = saved(&mut st).clone();
    if !s.auto {
        NEXT_DUE.store(t + 3600, Ordering::Relaxed);
        return;
    }
    let due = s.last_check.saturating_add(DAY);
    if t < due && s.last_check <= t {
        NEXT_DUE.store(due, Ordering::Relaxed);
        return;
    }
    if matches!(
        st.status,
        Status::Idle | Status::UpToDate | Status::Failed(_)
    ) {
        start_check(&mut st, ctx.clone(), true);
    }
    NEXT_DUE.store(t + DAY, Ordering::Relaxed);
}

/// Check right away (tray menu, "Check now").
pub fn check_now(ctx: &egui::Context) {
    let mut st = ST.lock().unwrap();
    if !matches!(st.status, Status::Checking | Status::Downloading(..)) {
        start_check(&mut st, ctx.clone(), false);
    }
}

/// A newly found version to announce once (automatic checks only).
pub fn take_notice() -> Option<String> {
    ST.lock().unwrap().notice.take()
}

/// True once, after the new files are in place: the app should call
/// [`relaunch`] and quit.
pub fn take_restart() -> bool {
    std::mem::take(&mut ST.lock().unwrap().restart)
}

/// Path to start after a swap. On Linux, `/proc/self/exe` gains a
/// ` (deleted)` suffix once the new binary has been renamed over the inode
/// this process is running.
fn relaunch_exe() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    #[cfg(target_os = "linux")]
    {
        let s = exe.to_string_lossy();
        if let Some(p) = s.strip_suffix(" (deleted)") {
            return Ok(PathBuf::from(p));
        }
    }
    Ok(exe)
}

/// Start the freshly installed exe; it waits for this process to exit.
pub fn relaunch() -> bool {
    let Ok(exe) = relaunch_exe() else {
        return false;
    };
    let ok = std::process::Command::new(exe)
        .args(passthrough_args())
        .arg(UPDATED_ARG)
        .arg(std::process::id().to_string())
        .spawn()
        .is_ok();
    if !ok {
        ST.lock().unwrap().status =
            Status::Failed("Updated, but couldn't restart: start Mapulse again".into());
    }
    ok
}

// ------------------------------------------------------------------ UI

/// The "Updates" card on Settings > About.
pub fn ui(ui: &mut egui::Ui) {
    use crate::theme::{ACCENT, CRIT, DIM, GOOD, TEXT, WARM};
    use egui::RichText;
    let ctx = ui.ctx().clone();
    let mut st = ST.lock().unwrap();
    let mut auto = saved(&mut st).auto;
    if ui
        .checkbox(&mut auto, "Check for updates automatically")
        .on_hover_text("At startup and then at most once a day, only while Mapulse is visible")
        .changed()
    {
        saved(&mut st).auto = auto;
        let s = saved(&mut st).clone();
        store(&s);
        NEXT_DUE.store(0, Ordering::Relaxed);
    }
    let status = st.status.clone();
    let busy = matches!(
        status,
        Status::Checking | Status::Downloading(..) | Status::Restarting
    );
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!busy, egui::Button::new("Check now"))
            .clicked()
        {
            start_check(&mut st, ctx.clone(), false);
        }
        let (text, color) = match &status {
            Status::Idle => {
                let last = saved(&mut st).last_check;
                if last == 0 {
                    ("Not checked yet".to_string(), DIM)
                } else {
                    (
                        format!("Last checked {}", ago(now().saturating_sub(last))),
                        DIM,
                    )
                }
            }
            Status::Checking => ("Checking…".into(), DIM),
            Status::UpToDate => (
                format!("Up to date (version {})", env!("CARGO_PKG_VERSION")),
                GOOD,
            ),
            Status::Available(r) => (format!("Version {} is available", r.version), ACCENT),
            Status::Downloading(d, t) => (
                if *t > 0 {
                    format!("Downloading… {}%", d * 100 / t)
                } else {
                    format!("Downloading… {} KB", d / 1024)
                },
                DIM,
            ),
            Status::Restarting => ("Installed, restarting…".into(), GOOD),
            Status::Failed(e) => (e.clone(), CRIT),
        };
        ui.label(RichText::new(text).color(color));
    });
    if busy {
        ctx.request_repaint_after(Duration::from_millis(300));
    }
    if let Status::Available(r) = status {
        let size: u64 = r.files.iter().map(|f| f.size).sum();
        ui.horizontal(|ui| {
            if st.confirm {
                let ask = if cfg!(windows) {
                    format!(
                        "Download {:.1} MB, replace Mapulse and restart?",
                        size as f64 / 1_048_576.0
                    )
                } else {
                    "Download the Linux build, replace Mapulse and restart?".to_string()
                };
                ui.label(RichText::new(ask).color(WARM));
                if ui
                    .add(
                        egui::Button::new(RichText::new("Yes").color(TEXT))
                            .fill(ACCENT.gamma_multiply(0.6)),
                    )
                    .clicked()
                {
                    st.confirm = false;
                    start_download(&mut st, ctx.clone(), r.clone());
                }
                if ui.button("Cancel").clicked() {
                    st.confirm = false;
                }
            } else {
                if ui
                    .button(format!("Download and install {}", r.version))
                    .clicked()
                {
                    st.confirm = true;
                }
                if ui
                    .button("Skip this version")
                    .on_hover_text("Don't announce this version again")
                    .clicked()
                {
                    saved(&mut st).skip = r.version.clone();
                    let s = saved(&mut st).clone();
                    store(&s);
                    st.status = Status::Idle;
                }
            }
        });
        let page = if r.url.is_empty() {
            RELEASES_PAGE
        } else {
            &r.url
        };
        if ui.link("What's new").clicked() {
            open_url(page);
        }
    }
    ui.label(
        RichText::new(
            "Updates come from Mapulse's GitHub releases and are SHA-256 checked. \
             Nothing is downloaded without asking, and nothing is checked while Mapulse is hidden.",
        )
        .small()
        .color(DIM),
    );
    #[cfg(target_os = "linux")]
    ui.label(
        RichText::new(
            "A copy in a folder you own, such as ~/.local/bin, can update itself. \
             A package-managed install is left alone.",
        )
        .small()
        .color(DIM),
    );
}

fn ago(s: u64) -> String {
    match s {
        0..=119 => "just now".into(),
        120..=7199 => format!("{} min ago", s / 60),
        7200..=172_799 => format!("{} h ago", s / 3600),
        _ => format!("{} days ago", s / 86_400),
    }
}

fn open_url(url: &str) {
    if !url.starts_with("https://") {
        return;
    }
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

// ------------------------------------------------------------------ workers

fn start_check(st: &mut State, ctx: egui::Context, auto: bool) {
    st.confirm = false;
    #[cfg(target_os = "linux")]
    if let Err(e) = linux_install_gate() {
        st.status = Status::Failed(e);
        let s = saved(st);
        s.last_check = now();
        let s = s.clone();
        store(&s);
        ctx.request_repaint();
        return;
    }
    st.status = Status::Checking;
    let s = saved(st);
    s.last_check = now();
    let s = s.clone();
    store(&s);
    std::thread::Builder::new()
        .name("mapulse-update".into())
        .spawn(move || {
            let res = fetch_manifest();
            let mut st = ST.lock().unwrap();
            st.status = match res {
                Ok(r) if newer(&r.version, env!("CARGO_PKG_VERSION")) => {
                    let skipped = saved(&mut st).skip == r.version;
                    if auto && skipped {
                        Status::Idle
                    } else {
                        if auto {
                            st.notice = Some(r.version.clone());
                        }
                        Status::Available(r)
                    }
                }
                Ok(_) => Status::UpToDate,
                Err(e) if auto => {
                    // stay quiet about a failed background check
                    let _ = e;
                    Status::Idle
                }
                Err(e) => Status::Failed(e),
            };
            drop(st);
            ctx.request_repaint();
        })
        .ok();
}

fn fetch_manifest() -> Result<Release, String> {
    let body = http_get(MANIFEST_URL, MAX_MANIFEST, &mut |_, _| {})?;
    let text = String::from_utf8(body).map_err(|_| "Bad update manifest".to_string())?;
    parse_manifest(&text)
}

pub fn parse_manifest(text: &str) -> Result<Release, String> {
    let r: Release = toml::from_str(text).map_err(|_| "Bad update manifest".to_string())?;
    if r.version.is_empty() || r.files.iter().all(|f| f.name != "mapulse.exe") {
        return Err("Bad update manifest".into());
    }
    for f in &r.files {
        if !f.url.starts_with("https://") || f.sha256.len() != 64 {
            return Err("Bad update manifest".into());
        }
    }
    Ok(r)
}

fn exe_dir() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.to_path_buf())
}

fn start_download(st: &mut State, ctx: egui::Context, r: Release) {
    let total = {
        #[cfg(windows)]
        {
            r.files.iter().map(|f| f.size).sum()
        }
        #[cfg(not(windows))]
        {
            0u64
        }
    };
    st.status = Status::Downloading(0, total);
    std::thread::Builder::new()
        .name("mapulse-update".into())
        .spawn(move || {
            let res = install(&r, &ctx);
            let mut st = ST.lock().unwrap();
            match res {
                Ok(()) => {
                    st.status = Status::Restarting;
                    st.restart = true;
                }
                Err(e) => st.status = Status::Failed(e),
            }
            drop(st);
            ctx.request_repaint();
        })
        .ok();
}

fn install(r: &Release, ctx: &egui::Context) -> Result<(), String> {
    #[cfg(windows)]
    {
        install_windows(r, ctx)
    }
    #[cfg(target_os = "linux")]
    {
        install_linux(r, ctx)
    }
}

/// Download every changed file to `<name>.new`, verify it, then swap all of
/// them in (rolling back if a rename fails).
#[cfg(windows)]
fn install_windows(r: &Release, ctx: &egui::Context) -> Result<(), String> {
    let dir = exe_dir().ok_or("Can't find Mapulse's folder")?;
    let probe = dir.join("mapulse.update-probe");
    std::fs::write(&probe, b"").map_err(|_| {
        format!(
            "Can't write to {}: download the update from the releases page",
            dir.display()
        )
    })?;
    let _ = std::fs::remove_file(&probe);

    let total: u64 = r.files.iter().map(|f| f.size).sum();
    let mut done_before = 0u64;
    let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
    for f in &r.files {
        if !FILES.contains(&f.name.as_str()) {
            continue;
        }
        let target = dir.join(&f.name);
        // the sensor helper is optional: only refresh it where it's installed
        if f.name != "mapulse.exe" && !target.exists() {
            continue;
        }
        if std::fs::read(&target)
            .map(|b| hex(&sha256(&b)) == f.sha256.to_ascii_lowercase())
            .unwrap_or(false)
        {
            done_before += f.size;
            continue;
        }
        let base = done_before;
        let body = http_get(&f.url, MAX_FILE, &mut |d, _| {
            ST.lock().unwrap().status = Status::Downloading(base + d, total);
            ctx.request_repaint();
        })?;
        if hex(&sha256(&body)) != f.sha256.to_ascii_lowercase() {
            return Err(format!(
                "{} failed its checksum; nothing was changed",
                f.name
            ));
        }
        let new = dir.join(format!("{}.new", f.name));
        std::fs::write(&new, &body).map_err(|e| format!("Can't save {}: {e}", f.name))?;
        staged.push((new, target));
        done_before += f.size;
    }
    if staged.is_empty() {
        return Err("Already installed".into());
    }
    swap(&staged)
}

#[cfg(windows)]
fn swap(staged: &[(PathBuf, PathBuf)]) -> Result<(), String> {
    let mut done: Vec<&Path> = Vec::new();
    for (new, target) in staged {
        let old = target.with_extension("exe.old");
        let _ = std::fs::remove_file(&old);
        let moved = !target.exists() || std::fs::rename(target, &old).is_ok();
        if !moved || std::fs::rename(new, target).is_err() {
            if moved {
                let _ = std::fs::rename(&old, target);
            }
            for t in done.into_iter().rev() {
                let _ = std::fs::remove_file(t);
                let _ = std::fs::rename(t.with_extension("exe.old"), t);
            }
            for (n, _) in staged {
                let _ = std::fs::remove_file(n);
            }
            return Err("Couldn't replace the files; nothing was changed".into());
        }
        done.push(target);
    }
    Ok(())
}

/// After the user confirms: `SHA256SUMS` + the arch tarball, hash check,
/// extract only the `mapulse` binary, then rename over the running exe.
#[cfg(target_os = "linux")]
fn install_linux(_r: &Release, ctx: &egui::Context) -> Result<(), String> {
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};

    linux_install_gate()?;
    let arch = linux_tarball_arch(std::env::consts::ARCH)?;
    let name = format!("mapulse-linux-{arch}.tar.gz");
    let url = format!("{LINUX_DL}/{name}");
    let member = format!("mapulse-linux-{arch}/mapulse");

    let sums = http_get(SUMS_URL, MAX_MANIFEST, &mut |_, _| {})?;
    let sums_text = String::from_utf8(sums).map_err(|_| "Bad SHA256SUMS".to_string())?;
    let want = parse_sha256sums(&sums_text, &name)?;

    let body = http_get(&url, MAX_FILE, &mut |d, t| {
        ST.lock().unwrap().status = Status::Downloading(d, t);
        ctx.request_repaint();
    })?;
    if body.len() > MAX_FILE {
        return Err("Download is unexpectedly large".into());
    }
    if hex(&sha256(&body)) != want {
        return Err("The Linux build failed its checksum; nothing was changed".into());
    }

    let exe = std::env::current_exe().map_err(|_| "Can't find Mapulse".to_string())?;
    let resolved = std::fs::canonicalize(&exe).unwrap_or(exe);
    let dir = resolved
        .parent()
        .ok_or("Can't find Mapulse's folder")?
        .to_path_buf();

    let tmpdir = dir.join(".mapulse-update");
    let _ = std::fs::remove_dir_all(&tmpdir);
    std::fs::create_dir(&tmpdir).map_err(|e| format!("Can't write a temp folder: {e}"))?;
    let tar_path = tmpdir.join("pkg.tar.gz");
    std::fs::write(&tar_path, &body).map_err(|e| format!("Can't save the download: {e}"))?;

    let status = Command::new("tar")
        .arg("-xzf")
        .arg(&tar_path)
        .arg("-C")
        .arg(&tmpdir)
        .arg("--")
        .arg(&member)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .status();
    match status {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let _ = std::fs::remove_dir_all(&tmpdir);
            return Err(format!(
                "tar is not installed: download from {RELEASES_PAGE}"
            ));
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmpdir);
            return Err(format!("Couldn't unpack the update ({e})"));
        }
        Ok(s) if !s.success() => {
            let _ = std::fs::remove_dir_all(&tmpdir);
            return Err("Couldn't unpack the update".into());
        }
        Ok(_) => {}
    }

    let extracted = tmpdir.join(&member);
    let meta = std::fs::symlink_metadata(&extracted).map_err(|_| {
        let _ = std::fs::remove_dir_all(&tmpdir);
        "The archive did not contain Mapulse".to_string()
    })?;
    if !meta.is_file() {
        let _ = std::fs::remove_dir_all(&tmpdir);
        return Err("The archive did not contain Mapulse".into());
    }
    let mut bin = Vec::new();
    std::fs::File::open(&extracted)
        .and_then(|mut f| f.read_to_end(&mut bin))
        .map_err(|_| {
            let _ = std::fs::remove_dir_all(&tmpdir);
            "Couldn't read the new Mapulse".to_string()
        })?;

    let newp = dir.join(".mapulse.new");
    let write_new = (|| {
        let mut f = std::fs::File::create(&newp)?;
        f.write_all(&bin)?;
        f.sync_all()?;
        let mut perms = f.metadata()?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&newp, perms)?;
        Ok::<(), std::io::Error>(())
    })();
    if let Err(e) = write_new {
        let _ = std::fs::remove_file(&newp);
        let _ = std::fs::remove_dir_all(&tmpdir);
        return Err(format!("Can't write the new Mapulse: {e}"));
    }
    if let Err(e) = std::fs::rename(&newp, &resolved) {
        let _ = std::fs::remove_file(&newp);
        let _ = std::fs::remove_dir_all(&tmpdir);
        return Err(format!(
            "Couldn't replace Mapulse; nothing was changed ({e})"
        ));
    }
    let _ = std::fs::remove_dir_all(&tmpdir);
    Ok(())
}

#[cfg(target_os = "linux")]
fn linux_install_gate() -> Result<(), String> {
    let _ = linux_tarball_arch(std::env::consts::ARCH)?;
    let exe = std::env::current_exe().map_err(|_| "Can't find Mapulse".to_string())?;
    let resolved = std::fs::canonicalize(&exe).unwrap_or(exe);
    if package_managed(&resolved) {
        return Err(format!(
            "This copy is installed by a package manager and will not be updated. See {RELEASES_PAGE}"
        ));
    }
    if !exe_writable_by_user(&resolved) {
        return Err(format!(
            "Can't write to {}: download from {RELEASES_PAGE}",
            resolved.display()
        ));
    }
    let dir = resolved.parent().ok_or("Can't find Mapulse's folder")?;
    if !dir_writable(dir) {
        return Err(format!(
            "Can't write to {}: download from {RELEASES_PAGE}",
            dir.display()
        ));
    }
    if !have_cmd("curl") {
        return Err(format!(
            "curl is not installed: download from {RELEASES_PAGE}"
        ));
    }
    if !have_cmd("tar") {
        return Err(format!(
            "tar is not installed: download from {RELEASES_PAGE}"
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn exe_writable_by_user(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let c = match std::ffi::CString::new(path.as_os_str().as_bytes()) {
        Ok(c) => c,
        Err(_) => return false,
    };
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}

#[cfg(target_os = "linux")]
fn dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".mapulse-write-{}", std::process::id()));
    match std::fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

#[cfg(target_os = "linux")]
fn have_cmd(name: &str) -> bool {
    use std::process::{Command, Stdio};
    match Command::new(name)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => false,
        Ok(_) => true,
    }
}

// ------------------------------------------------------------------ HTTPS (WinHTTP)

#[cfg(windows)]
pub(crate) fn http_get(
    url: &str,
    max: usize,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<Vec<u8>, String> {
    use windows::Win32::Networking::WinHttp::*;
    use windows::core::{HSTRING, PCWSTR, w};

    struct H(*mut core::ffi::c_void);
    impl Drop for H {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }
    let rest = url
        .strip_prefix("https://")
        .ok_or("Only HTTPS is allowed")?;
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let path = if path.is_empty() { "/" } else { path };
    let net = |what: &str| format!("Update server not reachable ({what})");
    unsafe {
        let agent = HSTRING::from(concat!("Mapulse/", env!("CARGO_PKG_VERSION")));
        let s = H(WinHttpOpen(
            &agent,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if s.0.is_null() {
            return Err(net("session"));
        }
        let _ = WinHttpSetTimeouts(s.0, 10_000, 10_000, 15_000, 30_000);
        let c = H(WinHttpConnect(
            s.0,
            &HSTRING::from(host),
            INTERNET_DEFAULT_HTTPS_PORT,
            0,
        ));
        if c.0.is_null() {
            return Err(net("connect"));
        }
        let r = H(WinHttpOpenRequest(
            c.0,
            w!("GET"),
            &HSTRING::from(path),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if r.0.is_null() {
            return Err(net("request"));
        }
        WinHttpSendRequest(r.0, None, None, 0, 0, 0).map_err(|_| net("send"))?;
        WinHttpReceiveResponse(r.0, std::ptr::null_mut()).map_err(|_| net("response"))?;
        let mut code = 0u32;
        let mut len = 4u32;
        WinHttpQueryHeaders(
            r.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut code as *mut u32 as *mut _),
            &mut len,
            std::ptr::null_mut(),
        )
        .map_err(|_| net("status"))?;
        if code != 200 {
            return Err(if code == 404 {
                "No published release found".into()
            } else {
                format!("Update server answered HTTP {code}")
            });
        }
        let mut total = 0u32;
        let mut len = 4u32;
        let _ = WinHttpQueryHeaders(
            r.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut total as *mut u32 as *mut _),
            &mut len,
            std::ptr::null_mut(),
        );
        if total as usize > max {
            return Err("Download is unexpectedly large".into());
        }
        let mut out = Vec::with_capacity(total as usize);
        let mut buf = vec![0u8; 64 * 1024];
        let mut last = Instant::now();
        loop {
            let mut n = 0u32;
            WinHttpReadData(r.0, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut n)
                .map_err(|_| net("read"))?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n as usize]);
            if out.len() > max {
                return Err("Download is unexpectedly large".into());
            }
            if last.elapsed() > Duration::from_millis(150) {
                last = Instant::now();
                progress(out.len() as u64, total as u64);
            }
        }
        if total != 0 && out.len() != total as usize {
            return Err(net("incomplete"));
        }
        progress(out.len() as u64, total as u64);
        Ok(out)
    }
}

#[cfg(not(windows))]
pub(crate) fn http_get(
    url: &str,
    max: usize,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<Vec<u8>, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    if !url.starts_with("https://") {
        return Err("Only HTTPS is allowed".into());
    }
    let mut child = match Command::new("curl")
        .arg("-fsSL")
        .arg("--max-time")
        .arg("30")
        .arg("--max-filesize")
        .arg(max.to_string())
        .arg("--")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!(
                "curl is not installed: download from {RELEASES_PAGE}"
            ));
        }
        Err(_) => return Err("Update server not reachable".into()),
        Ok(c) => c,
    };
    let mut stdout = child.stdout.take().ok_or("Update server not reachable")?;
    let mut out = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut last = Instant::now();
    loop {
        let n = stdout
            .read(&mut buf)
            .map_err(|_| "Update server not reachable".to_string())?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        if out.len() > max {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Download is unexpectedly large".into());
        }
        if last.elapsed() > Duration::from_millis(150) {
            last = Instant::now();
            progress(out.len() as u64, 0);
        }
    }
    drop(stdout);
    let status = child
        .wait()
        .map_err(|_| "Update server not reachable".to_string())?;
    if !status.success() {
        return Err(if status.code() == Some(22) {
            "No published release found".into()
        } else {
            "Update server not reachable".into()
        });
    }
    progress(out.len() as u64, out.len() as u64);
    Ok(out)
}

#[cfg(windows)]
fn wait_for_exit(pid: u32, ms: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let _ = WaitForSingleObject(h, ms);
            let _ = CloseHandle(h);
        }
    }
}

#[cfg(target_os = "linux")]
fn wait_for_exit(pid: u32, ms: u32) {
    let path = format!("/proc/{pid}");
    let deadline = Instant::now() + Duration::from_millis(ms as u64);
    while Instant::now() < deadline {
        if !Path::new(&path).exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn wait_for_exit(_: u32, _: u32) {}

/// `x86_64` / `aarch64` only; anything else has no published Linux tarball.
#[cfg(any(test, target_os = "linux"))]
fn linux_tarball_arch(arch: &str) -> Result<&'static str, String> {
    match arch {
        "x86_64" => Ok("x86_64"),
        "aarch64" => Ok("aarch64"),
        _ => Err(format!(
            "Updates are not published for this CPU. See {RELEASES_PAGE}"
        )),
    }
}

/// SHA256SUMS line: 64 hex, then two spaces or space-star, then a filename.
/// `filename` is matched against the basename only. A hash that is not listed
/// for that file is rejected.
#[cfg(any(test, target_os = "linux"))]
fn parse_sha256sums(text: &str, filename: &str) -> Result<String, String> {
    let want = filename.rsplit(['/', '\\']).next().unwrap_or(filename);
    let mut found: Option<String> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (hash, rest) = if let Some(r) = line.get(64..) {
            (&line[..64], r)
        } else {
            continue;
        };
        if !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let name = if let Some(n) = rest.strip_prefix("  ") {
            n
        } else if let Some(n) = rest.strip_prefix(" *") {
            n
        } else {
            continue;
        };
        let base = name
            .trim()
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(name)
            .trim();
        if base != want {
            continue;
        }
        let h = hash.to_ascii_lowercase();
        match &found {
            None => found = Some(h),
            Some(prev) if *prev != h => {
                return Err("SHA256SUMS lists two different hashes for this file".into());
            }
            Some(_) => {}
        }
    }
    found.ok_or_else(|| "SHA256SUMS has no hash for this file".into())
}

/// `/usr`, `/bin`, `/lib`, `/opt`, `/nix` (and anything under them).
/// `~/.local/bin` and other user-owned folders are not package-managed.
#[cfg(any(test, target_os = "linux"))]
fn package_managed(path: &Path) -> bool {
    let s = path.to_string_lossy().replace('\\', "/");
    let s = s.trim_end_matches('/');
    ["/usr", "/bin", "/lib", "/opt", "/nix"]
        .into_iter()
        .any(|p| s == p || s.starts_with(&format!("{p}/")))
}

// ------------------------------------------------------------------ SHA-256

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Plain SHA-256 (FIPS 180-4); only used to verify downloads.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bits = (data.len() as u64).wrapping_mul(8);
    let mut tail = data[data.len() - data.len() % 64..].to_vec();
    tail.push(0x80);
    while tail.len() % 64 != 56 {
        tail.push(0);
    }
    tail.extend_from_slice(&bits.to_be_bytes());
    let full = &data[..data.len() - data.len() % 64];
    for block in full
        .as_chunks::<64>()
        .0
        .iter()
        .chain(tail.as_chunks::<64>().0)
    {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 32];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

pub fn hex(b: &[u8]) -> String {
    use std::fmt::Write;
    b.iter()
        .fold(String::with_capacity(b.len() * 2), |mut s, x| {
            let _ = write!(s, "{x:02x}");
            s
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_vectors() {
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha256(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        let million = vec![b'a'; 1_000_000];
        assert_eq!(
            hex(&sha256(&million)),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    /// `cargo test -- --ignored live`: fetch the real manifest and the
    /// published mapulse.exe through WinHTTP and verify its checksum.
    #[test]
    #[ignore]
    fn live_manifest() {
        let r = fetch_manifest().expect("manifest");
        let f = r.files.iter().find(|f| f.name == "mapulse.exe").unwrap();
        let body = http_get(&f.url, MAX_FILE, &mut |_, _| {}).expect("download");
        assert_eq!(body.len() as u64, f.size);
        assert_eq!(hex(&sha256(&body)), f.sha256);
    }

    #[test]
    fn versions() {
        assert!(newer("0.9.0", "0.8.0"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("v1.0", "0.99.1"));
        assert!(!newer("0.8.0", "0.8.0"));
        assert!(!newer("0.7.9", "0.8.0"));
        assert!(!newer("0.8.0-beta", "0.8.0"));
    }

    #[test]
    fn manifest() {
        let ok = r#"
version = "0.9.0"
url = "https://github.com/Mapagmataas1331/Mapulse/releases/tag/v0.9.0"
[[files]]
name = "mapulse.exe"
url = "https://github.com/Mapagmataas1331/Mapulse/releases/download/v0.9.0/mapulse.exe"
sha256 = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
size = 10
"#;
        let r = parse_manifest(ok).unwrap();
        assert_eq!(r.version, "0.9.0");
        assert_eq!(r.files.len(), 1);
        assert!(
            parse_manifest(&ok.replace(
                "https://github.com/Mapagmataas1331/Mapulse/releases/download",
                "http://x"
            ))
            .is_err()
        );
        assert!(parse_manifest("version = \"1.0\"").is_err());
    }

    #[test]
    fn sha256sums_parse() {
        let h = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let h2 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let text = format!(
            "{h}  mapulse.exe\n{h}  mapulse-linux-x86_64.tar.gz\n{h2} *mapulse-linux-aarch64.tar.gz\n"
        );
        assert_eq!(
            parse_sha256sums(&text, "mapulse-linux-x86_64.tar.gz").unwrap(),
            h
        );
        assert_eq!(
            parse_sha256sums(&text, "mapulse-linux-aarch64.tar.gz").unwrap(),
            h2
        );
        // basename only: a path on the sums line still matches the file name
        let nested = format!("{h}  dist/mapulse-linux-x86_64.tar.gz\n");
        assert_eq!(
            parse_sha256sums(&nested, "mapulse-linux-x86_64.tar.gz").unwrap(),
            h
        );
        assert!(parse_sha256sums(&text, "mapulse-linux-riscv64.tar.gz").is_err());
        assert!(parse_sha256sums("not a sums file\n", "mapulse-linux-x86_64.tar.gz").is_err());
        // do not trust a hash that is not listed for this file
        let wrong = format!("{h}  other.tar.gz\n");
        assert!(parse_sha256sums(&wrong, "mapulse-linux-x86_64.tar.gz").is_err());
        let clash =
            format!("{h}  mapulse-linux-x86_64.tar.gz\n{h2}  mapulse-linux-x86_64.tar.gz\n");
        assert!(parse_sha256sums(&clash, "mapulse-linux-x86_64.tar.gz").is_err());
        assert!(linux_tarball_arch("x86_64").is_ok());
        assert!(linux_tarball_arch("aarch64").is_ok());
        assert!(linux_tarball_arch("riscv64").is_err());
    }

    #[test]
    fn package_managed_paths() {
        let yes = [
            "/usr/bin/mapulse",
            "/usr",
            "/bin/mapulse",
            "/lib/mapulse",
            "/opt/mapulse/bin/mapulse",
            "/nix/store/abc-mapulse/bin/mapulse",
        ];
        let no = [
            "/home/me/.local/bin/mapulse",
            "/home/me/src/mapulse/target/release/mapulse",
            "/usrlocal/bin/mapulse",
            "/optfoo/mapulse",
        ];
        for p in yes {
            assert!(package_managed(Path::new(p)), "{p}");
        }
        for p in no {
            assert!(!package_managed(Path::new(p)), "{p}");
        }
    }
}
