//! Extensions: small separate programs that add a tile (and readings) for
//! another app, e.g. an OpenVPN client. None are installed by default; the
//! Extensions page in Settings installs official ones from the release's
//! extensions.toml, checks each download against its SHA-256 and keeps them
//! in <config dir>/extensions/<id>/.
//!
//! An extension runs only while it is turned on. It talks to Mapulse over
//! its stdin / stdout, one tab-separated message per line (see
//! docs/extensions.md), is told when the window is hidden (it then stops
//! polling) and exits when its stdin closes, so it never outlives Mapulse.

use crate::sensors::{Batch, Kind, Sensor, Store};
use crate::theme::{self, *};
use egui::{Align2, Color32, Id, Painter, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// The official list, published with every release.
pub const INDEX_URL: &str =
    "https://github.com/Mapagmataas1331/Mapulse/releases/latest/download/extensions.toml";
/// Downloads from the official index must come from this repository's releases.
const OFFICIAL_PREFIX: &str = "https://github.com/Mapagmataas1331/Mapulse/releases/";
/// Development: a local file or URL used instead of the official index;
/// its entries may point at local files.
pub const DEV_ENV: &str = "MAPULSE_EXT_INDEX";
const MAX_INDEX: usize = 64 * 1024;
const MAX_BIN: usize = 32 << 20;
/// protocol version spoken with extensions
const PROTO: &str = "2";
const MAX_SUBS: usize = 64;
const MAX_ALERT_EVENTS: usize = 8;

/// Which build of an extension this Mapulse runs.
pub const TARGET: &str = if cfg!(all(windows, target_arch = "x86_64")) {
    "windows-x86_64"
} else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    "linux-x86_64"
} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    "linux-aarch64"
} else {
    "unsupported"
};

/// Saved per extension in mapulse.toml: [extensions.<id>]
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct ExtCfg {
    pub enabled: bool,
    /// values of the fields the extension declares (profile, hotkey, ...)
    pub settings: BTreeMap<String, String>,
}

// ------------------------------------------------------------------ index

#[derive(Deserialize, Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub version: String,
    #[serde(default)]
    pub files: Vec<FileEntry>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct FileEntry {
    /// windows-x86_64, linux-x86_64, linux-aarch64
    pub target: String,
    pub url: String,
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
}

impl Entry {
    pub fn file(&self) -> Option<&FileEntry> {
        self.files.iter().find(|f| f.target == TARGET)
    }
}

