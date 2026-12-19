//! Colours, status gradients and value formatting.

use crate::config::{Appearance, Config, Design, Thresholds};
use crate::sensors::{Kind, Sensor};
use egui::{Color32, Painter, Rect, Stroke, StrokeKind, pos2};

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

/// Zero-allocation style tokens derived from a `Design` variation.
/// Passed by value across painting hot paths.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DesignTokens {
    pub design: Design,
    /// Base RGB for the window background clear color.
    pub window_bg: Color32,
    /// Base RGB for tile surfaces.
    pub tile_rgb: Color32,
    /// Minimum tile alpha applied when `tile_opacity > 0.01` (0.0 = no floor).
    pub tile_alpha_min: f32,
    /// Minimum window background alpha applied when `bg_opacity > 0.01`.
    pub bg_alpha_min: f32,
    /// Tile border stroke width in logical pixels.
    pub border_width: f32,
    /// Multiplier on `Appearance::border_alpha`; 0.0 suppresses outer borders.
    pub border_alpha_scale: f32,
    /// Minimum border alpha when borders are enabled and not pure-black.
    pub border_alpha_min: u8,
    /// Base RGB tint of tile borders.
    pub border_tint: Color32,
    /// Draw 4 short L-shaped technical corner ticks on tiles (HUD).
    pub corner_ticks: bool,
    /// Color of technical corner ticks.
    pub corner_tick_color: Color32,
    /// Subtle luminous top highlight inside rounded cards (Soft), 0 = off.
    pub top_highlight: u8,
    /// Draw a 1px horizontal rule below the tile title band.
    pub title_rule: bool,
    /// Alpha of the title rule (white-tinted).
    pub title_rule_alpha: u8,
    /// Draw a small accent bar before the tile title (HUD).
    pub title_pip: bool,
    /// Draw subtle hairline dividers between label/value rows (Dense, HighContrast).
    pub row_dividers: bool,
    /// Alpha of row dividers.
    pub row_divider_alpha: u8,
    /// Multiplier on user `radius`, clamped to `[radius_min, radius_max]`.
    pub radius_scale: f32,
    pub radius_min: f32,
    pub radius_max: f32,
    /// Multiplier on user `gap`.
    pub gap_scale: f32,
    /// Multipliers on inner tile padding and row/title heights.
    pub pad_x_scale: f32,
    pub pad_y_scale: f32,
    pub title_h_scale: f32,
    pub row_h_scale: f32,
    /// Text & label colors.
    pub text: Color32,
    pub dim: Color32,
    pub faint: Color32,
    pub title_color: Color32,
    /// Slight numeric emphasis multiplier.
    pub num_scale: f32,
    /// Use the crisp tabular `num_font` for tile titles (HUD).
    pub title_mono: bool,
    /// Gauge & graph tokens.
    pub track: Color32,
    pub ring_thick_scale: f32,
    pub ring_round_caps: bool,
    /// Bar corner radius as a fraction of bar thickness (0.0 = square, 0.5 = pill).
    pub bar_radius_frac: f32,
    pub spark_fill_alpha: f32,
    pub spark_stroke_w: f32,
    /// Compact strip mode tokens.
    pub strip_pill_fill_alpha: u8,
    pub strip_square_dots: bool,
    pub strip_pad_scale: f32,
    /// Optional corner radius override for strip frame (`None` = dock default).
    pub strip_radius_override: Option<f32>,
}

