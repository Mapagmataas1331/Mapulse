//! The user's own presets: complete setups (like the ready-made looks) saved
//! as small TOML files in <config dir>/presets, shown under the built-in
//! presets, and shareable as a .mapulse-preset file or a short text code.
//!
//! Imported data is only ever parsed into plain settings and clamped to the
//! same ranges the Settings window allows; nothing in it is executed.

use crate::looks::LookCfg;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// file extension of a shared preset
pub const EXT: &str = "mapulse-preset";
/// share codes start with this, so a pasted code is recognised
const CODE_PREFIX: &str = "mapulse1:";
const FORMAT: u32 = 1;
/// largest preset text accepted (files, codes after inflating)
const MAX_TEXT: usize = 128 * 1024;
const MAX_TILES: usize = 64;
const MAX_NAME: usize = 48;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetFile {
    mapulse_preset: u32,
    name: String,
    look: LookCfg,
}

#[derive(Clone, Debug)]
pub struct UserPreset {
    pub name: String,
    /// file stem; also the look id (user:<slug>)
    pub slug: String,
    pub path: PathBuf,
    pub cfg: LookCfg,
}

impl UserPreset {
    pub fn id(&self) -> String {
        format!("user:{}", self.slug)
    }
}

/// Next to config.toml, so a test config (MAPULSE_CONFIG) gets its own.
pub fn dir() -> PathBuf {
    crate::config::path()
        .parent()
        .map(|p| p.join("presets"))
        .unwrap_or_else(|| PathBuf::from("presets"))
}

/// Every valid preset in the folder, sorted by name. Files that don't parse
/// are skipped (and left alone).
pub fn load_all() -> Vec<UserPreset> {
    let mut v: Vec<UserPreset> = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir()) else {
        return v;
    };
    for e in rd.flatten() {
        let path = e.path();
        let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("");
        if !(ext.eq_ignore_ascii_case("toml") || ext.eq_ignore_ascii_case(EXT)) {
            continue;
        }
        if e.metadata().map_or(true, |m| m.len() as usize > MAX_TEXT) {
            continue;
        }
        let Some(slug) = path.file_stem().and_then(|s| s.to_str()).map(str::to_owned) else {
            continue;
        };
        if v.iter().any(|p| p.slug == slug) {
            continue;
        }
        if let Ok(t) = std::fs::read_to_string(&path)
            && let Some((name, cfg)) = parse(&t)
        {
            v.push(UserPreset {
                name,
                slug,
                path,
                cfg,
            });
        }
    }
    v.sort_by_key(|p| p.name.to_lowercase());
    v
}

/// File-name-safe form of a name: lowercase ASCII letters, digits and '-'.
pub fn slugify(name: &str) -> String {
    let mut s = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c.to_ascii_lowercase());
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
        if s.len() >= 40 {
            break;
        }
    }
    let s = s.trim_end_matches('-').to_owned();
    if s.is_empty() { "preset".into() } else { s }
}

/// Save a setup under a name: overwrites the preset with the same name,
/// otherwise creates a new file. Returns the saved preset.
pub fn save(name: &str, cfg: &LookCfg, existing: &[UserPreset]) -> std::io::Result<UserPreset> {
    let name = clean_name(name);
    let mut cfg = cfg.clone();
    clean(&mut cfg);
    let slug = match existing.iter().find(|p| p.name.eq_ignore_ascii_case(&name)) {
        Some(p) => p.slug.clone(),
        None => {
            let base = slugify(&name);
            let mut slug = base.clone();
            let mut n = 2;
            while existing.iter().any(|p| p.slug == slug)
                || dir().join(format!("{slug}.toml")).exists()
            {
                slug = format!("{base}-{n}");
                n += 1;
            }
            slug
        }
    };
    let path = existing
        .iter()
        .find(|p| p.slug == slug)
        .map(|p| p.path.clone())
        .unwrap_or_else(|| dir().join(format!("{slug}.toml")));
    let p = UserPreset {
        name,
        slug,
        path,
        cfg,
    };
    write(&p)?;
    Ok(p)
}

/// Write (or rewrite, e.g. after a rename) a preset's file.
pub fn write(p: &UserPreset) -> std::io::Result<()> {
    std::fs::create_dir_all(dir())?;
    let tmp = p.path.with_extension("tmp");
    std::fs::write(&tmp, to_text(&p.name, &p.cfg))?;
    std::fs::rename(&tmp, &p.path)
}

