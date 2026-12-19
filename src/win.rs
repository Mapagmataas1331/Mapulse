//! Thin Win32 helpers (window visibility, registry, elevation, single instance).

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use windows::Win32::Foundation::{
    COLORREF, CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HLOCAL, HWND, LPARAM,
    LRESULT, LocalFree, POINT, RECT, WPARAM,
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
const STARTUP_APPROVED: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";

pub fn autostart_enabled() -> bool {
    reg_str(HKEY_CURRENT_USER, RUN_KEY, "Mapulse").is_some()
}

/// Rewrite the Run key (current exe, no `--tray`) and mark it enabled in
/// Explorer's StartupApproved list. `--tray` hid the overlay on login and
/// ignored *Start hidden*; `start_hidden` in the config already covers that
/// without a flash. StartupApproved is how Windows 11 actually decides to
/// launch the entry — a quick exit (the old click-through close) marks it
/// disabled and autostart then silently does nothing.
pub fn set_autostart(enable: bool) -> bool {
    unsafe {
        if enable {
            let Ok(exe) = std::env::current_exe() else {
                return false;
            };
            let cmd = format!("\"{}\"", exe.display());
            let w: Vec<u16> = cmd.encode_utf16().chain(Some(0)).collect();
            let ok = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(RUN_KEY),
                &HSTRING::from("Mapulse"),
                REG_SZ.0,
                Some(w.as_ptr() as *const _),
                (w.len() * 2) as u32,
            )
            .is_ok();
            if ok {
                // 0x02 = enabled; 12-byte REG_BINARY, the rest is a FILETIME
                let data: [u8; 12] = [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
                let _ = RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    &HSTRING::from(STARTUP_APPROVED),
                    &HSTRING::from("Mapulse"),
                    REG_BINARY.0,
                    Some(data.as_ptr() as *const _),
                    data.len() as u32,
                );
            }
            ok
        } else {
            let _ = RegDeleteKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(RUN_KEY),
                &HSTRING::from("Mapulse"),
            );
            let _ = RegDeleteKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(STARTUP_APPROVED),
                &HSTRING::from("Mapulse"),
            );
            true
        }
    }
}

pub fn open_dir(path: &std::path::Path) {
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

pub fn open_url(url: &str) {
    if (url.starts_with("https://") || url.starts_with("http://"))
        && !url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        let _ = std::process::Command::new("explorer").arg(url).spawn();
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
    pub second: u16,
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
        second: t.wSecond,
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

/// Map a file read-only for the life of the process. Used for the system
/// fonts: mapped pages are shared with every other process using the font
/// and can be dropped by Windows at will, unlike a private heap copy
/// (~1.3 MB per window otherwise). Each path is mapped once and reused.
pub fn map_file(path: &str) -> Option<&'static [u8]> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_SHARE_READ, GetFileSizeEx,
        OPEN_EXISTING,
    };
    use windows::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY,
    };
    static MAPS: Mutex<Option<HashMap<String, (usize, usize)>>> = Mutex::new(None);
    let mut maps = MAPS.lock().ok()?;
    let maps = maps.get_or_insert_with(HashMap::new);
    if let Some(&(ptr, len)) = maps.get(path) {
        return Some(unsafe { std::slice::from_raw_parts(ptr as *const u8, len) });
    }
    unsafe {
        let f = CreateFileW(
            &HSTRING::from(path),
            FILE_GENERIC_READ.0,
            FILE_SHARE_READ,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .ok()?;
        let mut size = 0i64;
        let ok = GetFileSizeEx(f, &mut size).is_ok() && size > 0;
        let m = if ok {
            CreateFileMappingW(f, None, PAGE_READONLY, 0, 0, PCWSTR::null()).ok()
        } else {
            None
        };
        let _ = CloseHandle(f);
        let m = m?;
        let view = MapViewOfFile(m, FILE_MAP_READ, 0, 0, 0);
        let _ = CloseHandle(m); // the view keeps the mapping alive
        if view.Value.is_null() {
            return None;
        }
        let (ptr, len) = (view.Value as usize, size as usize);
        maps.insert(path.to_owned(), (ptr, len));
        Some(std::slice::from_raw_parts(ptr as *const u8, len))
    }
}

