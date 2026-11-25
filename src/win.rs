//! Thin Win32 helpers (window visibility, registry, elevation, single instance).

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HLOCAL, HWND, LocalFree,
};
use windows::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
};
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, PWSTR};

pub const WINDOW_TITLE: &str = "Mapulse";

#[inline]
fn hwnd(h: isize) -> HWND {
    HWND(h as *mut core::ffi::c_void)
}

pub fn is_visible(h: isize) -> bool {
    h != 0 && unsafe { IsWindowVisible(hwnd(h)).as_bool() }
}

pub fn is_minimized(h: isize) -> bool {
    h != 0 && unsafe { IsIconic(hwnd(h)).as_bool() }
}

/// Visible on screen = shown and not minimised.
pub fn is_shown(h: isize) -> bool {
    is_visible(h) && !is_minimized(h)
}

pub fn show(h: isize) {
    if h == 0 {
        return;
    }
    unsafe {
        let w = hwnd(h);
        if IsIconic(w).as_bool() {
            let _ = ShowWindow(w, SW_RESTORE);
        } else {
            let _ = ShowWindow(w, SW_SHOW);
        }
        let _ = SetForegroundWindow(w);
    }
}

pub fn hide(h: isize) {
    if h != 0 {
        unsafe {
            let _ = ShowWindow(hwnd(h), SW_HIDE);
        }
    }
}

pub fn toggle(h: isize) {
    if is_shown(h) { hide(h) } else { show(h) }
}

/// Returns false if another instance is already running (and activates it).
pub fn single_instance() -> bool {
    unsafe {
        let name = HSTRING::from("Local\\Mapulse.SingleInstance");
        match CreateMutexW(None, false, &name) {
            Ok(h) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = CloseHandle(h);
                    if let Ok(w) = FindWindowW(PCWSTR::null(), &HSTRING::from(WINDOW_TITLE)) {
                        show(w.0 as isize);
                    }
                    return false;
                }
                // The handle is intentionally never closed: it lives for the whole process.
                let _ = h;
                true
            }
            Err(_) => true,
        }
    }
}

pub fn is_elevated() -> bool {
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).is_err() {
            return false;
        }
        let mut e = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            tok,
            TokenElevation,
            Some(&mut e as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(tok);
        ok && e.TokenIsElevated != 0
    }
}

/// String SID of the current user ("S-1-5-21-...").
pub fn current_user_sid() -> Option<String> {
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    unsafe {
        let mut tok = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).ok()?;
        let mut buf = vec![0u64; 64];
        let mut len = 0u32;
        let r = GetTokenInformation(
            tok,
            TokenUser,
            Some(buf.as_mut_ptr() as *mut _),
            (buf.len() * 8) as u32,
            &mut len,
        );
        let _ = CloseHandle(tok);
        r.ok()?;
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s = PWSTR::null();
        ConvertSidToStringSidW(tu.User.Sid, &mut s).ok()?;
        let out = s.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(s.0 as *mut _)));
        out
    }
}

// ---------------------------------------------------------------- registry

pub fn reg_str(root: HKEY, sub: &str, name: &str) -> Option<String> {
    unsafe {
        let mut buf = [0u16; 512];
        let mut len = (buf.len() * 2) as u32;
        let r = RegGetValueW(
            root,
            &HSTRING::from(sub),
            &HSTRING::from(name),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut len),
        );
        if r.is_err() {
            return None;
        }
        let n = (len as usize / 2).saturating_sub(1).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..n]).trim().to_string())
    }
}

pub fn reg_u64(root: HKEY, sub: &str, name: &str) -> Option<u64> {
    unsafe {
        let mut v = 0u64;
        let mut len = 8u32;
        let r = RegGetValueW(
            root,
            &HSTRING::from(sub),
            &HSTRING::from(name),
            RRF_RT_QWORD | RRF_RT_DWORD,
            None,
            Some(&mut v as *mut _ as *mut _),
            Some(&mut len),
        );
        if r.is_err() {
            return None;
        }
        if len == 4 {
            v &= 0xffff_ffff;
        }
        Some(v)
    }
}

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

pub fn autostart_enabled() -> bool {
    reg_str(HKEY_CURRENT_USER, RUN_KEY, "Mapulse").is_some()
}

pub fn set_autostart(enable: bool) -> bool {
    unsafe {
        if enable {
            let Ok(exe) = std::env::current_exe() else {
                return false;
            };
            let cmd = format!("\"{}\" --tray", exe.display());
            let w: Vec<u16> = cmd.encode_utf16().chain(Some(0)).collect();
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(RUN_KEY),
                &HSTRING::from("Mapulse"),
                REG_SZ.0,
                Some(w.as_ptr() as *const _),
                (w.len() * 2) as u32,
            )
            .is_ok()
        } else {
            let _ = RegDeleteKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(RUN_KEY),
                &HSTRING::from("Mapulse"),
            );
            true
        }
    }
}

/// True when the taskbar uses the light theme (then we use the black logo).
pub fn taskbar_is_light() -> bool {
    reg_u64(
        HKEY_CURRENT_USER,
        "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
        "SystemUsesLightTheme",
    )
    .unwrap_or(0)
        != 0
}

pub struct LocalTime {
    pub hour: u16,
    pub minute: u16,
    pub day: u16,
    pub month: u16,
    pub year: u16,
    pub weekday: u16,
}

pub fn local_time() -> LocalTime {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    LocalTime {
        hour: t.wHour,
        minute: t.wMinute,
        day: t.wDay,
        month: t.wMonth,
        year: t.wYear,
        weekday: t.wDayOfWeek,
    }
}

/// Drop our pages from RAM (they come back on demand). Used when hidden.
pub fn trim_working_set() {
    unsafe {
        let _ = windows::Win32::System::ProcessStatus::K32EmptyWorkingSet(GetCurrentProcess());
    }
}

/// Private bytes of this process (for MAPULSE_PROFILE).
pub fn private_bytes() -> usize {
    use windows::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    unsafe {
        let mut c = PROCESS_MEMORY_COUNTERS_EX {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        let _ = K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
            c.cb,
        );
        c.PrivateUsage
    }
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
            "{} | private {:.1} MB",
            line.as_ref(),
            private_bytes() as f64 / 1048576.0
        );
    }
}

/// Windows 11 draws a 1 px accent border and rounds the corners of every
/// top-level window, even without a title bar. In borderless mode turn both
/// off so nothing but our own pixels is visible (no-op on Windows 10).
pub fn set_frameless(hwnd: isize, on: bool) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT, DWMWCP_DONOTROUND,
        DwmSetWindowAttribute,
    };
    const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;
    const DWMWA_COLOR_DEFAULT: u32 = 0xFFFF_FFFF;
    let h = HWND(hwnd as *mut _);
    let color: u32 = if on {
        DWMWA_COLOR_NONE
    } else {
        DWMWA_COLOR_DEFAULT
    };
    let corner = if on {
        DWMWCP_DONOTROUND
    } else {
        DWMWCP_DEFAULT
    };
    unsafe {
        let _ = DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR, &color as *const u32 as *const _, 4);
        let _ = DwmSetWindowAttribute(
            h,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            4,
        );
    }
}