#[derive(Deserialize)]
struct Index {
    #[serde(default, rename = "extension")]
    list: Vec<Entry>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn parse_index(text: &str, dev: bool) -> Result<Vec<Entry>, String> {
    let idx: Index = toml::from_str(text).map_err(|e| format!("Extension list unreadable: {e}"))?;
    Ok(idx
        .list
        .into_iter()
        .filter(|e| valid_id(&e.id))
        .map(|mut e| {
            // official list: only this repository's release downloads
            e.files.retain(|f| {
                (dev || f.url.starts_with(OFFICIAL_PREFIX))
                    && f.sha256.len() == 64
                    && f.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            });
            e
        })
        .collect())
}

pub fn dev_index() -> Option<String> {
    std::env::var(DEV_ENV).ok().filter(|s| !s.trim().is_empty())
}

/// https:// through the app's downloader; local paths only for the dev index
fn fetch(src: &str, max: usize, dev: bool) -> Result<Vec<u8>, String> {
    if src.starts_with("https://") {
        return crate::update::http_get(src, max, &mut |_, _| {});
    }
    if !dev {
        return Err("Only HTTPS downloads are allowed".into());
    }
    let path = src.strip_prefix("file:///").unwrap_or(src);
    let data = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    if data.len() > max {
        return Err("File is unexpectedly large".into());
    }
    Ok(data)
}

// -------------------------------------------------------------- installed

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Installed {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub sha256: String,
}

pub fn root() -> PathBuf {
    crate::config::dir().join("extensions")
}

fn exe_name(id: &str) -> String {
    if cfg!(windows) {
        format!("{id}.exe")
    } else {
        id.to_string()
    }
}

fn load_installed() -> Vec<Installed> {
    let mut v = Vec::new();
    let Ok(rd) = std::fs::read_dir(root()) else {
        return v;
    };
    for e in rd.flatten() {
        let id = e.file_name().to_string_lossy().into_owned();
        if !valid_id(&id) || !e.path().join(exe_name(&id)).is_file() {
            continue;
        }
        let meta = std::fs::read_to_string(e.path().join("installed.toml"))
            .ok()
            .and_then(|t| toml::from_str::<Installed>(&t).ok())
            .unwrap_or_default();
        v.push(Installed {
            name: if meta.name.is_empty() {
                id.clone()
            } else {
                meta.name
            },
            id,
            ..meta
        });
    }
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

fn install_files(e: &Entry, dev: bool) -> Result<Installed, String> {
    let f = e.file().ok_or("Not available for this system")?;
    let data = fetch(&f.url, MAX_BIN, dev)?;
    if f.size != 0 && data.len() as u64 != f.size {
        return Err("Download is incomplete, try again".into());
    }
    let got = crate::update::hex(&crate::update::sha256(&data));
    if !got.eq_ignore_ascii_case(&f.sha256) {
        return Err("Download does not match its checksum, not installed".into());
    }
    let dir = root().join(&e.id);
    std::fs::create_dir_all(&dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    let exe = dir.join(exe_name(&e.id));
    let tmp = dir.join(format!("{}.part", exe_name(&e.id)));
    std::fs::write(&tmp, &data).map_err(|err| format!("{}: {err}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755));
    }
    // the old process was stopped before this thread started; it may take
    // a moment for Windows to release the file
    let mut tries = 0;
    while let Err(err) = std::fs::rename(&tmp, &exe) {
        tries += 1;
        if tries > 20 {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("{}: {err}", exe.display()));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let meta = Installed {
        id: e.id.clone(),
        name: e.name.clone(),
        version: e.version.clone(),
        description: e.description.clone(),
        sha256: got,
    };
    let _ = std::fs::write(
        dir.join("installed.toml"),
        toml::to_string(&meta).unwrap_or_default(),
    );
    Ok(meta)
}

// ---------------------------------------------------------------- runtime

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Tone {
    #[default]
    Idle,
    Ok,
    Warn,
    Bad,
}

#[derive(Clone, PartialEq, Debug)]
pub enum FieldKind {
    Text,
    Choice,
    Bool,
    Action,
}

#[derive(Clone, Debug)]
pub struct Field {
    pub key: String,
    pub kind: FieldKind,
    pub label: String,
    pub value: String,
    /// (value, label) for choices
    pub options: Vec<(String, String)>,
    pub help: String,
}

#[derive(Clone, Debug)]
pub struct Button {
    pub id: String,
    pub label: String,
    /// primary / danger / normal / off
    pub style: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bar {
    pub label: String,
    pub frac: f32,
    pub value: String,
    pub tone: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ring {
    pub label: String,
    pub frac: f32,
    pub value: String,
    pub tone: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Select {
    pub id: String,
    pub selected: usize,
    /// (value, label)
    pub options: Vec<(String, String)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum AlertLevel {
    #[default]
    Clear,
    Info,
    Warn,
    Crit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtAlert {
    pub level: AlertLevel,
    pub title: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlertEvent {
    pub ext_id: String,
    pub ext_name: String,
    pub level: AlertLevel,
    pub title: String,
    pub message: String,
}

/// What the tile shows, replaced as a whole on each "end".
#[derive(Clone, Debug, Default)]
pub struct View {
    pub tone: Tone,
    pub head: String,
    /// (text, dim text)
    pub lines: Vec<(String, String)>,
    pub bars: Vec<Bar>,
    pub rings: Vec<Ring>,
    /// value keys plotted together
    pub graph: Vec<String>,
    /// (label, value, colour hint)
    pub rows: Vec<(String, String, String)>,
    pub selects: Vec<Select>,
    pub buttons: Vec<Button>,
}

#[derive(Clone, Debug)]
struct Val {
    key: String,
    name: String,
    unit: String,
    value: f32,
}

#[derive(Default)]
pub struct Live {
    pub name: String,
    pub version: String,
    pub fields: Vec<Field>,
    pub view: View,
    pub alert: Option<ExtAlert>,
    draft: View,
    vals: Vec<Val>,
    toasts: Vec<String>,
    alert_events: Vec<ExtAlert>,
    subs: Vec<String>,
}

#[derive(Default)]
struct ApplyResult {
    repaint: bool,
    sub_delta: isize,
    alert_event: Option<ExtAlert>,
}

fn parse_options(raw: &str) -> Vec<(String, String)> {
    raw.split('|')
        .filter(|o| !o.is_empty())
        .map(|o| match o.split_once('=') {
            Some((v, l)) => (v.to_string(), l.to_string()),
            None => (o.to_string(), o.to_string()),
        })
        .collect()
}

fn parse_frac(raw: Option<&str>) -> f32 {
    raw.and_then(|s| s.parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
        .clamp(0.0, 1.0)
}

#[cfg(test)]
fn next_select_option(s: &Select) -> Option<(usize, &str)> {
    if s.options.len() < 2 {
        return None;
    }
    let next = (s.selected + 1) % s.options.len();
    Some((next, s.options[next].0.as_str()))
}

/// Lay out selector pills above bottom.
/// When 2+ selectors are present and avail_height leaves enough vertical room
/// for both the remaining tile content (content_needed) and stacked full-width
/// rows, each selector gets its own full-width row so long labels remain readable.
/// Returns (rects, total_height_used).
fn select_rects(
    count: usize,
    x: f32,
    w: f32,
    bottom: f32,
    sh: f32,
    avail_height: f32,
    content_needed: f32,
) -> (Vec<Rect>, f32) {
    if count == 0 || avail_height < sh {
        return (Vec::new(), 0.0);
    }
    let row_gap = 5.0;
    let col_gap = 6.0;
    let stacked_h = count as f32 * sh + (count - 1) as f32 * row_gap;
    let stack = count >= 2 && avail_height >= content_needed + stacked_h + 6.0;
    if stack {
        let top = bottom - stacked_h;
        let rects = (0..count)
            .map(|i| Rect::from_min_size(pos2(x, top + i as f32 * (sh + row_gap)), vec2(w, sh)))
            .collect();
        (rects, stacked_h)
    } else {
        let n = count as f32;
        let sw = (w - col_gap * (n - 1.0)) / n;
        let rects = (0..count)
            .map(|i| {
                Rect::from_min_size(
                    pos2(x + i as f32 * (sw + col_gap), bottom - sh),
                    vec2(sw, sh),
                )
            })
            .collect();
        (rects, sh)
    }
}

impl Live {
    /// Apply one line from the extension; true when the UI should repaint.
    #[cfg(test)]
    fn apply(&mut self, line: &str) -> bool {
        self.apply_line(line).repaint
    }

    fn apply_line(&mut self, line: &str) -> ApplyResult {
        let f: Vec<&str> = line.trim_end_matches('\r').split('\t').collect();
        let get = |i: usize| f.get(i).copied().unwrap_or("").to_string();
        match f[0] {
            "hello" => {
                self.name = get(2);
                self.version = get(3);
            }
            "fields" => self.fields.clear(),
            "field" => {
                let kind = match f.get(2).copied().unwrap_or("") {
                    "choice" => FieldKind::Choice,
                    "bool" => FieldKind::Bool,
                    "action" => FieldKind::Action,
                    _ => FieldKind::Text,
                };
                let options = parse_options(&get(5));
                let fld = Field {
                    key: get(1),
                    kind,
                    label: get(3),
                    value: get(4),
                    options,
                    help: get(6),
                };
                match self.fields.iter_mut().find(|x| x.key == fld.key) {
                    Some(x) => *x = fld,
                    None => self.fields.push(fld),
                }
                return ApplyResult {
                    repaint: true,
                    ..Default::default()
                };
            }
            "val" => {
                let value = f
                    .get(4)
                    .and_then(|v| v.parse::<f32>().ok())
                    .unwrap_or(f32::NAN);
                let v = Val {
                    key: get(1),
                    name: get(2),
                    unit: get(3),
                    value,
                };
                match self.vals.iter_mut().find(|x| x.key == v.key) {
                    Some(x) => *x = v,
                    None => self.vals.push(v),
                }
            }
            "begin" => self.draft = View::default(),
            "head" => {
                self.draft.tone = match f.get(1).copied().unwrap_or("") {
                    "ok" => Tone::Ok,
                    "warn" => Tone::Warn,
                    "bad" => Tone::Bad,
                    _ => Tone::Idle,
                };
                self.draft.head = get(2);
            }
            "line" => self.draft.lines.push((get(1), get(2))),
            "bar" => self.draft.bars.push(Bar {
                label: get(1),
                frac: parse_frac(f.get(2).copied()),
                value: get(3),
                tone: get(4),
            }),
            "ring" => self.draft.rings.push(Ring {
                label: get(1),
                frac: parse_frac(f.get(2).copied()),
                value: get(3),
                tone: get(4),
            }),
            "graph" => self.draft.graph = f[1..].iter().map(|s| s.to_string()).collect(),
            "row" => self.draft.rows.push((get(1), get(2), get(3))),
            "select" => {
                let id = get(1);
                let options = parse_options(&get(3));
                if !id.is_empty() && !options.is_empty() {
                    let selected = f
                        .get(2)
                        .and_then(|s| s.parse::<usize>().ok())
                        .unwrap_or(0)
                        .min(options.len() - 1);
                    self.draft.selects.push(Select {
                        id,
                        selected,
                        options,
                    });
                }
            }
            "button" => self.draft.buttons.push(Button {
                id: get(1),
                label: get(2),
                style: get(3),
            }),
            "end" => {
                self.view = std::mem::take(&mut self.draft);
                return ApplyResult {
                    repaint: true,
                    ..Default::default()
                };
            }
            "toast" => {
                if self.toasts.len() < 4 {
                    self.toasts.push(get(1));
                }
                return ApplyResult {
                    repaint: true,
                    ..Default::default()
                };
            }
            "alert" => {
                let level = match f.get(1).copied().unwrap_or("") {
                    "info" => AlertLevel::Info,
                    "warn" => AlertLevel::Warn,
                    "crit" => AlertLevel::Crit,
                    "clear" | "" => AlertLevel::Clear,
                    _ => return ApplyResult::default(),
                };
                if level == AlertLevel::Clear {
                    if self.alert.take().is_some() {
                        return ApplyResult {
                            repaint: true,
                            ..Default::default()
                        };
                    }
                } else {
                    let a = ExtAlert {
                        level,
                        title: get(2),
                        message: get(3),
                    };
                    let changed = self.alert.as_ref() != Some(&a);
                    self.alert = Some(a.clone());
                    if changed && self.alert_events.len() < MAX_ALERT_EVENTS {
                        self.alert_events.push(a.clone());
                    }
                    return ApplyResult {
                        repaint: true,
                        alert_event: changed.then_some(a),
                        ..Default::default()
                    };
                }
            }
            "sub" => {
                let pat = get(1);
                if !pat.is_empty()
                    && self.subs.len() < MAX_SUBS
                    && !self.subs.iter().any(|s| s == &pat)
                {
                    self.subs.push(pat);
                    return ApplyResult {
                        sub_delta: 1,
                        ..Default::default()
                    };
                }
            }
            "unsub" => {
                let pat = get(1);
                if pat.is_empty() || pat == "*" {
                    let removed = self.subs.len() as isize;
                    self.subs.clear();
                    return ApplyResult {
                        sub_delta: -removed,
                        ..Default::default()
                    };
                } else if let Some(idx) = self.subs.iter().position(|s| s == &pat) {
                    self.subs.remove(idx);
                    return ApplyResult {
                        sub_delta: -1,
                        ..Default::default()
                    };
                }
            }
            _ => {}
        }
        ApplyResult::default()
    }
}

struct Proc {
    child: Child,
    stdin: ChildStdin,
    live: Arc<Mutex<Live>>,
}

impl Proc {
    fn send(&mut self, fields: &[&str]) {
        let mut s = fields
            .iter()
            .map(|f| f.replace(['\t', '\n', '\r'], " "))
            .collect::<Vec<_>>()
            .join("\t");
        s.push('\n');
        let _ = self.stdin.write_all(s.as_bytes());
        let _ = self.stdin.flush();
    }
}

pub enum IndexState {
    None,
    Loading,
    Ready(Vec<Entry>),
    Failed(String),
}

enum HitKind {
    Button(String),
    Select {
        id: String,
        selected: usize,
        options: Vec<(String, String)>,
    },
}

#[derive(Clone, Debug)]
struct OpenSelect {
    ext: String,
    id: String,
    anchor: Rect,
    selected: usize,
    options: Vec<(String, String)>,
}

type AlertHook = Box<dyn Fn(&AlertEvent) + Send + Sync>;

/// Total active sensor subscription patterns across all running extensions.
/// Checked with a single relaxed atomic load on every sensor tick so there is
/// zero overhead when no extension subscribes.
static SUB_COUNT: AtomicUsize = AtomicUsize::new(0);
static ALERT_HOOK: LazyLock<Mutex<Option<AlertHook>>> = LazyLock::new(|| Mutex::new(None));

fn sub_count_dec(n: usize) {
    if n == 0 {
        return;
    }
    let _ = SUB_COUNT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
        Some(cur.saturating_sub(n))
    });
}

fn clear_subs(live: &Mutex<Live>) {
    if let Ok(mut l) = live.lock() {
        let n = std::mem::take(&mut l.subs).len();
        sub_count_dec(n);
    }
}

struct Host {
    procs: BTreeMap<String, Proc>,
    installed: Option<Vec<Installed>>,
    index: IndexState,
    /// install / update running for this id (its process is kept stopped)
    busy: Option<String>,
    /// last install / uninstall result (text, is error)
    message: Option<(String, bool)>,
    /// extensions that exited on their own, with when (restart after a pause)
    crashed: BTreeMap<String, (Instant, String)>,
    visible: bool,
    /// tile interactive rects of this frame: (extension, kind, rect)
    hits: Vec<(String, HitKind, Rect)>,
    /// currently open selector dropdown popup, if any
    open_select: Option<OpenSelect>,
    confirm_uninstall: Option<String>,
}

static HOST: LazyLock<Mutex<Host>> = LazyLock::new(|| {
    Mutex::new(Host {
        procs: BTreeMap::new(),
        installed: None,
        index: IndexState::None,
        busy: None,
        message: None,
        crashed: BTreeMap::new(),
        visible: false,
        hits: Vec::new(),
        open_select: None,
        confirm_uninstall: None,
    })
});

fn host() -> std::sync::MutexGuard<'static, Host> {
    HOST.lock().unwrap_or_else(|e| e.into_inner())
}

fn spawn(ctx: &egui::Context, id: &str, cfg: &ExtCfg, visible: bool) -> Result<Proc, String> {
    let dir = root().join(id);
    let mut cmd = Command::new(dir.join(exe_name(id)));
    cmd.current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| format!("did not start: {e}"))?;
    let stdin = child.stdin.take().ok_or("no stdin")?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let live = Arc::new(Mutex::new(Live::default()));
    let l2 = live.clone();
    let ext_id = id.to_string();
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name(format!("ext-{id}"))
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut r = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match r.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                if line.len() > 8192 {
                    continue;
                }
                let (res, ext_name) = l2
                    .lock()
                    .map(|mut l| {
                        let res = l.apply_line(line.trim_end_matches('\n'));
                        let name = if res.alert_event.is_some() {
                            if l.name.is_empty() {
                                ext_id.clone()
                            } else {
                                l.name.clone()
                            }
                        } else {
                            String::new()
                        };
                        (res, name)
                    })
                    .unwrap_or_default();
                if res.sub_delta > 0 {
                    SUB_COUNT.fetch_add(res.sub_delta as usize, Ordering::Relaxed);
                } else if res.sub_delta < 0 {
                    sub_count_dec((-res.sub_delta) as usize);
                }
                if let Some(a) = res.alert_event {
                    let ev = AlertEvent {
                        ext_id: ext_id.clone(),
                        ext_name,
                        level: a.level,
                        title: a.title,
                        message: a.message,
                    };
                    if let Ok(guard) = ALERT_HOOK.lock()
                        && let Some(hook) = guard.as_ref()
                    {
                        hook(&ev);
                    }
                }
                if res.repaint {
                    ctx.request_repaint();
                }
            }
            clear_subs(&l2);
        })
        .map_err(|e| e.to_string())?;
    let mut p = Proc { child, stdin, live };
    p.send(&["hello", PROTO]);
    for (k, v) in &cfg.settings {
        p.send(&["set", k, v]);
    }
    p.send(&["visible", if visible { "1" } else { "0" }]);
    p.send(&["ready"]);
    Ok(p)
}

fn stop(h: &mut Host, id: &str) {
    if let Some(mut p) = h.procs.remove(id) {
        clear_subs(&p.live);
        // closing stdin asks it to exit; kill makes sure
        drop(p.stdin);
        let _ = p.child.kill();
        let _ = p.child.wait();
    }
}

/// Start / stop extensions to match the config. Called every UI pass; cheap
/// when nothing changes (a map walk and one try_wait per running extension).
pub fn sync(ctx: &egui::Context, visible: bool, cfg: &BTreeMap<String, ExtCfg>) {
    let mut h = host();
    if h.installed.is_none() {
        h.installed = Some(load_installed());
    }
    let installed: Vec<String> = h
        .installed
        .as_ref()
        .map(|v| v.iter().map(|i| i.id.clone()).collect())
        .unwrap_or_default();
    // exited on its own?
    let mut dead = Vec::new();
    for (id, p) in h.procs.iter_mut() {
        if let Ok(Some(st)) = p.child.try_wait() {
            dead.push((id.clone(), format!("stopped ({st})")));
        }
    }
    for (id, why) in dead {
        stop(&mut h, &id);
        h.crashed.insert(id, (Instant::now(), why));
    }
    let running: Vec<String> = h.procs.keys().cloned().collect();
    for id in running {
        let want = installed.contains(&id) && cfg.get(&id).is_some_and(|c| c.enabled);
        if !want || h.busy.as_deref() == Some(id.as_str()) {
            stop(&mut h, &id);
        }
    }
    for id in &installed {
        if id.eq_ignore_ascii_case("audio") {
            continue;
        }
        let Some(c) = cfg.get(id).filter(|c| c.enabled) else {
            h.crashed.remove(id);
            continue;
        };
        if h.procs.contains_key(id) || h.busy.as_deref() == Some(id.as_str()) {
            continue;
        }
        if h.crashed
            .get(id)
            .is_some_and(|(t, _)| t.elapsed() < Duration::from_secs(15))
        {
            continue;
        }
        match spawn(ctx, id, c, visible) {
            Ok(p) => {
                h.procs.insert(id.clone(), p);
            }
            Err(e) => {
                h.crashed.insert(id.clone(), (Instant::now(), e));
            }
        }
    }
    if h.visible != visible {
        h.visible = visible;
        let v = if visible { "1" } else { "0" };
        for p in h.procs.values_mut() {
            p.send(&["visible", v]);
        }
    }
}

/// Stop every extension (on quit).
pub fn shutdown() {
    let mut h = host();
    let ids: Vec<String> = h.procs.keys().cloned().collect();
    for id in ids {
        stop(&mut h, &id);
    }
}

pub fn send_action(id: &str, action: &str) {
    if let Some(p) = host().procs.get_mut(id) {
        p.send(&["action", action]);
    }
}

pub fn send_select(id: &str, select_id: &str, index: usize, value: &str) {
    if let Some(p) = host().procs.get_mut(id) {
        let idx = index.to_string();
        p.send(&["select", select_id, &idx, value]);
    }
}

pub fn send_setting(id: &str, key: &str, value: &str) {
    if let Some(p) = host().procs.get_mut(id) {
        p.send(&["set", key, value]);
    }
}

/// Active alert state of a running extension, if any.
#[allow(dead_code)] // API for alert / notification systems
pub fn alert(id: &str) -> Option<ExtAlert> {
    let h = host();
    let p = h.procs.get(id)?;
    p.live.lock().ok().and_then(|l| l.alert.clone())
}

/// Tile alert level for Mapulse's alert-opacity / glow rendering.
pub fn tile_alert(id: &str) -> crate::alerts::Alert {
    alert_to_tile(alert(id).as_ref())
}

fn alert_to_tile(a: Option<&ExtAlert>) -> crate::alerts::Alert {
    match a.map(|x| x.level) {
        Some(AlertLevel::Crit) => crate::alerts::Alert {
            level: 1.0,
            color: CRIT,
        },
        Some(AlertLevel::Warn) => crate::alerts::Alert {
            level: 0.65,
            color: WARM,
        },
        _ => crate::alerts::Alert::CALM,
    }
}

/// Newly raised alert events from extensions (for OS toast / sound alerts).
#[allow(dead_code)] // API for OS notification / alert system
pub fn take_alerts() -> Vec<AlertEvent> {
    let h = host();
    let mut out = Vec::new();
    for (id, p) in &h.procs {
        if let Ok(mut l) = p.live.lock()
            && !l.alert_events.is_empty()
        {
            let name = if l.name.is_empty() {
                id.clone()
            } else {
                l.name.clone()
            };
            for a in l.alert_events.drain(..) {
                out.push(AlertEvent {
                    ext_id: id.clone(),
                    ext_name: name.clone(),
                    level: a.level,
                    title: a.title,
                    message: a.message,
                });
            }
        }
    }
    out
}

/// Register an optional callback invoked whenever an extension raises or
/// updates an alert. Pass `None` to clear it.
#[allow(dead_code)] // Hook for OS notification / alert system
pub fn set_alert_hook(hook: Option<AlertHook>) {
    if let Ok(mut g) = ALERT_HOOK.lock() {
        *g = hook;
    }
}

/// True when at least one running extension subscribes to core sensors.
pub fn has_subscribers() -> bool {
    SUB_COUNT.load(Ordering::Relaxed) > 0
}

/// Glob matching with `*` (any sequence) and `?` (any single char).
fn glob_match(pat: &str, text: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut match_ti) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            pi += 1;
            match_ti = ti;
        } else if let Some(sp) = star {
            pi = sp + 1;
            match_ti += 1;
            ti = match_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn sensor_unit(s: &Sensor) -> &str {
    if !s.unit.is_empty() {
        return &s.unit;
    }
    match s.kind {
        Kind::Temperature => "C",
        Kind::Fan => "rpm",
        Kind::Load | Kind::Control => "pct",
        Kind::Clock => "MHz",
        Kind::Power => "W",
        Kind::Voltage => "V",
        Kind::Current => "A",
        Kind::Data => "bytes",
        Kind::Throughput => "bps",
        Kind::Duration => "s",
        Kind::Other => "",
    }
}

fn format_reading_line(id: &str, value: f32, unit: &str, buf: &mut String) {
    use std::fmt::Write as _;
    let _ = writeln!(buf, "reading\t{id}\t{value}\t{unit}");
}

/// Build batched `reading\t<id>\t<value>\t<unit>` lines for one extension.
/// Skips the extension's own `ext.<ext_id>.*` sensors to prevent echo loops.
fn collect_matching_readings(ext_id: &str, subs: &[String], store: &Store) -> String {
    let mut buf = String::new();
    let self_prefix = format!("ext.{ext_id}.");
    // 1. Role subscriptions (@cpu.temp, @gpu.load, ...)
    for pat in subs {
        if pat.starts_with('@')
            && let Some(s) = store.get(pat)
            && s.target.is_finite()
        {
            format_reading_line(pat, s.target, sensor_unit(s), &mut buf);
        }
    }
    // 2. Exact / glob sensor-id subscriptions
    let id_pats: Vec<&str> = subs
        .iter()
        .map(String::as_str)
        .filter(|p| !p.starts_with('@'))
        .collect();
    if !id_pats.is_empty() {
        for s in store.fresh() {
            if s.id.starts_with(&self_prefix) || !s.target.is_finite() {
                continue;
            }
            if id_pats.iter().any(|pat| glob_match(pat, &s.id)) {
                format_reading_line(&s.id, s.target, sensor_unit(s), &mut buf);
            }
        }
    }
    buf
}

/// Push fresh core sensor readings to extensions with active subscriptions.
/// Zero locks and zero allocations when no extension subscribes.
pub fn push_readings(store: &Mutex<Store>) {
    if !has_subscribers() {
        return;
    }
    // Snapshot subscriptions without holding store and HOST locks together.
    let active: Vec<(String, Vec<String>)> = {
        let h = host();
        h.procs
            .iter()
            .filter_map(|(id, p)| {
                let l = p.live.lock().ok()?;
                (!l.subs.is_empty()).then(|| (id.clone(), l.subs.clone()))
            })
            .collect()
    };
    if active.is_empty() {
        return;
    }
    let payloads: Vec<(String, String)> = {
        let st = store.lock().unwrap_or_else(|e| e.into_inner());
        active
            .into_iter()
            .filter_map(|(id, subs)| {
                let buf = collect_matching_readings(&id, &subs, &st);
                (!buf.is_empty()).then_some((id, buf))
            })
            .collect()
    };
    if payloads.is_empty() {
        return;
    }
    let mut h = host();
    for (id, buf) in payloads {
        if let Some(p) = h.procs.get_mut(&id) {
            let _ = p.stdin.write_all(buf.as_bytes());
            let _ = p.stdin.flush();
        }
    }
}

/// Messages extensions asked to show (errors, "Profile imported").
pub fn take_toasts() -> Vec<String> {
    let h = host();
    let mut out = Vec::new();
    for p in h.procs.values() {
        if let Ok(mut l) = p.live.lock()
            && !l.toasts.is_empty()
        {
            let name = l.name.clone();
            let t: Vec<String> = l.toasts.drain(..).collect();
            out.extend(t.into_iter().map(|t| format!("{name}: {t}")));
        }
    }
    out
}

/// A snapshot of one running extension: (fields, view).
pub fn live(id: &str) -> Option<(Vec<Field>, View)> {
    let h = host();
    let p = h.procs.get(id)?;
    let l = p.live.lock().ok()?;
    Some((l.fields.clone(), l.view.clone()))
}

pub fn title(id: &str) -> String {
    let h = host();
    h.installed
        .as_ref()
        .and_then(|v| v.iter().find(|i| i.id == id))
        .map(|i| i.name.clone())
        .unwrap_or_else(|| "Extension".into())
}

// ----------------------------------------------------- settings page API

pub fn installed() -> Vec<Installed> {
    let mut h = host();
    h.installed.get_or_insert_with(load_installed).clone()
}

pub fn is_installed(id: &str) -> bool {
    let mut h = host();
    h.installed
        .get_or_insert_with(load_installed)
        .iter()
        .any(|i| i.id == id)
}

pub fn crash_note(id: &str) -> Option<String> {
    host().crashed.get(id).map(|(_, why)| why.clone())
}

pub fn with_index<R>(f: impl FnOnce(&IndexState) -> R) -> R {
    f(&host().index)
}

pub fn busy() -> Option<String> {
    host().busy.clone()
}

pub fn message() -> Option<(String, bool)> {
    host().message.clone()
}

pub fn confirming(id: &str) -> bool {
    host().confirm_uninstall.as_deref() == Some(id)
}

pub fn set_confirm(id: Option<&str>) {
    host().confirm_uninstall = id.map(str::to_string);
}

/// Fetch the extension list in the background.
pub fn refresh_index(ctx: &egui::Context) {
    {
        let mut h = host();
        if matches!(h.index, IndexState::Loading) {
            return;
        }
        h.index = IndexState::Loading;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let dev = dev_index();
        let src = dev.clone().unwrap_or_else(|| INDEX_URL.to_string());
        let r = fetch(&src, MAX_INDEX, dev.is_some())
            .and_then(|b| parse_index(&String::from_utf8_lossy(&b), dev.is_some()));
        host().index = match r {
            Ok(v) => IndexState::Ready(v),
            Err(e) if e.contains("No published release") => {
                IndexState::Failed("No extensions are published yet".into())
            }
            Err(e) => IndexState::Failed(e),
        };
        ctx.request_repaint();
    });
}

/// Keep installed extensions current: a while after the window is first
/// shown, then once a day while it is visible, fetch the list and install
/// newer versions. Nothing happens while hidden or with none installed.
pub fn auto_update(ctx: &egui::Context, visible: bool) {
    struct Auto {
        first: Option<Instant>,
        last: Option<Instant>,
        pending: bool,
        tried: Vec<String>,
    }
    static AUTO: Mutex<Auto> = Mutex::new(Auto {
        first: None,
        last: None,
        pending: false,
        tried: Vec::new(),
    });
    const SETTLE: Duration = Duration::from_secs(45);
    const EVERY: Duration = Duration::from_secs(24 * 3600);
    if !visible {
        return;
    }
    let mut a = AUTO.lock().unwrap();
    let first = *a.first.get_or_insert_with(Instant::now);
    if !a.pending {
        if first.elapsed() < SETTLE || a.last.is_some_and(|t| t.elapsed() < EVERY) {
            return;
        }
        a.last = Some(Instant::now());
        a.tried.clear();
        let any = {
            let mut h = host();
            if h.installed.is_none() {
                h.installed = Some(load_installed());
            }
            h.installed.as_ref().is_some_and(|v| !v.is_empty())
        };
        if any {
            a.pending = true;
            refresh_index(ctx);
        }
        return;
    }
    let next = {
        let h = host();
        if h.busy.is_some() {
            return;
        }
        match &h.index {
            IndexState::None | IndexState::Loading => return,
            IndexState::Failed(_) => None,
            IndexState::Ready(list) => h.installed.as_ref().and_then(|inst| {
                list.iter()
                    .find(|e| {
                        !a.tried.contains(&e.id)
                            && inst.iter().any(|i| {
                                i.id == e.id && crate::update::newer(&e.version, &i.version)
                            })
                    })
                    .cloned()
            }),
        }
    };
    match next {
        Some(e) => {
            a.tried.push(e.id.clone());
            drop(a);
            install(ctx, e);
        }
        None => a.pending = false,
    }
}

/// Install or update in the background; the extension's process is stopped
/// for the swap and started again by sync() if it is turned on.
pub fn install(ctx: &egui::Context, e: Entry) {
    {
        let mut h = host();
        if h.busy.is_some() {
            return;
        }
        h.busy = Some(e.id.clone());
        h.message = None;
        stop(&mut h, &e.id);
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let r = install_files(&e, dev_index().is_some());
        let mut h = host();
        h.busy = None;
        h.crashed.remove(&e.id);
        h.message = Some(match r {
            Ok(m) => (format!("{} {} installed", m.name, m.version), false),
            Err(err) => (format!("{}: {err}", e.name), true),
        });
        h.installed = Some(load_installed());
        drop(h);
        ctx.request_repaint();
    });
}

pub fn uninstall(id: &str) {
    if !valid_id(id) {
        return;
    }
    let mut h = host();
    stop(&mut h, id);
    let dir = root().join(id);
    // the process may need a moment to let go of its file
    let mut ok = false;
    for _ in 0..20 {
        if std::fs::remove_dir_all(&dir).is_ok() || !dir.exists() {
            ok = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    h.message = Some(if ok {
        ("Extension removed".into(), false)
    } else {
        (format!("Could not remove {}", dir.display()), true)
    });
    h.crashed.remove(id);
    h.confirm_uninstall = None;
    h.installed = Some(load_installed());
}

// -------------------------------------------------------- sensor backend

/// Puts extension readings into the sensor store as "ext.<id>.<key>", so
/// they get history and can be shown in Sensor / List tiles too.
pub struct Backend;

impl crate::sensors::Backend for Backend {
    fn poll(&mut self, out: &mut Batch) {
        let h = host();
        for (id, p) in &h.procs {
            let Ok(l) = p.live.lock() else { continue };
            for v in &l.vals {
                let sid = format!("ext.{id}.{}", v.key);
                let kind = match v.unit.as_str() {
                    "bps" => Kind::Throughput,
                    "s" => Kind::Duration,
                    "pct" => Kind::Load,
                    "bytes" => Kind::Data,
                    _ => {
                        out.push_unit(&sid, &l.name, &v.name, &v.unit, v.value);
                        continue;
                    }
                };
                out.push(&sid, &l.name, &v.name, kind, v.value);
            }
        }
    }
}

// ------------------------------------------------------------------ tile

fn tone_color(t: Tone) -> Color32 {
    match t {
        Tone::Ok => GOOD,
        Tone::Warn => WARM,
        Tone::Bad => CRIT,
        Tone::Idle => DIM,
    }
}

fn parse_color_for(d: &crate::theme::DesignTokens, tone: &str, default: Color32) -> Color32 {
    match tone {
        "ok" | "good" => d.good,
        "warn" => d.warm,
        "hot" => d.hot,
        "bad" | "crit" => d.crit,
        "idle" | "dim" => d.dim,
        "accent" => d.accent,
        "cool" => d.cool,
        "cold" => d.cold,
        "down" => d.down,
        "up" => d.up,
        s if s.len() == 7 && s.starts_with('#') => {
            let r = u8::from_str_radix(&s[1..3], 16).ok();
            let g = u8::from_str_radix(&s[3..5], 16).ok();
            let b = u8::from_str_radix(&s[5..7], 16).ok();
            match (r, g, b) {
                (Some(r), Some(g), Some(b)) => Color32::from_rgb(r, g, b),
                _ => default,
            }
        }
        _ => default,
    }
}

#[cfg(test)]
fn parse_color(tone: &str, default: Color32) -> Color32 {
    parse_color_for(
        &crate::theme::design_tokens(crate::config::Design::Classic, false),
        tone,
        default,
    )
}

fn alert_color(level: AlertLevel) -> Color32 {
    match level {
        AlertLevel::Crit => CRIT,
        AlertLevel::Warn => WARM,
        AlertLevel::Info => ACCENT,
        AlertLevel::Clear => DIM,
    }
}

fn view_and_alert(id: &str) -> Option<(View, Option<ExtAlert>)> {
    let h = host();
    let p = h.procs.get(id)?;
    p.live
        .lock()
        .ok()
        .map(|l| (l.view.clone(), l.alert.clone()))
}

/// Paint an extension tile. Its buttons and selectors are remembered for interact().
pub fn paint(
    p: &Painter,
    body: Rect,
    tile: &crate::layout::Tile,
    c: &mut crate::tiles::Ctx,
) -> Option<String> {
    let k = c.k;
    let id = tile.ext.as_str();
    let Some((v, ext_alert)) = view_and_alert(id) else {
        let (msg, hint) = if !is_installed(id) {
            ("Not installed", "Install it in Settings > Extensions")
        } else if !c.cfg.extensions.get(id).is_some_and(|e| e.enabled) {
            ("Turned off", "Turn it on in Settings > Extensions")
        } else {
            ("Starting...", "")
        };
        p.text(
            body.left_top(),
            Align2::LEFT_TOP,
            msg,
            ui_font(14.0 * k),
            DIM,
        );
        return (!hint.is_empty()).then(|| hint.to_string());
    };
    let hover = p.ctx().pointer_hover_pos();
    let mut y = body.top();
    let x = body.left();
    let w = body.width();
    // status line: dot and text share one centre line
    let hs = 15.0 * k;
    let cy = y + hs * 0.7;
    let dr = (hs * 0.3).max(3.5);
    p.circle_filled(pos2(x + dr + 1.0, cy), dr, tone_color(v.tone));
    crate::widgets::text_fit(
        p,
        pos2(x + dr * 2.0 + 7.0, cy),
        Align2::LEFT_CENTER,
        &v.head,
        ui_font(hs),
        TEXT,
        w - dr * 2.0 - 7.0,
    );
    y += hs * 1.5;
    // active alert strip (if the extension raised info / warn / crit)
    if let Some(a) = &ext_alert
        && a.level != AlertLevel::Clear
        && (!a.title.is_empty() || !a.message.is_empty())
    {
        let ah = 18.0 * k;
        if y + ah <= body.bottom() {
            let acol = alert_color(a.level);
            let ar = Rect::from_min_size(pos2(x, y), vec2(w, ah));
            p.rect_filled(ar, 5.0, acol.gamma_multiply(0.18));
            p.rect_stroke(
                ar,
                5.0,
                Stroke::new(1.0, acol.gamma_multiply(0.55)),
                egui::StrokeKind::Inside,
            );
            let ad = (3.0 * k).max(2.5);
            let acy = ar.center().y;
            p.circle_filled(pos2(ar.left() + 6.0 + ad, acy), ad, acol);
            let label = if a.title.is_empty() {
                a.message.clone()
            } else if a.message.is_empty() {
                a.title.clone()
            } else {
                format!("{} - {}", a.title, a.message)
            };
            let tx = ar.left() + 6.0 + ad * 2.0 + 5.0;
            crate::widgets::text_fit(
                p,
                pos2(tx, acy),
                Align2::LEFT_CENTER,
                &label,
                ui_font(11.0 * k),
                TEXT,
                (ar.right() - tx - 4.0).max(8.0),
            );
            y += ah + 4.0;
        }
    }
    // lines: a value-like line (a timer) is drawn bigger
    for (a, b) in &v.lines {
        let big = b.is_empty() && a.starts_with(|ch: char| ch.is_ascii_digit());
        let fs = if big { 18.0 * k } else { 13.0 * k };
        if y + fs > body.bottom() {
            break;
        }
        let cy = y + fs * 0.65;
        let font = if big { num_font(fs) } else { ui_font(fs) };
        let r = crate::widgets::text_fit(p, pos2(x, cy), Align2::LEFT_CENTER, a, font, TEXT, w);
        if !b.is_empty() {
            let left = (r.right() + 8.0).min(body.right());
            crate::widgets::text_fit(
                p,
                pos2(left, cy),
                Align2::LEFT_CENTER,
                b,
                ui_font(12.0 * k),
                DIM,
                body.right() - left,
            );
        }
        y += fs * 1.35;
    }

    // bottom up: buttons, rows, then the graph takes what is left
    let mut bottom = body.bottom();
    let bh = (26.0 * k).min(34.0);
    if !v.buttons.is_empty() && bottom - bh >= y {
        let n = v.buttons.len() as f32;
        let gap = 6.0;
        let bw = (w - gap * (n - 1.0)) / n;
        let mut h = host();
        if h.hits.len() > 64 {
            // nobody calls interact() in this process (the stats screen)
            h.hits.clear();
        }
        for (i, b) in v.buttons.iter().enumerate() {
            let r = Rect::from_min_size(pos2(x + i as f32 * (bw + gap), bottom - bh), vec2(bw, bh));
            let off = b.style == "off";
            let hot = !off && hover.is_some_and(|q| r.contains(q));
            let (fill, txt) = match b.style.as_str() {
                "primary" => (ACCENT.gamma_multiply(0.8), Color32::WHITE),
                "danger" => (Color32::from_rgb(72, 80, 108), TEXT),
                "off" => (Color32::from_white_alpha(10), DIM),
                _ => (Color32::from_white_alpha(22), TEXT),
            };
            let fill = if hot {
                theme::lerp(fill, Color32::WHITE, 0.12)
            } else {
                fill
            };
            p.rect_filled(r, 7.0, fill);
            crate::widgets::text_fit(
                p,
                r.center(),
                Align2::CENTER_CENTER,
                &b.label,
                ui_font(13.0 * k),
                txt,
                r.width() - 8.0,
            );
            if !off {
                h.hits
                    .push((id.to_string(), HitKind::Button(b.id.clone()), r));
            }
        }
        bottom -= bh + 8.0;
    }
    let sh = (24.0 * k).min(30.0);
    let rh_est = 18.0 * k;
    let rows_needed = if v.rows.is_empty() {
        0.0
    } else {
        v.rows.len().div_ceil(2) as f32 * rh_est + 6.0
    };
    let rings_needed = if v.rings.is_empty() {
        0.0
    } else {
        54.0 * k + 4.0
    };
    let bar_h_est = (5.0 * k).clamp(4.0, 8.0);
    let bars_needed: f32 = v
        .bars
        .iter()
        .map(|b| {
            let has_hdr = !b.label.is_empty() || !b.value.is_empty();
            (if has_hdr { 14.0 * k } else { 0.0 }) + bar_h_est + 5.0
        })
        .sum();
    let graph_needed = if v.graph.is_empty() { 0.0 } else { 36.0 * k };
    let content_needed = rows_needed + rings_needed + bars_needed + graph_needed;
    let (sel_rects, sel_used_h) = select_rects(
        v.selects.len(),
        x,
        w,
        bottom,
        sh,
        bottom - y,
        content_needed,
    );
    if !sel_rects.is_empty() {
        let mut h = host();
        if h.hits.len() > 64 {
            h.hits.clear();
        }
        let open_key = h
            .open_select
            .as_ref()
            .map(|o| (o.ext.clone(), o.id.clone()));
        for (s, r) in v.selects.iter().zip(sel_rects) {
            let interactive = !s.options.is_empty();
            let is_open = open_key
                .as_ref()
                .is_some_and(|(e, sid)| e == id && sid == &s.id);
            let hot = interactive && (is_open || hover.is_some_and(|q| r.contains(q)));
            let base = Color32::from_white_alpha(18);
            let fill = if is_open {
                theme::lerp(base, c.design.accent, 0.22)
            } else if hot {
                theme::lerp(base, Color32::WHITE, 0.12)
            } else {
                base
            };
            p.rect_filled(r, 6.0, fill);
            p.rect_stroke(
                r,
                6.0,
                Stroke::new(
                    1.0,
                    if is_open {
                        c.design.accent.gamma_multiply(0.85)
                    } else {
                        Color32::from_white_alpha(if hot { 52 } else { 30 })
                    },
                ),
                egui::StrokeKind::Inside,
            );
            let label = s
                .options
                .get(s.selected)
                .map(|(_, l)| l.as_str())
                .unwrap_or("");
            let pad = 8.0;
            let chev_space = if interactive { 16.0 * k } else { pad };
            crate::widgets::text_fit(
                p,
                pos2(r.left() + pad, r.center().y),
                Align2::LEFT_CENTER,
                label,
                ui_font(12.0 * k),
                TEXT,
                (r.width() - pad - chev_space).max(8.0),
            );
            if interactive {
                let cx = r.right() - 9.0 * k;
                let cy = r.center().y;
                let d = (3.0 * k).clamp(2.5, 4.5);
                let stroke = Stroke::new(1.3, if is_open { TEXT } else { DIM });
                if is_open {
                    p.line_segment(
                        [pos2(cx - d, cy + d * 0.45), pos2(cx, cy - d * 0.55)],
                        stroke,
                    );
                    p.line_segment(
                        [pos2(cx, cy - d * 0.55), pos2(cx + d, cy + d * 0.45)],
                        stroke,
                    );
                } else {
                    p.line_segment(
                        [pos2(cx - d, cy - d * 0.45), pos2(cx, cy + d * 0.55)],
                        stroke,
                    );
                    p.line_segment(
                        [pos2(cx, cy + d * 0.55), pos2(cx + d, cy - d * 0.45)],
                        stroke,
                    );
                }
                h.hits.push((
                    id.to_string(),
                    HitKind::Select {
                        id: s.id.clone(),
                        selected: s.selected,
                        options: s.options.clone(),
                    },
                    r,
                ));
            }
        }
        bottom -= sel_used_h + 6.0;
    }
    let rh = 18.0 * k;
    let rows_h = v.rows.len().div_ceil(2) as f32 * rh;
    if !v.rows.is_empty() && bottom - rows_h >= y {
        let top = bottom - rows_h;
        let cw = w / 2.0;
        let value_font = num_font(13.0 * k);
        for (i, (label, value, hint)) in v.rows.iter().enumerate() {
            let cx = x + (i % 2) as f32 * cw;
            let cy = top + (i / 2) as f32 * rh + rh * 0.5;
            let lc = match hint.as_str() {
                "down" => c.design.down,
                "up" => c.design.up,
                _ => c.design.dim,
            };
            let lr = crate::widgets::text(
                p,
                pos2(cx, cy),
                Align2::LEFT_CENTER,
                label,
                ui_font(11.5 * k),
                lc,
            );
            let (num, unit) = crate::widgets::split_reading(value);
            let left = lr.right() + 6.0;
            crate::widgets::paint_reading(
                p,
                pos2(left, cy),
                Align2::LEFT_CENTER,
                num,
                unit,
                value_font.clone(),
                value_font.clone(),
                TEXT,
                TEXT,
                (cx + cw - 4.0 - left).max(8.0),
            );
        }
        bottom = top - 6.0;
    }
    // rings: compact radial gauges across the tile width
    if !v.rings.is_empty() && bottom - y >= 32.0 * k {
        let block_h = (54.0 * k).min(bottom - y);
        let n = v.rings.len() as f32;
        let cw = w / n;
        let label_h = 13.0 * k;
        let rad = ((cw * 0.42).min((block_h - label_h) * 0.5)).clamp(9.0 * k, 22.0 * k);
        let thick = (rad * 0.2).clamp(2.0, 4.5);
        for (i, ring) in v.rings.iter().enumerate() {
            let cx = x + (i as f32 + 0.5) * cw;
            let cy = y + rad + thick * 0.5;
            let col = parse_color_for(&c.design, &ring.tone, c.design.accent);
            crate::widgets::ring_for(
                p,
                pos2(cx, cy),
                rad,
                thick * c.design.ring_thick_scale,
                ring.frac,
                col,
                &c.design,
            );
            let val_txt = if ring.value.is_empty() {
                format!("{:.0}%", (ring.frac * 100.0).round())
            } else {
                ring.value.clone()
            };
            crate::widgets::text_fit(
                p,
                pos2(cx, cy),
                Align2::CENTER_CENTER,
                &val_txt,
                num_font((rad * 0.65).max(9.0 * k)),
                TEXT,
                rad * 1.55,
            );
            if !ring.label.is_empty() {
                crate::widgets::text_fit(
                    p,
                    pos2(cx, cy + rad + label_h * 0.5),
                    Align2::CENTER_CENTER,
                    &ring.label,
                    ui_font(10.5 * k),
                    DIM,
                    (cw - 4.0).max(8.0),
                );
            }
        }
        y += block_h + 4.0;
    }
    // bars: horizontal progress bars
    if !v.bars.is_empty() {
        let bar_h = (5.0 * k).clamp(4.0, 8.0);
        for b in &v.bars {
            let has_hdr = !b.label.is_empty() || !b.value.is_empty();
            let hdr_h = if has_hdr { 14.0 * k } else { 0.0 };
            let row_h = hdr_h + bar_h + 5.0;
            if y + row_h > bottom {
                break;
            }
            if has_hdr {
                let hcy = y + hdr_h * 0.5;
                let mut val_left = body.right();
                if !b.value.is_empty() {
                    let vr = crate::widgets::text_fit(
                        p,
                        pos2(body.right(), hcy),
                        Align2::RIGHT_CENTER,
                        &b.value,
                        num_font(12.0 * k),
                        TEXT,
                        w * 0.5,
                    );
                    val_left = vr.left() - 6.0;
                }
                if !b.label.is_empty() {
                    crate::widgets::text_fit(
                        p,
                        pos2(x, hcy),
                        Align2::LEFT_CENTER,
                        &b.label,
                        ui_font(11.5 * k),
                        DIM,
                        (val_left - x).max(8.0),
                    );
                }
            }
            let br = Rect::from_min_size(pos2(x, y + hdr_h + 1.0), vec2(w, bar_h));
            crate::widgets::bar_for(
                p,
                br,
                b.frac,
                parse_color_for(&c.design, &b.tone, c.design.accent),
                &c.design,
            );
            y += row_h;
        }
    }
    if !v.graph.is_empty() && bottom - y > 18.0 {
        let gr = Rect::from_min_max(pos2(x, y + 2.0), pos2(body.right(), bottom));
        let colors = [c.design.down, c.design.up, c.design.good, c.design.warm];
        let sensors: Vec<_> = v
            .graph
            .iter()
            .filter_map(|key| c.store.get(&format!("ext.{id}.{key}")))
            .collect();
        let peak = sensors.iter().map(|s| s.hist.max()).fold(0.0, f32::max);
        let max = peak.max(1024.0) * 1.15;
        p.line_segment(
            [pos2(gr.left(), gr.bottom()), pos2(gr.right(), gr.bottom())],
            egui::Stroke::new(1.0, c.design.faint),
        );
        for (s, col) in sensors.iter().zip(colors) {
            crate::widgets::sparkline_for(p, gr, &s.hist, max, col, &c.design);
        }
    }
    None
}

/// Make the buttons and selectors painted this frame clickable. Call once per
/// frame after the tiles are painted; enabled = false while the layout is edited.
pub fn interact(ui: &mut Ui, enabled: bool) {
    let hits = std::mem::take(&mut host().hits);
    if !enabled {
        host().open_select = None;
        return;
    }
    let mut opened_now = false;
    let mut pill_clicked = false;
    for (ext, kind, r) in hits {
        // stays clickable while the window is click-through
        crate::interact::register_rect(ui.ctx(), r);
        match kind {
            HitKind::Button(action) => {
                let resp = ui.interact(r, Id::unique(("ext-btn", &ext, &action)), Sense::click());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    host().open_select = None;
                    send_action(&ext, &action);
                }
            }
            HitKind::Select {
                id,
                selected,
                options,
            } => {
                {
                    let mut h = host();
                    if let Some(open) = h.open_select.as_mut()
                        && open.ext == ext
                        && open.id == id
                    {
                        open.anchor = r;
                        open.selected = selected;
                        open.options = options.clone();
                    }
                }
                let resp = ui.interact(r, Id::unique(("ext-sel", &ext, &id)), Sense::click());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    pill_clicked = true;
                    let mut h = host();
                    let same = h
                        .open_select
                        .as_ref()
                        .is_some_and(|o| o.ext == ext && o.id == id);
                    if same {
                        h.open_select = None;
                    } else {
                        h.open_select = Some(OpenSelect {
                            ext,
                            id,
                            anchor: r,
                            selected,
                            options,
                        });
                        opened_now = true;
                    }
                }
            }
        }
    }

    let open = host().open_select.clone();
    if let Some(open) = open {
        let screen = ui.ctx().content_rect();
        let max_w = (screen.width() - 16.0).max(160.0);
        let min_w = open.anchor.width().max(180.0).min(max_w);
        let row_h = 26.0;
        let est_h = (open.options.len() as f32 * row_h + 12.0).min(252.0);
        let pos_y = if open.anchor.bottom() + 4.0 + est_h <= screen.bottom() - 4.0 {
            open.anchor.bottom() + 4.0
        } else {
            (open.anchor.top() - 4.0 - est_h).max(screen.top() + 4.0)
        };
        let pos_x = open.anchor.left().clamp(
            screen.left() + 4.0,
            (screen.right() - min_w - 4.0).max(screen.left() + 4.0),
        );

        let mut chosen: Option<(usize, String)> = None;
        let area = egui::Area::new(Id::unique("ext-select-popup"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(pos_x, pos_y))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style())
                    .fill(Color32::from_rgb(20, 22, 28))
                    .stroke(Stroke::new(1.0, Color32::from_white_alpha(48)))
                    .corner_radius(7.0)
                    .inner_margin(egui::Margin::symmetric(4, 4))
                    .show(ui, |ui| {
                        ui.set_min_width(min_w);
                        ui.set_max_width(max_w);
                        egui::ScrollArea::vertical()
                            .max_height(240.0)
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
                                for (idx, (val, label)) in open.options.iter().enumerate() {
                                    let is_sel = idx == open.selected;
                                    let font = ui_font(12.5);
                                    let galley = ui.painter().layout(
                                        label.clone(),
                                        font,
                                        if is_sel { Color32::WHITE } else { TEXT },
                                        (max_w - 34.0).max(120.0),
                                    );
                                    let want_w = (galley.size().x + 30.0).max(min_w).min(max_w);
                                    let want_h = (galley.size().y + 10.0).max(row_h);
                                    let (rect, resp) = ui
                                        .allocate_exact_size(vec2(want_w, want_h), Sense::click());
                                    if resp.hovered() {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    let fill = if resp.hovered() {
                                        Color32::from_white_alpha(28)
                                    } else if is_sel {
                                        ACCENT.gamma_multiply(0.24)
                                    } else {
                                        Color32::TRANSPARENT
                                    };
                                    if fill != Color32::TRANSPARENT {
                                        ui.painter().rect_filled(rect, 5.0, fill);
                                    }
                                    if is_sel {
                                        ui.painter().circle_filled(
                                            pos2(rect.left() + 11.0, rect.center().y),
                                            3.0,
                                            ACCENT,
                                        );
                                    }
                                    ui.painter().galley(
                                        pos2(
                                            rect.left() + 22.0,
                                            rect.center().y - galley.size().y * 0.5,
                                        ),
                                        galley,
                                        TEXT,
                                    );
                                    if resp.clicked() {
                                        chosen = Some((idx, val.clone()));
                                    }
                                }
                            });
                    });
            });

        let popup_rect = area.response.rect;
        // Keep the open dropdown clickable even in click-through mode.
        crate::interact::register_rect(ui.ctx(), popup_rect);

        if let Some((idx, val)) = chosen {
            send_select(&open.ext, &open.id, idx, &val);
            host().open_select = None;
            ui.ctx().request_repaint();
        } else if ui.input(|i| i.key_pressed(egui::Key::Escape))
            || (!opened_now
                && !pill_clicked
                && ui.input(|i| i.pointer.any_pressed())
                && ui.input(|i| {
                    i.pointer
                        .press_origin()
                        .or_else(|| i.pointer.interact_pos())
                        .is_some_and(|pos| !popup_rect.contains(pos) && !open.anchor.contains(pos))
                }))
        {
            host().open_select = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static INTERACT_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn index_filters_foreign_urls() {
        let t = r#"
[[extension]]
id = "openvpn"
name = "OpenVPN"
version = "0.1.0"
[[extension.files]]
target = "windows-x86_64"
url = "https://github.com/Mapagmataas1331/Mapulse/releases/download/v1/mapulse-ext-openvpn.exe"
sha256 = "0000000000000000000000000000000000000000000000000000000000000000"
[[extension.files]]
target = "linux-x86_64"
url = "https://example.com/evil"
sha256 = "0000000000000000000000000000000000000000000000000000000000000000"

[[extension]]
id = "../bad"
name = "x"
version = "1"
"#;
        let v = parse_index(t, false).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].files.len(), 1);
        assert_eq!(parse_index(t, true).unwrap()[0].files.len(), 2);
    }

