#![cfg_attr(not(windows), allow(dead_code))]

use std::fmt;
#[cfg(windows)]
use std::time::{Duration, Instant};

pub const RTSS_SIGNATURE: u32 = 0x5254_5353; // 'RTSS'
pub const RTSS_MIN_VERSION: u32 = 0x0002_0000;
pub const RTSS_EXTENDED_VERSION: u32 = 0x0002_0007;

pub const HEADER_MIN_SIZE: usize = 36;
pub const OSD_FRAME_OFFSET: usize = 32;
pub const OSD_SZ_OFFSET: usize = 0;
pub const OSD_SZ_LEN: usize = 256;
pub const OSD_OWNER_OFFSET: usize = 256;
pub const OSD_OWNER_LEN: usize = 256;
pub const OSD_EX_OFFSET: usize = 512;
pub const OSD_EX_LEN: usize = 4096;
pub const OSD_ENTRY_MIN_SIZE: usize = 512;
pub const OSD_ENTRY_EX_MIN_SIZE: usize = OSD_EX_OFFSET + OSD_EX_LEN;
const MAX_OSD_SLOTS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtssHeader {
    pub signature: u32,
    pub version: u32,
    pub osd_entry_size: usize,
    pub osd_arr_offset: usize,
    pub osd_arr_size: usize,
    pub osd_frame: u32,
}

impl RtssHeader {
    pub fn version_major(self) -> u16 {
        (self.version >> 16) as u16
    }

    pub fn version_minor(self) -> u16 {
        (self.version & 0xFFFF) as u16
    }

    pub fn has_extended(self) -> bool {
        self.version >= RTSS_EXTENDED_VERSION && self.osd_entry_size >= OSD_ENTRY_EX_MIN_SIZE
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtssSlotInfo {
    pub slot: usize,
    pub version_major: u16,
    pub version_minor: u16,
    pub extended: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RtssError {
    NotRunning,
    BufferTooSmall,
    InvalidSignature(u32),
    UnsupportedVersion(u32),
    InvalidLayout(&'static str),
    NoFreeSlot,
}

impl fmt::Display for RtssError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RtssError::NotRunning => write!(f, "RTSS not running"),
            RtssError::BufferTooSmall => write!(f, "RTSS shared memory too small"),
            RtssError::InvalidSignature(sig) => {
                write!(f, "Invalid RTSS signature (0x{sig:08X})")
            }
            RtssError::UnsupportedVersion(ver) => {
                write!(f, "Unsupported RTSS version (0x{ver:08X})")
            }
            RtssError::InvalidLayout(msg) => write!(f, "Invalid RTSS layout: {msg}"),
            RtssError::NoFreeSlot => write!(f, "No free RTSS OSD slot"),
        }
    }
}

fn read_u32_ne(buf: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = buf.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_ne_bytes(bytes))
}

