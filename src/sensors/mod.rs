//! Sensor model, the sampling thread and the backends that feed it.
//!
//! Design: one background thread owns every backend. It sleeps on a condvar
//! while the window is hidden/minimised (zero CPU, zero sensor I/O) and polls
//! all backends once per refresh interval while visible. Backends push values
//! into a reusable [`Batch`] (no allocations in steady state), which is merged
//! into the shared [`Store`] under a short lock.

#[cfg(windows)]
pub mod hwinfo;
#[cfg(windows)]
pub mod lhm;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(windows)]
pub mod native;
pub mod nvml;
pub mod sim;
#[cfg(windows)]
pub mod sysinfo;
#[cfg(target_os = "linux")]
use linux as sysinfo;

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub const HIST: usize = 120;
const RECENT: usize = 24;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Default)]
pub enum Kind {
    Temperature,
    Fan,
    Load,
    Clock,
    Power,
    Voltage,
    Current,
    /// bytes
    Data,
    /// bytes per second
    Throughput,
    /// fan control %
    Control,
    /// seconds
    Duration,
    /// free-form unit (see Sensor::unit)
    #[default]
    Other,
}

/// Well known, source independent metrics. Tiles use these so the default
/// layout works no matter which backend supplied the value.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[repr(usize)]
pub enum Role {
    CpuLoad,
    CpuTemp,
    CpuClock,
    CpuPower,
    CpuFan,
    GpuLoad,
    GpuTemp,
    GpuHotspot,
    GpuMemTemp,
    GpuClock,
    GpuMemClock,
    GpuPower,
    GpuFanRpm,
    GpuFanPct,
    GpuVramUsed,
    GpuVramTotal,
    GpuMemCtrlLoad,
    RamLoad,
    RamUsed,
    RamTotal,
    CommitUsed,
    CommitLimit,
    NetDown,
    NetUp,
    DiskRead,
    DiskWrite,
    DiskActive,
    MbTemp,
    Uptime,
    Processes,
    Threads,
    /// CPU core voltage (board-measured Vcore preferred)
    CpuVcore,
    GpuVoltage,
    GpuPowerLimit,
    /// bit set of active GPU clock limiters, see `limits` (NVML)
    GpuLimits,
    /// performance state number (0 = P0)
    GpuPState,
    /// configured memory speed in MT/s (SMBIOS)
    RamSpeed,
    /// DRAM power where the CPU reports it
    DramPower,
}

/// Bits of the `GpuLimits` value: what is holding the GPU clock back.
pub mod limits {
    pub const POWER: u32 = 1;
    pub const THERMAL: u32 = 2;
    /// hardware slowdown (power brake, external signal)
    pub const HW: u32 = 4;
    pub const IDLE: u32 = 8;
}

pub const ROLES: &[(Role, &str)] = &[
    (Role::CpuLoad, "cpu.load"),
    (Role::CpuTemp, "cpu.temp"),
    (Role::CpuClock, "cpu.clock"),
    (Role::CpuPower, "cpu.power"),
    (Role::CpuFan, "cpu.fan"),
    (Role::GpuLoad, "gpu.load"),
    (Role::GpuTemp, "gpu.temp"),
    (Role::GpuHotspot, "gpu.hotspot"),
    (Role::GpuMemTemp, "gpu.memtemp"),
    (Role::GpuClock, "gpu.clock"),
    (Role::GpuMemClock, "gpu.memclock"),
    (Role::GpuPower, "gpu.power"),
    (Role::GpuFanRpm, "gpu.fan.rpm"),
    (Role::GpuFanPct, "gpu.fan.pct"),
    (Role::GpuVramUsed, "gpu.vram.used"),
    (Role::GpuVramTotal, "gpu.vram.total"),
    (Role::GpuMemCtrlLoad, "gpu.memctrl"),
    (Role::RamLoad, "ram.load"),
    (Role::RamUsed, "ram.used"),
    (Role::RamTotal, "ram.total"),
    (Role::CommitUsed, "commit.used"),
    (Role::CommitLimit, "commit.limit"),
    (Role::NetDown, "net.down"),
    (Role::NetUp, "net.up"),
    (Role::DiskRead, "disk.read"),
    (Role::DiskWrite, "disk.write"),
    (Role::DiskActive, "disk.active"),
    (Role::MbTemp, "mb.temp"),
    (Role::Uptime, "uptime"),
    (Role::Processes, "processes"),
    (Role::Threads, "threads"),
    (Role::CpuVcore, "cpu.vcore"),
    (Role::GpuVoltage, "gpu.voltage"),
    (Role::GpuPowerLimit, "gpu.power.limit"),
    (Role::GpuLimits, "gpu.limits"),
    (Role::GpuPState, "gpu.pstate"),
    (Role::RamSpeed, "ram.speed"),
    (Role::DramPower, "dram.power"),
];
pub const ROLE_COUNT: usize = 38;