pub fn delete(p: &UserPreset) -> std::io::Result<()> {
    std::fs::remove_file(&p.path)
}

/// The preset as a self-contained TOML text (the file format).
pub fn to_text(name: &str, cfg: &LookCfg) -> String {
    let f = PresetFile {
        mapulse_preset: FORMAT,
        name: name.to_owned(),
        look: cfg.clone(),
    };
    toml::to_string_pretty(&f).unwrap_or_default()
}

/// Parse and validate a preset text; None if it isn't one.
pub fn parse(text: &str) -> Option<(String, LookCfg)> {
    if text.len() > MAX_TEXT {
        return None;
    }
    let f: PresetFile = toml::from_str(text).ok()?;
    if f.mapulse_preset == 0 || f.mapulse_preset > FORMAT {
        return None;
    }
    let mut cfg = f.look;
    if cfg.tiles.is_empty() || cfg.tiles.len() > MAX_TILES {
        return None;
    }
    crate::config::migrate_audio_tiles(&mut cfg.tiles);
    clean(&mut cfg);
    Some((clean_name(&f.name), cfg))
}

/// Compact share code: prefix + base64url(deflate(TOML)).
pub fn to_code(name: &str, cfg: &LookCfg) -> String {
    let raw = to_text(name, cfg);
    let z = miniz_oxide::deflate::compress_to_vec(raw.as_bytes(), 9);
    format!("{CODE_PREFIX}{}", b64_encode(&z))
}

pub fn from_code(code: &str) -> Option<(String, LookCfg)> {
    let s: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    let body = s.strip_prefix(CODE_PREFIX)?;
    if body.len() > MAX_TEXT {
        return None;
    }
    let z = b64_decode(body)?;
    let raw = miniz_oxide::inflate::decompress_to_vec_with_limit(&z, MAX_TEXT).ok()?;
    parse(std::str::from_utf8(&raw).ok()?)
}

/// A share code or a preset file's text.
pub fn parse_any(s: &str) -> Option<(String, LookCfg)> {
    let t = s.trim();
    if t.starts_with(CODE_PREFIX) {
        from_code(t)
    } else {
        parse(t)
    }
}

/// Replace sensor ids that are a well-known role on this PC ("CPU
/// temperature", "GPU load", ...) with the role key, so the preset picks the
/// matching sensor on another machine. Other ids stay as they are; a tile
/// just leaves out sensors a machine doesn't have.
pub fn make_portable(cfg: &mut LookCfg, store: &crate::sensors::Store) {
    for t in &mut cfg.tiles {
        for k in &mut t.sensors {
            if !k.starts_with('@')
                && let Some(r) = store.role_key(k)
            {
                *k = format!("@{r}");
            }
        }
    }
}

fn clean_name(name: &str) -> String {
    let n: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME)
        .collect();
    let n = n.trim();
    if n.is_empty() {
        "Imported preset".into()
    } else {
        n.to_owned()
    }
}

fn fin(v: &mut f32, lo: f32, hi: f32, d: f32) {
    *v = if v.is_finite() { v.clamp(lo, hi) } else { d };
}

