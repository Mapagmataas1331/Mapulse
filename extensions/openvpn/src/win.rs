//! Windows side: OpenVPN Connect's command line, its log, the tunnel
//! adapter's counters, a file picker and the global hotkey.

use crate::{Conn, Profile, Status};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn app_exe() -> Option<PathBuf> {
    let pf = std::env::var_os("ProgramFiles").map(PathBuf::from)?;
    let p = pf.join("OpenVPN Connect").join("OpenVPNConnect.exe");
    p.is_file().then_some(p)
}

fn data_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("OpenVPN Connect"))
}

fn run(args: &[String]) -> Result<String, String> {
    let exe = app_exe().ok_or("OpenVPN Connect is not installed")?;
    let mut cmd = Command::new(exe);
    cmd.args(args).creation_flags(CREATE_NO_WINDOW);
    capture(cmd).map_err(|e| format!("OpenVPN Connect did not start: {e}"))
}

/// Run a command with its stdout going to a temp file instead of a pipe.
/// OpenVPN Connect is an Electron app: if it writes to a pipe whose reader
/// is gone (this extension was stopped mid-call), Node throws an uncaught
/// EPIPE and shows an error dialog. A file never breaks like that.
fn capture(mut cmd: Command) -> std::io::Result<String> {
    let path = capture_path();
    let file = std::fs::File::create(&path)?;
    let status = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::from(file))
        .stderr(Stdio::null())
        .status();
    let text = std::fs::read(&path);
    let _ = std::fs::remove_file(&path);
    status?;
    Ok(String::from_utf8_lossy(&text?).into_owned())
}

fn capture_dir() -> PathBuf {
    std::env::temp_dir().join("mapulse-ext-openvpn")
}

fn capture_path() -> PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = capture_dir();
    let _ = std::fs::create_dir_all(&dir);
    let n = N.fetch_add(1, Ordering::Relaxed);
    dir.join(format!("out-{}-{n}.txt", std::process::id()))
}

/// Remove capture files left behind by an earlier run that was stopped.
pub fn clean_stale_captures() {
    let Ok(rd) = std::fs::read_dir(capture_dir()) else {
        return;
    };
    let me = format!("out-{}-", std::process::id());
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with("out-") && !name.starts_with(&me) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Start a command that may keep running (it hands the request to the
/// running app); don't wait for it.
fn fire(args: &[String]) -> Result<(), String> {
    let exe = app_exe().ok_or("OpenVPN Connect is not installed")?;
    Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("OpenVPN Connect did not start: {e}"))
}

pub fn connect(id: &str) -> Result<(), String> {
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("Pick a profile first".into());
    }
    quietly(&["--minimize".into(), format!("--connect-shortcut={id}")])
}

pub fn disconnect(id: &str) -> Result<(), String> {
    if id.is_empty() {
        quietly(&["--minimize".into(), "--disconnect-shortcut".into()])
    } else {
        quietly(&["--minimize".into(), format!("--disconnect-shortcut={id}")])
    }
}

/// The shortcut commands always bring OpenVPN Connect's window up
/// (--minimize is ignored for them). If the window was not on screen
/// before, it is made fully transparent first and hidden again the moment
/// it shows (a WinEvent hook, with polling as a fallback), then made
/// opaque again while hidden. It stays reachable from OpenVPN Connect's
/// tray icon. A window the user already had open is left alone.
fn quietly(args: &[String]) -> Result<(), String> {
    let before = app_window();
    let was_shown = before.is_some_and(|h| unsafe { IsWindowVisible(h) } != 0);
    if was_shown {
        return fire(args);
    }
    let veil = before.map(Veil::put);
    fire(args)?;
    std::thread::spawn(move || watch_and_hide(veil));
    Ok(())
}

/// A hidden window made transparent, with what to put back.
/// The window handle is kept as a number so the watcher thread can own it.
struct Veil(usize, isize, Option<(u32, u8, u32)>);

