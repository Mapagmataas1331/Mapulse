//! Lightweight cross-platform Top Processes sampler.
//!
//! Sampled ONLY when a `TileKind::Processes` tile is visible: when idle or
//! absent, the worker clears its previous-tick cache and parks on a Condvar
//! with zero CPU or memory overhead. All display strings are pre-formatted on
//! the 2-second sampling tick so UI paint frames perform zero allocations.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Sampling cadence while a Top Processes tile is visible.
const SAMPLE_INTERVAL: Duration = Duration::from_secs(2);
/// Short initial warm-up interval so CPU % appears promptly after adding the tile.
const WARMUP_INTERVAL: Duration = Duration::from_millis(350);
/// Maximum number of ranked entries kept in each snapshot list.
pub const MAX_ROWS: usize = 16;

/// One aggregated process entry with pre-formatted ASCII strings for zero-alloc painting.
#[derive(Clone, Debug, PartialEq)]
pub struct ProcEntry {
    pub name: String,
    pub cpu_pct: f32,
    pub mem_mb: f32,
    pub instances: u32,
    pub cpu_text: String,
    pub mem_text: String,
}

/// Immutable snapshot read by the UI thread during tile painting.
#[derive(Clone, Debug, Default)]
pub struct ProcSnap {
    pub by_cpu: Vec<ProcEntry>,
    pub by_mem: Vec<ProcEntry>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub total_procs: usize,
    pub total_text: String,
    /// True once at least two samples have been taken so CPU % deltas are valid.
    pub ready: bool,
}

/// Raw per-process sample before aggregation and CPU % calculation.
#[derive(Clone, Debug)]
pub(crate) struct RawProc {
    pub pid: u32,
    /// Monotonic process creation stamp (FILETIME on Windows, starttime ticks on Linux)
    /// so PID reuse never produces bogus CPU % deltas.
    pub start_key: u64,
    pub name: String,
    /// Cumulative CPU time in arbitrary platform ticks (100 ns on Windows, clock ticks on Linux).
    pub cpu_ticks: u64,
    /// Working set / RSS in bytes.
    pub mem_bytes: u64,
}

struct Shared {
    active: bool,
    quit: bool,
    snap: ProcSnap,
}

/// Background sampler handle owned by `MapulseApp`.
/// The worker thread is spawned lazily on the first time `sync(_, true)` is called.
pub struct ProcSampler {
    shared: Arc<(Mutex<Shared>, Condvar)>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Default for ProcSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcSampler {
    pub fn new() -> Self {
        Self {
            shared: Arc::new((
                Mutex::new(Shared {
                    active: false,
                    quit: false,
                    snap: ProcSnap::default(),
                }),
                Condvar::new(),
            )),
            worker: None,
        }
    }

    /// Enable or pause background sampling. Spawns the worker thread lazily on first activation.
    pub fn sync(&mut self, ctx: &egui::Context, active: bool) {
        if active && self.worker.is_none() {
            let shared = Arc::clone(&self.shared);
            let ctx = ctx.clone();
            self.worker = std::thread::Builder::new()
                .name("mapulse-procs".into())
                .spawn(move || worker_loop(shared, ctx))
                .ok();
        }
        let (lock, cv) = &*self.shared;
        if let Ok(mut st) = lock.lock()
            && st.active != active
        {
            st.active = active;
            if !active {
                st.snap = ProcSnap::default();
            }
            cv.notify_one();
        }
    }

    /// Borrow the latest snapshot for painting. Returns `None` if the lock is poisoned.
    pub fn snap(&self) -> Option<ProcSnapGuard<'_>> {
        self.shared.0.lock().ok().map(ProcSnapGuard)
    }

