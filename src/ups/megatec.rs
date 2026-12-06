//! Megatec / Voltronic "Q1" protocol carried in USB HID string descriptors
//! (the way upsSmartView and NUT's `nutdrv_qx` hunnox subdriver talk to
//! MEC0003-class units such as the Systeme Electric Smart-Save SMT).
//!
//! On these units *reading* a string descriptor index is how a command is
//! sent, so some indexes are actions (beeper, tests, shutdown). Safety is
//! structural: [`Cmd`] is a closed enum, its index table is private, and
//! nothing in Mapulse accepts a raw index. Shutdown, deep test and cancel
//! commands are deliberately not representable.

use super::{Flags, Info, Reading, Source, TestOutcome};
use std::time::{Duration, Instant};

/// Every descriptor index Mapulse can ever touch (compile-time allowlist).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cmd {
    /// 0x03 `Q1` status (read)
    Status,
    /// 0x0c `I` firmware / model (read)
    Firmware,
    /// 0x0d `F` ratings (read)
    Rating,
    /// 0xf3 `BL` battery level in % (read; verified on the SMTSE1500T: "BL100")
    BatteryLevel,
    /// 0x07 toggles the beeper (action, user-confirmed only)
    BeeperToggle,
    /// 0x04 10-second battery self-test (action, user-confirmed only)
    Test10s,
}

impl Cmd {
    /// Descriptor index. Only transports inside `ups` can see it.
    pub(super) const fn index(self) -> u8 {
        match self {
            Cmd::Status => 0x03,
            Cmd::Firmware => 0x0c,
            Cmd::Rating => 0x0d,
            Cmd::BatteryLevel => 0xf3,
            Cmd::BeeperToggle => 0x07,
            Cmd::Test10s => 0x04,
        }
    }
    #[cfg(test)]
    pub const fn is_action(self) -> bool {
        matches!(self, Cmd::BeeperToggle | Cmd::Test10s)
    }
}

/// Something that can run a [`Cmd`] and return the reply text.
pub trait Transport: Send {
    fn query(&mut self, c: Cmd) -> Result<String, String>;
}

/// Parse `(225.0 000.0 226.0 013 49.9 26.9 33.0 00001001`.
pub fn parse_q1(s: &str) -> Option<Reading> {
    let s = s.trim().strip_prefix('(')?;
    let f: Vec<&str> = s.split_whitespace().collect();
    if f.len() < 8 || f[7].len() != 8 || !f[7].bytes().all(|b| b == b'0' || b == b'1') {
        return None;
    }
    let n = |i: usize| f[i].parse::<f32>().ok();
    let bits = u8::from_str_radix(f[7], 2).ok()?;
    let r = Reading {
        in_v: n(0)?,
        fault_v: n(1),
        out_v: n(2)?,
        load: n(3)?,
        hz: n(4)?,
        batt_v: n(5)?,
        // "--.-" when the unit has no sensor
        temp: n(6),
        flags: Flags(bits),
        charge: None,
        runtime_s: None,
    };
    let sane = (0.0..400.0).contains(&r.in_v)
        && (0.0..400.0).contains(&r.out_v)
        && (0.0..=200.0).contains(&r.load)
        && (0.0..100.0).contains(&r.batt_v);
    sane.then_some(r)
}

/// `BL100` -> 100. Anything else (empty, junk, > 100) is rejected.
pub fn parse_bl(s: &str) -> Option<f32> {
    let v: u32 = s.trim().strip_prefix("BL")?.trim().parse().ok()?;
    (v <= 100).then_some(v as f32)
}

/// `#230.0 5.2 24.00 50.0` -> ratings.
pub fn parse_f(s: &str, info: &mut Info) -> bool {
    let Some(s) = s.trim().strip_prefix('#') else {
        return false;
    };
    let f: Vec<f32> = s
        .split_whitespace()
        .filter_map(|x| x.parse().ok())
        .collect();
    if f.len() < 4 {
        return false;
    }
    info.rated_v = Some(f[0]);
    info.rated_a = Some(f[1]);
    info.battery_v = Some(f[2]);
    info.rated_hz = Some(f[3]);
    true
}