/// Validate the RTSSSharedMemoryV2 header and verify all OSD array bounds against `buf.len()`.
pub fn validate_header(buf: &[u8]) -> Result<RtssHeader, RtssError> {
    if buf.len() < HEADER_MIN_SIZE {
        return Err(RtssError::BufferTooSmall);
    }
    let signature = read_u32_ne(buf, 0).ok_or(RtssError::BufferTooSmall)?;
    if signature != RTSS_SIGNATURE {
        return Err(RtssError::InvalidSignature(signature));
    }
    let version = read_u32_ne(buf, 4).ok_or(RtssError::BufferTooSmall)?;
    if version < RTSS_MIN_VERSION {
        return Err(RtssError::UnsupportedVersion(version));
    }
    let osd_entry_size = read_u32_ne(buf, 20).ok_or(RtssError::BufferTooSmall)? as usize;
    let osd_arr_offset = read_u32_ne(buf, 24).ok_or(RtssError::BufferTooSmall)? as usize;
    let osd_arr_size = read_u32_ne(buf, 28).ok_or(RtssError::BufferTooSmall)? as usize;
    let osd_frame = read_u32_ne(buf, OSD_FRAME_OFFSET).ok_or(RtssError::BufferTooSmall)?;

    if osd_entry_size < OSD_ENTRY_MIN_SIZE {
        return Err(RtssError::InvalidLayout("dwOSDEntrySize < 512"));
    }
    if osd_arr_offset < HEADER_MIN_SIZE {
        return Err(RtssError::InvalidLayout("dwOSDArrOffset overlaps header"));
    }
    if osd_arr_size == 0 || osd_arr_size > MAX_OSD_SLOTS {
        return Err(RtssError::InvalidLayout("dwOSDArrSize out of range"));
    }
    let arr_bytes = osd_arr_size
        .checked_mul(osd_entry_size)
        .ok_or(RtssError::InvalidLayout("OSD array size overflow"))?;
    let arr_end = osd_arr_offset
        .checked_add(arr_bytes)
        .ok_or(RtssError::InvalidLayout("OSD array offset overflow"))?;
    if arr_end > buf.len() {
        return Err(RtssError::BufferTooSmall);
    }

    Ok(RtssHeader {
        signature,
        version,
        osd_entry_size,
        osd_arr_offset,
        osd_arr_size,
        osd_frame,
    })
}

fn cstr_bytes(field: &[u8]) -> &[u8] {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    &field[..end]
}

fn write_cstr(dst: &mut [u8], text: &str) {
    if dst.is_empty() {
        return;
    }
    let max = dst.len() - 1;
    let bytes = text.as_bytes();
    let n = bytes.len().min(max);
    dst[..n].copy_from_slice(&bytes[..n]);
    dst[n] = 0;
}

fn bump_osd_frame(buf: &mut [u8]) {
    if buf.len() < OSD_FRAME_OFFSET + 4 {
        return;
    }
    let ptr = unsafe { buf.as_mut_ptr().add(OSD_FRAME_OFFSET) };
    if (ptr as usize).is_multiple_of(std::mem::align_of::<std::sync::atomic::AtomicU32>()) {
        // SAFETY: offset 32..36 is within `buf`, aligned for AtomicU32, and valid for writes.
        let atomic = unsafe { &*(ptr as *const std::sync::atomic::AtomicU32) };
        atomic.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    } else if let Some(cur) = read_u32_ne(buf, OSD_FRAME_OFFSET) {
        buf[OSD_FRAME_OFFSET..OSD_FRAME_OFFSET + 4]
            .copy_from_slice(&cur.wrapping_add(1).to_ne_bytes());
    }
}

/// Claim or update an RTSS OSD slot owned by `owner` inside a validated shared-memory buffer.
pub fn write_osd_slot(buf: &mut [u8], owner: &str, text: &str) -> Result<RtssSlotInfo, RtssError> {
    let hdr = validate_header(buf)?;
    let owner_bytes = owner.as_bytes();
    // RTSS reserves slot 0 for its own internal OSD when multiple slots exist.
    let start_slot = if hdr.osd_arr_size > 1 { 1 } else { 0 };

    let mut chosen: Option<usize> = None;
    for slot in start_slot..hdr.osd_arr_size {
        let base = hdr.osd_arr_offset + slot * hdr.osd_entry_size;
        let owner_slice = &buf[base + OSD_OWNER_OFFSET..base + OSD_OWNER_OFFSET + OSD_OWNER_LEN];
        if cstr_bytes(owner_slice) == owner_bytes {
            chosen = Some(slot);
            break;
        }
    }

    if chosen.is_none() {
        for slot in start_slot..hdr.osd_arr_size {
            let base = hdr.osd_arr_offset + slot * hdr.osd_entry_size;
            if buf[base + OSD_OWNER_OFFSET] == 0 {
                chosen = Some(slot);
                break;
            }
        }
    }

    let slot = chosen.ok_or(RtssError::NoFreeSlot)?;
    let base = hdr.osd_arr_offset + slot * hdr.osd_entry_size;
    write_cstr(
        &mut buf[base + OSD_OWNER_OFFSET..base + OSD_OWNER_OFFSET + OSD_OWNER_LEN],
        owner,
    );
    write_cstr(
        &mut buf[base + OSD_SZ_OFFSET..base + OSD_SZ_OFFSET + OSD_SZ_LEN],
        text,
    );
    let extended = hdr.has_extended();
    if extended {
        write_cstr(
            &mut buf[base + OSD_EX_OFFSET..base + OSD_EX_OFFSET + OSD_EX_LEN],
            text,
        );
    }
    bump_osd_frame(buf);

    Ok(RtssSlotInfo {
        slot,
        version_major: hdr.version_major(),
        version_minor: hdr.version_minor(),
        extended,
    })
}

