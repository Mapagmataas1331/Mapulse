//! UPS monitoring.
//!
//! A small thread of its own, separate from the hardware sampler, because
//! it has a different duty cycle:
//! - window visible and a UPS tile (or the UPS settings page) on screen:
//!   one status read every `poll_s` seconds (Q1 + battery level);
//! - hidden / minimised / tray, logging on and a UPS present: one Q1 read
//!   every `log_every_s` (60 s) appended to the CSV log, nothing drawn;
//! - otherwise, or no UPS: it blocks on a condvar and does nothing.
//!
//! Sources implement [`Source`]: Megatec-over-HID (primary, the
//! Systeme Electric SMT / MEC0003 family) and a read-only NUT client.
//! SNMP (UPS-MIB, RFC 1628) and APC HID would be two more `Source`s; see
//! the README for the plan.

#[cfg(windows)]
mod hid;
pub mod log;
pub mod megatec;
pub mod nut;

use crate::sensors::History;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

// ------------------------------------------------------------------ config

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SourceKind {
    /// USB HID (Megatec Q1 in string descriptors)
    #[default]
    Usb,
    /// a NUT server (upsd), read-only
    Nut,
    Off,
}

/// What the "load %" on the UPS refers to; unknown until calibrated.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LoadBasis {
    #[default]
    Unknown,
    Watts,
    Va,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct UpsCfg {
    pub source: SourceKind,
    pub nut_host: String,
    pub nut_port: u16,
    pub nut_ups: String,
    /// seconds between reads while a UPS tile is on screen
    pub poll_s: u32,
    /// write the CSV log
    pub log: bool,
    /// keep logging while Mapulse is hidden (one read per `log_every_s`)
    pub log_hidden: bool,
    pub log_every_s: u32,
    /// empty = %APPDATA%\Mapulse\ups-log.csv
    pub log_path: String,
    /// sensor id (or "@role") used as room temperature in the log
    pub ambient: String,
    pub rated_va: f32,
    pub rated_w: f32,
    pub load_basis: LoadBasis,
    /// multiply the load estimate by this after comparing with a wall meter
    pub calibration: f32,
    /// battery energy: 2 x 12 V 9 Ah by default
    pub battery_wh: f32,
    pub temp_warn: f32,
    pub temp_crit: f32,
    pub load_warn: f32,
    pub load_crit: f32,
}

impl Default for UpsCfg {
    fn default() -> Self {
        Self {
            source: SourceKind::Usb,
            nut_host: "127.0.0.1".into(),
            nut_port: 3493,
            nut_ups: "ups".into(),
            poll_s: 3,
            log: true,
            log_hidden: true,
            log_every_s: 60,
            log_path: String::new(),
            ambient: String::new(),
            rated_va: 1500.0,
            rated_w: 1200.0,
            load_basis: LoadBasis::Unknown,
            calibration: 1.0,
            battery_wh: 216.0,
            temp_warn: 40.0,
            temp_crit: 45.0,
            load_warn: 75.0,
            load_crit: 90.0,
        }
    }
}

impl UpsCfg {
    pub fn log_file(&self) -> PathBuf {
        if self.log_path.trim().is_empty() {
            crate::config::dir().join("ups-log.csv")
        } else {
            PathBuf::from(self.log_path.trim())
        }
    }
}

// ------------------------------------------------------------------ data

/// Megatec Q1 status bits (NUT's ups.status tokens map onto the same set).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Flags(pub u8);