/// CPU time of the calling thread: (kernel, user) in microseconds.
pub fn thread_times_us() -> (u64, u64) {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
    let (mut a, mut b, mut k, mut u) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    unsafe {
        let _ = GetThreadTimes(GetCurrentThread(), &mut a, &mut b, &mut k, &mut u);
    }
    let f = |t: FILETIME| ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) / 10;
    (f(k), f(u))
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
pub fn set_frameless(h: isize, on: bool) {
    use windows::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT, DWMWCP_DONOTROUND,
        DwmSetWindowAttribute,
    };
    const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;
    const DWMWA_COLOR_DEFAULT: u32 = 0xFFFF_FFFF;
    let h = hwnd(h);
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
    enable_blur_behind(h);
}

/// Click-through. Windows skips a window during hit-testing for *other*
/// processes only when it has both `WS_EX_LAYERED` and `WS_EX_TRANSPARENT`.
/// `WM_NCHITTEST` → `HTTRANSPARENT` alone only forwards to windows of the
/// same thread, and `WS_EX_TRANSPARENT` alone only changes paint order, so
/// before this clicks stopped at the overlay instead of reaching the
/// desktop or the apps below. `SetLayeredWindowAttributes(255, LWA_ALPHA)`
/// keeps the normal redirection surface, so DWM still uses the DIB's
/// per-pixel alpha (blur-behind is set again after the style change).
///
/// While click-through is on, a low-rate timer (see `pass_tick`) makes the
/// window hit-testable again only while the cursor is over an interactive
/// region (see `crate::interact`) or Ctrl+Alt is held over the window.
pub fn set_click_through(h: isize, on: bool) {
    let was = CLICK_THROUGH.swap(on, Ordering::Relaxed);
    if h == 0 {
        return;
    }
    let h = hwnd(h);
    install_overlay_proc(h);
    if !on {
        INTERACTIVE.store(false, Ordering::Relaxed);
        HOLD_ALL.store(false, Ordering::Relaxed);
    }
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        let mut new = ex;
        if on {
            new |= WS_EX_LAYERED.0;
            if INTERACTIVE.load(Ordering::Relaxed) {
                new &= !WS_EX_TRANSPARENT.0;
            } else {
                new |= WS_EX_TRANSPARENT.0;
            }
        } else {
            new &= !(WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0);
        }
        if on && IsWindowVisible(h).as_bool() && !TIMER_ON.load(Ordering::Relaxed) {
            arm_timer(h, PASS_SLOW_MS);
        }
        if !on && was {
            let _ = KillTimer(Some(h), PASS_TIMER);
            TIMER_ON.store(false, Ordering::Relaxed);
        }
        if new == ex {
            return;
        }
        SetWindowLongPtrW(h, GWL_EXSTYLE, new as isize);
        if new & WS_EX_LAYERED.0 != 0 && ex & WS_EX_LAYERED.0 == 0 {
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
        }
        frame_changed(h);
    }
    enable_blur_behind(h);
}

/// Interactive regions in client pixels (physical), set once per frame by
/// `crate::interact::end_frame`. Read on the UI thread only (hit-test and
/// timer), so the mutex is never contended.
static REGIONS: std::sync::Mutex<Vec<[i32; 4]>> = std::sync::Mutex::new(Vec::new());
/// Cursor over a region (or Ctrl+Alt held): `WS_EX_TRANSPARENT` is off.
static INTERACTIVE: AtomicBool = AtomicBool::new(false);
/// Ctrl+Alt held over the window: the whole window takes input.
static HOLD_ALL: AtomicBool = AtomicBool::new(false);
static TIMER_ON: AtomicBool = AtomicBool::new(false);
static TIMER_MS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
const PASS_TIMER: usize = 0x4D51;
/// Cursor inside the window: 15 Hz; elsewhere 5 Hz. A tick is a
/// GetCursorPos and a GetWindowRect; no frame is drawn.
const PASS_FAST_MS: u32 = 66;
const PASS_SLOW_MS: u32 = 200;

pub fn set_interactive_regions(rects: &[[i32; 4]]) {
    let mut r = REGIONS.lock().unwrap();
    if r.as_slice() != rects {
        r.clear();
        r.extend_from_slice(rects);
    }
}

fn arm_timer(h: HWND, ms: u32) {
    unsafe { SetTimer(Some(h), PASS_TIMER, ms, None) };
    TIMER_ON.store(true, Ordering::Relaxed);
    TIMER_MS.store(ms, Ordering::Relaxed);
}

