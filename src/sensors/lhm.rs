//! Driver-level sensors (CPU package/core temps, motherboard Super I/O temps,
//! fans and voltages, drive SMART temps, AMD/Intel GPU) via a small helper,
//! `mapulse-sensord.exe`, that hosts LibreHardwareMonitorLib.
//!
//! How it is reached, in order:
//! 1. the **Mapulse Sensor Service** (installed once by `--setup` with a single
//!    UAC prompt, together with the PawnIO driver). It is demand-start, runs as
//!    SYSTEM from %ProgramFiles%\Mapulse, interactive users may start it, and it
//!    stops itself ~15 s after Mapulse disconnects. Starting it needs no prompt.
//! 2. a child process, when Mapulse itself already runs elevated.
//! 3. otherwise the UI is told setup is needed (`Batch::setup_needed`).
//!
//! It is request/response over a named pipe: the helper does *nothing* until
//! Mapulse asks, so while Mapulse is hidden it sits blocked in ReadFile = 0% CPU.

use super::{Backend, Batch, Kind, Role, SourceState};
use crate::config::LhmMode;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Pipes::GetNamedPipeServerProcessId;
use windows::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_MANAGER_CONNECT,
    SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START,
    SERVICE_STATUS_PROCESS, SERVICE_STOPPED, StartServiceW,
};
use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::core::{HSTRING, PCWSTR, w};

/// Protocol version handshake with sensord (`Program.Proto` in
/// sensord/Program.cs, currently 3). Oldest service protocol this app still works with; only a lower version
/// triggers the (UAC) service update. Newer service builds that only add
/// optimisations keep PROTO_MIN so users aren't prompted for them.
pub const PROTO_MIN: u32 = 3;
const SERVICE_PIPE: &str = r"\\.\pipe\mapulse-sensord";

#[derive(PartialEq)]
enum St {
    Off(&'static str),
    NotStarted,
    Starting(Instant),
    Connected,
    NeedSetup(&'static str),
    Failed(String),
}

#[derive(PartialEq, Clone, Copy)]
enum Via {
    Service,
    Child,
}

pub struct Lhm {
    st: St,
    via: Via,
    child: Option<std::process::Child>,
    pipe: Option<BufReader<File>>,
    pipe_name: String,
    gpu: bool,
    elevated: bool,
    line: String,
    pawnio: Option<bool>,
    version: u32,
    last_error: String,
    count: usize,
}

pub fn helper_path() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    [
        dir.join("mapulse-sensord.exe"),
        dir.join("sensord").join("mapulse-sensord.exe"),
    ]
    .into_iter()
    .find(|p| p.exists())
}

// ------------------------------------------------------------------ service

/// State + PID of the sensor service, or None if it is not installed.
pub fn service_status() -> Option<(u32, u32)> {
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT).ok()?;
        let svc = OpenServiceW(scm, w!("MapulseSensord"), SERVICE_QUERY_STATUS);
        let _ = CloseServiceHandle(scm);
        let svc = svc.ok()?;
        let mut st = SERVICE_STATUS_PROCESS::default();
        let mut need = 0u32;
        let buf = std::slice::from_raw_parts_mut(
            &mut st as *mut _ as *mut u8,
            std::mem::size_of::<SERVICE_STATUS_PROCESS>(),
        );
        let ok = QueryServiceStatusEx(svc, SC_STATUS_PROCESS_INFO, Some(buf), &mut need).is_ok();
        let _ = CloseServiceHandle(svc);
        ok.then_some((st.dwCurrentState.0, st.dwProcessId))
    }
}

fn start_service() -> Result<(), String> {
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)
            .map_err(|e| e.message())?;
        let svc = OpenServiceW(scm, w!("MapulseSensord"), SERVICE_START);
        let _ = CloseServiceHandle(scm);
        let svc = svc.map_err(|e| e.message())?;
        let r = StartServiceW(svc, None);
        let _ = CloseServiceHandle(svc);
        match r {
            Ok(()) => Ok(()),
            Err(e) if e.code().0 as u32 == 0x8007_0420 => Ok(()), // already running
            Err(e) => Err(e.message()),
        }
    }
}