pub struct Megatec<T: Transport> {
    t: T,
    name: String,
    /// BL answered sanely at least once
    bl_ok: bool,
    /// bad BL replies in a row; after 3 without a good one BL is dropped
    bl_bad: u8,
    pub(super) settle: Duration,
}

impl<T: Transport> Megatec<T> {
    pub fn new(t: T, name: impl Into<String>) -> Self {
        Self {
            t,
            name: name.into(),
            bl_ok: false,
            bl_bad: 0,
            settle: Duration::from_millis(400),
        }
    }
    /// Q1 with one retry: a single glitch (USB hiccup, the controller busy
    /// with its own housekeeping) must not look like an unplugged UPS.
    fn status(&mut self) -> Result<Reading, String> {
        let mut last = String::new();
        for attempt in 0..2 {
            if attempt > 0 {
                std::thread::sleep(self.settle);
            }
            match self.t.query(Cmd::Status) {
                Ok(s) => match parse_q1(&s) {
                    Some(r) => return Ok(r),
                    None => last = format!("bad Q1 reply {s:?}"),
                },
                Err(e) => last = e,
            }
        }
        Err(last)
    }
}

impl<T: Transport> Source for Megatec<T> {
    fn name(&self) -> &str {
        &self.name
    }

    fn info(&mut self) -> Info {
        let mut i = Info {
            protocol: "Megatec Q1 over USB HID".into(),
            model: self.name.clone(),
            ..Info::default()
        };
        if let Ok(s) = self.t.query(Cmd::Rating) {
            parse_f(&s, &mut i);
        }
        if let Ok(s) = self.t.query(Cmd::Firmware) {
            let s = s.trim().trim_start_matches('#').trim();
            if !s.is_empty() {
                i.firmware = s.to_string();
            }
        }
        i
    }

    fn poll(&mut self, full: bool) -> Result<Reading, String> {
        let mut r = self.status()?;
        if full && (self.bl_ok || self.bl_bad < 3) {
            // the controller needs a moment between two commands
            std::thread::sleep(self.settle / 2);
            let bl = self
                .t
                .query(Cmd::BatteryLevel)
                .ok()
                .and_then(|s| parse_bl(&s));
            match bl {
                Some(_) => {
                    self.bl_ok = true;
                    self.bl_bad = 0;
                }
                None => self.bl_bad = self.bl_bad.saturating_add(1),
            }
            r.charge = bl;
        }
        Ok(r)
    }

    fn set_beeper(&mut self, on: bool) -> Result<bool, String> {
        let now = self.status()?.flags.beeper();
        if now == on {
            return Ok(false);
        }
        self.t.query(Cmd::BeeperToggle)?;
        std::thread::sleep(self.settle);
        let after = self.status()?.flags.beeper();
        if after == on {
            Ok(true)
        } else {
            Err("the UPS did not change its beeper state".into())
        }
    }

    fn self_test(&mut self) -> Result<(), String> {
        let st = self.status()?;
        if st.flags.on_battery() {
            return Err("on battery already; the test is only allowed on mains".into());
        }
        if st.flags.testing() {
            return Err("a test is already running".into());
        }
        self.t.query(Cmd::Test10s).map(|_| ())
    }

    fn can_act(&self) -> bool {
        true
    }
}

/// Follows a self-test from the Q1 "test in progress" bit to a result.
#[derive(Clone, Debug, Default)]
pub struct TestWatch {
    started: Option<Instant>,
    seen: bool,
}

