//! Mapulse extension: OpenVPN.
//!
//! Talks to Mapulse over stdin / stdout with the line protocol described in
//! docs/extensions.md (one message per line, fields separated by tabs).
//! It drives OpenVPN Connect through its own command line, so saved logins
//! stay inside OpenVPN Connect and are never seen or stored here.
//!
//! Work only happens while Mapulse is visible (one status read per second);
//! while it is hidden the process just waits for a message or the hotkey.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::io::{BufRead, Write};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

#[cfg(windows)]
mod win;

enum Msg {
    Line(String),
    Hotkey,
    Profiles(Vec<Profile>),
    Eof,
}

/// Write one protocol line; fields may not contain tabs or newlines.
fn out(fields: &[&str]) {
    let mut s = String::with_capacity(64);
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            s.push('\t');
        }
        s.extend(f.chars().map(|c| {
            if c == '\t' || c == '\n' || c == '\r' {
                ' '
            } else {
                c
            }
        }));
    }
    s.push('\n');
    let mut o = std::io::stdout().lock();
    if o.write_all(s.as_bytes()).and_then(|_| o.flush()).is_err() {
        // Mapulse is gone
        std::process::exit(0);
    }
}

#[derive(Clone, PartialEq)]
pub enum Conn {
    /// OpenVPN Connect is not installed / not found
    Missing,
    Disconnected,
    Connecting,
    Paused,
    Connected,
}

/// What the log and the adapter say right now.
#[derive(Clone)]
pub struct Status {
    pub conn: Conn,
    /// server host of the current / last connection
    pub host: String,
    /// "udp" / "tcp"
    pub proto: String,
    /// seconds since the connection came up
    pub since_s: Option<u64>,
    /// last error event (AUTH_FAILED, ...), shown under the status
    pub note: String,
}

#[derive(Clone)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub host: String,
    pub proto: String,
}

pub fn fmt_rate(b: f64) -> String {
    if b < 1000.0 {
        format!("{b:.0} B/s")
    } else if b < 1000.0 * 1024.0 {
        format!("{:.1} KB/s", b / 1024.0)
    } else if b < 1000.0 * 1024.0 * 1024.0 {
        format!("{:.2} MB/s", b / 1048576.0)
    } else {
        format!("{:.2} GB/s", b / 1073741824.0)
    }
}

fn fmt_hms(s: u64) -> String {
    if s >= 86400 {
        format!(
            "{}d {:02}:{:02}:{:02}",
            s / 86400,
            s / 3600 % 24,
            s / 60 % 60,
            s % 60
        )
    } else {
        format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    }
}

struct State {
    tx: Sender<Msg>,
    visible: bool,
    profiles: Vec<Profile>,
    selected: String,
    hotkey: String,
    #[cfg(windows)]
    hk: Option<win::Hotkey>,
    status: Status,
    /// adapter octets (in, out) at the previous read
    prev: Option<(u64, u64, Instant)>,
    down: f64,
    up: f64,
    peak: f64,
    last_data: Option<Instant>,
    /// a connect / disconnect we asked for, shown until the log agrees
    pending: Option<(Conn, Instant)>,
    last_tick: Instant,
    fields_sent: bool,
}

impl State {
    fn new(tx: Sender<Msg>) -> Self {
        Self {
            tx,
            visible: false,
            profiles: Vec::new(),
            selected: String::new(),
            hotkey: String::new(),
            #[cfg(windows)]
            hk: None,
            status: Status {
                conn: Conn::Disconnected,
                host: String::new(),
                proto: String::new(),
                since_s: None,
                note: String::new(),
            },
            prev: None,
            down: 0.0,
            up: 0.0,
            peak: 0.0,
            last_data: None,
            pending: None,
            last_tick: Instant::now() - Duration::from_secs(10),
            fields_sent: false,
        }
    }

    fn handle(&mut self, line: &str) {
        let f: Vec<&str> = line.split('\t').collect();
        match f.as_slice() {
            ["set", key, value] => self.set(key, value),
            ["set", key] => self.set(key, ""),
            ["action", id] => self.action(id),
            ["visible", v] => {
                self.visible = *v == "1";
                if self.visible {
                    // fresh rates after a pause, not one huge average
                    self.prev = None;
                    self.last_tick = Instant::now() - Duration::from_secs(10);
                }
            }
            ["ready"] => {
                self.refresh_profiles();
                self.send_fields();
                self.tick();
            }
            _ => {}
        }
    }

    fn set(&mut self, key: &str, value: &str) {
        match key {
            "profile" => {
                self.selected = value.to_string();
                if self.fields_sent {
                    self.view();
                }
            }
            "hotkey" if self.hotkey != value.trim() => {
                self.hotkey = value.trim().to_string();
                self.apply_hotkey();
            }
            _ => {}
        }
    }

    fn apply_hotkey(&mut self) {
        #[cfg(windows)]
        {
            self.hk = None; // unregisters
            if !self.hotkey.is_empty() {
                match win::Hotkey::register(&self.hotkey, self.tx.clone(), || Msg::Hotkey) {
                    Ok(h) => self.hk = Some(h),
                    Err(e) => out(&["toast", &e]),
                }
            }
        }
        #[cfg(not(windows))]
        let _ = &self.tx;
    }