impl Role {
    pub fn from_key(s: &str) -> Option<Role> {
        ROLES.iter().find(|(_, k)| *k == s).map(|(r, _)| *r)
    }
}

/// Fixed-size bucketed ring buffer of recent values.
/// Keeps at most `HIST` points regardless of window duration (1m..1h) by
/// averaging `stride` raw samples per bucket, while `recent` keeps the last
/// `RECENT` raw samples for fast-change detection (`ago`).
#[derive(Clone)]
pub struct History {
    buf: [f32; HIST],
    head: usize,
    len: usize,
    cap: usize,
    stride: u16,
    acc_sum: f32,
    acc_n: u16,
    recent: [f32; RECENT],
    rhead: usize,
    rlen: usize,
}

impl Default for History {
    fn default() -> Self {
        Self {
            buf: [0.0; HIST],
            head: 0,
            len: 0,
            cap: HIST,
            stride: 1,
            acc_sum: 0.0,
            acc_n: 0,
            recent: [0.0; RECENT],
            rhead: 0,
            rlen: 0,
        }
    }
}

impl History {
    /// Compute `(stride, cap)` for a graph window in seconds at `refresh_ms`.
    pub fn window_params(history_secs: u32, refresh_ms: u32) -> (u16, usize) {
        let total = ((history_secs.max(10) as u64) * 1000 / (refresh_ms.max(250) as u64)).max(2);
        let stride = total.div_ceil(HIST as u64).clamp(1, u16::MAX as u64) as u16;
        let cap = total.div_ceil(stride as u64).clamp(2, HIST as u64) as usize;
        (stride, cap)
    }

    pub fn configure(&mut self, stride: u16, cap: usize) {
        let stride = stride.max(1);
        let cap = cap.clamp(2, HIST);
        if self.stride != stride {
            self.head = 0;
            self.len = 0;
            self.acc_sum = 0.0;
            self.acc_n = 0;
            self.stride = stride;
            self.cap = cap;
        } else if self.cap != cap {
            self.cap = cap;
            if self.len > cap {
                self.len = cap;
            }
        }
    }

    pub fn configure_window(&mut self, history_secs: u32, refresh_ms: u32) {
        let (stride, cap) = Self::window_params(history_secs, refresh_ms);
        self.configure(stride, cap);
    }

    fn push_bucket(&mut self, v: f32) {
        self.buf[self.head] = v;
        self.head = (self.head + 1) % HIST;
        self.len = (self.len + 1).min(self.cap);
    }

    pub fn push(&mut self, v: f32) {
        self.recent[self.rhead] = v;
        self.rhead = (self.rhead + 1) % RECENT;
        self.rlen = (self.rlen + 1).min(RECENT);

        if self.stride <= 1 {
            self.push_bucket(v);
        } else {
            self.acc_sum += v;
            self.acc_n += 1;
            if self.acc_n >= self.stride {
                let avg = self.acc_sum / self.acc_n as f32;
                self.push_bucket(avg);
                self.acc_sum = 0.0;
                self.acc_n = 0;
            }
        }
    }

    pub fn cap(&self) -> usize {
        self.cap
    }

    pub fn len(&self) -> usize {
        (self.len + usize::from(self.acc_n > 0)).min(self.cap)
    }

    /// Oldest to newest (including the live in-progress bucket if any).
    pub fn iter(&self) -> impl Iterator<Item = f32> + '_ {
        let has_live = self.acc_n > 0;
        let stored = if has_live {
            self.len.min(self.cap.saturating_sub(1))
        } else {
            self.len
        };
        let start = (self.head + HIST - stored) % HIST;
        let live = has_live.then(|| self.acc_sum / self.acc_n as f32);
        (0..stored)
            .map(move |i| self.buf[(start + i) % HIST])
            .chain(live)
    }

    pub fn max(&self) -> f32 {
        self.iter().fold(0.0, f32::max)
    }

    /// The raw sample `n` pushes before the newest one.
    pub fn ago(&self, n: usize) -> Option<f32> {
        if n < self.rlen {
            Some(self.recent[(self.rhead + RECENT - 1 - n) % RECENT])
        } else if self.stride <= 1 && n < self.len {
            Some(self.buf[(self.head + HIST - 1 - n) % HIST])
        } else {
            None
        }
    }
}