    pub fn shutdown(&mut self) {
        let (lock, cv) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.quit = true;
            st.active = false;
            cv.notify_one();
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ProcSampler {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub struct ProcSnapGuard<'a>(MutexGuard<'a, Shared>);

impl std::ops::Deref for ProcSnapGuard<'_> {
    type Target = ProcSnap;
    fn deref(&self) -> &Self::Target {
        &self.0.snap
    }
}

fn worker_loop(shared: Arc<(Mutex<Shared>, Condvar)>, ctx: egui::Context) {
    let (lock, cv) = &*shared;
    let mut prev: HashMap<(u32, u64), u64> = HashMap::new();
    let mut prev_at: Option<Instant> = None;

    loop {
        // Wait while paused.
        {
            let mut st = match lock.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            while !st.active && !st.quit {
                if !prev.is_empty() {
                    prev.clear();
                    prev.shrink_to_fit();
                    prev_at = None;
                }
                st = match cv.wait(st) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
            if st.quit {
                return;
            }
        }

        let now = Instant::now();
        let raw = sample_raw_processes();
        let ticks_per_sec = platform_ticks_per_sec();
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get() as f64)
            .unwrap_or(1.0)
            .max(1.0);

        let had_prev = prev_at.is_some();
        let elapsed_secs = prev_at
            .map(|t| now.saturating_duration_since(t).as_secs_f64())
            .unwrap_or(0.0);

        let snap = build_snapshot(&raw, &prev, elapsed_secs, ticks_per_sec, cpus, had_prev);

        prev.clear();
        for p in &raw {
            prev.insert((p.pid, p.start_key), p.cpu_ticks);
        }
        prev_at = Some(now);

        {
            let mut st = match lock.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            if st.quit {
                return;
            }
            if st.active {
                st.snap = snap;
                ctx.request_repaint();
            }
        }

        let wait_for = if had_prev {
            SAMPLE_INTERVAL
        } else {
            WARMUP_INTERVAL
        };
        let st = match lock.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if st.active && !st.quit {
            let _ = cv.wait_timeout(st, wait_for);
        }
    }
}

/// Sanitize a process name to clean printable ASCII so it never renders tofu glyphs.
pub(crate) fn sanitize_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(32));
    for ch in s.trim().chars() {
        if ch.is_ascii_graphic() || ch == ' ' {
            out.push(ch);
        } else if !ch.is_control() {
            out.push('?');
        }
        if out.len() >= 32 {
            break;
        }
    }
    if out.is_empty() {
        out.push_str("unknown");
    }
    out
}

pub(crate) fn fmt_cpu(pct: f32) -> String {
    let v = pct.clamp(0.0, 100.0);
    if v >= 99.5 {
        "100%".into()
    } else if v >= 0.05 {
        format!("{v:.1}%")
    } else {
        "0.0%".into()
    }
}

pub(crate) fn fmt_mem_mb(mb: f32) -> String {
    let mb = mb.max(0.0);
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else if mb >= 10.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{mb:.1} MB")
    }
}

