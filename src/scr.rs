//! Windows screensaver: `mapulse.scr` is this same program. Windows starts
//! it with `/s` (show), `/p <hwnd>` (the small preview in Screen Saver
//! Settings) or `/c` (configure). Installing it per user only writes the
//! three standard values under HKCU\Control Panel\Desktop (no admin); the
//! values that were there before are kept under HKCU\Software\Mapulse and
//! put back on removal.

use std::path::PathBuf;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
    RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_SETSCREENSAVEACTIVE, SPIF_SENDCHANGE, SystemParametersInfoW,
};
use windows::core::{HSTRING, PCWSTR};

pub enum Arg {
    Show,
    Preview(isize),
    Config,
}

/// The screensaver arguments, if Windows started us as one. Accepts
/// `/s`, `/p 1234`, `/p:1234`, `/c`, `/c:1234`, any case, `-` or `/`.
pub fn parse() -> Option<Arg> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let first = args.first()?.to_ascii_lowercase();
    let first = first
        .strip_prefix('/')
        .or_else(|| first.strip_prefix('-'))?;
    let (flag, rest) = match first.split_once(':') {
        Some((f, r)) => (f.to_owned(), Some(r.to_owned())),
        None => (first.to_owned(), None),
    };
    match flag.as_str() {
        "s" => Some(Arg::Show),
        "c" => Some(Arg::Config),
        "p" | "l" => {
            let h = rest.or_else(|| args.get(1).cloned())?;
            h.trim().parse::<isize>().ok().map(Arg::Preview)
        }
        _ => None,
    }
}

const DESKTOP: &str = "Control Panel\\Desktop";
const BACKUP: &str = "Software\\Mapulse\\ScreenSaverBefore";
const KEYS: [&str; 3] = ["SCRNSAVE.EXE", "ScreenSaveActive", "ScreenSaveTimeOut"];

fn open(path: &str, write: bool) -> Option<HKEY> {
    let mut k = HKEY::default();
    let ok = unsafe {
        if write {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &HSTRING::from(path),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE,
                None,
                &mut k,
                None,
            )
            .is_ok()
        } else {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                &HSTRING::from(path),
                None,
                KEY_READ,
                &mut k,
            )
            .is_ok()
        }
    };
    ok.then_some(k)
}

fn get(k: HKEY, name: &str) -> Option<String> {
    let mut buf = [0u16; 512];
    let mut len = (buf.len() * 2) as u32;
    unsafe {
        RegQueryValueExW(
            k,
            &HSTRING::from(name),
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut len),
        )
        .ok()
        .ok()?;
    }
    let n = (len as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..n]);
    Some(s.trim_end_matches('\0').to_owned())
}

fn put(k: HKEY, name: &str, v: &str) {
    let w: Vec<u16> = v.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = unsafe { std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2) };
    unsafe {
        let _ = RegSetValueExW(k, &HSTRING::from(name), None, REG_SZ, Some(bytes));
    }
}

fn del(k: HKEY, name: &str) {
    unsafe {
        let _ = RegDeleteValueW(k, &HSTRING::from(name));
    }
}

fn close(k: HKEY) {
    unsafe {
        let _ = RegCloseKey(k);
    }
}

/// Where the installed screensaver lives: a copy of this program in the
/// config folder, so it keeps working wherever the app itself sits.
pub fn scr_path() -> PathBuf {
    crate::config::dir().join("mapulse.scr")
}

/// Is Windows set to run our screensaver?
pub fn installed() -> bool {
    let Some(k) = open(DESKTOP, false) else {
        return false;
    };
    let v = get(k, KEYS[0]);
    close(k);
    v.is_some_and(|v| std::path::Path::new(&v) == scr_path())
}

fn notify(active: bool) {
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_SETSCREENSAVEACTIVE,
            active as u32,
            None,
            SPIF_SENDCHANGE,
        );
    }
}

/// Copy the program to `mapulse.scr` (only when it changed).
fn refresh_copy() -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let dst = scr_path();
    if exe == dst {
        return Ok(());
    }
    let same = match (std::fs::metadata(&exe), std::fs::metadata(&dst)) {
        (Ok(a), Ok(b)) => a.len() == b.len() && a.modified().ok() <= b.modified().ok(),
        _ => false,
    };
    if !same {
        std::fs::create_dir_all(dst.parent().unwrap_or(&dst))?;
        std::fs::copy(&exe, &dst)?;
    }
    Ok(())
}

/// After an update the copy is stale: renew it at app start (one stat
/// call when nothing changed).
pub fn keep_fresh() {
    if installed() {
        let _ = refresh_copy();
    }
}

pub fn install(idle_s: u32) -> Result<(), String> {
    refresh_copy().map_err(|e| format!("copying mapulse.scr: {e}"))?;
    let d = open(DESKTOP, true).ok_or("cannot open Control Panel\\Desktop")?;
    // remember what was there, once (a second install keeps the first backup)
    if !installed()
        && let Some(b) = open(BACKUP, true)
    {
        for name in KEYS {
            match get(d, name) {
                Some(v) => put(b, name, &v),
                None => put(b, &format!("{name}.absent"), "1"),
            }
        }
        close(b);
    }
    put(d, KEYS[0], &scr_path().to_string_lossy());
    put(d, KEYS[1], "1");
    put(d, KEYS[2], &idle_s.clamp(60, 86_400).to_string());
    close(d);
    notify(true);
    Ok(())
}

pub fn remove() {
    let Some(d) = open(DESKTOP, true) else { return };
    match open(BACKUP, false) {
        Some(b) => {
            for name in KEYS {
                match get(b, name) {
                    Some(v) => put(d, name, &v),
                    None => del(d, name),
                }
            }
            close(b);
            unsafe {
                use windows::Win32::System::Registry::RegDeleteTreeW;
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(BACKUP));
            }
        }
        None => {
            del(d, KEYS[0]);
            put(d, KEYS[1], "0");
        }
    }
    let active = get(d, KEYS[1]).is_some_and(|v| v == "1");
    close(d);
    notify(active);
    let _ = std::fs::remove_file(scr_path());
}

// the settings page asks every frame: cache the answer, refresh on change
static STATE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub fn installed_cached() -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    match STATE.load(Relaxed) {
        0 => {
            let on = installed();
            STATE.store(if on { 2 } else { 1 }, Relaxed);
            on
        }
        s => s == 2,
    }
}

pub fn set(on: bool, idle_s: u32) {
    let r = if on {
        install(idle_s)
    } else {
        remove();
        Ok(())
    };
    *ERROR.lock().unwrap() = r.err();
    STATE.store(0, std::sync::atomic::Ordering::Relaxed);
}

pub fn last_error() -> Option<String> {
    ERROR.lock().unwrap().clone()
}

/// Windows' own Screen Saver Settings dialog (preview, wait, "on resume").
pub fn open_settings() {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("control.exe")
        .args(["desk.cpl,,@screensaver"])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn();
}