/// Clamp everything to the ranges the Settings window allows.
fn clean(c: &mut LookCfg) {
    use crate::config::{Alerts, Appearance, Oled};
    let (da, dox, dal) = (Appearance::default(), Oled::default(), Alerts::default());
    // 0 = keep the current window size
    c.w = if c.w.is_finite() && c.w > 0.0 {
        c.w.clamp(160.0, 4000.0)
    } else {
        0.0
    };
    c.h = if c.h.is_finite() && c.h > 0.0 {
        c.h.clamp(100.0, 3000.0)
    } else {
        0.0
    };
    c.refresh_ms = c.refresh_ms.clamp(250, 10_000);
    c.anim_fps = c.anim_fps.min(60);
    c.smooth_ms = c.smooth_ms.min(2000);
    let a = &mut c.appearance;
    fin(&mut a.bg_opacity, 0.0, 1.0, da.bg_opacity);
    fin(&mut a.tile_opacity, 0.0, 1.0, da.tile_opacity);
    fin(&mut a.border_opacity, 0.0, 1.0, da.border_opacity);
    fin(&mut a.ui_scale, 0.6, 2.5, da.ui_scale);
    fin(&mut a.grid, 8.0, 64.0, da.grid);
    fin(&mut a.gap, 0.0, 24.0, da.gap);
    fin(&mut a.radius, 0.0, 40.0, da.radius);
    let o = &mut c.oled;
    fin(&mut o.shift_px, 1.0, 12.0, dox.shift_px);
    fin(&mut o.dim_to, 0.1, 1.0, dox.dim_to);
    o.shift_every_s = o.shift_every_s.clamp(5, 3600);
    o.dim_after_s = o.dim_after_s.min(86_400);
    o.hide_labels_after_s = o.hide_labels_after_s.min(86_400);
    let al = &mut c.alerts;
    fin(&mut al.calm_opacity, 0.05, 1.0, dal.calm_opacity);
    fin(&mut al.temp_rise_c, 0.0, 100.0, dal.temp_rise_c);
    fin(&mut al.fan_rpm_high, 0.0, 100_000.0, dal.fan_rpm_high);
    fin(&mut al.pump_rpm_low, 0.0, 100_000.0, dal.pump_rpm_low);
    fin(&mut al.disk_free_pct, 0.0, 100.0, dal.disk_free_pct);
    fin(&mut al.ram_pct, 0.0, 100.0, dal.ram_pct);
    c.tiles.truncate(MAX_TILES);
    for (i, t) in c.tiles.iter_mut().enumerate() {
        t.id = i as u64 + 1;
        t.w = t.w.clamp(2, 120);
        t.h = t.h.clamp(2, 120);
        t.x = t.x.clamp(0, 120 - t.w);
        t.y = t.y.clamp(0, 120 - t.h);
        t.title = t
            .title
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        t.sensors.truncate(32);
        t.sensors
            .retain(|k| !k.is_empty() && k.len() <= 160 && !k.chars().any(char::is_control));
        t.opacity = t
            .opacity
            .filter(|o| o.is_finite())
            .map(|o| o.clamp(0.0, 1.0));
    }
    let (ex, ey) = crate::layout::extent(&c.tiles);
    let a = &mut c.appearance;
    a.grid_cols = a.grid_cols.max(ex).clamp(4, 120);
    a.grid_rows = a.grid_rows.max(ey).clamp(4, 120);
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn b64_encode(data: &[u8]) -> String {
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for ch in data.chunks(3) {
        let n = (ch[0] as u32) << 16
            | (*ch.get(1).unwrap_or(&0) as u32) << 8
            | *ch.get(2).unwrap_or(&0) as u32;
        for i in 0..=ch.len() {
            s.push(B64[(n >> (18 - 6 * i)) as usize & 63] as char);
        }
    }
    s
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        if c == b'=' {
            break;
        }
        // standard base64 is accepted too
        let v = match c {
            b'+' => 62,
            b'/' => 63,
            _ => B64.iter().position(|&x| x == c)? as u32,
        };
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

// ---------------------------------------------------------------- clipboard

/// Put text on the clipboard. On Linux this uses wl-copy, xclip or xsel when
/// one is installed (the app itself carries no clipboard stack).
pub fn clip_set(text: &str) -> bool {
    #[cfg(windows)]
    {
        arboard::Clipboard::new()
            .and_then(|mut c| c.set_text(text.to_owned()))
            .is_ok()
    }
    #[cfg(target_os = "linux")]
    {
        use std::io::Write;
        use std::process::{Command, Stdio};
        for (cmd, args) in linux_clip_tools(true) {
            if let Ok(mut ch) = Command::new(cmd)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                let ok = ch
                    .stdin
                    .take()
                    .is_some_and(|mut i| i.write_all(text.as_bytes()).is_ok());
                // the tool keeps serving the selection in the background
                std::thread::spawn(move || ch.wait());
                if ok {
                    return true;
                }
            }
        }
        false
    }
}

pub fn clip_get() -> Option<String> {
    #[cfg(windows)]
    {
        arboard::Clipboard::new()
            .and_then(|mut c| c.get_text())
            .ok()
    }
    #[cfg(target_os = "linux")]
    {
        for (cmd, args) in linux_clip_tools(false) {
            if let Ok(o) = std::process::Command::new(cmd)
                .args(args)
                .stderr(std::process::Stdio::null())
                .output()
                && o.status.success()
            {
                return String::from_utf8(o.stdout).ok();
            }
        }
        None
    }
}

#[cfg(target_os = "linux")]
fn linux_clip_tools(set: bool) -> Vec<(&'static str, &'static [&'static str])> {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let mut v: Vec<(&'static str, &'static [&'static str])> = Vec::new();
    if wayland {
        v.push(if set {
            ("wl-copy", &[])
        } else {
            ("wl-paste", &["-n"])
        });
    }
    if set {
        v.push(("xclip", &["-selection", "clipboard"]));
        v.push(("xsel", &["-b", "-i"]));
    } else {
        v.push(("xclip", &["-selection", "clipboard", "-o"]));
        v.push(("xsel", &["-b", "-o"]));
    }
    v
}