#[derive(Clone)]
pub struct Sensor {
    pub id: String,
    pub group: String,
    pub name: String,
    pub unit: String,
    pub kind: Kind,
    /// displayed value: glides toward `target` (see `Store::ease`)
    pub value: f32,
    /// latest raw reading
    pub target: f32,
    /// displayed value when the latest reading arrived (glide start)
    from: f32,
    pub min: f32,
    pub max: f32,
    sum: f64,
    count: u64,
    pub hist: History,
    pub fresh: bool,
}

impl Sensor {
    /// O(1) running session average since start or last reset.
    pub fn avg(&self) -> f32 {
        if self.count == 0 {
            self.target
        } else {
            (self.sum / self.count as f64) as f32
        }
    }
}

#[cfg(test)]
pub fn test_sensor(id: &str, group: &str, name: &str, kind: Kind) -> Sensor {
    Sensor {
        id: id.into(),
        group: group.into(),
        name: name.into(),
        unit: String::new(),
        kind,
        value: 0.0,
        target: 0.0,
        from: 0.0,
        min: 0.0,
        max: 0.0,
        sum: 0.0,
        count: 0,
        hist: History::default(),
        fresh: true,
    }
}

#[derive(Clone, Default)]
pub struct Info {
    pub cpu_name: String,
    pub gpu_name: String,
    pub os: String,
    pub host: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SourceState {
    Off,
    Active,
    Waiting,
    Unavailable,
}

#[derive(Clone, Debug)]
pub struct SourceStatus {
    pub name: &'static str,
    pub state: SourceState,
    pub detail: String,
}

pub struct Store {
    pub sensors: Vec<Sensor>,
    index: HashMap<String, usize>,
    roles: [Option<usize>; ROLE_COUNT],
    /// batches each role has been missing from; a role that skips a sample
    /// (a counter with no fresh data this tick, a slower reading) keeps
    /// its last value for a while instead of making its row blink
    role_miss: [u8; ROLE_COUNT],
    pub info: Info,
    pub sources: Vec<SourceStatus>,
    pub tick: u64,
    map: Vec<usize>,
    /// set by the driver-sensor backend when the one-time setup (PawnIO +
    /// sensor service) is needed; the UI thread runs it
    pub setup_needed: Option<&'static str>,
    /// progress 0..1 of the glide toward the latest sample
    glide: f32,
    hist_stride: u16,
    hist_cap: usize,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            sensors: Vec::new(),
            index: HashMap::new(),
            roles: [None; ROLE_COUNT],
            role_miss: [0; ROLE_COUNT],
            info: Info::default(),
            sources: Vec::new(),
            tick: 0,
            map: Vec::new(),
            setup_needed: None,
            glide: 0.0,
            hist_stride: 1,
            hist_cap: HIST,
        }
    }
}

/// how many samples in a row a role may be missing before it disappears
const ROLE_HOLD: u8 = 10;