    #[test]
    fn protocol_lines() {
        let mut l = Live::default();
        assert!(!l.apply("hello\t1\tOpenVPN\t0.1.0"));
        l.apply("field\tprofile\tchoice\tProfile\ta\ta=One|b=Two\thelp");
        assert_eq!(l.fields[0].options.len(), 2);
        l.apply("val\tdown\tDown\tbps\t1024");
        l.apply("begin");
        l.apply("head\tok\tConnected");
        l.apply("button\ttoggle\tDisconnect\tdanger");
        assert!(l.view.head.is_empty());
        assert!(l.apply("end"));
        assert_eq!(l.view.tone, Tone::Ok);
        assert_eq!(l.view.buttons[0].id, "toggle");
        assert_eq!(l.vals[0].value, 1024.0);
    }

    #[test]
    fn protocol_v2_bars_and_rings() {
        let mut l = Live::default();
        l.apply("begin");
        l.apply("bar	Pump	0.65	65%	ok");
        l.apply("bar	ClampedHi	1.8		#ff8800");
        l.apply("bar	ClampedLo	-0.5	0%	");
        l.apply("bar	BadNum	nope");
        l.apply("ring	CPU	0.42	42%	cool");
        l.apply("ring	Fan	NaN	1200	warn");
        assert!(l.apply("end"));

        assert_eq!(l.view.bars.len(), 4);
        assert_eq!(l.view.bars[0].label, "Pump");
        assert!((l.view.bars[0].frac - 0.65).abs() < 1e-6);
        assert_eq!(l.view.bars[0].value, "65%");
        assert_eq!(l.view.bars[0].tone, "ok");
        assert_eq!(l.view.bars[1].frac, 1.0);
        assert_eq!(l.view.bars[2].frac, 0.0);
        assert_eq!(l.view.bars[3].frac, 0.0);

        assert_eq!(l.view.rings.len(), 2);
        assert_eq!(l.view.rings[0].label, "CPU");
        assert!((l.view.rings[0].frac - 0.42).abs() < 1e-6);
        assert_eq!(l.view.rings[1].frac, 0.0);
        assert_eq!(l.view.rings[1].value, "1200");

        assert_eq!(parse_color("ok", ACCENT), GOOD);
        assert_eq!(parse_color("warn", ACCENT), WARM);
        assert_eq!(parse_color("crit", ACCENT), CRIT);
        assert_eq!(
            parse_color("#12ab34", ACCENT),
            Color32::from_rgb(0x12, 0xab, 0x34)
        );
        assert_eq!(parse_color("unknown", ACCENT), ACCENT);
    }