/// Run `mapulse-sensord.exe --setup` (or `--uninstall`) elevated and wait.
/// This is the one UAC prompt: it installs PawnIO if missing and registers the
/// sensor service. Blocking: call from a worker thread.
pub fn run_setup(uninstall: bool) -> Result<String, SetupError> {
    let exe = helper_path().ok_or_else(|| {
        SetupError::Failed("mapulse-sensord.exe is missing next to mapulse.exe".into())
    })?;
    let file = HSTRING::from(exe.as_os_str());
    let params = HSTRING::from(if uninstall { "--uninstall" } else { "--setup" });
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: 0,
        ..Default::default()
    };
    if let Err(e) = unsafe { ShellExecuteExW(&mut sei) } {
        return Err(if e.code().0 as u32 == 0x8007_04C7 {
            SetupError::Declined
        } else {
            SetupError::Failed(e.message())
        });
    }
    if sei.hProcess.is_invalid() {
        return Err(SetupError::Failed("setup did not start".into()));
    }
    let mut code = 0u32;
    unsafe {
        if WaitForSingleObject(sei.hProcess, INFINITE) == WAIT_OBJECT_0 {
            let _ = GetExitCodeProcess(sei.hProcess, &mut code);
        }
        let _ = CloseHandle(sei.hProcess);
    }
    let log = || {
        let p = std::env::var_os("ProgramFiles")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join(r"Mapulse\setup.log");
        std::fs::read_to_string(p)
            .ok()
            .and_then(|s| s.lines().last().map(|l| l.to_string()))
            .unwrap_or_default()
    };
    match code {
        0 if uninstall => Ok("Sensor service removed.".into()),
        0 => Ok("Sensor driver and service are ready.".into()),
        3010 => {
            Ok("Sensor driver installed. Windows asks for a restart before it can be used.".into())
        }
        5 => Err(SetupError::Failed(
            "setup needs administrator rights".into(),
        )),
        20 => Err(SetupError::Failed(format!(
            "couldn't download the PawnIO driver installer (offline?) {}",
            log()
        ))),
        21 => Err(SetupError::Failed(
            "PawnIO installer failed its integrity check; nothing was installed".into(),
        )),
        22 => Err(SetupError::Failed(format!(
            "PawnIO driver installer failed. {}",
            log()
        ))),
        c => Err(SetupError::Failed(format!(
            "setup failed (code {c}). {}",
            log()
        ))),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SetupError {
    Declined,
    Failed(String),
}

// ------------------------------------------------------------------ backend

impl Lhm {
    pub fn new(mode: LhmMode, using_hwinfo: bool, have_nvml: bool, elevated: bool) -> Self {
        let st = if using_hwinfo {
            St::Off("HWiNFO is providing these sensors")
        } else if mode == LhmMode::Off {
            St::Off("disabled in settings")
        } else {
            St::NotStarted
        };
        Self {
            st,
            via: Via::Service,
            child: None,
            pipe: None,
            pipe_name: SERVICE_PIPE.into(),
            gpu: !have_nvml,
            elevated,
            line: String::new(),
            pawnio: None,
            version: 0,
            last_error: String::new(),
            count: 0,
        }
    }

    fn launch(&mut self) -> Result<(), String> {
        if let Some((state, _)) = service_status() {
            self.via = Via::Service;
            self.pipe_name = SERVICE_PIPE.into();
            if state != SERVICE_RUNNING.0 {
                start_service()?;
            }
            return Ok(());
        }
        if !self.elevated {
            self.st = St::NeedSetup("sensor service not installed yet");
            return Ok(());
        }
        // already elevated (e.g. started as admin): no service needed
        let exe = helper_path().ok_or("mapulse-sensord.exe not found next to mapulse.exe")?;
        self.via = Via::Child;
        self.pipe_name = format!(r"\\.\pipe\mapulse-sensord-{}", std::process::id());
        let sid = crate::win::current_user_sid().unwrap_or_default();
        let name = self.pipe_name.trim_start_matches(r"\\.\pipe\").to_string();
        let pid = std::process::id().to_string();
        let mut args = vec![
            "--pipe",
            name.as_str(),
            "--parent",
            pid.as_str(),
            "--client-sid",
            sid.as_str(),
        ];
        if self.gpu {
            args.push("--gpu");
        }
        use std::os::windows::process::CommandExt;
        let c = std::process::Command::new(&exe)
            .args(args)
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .spawn()
            .map_err(|e| e.to_string())?;
        self.child = Some(c);
        Ok(())
    }

    fn connect(&mut self) -> bool {
        let Ok(f) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.pipe_name)
        else {
            return false;
        };
        if self.via == Via::Service {
            // make sure we talk to the real service, not some process squatting the name
            let mut server = 0u32;
            let h = HANDLE(f.as_raw_handle());
            let ok = unsafe { GetNamedPipeServerProcessId(h, &mut server) }.is_ok();
            let svc_pid = service_status().map(|s| s.1).unwrap_or(0);
            if !ok || server == 0 || server != svc_pid {
                return false;
            }
        }
        let mut r = BufReader::with_capacity(32 * 1024, f);
        if self.gpu && self.via == Via::Service {
            // ask the shared service to include GPUs (we have no NVML)
            let mut l = String::new();
            if r.get_mut().write_all(b"G\n").is_err() || r.read_line(&mut l).is_err() {
                return false;
            }
        }
        self.pipe = Some(r);
        true
    }

    fn request(&mut self, b: &mut Batch) -> std::io::Result<()> {
        let pipe = self.pipe.as_mut().unwrap();
        pipe.get_mut().write_all(b"U\n")?;
        self.count = 0;
        loop {
            self.line.clear();
            if pipe.read_line(&mut self.line)? == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            let l = self.line.trim_end_matches(['\r', '\n']);
            if l == "." {
                break;
            }
            let mut it = l.split('\t');
            let (Some(t), Some(id), Some(group), Some(name), Some(val)) =
                (it.next(), it.next(), it.next(), it.next(), it.next())
            else {
                continue;
            };
            if t == "#" {
                match id {
                    "pawnio" => self.pawnio = Some(group == "1"),
                    "error" => self.last_error = group.to_string(),
                    "version" => self.version = group.parse().unwrap_or(0),
                    _ => {}
                }
                continue;
            }
            let Ok(v) = val.parse::<f32>() else { continue };
            let kind = match t {
                "t" => Kind::Temperature,
                "f" => Kind::Fan,
                "l" => Kind::Load,
                "c" => Kind::Clock,
                "p" => Kind::Power,
                "v" => Kind::Voltage,
                "i" => Kind::Current,
                "d" => Kind::Data,
                "r" => Kind::Throughput,
                "x" => Kind::Control,
                _ => Kind::Other,
            };
            // native counters already cover CPU/RAM loads; skip LHM duplicates
            if kind == Kind::Load
                && (id.contains("cpu/") && id.contains("/load/")
                    || id.starts_with("/ram/")
                    || id.starts_with("/vram/"))
                || (kind == Kind::Data && (id.starts_with("/ram/") || id.starts_with("/vram/")))
            {
                continue;
            }
            // without the driver LHM reports 0 for MSR based values: hide them
            if v == 0.0 && matches!(kind, Kind::Power | Kind::Temperature | Kind::Voltage) {
                continue;
            }
            let full = format!("lhm{id}");
            if kind == Kind::Other {
                b.push_unit(&full, group, name, it.next().unwrap_or(""), v);
            } else {
                b.push(&full, group, name, kind, v);
            }
            self.count += 1;
            if let Some(r) = role_for(id, name, kind) {
                b.role_last(r);
            }
        }
        Ok(())
    }

    fn alive(&mut self) -> bool {
        match self.via {
            Via::Child => self
                .child
                .as_mut()
                .is_some_and(|c| matches!(c.try_wait(), Ok(None))),
            Via::Service => service_status().is_some_and(|s| s.0 != SERVICE_STOPPED.0),
        }
    }
}

fn role_for(id: &str, name: &str, kind: Kind) -> Option<Role> {
    let cpu = id.starts_with("/intelcpu/0/") || id.starts_with("/amdcpu/0/");
    let gpu = id.starts_with("/gpu-");
    let lpc = id.starts_with("/lpc/");
    match kind {
        Kind::Temperature
            if cpu
                && (name == "CPU Package"
                    || name == "Core (Tctl/Tdie)"
                    || name == "Core (Tctl)") =>
        {
            Some(Role::CpuTemp)
        }
        Kind::Power if cpu && name == "Package" || cpu && name == "CPU Package" => {
            Some(Role::CpuPower)
        }
        Kind::Temperature if gpu && name == "GPU Core" => Some(Role::GpuTemp),
        Kind::Temperature if gpu && name == "GPU Hot Spot" => Some(Role::GpuHotspot),
        Kind::Temperature if gpu && name == "GPU Memory Junction" => Some(Role::GpuMemTemp),
        Kind::Load if gpu && (name == "GPU Core" || name == "D3D 3D") => Some(Role::GpuLoad),
        Kind::Clock if gpu && name == "GPU Core" => Some(Role::GpuClock),
        Kind::Clock if gpu && name == "GPU Memory" => Some(Role::GpuMemClock),
        Kind::Power
            if gpu && (name == "GPU Package" || name == "GPU Core" || name == "GPU Power") =>
        {
            Some(Role::GpuPower)
        }
        Kind::Fan if gpu => Some(Role::GpuFanRpm),
        Kind::Data if gpu && (name == "GPU Memory Used" || name == "D3D Dedicated Memory Used") => {
            Some(Role::GpuVramUsed)
        }
        Kind::Data
            if gpu && (name == "GPU Memory Total" || name == "D3D Dedicated Memory Total") =>
        {
            Some(Role::GpuVramTotal)
        }
        Kind::Temperature
            if lpc && (name == "System" || name == "Motherboard" || name == "SYSTIN") =>
        {
            Some(Role::MbTemp)
        }
        Kind::Fan if lpc && name.contains("CPU") => Some(Role::CpuFan),
        // the board's measured Vcore comes first in the batch and wins over
        // the CPU's own (VID-like) reading
        Kind::Voltage if lpc && (name == "Vcore" || name == "CPU Core") => Some(Role::CpuVcore),
        Kind::Voltage
            if cpu
                && (name == "CPU Core"
                    || name == "Core (SVI2 TFN)"
                    || name == "Core (SVI3 TFN)"
                    || name == "Core #1 VID") =>
        {
            Some(Role::CpuVcore)
        }
        Kind::Voltage if gpu && name == "GPU Core" => Some(Role::GpuVoltage),
        Kind::Power if cpu && (name == "CPU Memory" || name == "DRAM") => Some(Role::DramPower),
        _ => None,
    }
}

impl Backend for Lhm {
    fn poll(&mut self, b: &mut Batch) {
        const NAME: &str = "Driver sensors";
        match &self.st {
            St::Off(why) => {
                b.status(NAME, SourceState::Off, *why);
                return;
            }
            St::Failed(e) => {
                b.status(NAME, SourceState::Unavailable, e.clone());
                return;
            }
            St::NeedSetup(why) => {
                b.setup_needed = Some(why);
                b.status(NAME, SourceState::Unavailable, *why);
                return;
            }
            St::NotStarted => match self.launch() {
                Ok(()) if self.st == St::NotStarted => self.st = St::Starting(Instant::now()),
                Ok(()) => return self.poll(b),
                Err(e) => {
                    self.st = St::Failed(e.clone());
                    b.status(NAME, SourceState::Unavailable, e);
                    return;
                }
            },
            _ => {}
        }
        if let St::Starting(t0) = self.st {
            if self.connect() {
                self.st = St::Connected;
            } else {
                let dead = t0.elapsed() > Duration::from_secs(3) && !self.alive();
                if dead || t0.elapsed() > Duration::from_secs(60) {
                    self.st = St::Failed("sensor helper did not start".into());
                } else {
                    b.status(NAME, SourceState::Waiting, "starting…");
                }
                return;
            }
        }
        if let Err(e) = self.request(b) {
            self.pipe = None;
            // the service stops itself when idle (e.g. after sleep): reconnect once
            self.st = if self.via == Via::Service {
                St::NotStarted
            } else {
                St::Failed(format!("helper disconnected: {e}"))
            };
            b.status(NAME, SourceState::Waiting, "reconnecting…");
            return;
        }
        let mut detail = format!(
            "{} readings via {}",
            self.count,
            if self.via == Via::Service {
                "Mapulse Sensor Service"
            } else {
                "helper"
            }
        );
        if self.pawnio == Some(false) {
            detail.push_str(" · PawnIO driver missing: no CPU/board temps");
            b.setup_needed = Some("PawnIO driver missing");
        } else if self.via == Via::Service && self.version < PROTO_MIN {
            detail.push_str(" · service is from an older Mapulse");
            b.setup_needed = Some("sensor service needs an update");
        }
        if !self.last_error.is_empty() {
            detail.push_str(" · ");
            detail.push_str(&self.last_error);
        }
        b.status(NAME, SourceState::Active, detail);
    }
}

impl Drop for Lhm {
    fn drop(&mut self) {
        // Closing the pipe is enough: the service stops itself when idle.
        if self.via == Via::Child
            && let Some(p) = self.pipe.as_mut()
        {
            let _ = p.get_mut().write_all(b"Q\n");
        }
        self.pipe = None;
        if let Some(mut c) = self.child.take() {
            for _ in 0..20 {
                if matches!(c.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