impl Store {
    /// `key` is either a sensor id or `@role.key`.
    pub fn get(&self, key: &str) -> Option<&Sensor> {
        if let Some(r) = key.strip_prefix('@') {
            return Role::from_key(r).and_then(|r| self.role(r));
        }
        self.index
            .get(key)
            .map(|&i| &self.sensors[i])
            .filter(|s| s.fresh)
    }
    /// The role key ("cpu.temp", ...) whose sensor is this id here, if any.
    pub fn role_key(&self, id: &str) -> Option<&'static str> {
        ROLES
            .iter()
            .find(|(r, _)| self.role(*r).is_some_and(|s| s.id == id))
            .map(|(_, k)| *k)
    }
    pub fn role(&self, r: Role) -> Option<&Sensor> {
        self.roles[r as usize].map(|i| &self.sensors[i])
    }
    pub fn val(&self, r: Role) -> Option<f32> {
        self.role(r).map(|s| s.value)
    }
    pub fn fresh(&self) -> impl Iterator<Item = &Sensor> {
        self.sensors.iter().filter(|s| s.fresh)
    }
    /// Forget the recorded session min/avg/max of every sensor.
    pub fn reset_minmax(&mut self) {
        // fans keep their max: it decides whether a stopped fan is listed
        for s in &mut self.sensors {
            s.min = s.target;
            s.sum = s.target as f64;
            s.count = 1;
            if s.kind != Kind::Fan {
                s.max = s.target;
            }
        }
    }

    pub fn set_history_window(&mut self, history_secs: u32, refresh_ms: u32) {
        let (stride, cap) = History::window_params(history_secs, refresh_ms);
        if self.hist_stride == stride && self.hist_cap == cap {
            return;
        }
        self.hist_stride = stride;
        self.hist_cap = cap;
        for s in &mut self.sensors {
            s.hist.configure(stride, cap);
        }
    }

    #[cfg(test)]
    pub fn apply_for_test(&mut self, b: &Batch) {
        self.apply(b);
    }
    pub fn source(&self, name: &str) -> Option<&SourceStatus> {
        self.sources.iter().find(|s| s.name == name)
    }

    fn clear(&mut self) {
        self.sensors.clear();
        self.index.clear();
        self.roles = [None; ROLE_COUNT];
    }

    /// Insert or update a computed virtual sensor (`virt/<slug>`) in the store.
    pub fn upsert_virtual(&mut self, id: &str, name: &str, unit: &str, kind: Kind, value: f32) {
        if !value.is_finite() {
            return;
        }
        if let Some(&idx) = self.index.get(id) {
            let s = &mut self.sensors[idx];
            set(&mut s.name, name);
            set(&mut s.unit, unit);
            s.kind = kind;
            s.from = s.value;
            s.target = value;
            s.min = s.min.min(value);
            s.max = s.max.max(value);
            s.sum += value as f64;
            s.count += 1;
            s.hist.configure(self.hist_stride, self.hist_cap);
            s.hist.push(value);
            s.fresh = true;
        } else {
            let mut hist = History::default();
            hist.configure(self.hist_stride, self.hist_cap);
            hist.push(value);
            let idx = self.sensors.len();
            self.sensors.push(Sensor {
                id: id.to_string(),
                group: String::from("Virtual"),
                name: name.to_string(),
                unit: unit.to_string(),
                kind,
                value,
                target: value,
                from: value,
                min: value,
                max: value,
                sum: value as f64,
                count: 1,
                hist,
                fresh: true,
            });
            self.index.insert(id.to_string(), idx);
        }
    }

    /// Remove any `virt/*` sensors that are no longer in `active_ids`.
    /// Fast no-op when no stale virtual sensors exist.
    pub fn remove_stale_virtual(&mut self, active_ids: &[String]) {
        let has_stale = self
            .sensors
            .iter()
            .any(|s| s.id.starts_with("virt/") && !active_ids.iter().any(|a| a == &s.id));
        if !has_stale {
            return;
        }
        let mut remap: Vec<Option<usize>> = Vec::with_capacity(self.sensors.len());
        let mut new_sensors = Vec::with_capacity(self.sensors.len());
        for s in self.sensors.drain(..) {
            if s.id.starts_with("virt/") && !active_ids.iter().any(|a| a == &s.id) {
                remap.push(None);
            } else {
                remap.push(Some(new_sensors.len()));
                new_sensors.push(s);
            }
        }
        self.sensors = new_sensors;
        self.index.clear();
        for (i, s) in self.sensors.iter().enumerate() {
            self.index.insert(s.id.clone(), i);
        }
        for r in &mut self.roles {
            *r = r.and_then(|old| remap.get(old).copied().flatten());
        }
    }

    fn apply(&mut self, b: &Batch) {
        for s in &mut self.sensors {
            s.fresh = false;
        }
        let prev = self.roles;
        self.roles = [None; ROLE_COUNT];
        self.map.clear();
        for it in &b.items[..b.n] {
            let idx = match self.index.get(it.id.as_str()) {
                Some(&i) => i,
                None => {
                    self.sensors.push(Sensor {
                        id: it.id.clone(),
                        group: it.group.clone(),
                        name: it.name.clone(),
                        unit: it.unit.clone(),
                        kind: it.kind,
                        value: it.value,
                        target: it.value,
                        from: it.value,
                        min: it.value,
                        max: it.value,
                        sum: 0.0,
                        count: 0,
                        hist: {
                            let mut h = History::default();
                            h.configure(self.hist_stride, self.hist_cap);
                            h
                        },
                        fresh: false,
                    });
                    let i = self.sensors.len() - 1;
                    self.index.insert(it.id.clone(), i);
                    i
                }
            };
            let s = &mut self.sensors[idx];
            if !s.fresh {
                s.from = s.value;
                s.target = it.value;
                s.min = s.min.min(it.value);
                s.max = s.max.max(it.value);
                s.sum += it.value as f64;
                s.count += 1;
                s.hist.configure(self.hist_stride, self.hist_cap);
                s.hist.push(it.value);
                s.fresh = true;
            }
            self.map.push(idx);
        }
        for &(role, item) in &b.roles {
            if self.roles[role as usize].is_none() {
                self.roles[role as usize] = Some(self.map[item]);
            }
        }
        for ((role, miss), old) in self.roles.iter_mut().zip(&mut self.role_miss).zip(prev) {
            if role.is_some() {
                *miss = 0;
            } else if old.is_some() && *miss < ROLE_HOLD {
                *miss += 1;
                *role = old;
            }
        }
        self.sources.clone_from(&b.sources);
        self.setup_needed = b.setup_needed;
        self.glide = 0.0;
        self.tick += 1;
    }

    /// Glide displayed values from where they were to the latest readings
    /// over `dur` seconds with an ease-out curve (fast start, soft landing).
    /// All sensors share one clock because they are sampled together, so each
    /// sample costs exactly `dur` worth of frames and then repaints stop.
    /// Returns true while the glide is in flight. `dur` <= 0 snaps.
    pub fn ease(&mut self, dt: f32, dur: f32) -> bool {
        if self.glide >= 1.0 {
            return false;
        }
        self.glide = if dur <= 0.0 {
            1.0
        } else {
            (self.glide + dt.clamp(0.0, 0.25) / dur).min(1.0)
        };
        let t = self.glide;
        let e = 1.0 - (1.0 - t) * (1.0 - t) * (1.0 - t); // ease-out cubic
        let mut moving = false;
        for s in &mut self.sensors {
            // counters like uptime / process count just tick: no gliding
            if t >= 1.0 || s.kind == Kind::Other || s.from == s.target {
                s.value = s.target;
                continue;
            }
            s.value = s.from + (s.target - s.from) * e;
            moving = true;
        }
        moving
    }
}

