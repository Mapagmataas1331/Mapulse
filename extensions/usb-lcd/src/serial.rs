use std::io;

pub const DEFAULT_BAUD: u32 = 115_200;

/// Discover available serial ports without opening them.
pub fn discover_ports() -> Vec<String> {
    platform::discover_ports()
}

/// Resolve the configured port ("auto" or explicit name) against discovered ports.
pub fn resolve_port(configured: &str, discovered: &[String]) -> Option<String> {
    let trimmed = configured.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        discovered.first().cloned()
    } else {
        Some(trimmed.to_owned())
    }
}

/// Cross-platform 115200 8N1 serial port handle.
pub struct SerialPort {
    inner: platform::PortHandle,
}

impl SerialPort {
    pub fn open(port: &str, baud: u32) -> io::Result<Self> {
        let inner = platform::PortHandle::open(port, baud)?;
        Ok(Self { inner })
    }

    pub fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.inner.write_all(data)
    }

    pub fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::{OsString, c_void};
    use std::io;
    use std::os::windows::ffi::OsStringExt;
    use std::ptr;

    const HKEY_LOCAL_MACHINE: *mut c_void = 0x8000_0002usize as *mut c_void;
    const KEY_READ: u32 = 0x0002_0019;
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_NO_MORE_ITEMS: i32 = 259;
    const REG_SZ: u32 = 1;

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;
    const PURGE_TXABORT: u32 = 0x0001;
    const PURGE_RXABORT: u32 = 0x0002;
    const PURGE_TXCLEAR: u32 = 0x0004;
    const PURGE_RXCLEAR: u32 = 0x0008;

    #[repr(C)]
    struct Dcb {
        dcb_length: u32,
        baud_rate: u32,
        flags: u32,
        w_reserved: u16,
        x_on_lim: u16,
        x_off_lim: u16,
        byte_size: u8,
        parity: u8,
        stop_bits: u8,
        xon_char: u8,
        xoff_char: u8,
        error_char: u8,
        eof_char: u8,
        evt_char: u8,
        w_reserved1: u16,
    }

    #[repr(C)]
    struct CommTimeouts {
        read_interval_timeout: u32,
        read_total_timeout_multiplier: u32,
        read_total_timeout_constant: u32,
        write_total_timeout_multiplier: u32,
        write_total_timeout_constant: u32,
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegOpenKeyExW(
            hkey: *mut c_void,
            sub_key: *const u16,
            options: u32,
            sam_desired: u32,
            result: *mut *mut c_void,
        ) -> i32;
        fn RegEnumValueW(
            hkey: *mut c_void,
            index: u32,
            value_name: *mut u16,
            value_name_len: *mut u32,
            reserved: *mut u32,
            val_type: *mut u32,
            data: *mut u8,
            data_len: *mut u32,
        ) -> i32;
        fn RegCloseKey(hkey: *mut c_void) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateFileW(
            file_name: *const u16,
            desired_access: u32,
            share_mode: u32,
            security_attributes: *mut c_void,
            creation_disposition: u32,
            flags_and_attributes: u32,
            template_file: *mut c_void,
        ) -> *mut c_void;
        fn GetCommState(file: *mut c_void, dcb: *mut Dcb) -> i32;
        fn SetCommState(file: *mut c_void, dcb: *const Dcb) -> i32;
        fn SetCommTimeouts(file: *mut c_void, timeouts: *const CommTimeouts) -> i32;
        fn PurgeComm(file: *mut c_void, flags: u32) -> i32;
        fn WriteFile(
            file: *mut c_void,
            buffer: *const u8,
            bytes_to_write: u32,
            bytes_written: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn FlushFileBuffers(file: *mut c_void) -> i32;
        fn CloseHandle(object: *mut c_void) -> i32;
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn discover_ports() -> Vec<String> {
        let mut ports = Vec::new();
        let subkey = to_wide_null(r"HARDWARE\DEVICEMAP\SERIALCOMM");
        let mut hkey: *mut c_void = ptr::null_mut();
        // SAFETY: subkey is NUL-terminated UTF-16 and hkey is a valid out-pointer.
        let rc =
            unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_READ, &mut hkey) };
        if rc != ERROR_SUCCESS || hkey.is_null() {
            return ports;
        }

        let mut index = 0u32;
        loop {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            let mut data_buf = [0u8; 256];
            let mut data_len = data_buf.len() as u32;
            let mut val_type = 0u32;

            // SAFETY: buffers and lengths match the allocated stack arrays.
            let res = unsafe {
                RegEnumValueW(
                    hkey,
                    index,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    ptr::null_mut(),
                    &mut val_type,
                    data_buf.as_mut_ptr(),
                    &mut data_len,
                )
            };
            if res == ERROR_NO_MORE_ITEMS {
                break;
            }
            index = index.saturating_add(1);
            if res != ERROR_SUCCESS || val_type != REG_SZ {
                continue;
            }
            let u16_count = (data_len as usize) / 2;
            let mut wide = Vec::with_capacity(u16_count);
            for chunk in data_buf[..u16_count * 2].chunks_exact(2) {
                let unit = u16::from_le_bytes([chunk[0], chunk[1]]);
                if unit == 0 {
                    break;
                }
                wide.push(unit);
            }
            let port = OsString::from_wide(&wide)
                .to_string_lossy()
                .trim()
                .to_owned();
            if !port.is_empty() && !ports.contains(&port) {
                ports.push(port);
            }
        }
        // SAFETY: hkey was successfully opened by RegOpenKeyExW.
        unsafe {
            RegCloseKey(hkey);
        }

        ports.sort_by_key(|p| com_sort_key(p));
        ports
    }

    fn com_sort_key(port: &str) -> (u8, u32, String) {
        if let Some(rest) = port
            .strip_prefix("COM")
            .or_else(|| port.strip_prefix("com"))
            && let Ok(n) = rest.parse::<u32>()
        {
            return (0, n, port.to_owned());
        }
        (1, 0, port.to_owned())
    }

    pub struct PortHandle {
        handle: *mut c_void,
    }

    // SAFETY: PortHandle owns a Win32 file handle and is only accessed via &mut self.
    unsafe impl Send for PortHandle {}

    impl PortHandle {
        pub fn open(port: &str, baud: u32) -> io::Result<Self> {
            let device_path = if port.starts_with(r"\\.\") {
                port.to_owned()
            } else {
                format!(r"\\.\{port}")
            };
            let wide = to_wide_null(&device_path);
            // SAFETY: wide is NUL-terminated UTF-16.
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    ptr::null_mut(),
                    OPEN_EXISTING,
                    0,
                    ptr::null_mut(),
                )
            };
            if handle == INVALID_HANDLE_VALUE || handle.is_null() {
                return Err(io::Error::last_os_error());
            }

            let mut dcb = Dcb {
                dcb_length: std::mem::size_of::<Dcb>() as u32,
                baud_rate: baud,
                flags: 0,
                w_reserved: 0,
                x_on_lim: 0,
                x_off_lim: 0,
                byte_size: 8,
                parity: 0,
                stop_bits: 0,
                xon_char: 0,
                xoff_char: 0,
                error_char: 0,
                eof_char: 0,
                evt_char: 0,
                w_reserved1: 0,
            };

            // SAFETY: handle is valid and dcb_length is initialized.
            if unsafe { GetCommState(handle, &mut dcb) } == 0 {
                let err = io::Error::last_os_error();
                unsafe { CloseHandle(handle) };
                return Err(err);
            }

            dcb.baud_rate = baud;
            dcb.byte_size = 8;
            dcb.parity = 0;
            dcb.stop_bits = 0;
            // fBinary (bit 0) | DTR_CONTROL_ENABLE (bit 4) | RTS_CONTROL_ENABLE (bit 12)
            dcb.flags = 0x0001 | (1 << 4) | (1 << 12);

            // SAFETY: handle is valid and dcb has valid settings.
            if unsafe { SetCommState(handle, &dcb) } == 0 {
                let err = io::Error::last_os_error();
                unsafe { CloseHandle(handle) };
                return Err(err);
            }

            let timeouts = CommTimeouts {
                read_interval_timeout: 50,
                read_total_timeout_multiplier: 0,
                read_total_timeout_constant: 200,
                write_total_timeout_multiplier: 0,
                write_total_timeout_constant: 2000,
            };
            // SAFETY: handle is valid.
            if unsafe { SetCommTimeouts(handle, &timeouts) } == 0 {
                let err = io::Error::last_os_error();
                unsafe { CloseHandle(handle) };
                return Err(err);
            }

            // SAFETY: handle is valid.
            unsafe {
                PurgeComm(
                    handle,
                    PURGE_TXABORT | PURGE_RXABORT | PURGE_TXCLEAR | PURGE_RXCLEAR,
                );
            }

            Ok(Self { handle })
        }

        pub fn write_all(&mut self, mut data: &[u8]) -> io::Result<()> {
            while !data.is_empty() {
                let chunk_len = data.len().min(u32::MAX as usize) as u32;
                let mut written = 0u32;
                // SAFETY: handle is valid and data points to chunk_len readable bytes.
                let ok = unsafe {
                    WriteFile(
                        self.handle,
                        data.as_ptr(),
                        chunk_len,
                        &mut written,
                        ptr::null_mut(),
                    )
                };
                if ok == 0 {
                    return Err(io::Error::last_os_error());
                }
                if written == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "serial port write timed out",
                    ));
                }
                data = &data[written as usize..];
            }
            Ok(())
        }

        pub fn flush(&mut self) -> io::Result<()> {
            // SAFETY: handle is valid.
            if unsafe { FlushFileBuffers(self.handle) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }

    impl Drop for PortHandle {
        fn drop(&mut self) {
            if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
                // SAFETY: handle is exclusively owned by PortHandle.
                unsafe {
                    CloseHandle(self.handle);
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use std::fs::{File, OpenOptions};
    use std::io::{self, Write};
    use std::process::Command;

    pub fn discover_ports() -> Vec<String> {
        let mut ports = Vec::new();
        if let Ok(entries) = std::fs::read_dir("/dev") {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let s = name.to_string_lossy();
                if s.starts_with("ttyACM") || s.starts_with("ttyUSB") {
                    ports.push(format!("/dev/{s}"));
                }
            }
        }
        ports.sort();
        ports
    }

    pub struct PortHandle {
        file: File,
    }

    impl PortHandle {
        pub fn open(port: &str, baud: u32) -> io::Result<Self> {
            let baud_str = baud.to_string();
            let _ = Command::new("stty")
                .args([
                    "-F", port, &baud_str, "raw", "-echo", "-echoe", "-echok", "-ixon", "-ixoff",
                    "cs8", "-cstopb", "-parenb",
                ])
                .status();
            let file = OpenOptions::new().read(true).write(true).open(port)?;
            Ok(Self { file })
        }

        pub fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
            self.file.write_all(data)
        }

        pub fn flush(&mut self) -> io::Result<()> {
            self.file.flush()
        }
    }
}
