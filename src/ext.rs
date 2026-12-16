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

use crate::sensors::{Batch, Kind};
use crate::theme::{self, *};
use egui::{Align2, Color32, Id, Painter, Rect, Sense, Ui, pos2, vec2};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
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
const PROTO: &str = "1";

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

/// What the tile shows, replaced as a whole on each "end".
#[derive(Clone, Debug, Default)]
pub struct View {
    pub tone: Tone,
    pub head: String,
    /// (text, dim text)
    pub lines: Vec<(String, String)>,
    /// value keys plotted together
    pub graph: Vec<String>,
    /// (label, value, colour hint)
    pub rows: Vec<(String, String, String)>,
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
    draft: View,
    vals: Vec<Val>,
    toasts: Vec<String>,
}

impl Live {
    /// Apply one line from the extension; true when the UI should repaint.
    fn apply(&mut self, line: &str) -> bool {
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
                let options = get(5)
                    .split('|')
                    .filter(|o| !o.is_empty())
                    .map(|o| match o.split_once('=') {
                        Some((v, l)) => (v.to_string(), l.to_string()),
                        None => (o.to_string(), o.to_string()),
                    })
                    .collect();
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
                return true;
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
            "graph" => self.draft.graph = f[1..].iter().map(|s| s.to_string()).collect(),
            "row" => self.draft.rows.push((get(1), get(2), get(3))),
            "button" => self.draft.buttons.push(Button {
                id: get(1),
                label: get(2),
                style: get(3),
            }),
            "end" => {
                self.view = std::mem::take(&mut self.draft);
                return true;
            }
            "toast" => {
                if self.toasts.len() < 4 {
                    self.toasts.push(get(1));
                }
                return true;
            }
            _ => {}
        }
        false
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
    /// tile button rects of this frame: (extension, action, rect)
    hits: Vec<(String, String, Rect)>,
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
                let repaint = l2
                    .lock()
                    .map(|mut l| l.apply(line.trim_end_matches('\n')))
                    .unwrap_or(false);
                if repaint {
                    ctx.request_repaint();
                }
            }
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

pub fn send_setting(id: &str, key: &str, value: &str) {
    if let Some(p) = host().procs.get_mut(id) {
        p.send(&["set", key, value]);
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

/// The tile view of a running extension.
pub fn view(id: &str) -> Option<View> {
    let h = host();
    let p = h.procs.get(id)?;
    p.live.lock().ok().map(|l| l.view.clone())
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

/// Paint an extension tile. Its buttons are remembered for interact().
pub fn paint(
    p: &Painter,
    body: Rect,
    tile: &crate::layout::Tile,
    c: &mut crate::tiles::Ctx,
) -> Option<String> {
    let k = c.k;
    let id = tile.ext.as_str();
    let Some(v) = view(id) else {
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
                h.hits.push((id.to_string(), b.id.clone(), r));
            }
        }
        bottom -= bh + 8.0;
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
                "down" => DOWN,
                "up" => UP,
                _ => DIM,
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
    if !v.graph.is_empty() && bottom - y > 18.0 {
        let gr = Rect::from_min_max(pos2(x, y + 2.0), pos2(body.right(), bottom));
        let colors = [DOWN, UP, GOOD, WARM];
        let sensors: Vec<_> = v
            .graph
            .iter()
            .filter_map(|key| c.store.get(&format!("ext.{id}.{key}")))
            .collect();
        let peak = sensors.iter().map(|s| s.hist.max()).fold(0.0, f32::max);
        let max = peak.max(1024.0) * 1.15;
        p.line_segment(
            [pos2(gr.left(), gr.bottom()), pos2(gr.right(), gr.bottom())],
            egui::Stroke::new(1.0, FAINT),
        );
        for (s, col) in sensors.iter().zip(colors) {
            crate::widgets::sparkline(p, gr, &s.hist, max, col);
        }
    }
    None
}

/// Make the buttons painted this frame clickable. Call once per frame after
/// the tiles are painted; enabled = false while the layout is edited.
pub fn interact(ui: &mut Ui, enabled: bool) {
    let hits = std::mem::take(&mut host().hits);
    if !enabled {
        return;
    }
    for (ext, action, r) in hits {
        // stays clickable while the window is click-through
        crate::interact::register_rect(ui.ctx(), r);
        let resp = ui.interact(r, Id::unique(("ext-btn", &ext, &action)), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            send_action(&ext, &action);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