// ------------------------------------------------------------- file dialogs

/// What a file dialog answered: a path, None when cancelled, Err when no
/// dialog is available (Linux without zenity or kdialog).
pub type Picked = Result<Option<PathBuf>, ()>;

/// Ask for a file to open (save = None) or a place to save (save = default
/// file name). Runs on its own thread; the answer arrives on the receiver.
pub fn pick_file(save: Option<String>) -> std::sync::mpsc::Receiver<Picked> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(dialog(save.as_deref()));
    });
    rx
}

#[cfg(windows)]
fn dialog(save: Option<&str>) -> Picked {
    use windows::Win32::UI::Controls::Dialogs::*;
    use windows::core::{PCWSTR, PWSTR};
    let filter: Vec<u16> =
        "Mapulse preset (*.mapulse-preset)\0*.mapulse-preset;*.toml\0All files\0*.*\0\0"
            .encode_utf16()
            .collect();
    let ext: Vec<u16> = EXT.encode_utf16().chain(Some(0)).collect();
    let mut buf = vec![0u16; 1024];
    if let Some(n) = save {
        for (i, c) in n.encode_utf16().take(900).enumerate() {
            buf[i] = c;
        }
    }
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrDefExt: PCWSTR(ext.as_ptr()),
        Flags: OFN_NOCHANGEDIR
            | OFN_PATHMUSTEXIST
            | OFN_EXPLORER
            | if save.is_some() {
                OFN_OVERWRITEPROMPT
            } else {
                OFN_FILEMUSTEXIST
            },
        ..Default::default()
    };
    // SAFETY: every pointer in ofn points at a buffer that outlives the call
    let ok = unsafe {
        if save.is_some() {
            GetSaveFileNameW(&mut ofn)
        } else {
            GetOpenFileNameW(&mut ofn)
        }
    }
    .as_bool();
    if !ok {
        return Ok(None);
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Ok(Some(PathBuf::from(String::from_utf16_lossy(&buf[..n]))))
}

#[cfg(target_os = "linux")]
fn dialog(save: Option<&str>) -> Picked {
    use std::process::{Command, Stdio};
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    let mut z = Command::new("zenity");
    z.args(["--file-selection", "--title=Mapulse preset"]);
    match save {
        Some(n) => {
            z.args(["--save", "--confirm-overwrite"]);
            z.arg(format!("--filename={home}/{n}"));
        }
        None => {
            z.arg("--file-filter=Mapulse preset | *.mapulse-preset *.toml");
        }
    }
    let mut k = Command::new("kdialog");
    match save {
        Some(n) => k.arg("--getsavefilename").arg(format!("{home}/{n}")),
        None => k.args(["--getopenfilename", &home, "*.mapulse-preset *.toml"]),
    };
    for mut c in [z, k] {
        if let Ok(o) = c.stderr(Stdio::null()).output() {
            let p = String::from_utf8_lossy(&o.stdout).trim().to_owned();
            return Ok((o.status.success() && !p.is_empty()).then(|| PathBuf::from(p)));
        }
    }
    Err(())
}