#[derive(Default)]
struct Item {
    id: String,
    group: String,
    name: String,
    unit: String,
    kind: Kind,
    value: f32,
}

/// Reusable collection buffer that backends write into.
#[derive(Default)]
pub struct Batch {
    items: Vec<Item>,
    n: usize,
    roles: Vec<(Role, usize)>,
    pub sources: Vec<SourceStatus>,
    pub setup_needed: Option<&'static str>,
}

impl Batch {
    fn reset(&mut self) {
        self.n = 0;
        self.setup_needed = None;
        self.roles.clear();
        self.sources.clear();
    }

    /// Push a reading. Returns its index in this batch.
    pub fn push(&mut self, id: &str, group: &str, name: &str, kind: Kind, value: f32) -> usize {
        if !value.is_finite() {
            return usize::MAX;
        }
        if self.n == self.items.len() {
            self.items.push(Item::default());
        }
        let it = &mut self.items[self.n];
        set(&mut it.id, id);
        set(&mut it.group, group);
        set(&mut it.name, name);
        it.unit.clear();
        it.kind = kind;
        it.value = value;
        self.n += 1;
        self.n - 1
    }

    pub fn push_unit(&mut self, id: &str, group: &str, name: &str, unit: &str, value: f32) {
        if self.push(id, group, name, Kind::Other, value) != usize::MAX {
            set(&mut self.items[self.n - 1].unit, unit);
        }
    }

    /// Push and claim a role (first claimer in backend order wins).
    pub fn push_role(
        &mut self,
        role: Role,
        id: &str,
        group: &str,
        name: &str,
        kind: Kind,
        value: f32,
    ) {
        let i = self.push(id, group, name, kind, value);
        if i != usize::MAX {
            self.roles.push((role, i));
        }
    }

    /// Claim a role for the most recently pushed item.
    pub fn role_last(&mut self, role: Role) {
        if self.n > 0 {
            self.roles.push((role, self.n - 1));
        }
    }

    pub fn status(&mut self, name: &'static str, state: SourceState, detail: impl Into<String>) {
        self.sources.push(SourceStatus {
            name,
            state,
            detail: detail.into(),
        });
    }
}

fn set(s: &mut String, v: &str) {
    if s != v {
        s.clear();
        s.push_str(v);
    }
}

