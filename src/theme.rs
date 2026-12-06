//! Colours, status gradients and value formatting.

use crate::config::{Config, Thresholds};
use crate::sensors::{Kind, Sensor};
use egui::Color32;

pub const TEXT: Color32 = Color32::from_rgb(242, 242, 245);
pub const DIM: Color32 = Color32::from_rgb(140, 142, 150);
pub const FAINT: Color32 = Color32::from_rgb(70, 72, 80);
pub const TRACK: Color32 = Color32::from_rgba_premultiplied(24, 24, 28, 24);

pub const COLD: Color32 = Color32::from_rgb(56, 189, 248); // sky
pub const COOL: Color32 = Color32::from_rgb(34, 211, 238); // cyan
pub const GOOD: Color32 = Color32::from_rgb(52, 211, 153); // emerald
pub const WARM: Color32 = Color32::from_rgb(251, 191, 36); // amber
pub const HOT: Color32 = Color32::from_rgb(249, 115, 22); // orange
pub const CRIT: Color32 = Color32::from_rgb(244, 63, 94); // rose
pub const DOWN: Color32 = Color32::from_rgb(96, 165, 250); // blue
pub const UP: Color32 = Color32::from_rgb(244, 114, 182); // pink
pub const ACCENT: Color32 = Color32::from_rgb(167, 139, 250); // violet
pub const WRITE: Color32 = Color32::from_rgb(251, 146, 60);

pub fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

fn gradient(stops: &[(f32, Color32)], v: f32) -> Color32 {
    if v <= stops[0].0 {
        return stops[0].1;
    }
    for w in stops.windows(2) {
        let (a, b) = (w[0], w[1]);
        if v <= b.0 {
            return lerp(a.1, b.1, (v - a.0) / (b.0 - a.0).max(0.001));
        }
    }
    stops[stops.len() - 1].1
}

pub fn temp_color(t: &Thresholds, c: f32) -> Color32 {
    gradient(
        &[
            (t.temp_cool - 15.0, COLD),
            (t.temp_cool, GOOD),
            (t.temp_warm, WARM),
            (t.temp_hot, HOT),
            (t.temp_hot + 8.0, CRIT),
        ],
        c,
    )
}

pub fn load_color(t: &Thresholds, pct: f32) -> Color32 {
    gradient(
        &[
            (0.0, COOL),
            (t.load_warn * 0.6, GOOD),
            (t.load_warn, WARM),
            (t.load_crit, CRIT),
        ],
        pct,
    )
}

/// Colour for any sensor based on its kind.
pub fn sensor_color(cfg: &Config, s: &Sensor) -> Color32 {
    match s.kind {
        Kind::Temperature => temp_color(&cfg.thresholds, s.value),
        Kind::Load => load_color(&cfg.thresholds, s.value),
        Kind::Control => {
            if s.value < 0.5 {
                DIM
            } else {
                load_color(&cfg.thresholds, s.value)
            }
        }
        Kind::Fan => fan_color(s.value, s.max),
        Kind::Power => ACCENT,
        Kind::Clock => COOL,
        Kind::Throughput => DOWN,
        Kind::Other if s.unit == SERVICE_UNIT => {
            if s.value > 0.5 {
                GOOD
            } else {
                CRIT
            }
        }
        _ => TEXT,
    }
}

/// Unit of the 1/0 "service running" readings (Linux systemd units).
pub const SERVICE_UNIT: &str = "svc";

/// Pumps run at a fixed high speed, so rpm says little about heat: any
/// running pump is "good" (cool cyan); a stopped pump is critical.
pub fn pump_color(rpm: f32) -> Color32 {
    if rpm < 1.0 {
        CRIT
    } else if rpm < 600.0 {
        WARM
    } else {
        COOL
    }
}

