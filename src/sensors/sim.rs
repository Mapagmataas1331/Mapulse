//! Simulated sensors for trying features the PC doesn't have (a water pump).
//! Developer-only: enabled by env `MAPULSE_SIM_PUMP=1` (no setting in the UI);
//! `MAPULSE_SIM_PUMP=stopped` simulates a failed pump (0 rpm).

use super::{Backend, Batch, Kind, SourceState};

pub struct Sim {
    t: f32,
    stopped: bool,
}

impl Sim {
    pub fn new() -> Self {
        Self {
            t: 0.0,
            stopped: std::env::var("MAPULSE_SIM_PUMP").is_ok_and(|v| v == "stopped"),
        }
    }
}

impl Backend for Sim {
    fn poll(&mut self, b: &mut Batch) {
        self.t += 1.0;
        let wobble = (self.t * 0.7).sin();
        // an AIO cooler as LHM reports it: pump channel + radiator fans
        b.push(
            "sim/aio/pump",
            "Simulated AIO cooler",
            "Pump",
            Kind::Fan,
            if self.stopped {
                0.0
            } else {
                2650.0 + wobble * 12.0
            },
        );
        b.push(
            "sim/aio/fan/1",
            "Simulated AIO cooler",
            "Fan #1",
            Kind::Fan,
            1050.0 + wobble * 90.0,
        );
        b.push(
            "sim/aio/temp",
            "Simulated AIO cooler",
            "Liquid temperature",
            Kind::Temperature,
            31.5 + wobble * 0.4,
        );
        // a pump on an unnamed board header: steady high rpm, suggestion only
        b.push(
            "sim/board/fan7",
            "Simulated board",
            "Fan #7",
            Kind::Fan,
            3100.0 + (self.t * 1.3).sin() * 15.0,
        );
        b.status(
            "Simulated pump",
            SourceState::Active,
            "MAPULSE_SIM_PUMP test sensors",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, FanRole};
    use crate::fans;

    #[test]
    fn simulated_pump_is_detected_and_suggested() {
        let mut store = super::super::Store::default();
        let mut sim = Sim::new();
        let mut b = Batch::default();
        for _ in 0..25 {
            b.reset();
            sim.poll(&mut b);
            store.apply(&b);
        }
        let mut cfg = Config::default();
        let pumps: Vec<&str> = fans::pumps(&cfg, &store)
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(pumps, ["sim/aio/pump"]);
        let rad = store.get("sim/aio/fan/1").unwrap();
        assert_eq!(fans::role(&cfg, &store, rad), FanRole::Radiator);
        assert_eq!(fans::icon(&cfg, &store, rad), fans::Icon::Radiator);
        // the unnamed header is only a suggestion until the user marks it
        let h = store.get("sim/board/fan7").unwrap();
        assert!(fans::pump_like(h).is_some());
        assert_eq!(fans::role(&cfg, &store, h), FanRole::Auto);
        cfg.fans.entry("sim/board/fan7").role = FanRole::Pump;
        cfg.fans.entry("sim/board/fan7").name = "Loop pump".into();
        let h = store.get("sim/board/fan7").unwrap();
        assert_eq!(fans::icon(&cfg, &store, h), fans::Icon::Pump);
        assert_eq!(fans::name(&cfg, &store, h), "Loop pump");
        assert_eq!(fans::pumps(&cfg, &store).len(), 2);
        // config round-trip
        let txt = toml::to_string_pretty(&cfg).unwrap();
        let back: Config = toml::from_str(&txt).unwrap();
        assert_eq!(back.fans, cfg.fans);
    }
}