/// Which optional backends the user enabled.
#[derive(Clone, PartialEq, Debug)]
pub struct SourceOpts {
    pub hwinfo: bool,
    pub nvml: bool,
    pub gpu_counters: bool,
    pub lhm: crate::config::LhmMode,
    /// bumping this restarts the LHM helper (e.g. after the user retries elevation)
    pub lhm_generation: u32,
    /// simulated pump sensors (testing without a pump)
    pub sim_pump: bool,
}

pub trait Backend: Send {
    fn poll(&mut self, out: &mut Batch);
}

struct Ctl {
    active: bool,
    quit: bool,
    interval: Duration,
    history_secs: u32,
    opts: SourceOpts,
    opts_dirty: bool,
    virtual_sensors: Vec<crate::config::VirtualSensorCfg>,
    virtual_dirty: bool,
}

struct Shared {
    ctl: Mutex<Ctl>,
    cv: Condvar,
    store: Arc<Mutex<Store>>,
    /// extra wake-up after each sample, for loops without a running egui
    /// context (the idle stats screen): egui dedupes repaint requests until
    /// its next pass, which a context that never draws never has
    notify: Mutex<Option<Box<dyn Fn() + Send>>>,
}

#[derive(Clone)]
pub struct Sampler {
    sh: Arc<Shared>,
}

impl Sampler {
    pub fn spawn(ctx: egui::Context, interval: Duration, opts: SourceOpts) -> Self {
        let sh = Arc::new(Shared {
            ctl: Mutex::new(Ctl {
                active: false,
                quit: false,
                interval,
                history_secs: 60,
                opts,
                opts_dirty: true,
                virtual_sensors: Vec::new(),
                virtual_dirty: false,
            }),
            cv: Condvar::new(),
            store: Arc::new(Mutex::new(Store::default())),
            notify: Mutex::new(None),
        });
        let s2 = sh.clone();
        std::thread::Builder::new()
            .name("mapulse-sampler".into())
            .stack_size(512 * 1024)
            .spawn(move || run(s2, ctx))
            .expect("spawn sampler");
        Self { sh }
    }

    pub fn set_notify(&self, f: Box<dyn Fn() + Send>) {
        *self.sh.notify.lock().unwrap() = Some(f);
    }

    pub fn set_active(&self, active: bool) {
        let mut c = self.sh.ctl.lock().unwrap();
        if c.active != active {
            c.active = active;
            self.sh.cv.notify_all();
        }
    }

    pub fn set_interval(&self, d: Duration) {
        let mut c = self.sh.ctl.lock().unwrap();
        if c.interval != d {
            c.interval = d;
            let hs = c.history_secs;
            drop(c);
            self.sh
                .store
                .lock()
                .unwrap()
                .set_history_window(hs, d.as_millis() as u32);
            self.sh.cv.notify_all();
        }
    }

    pub fn set_history_secs(&self, secs: u32) {
        let mut c = self.sh.ctl.lock().unwrap();
        if c.history_secs != secs {
            c.history_secs = secs;
            let ms = c.interval.as_millis() as u32;
            drop(c);
            self.sh.store.lock().unwrap().set_history_window(secs, ms);
        }
    }

    pub fn set_opts(&self, o: SourceOpts) {
        let mut c = self.sh.ctl.lock().unwrap();
        if c.opts != o {
            c.opts = o;
            c.opts_dirty = true;
            self.sh.cv.notify_all();
        }
    }

    pub fn set_virtual_sensors(&self, cfgs: &[crate::config::VirtualSensorCfg]) {
        let mut c = self.sh.ctl.lock().unwrap();
        if c.virtual_sensors != cfgs {
            c.virtual_sensors.clear();
            c.virtual_sensors.extend_from_slice(cfgs);
            c.virtual_dirty = true;
            let active_ids: Vec<String> = cfgs
                .iter()
                .filter(|v| v.enabled)
                .map(|v| {
                    let raw = if v.id.trim().is_empty() {
                        v.name.as_str()
                    } else {
                        v.id.as_str()
                    };
                    crate::virtual_sensors::sensor_id(raw)
                })
                .collect();
            drop(c);
            self.sh
                .store
                .lock()
                .unwrap()
                .remove_stale_virtual(&active_ids);
            self.sh.cv.notify_all();
        }
    }

    pub fn shutdown(&self) {
        let mut c = self.sh.ctl.lock().unwrap();
        c.quit = true;
        self.sh.cv.notify_all();
    }

