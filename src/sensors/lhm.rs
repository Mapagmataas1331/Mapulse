//! Driver-level sensors (CPU package/core temps, motherboard Super I/O temps,
//! fans and voltages, drive SMART temps, AMD/Intel GPU) via a small helper
//! process, `mapulse-sensord.exe`, that hosts LibreHardwareMonitorLib.
//!
//! Why a helper process?
//! * reading MSRs / Super I/O needs admin + a kernel driver (PawnIO). Keeping
//!   that in a separate process lets the UI run un-elevated; only the helper
//!   is elevated (one UAC prompt) and it can't take the UI down with it.
//! * it is request/response over a named pipe: the helper does *nothing*
//!   until Mapulse asks for a reading, so when the window is hidden the helper
//!   is blocked in ReadFile = 0% CPU.
//! * it exits on its own when Mapulse exits (watches the parent PID).

use super::{Backend, Batch, Kind, Role, SourceState};
use crate::config::LhmMode;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{GetExitCodeProcess, TerminateProcess};
use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::core::{HSTRING, w};

enum Proc {
    Child(std::process::Child),
    Shell(HANDLE),
}

impl Proc {
    fn alive(&mut self) -> bool {
        match self {
            Proc::Child(c) => matches!(c.try_wait(), Ok(None)),
            Proc::Shell(h) => {
                let mut code = 0u32;
                unsafe { GetExitCodeProcess(*h, &mut code) }.is_ok() && code == 259
            }
        }
    }
    fn kill(&mut self) {
        match self {
            Proc::Child(c) => {
                let _ = c.kill();
                let _ = c.wait();
            }
            Proc::Shell(h) => unsafe {
                let _ = TerminateProcess(*h, 0);
                let _ = CloseHandle(*h);
            },
        }
    }
}

#[derive(PartialEq)]
enum St {
    Off(&'static str),
    NotStarted,
    Starting(Instant),
    Connected,
    Failed(String),
}

pub struct Lhm {
    st: St,
    proc_: Option<Proc>,
    pipe: Option<BufReader<File>>,
    pipe_name: String,
    gpu: bool,
    elevated: bool,
    line: String,
    pawnio: Option<bool>,
    last_error: String,
    count: usize,
}

unsafe impl Send for Lhm {}

pub fn helper_path() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    [dir.join("mapulse-sensord.exe"), dir.join("sensord").join("mapulse-sensord.exe")]
        .into_iter()
        .find(|p| p.exists())
}

impl Lhm {
    pub fn new(mode: LhmMode, using_hwinfo: bool, have_nvml: bool, elevated: bool) -> Self {
        let st = if using_hwinfo {
            St::Off("HWiNFO is providing these sensors")
        } else {
            match mode {
                LhmMode::Off => St::Off("disabled in settings"),
                LhmMode::Auto if !elevated => St::Off("needs admin: enable 'Admin sensors' in Settings"),
                _ => St::NotStarted,
            }
        };
        Self {
            st,
            proc_: None,
            pipe: None,
            pipe_name: format!("mapulse-sensord-{}", std::process::id()),
            gpu: !have_nvml,
            elevated,
            line: String::new(),
            pawnio: None,
            last_error: String::new(),
            count: 0,
        }
    }

    fn launch(&mut self) -> Result<(), String> {
        let exe = helper_path().ok_or("mapulse-sensord.exe not found next to mapulse.exe")?;
        let sid = crate::win::current_user_sid().unwrap_or_default();
        let mut args = format!("--pipe {} --parent {} --client-sid {}", self.pipe_name, std::process::id(), sid);
        if self.gpu {
            args.push_str(" --gpu");
        }
        // MAPULSE_HELPER_NO_ELEVATE=1: start un-elevated (debugging; LHM then sees no driver data)
        let no_elevate = std::env::var_os("MAPULSE_HELPER_NO_ELEVATE").is_some();
        if self.elevated || no_elevate {
            use std::os::windows::process::CommandExt;
            let c = std::process::Command::new(&exe)
                .args(args.split(' '))
                .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
                .spawn()
                .map_err(|e| e.to_string())?;
            self.proc_ = Some(Proc::Child(c));
        } else {
            let file = HSTRING::from(exe.as_os_str());
            let params = HSTRING::from(args.as_str());
            let mut sei = SHELLEXECUTEINFOW {
                cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
                lpVerb: w!("runas"),
                lpFile: windows::core::PCWSTR(file.as_ptr()),
                lpParameters: windows::core::PCWSTR(params.as_ptr()),
                nShow: 0, // SW_HIDE
                ..Default::default()
            };
            unsafe { ShellExecuteExW(&mut sei) }.map_err(|e| {
                if e.code().0 as u32 == 0x800704C7 {
                    "admin prompt was declined".to_string()
                } else {
                    e.message()
                }
            })?;
            if sei.hProcess.is_invalid() {
                return Err("helper did not start".into());
            }
            self.proc_ = Some(Proc::Shell(sei.hProcess));
        }
        Ok(())
    }