impl Flags {
    pub const UTILITY_FAIL: u8 = 0x80;
    pub const BATTERY_LOW: u8 = 0x40;
    pub const AVR: u8 = 0x20;
    pub const FAILED: u8 = 0x10;
    pub const STANDBY_TYPE: u8 = 0x08;
    pub const TESTING: u8 = 0x04;
    pub const SHUTDOWN: u8 = 0x02;
    pub const BEEPER: u8 = 0x01;
    pub fn on_battery(self) -> bool {
        self.0 & Self::UTILITY_FAIL != 0
    }
    pub fn battery_low(self) -> bool {
        self.0 & Self::BATTERY_LOW != 0
    }
    pub fn avr(self) -> bool {
        self.0 & Self::AVR != 0
    }
    pub fn failed(self) -> bool {
        self.0 & Self::FAILED != 0
    }
    pub fn standby_type(self) -> bool {
        self.0 & Self::STANDBY_TYPE != 0
    }
    pub fn testing(self) -> bool {
        self.0 & Self::TESTING != 0
    }
    pub fn shutdown(self) -> bool {
        self.0 & Self::SHUTDOWN != 0
    }
    pub fn beeper(self) -> bool {
        self.0 & Self::BEEPER != 0
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Reading {
    pub in_v: f32,
    /// Megatec "input fault voltage" (last glitch)
    pub fault_v: Option<f32>,
    pub out_v: f32,
    /// % of rated capacity, as the unit reports it
    pub load: f32,
    pub hz: f32,
    pub batt_v: f32,
    pub temp: Option<f32>,
    pub flags: Flags,
    /// measured battery % (Megatec BL / NUT battery.charge)
    pub charge: Option<f32>,
    /// measured runtime (NUT battery.runtime)
    pub runtime_s: Option<f32>,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Info {
    pub protocol: String,
    pub model: String,
    pub firmware: String,
    pub rated_v: Option<f32>,
    pub rated_a: Option<f32>,
    pub battery_v: Option<f32>,
    pub rated_hz: Option<f32>,
    pub rated_va: Option<f32>,
    pub rated_w: Option<f32>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum TestOutcome {
    Passed(String),
    Failed(String),
    Unknown(String),
}

/// One UPS backend. Reads are always allowed; actions only where the
/// protocol has a vetted command (Megatec), and the UI always confirms.
pub trait Source: Send {
    fn name(&self) -> &str;
    /// ratings / firmware, read once after connecting
    fn info(&mut self) -> Info;
    /// `full` = also the extra reads (battery level); false while hidden
    fn poll(&mut self, full: bool) -> Result<Reading, String>;
    /// Ok(true) = changed, Ok(false) = was already in that state
    fn set_beeper(&mut self, _on: bool) -> Result<bool, String> {
        Err("this source is read-only".into())
    }
    fn self_test(&mut self) -> Result<(), String> {
        Err("this source is read-only".into())
    }
    fn can_act(&self) -> bool {
        false
    }
}

// ------------------------------------------------------------------ estimates

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Est {
    /// load % x rated W
    pub w: f32,
    /// load % x rated VA
    pub va: f32,
    /// load % x output V x rated current (5.2 A on the SMTSE1500T)
    pub va_amps: Option<f32>,
    /// battery % and whether it was measured (BL) rather than estimated
    pub charge: Option<(f32, bool)>,
    /// minutes; measured when the source reports it
    pub runtime_min: Option<(f32, bool)>,
}

/// Battery % from voltage (lead-acid, per 12 V block). Rough by nature.
pub fn charge_from_volts(batt_v: f32, nominal: f32, on_battery: bool) -> f32 {
    let blocks = (nominal / 12.0).round().max(1.0);
    let v = batt_v / blocks;
    let pct = if on_battery {
        (v - 10.5) / (12.7 - 10.5)
    } else {
        // charging: the float voltage says "full" long before it is
        (v - 12.0) / (13.3 - 12.0)
    };
    (pct * 100.0).clamp(0.0, 100.0)
}

pub fn estimate(cfg: &UpsCfg, info: &Info, r: &Reading) -> Est {
    let f = r.load / 100.0 * cfg.calibration;
    let rated_w = info.rated_w.unwrap_or(cfg.rated_w);
    let rated_va = info.rated_va.unwrap_or(cfg.rated_va);
    let w = f * rated_w;
    let va = f * rated_va;
    let va_amps = info
        .rated_a
        .map(|a| f * a * r.out_v.max(info.rated_v.unwrap_or(0.0) * 0.5));
    let charge = r.charge.map(|c| (c, true)).or_else(|| {
        (r.batt_v > 0.0).then(|| {
            (
                charge_from_volts(
                    r.batt_v,
                    info.battery_v.unwrap_or(24.0),
                    r.flags.on_battery(),
                ),
                false,
            )
        })
    });
    // power drawn from the battery: the watts reading when that is what the
    // % means, otherwise the higher (safer) of the two
    let p = match cfg.load_basis {
        LoadBasis::Watts => w,
        LoadBasis::Va => va * 0.7,
        LoadBasis::Unknown => w.max(va * 0.7),
    };
    let runtime_min = r.runtime_s.map(|s| (s / 60.0, true)).or_else(|| {
        let (c, _) = charge?;
        // inverter losses and the Peukert effect at high load
        let derate = 0.85 * (1.0 - 0.3 * (p / rated_w).clamp(0.0, 1.0));
        Some((
            cfg.battery_wh * c / 100.0 * derate / p.max(15.0) * 60.0,
            false,
        ))
    });
    Est {
        w,
        va,
        va_amps,
        charge,
        runtime_min,
    }
}

/// Status words for the chip, worst first, and their colour class
/// (0 = good, 1 = warm, 2 = critical).
pub fn status(r: &Reading) -> (&'static str, u8) {
    let fl = r.flags;
    if fl.shutdown() {
        ("SHUTDOWN PENDING", 2)
    } else if fl.failed() {
        ("UPS FAULT", 2)
    } else if fl.on_battery() && fl.battery_low() {
        ("BATTERY LOW", 2)
    } else if fl.on_battery() {
        ("ON BATTERY", 2)
    } else if fl.testing() {
        ("SELF-TEST", 1)
    } else if fl.battery_low() {
        ("BATTERY LOW", 1)
    } else if fl.avr() {
        ("AVR ACTIVE", 1)
    } else {
        ("ON MAINS", 0)
    }
}

// ------------------------------------------------------------------ monitor

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum State {
    #[default]
    Off,
    Searching,
    NotFound,
    Ok,
    Lost,
}

#[derive(Clone, Default)]
pub struct Snap {
    pub state: State,
    pub info: Info,
    pub last: Option<Reading>,
    pub at: Option<Instant>,
    pub error: String,
    pub load: History,
    pub temp: History,
    pub tick: u64,
    pub can_act: bool,
    pub testing: bool,
    pub test: Option<TestOutcome>,
    /// result of the last beeper / test request
    pub msg: String,
    pub log_rows: u64,
    pub log_error: String,
}

#[derive(Clone, Debug, PartialEq)]
enum Act {
    Beeper(bool),
    SelfTest,
    Marker(String),
}

struct Ctl {
    visible: bool,
    want: bool,
    cfg: UpsCfg,
    dirty: bool,
    quit: bool,
    acts: Vec<Act>,
    rescan: bool,
    ambient: Option<f32>,
}

struct Sh {
    ctl: Mutex<Ctl>,
    cv: Condvar,
    snap: Mutex<Snap>,
}

static MON: OnceLock<Arc<Sh>> = OnceLock::new();

fn sh() -> Option<&'static Arc<Sh>> {
    MON.get()
}

/// Start the UPS thread (once). Costs nothing until it finds a UPS.
pub fn spawn(ctx: egui::Context, cfg: UpsCfg, visible: bool) {
    let s = Arc::new(Sh {
        ctl: Mutex::new(Ctl {
            visible,
            want: false,
            cfg,
            dirty: false,
            quit: false,
            acts: Vec::new(),
            rescan: false,
            ambient: None,
        }),
        cv: Condvar::new(),
        snap: Mutex::new(Snap::default()),
    });
    if MON.set(s.clone()).is_ok() {
        let _ = std::thread::Builder::new()
            .name("mapulse-ups".into())
            .stack_size(256 * 1024)
            .spawn(move || run(s, ctx));
    }
}

fn ctl(f: impl FnOnce(&mut Ctl) -> bool) {
    if let Some(s) = sh() {
        let mut c = s.ctl.lock().unwrap();
        if f(&mut c) {
            s.cv.notify_all();
        }
    }
}

/// Called every UI logic pass; cheap when nothing changed.
pub fn sync(visible: bool, want: bool, cfg: &UpsCfg, ambient: Option<f32>) {
    ctl(|c| {
        c.ambient = ambient;
        let mut wake = false;
        if c.visible != visible || c.want != want {
            c.visible = visible;
            c.want = want;
            wake = true;
        }
        if c.cfg != *cfg {
            c.cfg = cfg.clone();
            c.dirty = true;
            wake = true;
        }
        wake
    });
}

/// Forget the connection and look for the UPS again right away.
pub fn rescan() {
    ctl(|c| {
        c.rescan = true;
        true
    });
}

pub fn set_beeper(on: bool) {
    ctl(|c| {
        c.acts.push(Act::Beeper(on));
        true
    });
}

pub fn self_test() {
    ctl(|c| {
        c.acts.push(Act::SelfTest);
        true
    });
}

pub fn marker(text: &str) {
    let t = text.trim();
    if !t.is_empty() {
        ctl(|c| {
            c.acts.push(Act::Marker(t.to_string()));
            true
        });
    }
}

pub fn shutdown() {
    ctl(|c| {
        c.quit = true;
        true
    });
}

/// The latest snapshot (locks briefly; the UPS thread holds it for µs).
pub fn snap() -> Option<MutexGuard<'static, Snap>> {
    sh().map(|s| s.snap.lock().unwrap())
}

fn open(cfg: &UpsCfg) -> Option<Box<dyn Source>> {
    match cfg.source {
        SourceKind::Off => None,
        SourceKind::Nut => {
            let mut n = nut::Nut::new(&cfg.nut_host, cfg.nut_port, &cfg.nut_ups);
            n.poll(false).ok()?;
            Some(Box::new(n))
        }
        SourceKind::Usb => {
            #[cfg(windows)]
            {
                let (h, name) = hid::Hid::find()?;
                let mut m = megatec::Megatec::new(h, name);
                // must answer a sane Q1 before we call it a UPS
                m.poll(false).ok()?;
                Some(Box::new(m))
            }
            #[cfg(not(windows))]
            None
        }
    }
}

fn run(s: Arc<Sh>, ctx: egui::Context) {
    let cfg0 = s.ctl.lock().unwrap().cfg.clone();
    let mut src: Option<Box<dyn Source>> = None;
    let mut next_find = Instant::now();
    let mut next_poll = Instant::now();
    let mut last_log: Option<Instant> = None;
    let mut watch = megatec::TestWatch::default();
    let mut ever_found = false;
    let mut was_live = false;
    // a settings change / "look again" allows one search even when hidden
    let mut force_find = false;
    let mut src_key = (
        cfg0.source,
        cfg0.nut_host.clone(),
        cfg0.nut_port,
        cfg0.nut_ups.clone(),
    );
    loop {
        let (visible, want, cfg, acts, ambient) = {
            let mut c = s.ctl.lock().unwrap();
            if c.quit {
                return;
            }
            let key = (
                c.cfg.source,
                c.cfg.nut_host.clone(),
                c.cfg.nut_port,
                c.cfg.nut_ups.clone(),
            );
            let changed = key != src_key;
            if std::mem::take(&mut c.rescan) || changed {
                // other settings (polling, thresholds, ...) keep the connection
                src_key = key;
                force_find = true;
                src = None;
                next_find = Instant::now();
                next_poll = Instant::now();
            }
            c.dirty = false;
            (
                c.visible,
                c.want,
                c.cfg.clone(),
                std::mem::take(&mut c.acts),
                c.ambient,
            )
        };
        let now = Instant::now();
        let live = visible && want;
        // a tile just came on screen: read now, not at the next log slot
        if live && !was_live {
            next_poll = now;
            if src.is_none() {
                next_find = now;
            }
        }
        was_live = live;
        let logging = cfg.log && (visible || cfg.log_hidden);
        let off = cfg.source == SourceKind::Off;
        let mut wait: Option<Instant> = None;

        if off {
            *s.snap.lock().unwrap() = Snap::default();
        } else if src.is_none() && (live || logging || force_find || !acts.is_empty()) {
            // search: once at start (even from the tray); after that only while
            // a UPS tile / the UPS page is on screen, or to find a UPS that
            // was lost while we are logging it. A PC without a UPS and
            // without a UPS tile never scans USB again.
            if now >= next_find
                && (live
                    || force_find
                    || ever_found && logging
                    || !ever_found && next_find_is_first(&s))
            {
                force_find = false;
                s.snap.lock().unwrap().state = State::Searching;
                src = open(&cfg);
                let mut sn = s.snap.lock().unwrap();
                match &mut src {
                    Some(d) => {
                        ever_found = true;
                        sn.info = d.info();
                        if sn.info.model.is_empty() {
                            sn.info.model = d.name().to_string();
                        }
                        sn.can_act = d.can_act();
                        sn.state = State::Ok;
                        sn.error.clear();
                        next_poll = now;
                    }
                    None => {
                        sn.state = if ever_found {
                            State::Lost
                        } else {
                            State::NotFound
                        };
                        next_find = now
                            + Duration::from_secs(match (ever_found, visible) {
                                (true, true) => 5,
                                (true, false) => 60,
                                _ => 30,
                            });
                    }
                }
                sn.tick += 1;
            }
            if src.is_none() && (live || ever_found && logging) {
                wait = Some(next_find);
            }
        }

        if let Some(d) = src.as_mut() {
            for a in acts {
                let msg = match a {
                    Act::Beeper(on) => match d.set_beeper(on) {
                        Ok(true) => format!("Beeper turned {}", if on { "on" } else { "off" }),
                        Ok(false) => {
                            format!("Beeper was already {}", if on { "on" } else { "off" })
                        }
                        Err(e) => format!("Beeper: {e}"),
                    },
                    Act::SelfTest => match d.self_test() {
                        Ok(()) => {
                            watch.start(Instant::now());
                            s.snap.lock().unwrap().test = None;
                            "Self-test started (10 s)".to_string()
                        }
                        Err(e) => format!("Self-test not started: {e}"),
                    },
                    Act::Marker(m) => {
                        let r =
                            log::append(&cfg.log_file(), &log::row(&log::now(), None, None, &m));
                        match r {
                            Ok(()) => format!("Marker \"{m}\" written"),
                            Err(e) => format!("Marker not written: {e}"),
                        }
                    }
                };
                let mut sn = s.snap.lock().unwrap();
                sn.msg = msg;
                sn.tick += 1;
                next_poll = Instant::now();
            }
        }

        let need_poll = live || logging || watch.running();
        if let (Some(d), true) = (src.as_mut(), need_poll) {
            let now = Instant::now();
            if now >= next_poll {
                match d.poll(visible) {
                    Ok(r) => {
                        let mut sn = s.snap.lock().unwrap();
                        sn.last = Some(r);
                        sn.at = Some(now);
                        sn.state = State::Ok;
                        sn.error.clear();
                        sn.load.push(r.load);
                        if let Some(t) = r.temp {
                            sn.temp.push(t);
                        }
                        if let Some(o) = watch.feed(&r, now) {
                            sn.test = Some(o);
                        }
                        sn.testing = watch.running() || r.flags.testing();
                        sn.tick += 1;
                        let due = last_log.is_none_or(|t| {
                            now - t >= Duration::from_secs(cfg.log_every_s.max(5) as u64)
                        });
                        if logging && due {
                            last_log = Some(now);
                            let amb = if visible { ambient } else { None };
                            match log::append(
                                &cfg.log_file(),
                                &log::row(&log::now(), Some(&r), amb, ""),
                            ) {
                                Ok(()) => {
                                    sn.log_rows += 1;
                                    sn.log_error.clear();
                                }
                                Err(e) => sn.log_error = e,
                            }
                        }
                    }
                    Err(e) => {
                        src = None;
                        let mut sn = s.snap.lock().unwrap();
                        sn.state = State::Lost;
                        sn.error = e;
                        sn.tick += 1;
                        next_find = now + Duration::from_secs(5);
                    }
                }
                let every = if watch.running() {
                    1
                } else if live {
                    cfg.poll_s.clamp(1, 60) as u64
                } else {
                    cfg.log_every_s.max(5) as u64
                };
                next_poll = now + Duration::from_secs(every);
                if visible {
                    ctx.request_repaint_after(Duration::from_micros(1));
                }
            }
            if src.is_some() {
                wait = Some(wait.map_or(next_poll, |w| w.min(next_poll)));
            } else if visible || logging {
                wait = Some(next_find);
            }
        }

        let c = s.ctl.lock().unwrap();
        if c.quit || c.dirty || !c.acts.is_empty() || c.visible != visible || c.want != want {
            continue;
        }
        match wait {
            Some(t) => {
                let d = t.saturating_duration_since(Instant::now());
                if !d.is_zero() {
                    drop(s.cv.wait_timeout(c, d).unwrap());
                }
            }
            None => drop(s.cv.wait(c).unwrap()),
        }
    }
}

/// True only for the very first search (so a hidden start still finds the
/// UPS once; a hidden app without a UPS then does no work at all).
fn next_find_is_first(s: &Sh) -> bool {
    s.snap.lock().unwrap().tick == 0
}

/// One tooltip line with the latest reading, if a UPS has been read.
pub fn summary() -> Option<String> {
    let sn = snap()?;
    let r = sn.last.filter(|_| sn.state == State::Ok)?;
    let (word, _) = status(&r);
    let mut s = format!("UPS {} · load {:.0}%", word.to_lowercase(), r.load);
    if let Some(t) = r.temp {
        s += &format!(" · {t:.0}°C");
    }
    if let Some(c) = r.charge {
        s += &format!(" · batt {c:.0}%");
    }
    Some(s)
}

/// Alert level for the UPS tile: (0..1, colour class 1 warm / 2 critical).
pub fn alert(cfg: &UpsCfg) -> (f32, u8) {
    let Some(sn) = snap() else {
        return (0.0, 0);
    };
    let Some(r) = sn.last.filter(|_| sn.state == State::Ok) else {
        return (0.0, 0);
    };
    let (_, lvl) = status(&r);
    let mut a = match lvl {
        2 => (1.0, 2),
        1 if !r.flags.avr() && !r.flags.testing() => (0.6, 1),
        _ => (0.0, 0),
    };
    let mut bump = |v: f32, warn: f32, crit: f32| {
        if v >= crit {
            a = (1.0f32.max(a.0), 2);
        } else if v >= warn && a.1 < 2 {
            a = (a.0.max(0.5 + 0.5 * (v - warn) / (crit - warn).max(0.1)), 1);
        }
    };
    if let Some(t) = r.temp {
        bump(t, cfg.temp_warn, cfg.temp_crit);
    }
    bump(r.load, cfg.load_warn, cfg.load_crit);
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_are_sane_for_the_smtse1500t() {
        let cfg = UpsCfg::default();
        let info = Info {
            rated_v: Some(230.0),
            rated_a: Some(5.2),
            battery_v: Some(24.0),
            ..Info::default()
        };
        let r = megatec::parse_q1("(225.0 000.0 226.0 014 50.0 26.9 29.0 00001001").unwrap();
        let e = estimate(&cfg, &info, &r);
        assert_eq!(e.w.round(), 168.0);
        assert_eq!(e.va.round(), 210.0);
        assert_eq!(e.va_amps.unwrap().round(), 165.0);
        // float voltage on mains reads as full
        assert_eq!(e.charge, Some((100.0, false)));
        let (m, measured) = e.runtime_min.unwrap();
        assert!(!measured && (25.0..90.0).contains(&m), "{m}");
        let r2 = Reading {
            charge: Some(100.0),
            ..r
        };
        assert_eq!(estimate(&cfg, &info, &r2).charge, Some((100.0, true)));
    }

    #[test]
    fn battery_voltage_curve() {
        assert_eq!(charge_from_volts(21.0, 24.0, true), 0.0);
        assert_eq!(charge_from_volts(25.4, 24.0, true), 100.0);
        assert!((40.0..60.0).contains(&charge_from_volts(23.6, 24.0, true)));
    }

    #[test]
    fn status_words() {
        let mut r = Reading::default();
        assert_eq!(status(&r).0, "ON MAINS");
        r.flags = Flags(Flags::UTILITY_FAIL);
        assert_eq!(status(&r), ("ON BATTERY", 2));
        r.flags = Flags(Flags::UTILITY_FAIL | Flags::BATTERY_LOW);
        assert_eq!(status(&r).0, "BATTERY LOW");
        r.flags = Flags(Flags::TESTING | Flags::BEEPER);
        assert_eq!(status(&r), ("SELF-TEST", 1));
    }
}