    /// the profile Connect uses: the chosen one, else the connected one, else the first
    fn target(&self) -> Option<&Profile> {
        self.profiles
            .iter()
            .find(|p| p.id == self.selected)
            .or_else(|| self.current())
            .or(self.profiles.first())
    }

    /// the profile matching the live (or last) connection
    fn current(&self) -> Option<&Profile> {
        let s = &self.status;
        if s.host.is_empty() {
            return None;
        }
        self.profiles
            .iter()
            .find(|p| p.host.eq_ignore_ascii_case(&s.host) && p.proto == s.proto)
            .or_else(|| {
                self.profiles
                    .iter()
                    .find(|p| p.host.eq_ignore_ascii_case(&s.host))
            })
    }

    fn action(&mut self, id: &str) {
        match id {
            "toggle" => self.toggle(),
            "connect" => self.connect(),
            "disconnect" => self.disconnect(),
            "refresh" => {
                self.refresh_profiles();
                self.send_fields();
            }
            #[cfg(windows)]
            "import" => {
                if let Some(path) = win::pick_ovpn() {
                    match win::import(&path) {
                        Ok(()) => out(&["toast", "Profile imported"]),
                        Err(e) => out(&["toast", &e]),
                    }
                    self.refresh_profiles();
                    self.send_fields();
                }
            }
            #[cfg(windows)]
            "open" => win::open_app(),
            _ => {}
        }
        self.tick();
    }

    fn toggle(&mut self) {
        match self.status.conn {
            Conn::Connected | Conn::Connecting | Conn::Paused => self.disconnect(),
            _ => self.connect(),
        }
    }

    fn connect(&mut self) {
        let Some(p) = self.target().cloned() else {
            out(&[
                "toast",
                "No OpenVPN profile yet: import one in Settings > Extensions",
            ]);
            return;
        };
        #[cfg(windows)]
        {
            // switching servers: drop the old tunnel first
            if self.status.conn == Conn::Connected
                && let Some(c) = self.current()
                && c.id != p.id
            {
                let _ = win::disconnect(&c.id.clone());
            }
            match win::connect(&p.id) {
                Ok(()) => self.pending = Some((Conn::Connecting, Instant::now())),
                Err(e) => out(&["toast", &e]),
            }
        }
        #[cfg(not(windows))]
        let _ = p;
    }

    fn disconnect(&mut self) {
        #[cfg(windows)]
        {
            let id = self
                .current()
                .or(self.target())
                .map(|p| p.id.clone())
                .unwrap_or_default();
            match win::disconnect(&id) {
                Ok(()) => self.pending = Some((Conn::Disconnected, Instant::now())),
                Err(e) => out(&["toast", &e]),
            }
        }
    }