/// Aggregate raw process samples by name, compute CPU % deltas, and rank top entries.
pub(crate) fn build_snapshot(
    raw: &[RawProc],
    prev: &HashMap<(u32, u64), u64>,
    elapsed_secs: f64,
    ticks_per_sec: f64,
    cpus: f64,
    ready: bool,
) -> ProcSnap {
    let denom = if ready && elapsed_secs > 0.01 && ticks_per_sec > 0.0 {
        Some(elapsed_secs * ticks_per_sec * cpus.max(1.0))
    } else {
        None
    };

    // Group by lowercase name so multi-process apps (browsers, compilers, games) stay tidy.
    struct Agg {
        display: String,
        cpu_pct: f64,
        mem_bytes: u64,
        instances: u32,
    }
    let mut grouped: HashMap<String, Agg> = HashMap::with_capacity(raw.len().min(128));

    for p in raw {
        let display = sanitize_ascii(&p.name);
        let key = display.to_ascii_lowercase();
        let cpu_pct = match denom {
            Some(d) => match prev.get(&(p.pid, p.start_key)) {
                Some(&old) => {
                    let delta = p.cpu_ticks.saturating_sub(old) as f64;
                    ((delta / d) * 100.0).clamp(0.0, 100.0)
                }
                None => 0.0,
            },
            None => 0.0,
        };
        let entry = grouped.entry(key).or_insert_with(|| Agg {
            display,
            cpu_pct: 0.0,
            mem_bytes: 0,
            instances: 0,
        });
        entry.cpu_pct += cpu_pct;
        entry.mem_bytes = entry.mem_bytes.saturating_add(p.mem_bytes);
        entry.instances = entry.instances.saturating_add(1);
    }

    let mut entries: Vec<ProcEntry> = grouped
        .into_values()
        .map(|a| {
            let cpu_pct = (a.cpu_pct as f32).clamp(0.0, 100.0);
            let mem_mb = a.mem_bytes as f32 / (1024.0 * 1024.0);
            let name = if a.instances > 1 {
                format!("{} ({})", a.display, a.instances)
            } else {
                a.display
            };
            ProcEntry {
                name,
                cpu_pct,
                mem_mb,
                instances: a.instances,
                cpu_text: fmt_cpu(cpu_pct),
                mem_text: fmt_mem_mb(mem_mb),
            }
        })
        .collect();

    let mut by_cpu = entries.clone();
    by_cpu.sort_by(|a, b| {
        b.cpu_pct
            .total_cmp(&a.cpu_pct)
            .then_with(|| b.mem_mb.total_cmp(&a.mem_mb))
            .then_with(|| a.name.cmp(&b.name))
    });
    by_cpu.truncate(MAX_ROWS);

    entries.sort_by(|a, b| {
        b.mem_mb
            .total_cmp(&a.mem_mb)
            .then_with(|| b.cpu_pct.total_cmp(&a.cpu_pct))
            .then_with(|| a.name.cmp(&b.name))
    });
    entries.truncate(MAX_ROWS);

    let total_procs = raw.len();
    ProcSnap {
        by_cpu,
        by_mem: entries,
        total_procs,
        total_text: format!("{total_procs} procs"),
        ready,
    }
}

/// Parsed fields from Linux `/proc/<pid>/stat`. Kept platform-independent so unit tests run everywhere.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinuxProcStat {
    pub comm: String,
    pub utime: u64,
    pub stime: u64,
    pub starttime: u64,
    pub rss_pages: u64,
}

/// Parse a Linux `/proc/<pid>/stat` line.
/// Handles process names containing spaces and nested parentheses by locating the last `)`.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub(crate) fn parse_proc_stat(stat: &str) -> Option<LinuxProcStat> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    if close <= open {
        return None;
    }
    let comm = stat[open + 1..close].to_owned();
    let rest = stat.get(close + 1..)?.trim_start();
    let mut fields = rest.split_ascii_whitespace();
    // Fields after ") ": 0=state, ..., 11=utime (14), 12=stime (15), ..., 19=starttime (22), ..., 21=rss (24)
    let utime = fields.nth(11)?.parse::<u64>().ok()?;
    let stime = fields.next()?.parse::<u64>().ok()?;
    let starttime = fields.nth(6)?.parse::<u64>().ok()?;
    let rss_pages = fields.nth(1)?.parse::<i64>().ok()?.max(0) as u64;
    Some(LinuxProcStat {
        comm,
        utime,
        stime,
        starttime,
        rss_pages,
    })
}

/// Return a list of running process executable names (lightweight, for auto-preset matching).
pub fn running_process_names() -> Vec<String> {
    #[cfg(windows)]
    {
        win_impl::running_names()
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::running_names()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Vec::new()
    }
}

fn platform_ticks_per_sec() -> f64 {
    #[cfg(windows)]
    {
        10_000_000.0 // FILETIME units: 100 ns
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::clk_tck()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        100.0
    }
}

fn sample_raw_processes() -> Vec<RawProc> {
    #[cfg(windows)]
    {
        win_impl::sample()
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::sample()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Vec::new()
    }
}

#[cfg(windows)]
mod win_impl {
    use super::RawProc;
    use std::mem::size_of;
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    fn ft_u64(ft: FILETIME) -> u64 {
        ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
    }