fn in_region(h: HWND, screen: POINT) -> bool {
    let mut p = screen;
    if !unsafe { windows::Win32::Graphics::Gdi::ScreenToClient(h, &mut p) }.as_bool() {
        return false;
    }
    REGIONS
        .lock()
        .unwrap()
        .iter()
        .any(|r| p.x >= r[0] && p.y >= r[1] && p.x < r[2] && p.y < r[3])
}

fn hold_keys() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_MENU};
    unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) < 0 && GetAsyncKeyState(VK_MENU.0 as i32) < 0 }
}

/// Toggle only `WS_EX_TRANSPARENT` (no frame change, no repaint).
fn set_interactive(h: HWND, on: bool) {
    if INTERACTIVE.swap(on, Ordering::Relaxed) == on {
        return;
    }
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        let new = if on {
            ex & !WS_EX_TRANSPARENT.0
        } else {
            ex | WS_EX_TRANSPARENT.0
        };
        if new != ex {
            SetWindowLongPtrW(h, GWL_EXSTYLE, new as isize);
        }
    }
}

/// Timer tick while click-through is on: cursor position and window rect,
/// plus the key state and regions only when the cursor is over the window.
fn pass_tick(h: HWND) {
    unsafe {
        if !CLICK_THROUGH.load(Ordering::Relaxed) || !IsWindowVisible(h).as_bool() {
            let _ = KillTimer(Some(h), PASS_TIMER);
            TIMER_ON.store(false, Ordering::Relaxed);
            HOLD_ALL.store(false, Ordering::Relaxed);
            set_interactive(h, false);
            return;
        }
        let mut p = POINT::default();
        let mut r = RECT::default();
        if GetCursorPos(&mut p).is_err() || GetWindowRect(h, &mut r).is_err() {
            return;
        }
        let inside = p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
        let hold = inside && hold_keys();
        HOLD_ALL.store(hold, Ordering::Relaxed);
        set_interactive(h, hold || (inside && in_region(h, p)));
        let ms = if inside { PASS_FAST_MS } else { PASS_SLOW_MS };
        if TIMER_MS.load(Ordering::Relaxed) != ms {
            arm_timer(h, ms);
        }
    }
}

/// Hide or show the monitor window on the taskbar and in Alt-Tab.
/// `true` = tray only. Applies immediately (no restart).
pub fn set_skip_taskbar(h: isize, skip: bool) {
    if h == 0 {
        return;
    }
    let h = hwnd(h);
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        let mut new = ex;
        if skip {
            new |= WS_EX_TOOLWINDOW.0;
            new &= !WS_EX_APPWINDOW.0;
        } else {
            new &= !WS_EX_TOOLWINDOW.0;
            new |= WS_EX_APPWINDOW.0;
        }
        if new == ex {
            return;
        }
        SetWindowLongPtrW(h, GWL_EXSTYLE, new as isize);
        frame_changed(h);
    }
    taskbar_tab(h, !skip);
}

