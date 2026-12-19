//! Built-in Audio backend: master volume, mute, device switching, and live peak
//! metering for the Audio tile.
//!
//! Spawns its lightweight worker thread lazily on first use (0 overhead when no
//! Audio tile is present in the layout).

use serde::{Deserialize, Serialize};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Number of recent peak samples kept for the Audio tile's live wave visual.
pub const WAVE_LEN: usize = 56;

const SLOW_POLL_INTERVAL: Duration = Duration::from_millis(1500);
const METER_POLL_INTERVAL: Duration = Duration::from_millis(38);
const OPTIMISTIC_HOLD: Duration = Duration::from_millis(250);

/// Settings for the built-in Audio tile (`[audio]` in `config.toml`).
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(default)]
pub struct AudioCfg {
    pub show_output: bool,
    pub show_input: bool,
    pub step: u8,
}

impl Default for AudioCfg {
    fn default() -> Self {
        Self {
            show_output: true,
            show_input: false,
            step: 5,
        }
    }
}

/// Clamp the volume step percentage to `1..=25`.
pub fn clamp_step(step: u8) -> u8 {
    step.clamp(1, 25)
}

/// Clamp a volume percentage to `0..=100`.
pub fn clamp_volume_pct(v: i32) -> u8 {
    v.clamp(0, 100) as u8
}