/// Read a preset file (size-limited).
pub fn read_file(p: &std::path::Path) -> Option<(String, LookCfg)> {
    if std::fs::metadata(p).ok()?.len() as usize > MAX_TEXT {
        return None;
    }
    parse_any(&std::fs::read_to_string(p).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> LookCfg {
        crate::looks::all().into_iter().next().unwrap().cfg
    }

    #[test]
    fn text_and_code_round_trip() {
        let c = sample();
        let (n, d) = parse(&to_text("My look", &c)).unwrap();
        assert_eq!(n, "My look");
        assert_eq!(d.tiles, c.tiles);
        let code = to_code("My look", &c);
        assert!(code.len() < to_text("My look", &c).len());
        let (n2, d2) = from_code(&code).unwrap();
        assert_eq!(n2, "My look");
        assert_eq!(d2, d);
        // line breaks added by chat apps are ignored
        let wrapped: String = code
            .chars()
            .enumerate()
            .flat_map(|(i, ch)| {
                if i % 40 == 39 {
                    vec![ch, '\n']
                } else {
                    vec![ch]
                }
            })
            .collect();
        assert!(parse_any(&wrapped).is_some());
    }

    #[test]
    fn rejects_junk() {
        assert!(parse_any("").is_none());
        assert!(parse_any("hello").is_none());
        assert!(parse_any("mapulse1:!!!!").is_none());
        assert!(parse_any("mapulse1:AAAA").is_none());
        assert!(parse("mapulse_preset = 99\nname = \"x\"\n[look]\n").is_none());
        // unknown top-level keys are refused
        let t = to_text("x", &sample())
            .replace("mapulse_preset = 1", "mapulse_preset = 1\nrun = \"cmd\"");
        assert!(parse(&t).is_none());
        // a preset without tiles is not a preset
        let mut c = sample();
        c.tiles.clear();
        assert!(parse(&to_text("x", &c)).is_none());
    }

    #[test]
    fn clamps_values() {
        let mut c = sample();
        c.appearance.bg_opacity = 7.0;
        c.refresh_ms = 1;
        c.tiles[0].x = -50;
        c.tiles[0].w = 9999;
        c.tiles[0].sensors = vec!["a\u{7}b".into(), "@cpu.temp".into()];
        let t = to_text("  bad\u{1}name  ", &c).replace("bg_opacity = 7.0", "bg_opacity = nan");
        assert!(t.contains("bg_opacity = nan"));
        let (n, d) = parse(&t).unwrap();
        assert_eq!(n, "badname");
        assert_eq!(
            d.appearance.bg_opacity,
            crate::config::Appearance::default().bg_opacity
        );
        assert_eq!(d.refresh_ms, 250);
        assert_eq!((d.tiles[0].x, d.tiles[0].w), (0, 120));
        assert_eq!(d.tiles[0].sensors, vec!["@cpu.temp".to_string()]);
    }

    #[test]
    fn save_load_share_import_delete() {
        let d = std::env::temp_dir().join(format!("mapulse-up-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        // SAFETY: only this test reads MAPULSE_CONFIG
        unsafe { std::env::set_var("MAPULSE_CONFIG", d.join("config.toml")) };
        assert_eq!(dir(), d.join("presets"));
        let c = sample();
        let a = save("Night mode", &c, &load_all()).unwrap();
        assert_eq!(a.slug, "night-mode");
        // same name overwrites, a new one gets its own file
        save("night MODE", &c, &load_all()).unwrap();
        let b = save("Night-mode!", &c, &load_all()).unwrap();
        assert_eq!(b.slug, "night-mode-2");
        let all = load_all();
        assert_eq!(all.len(), 2);
        // share as a file and as a code, import both
        let f = d.join(format!("shared.{EXT}"));
        std::fs::write(&f, to_text(&a.name, &a.cfg)).unwrap();
        let (n, cfg) = read_file(&f).unwrap();
        assert_eq!((n.as_str(), &cfg), ("Night mode", &a.cfg));
        let (n2, cfg2) = parse_any(&to_code(&b.name, &b.cfg)).unwrap();
        save(&format!("{n2} (2)"), &cfg2, &load_all()).unwrap();
        assert_eq!(load_all().len(), 3);
        // a junk file in the folder is ignored
        std::fs::write(dir().join("junk.toml"), "x = 1").unwrap();
        assert_eq!(load_all().len(), 3);
        for p in load_all() {
            delete(&p).unwrap();
        }
        assert_eq!(load_all().len(), 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn slugs() {
        assert_eq!(slugify("My Gaming  Look!"), "my-gaming-look");
        assert_eq!(slugify("???"), "preset");
        assert_eq!(slugify("Профиль"), "preset");
    }

    #[test]
    fn design_variation_preset_round_trip_and_backcompat() {
        use crate::config::Design;
        for d in Design::ALL {
            let mut c = sample();
            c.appearance.design = d;
            let text = to_text("Styled", &c);
            let (_, from_txt) = parse_any(&text).unwrap();
            assert_eq!(from_txt.appearance.design, d);
            let code = to_code("Styled", &c);
            let (_, from_code) = parse_any(&code).unwrap();
            assert_eq!(from_code.appearance.design, d);
        }
        // Older preset TOML without `design` loads cleanly as Classic.
        let mut c = sample();
        c.appearance.design = Design::Hud;
        let stripped: String = to_text("Legacy", &c)
            .lines()
            .filter(|l| !l.trim_start().starts_with("design ="))
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        let (_, legacy) = parse_any(&stripped).unwrap();
        assert_eq!(legacy.appearance.design, Design::Classic);
    }
}