fn frame_changed(h: HWND) {
    unsafe {
        let _ = SetWindowPos(
            h,
            None,
            0,
            0,
            0,
            0,
            SWP_NOZORDER | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

fn taskbar_tab(h: HWND, show: bool) {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Shell::{ITaskbarList, TaskbarList};
    let Ok(list) =
        (unsafe { CoCreateInstance::<_, ITaskbarList>(&TaskbarList, None, CLSCTX_INPROC_SERVER) })
    else {
        return;
    };
    let _ = unsafe { list.HrInit() };
    if show {
        let _ = unsafe { list.AddTab(h) };
    } else {
        let _ = unsafe { list.DeleteTab(h) };
    }
}

static CLICK_THROUGH: AtomicBool = AtomicBool::new(false);
static ORIG_PROC: AtomicIsize = AtomicIsize::new(0);

fn install_overlay_proc(h: HWND) {
    if ORIG_PROC.load(Ordering::Relaxed) != 0 {
        return;
    }
    unsafe {
        let prev = SetWindowLongPtrW(h, GWLP_WNDPROC, overlay_proc as *const () as isize);
        ORIG_PROC.store(prev, Ordering::Relaxed);
    }
}

unsafe extern "system" fn overlay_proc(
    h: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_TIMER && wparam.0 == PASS_TIMER {
        pass_tick(h);
        return LRESULT(0);
    }
    if msg == WM_NCHITTEST
        && CLICK_THROUGH.load(Ordering::Relaxed)
        && !HOLD_ALL.load(Ordering::Relaxed)
    {
        let p = POINT {
            x: (lparam.0 & 0xFFFF) as i16 as i32,
            y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
        };
        if !in_region(h, p) {
            // left the region between timer ticks: pass through right away
            set_interactive(h, false);
            return LRESULT(HTTRANSPARENT as isize);
        }
        return LRESULT(HTCLIENT as isize);
    }
    let orig = ORIG_PROC.load(Ordering::Relaxed);
    if orig == 0 {
        return unsafe { DefWindowProcW(h, msg, wparam, lparam) };
    }
    let f: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
        unsafe { std::mem::transmute(orig) };
    unsafe { CallWindowProcW(Some(f), h, msg, wparam, lparam) }
}

/// Empty blur region: DWM takes the DIB's alpha instead of glass. Same call
/// winit makes for `with_transparent(true)`; style changes drop it.
fn enable_blur_behind(h: HWND) {
    use windows::Win32::Graphics::Dwm::{
        DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND, DwmEnableBlurBehindWindow,
    };
    use windows::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject};
    unsafe {
        let region = CreateRectRgn(0, 0, -1, -1);
        let bb = DWM_BLURBEHIND {
            dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
            fEnable: true.into(),
            hRgnBlur: region,
            fTransitionOnMaximized: false.into(),
        };
        let _ = DwmEnableBlurBehindWindow(h, &bb);
        let _ = DeleteObject(region.into());
    }
}

// ------------------------------------------------------------ global hotkey

const HOTKEY_ID: i32 = 0x4D50; // "MP"

/// Parse "Ctrl+Alt+M" style specs: modifiers Ctrl/Alt/Shift/Win plus one key
/// (A–Z, 0–9, F1–F24, Space).
pub fn parse_hotkey(spec: &str) -> Option<(u32, u32)> {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    let mut mods = MOD_NOREPEAT.0;
    let mut key = None;
    for part in spec.split('+').map(|p| p.trim().to_ascii_uppercase()) {
        match part.as_str() {
            "CTRL" | "CONTROL" => mods |= MOD_CONTROL.0,
            "ALT" => mods |= MOD_ALT.0,
            "SHIFT" => mods |= MOD_SHIFT.0,
            "WIN" | "SUPER" => mods |= MOD_WIN.0,
            "SPACE" => key = Some(VK_SPACE.0 as u32),
            p if p.len() == 1 && p.chars().all(|c| c.is_ascii_alphanumeric()) => {
                key = Some(p.as_bytes()[0] as u32)
            }
            p if p.starts_with('F') => {
                let n: u32 = p[1..].parse().ok()?;
                if !(1..=24).contains(&n) {
                    return None;
                }
                key = Some(VK_F1.0 as u32 + n - 1);
            }
            _ => return None,
        }
    }
    // a bare letter would swallow normal typing system-wide
    if mods == MOD_NOREPEAT.0 && !matches!(key, Some(k) if k >= VK_F1.0 as u32) {
        return None;
    }
    key.map(|k| (mods, k))
}

/// (Re-)register the global show/hide hotkey on our window. Empty spec just
/// unregisters. Returns false if the spec is invalid or another app owns it.
pub fn set_hotkey(h: isize, spec: &str) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    if h == 0 {
        return false;
    }
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd(h)), HOTKEY_ID);
        if spec.trim().is_empty() {
            return true;
        }
        let Some((mods, vk)) = parse_hotkey(spec) else {
            return false;
        };
        RegisterHotKey(Some(hwnd(h)), HOTKEY_ID, HOT_KEY_MODIFIERS(mods), vk).is_ok()
    }
}

/// Message-loop hook: handles WM_HOTKEY (posted to our window's queue).
pub fn is_hotkey_msg(msg: *const core::ffi::c_void) -> Option<isize> {
    let m = unsafe { &*(msg as *const MSG) };
    (m.message == WM_HOTKEY && m.wParam.0 as i32 == HOTKEY_ID).then_some(m.hwnd.0 as isize)
}

// ------------------------------------------------------------ multi-monitor

/// Whether a saved window position (logical px, top-left) is still on some
/// monitor, e.g. after a second screen was unplugged.
pub fn position_visible(x: f32, y: f32) -> bool {
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromPoint};
    let k = unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() } as f32 / 96.0;
    // a grab point inside the window's top area must be on screen
    let p = POINT {
        x: ((x + 60.0) * k) as i32,
        y: ((y + 12.0) * k) as i32,
    };
    unsafe { !MonitorFromPoint(p, MONITOR_DEFAULTTONULL).is_invalid() }
}