pub fn design_tokens(design: Design, pure_black: bool) -> DesignTokens {
    let mut t = match design {
        Design::Classic => DesignTokens {
            design,
            window_bg: Color32::from_rgb(8, 8, 10),
            tile_rgb: Color32::from_rgb(22, 22, 28),
            tile_alpha_min: 0.0,
            bg_alpha_min: 0.0,
            border_width: 1.0,
            border_alpha_scale: 1.0,
            border_alpha_min: 0,
            border_tint: Color32::WHITE,
            corner_ticks: false,
            corner_tick_color: Color32::TRANSPARENT,
            top_highlight: 0,
            title_rule: false,
            title_rule_alpha: 0,
            title_pip: false,
            row_dividers: false,
            row_divider_alpha: 0,
            radius_scale: 1.0,
            radius_min: 0.0,
            radius_max: 40.0,
            gap_scale: 1.0,
            pad_x_scale: 1.0,
            pad_y_scale: 1.0,
            title_h_scale: 1.0,
            row_h_scale: 1.0,
            text: TEXT,
            dim: DIM,
            faint: FAINT,
            title_color: DIM,
            num_scale: 1.0,
            title_mono: false,
            track: TRACK,
            ring_thick_scale: 1.0,
            ring_round_caps: true,
            bar_radius_frac: 0.5,
            spark_fill_alpha: 0.38,
            spark_stroke_w: 1.5,
            strip_pill_fill_alpha: 0,
            strip_square_dots: false,
            strip_pad_scale: 1.0,
            strip_radius_override: None,
        },
        Design::Minimal => DesignTokens {
            design,
            window_bg: Color32::from_rgb(9, 10, 13),
            tile_rgb: Color32::from_rgb(18, 19, 24),
            tile_alpha_min: 0.0,
            bg_alpha_min: 0.0,
            border_width: 1.0,
            border_alpha_scale: 0.0,
            border_alpha_min: 0,
            border_tint: Color32::WHITE,
            corner_ticks: false,
            corner_tick_color: Color32::TRANSPARENT,
            top_highlight: 0,
            title_rule: true,
            title_rule_alpha: 20,
            title_pip: false,
            row_dividers: false,
            row_divider_alpha: 0,
            radius_scale: 0.6,
            radius_min: 0.0,
            radius_max: 6.0,
            gap_scale: 1.0,
            pad_x_scale: 0.96,
            pad_y_scale: 0.96,
            title_h_scale: 0.96,
            row_h_scale: 0.96,
            text: TEXT,
            dim: Color32::from_rgb(148, 151, 160),
            faint: Color32::from_rgb(82, 85, 95),
            title_color: Color32::from_rgb(154, 157, 166),
            num_scale: 1.0,
            title_mono: false,
            track: Color32::from_rgba_premultiplied(28, 30, 36, 26),
            ring_thick_scale: 0.78,
            ring_round_caps: true,
            bar_radius_frac: 0.25,
            spark_fill_alpha: 0.20,
            spark_stroke_w: 1.4,
            strip_pill_fill_alpha: 0,
            strip_square_dots: false,
            strip_pad_scale: 0.94,
            strip_radius_override: Some(4.0),
        },
        Design::Hud => DesignTokens {
            design,
            window_bg: Color32::from_rgb(6, 9, 12),
            tile_rgb: Color32::from_rgb(12, 16, 22),
            tile_alpha_min: 0.0,
            bg_alpha_min: 0.0,
            border_width: 1.0,
            border_alpha_scale: 1.9,
            border_alpha_min: 44,
            border_tint: Color32::from_rgb(175, 220, 240),
            corner_ticks: true,
            corner_tick_color: Color32::from_rgb(56, 189, 248),
            top_highlight: 0,
            title_rule: true,
            title_rule_alpha: 34,
            title_pip: true,
            row_dividers: false,
            row_divider_alpha: 0,
            radius_scale: 0.0,
            radius_min: 0.0,
            radius_max: 0.0,
            gap_scale: 0.95,
            pad_x_scale: 0.92,
            pad_y_scale: 0.90,
            title_h_scale: 0.95,
            row_h_scale: 0.94,
            text: Color32::from_rgb(236, 244, 250),
            dim: Color32::from_rgb(142, 162, 178),
            faint: Color32::from_rgb(86, 104, 120),
            title_color: Color32::from_rgb(160, 206, 228),
            num_scale: 1.02,
            title_mono: true,
            track: Color32::from_rgba_premultiplied(32, 46, 58, 42),
            ring_thick_scale: 0.82,
            ring_round_caps: false,
            bar_radius_frac: 0.0,
            spark_fill_alpha: 0.18,
            spark_stroke_w: 1.3,
            strip_pill_fill_alpha: 14,
            strip_square_dots: true,
            strip_pad_scale: 0.90,
            strip_radius_override: Some(0.0),
        },
        Design::Soft => DesignTokens {
            design,
            window_bg: Color32::from_rgb(11, 12, 17),
            tile_rgb: Color32::from_rgb(29, 31, 41),
            tile_alpha_min: 0.0,
            bg_alpha_min: 0.0,
            border_width: 1.0,
            border_alpha_scale: 0.9,
            border_alpha_min: 0,
            border_tint: Color32::from_rgb(235, 238, 255),
            corner_ticks: false,
            corner_tick_color: Color32::TRANSPARENT,
            top_highlight: 18,
            title_rule: false,
            title_rule_alpha: 0,
            title_pip: false,
            row_dividers: false,
            row_divider_alpha: 0,
            radius_scale: 1.65,
            radius_min: 14.0,
            radius_max: 26.0,
            gap_scale: 1.2,
            pad_x_scale: 1.16,
            pad_y_scale: 1.14,
            title_h_scale: 1.06,
            row_h_scale: 1.06,
            text: Color32::from_rgb(245, 245, 250),
            dim: Color32::from_rgb(154, 157, 170),
            faint: Color32::from_rgb(84, 88, 102),
            title_color: Color32::from_rgb(162, 165, 178),
            num_scale: 1.0,
            title_mono: false,
            track: Color32::from_rgba_premultiplied(36, 38, 48, 36),
            ring_thick_scale: 1.18,
            ring_round_caps: true,
            bar_radius_frac: 0.5,
            spark_fill_alpha: 0.46,
            spark_stroke_w: 1.75,
            strip_pill_fill_alpha: 18,
            strip_square_dots: false,
            strip_pad_scale: 1.16,
            strip_radius_override: Some(99.0),
        },
        Design::Dense => DesignTokens {
            design,
            window_bg: Color32::from_rgb(8, 8, 10),
            tile_rgb: Color32::from_rgb(20, 21, 26),
            tile_alpha_min: 0.0,
            bg_alpha_min: 0.0,
            border_width: 1.0,
            border_alpha_scale: 1.2,
            border_alpha_min: 0,
            border_tint: Color32::WHITE,
            corner_ticks: false,
            corner_tick_color: Color32::TRANSPARENT,
            top_highlight: 0,
            title_rule: false,
            title_rule_alpha: 0,
            title_pip: false,
            row_dividers: true,
            row_divider_alpha: 16,
            radius_scale: 0.5,
            radius_min: 0.0,
            radius_max: 5.0,
            gap_scale: 0.65,
            pad_x_scale: 0.72,
            pad_y_scale: 0.70,
            title_h_scale: 0.82,
            row_h_scale: 0.82,
            text: TEXT,
            dim: DIM,
            faint: FAINT,
            title_color: DIM,
            num_scale: 0.96,
            title_mono: false,
            track: TRACK,
            ring_thick_scale: 0.88,
            ring_round_caps: true,
            bar_radius_frac: 0.2,
            spark_fill_alpha: 0.28,
            spark_stroke_w: 1.4,
            strip_pill_fill_alpha: 0,
            strip_square_dots: false,
            strip_pad_scale: 0.72,
            strip_radius_override: Some(4.0),
        },
        Design::HighContrast => DesignTokens {
            design,
            window_bg: Color32::from_rgb(4, 4, 6),
            tile_rgb: Color32::from_rgb(10, 10, 14),
            tile_alpha_min: 0.90,
            bg_alpha_min: 0.92,
            border_width: 1.5,
            border_alpha_scale: 3.5,
            border_alpha_min: 115,
            border_tint: Color32::from_rgb(235, 238, 246),
            corner_ticks: false,
            corner_tick_color: Color32::TRANSPARENT,
            top_highlight: 0,
            title_rule: true,
            title_rule_alpha: 64,
            title_pip: false,
            row_dividers: true,
            row_divider_alpha: 34,
            radius_scale: 0.5,
            radius_min: 0.0,
            radius_max: 6.0,
            gap_scale: 1.0,
            pad_x_scale: 1.0,
            pad_y_scale: 1.0,
            title_h_scale: 1.0,
            row_h_scale: 1.0,
            text: Color32::WHITE,
            dim: Color32::from_rgb(200, 204, 214),
            faint: Color32::from_rgb(148, 154, 168),
            title_color: Color32::from_rgb(228, 232, 240),
            num_scale: 1.06,
            title_mono: false,
            track: Color32::from_rgba_premultiplied(54, 58, 68, 86),
            ring_thick_scale: 1.25,
            ring_round_caps: true,
            bar_radius_frac: 0.15,
            spark_fill_alpha: 0.26,
            spark_stroke_w: 2.1,
            strip_pill_fill_alpha: 24,
            strip_square_dots: false,
            strip_pad_scale: 1.0,
            strip_radius_override: Some(4.0),
        },
    };
    if pure_black {
        t.window_bg = Color32::BLACK;
        t.tile_rgb = Color32::BLACK;
        t.top_highlight = 0;
        t.corner_ticks = false;
    }
    t
}