    pub fn store(&self) -> std::sync::MutexGuard<'_, Store> {
        self.sh.store.lock().unwrap()
    }

    pub fn store_arc(&self) -> Arc<Mutex<Store>> {
        self.sh.store.clone()
    }
}

struct Backends {
    list: Vec<Box<dyn Backend>>,
    using_hwinfo: bool,
}

#[cfg(target_os = "linux")]
fn build(opts: &SourceOpts, _elevated: bool) -> Backends {
    let mut list: Vec<Box<dyn Backend>> = vec![Box::new(linux::Linux::new())];
    // NVIDIA: libnvidia-ml.so.1 is loaded at run time when the driver is there
    if opts.nvml
        && let Some(nv) = nvml::Nv::new()
    {
        list.push(Box::new(nv));
    }
    if opts.sim_pump {
        list.push(Box::new(sim::Sim::new()));
    }
    list.push(Box::new(crate::ext::Backend));
    Backends {
        list,
        using_hwinfo: false,
    }
}

#[cfg(windows)]
fn build(opts: &SourceOpts, elevated: bool) -> Backends {
    let mut list: Vec<Box<dyn Backend>> = Vec::new();
    let hw = if opts.hwinfo {
        hwinfo::HwInfo::open()
    } else {
        None
    };
    let using_hwinfo = hw.is_some();
    crate::win::prof("hwinfo probed");
    let nv = if opts.nvml && !using_hwinfo {
        nvml::Nv::new()
    } else {
        None
    };
    crate::win::prof("nvml init");
    let have_nv = nv.is_some();
    // Cheap native counters always run first (loads, memory, disks, network).
    list.push(Box::new(native::Native::new(
        opts.gpu_counters && !have_nv && !using_hwinfo,
    )));
    crate::win::prof("pdh init");
    if let Some(nv) = nv {
        list.push(Box::new(nv));
    } else if !using_hwinfo {
        list.push(Box::new(nvml::Missing(opts.nvml)));
    }
    match hw {
        Some(h) => list.push(Box::new(h)),
        None => list.push(Box::new(hwinfo::Missing(opts.hwinfo))),
    }
    list.push(Box::new(lhm::Lhm::new(
        opts.lhm,
        using_hwinfo,
        have_nv,
        elevated,
    )));
    if opts.sim_pump {
        list.push(Box::new(sim::Sim::new()));
    }
    list.push(Box::new(crate::ext::Backend));
    Backends { list, using_hwinfo }
}

