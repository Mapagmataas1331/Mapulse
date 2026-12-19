//! Linux versions of the few platform helpers the shared code uses (it calls
//! them as `crate::win::*`, the Windows module of the same name).

#![allow(dead_code)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

pub const WINDOW_TITLE: &str = "Mapulse";

pub struct LocalTime {
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub day: u16,
    pub month: u16,
    pub year: u16,
    pub weekday: u16,
}

pub fn local_time() -> LocalTime {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        LocalTime {
            hour: tm.tm_hour as u16,
            minute: tm.tm_min as u16,
            second: tm.tm_sec as u16,
            day: tm.tm_mday as u16,
            month: (tm.tm_mon + 1) as u16,
            year: (tm.tm_year + 1900) as u16,
            weekday: tm.tm_wday as u16,
        }
    }
}

/// Hand freed heap pages back to the kernel (glibc keeps them otherwise).
pub fn trim_working_set() {
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::malloc_trim(0);
    }
}

pub fn is_elevated() -> bool {
    unsafe { libc::geteuid() == 0 }
}

/// Resident memory of this process in bytes (for MAPULSE_PROFILE).
pub fn private_bytes() -> usize {
    std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| s.split_whitespace().nth(1)?.parse::<usize>().ok())
        .map(|pages| pages * 4096)
        .unwrap_or(0)
}

/// Map a file read-only for the life of the process (system fonts): the
/// pages are shared with every other process using the font and the kernel
/// can drop them at will, unlike a private heap copy.
pub fn map_file(path: &str) -> Option<&'static [u8]> {
    use std::collections::HashMap;
    use std::os::fd::AsRawFd;
    use std::sync::Mutex;
    static MAPS: Mutex<Option<HashMap<String, (usize, usize)>>> = Mutex::new(None);
    let mut maps = MAPS.lock().ok()?;
    let maps = maps.get_or_insert_with(HashMap::new);
    if let Some(&(ptr, len)) = maps.get(path) {
        return Some(unsafe { std::slice::from_raw_parts(ptr as *const u8, len) });
    }
    let f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len() as usize;
    if len == 0 {
        return None;
    }
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ,
            libc::MAP_PRIVATE,
            f.as_raw_fd(),
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return None;
    }
    maps.insert(path.to_owned(), (ptr as usize, len));
    Some(unsafe { std::slice::from_raw_parts(ptr as *const u8, len) })
}

/// CPU time of the calling thread: (kernel, user) in microseconds.
pub fn thread_times_us() -> (u64, u64) {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_THREAD, &mut ru) };
    let us = |t: libc::timeval| t.tv_sec as u64 * 1_000_000 + t.tv_usec as u64;
    (us(ru.ru_stime), us(ru.ru_utime))
}

/// MAPULSE_PROFILE=<file>: append a line (timings, memory milestones).
pub fn prof(line: impl AsRef<str>) {
    use std::io::Write;
    static PATH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    if let Some(p) = PATH.get_or_init(|| std::env::var("MAPULSE_PROFILE").ok())
        && let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
    {
        let _ = writeln!(
            f,
            "{} | rss {:.1} MB",
            line.as_ref(),
            private_bytes() as f64 / 1048576.0
        );
    }
}

// ---- window visibility (hide to tray) -------------------------------------

static SHOWN: AtomicBool = AtomicBool::new(true);
static WAKE: Mutex<Option<Box<dyn Fn() + Send>>> = Mutex::new(None);

pub fn init_shown(on: bool) {
    SHOWN.store(on, Ordering::SeqCst);
}

pub fn set_wake(f: impl Fn() + Send + 'static) {
    *WAKE.lock().unwrap() = Some(Box::new(f));
}

fn ping() {
    if let Ok(g) = WAKE.lock()
        && let Some(f) = g.as_ref()
    {
        f();
    }
}

pub fn is_visible(_: isize) -> bool {
    SHOWN.load(Ordering::SeqCst)
}

pub fn is_minimized(_: isize) -> bool {
    false
}

pub fn is_shown(_: isize) -> bool {
    SHOWN.load(Ordering::SeqCst)
}

pub fn show(_: isize) {
    SHOWN.store(true, Ordering::SeqCst);
    ping();
}

pub fn hide(_: isize) {
    SHOWN.store(false, Ordering::SeqCst);
    ping();
}

pub fn toggle(h: isize) {
    if is_shown(h) {
        hide(h);
    } else {
        show(h);
    }
}

pub fn set_frameless(_: isize, _: bool) {}

pub fn set_click_through(_: isize, _: bool) {}

pub fn set_skip_taskbar(_: isize, _: bool) {}