pub fn fan_color(rpm: f32, max: f32) -> Color32 {
    if rpm < 1.0 {
        return DIM;
    }
    let frac = rpm / max.max(1800.0);
    gradient(&[(0.0, COOL), (0.45, GOOD), (0.75, WARM), (1.0, HOT)], frac)
}

pub fn fmt_bytes(b: f32) -> String {
    let b = b.max(0.0) as f64;
    const K: f64 = 1024.0;
    if b >= K * K * K * K {
        format!("{:.2} TB", b / (K * K * K * K))
    } else if b >= K * K * K {
        format!("{:.1} GB", b / (K * K * K))
    } else if b >= K * K {
        format!("{:.0} MB", b / (K * K))
    } else {
        format!("{:.0} KB", b / K)
    }
}

pub fn fmt_rate(b: f32) -> String {
    let b = b.max(0.0) as f64;
    const K: f64 = 1024.0;
    if b >= K * K * K {
        format!("{:.2} GB/s", b / (K * K * K))
    } else if b >= K * K * 10.0 {
        format!("{:.0} MB/s", b / (K * K))
    } else if b >= K * K {
        format!("{:.1} MB/s", b / (K * K))
    } else if b >= K {
        format!("{:.0} KB/s", b / K)
    } else {
        format!("{:.0} B/s", b)
    }
}

pub fn fmt_duration(s: f32) -> String {
    let s = s.max(0.0) as u64;
    let (d, h, m) = (s / 86400, (s / 3600) % 24, (s / 60) % 60);
    if d > 0 {
        format!("{d}d {h}h {m}m")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m {}s", s % 60)
    }
}

pub fn fmt_temp(cfg: &Config, c: f32) -> String {
    if cfg.fahrenheit {
        format!("{:.0}°F", c * 1.8 + 32.0)
    } else {
        format!("{:.0}°C", c)
    }
}

pub fn fmt_clock(mhz: f32) -> String {
    if mhz >= 1000.0 {
        format!("{:.2} GHz", mhz / 1000.0)
    } else {
        format!("{:.0} MHz", mhz)
    }
}

pub fn fmt_value(cfg: &Config, s: &Sensor) -> String {
    let v = s.value;
    match s.kind {
        Kind::Temperature => fmt_temp(cfg, v),
        Kind::Fan => format!("{:.0} RPM", v),
        Kind::Load | Kind::Control => format!("{:.0}%", v),
        Kind::Clock => fmt_clock(v),
        Kind::Power => {
            if v < 10.0 {
                format!("{:.1} W", v)
            } else {
                format!("{:.0} W", v)
            }
        }
        Kind::Voltage => format!("{:.3} V", v),
        Kind::Current => format!("{:.2} A", v),
        Kind::Data => fmt_bytes(v),
        Kind::Throughput => fmt_rate(v),
        Kind::Duration => fmt_duration(v),
        Kind::Other if s.unit == SERVICE_UNIT => {
            if v > 0.5 {
                "running".into()
            } else {
                "stopped".into()
            }
        }
        Kind::Other => {
            let n = if v.abs() >= 100.0 || v.fract() == 0.0 {
                format!("{:.0}", v)
            } else {
                format!("{:.2}", v)
            };
            if s.unit.is_empty() {
                n
            } else {
                format!("{n} {}", s.unit)
            }
        }
    }
}

/// Number + unit split, for big-number display.
pub fn split_value(cfg: &Config, s: &Sensor) -> (String, String) {
    let full = fmt_value(cfg, s);
    match s.kind {
        Kind::Temperature => {
            let n: String = full.chars().take_while(|c| *c != '°').collect();
            let u = full[n.len()..].to_string();
            (n, u)
        }
        Kind::Load | Kind::Control => (full.trim_end_matches('%').to_string(), "%".into()),
        _ => match full.rsplit_once(' ') {
            Some((a, b)) => (a.to_string(), b.to_string()),
            None => (full, String::new()),
        },
    }
}