impl Veil {
    fn put(h: HWND) -> Veil {
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            let layered = ex & WS_EX_LAYERED as isize != 0;
            let mut old = None;
            if layered {
                let (mut key, mut alpha, mut flags) = (0u32, 0u8, 0u32);
                if GetLayeredWindowAttributes(h, &mut key, &mut alpha, &mut flags) != 0 {
                    old = Some((key, alpha, flags));
                }
            } else {
                SetWindowLongPtrW(h, GWL_EXSTYLE, ex | WS_EX_LAYERED as isize);
            }
            SetLayeredWindowAttributes(h, 0, 0, LWA_ALPHA);
            Veil(h as usize, ex, old)
        }
    }

    fn lift(&self) {
        let h = self.0 as HWND;
        unsafe {
            if IsWindow(h) == 0 {
                return;
            }
            match self.2 {
                Some((key, alpha, flags)) => {
                    SetLayeredWindowAttributes(h, key, alpha, flags);
                }
                None if self.1 & WS_EX_LAYERED as isize != 0 => {
                    SetLayeredWindowAttributes(h, 0, 255, LWA_ALPHA);
                }
                None => {
                    let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
                    SetWindowLongPtrW(h, GWL_EXSTYLE, ex & !(WS_EX_LAYERED as isize));
                }
            }
        }
    }
}

static HIDDEN_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

fn hide_if_app(h: HWND) {
    if !h.is_null() && app_window() == Some(h) && unsafe { IsWindowVisible(h) } != 0 {
        unsafe { ShowWindow(h, SW_HIDE) };
        *HIDDEN_AT.lock().unwrap() = Some(std::time::Instant::now());
    }
}

unsafe extern "system" fn on_show(
    _hook: HWINEVENTHOOK,
    _event: u32,
    h: HWND,
    obj: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    if obj == OBJID_WINDOW {
        hide_if_app(h);
    }
}

fn watch_and_hide(veil: Option<Veil>) {
    use std::time::{Duration, Instant};
    *HIDDEN_AT.lock().unwrap() = None;
    let hook = unsafe {
        SetWinEventHook(
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_SHOW,
            std::ptr::null_mut(),
            Some(on_show),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    let start = Instant::now();
    // the app may take a few seconds to start, and may show the window
    // again right after connecting: keep watching a bit
    loop {
        let last = *HIDDEN_AT.lock().unwrap();
        if start.elapsed() > Duration::from_secs(15)
            || last.is_some_and(|t| t.elapsed() > Duration::from_millis(2500))
        {
            break;
        }
        unsafe {
            MsgWaitForMultipleObjects(0, std::ptr::null(), 0, 40, QS_ALLINPUT);
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if let Some(h) = app_window() {
            hide_if_app(h);
        }
    }
    if !hook.is_null() {
        unsafe { UnhookWinEvent(hook) };
    }
    if let Some(v) = veil {
        v.lift();
    }
}

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EVENT_OBJECT_SHOW, FindWindowW, GWL_EXSTYLE, GetLayeredWindowAttributes,
    GetWindowLongPtrW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, LWA_ALPHA, MSG,
    MsgWaitForMultipleObjects, OBJID_WINDOW, PM_REMOVE, PeekMessageW, QS_ALLINPUT, SW_HIDE,
    SetLayeredWindowAttributes, SetWindowLongPtrW, ShowWindow, TranslateMessage,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WS_EX_LAYERED,
};

/// OpenVPN Connect's main window (Electron), checked to belong to
/// OpenVPNConnect.exe so another app with the same title is never touched.
fn app_window() -> Option<windows_sys::Win32::Foundation::HWND> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    let class: Vec<u16> = "Chrome_WidgetWin_1\0".encode_utf16().collect();
    let title: Vec<u16> = "OpenVPN Connect\0".encode_utf16().collect();
    let h = unsafe { FindWindowW(class.as_ptr(), title.as_ptr()) };
    if h.is_null() {
        return None;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, &mut pid) };
    let p = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if p.is_null() {
        return None;
    }
    let mut buf = [0u16; 520];
    let mut len = buf.len() as u32;
    let ok =
        unsafe { QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) };
    unsafe { CloseHandle(p) };
    let exe = String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase();
    (ok != 0 && exe.ends_with("\\openvpnconnect.exe")).then_some(h)
}