impl DesignTokens {
    #[inline]
    pub fn effective_radius(&self, base_radius: f32) -> f32 {
        (base_radius * self.radius_scale).clamp(self.radius_min, self.radius_max)
    }

    #[inline]
    pub fn effective_gap(&self, base_gap: f32) -> f32 {
        (base_gap * self.gap_scale).clamp(0.0, 24.0)
    }

    #[inline]
    pub fn effective_tile_alpha(&self, base: f32) -> f32 {
        let base = base.clamp(0.0, 1.0);
        if base > 0.01 {
            base.max(self.tile_alpha_min).clamp(0.0, 1.0)
        } else {
            base
        }
    }

    #[inline]
    pub fn effective_bg_alpha(&self, base: f32) -> f32 {
        let base = base.clamp(0.0, 1.0);
        if base > 0.01 {
            base.max(self.bg_alpha_min).clamp(0.0, 1.0)
        } else {
            base
        }
    }

    #[inline]
    pub fn tile_border_color(&self, a: &Appearance, pure_black: bool) -> Color32 {
        if !a.tile_border || pure_black || self.border_alpha_scale <= 0.0 {
            return Color32::TRANSPARENT;
        }
        let raw = (a.border_alpha(false) as f32 * self.border_alpha_scale)
            .round()
            .clamp(self.border_alpha_min as f32, 255.0) as u8;
        if raw == 0 {
            Color32::TRANSPARENT
        } else {
            Color32::from_rgba_unmultiplied(
                self.border_tint.r(),
                self.border_tint.g(),
                self.border_tint.b(),
                raw,
            )
        }
    }

