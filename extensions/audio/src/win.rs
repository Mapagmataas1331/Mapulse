//! Windows Core Audio backend: master volume, mute, device enumeration, and
//! default endpoint switching via `IPolicyConfig`.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, EDataFlow, ERole, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture,
    eCommunications, eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows_core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, PCWSTR, PWSTR};

use crate::model::{AudioDevice, AudioSnapshot, clamp_volume_pct};

/// Undocumented but standard Windows PolicyConfigClient CLSID used by Windows
/// audio switchers (EarTrumpet, SoundSwitch, AudioSwitcher) to set default
/// playback/recording endpoints without UAC or external binaries.
const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

#[windows_core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    unsafe fn get_mix_format(&self, _device_id: PCWSTR, _format: *mut *mut c_void) -> HRESULT;
    unsafe fn get_device_format(
        &self,
        _device_id: PCWSTR,
        _default: i32,
        _format: *mut *mut c_void,
    ) -> HRESULT;
    unsafe fn reset_device_format(&self, _device_id: PCWSTR) -> HRESULT;
    unsafe fn set_device_format(
        &self,
        _device_id: PCWSTR,
        _endpoint_format: *const c_void,
        _mix_format: *const c_void,
    ) -> HRESULT;
    unsafe fn get_processing_period(
        &self,
        _device_id: PCWSTR,
        _default: i32,
        _default_period: *mut i64,
        _min_period: *mut i64,
    ) -> HRESULT;
    unsafe fn set_processing_period(&self, _device_id: PCWSTR, _period: *const i64) -> HRESULT;
    unsafe fn get_share_mode(&self, _device_id: PCWSTR, _mode: *mut c_void) -> HRESULT;
    unsafe fn set_share_mode(&self, _device_id: PCWSTR, _mode: *const c_void) -> HRESULT;
    unsafe fn get_property_value(
        &self,
        _device_id: PCWSTR,
        _key: *const c_void,
        _value: *mut c_void,
    ) -> HRESULT;
    unsafe fn set_property_value(
        &self,
        _device_id: PCWSTR,
        _key: *const c_void,
        _value: *const c_void,
    ) -> HRESULT;
    unsafe fn set_default_endpoint(&self, device_id: PCWSTR, role: ERole) -> HRESULT;
    unsafe fn set_endpoint_visibility(&self, _device_id: PCWSTR, _visible: i32) -> HRESULT;
}

pub struct Backend {
    com_init: bool,
}

impl Backend {
    pub fn new() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self {
            com_init: hr.is_ok(),
        }
    }

    pub fn snapshot(&self, include_output: bool, include_input: bool) -> AudioSnapshot {
        let Some(enumerator) = create_enumerator() else {
            return AudioSnapshot {
                available: false,
                status_note: "Audio service unavailable".into(),
                ..Default::default()
            };
        };

        let Some((volume_pct, muted)) = read_master_volume(&enumerator) else {
            return AudioSnapshot {
                available: false,
                status_note: "No active playback device".into(),
                ..Default::default()
            };
        };

        let output_devices = if include_output {
            enum_devices(&enumerator, eRender)
        } else {
            Vec::new()
        };
        let input_devices = if include_input {
            enum_devices(&enumerator, eCapture)
        } else {
            Vec::new()
        };

        AudioSnapshot {
            available: true,
            volume_pct,
            muted,
            output_devices,
            input_devices,
            status_note: String::new(),
        }
    }

    pub fn set_volume(&self, pct: u8) -> bool {
        let Some(enumerator) = create_enumerator() else {
            return false;
        };
        let Some(vol) = default_volume_interface(&enumerator) else {
            return false;
        };
        let scalar = (f32::from(pct.min(100)) / 100.0).clamp(0.0, 1.0);
        unsafe {
            vol.SetMasterVolumeLevelScalar(scalar, std::ptr::null())
                .is_ok()
        }
    }

    pub fn toggle_mute(&self) -> bool {
        let Some(enumerator) = create_enumerator() else {
            return false;
        };
        let Some(vol) = default_volume_interface(&enumerator) else {
            return false;
        };
        unsafe {
            let Ok(muted) = vol.GetMute() else {
                return false;
            };
            vol.SetMute(!muted.as_bool(), std::ptr::null()).is_ok()
        }
    }

    pub fn set_default_output(&self, device_id: &str) -> bool {
        set_default_endpoint(device_id)
    }

    pub fn set_default_input(&self, device_id: &str) -> bool {
        set_default_endpoint(device_id)
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        if self.com_init {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn create_enumerator() -> Option<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok() }
}

fn default_volume_interface(enumerator: &IMMDeviceEnumerator) -> Option<IAudioEndpointVolume> {
    unsafe {
        let dev = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .or_else(|_| enumerator.GetDefaultAudioEndpoint(eRender, eConsole))
            .ok()?;
        dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()
    }
}

fn read_master_volume(enumerator: &IMMDeviceEnumerator) -> Option<(u8, bool)> {
    let vol = default_volume_interface(enumerator)?;
    unsafe {
        let scalar = vol.GetMasterVolumeLevelScalar().ok()?;
        let muted = vol.GetMute().ok()?.as_bool();
        let pct = clamp_volume_pct((scalar * 100.0).round() as i32);
        Some((pct, muted))
    }
}

fn pwstr_to_string_and_free(pwstr: PWSTR) -> Option<String> {
    if pwstr.is_null() {
        return None;
    }
    let s = unsafe { pwstr.to_string().ok() };
    unsafe {
        CoTaskMemFree(Some(pwstr.0 as *const c_void));
    }
    s
}

fn enum_devices(enumerator: &IMMDeviceEnumerator, flow: EDataFlow) -> Vec<AudioDevice> {
    let default_id = unsafe {
        enumerator
            .GetDefaultAudioEndpoint(flow, eMultimedia)
            .or_else(|_| enumerator.GetDefaultAudioEndpoint(flow, eConsole))
            .ok()
            .and_then(|d| d.GetId().ok())
            .and_then(pwstr_to_string_and_free)
            .unwrap_or_default()
    };

    let Ok(collection) = (unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) })
    else {
        return Vec::new();
    };
    let Ok(count) = (unsafe { collection.GetCount() }) else {
        return Vec::new();
    };

    let mut devices = Vec::with_capacity(count as usize);
    for i in 0..count {
        let Ok(dev) = (unsafe { collection.Item(i) }) else {
            continue;
        };
        let Some(id) = (unsafe { dev.GetId().ok() }).and_then(pwstr_to_string_and_free) else {
            continue;
        };
        let name = unsafe {
            dev.OpenPropertyStore(STGM_READ)
                .ok()
                .and_then(|store| store.GetValue(&PKEY_Device_FriendlyName).ok())
                .map(|prop| prop.to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("Device {}", i + 1))
        };
        devices.push(AudioDevice {
            is_default: !default_id.is_empty() && id == default_id,
            id,
            name,
        });
    }
    devices
}

fn set_default_endpoint(device_id: &str) -> bool {
    if device_id.is_empty() {
        return false;
    }
    let policy: IPolicyConfig =
        match unsafe { CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) } {
            Ok(p) => p,
            Err(_) => return false,
        };

    let wide: Vec<u16> = std::ffi::OsStr::new(device_id)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let ptr = PCWSTR(wide.as_ptr());

    unsafe {
        let r1 = policy.set_default_endpoint(ptr, eConsole);
        let r2 = policy.set_default_endpoint(ptr, eMultimedia);
        let r3 = policy.set_default_endpoint(ptr, eCommunications);
        r1.is_ok() || r2.is_ok() || r3.is_ok()
    }
}