    #[test]
    fn protocol_v2_select() {
        let mut l = Live::default();
        l.apply("begin");
        l.apply("select	curve	1	silent=Silent|bal=Balanced|perf=Performance");
        l.apply("select	plain	99	Auto|Manual");
        l.apply("select	single	0	Only");
        l.apply("select	empty	0	");
        assert!(l.apply("end"));

        assert_eq!(l.view.selects.len(), 3);
        let s0 = &l.view.selects[0];
        assert_eq!(s0.id, "curve");
        assert_eq!(s0.selected, 1);
        assert_eq!(s0.options.len(), 3);
        assert_eq!(s0.options[2], ("perf".into(), "Performance".into()));
        assert_eq!(next_select_option(s0), Some((2, "perf")));

        let s1 = &l.view.selects[1];
        assert_eq!(s1.selected, 1); // clamped to last option
        assert_eq!(next_select_option(s1), Some((0, "Auto"))); // wraps around

        assert_eq!(next_select_option(&l.view.selects[2]), None);
    }

    #[test]
    fn protocol_v2_alerts() {
        let mut l = Live::default();
        let r1 = l.apply_line("alert	warn	High coolant	42 C");
        assert!(r1.repaint);
        assert!(r1.alert_event.is_some());
        assert_eq!(l.alert.as_ref().unwrap().level, AlertLevel::Warn);
        assert_eq!(l.alert_events.len(), 1);
        let ta = alert_to_tile(l.alert.as_ref());
        assert_eq!(ta.color, WARM);
        assert!(ta.level > 0.5);

        // Identical alert does not duplicate event
        let r_dup = l.apply_line("alert	warn	High coolant	42 C");
        assert!(r_dup.alert_event.is_none());
        assert_eq!(l.alert_events.len(), 1);

        // Escalate to crit
        let r2 = l.apply_line("alert	crit	Pump stopped	0 RPM");
        assert!(r2.alert_event.is_some());
        assert_eq!(l.alert_events.len(), 2);
        let ta2 = alert_to_tile(l.alert.as_ref());
        assert_eq!(ta2.color, CRIT);
        assert_eq!(ta2.level, 1.0);

        // Info does not trigger warning/critical tile glow
        l.apply_line("alert	info	Syncing	");
        assert_eq!(alert_to_tile(l.alert.as_ref()), crate::alerts::Alert::CALM);

        // Clear resets active alert
        let r3 = l.apply_line("alert	clear");
        assert!(r3.repaint);
        assert!(l.alert.is_none());
        assert_eq!(alert_to_tile(l.alert.as_ref()), crate::alerts::Alert::CALM);
    }