pub fn import(path: &str) -> Result<(), String> {
    let text = run(&[format!("--import-profile={path}")])?;
    if text.contains("\"error\"") {
        let msg = json_str(&text, "error").unwrap_or_else(|| "Import failed".into());
        return Err(format!("Import failed: {msg}"));
    }
    Ok(())
}

pub fn open_app() {
    if let Some(exe) = app_exe() {
        // Never let the app inherit this extension's stdio pipes: they break
        // when Mapulse restarts and the app's own logging then hits EPIPE.
        let _ = Command::new(exe)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

/// Value of the first "key": "value" pair in a JSON-ish text.
fn json_str(text: &str, key: &str) -> Option<String> {
    let k = format!("\"{key}\"");
    let at = text.find(&k)? + k.len();
    let rest = text[at..].trim_start().strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut esc = false;
    for c in rest.chars() {
        match (esc, c) {
            (true, c) => {
                out.push(c);
                esc = false;
            }
            (false, '\\') => esc = true,
            (false, '"') => return Some(out),
            (false, c) => out.push(c),
        }
    }
    None
}

/// Profiles from the files OpenVPN Connect keeps (id, host, protocol); the
/// display names are only known to its command line.
pub fn quick_profiles() -> Vec<Profile> {
    let Some(dir) = data_dir().map(|d| d.join("profiles")) else {
        return Vec::new();
    };
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut v = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().is_none_or(|x| x != "ovpn") {
            continue;
        }
        let Some(id) = p.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        let text = std::fs::read_to_string(&p).unwrap_or_default();
        let host = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("remote "))
            .and_then(|r| r.split_whitespace().next())
            .unwrap_or("")
            .to_string();
        let proto = ovpn_proto(&text);
        v.push(Profile {
            name: format!("{host} {proto}"),
            id,
            host,
            proto,
        });
    }
    v
}

/// Profiles imported in OpenVPN Connect (--list-profiles prints JSON).
pub fn list_profiles() -> Vec<Profile> {
    let Ok(text) = run(&["--list-profiles".into()]) else {
        return Vec::new();
    };
    let dir = data_dir().map(|d| d.join("profiles"));
    let mut v = Vec::new();
    for obj in text.split('{').skip(1) {
        let obj = obj.split('}').next().unwrap_or("");
        let (Some(id), Some(name)) = (json_str(obj, "id"), json_str(obj, "name")) else {
            continue;
        };
        let host = json_str(obj, "host").unwrap_or_default();
        let proto = dir
            .as_ref()
            .and_then(|d| std::fs::read_to_string(d.join(format!("{id}.ovpn"))).ok())
            .map(|t| ovpn_proto(&t))
            .unwrap_or_else(|| "udp".into());
        v.push(Profile {
            id,
            name,
            host,
            proto,
        });
    }
    v
}

fn ovpn_proto(text: &str) -> String {
    for l in text.lines() {
        let l = l.trim();
        if let Some(p) = l.strip_prefix("proto ") {
            return if p.trim().to_ascii_lowercase().starts_with("tcp") {
                "tcp"
            } else {
                "udp"
            }
            .into();
        }
        // "remote host port tcp"
        if let Some(r) = l.strip_prefix("remote ")
            && let Some(p) = r.split_whitespace().nth(2)
        {
            return if p.to_ascii_lowercase().starts_with("tcp") {
                "tcp"
            } else {
                "udp"
            }
            .into();
        }
    }
    "udp".into()
}

// ------------------------------------------------------------------ status

struct LogCache {
    key: (u64, std::time::SystemTime),
    status: Status,
    /// local time (epoch-like seconds) when the connection came up
    up_at: Option<i64>,
}

static CACHE: std::sync::Mutex<Option<LogCache>> = std::sync::Mutex::new(None);