pub fn set_hotkey(_: isize, spec: &str) -> bool {
    spec.trim().is_empty()
}

pub fn position_visible(_: f32, _: f32) -> bool {
    true
}

pub fn work_area(_pixels_per_point: f32) -> Option<[f32; 4]> {
    None
}

pub fn bring_to_front(_: isize) {}

pub fn open_dir(path: &std::path::Path) {
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

pub fn open_url(url: &str) {
    if (url.starts_with("https://") || url.starts_with("http://"))
        && !url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

fn autostart_path() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    std::path::PathBuf::from(home).join(".config/autostart/mapulse.desktop")
}

pub fn autostart_enabled() -> bool {
    autostart_path().is_file()
}

/// Launcher for the applications menu and, when the desktop shows icons, the desktop.
pub fn install_launcher() {
    let Ok(home) = std::env::var("HOME") else {
        return;
    };
    let home = std::path::PathBuf::from(home);
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "mapulse".into());
    let exec = if exe.chars().any(char::is_whitespace) {
        format!("\"{exe}\"")
    } else {
        exe
    };
    let icon_dir = home.join(".local/share/icons/hicolor/256x256/apps");
    let icon = icon_dir.join("mapulse.png");
    if std::fs::create_dir_all(&icon_dir).is_ok() {
        let _ = std::fs::write(&icon, include_bytes!("../../assets/mapulse-256.png"));
    }
    let text = format!(
        "[Desktop Entry]
Type=Application
Version=1.0
Name=Mapulse
GenericName=Hardware monitor
Comment=Hardware monitor
Exec={exec}
Icon={}
Terminal=false
Categories=System;Monitor;
StartupWMClass=mapulse
",
        icon.display()
    );
    let apps = home.join(".local/share/applications");
    if std::fs::create_dir_all(&apps).is_ok() {
        write_desktop(&apps.join("mapulse.desktop"), &text);
    }
    let desk = home.join("Desktop");
    if desk.is_dir() {
        write_desktop(&desk.join("Mapulse.desktop"), &text);
    }
}

fn write_desktop(path: &std::path::Path, text: &str) {
    if std::fs::write(path, text).is_ok() {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755));
    }
}

pub fn set_autostart(on: bool) {
    let p = autostart_path();
    if !on {
        let _ = std::fs::remove_file(&p);
        return;
    }
    let exe = std::env::current_exe()
        .map(|x| x.display().to_string())
        .unwrap_or_else(|_| "mapulse".into());
    let exec = if exe.chars().any(char::is_whitespace) {
        format!("\"{exe}\"")
    } else {
        exe
    };
    let text = format!(
        "[Desktop Entry]
Type=Application
Name=Mapulse
Comment=Hardware monitor
Exec={exec}
Terminal=false
X-GNOME-Autostart-enabled=true
"
    );
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(p, text);
}

/// Send a native desktop notification via org.freedesktop.Notifications.
/// Runs on a short-lived thread and degrades quietly if D-Bus or a notification
/// daemon is unavailable.
pub fn send_notification(_hwnd: isize, title: &str, body: &str, critical: bool, sound: bool) {
    let title = title.to_owned();
    let body = body.to_owned();
    let _ = std::thread::Builder::new()
        .name("mapulse-notify".into())
        .spawn(move || {
            use crate::linux::dbus::{Bus, Val};
            let Ok(mut bus) = Bus::session() else {
                return;
            };
            let mut hints = vec![(
                "urgency".to_owned(),
                Val::Variant(Box::new(Val::Byte(if critical { 2 } else { 1 }))),
            )];
            if sound {
                hints.push((
                    "sound-name".to_owned(),
                    Val::Variant(Box::new(Val::Str(
                        if critical {
                            "dialog-error"
                        } else {
                            "dialog-warning"
                        }
                        .to_owned(),
                    ))),
                ));
            } else {
                hints.push((
                    "suppress-sound".to_owned(),
                    Val::Variant(Box::new(Val::Bool(true))),
                ));
            }
            let _ = bus.call(
                "org.freedesktop.Notifications",
                "/org/freedesktop/Notifications",
                "org.freedesktop.Notifications",
                "Notify",
                &[
                    Val::Str("Mapulse".into()),
                    Val::U32(0),
                    Val::Str("mapulse".into()),
                    Val::Str(title),
                    Val::Str(body),
                    Val::Array {
                        elem: "s".into(),
                        items: Vec::new(),
                    },
                    Val::Dict(hints),
                    Val::I32(-1),
                ],
            );
        });
}

pub fn cleanup_notification(_hwnd: isize) {}