    fn wchar_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    pub fn running_names() -> Vec<String> {
        let mut names = Vec::with_capacity(128);
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return names;
            };
            let mut pe = PROCESSENTRY32W {
                dwSize: size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snap, &mut pe).is_ok() {
                loop {
                    if pe.th32ProcessID != 0 {
                        let name = wchar_to_string(&pe.szExeFile);
                        if !name.is_empty() {
                            names.push(name);
                        }
                    }
                    if Process32NextW(snap, &mut pe).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
        names
    }

    pub fn sample() -> Vec<RawProc> {
        let mut out = Vec::with_capacity(128);
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return out;
            };
            let mut pe = PROCESSENTRY32W {
                dwSize: size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snap, &mut pe).is_ok() {
                loop {
                    let pid = pe.th32ProcessID;
                    // Skip System Idle Process (0) and System (4)
                    if pid > 4 {
                        let name = wchar_to_string(&pe.szExeFile);
                        if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                            let mut created = FILETIME::default();
                            let mut exited = FILETIME::default();
                            let mut kernel = FILETIME::default();
                            let mut user = FILETIME::default();
                            let mut cpu_ticks = 0u64;
                            let mut start_key = 0u64;
                            if GetProcessTimes(h, &mut created, &mut exited, &mut kernel, &mut user)
                                .is_ok()
                            {
                                start_key = ft_u64(created);
                                cpu_ticks = ft_u64(kernel).saturating_add(ft_u64(user));
                            }
                            let mut pmc = PROCESS_MEMORY_COUNTERS {
                                cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                                ..Default::default()
                            };
                            let mem_bytes = if K32GetProcessMemoryInfo(
                                h,
                                &mut pmc,
                                size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                            )
                            .as_bool()
                            {
                                pmc.WorkingSetSize as u64
                            } else {
                                0
                            };
                            let _ = CloseHandle(h);
                            out.push(RawProc {
                                pid,
                                start_key,
                                name,
                                cpu_ticks,
                                mem_bytes,
                            });
                        }
                    }
                    if Process32NextW(snap, &mut pe).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
        out
    }
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use super::{RawProc, parse_proc_stat};
    use std::fs;

    pub fn clk_tck() -> f64 {
        let v = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        if v > 0 { v as f64 } else { 100.0 }
    }

    fn page_size() -> u64 {
        let v = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if v > 0 { v as u64 } else { 4096 }
    }

    pub fn running_names() -> Vec<String> {
        let mut names = Vec::with_capacity(128);
        let Ok(entries) = fs::read_dir("/proc") else {
            return names;
        };
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let Some(s) = fname.to_str() else { continue };
            if !s.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            if let Ok(comm) = fs::read_to_string(entry.path().join("comm")) {
                let name = comm.trim();
                if !name.is_empty() {
                    names.push(name.to_owned());
                }
            }
        }
        names
    }