    /// Paint the tile's non-alert border, optional top highlight, and optional
    /// HUD corner ticks. Zero allocations.
    pub fn paint_tile_chrome(
        &self,
        painter: &Painter,
        rect: Rect,
        radius: u8,
        border: Color32,
        op: f32,
        alert_active: bool,
    ) {
        if !alert_active && border.a() > 0 {
            painter.rect_stroke(
                rect,
                radius,
                Stroke::new(self.border_width, border.gamma_multiply(op)),
                StrokeKind::Inside,
            );
        }
        if self.top_highlight > 0 && rect.width() > 24.0 {
            let inset = (radius as f32 * 0.75).max(8.0).min(rect.width() * 0.35);
            let y = rect.top() + 1.0;
            painter.line_segment(
                [pos2(rect.left() + inset, y), pos2(rect.right() - inset, y)],
                Stroke::new(
                    1.0,
                    Color32::from_white_alpha((self.top_highlight as f32 * op) as u8),
                ),
            );
        }
        if self.corner_ticks && !alert_active && rect.width() >= 20.0 && rect.height() >= 20.0 {
            let len = (rect.width().min(rect.height()) * 0.12).clamp(4.0, 9.0);
            let col = Color32::from_rgba_unmultiplied(
                self.corner_tick_color.r(),
                self.corner_tick_color.g(),
                self.corner_tick_color.b(),
                (170.0 * op).round() as u8,
            );
            let st = Stroke::new(1.25, col);
            let (l, r, t, b) = (
                rect.left() + 0.5,
                rect.right() - 0.5,
                rect.top() + 0.5,
                rect.bottom() - 0.5,
            );
            // top-left
            painter.line_segment([pos2(l, t), pos2(l + len, t)], st);
            painter.line_segment([pos2(l, t), pos2(l, t + len)], st);
            // top-right
            painter.line_segment([pos2(r - len, t), pos2(r, t)], st);
            painter.line_segment([pos2(r, t), pos2(r, t + len)], st);
            // bottom-left
            painter.line_segment([pos2(l, b), pos2(l + len, b)], st);
            painter.line_segment([pos2(l, b - len), pos2(l, b)], st);
            // bottom-right
            painter.line_segment([pos2(r - len, b), pos2(r, b)], st);
            painter.line_segment([pos2(r, b - len), pos2(r, b)], st);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn design_tokens_invariants_all_variants() {
        let a = Appearance::default();
        for d in Design::ALL {
            let t = design_tokens(d, false);
            assert_eq!(t.design, d);
            assert!(t.border_width > 0.0);
            assert!(t.pad_x_scale > 0.0 && t.pad_y_scale > 0.0);
            assert!(t.title_h_scale > 0.0 && t.row_h_scale > 0.0);
            assert!(t.ring_thick_scale > 0.0);
            assert!(t.bar_radius_frac >= 0.0 && t.bar_radius_frac <= 0.5);
            assert!(t.spark_fill_alpha >= 0.0 && t.spark_fill_alpha <= 1.0);
            assert!(t.spark_stroke_w > 0.0);
            assert!(t.radius_min <= t.radius_max);
            let eff_r = t.effective_radius(a.radius);
            assert!(eff_r >= t.radius_min && eff_r <= t.radius_max);
            let eff_g = t.effective_gap(a.gap);
            assert!((0.0..=24.0).contains(&eff_g));
            // pure_black mode zeroes surfaces and borders
            let pb = design_tokens(d, true);
            assert_eq!(pb.window_bg, Color32::BLACK);
            assert_eq!(pb.tile_rgb, Color32::BLACK);
            assert_eq!(pb.tile_border_color(&a, true), Color32::TRANSPARENT);
            assert!(!pb.corner_ticks);
            assert_eq!(pb.top_highlight, 0);
        }
    }

    #[test]
    fn design_variants_are_visually_distinct() {
        let a = Appearance::default();
        let classic = design_tokens(Design::Classic, false);
        let minimal = design_tokens(Design::Minimal, false);
        let hud = design_tokens(Design::Hud, false);
        let soft = design_tokens(Design::Soft, false);
        let dense = design_tokens(Design::Dense, false);
        let hc = design_tokens(Design::HighContrast, false);

        assert_eq!(minimal.tile_border_color(&a, false), Color32::TRANSPARENT);
        assert!(minimal.title_rule);

        assert_eq!(hud.effective_radius(a.radius), 0.0);
        assert!(hud.corner_ticks);
        assert!(!hud.ring_round_caps);
        assert_eq!(hud.bar_radius_frac, 0.0);

        assert!(soft.effective_radius(a.radius) > classic.effective_radius(a.radius));
        assert!(soft.pad_x_scale > classic.pad_x_scale);
        assert!(soft.top_highlight > 0);

        assert!(dense.pad_x_scale < classic.pad_x_scale);
        assert!(dense.effective_gap(a.gap) < classic.effective_gap(a.gap));
        assert!(dense.row_dividers);

        assert!(hc.border_width > classic.border_width);
        assert!(hc.tile_border_color(&a, false).a() > classic.tile_border_color(&a, false).a());
        assert!(hc.effective_tile_alpha(0.3) >= 0.9);
        assert_eq!(hc.effective_tile_alpha(0.0), 0.0);
    }
}