    #[test]
    fn protocol_v2_subscriptions_and_glob() {
        assert!(glob_match("*", "nvml/0/temp"));
        assert!(glob_match("nvml/*", "nvml/0/temp"));
        assert!(glob_match("*/temp*", "native/cpu/temp_pkg"));
        assert!(glob_match("cpu/?/load", "cpu/0/load"));
        assert!(!glob_match("cpu/?/load", "cpu/10/load"));
        assert!(!glob_match("nvml/*", "native/cpu/load"));

        let mut l = Live::default();
        assert_eq!(l.apply_line("sub	nvml/*").sub_delta, 1);
        assert_eq!(l.apply_line("sub	nvml/*").sub_delta, 0); // deduped
        assert_eq!(l.apply_line("sub	@cpu.temp").sub_delta, 1);
        assert_eq!(l.subs.len(), 2);
        assert_eq!(l.apply_line("unsub	nvml/*").sub_delta, -1);
        assert_eq!(l.subs, vec!["@cpu.temp"]);
        assert_eq!(l.apply_line("unsub	*").sub_delta, -1);
        assert!(l.subs.is_empty());

        // Sensor dispatch & self-sensor loop avoidance
        let mut store = Store::default();
        let mut s_gpu =
            crate::sensors::test_sensor("nvml/0/temp", "GPU", "Temp", Kind::Temperature);
        s_gpu.target = 64.5;
        let mut s_cpu = crate::sensors::test_sensor("native/cpu/load", "CPU", "Load", Kind::Load);
        s_cpu.target = 37.0;
        let mut s_self =
            crate::sensors::test_sensor("ext.mqtt.rate", "MQTT", "Rate", Kind::Throughput);
        s_self.target = 100.0;
        let mut s_other =
            crate::sensors::test_sensor("ext.openvpn.down", "OpenVPN", "Down", Kind::Throughput);
        s_other.target = 2048.0;
        store.sensors = vec![s_gpu, s_cpu, s_self, s_other];

        let out = collect_matching_readings("mqtt", &["*".into()], &store);
        assert!(out.contains(
            "reading	nvml/0/temp	64.5	C
"
        ));
        assert!(out.contains(
            "reading	native/cpu/load	37	pct
"
        ));
        assert!(out.contains(
            "reading	ext.openvpn.down	2048	bps
"
        ));
        assert!(!out.contains("ext.mqtt.rate"));

        let filtered = collect_matching_readings("mqtt", &["nvml/*".into()], &store);
        assert_eq!(
            filtered,
            "reading	nvml/0/temp	64.5	C
"
        );
    }