/// Primary monitor work area (excluding taskbar) in logical pixels:
/// `[x, y, width, height]`.
pub fn work_area(pixels_per_point: f32) -> Option<[f32; 4]> {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
    };
    let scale = if pixels_per_point > 0.25 {
        pixels_per_point
    } else {
        (unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() }) as f32 / 96.0
    }
    .max(0.5);
    unsafe {
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        if mon.is_invalid() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut info).as_bool() {
            return None;
        }
        let r = info.rcWork;
        let w = (r.right - r.left) as f32 / scale;
        let h = (r.bottom - r.top) as f32 / scale;
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        Some([r.left as f32 / scale, r.top as f32 / scale, w, h])
    }
}

/// Dark title bar for a normal decorated window (Windows 10 20H1+ / 11).
pub fn set_dark_titlebar(hwnd: isize) {
    use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    let on: i32 = 1;
    unsafe {
        let _ = DwmSetWindowAttribute(
            self::hwnd(hwnd),
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &on as *const i32 as *const _,
            4,
        );
    }
}

/// Restore (if minimized), show and focus a window.
pub fn bring_to_front(h: isize) {
    show(h);
}

// ------------------------------------------------------------ notifications

const NOTIFY_UID: u32 = 0x4D50_4E54;
static NOTIFY_GEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static NOTIFY_ACTIVE: AtomicBool = AtomicBool::new(false);

fn write_wide_trunc(dst: &mut [u16], s: &str) {
    let mut i = 0;
    let max = dst.len().saturating_sub(1);
    for u in s.encode_utf16() {
        if i >= max {
            break;
        }
        dst[i] = u;
        i += 1;
    }
    if i < dst.len() {
        dst[i] = 0;
    }
}

/// Show a native Windows toast/balloon notification via Shell_NotifyIconW and
/// optionally play a system alert sound.
pub fn send_notification(h: isize, title: &str, body: &str, critical: bool, sound: bool) {
    use windows::Win32::System::Diagnostics::Debug::MessageBeep;
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_INFO, NIF_TIP, NIIF_ERROR, NIIF_NOSOUND, NIIF_WARNING, NIM_ADD, NIM_MODIFY,
        NOTIFY_ICON_INFOTIP_FLAGS, NOTIFYICONDATAW, Shell_NotifyIconW,
    };

    if sound {
        unsafe {
            let _ = MessageBeep(if critical {
                MB_ICONHAND
            } else {
                MB_ICONEXCLAMATION
            });
        }
    }
    if h == 0 {
        return;
    }
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self::hwnd(h);
        nid.uID = NOTIFY_UID;
        nid.uFlags = NIF_INFO | NIF_TIP | NIF_ICON;
        nid.hIcon = LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
        nid.dwInfoFlags = if critical { NIIF_ERROR } else { NIIF_WARNING };
        if !sound {
            nid.dwInfoFlags |= NIIF_NOSOUND;
        } else {
            // We already played MessageBeep above; suppress Shell's duplicate chime
            nid.dwInfoFlags |= NOTIFY_ICON_INFOTIP_FLAGS(NIIF_NOSOUND.0);
        }
        write_wide_trunc(&mut nid.szTip, "Mapulse");
        write_wide_trunc(&mut nid.szInfoTitle, title);
        write_wide_trunc(&mut nid.szInfo, body);

        let existed = NOTIFY_ACTIVE.swap(true, Ordering::SeqCst);
        let ok = if existed {
            Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool()
                || Shell_NotifyIconW(NIM_ADD, &nid).as_bool()
        } else {
            Shell_NotifyIconW(NIM_ADD, &nid).as_bool()
        };
        if ok {
            let token = NOTIFY_GEN.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
            let _ = std::thread::Builder::new()
                .name("mapulse-notify-gc".into())
                .spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(15));
                    if NOTIFY_GEN.load(Ordering::SeqCst) == token {
                        cleanup_notification(h);
                    }
                });
        }
    }
}

pub fn cleanup_notification(h: isize) {
    use windows::Win32::UI::Shell::{NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW};
    if h == 0 || !NOTIFY_ACTIVE.swap(false, Ordering::SeqCst) {
        return;
    }
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self::hwnd(h);
        nid.uID = NOTIFY_UID;
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}