fn run(sh: Arc<Shared>, ctx: egui::Context) {
    let mut batch = Batch::default();
    let mut backends: Option<Backends> = None;
    let mut virtual_engine = crate::virtual_sensors::VirtualEngine::default();
    let mut info: Option<Info> = None;
    let mut probe = 0u32;
    let mut trim_in = 0u8;
    // wall clock of the previous poll while continuously visible; a big gap
    // means the PC slept (monotonic clocks may not count sleep) and drivers
    // and counters may be stale
    let mut last_wall: Option<std::time::SystemTime> = None;
    loop {
        // --- idle: block until visible -------------------------------------
        let (interval, mut rebuild, opts, virt_update) = {
            let mut c = sh.ctl.lock().unwrap();
            while !c.active && !c.quit {
                last_wall = None;
                c = sh.cv.wait(c).unwrap();
            }
            if c.quit {
                break;
            }
            let rebuild = std::mem::take(&mut c.opts_dirty);
            let virt_update = if std::mem::take(&mut c.virtual_dirty) {
                Some(c.virtual_sensors.clone())
            } else {
                None
            };
            (c.interval, rebuild, c.opts.clone(), virt_update)
        };
        if let Some(cfgs) = virt_update {
            virtual_engine.sync(&cfgs);
        }
        let t0 = Instant::now();
        let wall = std::time::SystemTime::now();
        if let Some(prev) = last_wall.replace(wall)
            && wall.duration_since(prev).unwrap_or_default()
                > (interval * 4).max(Duration::from_secs(20))
        {
            rebuild = true; // resumed from sleep: start the backends afresh
            crate::win::prof("resume detected: rebuilding sensor backends");
        }

        // names / OS (DXGI, registry) take a few hundred ms the first time:
        // collect them while the backends start
        let info_job = info.is_none().then(|| std::thread::spawn(sysinfo::collect));
        // Re-check every ~15 polls whether HWiNFO shared memory appeared/vanished.
        probe += 1;
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut need = rebuild || backends.is_none();
        #[cfg(windows)]
        if !need && opts.hwinfo && probe.is_multiple_of(15) {
            let present = hwinfo::HwInfo::available();
            if backends.as_ref().is_some_and(|b| b.using_hwinfo != present) {
                need = true;
            }
        }
        if need {
            drop(backends.take()); // drop old ones first (stops helper processes)
            crate::win::prof("building backends");
            backends = Some(build(&opts, crate::win::is_elevated()));
            crate::win::prof("backends built");
            trim_in = 2;
            sh.store.lock().unwrap().clear();
        }
        if let Some(j) = info_job {
            let i = j.join().unwrap_or_default();
            sh.store.lock().unwrap().info = i.clone();
            info = Some(i);
        }

        batch.reset();
        for (i, b) in backends.as_mut().unwrap().list.iter_mut().enumerate() {
            let tb = Instant::now();
            b.poll(&mut batch);
            if probe <= 1 {
                crate::win::prof(format!("  backend {i} first poll {:?}", tb.elapsed()));
            }
        }
        if probe <= 3 {
            crate::win::prof(format!("poll {probe}: {:?}", t0.elapsed()));
        }
        // Driver/library init (NVML above all) touches tens of MB once and
        // never again; hand those pages back after the second poll.
        if trim_in > 0 {
            trim_in -= 1;
            if trim_in == 0 {
                crate::win::trim_working_set();
            }
        }
        {
            let mut store = sh.store.lock().unwrap();
            store.apply(&batch);
            virtual_engine.evaluate(&mut store, interval.as_secs_f64());
        }
        crate::ext::push_readings(&sh.store);
        // a zero-delay request makes egui paint twice; one frame is enough
        ctx.request_repaint_after(Duration::from_micros(1));
        if let Some(f) = sh.notify.lock().unwrap().as_ref() {
            f();
        }

        // --- wait for the next tick (wakes early on hide / settings change) --
        let deadline = t0 + interval;
        let mut c = sh.ctl.lock().unwrap();
        loop {
            if !c.active || c.quit || c.opts_dirty || c.virtual_dirty {
                break;
            }
            let now = Instant::now();
            if now >= deadline || c.interval != interval {
                break;
            }
            c = sh.cv.wait_timeout(c, deadline - now).unwrap().0;
        }
    }
    drop(backends);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_window_params_cover_1m_to_1h() {
        assert_eq!(History::window_params(60, 1000), (1, 60));
        assert_eq!(History::window_params(300, 1000), (3, 100));
        assert_eq!(History::window_params(900, 1000), (8, 113));
        assert_eq!(History::window_params(3600, 1000), (30, 120));
    }

    #[test]
    fn history_bucketing_averages_and_keeps_live_tip() {
        let mut h = History::default();
        h.configure(4, 10);
        h.push(10.0);
        h.push(20.0);
        assert_eq!(h.len(), 1);
        let pts: Vec<f32> = h.iter().collect();
        assert_eq!(pts, vec![15.0]);

        h.push(30.0);
        h.push(40.0);
        assert_eq!(h.len(), 1);
        assert_eq!(h.iter().collect::<Vec<_>>(), vec![25.0]);

        h.push(50.0);
        assert_eq!(h.len(), 2);
        assert_eq!(h.iter().collect::<Vec<_>>(), vec![25.0, 50.0]);
        // recent raw samples remain exact for fast-rise detection
        assert_eq!(h.ago(0), Some(50.0));
        assert_eq!(h.ago(1), Some(40.0));
        assert_eq!(h.ago(4), Some(10.0));
    }

    #[test]
    fn sensor_session_min_avg_max_and_reset() {
        let mut st = Store::default();
        for v in [40.0, 50.0, 90.0] {
            let mut b = Batch::default();
            b.push_role(Role::CpuTemp, "cpu/t", "CPU", "Temp", Kind::Temperature, v);
            st.apply(&b);
        }
        let s = st.role(Role::CpuTemp).unwrap();
        assert_eq!(s.min, 40.0);
        assert_eq!(s.max, 90.0);
        assert!((s.avg() - 60.0).abs() < 1e-4);

        st.reset_minmax();
        let s = st.role(Role::CpuTemp).unwrap();
        assert_eq!(s.min, 90.0);
        assert_eq!(s.max, 90.0);
        assert_eq!(s.avg(), 90.0);
    }
}