    #[test]
    fn select_rects_stacks_when_height_allows() {
        let (stacked, used_h) = select_rects(2, 10.0, 240.0, 200.0, 24.0, 140.0, 30.0);
        assert_eq!(stacked.len(), 2);
        assert_eq!(used_h, 24.0 * 2.0 + 5.0);
        assert_eq!(stacked[0].width(), 240.0);
        assert_eq!(stacked[1].width(), 240.0);
        assert!(stacked[0].bottom() < stacked[1].top());

        let (packed, packed_h) = select_rects(2, 10.0, 240.0, 200.0, 24.0, 55.0, 30.0);
        assert_eq!(packed.len(), 2);
        assert_eq!(packed_h, 24.0);
        assert_eq!(packed[0].top(), packed[1].top());
        assert!(packed[0].right() < packed[1].left());

        let (single, single_h) = select_rects(1, 10.0, 240.0, 200.0, 24.0, 140.0, 30.0);
        assert_eq!(single.len(), 1);
        assert_eq!(single_h, 24.0);
        assert_eq!(single[0].width(), 240.0);
    }

    #[test]
    fn interact_registers_button_and_select_for_click_through() {
        let _lock = INTERACT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ctx = egui::Context::default();
        let btn_rect = Rect::from_min_size(pos2(10.0, 20.0), vec2(80.0, 24.0));
        let sel_rect = Rect::from_min_size(pos2(10.0, 50.0), vec2(120.0, 24.0));
        {
            let mut h = host();
            h.hits.clear();
            h.open_select = None;
            h.hits
                .push(("demo".into(), HitKind::Button("go".into()), btn_rect));
            h.hits.push((
                "demo".into(),
                HitKind::Select {
                    id: "mode".into(),
                    selected: 0,
                    options: vec![
                        ("norm".into(), "Normal".into()),
                        ("quiet".into(), "Quiet".into()),
                    ],
                },
                sel_rect,
            ));
        }
        crate::interact::begin_frame();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            interact(ui, true);
        });
        out.textures_delta.clear();
        let rects = crate::interact::pending_rects();
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0], [10, 20, 90, 44]);
        assert_eq!(rects[1], [10, 50, 130, 74]);
    }

    #[test]
    fn open_select_popup_registers_click_through_and_closes_when_disabled() {
        let _lock = INTERACT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ctx = egui::Context::default();
        let sel_rect = Rect::from_min_size(pos2(10.0, 50.0), vec2(180.0, 24.0));
        {
            let mut h = host();
            h.hits.clear();
            h.open_select = Some(OpenSelect {
                ext: "audio".into(),
                id: "out".into(),
                anchor: sel_rect,
                selected: 0,
                options: vec![
                    (
                        "{0.0.0.00000000}.{1111}".into(),
                        "Out: Speakers (EDIFIER QR65)".into(),
                    ),
                    (
                        "{0.0.0.00000000}.{2222}".into(),
                        "Out: Headphones (USB Audio)".into(),
                    ),
                ],
            });
            h.hits.push((
                "audio".into(),
                HitKind::Select {
                    id: "out".into(),
                    selected: 0,
                    options: vec![
                        (
                            "{0.0.0.00000000}.{1111}".into(),
                            "Out: Speakers (EDIFIER QR65)".into(),
                        ),
                        (
                            "{0.0.0.00000000}.{2222}".into(),
                            "Out: Headphones (USB Audio)".into(),
                        ),
                    ],
                },
                sel_rect,
            ));
        }
        crate::interact::begin_frame();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            interact(ui, true);
        });
        out.textures_delta.clear();
        let rects = crate::interact::pending_rects();
        assert_eq!(rects.len(), 2);
        assert!(host().open_select.is_some());

        crate::interact::begin_frame();
        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            interact(ui, false);
        });
        out2.textures_delta.clear();
        assert!(host().open_select.is_none());
    }
}