    fn connect(&mut self) -> bool {
        let path = format!(r"\\.\pipe\{}", self.pipe_name);
        match std::fs::OpenOptions::new().read(true).write(true).open(path) {
            Ok(f) => {
                self.pipe = Some(BufReader::with_capacity(32 * 1024, f));
                true
            }
            Err(_) => false,
        }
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
            let (Some(t), Some(id), Some(group), Some(name), Some(val)) = (it.next(), it.next(), it.next(), it.next(), it.next()) else {
                continue;
            };
            if t == "#" {
                match id {
                    "pawnio" => self.pawnio = Some(group == "1"),
                    "error" => self.last_error = group.to_string(),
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
            if kind == Kind::Load && (id.contains("cpu/") && id.contains("/load/") || id.starts_with("/ram/") || id.starts_with("/vram/"))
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
}

fn role_for(id: &str, name: &str, kind: Kind) -> Option<Role> {
    let cpu = id.starts_with("/intelcpu/0/") || id.starts_with("/amdcpu/0/");
    let gpu = id.starts_with("/gpu-");
    let lpc = id.starts_with("/lpc/");
    match kind {
        Kind::Temperature if cpu && (name == "CPU Package" || name == "Core (Tctl/Tdie)" || name == "Core (Tctl)") => Some(Role::CpuTemp),
        Kind::Power if cpu && name == "Package" || cpu && name == "CPU Package" => Some(Role::CpuPower),
        Kind::Temperature if gpu && name == "GPU Core" => Some(Role::GpuTemp),
        Kind::Temperature if gpu && name == "GPU Hot Spot" => Some(Role::GpuHotspot),
        Kind::Temperature if gpu && name == "GPU Memory Junction" => Some(Role::GpuMemTemp),
        Kind::Load if gpu && (name == "GPU Core" || name == "D3D 3D") => Some(Role::GpuLoad),
        Kind::Clock if gpu && name == "GPU Core" => Some(Role::GpuClock),
        Kind::Clock if gpu && name == "GPU Memory" => Some(Role::GpuMemClock),
        Kind::Power if gpu && (name == "GPU Package" || name == "GPU Core" || name == "GPU Power") => Some(Role::GpuPower),
        Kind::Fan if gpu => Some(Role::GpuFanRpm),
        Kind::Data if gpu && (name == "GPU Memory Used" || name == "D3D Dedicated Memory Used") => Some(Role::GpuVramUsed),
        Kind::Data if gpu && (name == "GPU Memory Total" || name == "D3D Dedicated Memory Total") => Some(Role::GpuVramTotal),
        Kind::Temperature if lpc && (name == "System" || name == "Motherboard" || name == "SYSTIN") => Some(Role::MbTemp),
        Kind::Fan if lpc && name.contains("CPU") => Some(Role::CpuFan),
        _ => None,
    }
}

impl Backend for Lhm {
    fn poll(&mut self, b: &mut Batch) {
        const NAME: &str = "LibreHardwareMonitor";
        match &self.st {
            St::Off(why) => {
                b.status(NAME, SourceState::Off, *why);
                return;
            }
            St::Failed(e) => {
                b.status(NAME, SourceState::Unavailable, e.clone());
                return;
            }
            St::NotStarted => match self.launch() {
                Ok(()) => self.st = St::Starting(Instant::now()),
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
                let dead = self.proc_.as_mut().is_some_and(|p| !p.alive());
                if dead || t0.elapsed() > Duration::from_secs(60) {
                    self.st = St::Failed("helper exited before connecting".into());
                } else {
                    b.status(NAME, SourceState::Waiting, "starting helper…");
                }
                return;
            }
        }
        if let Err(e) = self.request(b) {
            self.pipe = None;
            self.st = St::Failed(format!("helper disconnected: {e}"));
            b.status(NAME, SourceState::Unavailable, "helper disconnected");
            return;
        }
        let mut detail = format!("{} readings", self.count);
        if self.pawnio == Some(false) {
            detail.push_str(" · PawnIO driver not installed: no CPU/board temps");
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
        if let Some(p) = self.pipe.as_mut() {
            let _ = p.get_mut().write_all(b"Q\n");
        }
        self.pipe = None;
        if let Some(mut p) = self.proc_.take() {
            // give it a moment to exit by itself, then make sure
            for _ in 0..20 {
                if !p.alive() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            if p.alive() {
                p.kill();
            } else if let Proc::Shell(h) = p {
                unsafe {
                    let _ = CloseHandle(h);
                }
            }
        }
    }
}