/// Clear any RTSS OSD slot owned by `owner` and bump `dwOSDFrame`.
pub fn release_osd_slot(buf: &mut [u8], owner: &str) -> Result<bool, RtssError> {
    let hdr = validate_header(buf)?;
    let owner_bytes = owner.as_bytes();
    let mut cleared = false;

    for slot in 0..hdr.osd_arr_size {
        let base = hdr.osd_arr_offset + slot * hdr.osd_entry_size;
        let owner_slice = &buf[base + OSD_OWNER_OFFSET..base + OSD_OWNER_OFFSET + OSD_OWNER_LEN];
        if cstr_bytes(owner_slice) == owner_bytes {
            buf[base + OSD_OWNER_OFFSET] = 0;
            buf[base + OSD_SZ_OFFSET] = 0;
            if hdr.has_extended() {
                buf[base + OSD_EX_OFFSET] = 0;
            }
            cleared = true;
        }
    }

    if cleared {
        bump_osd_frame(buf);
    }
    Ok(cleared)
}

#[cfg(windows)]
mod win_shm {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr::null_mut;

    use super::RtssError;

    const FILE_MAP_ALL_ACCESS: u32 = 0x000F_001F;

    #[repr(C)]
    struct MemoryBasicInformation {
        base_address: *mut c_void,
        allocation_base: *mut c_void,
        allocation_protect: u32,
        #[cfg(target_pointer_width = "64")]
        partition_id: u16,
        region_size: usize,
        state: u32,
        protect: u32,
        mem_type: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenFileMappingW(
            dw_desired_access: u32,
            b_inherit_handle: i32,
            lp_name: *const u16,
        ) -> *mut c_void;
        fn MapViewOfFile(
            h_file_mapping_object: *mut c_void,
            dw_desired_access: u32,
            dw_file_offset_high: u32,
            dw_file_offset_low: u32,
            dw_number_of_bytes_to_map: usize,
        ) -> *mut c_void;
        fn UnmapViewOfFile(lp_base_address: *const c_void) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
        fn VirtualQuery(
            lp_address: *const c_void,
            lp_buffer: *mut MemoryBasicInformation,
            dw_length: usize,
        ) -> usize;
    }

    pub struct MappedRtss {
        handle: *mut c_void,
        view: *mut c_void,
        len: usize,
    }

    impl MappedRtss {
        pub fn open() -> Result<Self, RtssError> {
            let name: Vec<u16> = "RTSSSharedMemoryV2\0".encode_utf16().collect();
            let handle = unsafe { OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, name.as_ptr()) };
            if handle.is_null() {
                return Err(RtssError::NotRunning);
            }
            let view = unsafe { MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, 0) };
            if view.is_null() {
                unsafe { CloseHandle(handle) };
                return Err(RtssError::NotRunning);
            }

            let mut mbi = MemoryBasicInformation {
                base_address: null_mut(),
                allocation_base: null_mut(),
                allocation_protect: 0,
                #[cfg(target_pointer_width = "64")]
                partition_id: 0,
                region_size: 0,
                state: 0,
                protect: 0,
                mem_type: 0,
            };
            let queried =
                unsafe { VirtualQuery(view, &mut mbi, size_of::<MemoryBasicInformation>()) };
            if queried == 0 || mbi.region_size < super::HEADER_MIN_SIZE {
                unsafe {
                    UnmapViewOfFile(view);
                    CloseHandle(handle);
                }
                return Err(RtssError::BufferTooSmall);
            }