/// Connection state from the tail of OpenVPN Connect's log. The log is
/// only re-read when its size or time changes (a metadata call per second).
pub fn status() -> Status {
    let missing = Status {
        conn: Conn::Missing,
        host: String::new(),
        proto: String::new(),
        since_s: None,
        note: String::new(),
    };
    if app_exe().is_none() {
        return missing;
    }
    let Some(path) = data_dir().map(|d| d.join("log").join("ovpn.log")) else {
        return missing;
    };
    let mut idle = missing.clone();
    idle.conn = Conn::Disconnected;
    let Ok(meta) = std::fs::metadata(&path) else {
        return idle;
    };
    let key = (meta.len(), meta.modified().unwrap_or(std::time::UNIX_EPOCH));
    let mut c = CACHE.lock().unwrap();
    if c.as_ref().map(|c| c.key) != Some(key) {
        let (status, up_at) = parse_log(&read_tail(&path, 48 * 1024));
        *c = Some(LogCache { key, status, up_at });
    }
    let c = c.as_ref().unwrap();
    let mut s = c.status.clone();
    if let Some(t) = c.up_at {
        s.since_s = Some((local_now() - t).max(0) as u64);
    }
    s
}

fn read_tail(path: &std::path::Path, n: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(n)));
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

/// Last "EVENT: X" in the log decides the state.
pub fn parse_log(text: &str) -> (Status, Option<i64>) {
    let mut s = Status {
        conn: Conn::Disconnected,
        host: String::new(),
        proto: String::new(),
        since_s: None,
        note: String::new(),
    };
    let mut up_at = None;
    // the newest CONNECTED line names the server even after a disconnect
    if let Some(i) = text.rfind("EVENT: CONNECTED ") {
        let rest = &text[i + "EVENT: CONNECTED ".len()..];
        let line = rest.split(['\n', '\u{23ce}']).next().unwrap_or("");
        let hostport = line.split_whitespace().next().unwrap_or("");
        s.host = hostport
            .rsplit_once(':')
            .map(|(h, _)| h)
            .unwrap_or(hostport)
            .to_string();
        s.proto = if line.to_ascii_uppercase().contains("/TCP") {
            "tcp"
        } else {
            "udp"
        }
        .into();
        up_at = stamp_before(text, i);
    }
    let Some(i) = text.rfind("EVENT: ") else {
        return (s, None);
    };
    let ev: String = text[i + 7..]
        .chars()
        .take_while(|c| c.is_ascii_uppercase() || *c == '_')
        .collect();
    s.conn = match ev.as_str() {
        "CONNECTED" => Conn::Connected,
        "DISCONNECTED" | "CLOSE" => Conn::Disconnected,
        "PAUSE" => Conn::Paused,
        "AUTH_FAILED" | "CERT_VERIFY_FAIL" | "TLS_VERSION_MIN" | "CONNECTION_TIMEOUT"
        | "INACTIVE_TIMEOUT" | "DYNAMIC_CHALLENGE" | "PROXY_NEED_CREDS" | "CLIENT_HALT" => {
            s.note = format!("Last attempt: {}", ev.replace('_', " ").to_lowercase());
            Conn::Disconnected
        }
        _ => Conn::Connecting,
    };
    if s.conn != Conn::Connected {
        up_at = None;
    }
    (s, up_at)
}

/// "[Dec 15, 2026, 21:42:24]" just before byte offset i, as local seconds.
fn stamp_before(text: &str, i: usize) -> Option<i64> {
    let open = text[..i].rfind('[')?;
    let close = open + text[open..].find(']')?;
    parse_stamp(&text[open + 1..close])
}

pub fn parse_stamp(s: &str) -> Option<i64> {
    const M: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let parts: Vec<&str> = s.split([',', ' ']).filter(|p| !p.is_empty()).collect();
    let [mon, day, year, time] = parts.as_slice() else {
        return None;
    };
    let m = M.iter().position(|x| x == mon)? as u32 + 1;
    let d: u32 = day.parse().ok()?;
    let y: i64 = year.parse().ok()?;
    let mut t = time.split(':').map(|x| x.parse::<i64>().ok());
    let (h, mi, se) = (t.next()??, t.next()??, t.next()??);
    Some(days(y, m, d) * 86400 + h * 3600 + mi * 60 + se)
}

