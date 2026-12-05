//! Read-only NUT client (upsd, TCP 3493): `LIST VAR <ups>` once per poll.
//! No INSTCMD / SET is ever sent, so it cannot control the UPS.

use super::{Flags, Info, Reading, Source};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub struct Nut {
    addr: String,
    ups: String,
    conn: Option<BufReader<TcpStream>>,
    name: String,
}

impl Nut {
    pub fn new(host: &str, port: u16, ups: &str) -> Self {
        Self {
            addr: format!("{host}:{port}"),
            ups: ups.to_string(),
            conn: None,
            name: format!("{ups}@{host}"),
        }
    }

    fn conn(&mut self) -> Result<&mut BufReader<TcpStream>, String> {
        if self.conn.is_none() {
            let a = self
                .addr
                .to_socket_addrs()
                .map_err(|e| e.to_string())?
                .next()
                .ok_or("no address")?;
            let s = TcpStream::connect_timeout(&a, Duration::from_secs(2))
                .map_err(|e| e.to_string())?;
            s.set_read_timeout(Some(Duration::from_secs(3))).ok();
            s.set_write_timeout(Some(Duration::from_secs(3))).ok();
            self.conn = Some(BufReader::new(s));
        }
        Ok(self.conn.as_mut().unwrap())
    }

    fn vars(&mut self) -> Result<Vec<(String, String)>, String> {
        let ups = self.ups.clone();
        let r = (|| {
            let c = self.conn()?;
            c.get_mut()
                .write_all(format!("LIST VAR {ups}\n").as_bytes())
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            let mut line = String::new();
            loop {
                line.clear();
                if c.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
                    return Err("upsd closed the connection".to_string());
                }
                let l = line.trim_end();
                if let Some(e) = l.strip_prefix("ERR ") {
                    return Err(format!("upsd: {e}"));
                }
                if l.starts_with("END LIST VAR") {
                    return Ok(out);
                }
                if let Some(kv) = parse_var(l) {
                    out.push(kv);
                }
            }
        })();
        if r.is_err() {
            self.conn = None;
        }
        r
    }
}

/// `VAR ups input.voltage "230.0"` -> (input.voltage, 230.0)
fn parse_var(l: &str) -> Option<(String, String)> {
    let rest = l.strip_prefix("VAR ")?;
    let (_, rest) = rest.split_once(' ')?;
    let (k, v) = rest.split_once(' ')?;
    Some((
        k.to_string(),
        v.trim().trim_matches('"').replace("\\\"", "\""),
    ))
}

pub fn reading(vars: &[(String, String)]) -> Option<Reading> {
    let get = |k: &str| vars.iter().find(|x| x.0 == k).map(|x| x.1.as_str());
    let f = |k: &str| get(k).and_then(|v| v.parse::<f32>().ok());
    let status = get("ups.status").unwrap_or("");
    let mut bits = 0u8;
    for t in status.split_whitespace() {
        bits |= match t {
            "OB" => Flags::UTILITY_FAIL,
            "LB" => Flags::BATTERY_LOW,
            "BOOST" | "TRIM" | "BYPASS" => Flags::AVR,
            "ALARM" | "OVER" => Flags::FAILED,
            "CAL" | "TEST" => Flags::TESTING,
            "FSD" => Flags::SHUTDOWN,
            _ => 0,
        };
    }
    if get("ups.beeper.status") == Some("enabled") {
        bits |= Flags::BEEPER;
    }
    Some(Reading {
        in_v: f("input.voltage")?,
        fault_v: f("input.voltage.fault"),
        out_v: f("output.voltage").unwrap_or(0.0),
        load: f("ups.load").unwrap_or(0.0),
        hz: f("input.frequency")
            .or(f("output.frequency"))
            .unwrap_or(0.0),
        batt_v: f("battery.voltage").unwrap_or(0.0),
        temp: f("ups.temperature"),
        flags: Flags(bits),
        charge: f("battery.charge"),
        runtime_s: f("battery.runtime"),
    })
}

impl Source for Nut {
    fn name(&self) -> &str {
        &self.name
    }
    fn info(&mut self) -> Info {
        let v = self.vars().unwrap_or_default();
        let get = |k: &str| v.iter().find(|x| x.0 == k).map(|x| x.1.clone());
        let f = |k: &str| get(k).and_then(|x| x.parse().ok());
        Info {
            protocol: format!("NUT {}", self.addr),
            model: [get("device.mfr"), get("device.model").or(get("ups.model"))]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" "),
            firmware: get("ups.firmware").unwrap_or_default(),
            rated_v: f("input.voltage.nominal").or(f("output.voltage.nominal")),
            rated_a: f("ups.current.nominal"),
            battery_v: f("battery.voltage.nominal"),
            rated_hz: f("input.frequency.nominal"),
            rated_va: f("ups.power.nominal"),
            rated_w: f("ups.realpower.nominal"),
        }
    }
    fn poll(&mut self, _full: bool) -> Result<Reading, String> {
        let v = self.vars()?;
        reading(&v).ok_or_else(|| "upsd sent no input.voltage".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;

    #[test]
    fn talks_to_a_mock_upsd_read_only() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let srv = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut seen = String::new();
            let mut buf = [0u8; 256];
            for _ in 0..2 {
                let n = s.read(&mut buf).unwrap();
                let cmd = String::from_utf8_lossy(&buf[..n]).to_string();
                seen.push_str(&cmd);
                s.write_all(
                    b"BEGIN LIST VAR myups\n\
VAR myups device.model \"SMT1500\"\n\
VAR myups input.voltage \"229.0\"\n\
VAR myups output.voltage \"230.0\"\n\
VAR myups ups.load \"21\"\n\
VAR myups input.frequency \"50.0\"\n\
VAR myups battery.voltage \"27.1\"\n\
VAR myups battery.charge \"98\"\n\
VAR myups battery.runtime \"1800\"\n\
VAR myups ups.status \"OB LB\"\n\
VAR myups ups.beeper.status \"enabled\"\n\
END LIST VAR myups\n",
                )
                .unwrap();
            }
            seen
        });
        let mut n = Nut::new("127.0.0.1", port, "myups");
        assert_eq!(n.info().model, "SMT1500");
        let r = n.poll(true).unwrap();
        assert_eq!(
            (r.in_v, r.load, r.charge, r.runtime_s),
            (229.0, 21.0, Some(98.0), Some(1800.0))
        );
        assert!(r.flags.on_battery() && r.flags.battery_low() && r.flags.beeper());
        let seen = srv.join().unwrap();
        assert_eq!(
            seen, "LIST VAR myups\nLIST VAR myups\n",
            "only reads are sent"
        );
        assert!(n.set_beeper(true).is_err(), "NUT source is read-only");
    }
}