impl TestWatch {
    pub fn start(&mut self, now: Instant) {
        self.started = Some(now);
        self.seen = false;
    }
    pub fn running(&self) -> bool {
        self.started.is_some()
    }
    /// Feed each reading; returns the outcome once the test is over.
    pub fn feed(&mut self, r: &Reading, now: Instant) -> Option<TestOutcome> {
        let t0 = self.started?;
        if r.flags.testing() {
            self.seen = true;
            if now - t0 > Duration::from_secs(60) {
                self.started = None;
                return Some(TestOutcome::Unknown("still testing after 60 s".into()));
            }
            return None;
        }
        if !self.seen {
            if now - t0 < Duration::from_secs(8) {
                return None; // not started yet
            }
            self.started = None;
            return Some(TestOutcome::Unknown(
                "the UPS never reported a running test".into(),
            ));
        }
        self.started = None;
        Some(if r.flags.failed() || r.flags.battery_low() {
            TestOutcome::Failed(if r.flags.battery_low() {
                "battery low after the test".into()
            } else {
                "the UPS reports a fault after the test".into()
            })
        } else {
            TestOutcome::Passed(format!("battery {:.1} V at the end", r.batt_v))
        })
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A pretend UPS: answers like the SMTSE1500T and records every index.
    #[derive(Clone)]
    pub struct Mock {
        pub log: Arc<Mutex<Vec<u8>>>,
        pub bits: Arc<Mutex<u8>>,
        pub bl: String,
    }

    impl Mock {
        pub fn new(bits: u8) -> Self {
            Self {
                log: Arc::default(),
                bits: Arc::new(Mutex::new(bits)),
                bl: "BL100\r".into(),
            }
        }
    }

    impl Transport for Mock {
        fn query(&mut self, c: Cmd) -> Result<String, String> {
            self.log.lock().unwrap().push(c.index());
            let mut b = self.bits.lock().unwrap();
            Ok(match c {
                Cmd::Status => format!("(225.0 000.0 226.0 013 49.9 26.9 33.0 {:08b}\r", *b),
                Cmd::Rating => "#230.0 5.2 24.00 50.0\r".into(),
                Cmd::Firmware => "#V5.00\r".into(),
                Cmd::BatteryLevel => self.bl.clone(),
                Cmd::BeeperToggle => {
                    *b ^= 1;
                    String::new()
                }
                Cmd::Test10s => {
                    *b |= 0b100;
                    String::new()
                }
            })
        }
    }

    fn dev(m: &Mock) -> Megatec<Mock> {
        let mut d = Megatec::new(m.clone(), "MEC0003");
        d.settle = Duration::ZERO;
        d
    }

    #[test]
    fn parses_real_replies() {
        let r = parse_q1("(224.0 000.0 225.0 014 50.0 26.9 29.0 00001001\r").unwrap();
        assert_eq!((r.in_v, r.out_v, r.load, r.hz), (224.0, 225.0, 14.0, 50.0));
        assert_eq!((r.batt_v, r.temp), (26.9, Some(29.0)));
        assert!(r.flags.beeper() && r.flags.standby_type());
        assert!(!r.flags.on_battery() && !r.flags.testing() && !r.flags.failed());
        assert_eq!(parse_bl("BL100\r"), Some(100.0));
        assert_eq!(parse_bl(""), None, "0xf4 style empty reply");
        assert_eq!(parse_bl("BL250"), None);
        assert!(parse_q1("").is_none());
        assert!(parse_q1("(224.0 000.0").is_none());
        let mut i = Info::default();
        assert!(parse_f("#230.0 5.2 24.00 50.0\r", &mut i));
        assert_eq!(
            (i.rated_v, i.rated_a, i.battery_v),
            (Some(230.0), Some(5.2), Some(24.0))
        );
    }

    #[test]
    fn allowlist_is_exactly_six_known_indexes() {
        let all = [
            Cmd::Status,
            Cmd::Firmware,
            Cmd::Rating,
            Cmd::BatteryLevel,
            Cmd::BeeperToggle,
            Cmd::Test10s,
        ];
        let idx: Vec<u8> = all.iter().map(|c| c.index()).collect();
        assert_eq!(idx, [0x03, 0x0c, 0x0d, 0xf3, 0x07, 0x04]);
        // 0xf4 answered empty on the real unit: not allowed
        assert!(!idx.contains(&0xf4));
        assert_eq!(all.iter().filter(|c| c.is_action()).count(), 2);
    }

    #[test]
    fn poll_reads_q1_and_bl_only() {
        let m = Mock::new(0b0000_1001);
        let mut d = dev(&m);
        let r = d.poll(true).unwrap();
        assert_eq!(r.charge, Some(100.0));
        d.poll(false).unwrap(); // hidden: Q1 only
        assert_eq!(*m.log.lock().unwrap(), [0x03, 0xf3, 0x03]);
    }

    #[test]
    fn bad_bl_is_dropped_after_three_tries() {
        let mut m = Mock::new(0b0000_1001);
        m.bl = String::new();
        let mut d = dev(&m);
        for _ in 0..4 {
            assert_eq!(d.poll(true).unwrap().charge, None);
        }
        assert_eq!(
            *m.log.lock().unwrap(),
            [0x03, 0xf3, 0x03, 0xf3, 0x03, 0xf3, 0x03],
            "three tries, then BL is dropped"
        );
    }

    #[test]
    fn beeper_only_toggles_when_needed_and_verifies() {
        let m = Mock::new(0b0000_1001);
        let mut d = dev(&m);
        assert_eq!(d.set_beeper(true), Ok(false), "already on: nothing sent");
        assert_eq!(*m.log.lock().unwrap(), [0x03]);
        assert_eq!(d.set_beeper(false), Ok(true));
        assert_eq!(*m.log.lock().unwrap(), [0x03, 0x03, 0x07, 0x03]);
        assert_eq!(*m.bits.lock().unwrap() & 1, 0);
    }

    #[test]
    fn self_test_refused_on_battery_and_followed_to_a_result() {
        let m = Mock::new(0b1000_1001); // utility fail
        assert!(dev(&m).self_test().is_err());
        assert!(!m.log.lock().unwrap().contains(&0x04));

        let m = Mock::new(0b0000_1001);
        let mut d = dev(&m);
        d.self_test().unwrap();
        assert_eq!(*m.log.lock().unwrap(), [0x03, 0x04]);
        let t0 = Instant::now();
        let mut w = TestWatch::default();
        w.start(t0);
        let r = d.poll(false).unwrap();
        assert!(r.flags.testing());
        assert!(w.feed(&r, t0 + Duration::from_secs(2)).is_none());
        *m.bits.lock().unwrap() &= !0b100; // test over
        let r = d.poll(false).unwrap();
        match w.feed(&r, t0 + Duration::from_secs(12)) {
            Some(TestOutcome::Passed(_)) => {}
            o => panic!("{o:?}"),
        }
        assert!(!w.running());
    }

    /// fails the first `n` queries, then answers normally
    struct Flaky(Mock, u32);
    impl Transport for Flaky {
        fn query(&mut self, c: Cmd) -> Result<String, String> {
            if self.1 > 0 {
                self.1 -= 1;
                return Err("the UPS did not answer (unplugged?)".into());
            }
            self.0.query(c)
        }
    }

    #[test]
    fn one_glitch_is_retried_but_unplugging_is_an_error() {
        let mut d = Megatec::new(Flaky(Mock::new(0b1001), 1), "x");
        d.settle = Duration::ZERO;
        assert!(d.poll(false).is_ok(), "single failure survives");
        let mut d = Megatec::new(Flaky(Mock::new(0b1001), 2), "x");
        d.settle = Duration::ZERO;
        assert!(d.poll(false).is_err(), "two failures in a row = lost");
        assert!(
            d.poll(false).is_ok(),
            "and it recovers once it answers again"
        );
    }

    #[test]
    fn test_that_never_starts_is_reported() {
        let r = parse_q1("(224.0 000.0 225.0 014 50.0 26.9 29.0 00001001").unwrap();
        let t0 = Instant::now();
        let mut w = TestWatch::default();
        w.start(t0);
        assert!(w.feed(&r, t0 + Duration::from_secs(3)).is_none());
        assert!(matches!(
            w.feed(&r, t0 + Duration::from_secs(9)),
            Some(TestOutcome::Unknown(_))
        ));
    }
}