/// days since 1970-01-01 (civil calendar)
fn days(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn local_now() -> i64 {
    let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    days(t.wYear as i64, t.wMonth as u32, t.wDay as u32) * 86400
        + t.wHour as i64 * 3600
        + t.wMinute as i64 * 60
        + t.wSecond as i64
}

// ----------------------------------------------------------------- adapter

static ADAPTER: std::sync::Mutex<(u32, Option<std::time::Instant>)> =
    std::sync::Mutex::new((0, None));

/// (received, sent) bytes of OpenVPN Connect's tunnel adapter while it is
/// up. The adapter is looked up by description once, then read by index.
pub fn adapter_octets() -> Option<(u64, u64)> {
    use windows_sys::Win32::NetworkManagement::IpHelper::*;
    let mut a = ADAPTER.lock().unwrap();
    if a.0 != 0 {
        let mut row: MIB_IF_ROW2 = unsafe { std::mem::zeroed() };
        row.InterfaceIndex = a.0;
        if unsafe { GetIfEntry2(&mut row) } == 0 && row.OperStatus == 1 {
            return Some((row.InOctets, row.OutOctets));
        }
        a.0 = 0;
    }
    // rescan at most every 3 s while no tunnel is up
    if a.1.is_some_and(|t| t.elapsed().as_secs() < 3) {
        return None;
    }
    a.1 = Some(std::time::Instant::now());
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    if unsafe { GetIfTable2(&mut table) } != 0 || table.is_null() {
        return None;
    }
    let mut found = None;
    unsafe {
        let n = (*table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), n);
        for r in rows {
            let len = r
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(r.Description.len());
            let d = String::from_utf16_lossy(&r.Description[..len]).to_ascii_lowercase();
            let ours = d.contains("openvpn")
                && (d.contains("connect") || d.contains("data channel offload"));
            if ours && r.OperStatus == 1 {
                a.0 = r.InterfaceIndex;
                found = Some((r.InOctets, r.OutOctets));
                break;
            }
        }
        FreeMibTable(table as *const _);
    }
    found
}

// ------------------------------------------------------------- file picker

pub fn pick_ovpn() -> Option<String> {
    use windows_sys::Win32::UI::Controls::Dialogs::*;
    let filter: Vec<u16> = "OpenVPN profile (*.ovpn)\0*.ovpn\0All files\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "Import OpenVPN profile\0".encode_utf16().collect();
    let mut buf = vec![0u16; 1024];
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

// ------------------------------------------------------------------ hotkey

/// A global hotkey on its own thread; dropping it unregisters.
pub struct Hotkey {
    tid: u32,
}

impl Drop for Hotkey {
    fn drop(&mut self) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
        unsafe {
            PostThreadMessageW(self.tid, WM_QUIT, 0, 0);
        }
    }
}

fn parse_hotkey(spec: &str) -> Option<(u32, u32)> {
    let mut mods = 0u32;
    let mut vk = None;
    for part in spec.split('+').map(|p| p.trim().to_ascii_lowercase()) {
        match part.as_str() {
            "ctrl" | "control" => mods |= 0x2,
            "alt" => mods |= 0x1,
            "shift" => mods |= 0x4,
            "win" | "super" => mods |= 0x8,
            k if k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()) => {
                vk = Some(k.to_ascii_uppercase().as_bytes()[0] as u32)
            }
            k if k.starts_with('f')
                && k[1..].parse::<u32>().is_ok_and(|n| (1..=24).contains(&n)) =>
            {
                vk = Some(0x70 + k[1..].parse::<u32>().unwrap() - 1)
            }
            _ => return None,
        }
    }
    Some((mods, vk?))
}