    pub fn sample() -> Vec<RawProc> {
        let mut out = Vec::with_capacity(128);
        let page = page_size();
        let Ok(entries) = fs::read_dir("/proc") else {
            return out;
        };
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let Some(s) = fname.to_str() else { continue };
            let Ok(pid) = s.parse::<u32>() else { continue };
            let Ok(stat_txt) = fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            let Some(st) = parse_proc_stat(&stat_txt) else {
                continue;
            };
            let name = fs::read_to_string(entry.path().join("comm"))
                .ok()
                .map(|c| c.trim().to_owned())
                .filter(|c| !c.is_empty())
                .unwrap_or(st.comm);
            out.push(RawProc {
                pid,
                start_key: st.starttime,
                name,
                cpu_ticks: st.utime.saturating_add(st.stime),
                mem_bytes: st.rss_pages.saturating_mul(page),
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_linux_proc_stat_simple_and_tricky_comm() {
        // Normal process name
        let line = "1234 (firefox) S 1 1234 1234 0 -1 4194304 100 0 0 0 150 45 0 0 20 0 12 0 98765 50000000 12000 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 2 0 0 0 0 0";
        let st = parse_proc_stat(line).unwrap();
        assert_eq!(st.comm, "firefox");
        assert_eq!(st.utime, 150);
        assert_eq!(st.stime, 45);
        assert_eq!(st.starttime, 98765);
        assert_eq!(st.rss_pages, 12000);

        // Process name with spaces and nested parentheses
        let tricky =
            "42 (Web Content (1)) R 1 42 42 0 -1 0 0 0 0 0 300 20 0 0 20 0 4 0 555 1000 4096 0";
        let st2 = parse_proc_stat(tricky).unwrap();
        assert_eq!(st2.comm, "Web Content (1)");
        assert_eq!(st2.utime, 300);
        assert_eq!(st2.stime, 20);
        assert_eq!(st2.starttime, 555);
        assert_eq!(st2.rss_pages, 4096);

        // Malformed lines return None
        assert!(parse_proc_stat("not a stat line").is_none());
        assert!(parse_proc_stat("12 (short) S 1 2").is_none());
    }

    #[test]
    fn ranking_aggregation_and_formatting() {
        let mut prev = HashMap::new();
        prev.insert((10, 1), 100);
        prev.insert((11, 2), 200);
        prev.insert((20, 3), 50);

        // 2 seconds elapsed, 100 ticks/sec, 4 CPUs -> denom = 800 ticks = 100%
        let raw = vec![
            RawProc {
                pid: 10,
                start_key: 1,
                name: "chrome.exe".into(),
                cpu_ticks: 180, // +80 ticks = 10%
                mem_bytes: 512 * 1024 * 1024,
            },
            RawProc {
                pid: 11,
                start_key: 2,
                name: "Chrome.exe".into(),
                cpu_ticks: 240,                // +40 ticks = 5% -> total 15%
                mem_bytes: 1024 * 1024 * 1024, // total 1.5 GB
            },
            RawProc {
                pid: 20,
                start_key: 3,
                name: "compiler".into(),
                cpu_ticks: 450, // +400 ticks = 50%
                mem_bytes: 256 * 1024 * 1024,
            },
            RawProc {
                pid: 30,
                start_key: 99, // new process not in prev -> 0% CPU
                name: "idle_app".into(),
                cpu_ticks: 9999,
                mem_bytes: 64 * 1024 * 1024,
            },
        ];

        let snap = build_snapshot(&raw, &prev, 2.0, 100.0, 4.0, true);
        assert!(snap.ready);
        assert_eq!(snap.total_procs, 4);
        assert_eq!(snap.total_text, "4 procs");

        // By CPU: compiler (50%) > chrome.exe (2) (15%) > idle_app (0%)
        assert_eq!(snap.by_cpu.len(), 3);
        assert_eq!(snap.by_cpu[0].name, "compiler");
        assert!((snap.by_cpu[0].cpu_pct - 50.0).abs() < 0.01);
        assert_eq!(snap.by_cpu[0].cpu_text, "50.0%");
        assert_eq!(snap.by_cpu[0].mem_text, "256 MB");

        assert_eq!(snap.by_cpu[1].name, "chrome.exe (2)");
        assert_eq!(snap.by_cpu[1].instances, 2);
        assert!((snap.by_cpu[1].cpu_pct - 15.0).abs() < 0.01);
        assert_eq!(snap.by_cpu[1].mem_text, "1.5 GB");

        // By RAM: chrome.exe (2) (1.5 GB) > compiler (256 MB) > idle_app (64 MB)
        assert_eq!(snap.by_mem[0].name, "chrome.exe (2)");
        assert_eq!(snap.by_mem[1].name, "compiler");
        assert_eq!(snap.by_mem[2].name, "idle_app");
    }

    #[test]
    fn sanitize_and_format_helpers() {
        assert_eq!(sanitize_ascii("  app.exe  "), "app.exe");
        assert_eq!(sanitize_ascii(""), "unknown");
        assert_eq!(sanitize_ascii("café"), "caf?");
        assert_eq!(fmt_cpu(0.0), "0.0%");
        assert_eq!(fmt_cpu(3.46), "3.5%");
        assert_eq!(fmt_cpu(100.0), "100%");
        assert_eq!(fmt_mem_mb(4.5), "4.5 MB");
        assert_eq!(fmt_mem_mb(512.0), "512 MB");
        assert_eq!(fmt_mem_mb(2048.0), "2.0 GB");
    }
}