            Ok(Self {
                handle,
                view,
                len: mbi.region_size,
            })
        }

        pub fn as_mut_slice(&mut self) -> &mut [u8] {
            // SAFETY: `view` is a valid read/write mapping of at least `len` bytes for the
            // lifetime of `self`.
            unsafe { std::slice::from_raw_parts_mut(self.view as *mut u8, self.len) }
        }
    }

    impl Drop for MappedRtss {
        fn drop(&mut self) {
            unsafe {
                UnmapViewOfFile(self.view);
                CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(windows)]
pub struct RtssBackend {
    owner: String,
    active_slot: Option<RtssSlotInfo>,
    next_retry_at: Option<Instant>,
    backoff: Duration,
}

#[cfg(windows)]
impl RtssBackend {
    pub fn new(owner: String) -> Self {
        Self {
            owner,
            active_slot: None,
            next_retry_at: None,
            backoff: Duration::from_secs(1),
        }
    }

    pub fn set_owner(&mut self, new_owner: String) {
        if self.owner != new_owner {
            self.clear();
            self.owner = new_owner;
        }
    }

    pub fn update(&mut self, text: &str, force_now: bool) -> Result<RtssSlotInfo, RtssError> {
        if !force_now
            && let Some(until) = self.next_retry_at
            && Instant::now() < until
        {
            return Err(RtssError::NotRunning);
        }

        let mut mapped = match win_shm::MappedRtss::open() {
            Ok(m) => {
                self.next_retry_at = None;
                self.backoff = Duration::from_secs(1);
                m
            }
            Err(e) => {
                self.active_slot = None;
                self.next_retry_at = Some(Instant::now() + self.backoff);
                self.backoff = (self.backoff * 2).min(Duration::from_secs(5));
                return Err(e);
            }
        };

        let info = write_osd_slot(mapped.as_mut_slice(), &self.owner, text)?;
        self.active_slot = Some(info);
        Ok(info)
    }

    pub fn clear(&mut self) {
        if let Ok(mut mapped) = win_shm::MappedRtss::open() {
            let _ = release_osd_slot(mapped.as_mut_slice(), &self.owner);
        }
        self.active_slot = None;
    }

    pub fn active_slot(&self) -> Option<RtssSlotInfo> {
        self.active_slot
    }
}

#[cfg(windows)]
impl Drop for RtssBackend {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_mock_rtss(version: u32, slots: usize, entry_size: usize) -> Vec<u8> {
        let arr_offset = 64usize;
        let total = arr_offset + slots * entry_size;
        let mut buf = vec![0u8; total];
        buf[0..4].copy_from_slice(&RTSS_SIGNATURE.to_ne_bytes());
        buf[4..8].copy_from_slice(&version.to_ne_bytes());
        buf[20..24].copy_from_slice(&(entry_size as u32).to_ne_bytes());
        buf[24..28].copy_from_slice(&(arr_offset as u32).to_ne_bytes());
        buf[28..32].copy_from_slice(&(slots as u32).to_ne_bytes());
        buf[32..36].copy_from_slice(&10u32.to_ne_bytes());
        buf
    }

    #[test]
    fn validates_header_and_rejects_bad_buffers() {
        assert_eq!(validate_header(&[0u8; 10]), Err(RtssError::BufferTooSmall));

        let mut bad_sig = build_mock_rtss(0x0002_0014, 8, OSD_ENTRY_EX_MIN_SIZE);
        bad_sig[0..4].copy_from_slice(&0xDEADu32.to_ne_bytes());
        assert_eq!(
            validate_header(&bad_sig),
            Err(RtssError::InvalidSignature(0xDEAD))
        );

        let bad_ver = build_mock_rtss(0x0001_0000, 8, OSD_ENTRY_MIN_SIZE);
        assert_eq!(
            validate_header(&bad_ver),
            Err(RtssError::UnsupportedVersion(0x0001_0000))
        );

        let mut truncated = build_mock_rtss(0x0002_0014, 8, OSD_ENTRY_MIN_SIZE);
        truncated.truncate(100);
        assert_eq!(validate_header(&truncated), Err(RtssError::BufferTooSmall));
    }

    #[test]
    fn claims_updates_and_releases_extended_slot() {
        let mut buf = build_mock_rtss(0x0002_0014, 8, OSD_ENTRY_EX_MIN_SIZE);

        // Pre-occupy slot 1 with another app so Mapulse claims slot 2.
        let slot1 = 64 + OSD_ENTRY_EX_MIN_SIZE;
        write_cstr(
            &mut buf[slot1 + OSD_OWNER_OFFSET..slot1 + OSD_OWNER_OFFSET + OSD_OWNER_LEN],
            "OtherApp",
        );

        let info = write_osd_slot(&mut buf, "Mapulse", "CPU 42% 61C").unwrap();
        assert_eq!(info.slot, 2);
        assert_eq!(info.version_major, 2);
        assert_eq!(info.version_minor, 20);
        assert!(info.extended);
        assert_eq!(read_u32_ne(&buf, OSD_FRAME_OFFSET), Some(11));

        // Second write reuses slot 2 rather than leaking slot 3.
        let long_text = "A".repeat(300);
        let info2 = write_osd_slot(&mut buf, "Mapulse", &long_text).unwrap();
        assert_eq!(info2.slot, 2);
        assert_eq!(read_u32_ne(&buf, OSD_FRAME_OFFSET), Some(12));

        let slot2 = 64 + 2 * OSD_ENTRY_EX_MIN_SIZE;
        assert_eq!(
            cstr_bytes(&buf[slot2 + OSD_OWNER_OFFSET..slot2 + OSD_OWNER_OFFSET + OSD_OWNER_LEN]),
            b"Mapulse"
        );
        // szOSD truncated safely to 255 bytes + NUL
        assert_eq!(
            cstr_bytes(&buf[slot2 + OSD_SZ_OFFSET..slot2 + OSD_SZ_OFFSET + OSD_SZ_LEN]).len(),
            255
        );
        // szOSDEx holds all 300 bytes
        assert_eq!(
            cstr_bytes(&buf[slot2 + OSD_EX_OFFSET..slot2 + OSD_EX_OFFSET + OSD_EX_LEN]).len(),
            300
        );

        // Release clears owner, szOSD, szOSDEx, and bumps dwOSDFrame.
        assert!(release_osd_slot(&mut buf, "Mapulse").unwrap());
        assert_eq!(buf[slot2 + OSD_OWNER_OFFSET], 0);
        assert_eq!(buf[slot2 + OSD_SZ_OFFSET], 0);
        assert_eq!(buf[slot2 + OSD_EX_OFFSET], 0);
        assert_eq!(read_u32_ne(&buf, OSD_FRAME_OFFSET), Some(13));
        // OtherApp slot 1 was untouched.
        assert_eq!(
            cstr_bytes(&buf[slot1 + OSD_OWNER_OFFSET..slot1 + OSD_OWNER_OFFSET + OSD_OWNER_LEN]),
            b"OtherApp"
        );
    }

    #[test]
    fn reports_no_free_slot_when_full() {
        let mut buf = build_mock_rtss(0x0002_0006, 2, OSD_ENTRY_MIN_SIZE);
        let slot1 = 64 + OSD_ENTRY_MIN_SIZE;
        write_cstr(
            &mut buf[slot1 + OSD_OWNER_OFFSET..slot1 + OSD_OWNER_OFFSET + OSD_OWNER_LEN],
            "BusyApp",
        );
        assert_eq!(
            write_osd_slot(&mut buf, "Mapulse", "CPU 50%"),
            Err(RtssError::NoFreeSlot)
        );
    }
}