impl Hotkey {
    pub fn register<M: Send + 'static>(
        spec: &str,
        tx: Sender<M>,
        make: fn() -> M,
    ) -> Result<Hotkey, String> {
        use windows_sys::Win32::System::Threading::GetCurrentThreadId;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::RegisterHotKey;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};
        let (mods, vk) =
            parse_hotkey(spec).ok_or_else(|| format!("Hotkey not understood: {spec}"))?;
        let (rtx, rrx) = std::sync::mpsc::channel::<Result<u32, String>>();
        let label = spec.to_string();
        std::thread::spawn(move || unsafe {
            if RegisterHotKey(std::ptr::null_mut(), 1, mods | 0x4000, vk) == 0 {
                let _ = rtx.send(Err(format!("{label} is taken by another app")));
                return;
            }
            let _ = rtx.send(Ok(GetCurrentThreadId()));
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_HOTKEY && tx.send(make()).is_err() {
                    break;
                }
            }
            // the hotkey belongs to this thread and goes away with it
        });
        let tid = rrx
            .recv()
            .map_err(|_| "Hotkey thread failed".to_string())??;
        Ok(Hotkey { tid })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_reads_stdout_and_cleans_up() {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "echo hello-capture"]);
        let out = capture(cmd).unwrap();
        assert!(out.contains("hello-capture"));
        let mine = format!("out-{}-", std::process::id());
        let left = std::fs::read_dir(capture_dir())
            .map(|r| {
                r.flatten()
                    .filter(|e| e.file_name().to_string_lossy().starts_with(&mine))
                    .count()
            })
            .unwrap_or(0);
        assert_eq!(left, 0);
    }

    #[test]
    fn capture_reports_missing_program() {
        let cmd = Command::new("definitely-not-a-real-program-xyz.exe");
        assert!(capture(cmd).is_err());
    }

    #[test]
    fn capture_paths_are_unique() {
        assert_ne!(capture_path(), capture_path());
    }

    #[test]
    fn log_states() {
        let t = "\u{23ce}[Dec 15, 2026, 21:42:23] EVENT: CONNECTING \u{23ce}[Dec 15, 2026, 21:42:24] Connected via TUN_WIN\n\u{23ce}[Dec 15, 2026, 21:42:24] EVENT: CONNECTED nl13.pvpn.pw:3544 (195.123.220.80) via /UDP on TUN_WIN/192.168.101.34 gw=[192.168.101.1] mtu=(default)\u{23ce}[Dec 15, 2026, 22:37:34] Tunnel Options:V4";
        let (s, up) = parse_log(t);
        assert!(s.conn == Conn::Connected);
        assert_eq!(s.host, "nl13.pvpn.pw");
        assert_eq!(s.proto, "udp");
        assert_eq!(up, parse_stamp("Dec 15, 2026, 21:42:24"));
        let t2 = format!("{t}\u{23ce}[Dec 16, 2026, 01:00:00] EVENT: DISCONNECTED ");
        let (s, up) = parse_log(&t2);
        assert!(s.conn == Conn::Disconnected && up.is_none());
        assert_eq!(s.host, "nl13.pvpn.pw");
    }

    #[test]
    fn stamps() {
        let a = parse_stamp("Dec 31, 2026, 23:59:59").unwrap();
        let b = parse_stamp("Jan 1, 2027, 00:00:01").unwrap();
        assert_eq!(b - a, 2);
        assert_eq!(days(1970, 1, 1), 0);
    }

    #[test]
    fn profiles_json() {
        let j = r#"[{"host": "nl13.pvpn.pw", "id": "1779446670216", "name": "nl13 udp"}]"#;
        assert_eq!(json_str(j, "name").as_deref(), Some("nl13 udp"));
        assert_eq!(parse_hotkey("Ctrl+Alt+V"), Some((3, 'V' as u32)));
        assert_eq!(parse_hotkey("Shift+F2"), Some((4, 0x71)));
        assert_eq!(parse_hotkey("Ctrl+Nope"), None);
    }
}
