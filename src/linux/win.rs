//! Linux versions of the few platform helpers the shared code uses (it calls
//! them as `crate::win::*`, the Windows module of the same name).

#![allow(dead_code)]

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