    /// The quick list from the profile files now; the full one (names) from
    /// OpenVPN Connect's command line, which takes seconds, arrives later.
    fn refresh_profiles(&mut self) {
        #[cfg(windows)]
        {
            if self.profiles.is_empty() {
                self.profiles = win::quick_profiles();
            }
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(Msg::Profiles(win::list_profiles()));
            });
        }
    }

    fn send_fields(&mut self) {
        let opts: Vec<String> = self
            .profiles
            .iter()
            .map(|p| format!("{}={}", p.id, p.name.replace(['|', '='], " ")))
            .collect();
        let sel = self.target().map(|p| p.id.clone()).unwrap_or_default();
        out(&["fields"]);
        out(&[
            "field",
            "profile",
            "choice",
            "Profile",
            &sel,
            &opts.join("|"),
            "The profile Connect uses.",
        ]);
        out(&[
            "field",
            "hotkey",
            "text",
            "Connect / disconnect hotkey",
            &self.hotkey,
            "",
            "For example Ctrl+Alt+V. Works while the window is hidden or click-through. Empty = off.",
        ]);
        out(&[
            "field",
            "import",
            "action",
            "Import .ovpn profile",
            "",
            "",
            "Adds a profile to OpenVPN Connect. Logins stay in OpenVPN Connect.",
        ]);
        out(&["field", "refresh", "action", "Refresh profiles", "", "", ""]);
        out(&[
            "field",
            "open",
            "action",
            "Open OpenVPN Connect",
            "",
            "",
            "",
        ]);
        self.fields_sent = true;
    }

    /// One status read (called once a second while visible, and after actions).
    fn tick(&mut self) {
        self.last_tick = Instant::now();
        #[cfg(windows)]
        {
            self.status = win::status();
            let now = Instant::now();
            match win::adapter_octets() {
                Some((rx, tx)) => {
                    if let Some((prx, ptx, at)) = self.prev {
                        let dt = now.duration_since(at).as_secs_f64().max(0.05);
                        self.down = rx.saturating_sub(prx) as f64 / dt;
                        self.up = tx.saturating_sub(ptx) as f64 / dt;
                        if rx != prx {
                            self.last_data = Some(now);
                        }
                    }
                    self.prev = Some((rx, tx, now));
                }
                None => {
                    // no tunnel adapter up: whatever the log says, it is down
                    if self.status.conn == Conn::Connected {
                        self.status.conn = Conn::Disconnected;
                    }
                    self.prev = None;
                    self.down = 0.0;
                    self.up = 0.0;
                }
            }
        }
        if self.status.conn != Conn::Connected {
            self.peak = 0.0;
            self.last_data = None;
        } else {
            self.peak = self.peak.max(self.down).max(self.up);
        }
        if let Some((want, at)) = &self.pending {
            let agreed = match want {
                Conn::Connecting => self.status.conn == Conn::Connected,
                _ => self.status.conn == Conn::Disconnected,
            };
            if agreed || at.elapsed() > Duration::from_secs(45) {
                self.pending = None;
            }
        }
        self.view();
    }

    fn view(&self) {
        let s = &self.status;
        let mut conn = s.conn.clone();
        if let Some((want, _)) = &self.pending
            && conn != Conn::Missing
        {
            conn = match want {
                Conn::Connecting if conn != Conn::Connected => Conn::Connecting,
                Conn::Disconnected if conn != Conn::Disconnected => Conn::Connecting,
                _ => conn,
            };
        }
        let disconnecting =
            matches!(self.pending, Some((Conn::Disconnected, _))) && conn == Conn::Connecting;
        let (tone, head) = match conn {
            Conn::Missing => ("bad", "OpenVPN Connect not found"),
            Conn::Disconnected => ("idle", "Disconnected"),
            Conn::Connecting if disconnecting => ("warn", "Disconnecting..."),
            Conn::Connecting => ("warn", "Connecting..."),
            Conn::Paused => ("warn", "Paused"),
            Conn::Connected => ("ok", "Connected"),
        };
        out(&["val", "down", "Down", "bps", &format!("{:.0}", self.down)]);
        out(&["val", "up", "Up", "bps", &format!("{:.0}", self.up)]);
        let since = s.since_s.filter(|_| conn == Conn::Connected).unwrap_or(0);
        out(&["val", "time", "Connected for", "s", &since.to_string()]);
        out(&["begin"]);
        out(&["head", tone, head]);
        let p = if conn == Conn::Connected || conn == Conn::Connecting && !disconnecting {
            self.current().or(self.target())
        } else {
            self.target()
        };
        match p {
            Some(p) => out(&["line", &p.name, ""]),
            None if conn != Conn::Missing => out(&["line", "No profile", "import one in Settings"]),
            None => out(&["line", "Install OpenVPN Connect", "openvpn.net"]),
        }
        if conn == Conn::Connected {
            out(&["line", &fmt_hms(since), ""]);
            out(&["graph", "down", "up"]);
            out(&["row", "Down", &fmt_rate(self.down), "down"]);
            out(&["row", "Up", &fmt_rate(self.up), "up"]);
            out(&["row", "Peak", &fmt_rate(self.peak), ""]);
            let ago = self
                .last_data
                .map(|t| format!("~{} sec ago", t.elapsed().as_secs()))
                .unwrap_or_else(|| "-".into());
            out(&["row", "Last data", &ago, ""]);
        } else if !s.note.is_empty() {
            out(&["line", &s.note, ""]);
        }
        match conn {
            Conn::Missing => {}
            Conn::Connected | Conn::Paused => out(&["button", "toggle", "Disconnect", "danger"]),
            Conn::Connecting if disconnecting => {
                out(&["button", "toggle", "Disconnecting...", "off"])
            }
            Conn::Connecting => out(&["button", "toggle", "Cancel", "normal"]),
            Conn::Disconnected => out(&["button", "toggle", "Connect", "primary"]),
        }
        out(&["end"]);
    }
}

fn main() {
    #[cfg(windows)]
    win::clean_stale_captures();
    let (tx, rx) = mpsc::channel::<Msg>();
    let tx_in = tx.clone();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(l) => {
                    if tx_in.send(Msg::Line(l)).is_err() {
                        return;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = tx_in.send(Msg::Eof);
    });
    out(&["hello", "1", "OpenVPN", env!("CARGO_PKG_VERSION")]);
    let mut st = State::new(tx);
    loop {
        let wait = if st.visible {
            Duration::from_secs(1).saturating_sub(st.last_tick.elapsed())
        } else {
            Duration::from_secs(3600)
        };
        match rx.recv_timeout(wait) {
            Ok(Msg::Line(l)) => st.handle(&l),
            Ok(Msg::Hotkey) => {
                // status may be stale while hidden
                st.tick();
                st.action("toggle");
            }
            Ok(Msg::Profiles(p)) => {
                if !p.is_empty() {
                    st.profiles = p;
                    st.send_fields();
                    st.view();
                }
            }
            Ok(Msg::Eof) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if st.visible && st.fields_sent && st.last_tick.elapsed() >= Duration::from_millis(990) {
            st.tick();
        }
    }
}