/// Install fonts: Segoe UI (text) + Bahnschrift (numbers) from the system,
/// falling back to egui's built-ins when they are missing. On Linux the
/// desktop's own sans serif (Adwaita Sans, Cantarell, Noto Sans, DejaVu Sans,
/// whichever is installed) is used for both.
pub fn install_fonts(ctx: &egui::Context) {
    use egui::{FontData, FontDefinitions, FontFamily};
    let mut fonts = FontDefinitions::default();
    #[cfg(windows)]
    let (text_font, num_font) = {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
        let load = |f: &str| crate::win::map_file(&format!("{windir}\\Fonts\\{f}"));
        (load("segoeui.ttf"), load("bahnschrift.ttf"))
    };
    #[cfg(not(windows))]
    let (text_font, num_font) = (linux_font(), None::<&'static [u8]>);
    if let Some(b) = text_font {
        fonts
            .font_data
            .insert("segoe".into(), FontData::from_static(b).into());
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe".into());
    }
    let num = FontFamily::Name("num".into());
    let mut num_list = Vec::new();
    if let Some(b) = num_font {
        fonts
            .font_data
            .insert("bahn".into(), FontData::from_static(b).into());
        num_list.push("bahn".to_string());
    }
    num_list.extend(
        fonts
            .families
            .get(&FontFamily::Proportional)
            .cloned()
            .unwrap_or_default(),
    );
    fonts.families.insert(num, num_list);
    // egui's bundled fonts are not compiled in: any text in the Monospace
    // family (code-style labels, some built-in widgets) would otherwise be
    // drawn as empty boxes. Point it at the same fonts as normal text.
    let prop = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    fonts.families.insert(FontFamily::Monospace, prop);
    ctx.set_fonts(fonts);
}

/// First installed sans serif with wide glyph coverage (arrows, degree sign,
/// middle dot): MAPULSE_FONT=<file> overrides.
#[cfg(not(windows))]
fn linux_font() -> Option<&'static [u8]> {
    if let Some(f) = std::env::var_os("MAPULSE_FONT")
        && let Some(b) = crate::win::map_file(&f.to_string_lossy())
    {
        return Some(b);
    }
    const CANDIDATES: &[&str] = &[
        "/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf",
        "/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Regular.ttf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/cantarell/Cantarell-VF.otf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
    ];
    CANDIDATES.iter().find_map(|p| crate::win::map_file(p))
}

/// Font sizes are snapped to half points: tiles compute sizes from their
/// geometry and contents, and every distinct size means new glyphs in the
/// atlas (memory) plus a texture upload. Snapping keeps the set tiny.
#[inline]
pub fn snap_size(size: f32) -> f32 {
    (size * 2.0).round().max(2.0) * 0.5
}

pub fn num_font(size: f32) -> egui::FontId {
    thread_local! {
        static NUM: std::sync::Arc<str> = "num".into();
    }
    egui::FontId::new(
        snap_size(size),
        egui::FontFamily::Name(NUM.with(|n| n.clone())),
    )
}

pub fn ui_font(size: f32) -> egui::FontId {
    egui::FontId::proportional(snap_size(size))
}

pub fn apply_visuals(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.window_fill = Color32::from_rgba_premultiplied(14, 14, 18, 245);
    v.panel_fill = Color32::TRANSPARENT;
    v.window_corner_radius = egui::CornerRadius::same(12);
    v.window_stroke = egui::Stroke::new(1.0, Color32::from_rgb(48, 50, 58));
    v.selection.bg_fill = Color32::from_rgb(76, 58, 160);
    v.hyperlink_color = ACCENT;
    v.override_text_color = None;
    // One bitmap per glyph instead of four subpixel variants: values move
    // around every frame while they glide, and each variant costs atlas
    // memory (kept twice: egui's copy and the renderer's) plus an upload.
    // Whole-pixel glyphs also look crisper on this kind of display.
    v.text_options.subpixel_binning = false;
    ctx.set_visuals(v);
}
