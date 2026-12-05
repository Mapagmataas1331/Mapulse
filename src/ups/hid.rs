//! USB HID transport for MEC0003-class Megatec units: finds the device by
//! VID 0x0001 / PID 0x0000 / product "MEC0003" and runs allowlisted
//! commands as `HidD_GetIndexedString` reads (102-byte buffer, the size
//! upsSmartView uses). The handle is opened with no read/write access and
//! full sharing, so other software can still use the device.

use super::megatec::{Cmd, Transport};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDD_ATTRIBUTES, HidD_GetAttributes, HidD_GetHidGuid, HidD_GetIndexedString,
    HidD_GetProductString,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::core::{GUID, PCWSTR};

const BUF: usize = 102;

pub struct Hid {
    h: HANDLE,
}

// SAFETY: the handle is only used from the UPS thread that owns it.
unsafe impl Send for Hid {}

impl Drop for Hid {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.h);
        }
    }
}

fn wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

impl Hid {
    /// First MEC0003 device, or None. Costs one HID enumeration.
    pub fn find() -> Option<(Hid, String)> {
        unsafe {
            let guid: GUID = HidD_GetHidGuid();
            let set = SetupDiGetClassDevsW(
                Some(&guid),
                PCWSTR::null(),
                None,
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            )
            .ok()?;
            let mut found = None;
            let mut i = 0;
            loop {
                let mut ifd = SP_DEVICE_INTERFACE_DATA {
                    cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                    ..Default::default()
                };
                if SetupDiEnumDeviceInterfaces(set, None, &guid, i, &mut ifd).is_err() {
                    break;
                }
                i += 1;
                let mut need = 0u32;
                let _ = SetupDiGetDeviceInterfaceDetailW(set, &ifd, None, 0, Some(&mut need), None);
                if need < 8 {
                    continue;
                }
                let mut raw = vec![0u64; (need as usize).div_ceil(8)];
                let det = raw.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
                (*det).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
                if SetupDiGetDeviceInterfaceDetailW(set, &ifd, Some(det), need, None, None).is_err()
                {
                    continue;
                }
                let path = PCWSTR((*det).DevicePath.as_ptr());
                let Ok(h) = CreateFileW(
                    path,
                    0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAGS_AND_ATTRIBUTES(0),
                    None,
                ) else {
                    continue;
                };
                let mut a = HIDD_ATTRIBUTES {
                    Size: size_of::<HIDD_ATTRIBUTES>() as u32,
                    ..Default::default()
                };
                let mut ok = HidD_GetAttributes(h, &mut a) && a.VendorID == 1 && a.ProductID == 0;
                let mut name = String::new();
                if ok {
                    let mut pb = [0u16; 128];
                    ok = HidD_GetProductString(h, pb.as_mut_ptr().cast(), 256)
                        && wide(&pb) == "MEC0003";
                    name = wide(&pb);
                }
                if ok {
                    found = Some((Hid { h }, name));
                    break;
                }
                let _ = CloseHandle(h);
            }
            let _ = SetupDiDestroyDeviceInfoList(set);
            found
        }
    }
}

impl Transport for Hid {
    fn query(&mut self, c: Cmd) -> Result<String, String> {
        let mut b = [0u16; BUF / 2];
        let ok = unsafe {
            HidD_GetIndexedString(self.h, c.index() as u32, b.as_mut_ptr().cast(), BUF as u32)
        };
        if ok {
            Ok(wide(&b))
        } else {
            Err("the UPS did not answer (unplugged?)".into())
        }
    }
}