/// Clamp a volume scalar to `0.0..=1.0` (mapping non-finite values to `0.0`).
pub fn clamp_volume_scalar(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioSnapshot {
    pub available: bool,
    pub volume: f32,
    pub volume_pct: u8,
    pub muted: bool,
    pub output_devices: Vec<AudioDevice>,
    pub input_devices: Vec<AudioDevice>,
    pub status_note: String,
    pub wave: [f32; WAVE_LEN],
    pub wave_active: bool,
}

impl Default for AudioSnapshot {
    fn default() -> Self {
        Self {
            available: false,
            volume: 0.0,
            volume_pct: 0,
            muted: false,
            output_devices: Vec::new(),
            input_devices: Vec::new(),
            status_note: "Reading audio state...".into(),
            wave: [0.0; WAVE_LEN],
            wave_active: false,
        }
    }
}

/// Fixed-size ring buffer of smoothed audio peak samples (`0.0..=1.0`).
#[derive(Clone, Debug)]
pub struct WaveRing {
    buf: [f32; WAVE_LEN],
    head: usize,
    smoothed: f32,
}

impl Default for WaveRing {
    fn default() -> Self {
        Self {
            buf: [0.0; WAVE_LEN],
            head: 0,
            smoothed: 0.0,
        }
    }
}

impl WaveRing {
    /// Push a new raw peak reading (clamped to `0.0..=1.0`), applying fast
    /// attack / smooth release so the waveform looks lively yet clean.
    pub fn push(&mut self, raw_peak: f32) {
        let clamped = clamp_volume_scalar(raw_peak);
        let alpha = if clamped >= self.smoothed { 0.78 } else { 0.42 };
        let mut next = self.smoothed + (clamped - self.smoothed) * alpha;
        if next < 0.003 && clamped < 0.003 {
            next = 0.0;
        }
        self.smoothed = next.clamp(0.0, 1.0);
        self.buf[self.head] = self.smoothed;
        self.head = (self.head + 1) % WAVE_LEN;
    }

    /// Return all samples ordered oldest -> newest.
    pub fn ordered(&self) -> [f32; WAVE_LEN] {
        let mut out = [0.0; WAVE_LEN];
        let tail = WAVE_LEN - self.head;
        out[..tail].copy_from_slice(&self.buf[self.head..]);
        out[tail..].copy_from_slice(&self.buf[..self.head]);
        out
    }

    /// True while any sample in the ring buffer is still above silence.
    pub fn is_active(&self) -> bool {
        self.buf.iter().any(|&v| v > 0.003)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct WorkerOpts {
    active: bool,
    show_output: bool,
    show_input: bool,
    want_meter: bool,
}

impl Default for WorkerOpts {
    fn default() -> Self {
        Self {
            active: false,
            show_output: true,
            show_input: false,
            want_meter: false,
        }
    }
}

enum AudioCmd {
    SetVolume(f32),
    StepVolume(i32),
    ToggleMute,
    SetOutput(String),
    SetInput(String),
    Refresh,
    UpdateOpts(WorkerOpts),
    Shutdown,
}

#[derive(Default)]
struct Shared {
    snap: AudioSnapshot,
    ctx: Option<egui::Context>,
    want_meter: bool,
    optimistic_until: Option<Instant>,
}

struct AudioHost {
    shared: Arc<Mutex<Shared>>,
    tx: Option<mpsc::Sender<AudioCmd>>,
    opts: WorkerOpts,
}

static HOST: OnceLock<Mutex<AudioHost>> = OnceLock::new();

fn host() -> std::sync::MutexGuard<'static, AudioHost> {
    HOST.get_or_init(|| {
        Mutex::new(AudioHost {
            shared: Arc::new(Mutex::new(Shared::default())),
            tx: None,
            opts: WorkerOpts::default(),
        })
    })
    .lock()
    .unwrap_or_else(|e| e.into_inner())
}

fn ensure_worker(h: &mut AudioHost) -> mpsc::Sender<AudioCmd> {
    if let Some(tx) = &h.tx {
        return tx.clone();
    }
    let (tx, rx) = mpsc::channel();
    let shared = Arc::clone(&h.shared);
    let _ = std::thread::Builder::new()
        .name("mapulse-audio".into())
        .spawn(move || worker_loop(rx, shared));
    h.tx = Some(tx.clone());
    tx
}

/// Sync the background audio worker with visibility, tile presence, and config.
/// Spawns nothing until `want` becomes true.
pub fn sync(ctx: &egui::Context, active: bool, want: bool, cfg: &AudioCfg) {
    let mut h = host();
    let want_meter = {
        let mut s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
        if s.ctx.is_none() {
            s.ctx = Some(ctx.clone());
        }
        let wm = s.want_meter;
        // Reset per-frame flag; tiles::audio::paint sets it back to true when
        // an Audio tile with enough vertical room for waves is painted.
        s.want_meter = false;
        wm
    };

    let next = WorkerOpts {
        active: active && want,
        show_output: cfg.show_output,
        show_input: cfg.show_input,
        want_meter: active && want && want_meter,
    };

    if !want && h.tx.is_none() {
        return;
    }

    let tx = if want {
        Some(ensure_worker(&mut h))
    } else {
        h.tx.clone()
    };

    if next != h.opts {
        h.opts = next;
        if let Some(tx) = tx {
            let _ = tx.send(AudioCmd::UpdateOpts(next));
        }
    }
}

/// Tell the audio worker whether at least one Audio tile currently has enough
/// vertical space to display live audio waves.
pub fn set_want_meter(want: bool) {
    if !want {
        return;
    }
    let h = host();
    let mut s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
    s.want_meter = true;
}

/// Return the latest audio snapshot for painting.
pub fn snap() -> AudioSnapshot {
    let h = host();
    let s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
    s.snap.clone()
}

/// Set master output volume (`0.0..=1.0`) with instant optimistic UI update.
pub fn set_volume(frac: f32) {
    let frac = clamp_volume_scalar(frac);
    let pct = clamp_volume_pct((frac * 100.0).round() as i32);
    let mut h = host();
    {
        let mut s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
        s.snap.volume = frac;
        s.snap.volume_pct = pct;
        s.optimistic_until = Some(Instant::now() + OPTIMISTIC_HOLD);
        if let Some(ctx) = &s.ctx {
            ctx.request_repaint();
        }
    }
    let tx = ensure_worker(&mut h);
    let _ = tx.send(AudioCmd::SetVolume(frac));
}

/// Step master output volume by `delta_pct` (e.g. `+5` or `-5`).
pub fn step_volume(delta_pct: i32) {
    let mut h = host();
    let next_frac = {
        let mut s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
        let next_pct = clamp_volume_pct(i32::from(s.snap.volume_pct) + delta_pct);
        let frac = f32::from(next_pct) / 100.0;
        s.snap.volume = frac;
        s.snap.volume_pct = next_pct;
        s.optimistic_until = Some(Instant::now() + OPTIMISTIC_HOLD);
        if let Some(ctx) = &s.ctx {
            ctx.request_repaint();
        }
        frac
    };
    let _ = next_frac;
    let tx = ensure_worker(&mut h);
    let _ = tx.send(AudioCmd::StepVolume(delta_pct));
}

/// Toggle master output mute.
pub fn toggle_mute() {
    let mut h = host();
    {
        let mut s = h.shared.lock().unwrap_or_else(|e| e.into_inner());
        s.snap.muted = !s.snap.muted;
        if let Some(ctx) = &s.ctx {
            ctx.request_repaint();
        }
    }
    let tx = ensure_worker(&mut h);
    let _ = tx.send(AudioCmd::ToggleMute);
}

/// Switch default playback (output) device.
pub fn set_output(device_id: String) {
    let mut h = host();
    let tx = ensure_worker(&mut h);
    let _ = tx.send(AudioCmd::SetOutput(device_id));
}

/// Switch default recording (input) device.
pub fn set_input(device_id: String) {
    let mut h = host();
    let tx = ensure_worker(&mut h);
    let _ = tx.send(AudioCmd::SetInput(device_id));
}

/// Request an immediate refresh from the audio backend.
#[allow(dead_code)]
pub fn refresh() {
    let h = host();
    if let Some(tx) = &h.tx {
        let _ = tx.send(AudioCmd::Refresh);
    }
}

/// Stop the background worker cleanly on app exit.
pub fn shutdown() {
    let mut h = host();
    if let Some(tx) = h.tx.take() {
        let _ = tx.send(AudioCmd::Shutdown);
    }
}

fn worker_loop(rx: mpsc::Receiver<AudioCmd>, shared: Arc<Mutex<Shared>>) {
    let mut backend = platform::Backend::new();
    let mut opts = WorkerOpts::default();
    let mut ring = WaveRing::default();
    let mut last_slow = Instant::now() - SLOW_POLL_INTERVAL;
    let mut last_meter = Instant::now() - METER_POLL_INTERVAL;
    let mut last_available = false;
    let mut last_muted = false;

    let publish_full = |snap: AudioSnapshot, ring: &WaveRing, keep_optimistic: bool| {
        let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
        let mut merged = snap;
        merged.wave = ring.ordered();
        merged.wave_active = ring.is_active();
        if keep_optimistic
            && s.optimistic_until
                .is_some_and(|until| Instant::now() < until)
        {
            merged.volume = s.snap.volume;
            merged.volume_pct = s.snap.volume_pct;
        }
        let changed = merged != s.snap;
        s.snap = merged;
        if changed && let Some(ctx) = &s.ctx {
            ctx.request_repaint();
        }
    };

    let publish_wave = |ring: &WaveRing| {
        let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
        s.snap.wave = ring.ordered();
        let active = ring.is_active();
        let was_active = s.snap.wave_active;
        s.snap.wave_active = active;
        if (active || was_active)
            && let Some(ctx) = &s.ctx
        {
            ctx.request_repaint();
        }
    };

    loop {
        let meter_running =
            opts.active && opts.want_meter && last_available && (!last_muted || ring.is_active());

        let msg = if opts.active {
            let wait_slow = SLOW_POLL_INTERVAL.saturating_sub(last_slow.elapsed());
            let wait = if meter_running {
                wait_slow.min(METER_POLL_INTERVAL.saturating_sub(last_meter.elapsed()))
            } else {
                wait_slow
            };
            match rx.recv_timeout(wait) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(m) => Some(m),
                Err(_) => break,
            }
        };

        if let Some(cmd) = msg {
            match cmd {
                AudioCmd::Shutdown => break,
                AudioCmd::UpdateOpts(next) => {
                    let became_active = next.active && !opts.active;
                    let devs_changed =
                        next.show_output != opts.show_output || next.show_input != opts.show_input;
                    opts = next;
                    if opts.active && (became_active || devs_changed) {
                        let snap = backend.snapshot(opts.show_output, opts.show_input);
                        last_available = snap.available;
                        last_muted = snap.muted;
                        last_slow = Instant::now();
                        publish_full(snap, &ring, false);
                    }
                }
                AudioCmd::SetVolume(mut frac) => {
                    // Coalesce bursty drag updates so we only apply the latest value.
                    let mut trailing: Option<AudioCmd> = None;
                    while let Ok(next) = rx.try_recv() {
                        match next {
                            AudioCmd::SetVolume(v) => frac = v,
                            other => {
                                trailing = Some(other);
                                break;
                            }
                        }
                    }
                    let frac = clamp_volume_scalar(frac);
                    let _ = backend.set_volume_scalar(frac);
                    {
                        let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
                        s.snap.volume = frac;
                        s.snap.volume_pct = clamp_volume_pct((frac * 100.0).round() as i32);
                        s.optimistic_until = None;
                        if let Some(ctx) = &s.ctx {
                            ctx.request_repaint();
                        }
                    }
                    if let Some(other) = trailing {
                        match other {
                            AudioCmd::Shutdown => break,
                            AudioCmd::ToggleMute => {
                                let _ = backend.toggle_mute();
                                let snap = backend.snapshot(opts.show_output, opts.show_input);
                                last_available = snap.available;
                                last_muted = snap.muted;
                                last_slow = Instant::now();
                                publish_full(snap, &ring, false);
                            }
                            AudioCmd::SetOutput(id) => {
                                let _ = backend.set_default_output(&id);
                                let snap = backend.snapshot(opts.show_output, opts.show_input);
                                last_available = snap.available;
                                last_muted = snap.muted;
                                last_slow = Instant::now();
                                publish_full(snap, &ring, false);
                            }
                            AudioCmd::SetInput(id) => {
                                let _ = backend.set_default_input(&id);
                                let snap = backend.snapshot(opts.show_output, opts.show_input);
                                last_available = snap.available;
                                last_muted = snap.muted;
                                last_slow = Instant::now();
                                publish_full(snap, &ring, false);
                            }
                            AudioCmd::UpdateOpts(next) => opts = next,
                            AudioCmd::StepVolume(delta) => {
                                let cur = backend.snapshot(false, false);
                                if cur.available {
                                    let next_pct =
                                        clamp_volume_pct(i32::from(cur.volume_pct) + delta);
                                    let _ = backend.set_volume_scalar(f32::from(next_pct) / 100.0);
                                }
                            }
                            AudioCmd::Refresh => {
                                let snap = backend.snapshot(opts.show_output, opts.show_input);
                                last_available = snap.available;
                                last_muted = snap.muted;
                                last_slow = Instant::now();
                                publish_full(snap, &ring, false);
                            }
                            AudioCmd::SetVolume(_) => {}
                        }
                    }
                }
                AudioCmd::StepVolume(delta) => {
                    let cur = backend.snapshot(false, false);
                    if cur.available {
                        let next_pct = clamp_volume_pct(i32::from(cur.volume_pct) + delta);
                        let _ = backend.set_volume_scalar(f32::from(next_pct) / 100.0);
                    }
                    let snap = backend.snapshot(opts.show_output, opts.show_input);
                    last_available = snap.available;
                    last_muted = snap.muted;
                    last_slow = Instant::now();
                    publish_full(snap, &ring, false);
                }
                AudioCmd::ToggleMute => {
                    let _ = backend.toggle_mute();
                    let snap = backend.snapshot(opts.show_output, opts.show_input);
                    last_available = snap.available;
                    last_muted = snap.muted;
                    last_slow = Instant::now();
                    publish_full(snap, &ring, false);
                }
                AudioCmd::SetOutput(id) => {
                    let _ = backend.set_default_output(&id);
                    let snap = backend.snapshot(opts.show_output, opts.show_input);
                    last_available = snap.available;
                    last_muted = snap.muted;
                    last_slow = Instant::now();
                    publish_full(snap, &ring, false);
                }
                AudioCmd::SetInput(id) => {
                    let _ = backend.set_default_input(&id);
                    let snap = backend.snapshot(opts.show_output, opts.show_input);
                    last_available = snap.available;
                    last_muted = snap.muted;
                    last_slow = Instant::now();
                    publish_full(snap, &ring, false);
                }
                AudioCmd::Refresh => {
                    let snap = backend.snapshot(opts.show_output, opts.show_input);
                    last_available = snap.available;
                    last_muted = snap.muted;
                    last_slow = Instant::now();
                    publish_full(snap, &ring, false);
                }
            }
            continue;
        }

        if !opts.active {
            continue;
        }

        if last_slow.elapsed() >= SLOW_POLL_INTERVAL {
            let snap = backend.snapshot(opts.show_output, opts.show_input);
            last_available = snap.available;
            last_muted = snap.muted;
            last_slow = Instant::now();
            publish_full(snap, &ring, true);
        }

        if opts.want_meter
            && last_available
            && last_meter.elapsed() >= METER_POLL_INTERVAL
            && (!last_muted || ring.is_active())
        {
            last_meter = Instant::now();
            let peak = if last_muted {
                0.0
            } else {
                backend.sample_peak().unwrap_or(0.0)
            };
            ring.push(peak);
            publish_wave(&ring);
        }
    }
}

// =========================================================================
// Platform backends
// =========================================================================

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
    use windows::Win32::Media::Audio::{
        DEVICE_STATE_ACTIVE, EDataFlow, ERole, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture,
        eCommunications, eConsole, eMultimedia, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize, STGM_READ,
    };
    use windows::core::{GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR};

    use super::{AudioDevice, AudioSnapshot, clamp_volume_pct, clamp_volume_scalar};

    const CLSID_POLICY_CONFIG_CLIENT: GUID =
        GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

    #[repr(C)]
    struct IPolicyConfigVtbl {
        _query_interface: *const c_void,
        _add_ref: *const c_void,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        _reserved: [*const c_void; 10],
        set_default_endpoint: unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT,
    }

    pub struct Backend {
        com_init: bool,
        meter: Option<IAudioMeterInformation>,
        meter_dev_id: String,
    }

    impl Backend {
        pub fn new() -> Self {
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            Self {
                com_init: hr.is_ok(),
                meter: None,
                meter_dev_id: String::new(),
            }
        }

        pub fn snapshot(&mut self, include_output: bool, include_input: bool) -> AudioSnapshot {
            let Some(enumerator) = create_enumerator() else {
                self.meter = None;
                return AudioSnapshot {
                    available: false,
                    status_note: "Audio service unavailable".into(),
                    ..Default::default()
                };
            };

            let Some((volume, volume_pct, muted, def_id)) = read_master_volume(&enumerator) else {
                self.meter = None;
                return AudioSnapshot {
                    available: false,
                    status_note: "No active playback device".into(),
                    ..Default::default()
                };
            };

            if self.meter.is_none() || self.meter_dev_id != def_id {
                self.meter = default_meter_interface(&enumerator);
                self.meter_dev_id = def_id;
            }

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
                volume,
                volume_pct,
                muted,
                output_devices,
                input_devices,
                status_note: String::new(),
                ..Default::default()
            }
        }

        pub fn sample_peak(&mut self) -> Option<f32> {
            if self.meter.is_none() {
                let enumerator = create_enumerator()?;
                self.meter = default_meter_interface(&enumerator);
            }
            let meter = self.meter.as_ref()?;
            match unsafe { meter.GetPeakValue() } {
                Ok(v) => Some(clamp_volume_scalar(v)),
                Err(_) => {
                    self.meter = None;
                    None
                }
            }
        }

        pub fn set_volume_scalar(&self, frac: f32) -> bool {
            let Some(enumerator) = create_enumerator() else {
                return false;
            };
            let Some(vol) = default_volume_interface(&enumerator) else {
                return false;
            };
            let scalar = clamp_volume_scalar(frac);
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

        pub fn set_default_output(&mut self, device_id: &str) -> bool {
            let ok = set_default_endpoint(device_id);
            if ok {
                self.meter = None;
                self.meter_dev_id.clear();
            }
            ok
        }

        pub fn set_default_input(&self, device_id: &str) -> bool {
            set_default_endpoint(device_id)
        }
    }

    impl Drop for Backend {
        fn drop(&mut self) {
            self.meter = None;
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

    fn default_meter_interface(enumerator: &IMMDeviceEnumerator) -> Option<IAudioMeterInformation> {
        unsafe {
            let dev = enumerator
                .GetDefaultAudioEndpoint(eRender, eMultimedia)
                .or_else(|_| enumerator.GetDefaultAudioEndpoint(eRender, eConsole))
                .ok()?;
            dev.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None)
                .ok()
        }
    }

    fn read_master_volume(enumerator: &IMMDeviceEnumerator) -> Option<(f32, u8, bool, String)> {
        unsafe {
            let dev = enumerator
                .GetDefaultAudioEndpoint(eRender, eMultimedia)
                .or_else(|_| enumerator.GetDefaultAudioEndpoint(eRender, eConsole))
                .ok()?;
            let def_id = dev
                .GetId()
                .ok()
                .and_then(pwstr_to_string_and_free)
                .unwrap_or_default();
            let vol = dev
                .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
                .ok()?;
            let scalar = clamp_volume_scalar(vol.GetMasterVolumeLevelScalar().ok()?);
            let muted = vol.GetMute().ok()?.as_bool();
            let pct = clamp_volume_pct((scalar * 100.0).round() as i32);
            Some((scalar, pct, muted, def_id))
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
        let unk: IUnknown =
            match unsafe { CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) } {
                Ok(u) => u,
                Err(_) => return false,
            };
        let mut raw: *mut c_void = std::ptr::null_mut();
        if unsafe { unk.query(&IID_POLICY_CONFIG, &mut raw) }.is_err() || raw.is_null() {
            return false;
        }

        let wide: Vec<u16> = std::ffi::OsStr::new(device_id)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let ptr = PCWSTR(wide.as_ptr());

        unsafe {
            let vtbl = *(raw as *const *const IPolicyConfigVtbl);
            let set_fn = (*vtbl).set_default_endpoint;
            let r1 = set_fn(raw, ptr, eConsole);
            let r2 = set_fn(raw, ptr, eMultimedia);
            let r3 = set_fn(raw, ptr, eCommunications);
            ((*vtbl).release)(raw);
            r1.is_ok() || r2.is_ok() || r3.is_ok()
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::process::Command;

    use super::parse::{
        parse_pactl_devices, parse_pactl_mute, parse_pactl_short_devices, parse_pactl_volume,
        parse_wpctl_status, parse_wpctl_volume,
    };
    use super::{AudioSnapshot, clamp_volume_pct, clamp_volume_scalar};

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Tool {
        Wpctl,
        Pactl,
        None,
    }

    pub struct Backend {
        tool: Tool,
    }

    impl Backend {
        pub fn new() -> Self {
            Self {
                tool: detect_tool(),
            }
        }

        pub fn snapshot(&mut self, include_output: bool, include_input: bool) -> AudioSnapshot {
            match self.tool {
                Tool::Wpctl => snapshot_wpctl(include_output, include_input),
                Tool::Pactl => snapshot_pactl(include_output, include_input),
                Tool::None => AudioSnapshot {
                    available: false,
                    status_note: "wpctl / pactl not found".into(),
                    ..Default::default()
                },
            }
        }

        pub fn sample_peak(&mut self) -> Option<f32> {
            // Avoid spawning heavy subprocesses at 25 Hz on Linux.
            None
        }

        pub fn set_volume_scalar(&self, frac: f32) -> bool {
            let pct = clamp_volume_pct((clamp_volume_scalar(frac) * 100.0).round() as i32);
            let arg = format!("{pct}%");
            match self.tool {
                Tool::Wpctl => run_ok("wpctl", &["set-volume", "@DEFAULT_AUDIO_SINK@", &arg]),
                Tool::Pactl => run_ok("pactl", &["set-sink-volume", "@DEFAULT_SINK@", &arg]),
                Tool::None => false,
            }
        }

        pub fn toggle_mute(&self) -> bool {
            match self.tool {
                Tool::Wpctl => run_ok("wpctl", &["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"]),
                Tool::Pactl => run_ok("pactl", &["set-sink-mute", "@DEFAULT_SINK@", "toggle"]),
                Tool::None => false,
            }
        }

        pub fn set_default_output(&mut self, device_id: &str) -> bool {
            if device_id.is_empty() {
                return false;
            }
            match self.tool {
                Tool::Wpctl => run_ok("wpctl", &["set-default", device_id]),
                Tool::Pactl => run_ok("pactl", &["set-default-sink", device_id]),
                Tool::None => false,
            }
        }

        pub fn set_default_input(&self, device_id: &str) -> bool {
            if device_id.is_empty() {
                return false;
            }
            match self.tool {
                Tool::Wpctl => run_ok("wpctl", &["set-default", device_id]),
                Tool::Pactl => run_ok("pactl", &["set-default-source", device_id]),
                Tool::None => false,
            }
        }
    }

    fn detect_tool() -> Tool {
        if run_output("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"]).is_some() {
            return Tool::Wpctl;
        }
        if run_output("pactl", &["get-sink-volume", "@DEFAULT_SINK@"]).is_some() {
            return Tool::Pactl;
        }
        if run_ok("wpctl", &["--version"]) {
            return Tool::Wpctl;
        }
        if run_ok("pactl", &["--version"]) {
            return Tool::Pactl;
        }
        Tool::None
    }

    fn run_output(cmd: &str, args: &[&str]) -> Option<String> {
        let out = Command::new(cmd).args(args).output().ok()?;
        if !out.status.success() {
            return None;
        }
        String::from_utf8(out.stdout).ok()
    }

    fn run_ok(cmd: &str, args: &[&str]) -> bool {
        Command::new(cmd)
            .args(args)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn snapshot_wpctl(include_output: bool, include_input: bool) -> AudioSnapshot {
        let Some(vol_out) = run_output("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"]) else {
            return AudioSnapshot {
                available: false,
                status_note: "No active audio sink".into(),
                ..Default::default()
            };
        };
        let Some((volume_pct, muted)) = parse_wpctl_volume(&vol_out) else {
            return AudioSnapshot {
                available: false,
                status_note: "Could not read volume".into(),
                ..Default::default()
            };
        };

        let (output_devices, input_devices) = if include_output || include_input {
            let (sinks, sources) = run_output("wpctl", &["status"])
                .map(|s| parse_wpctl_status(&s))
                .unwrap_or_default();
            (
                if include_output { sinks } else { Vec::new() },
                if include_input { sources } else { Vec::new() },
            )
        } else {
            (Vec::new(), Vec::new())
        };

        AudioSnapshot {
            available: true,
            volume: f32::from(volume_pct) / 100.0,
            volume_pct,
            muted,
            output_devices,
            input_devices,
            status_note: String::new(),
            ..Default::default()
        }
    }

    fn snapshot_pactl(include_output: bool, include_input: bool) -> AudioSnapshot {
        let Some(vol_out) = run_output("pactl", &["get-sink-volume", "@DEFAULT_SINK@"]) else {
            return AudioSnapshot {
                available: false,
                status_note: "No active audio sink".into(),
                ..Default::default()
            };
        };
        let Some(volume_pct) = parse_pactl_volume(&vol_out) else {
            return AudioSnapshot {
                available: false,
                status_note: "Could not read volume".into(),
                ..Default::default()
            };
        };
        let muted = run_output("pactl", &["get-sink-mute", "@DEFAULT_SINK@"])
            .and_then(|s| parse_pactl_mute(&s))
            .unwrap_or(false);

        let output_devices = if include_output {
            let def = run_output("pactl", &["get-default-sink"])
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            run_output("pactl", &["list", "sinks"])
                .map(|s| parse_pactl_devices(&s, &def, false))
                .filter(|v| !v.is_empty())
                .or_else(|| {
                    run_output("pactl", &["list", "short", "sinks"])
                        .map(|s| parse_pactl_short_devices(&s, &def, false))
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let input_devices = if include_input {
            let def = run_output("pactl", &["get-default-source"])
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            run_output("pactl", &["list", "sources"])
                .map(|s| parse_pactl_devices(&s, &def, true))
                .filter(|v| !v.is_empty())
                .or_else(|| {
                    run_output("pactl", &["list", "short", "sources"])
                        .map(|s| parse_pactl_short_devices(&s, &def, true))
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        AudioSnapshot {
            available: true,
            volume: f32::from(volume_pct) / 100.0,
            volume_pct,
            muted,
            output_devices,
            input_devices,
            status_note: String::new(),
            ..Default::default()
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    use super::AudioSnapshot;

    pub struct Backend;

    impl Backend {
        pub fn new() -> Self {
            Self
        }
        pub fn snapshot(&mut self, _include_output: bool, _include_input: bool) -> AudioSnapshot {
            AudioSnapshot {
                available: false,
                status_note: "Audio control unsupported on this platform".into(),
                ..Default::default()
            }
        }
        pub fn sample_peak(&mut self) -> Option<f32> {
            None
        }
        pub fn set_volume_scalar(&self, _frac: f32) -> bool {
            false
        }
        pub fn toggle_mute(&self) -> bool {
            false
        }
        pub fn set_default_output(&mut self, _device_id: &str) -> bool {
            false
        }
        pub fn set_default_input(&self, _device_id: &str) -> bool {
            false
        }
    }
}

// =========================================================================
// Target-independent Linux wpctl / pactl parsers (always unit-tested)
// =========================================================================

#[allow(dead_code)]
pub mod parse {
    use super::{AudioDevice, clamp_volume_pct};

    pub fn parse_wpctl_volume(output: &str) -> Option<(u8, bool)> {
        let line = output.lines().find(|l| l.contains("Volume:"))?;
        let muted = line.contains("[MUTED]");
        let after = line.split("Volume:").nth(1)?.trim();
        let num_str = after.split_whitespace().next()?;
        let val: f32 = num_str.parse().ok()?;
        let pct = clamp_volume_pct((val * 100.0).round() as i32);
        Some((pct, muted))
    }

    pub fn parse_wpctl_status(output: &str) -> (Vec<AudioDevice>, Vec<AudioDevice>) {
        let mut sinks = Vec::new();
        let mut sources = Vec::new();
        let mut in_audio = false;
        let mut subsection = "";

        for raw in output.lines() {
            if raw.trim().is_empty() {
                continue;
            }
            if !raw.starts_with(char::is_whitespace) {
                in_audio = raw.trim() == "Audio";
                subsection = "";
                continue;
            }
            if !in_audio {
                continue;
            }

            let stripped = strip_tree_prefix(raw);
            if stripped.is_empty() {
                continue;
            }

            if let Some(header) = stripped.strip_suffix(':') {
                let h = header.trim();
                if matches!(
                    h,
                    "Devices"
                        | "Sinks"
                        | "Sources"
                        | "Filters"
                        | "Streams"
                        | "Sink endpoints"
                        | "Source endpoints"
                ) {
                    subsection = h;
                    continue;
                }
            }

            if subsection != "Sinks" && subsection != "Sources" {
                continue;
            }

            if let Some(dev) = parse_wpctl_node_line(stripped) {
                if subsection == "Sinks" {
                    sinks.push(dev);
                } else {
                    sources.push(dev);
                }
            }
        }

        (sinks, sources)
    }

    fn strip_tree_prefix(line: &str) -> &str {
        line.trim_start_matches(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '\u{2502}' | '\u{251C}' | '\u{2514}' | '\u{2500}' | '|' | '+' | '-'
                )
        })
    }

    fn parse_wpctl_node_line(line: &str) -> Option<AudioDevice> {
        let (is_default, rest) = if let Some(r) = line.strip_prefix('*') {
            (true, r.trim_start())
        } else {
            (false, line.trim_start())
        };
        let dot = rest.find('.')?;
        let id = rest[..dot].trim();
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let after_dot = rest[dot + 1..].trim();
        let name = match after_dot.find("[vol:") {
            Some(idx) => after_dot[..idx].trim(),
            None => after_dot.trim(),
        };
        if name.is_empty() {
            return None;
        }
        Some(AudioDevice {
            id: id.to_string(),
            name: name.to_string(),
            is_default,
        })
    }

    pub fn parse_pactl_volume(output: &str) -> Option<u8> {
        for token in output.split_whitespace() {
            if let Some(num) = token.strip_suffix('%')
                && let Ok(v) = num.parse::<i32>()
            {
                return Some(clamp_volume_pct(v));
            }
        }
        None
    }

    pub fn parse_pactl_mute(output: &str) -> Option<bool> {
        let lower = output.to_ascii_lowercase();
        if lower.contains("yes") {
            Some(true)
        } else if lower.contains("no") {
            Some(false)
        } else {
            None
        }
    }

    pub fn parse_pactl_devices(
        output: &str,
        default_name: &str,
        skip_monitors: bool,
    ) -> Vec<AudioDevice> {
        let mut devices = Vec::new();
        let mut cur_name: Option<String> = None;
        let mut cur_desc: Option<String> = None;

        let flush = |devices: &mut Vec<AudioDevice>,
                     cur_name: &mut Option<String>,
                     cur_desc: &mut Option<String>| {
            if let Some(name) = cur_name.take() {
                let desc = cur_desc.take().unwrap_or_else(|| name.clone());
                if !(skip_monitors && name.ends_with(".monitor")) {
                    devices.push(AudioDevice {
                        is_default: !default_name.is_empty() && name == default_name,
                        id: name,
                        name: desc,
                    });
                }
            } else {
                cur_desc.take();
            }
        };

        for raw in output.lines() {
            let trimmed = raw.trim();
            if raw.starts_with("Sink #") || raw.starts_with("Source #") {
                flush(&mut devices, &mut cur_name, &mut cur_desc);
                continue;
            }
            if let Some(val) = trimmed.strip_prefix("Name:") {
                cur_name = Some(val.trim().to_string());
            } else if let Some(val) = trimmed.strip_prefix("Description:") {
                cur_desc = Some(val.trim().to_string());
            }
        }
        flush(&mut devices, &mut cur_name, &mut cur_desc);

        devices
    }

    pub fn parse_pactl_short_devices(
        output: &str,
        default_name: &str,
        skip_monitors: bool,
    ) -> Vec<AudioDevice> {
        let mut devices = Vec::new();
        for line in output.lines() {
            let mut cols = line.split('\t');
            let _idx = cols.next();
            if let Some(name) = cols.next().map(str::trim).filter(|s| !s.is_empty()) {
                if skip_monitors && name.ends_with(".monitor") {
                    continue;
                }
                devices.push(AudioDevice {
                    is_default: !default_name.is_empty() && name == default_name,
                    id: name.to_string(),
                    name: name.to_string(),
                });
            }
        }
        devices
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_cfg_defaults_and_step_clamping() {
        let cfg = AudioCfg::default();
        assert!(cfg.show_output);
        assert!(!cfg.show_input);
        assert_eq!(cfg.step, 5);
        assert_eq!(clamp_step(0), 1);
        assert_eq!(clamp_step(1), 1);
        assert_eq!(clamp_step(10), 10);
        assert_eq!(clamp_step(25), 25);
        assert_eq!(clamp_step(99), 25);
    }

    #[test]
    fn volume_scalar_and_pct_clamping() {
        assert_eq!(clamp_volume_pct(-10), 0);
        assert_eq!(clamp_volume_pct(50), 50);
        assert_eq!(clamp_volume_pct(150), 100);
        assert_eq!(clamp_volume_scalar(-0.5), 0.0);
        assert_eq!(clamp_volume_scalar(0.42), 0.42);
        assert_eq!(clamp_volume_scalar(1.7), 1.0);
        assert_eq!(clamp_volume_scalar(f32::NAN), 0.0);
        assert_eq!(clamp_volume_scalar(f32::INFINITY), 0.0);
    }

    #[test]
    fn wave_ring_clamping_ordering_and_decay() {
        let mut ring = WaveRing::default();
        assert!(!ring.is_active());

        // Clamps out-of-range & non-finite peaks cleanly.
        ring.push(f32::NAN);
        assert!(!ring.is_active());
        ring.push(2.5);
        assert!(ring.is_active());
        let after_peak = ring.ordered();
        assert!(after_peak[WAVE_LEN - 1] > 0.7 && after_peak[WAVE_LEN - 1] <= 1.0);

        // Decays smoothly to zero on silence.
        for _ in 0..(WAVE_LEN + 20) {
            ring.push(0.0);
        }
        assert!(!ring.is_active());
        assert_eq!(ring.ordered(), [0.0; WAVE_LEN]);
    }

    #[test]
    fn wpctl_and_pactl_parsers() {
        assert_eq!(
            parse::parse_wpctl_volume("Volume: 0.65\n"),
            Some((65, false))
        );
        assert_eq!(
            parse::parse_wpctl_volume("Volume: 0.40 [MUTED]\n"),
            Some((40, true))
        );
        assert_eq!(
            parse::parse_pactl_volume("Volume: front-left: 42598 /  65% / -11.24 dB"),
            Some(65)
        );
        assert_eq!(parse::parse_pactl_mute("Mute: yes\n"), Some(true));
        assert_eq!(parse::parse_pactl_mute("Mute: no\n"), Some(false));

        let sample = "Audio
 ├─ Sinks:
 │  *   47. Speakers (EDIFIER QR65) [vol: 0.50]
 │      53. HDMI Audio              [vol: 1.00]
 ├─ Sources:
 │  *   55. USB Microphone          [vol: 0.90]
";
        let (sinks, sources) = parse::parse_wpctl_status(sample);
        assert_eq!(sinks.len(), 2);
        assert!(sinks[0].is_default);
        assert_eq!(sinks[0].id, "47");
        assert_eq!(sources.len(), 1);
        assert!(sources[0].is_default);
    }
}
