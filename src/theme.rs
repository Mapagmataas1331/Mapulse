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
    apply_visuals_for(ctx, &design_tokens(Design::Classic, false));
}

/// Apply egui visuals tinted to the active design (menus, popups, Settings).
pub fn apply_visuals_for(ctx: &egui::Context, d: &DesignTokens) {
    let mut v = egui::Visuals::dark();
    let bg = lerp(d.window_bg, d.tile_rgb, 0.35);
    v.window_fill = Color32::from_rgba_unmultiplied(bg.r(), bg.g(), bg.b(), 245);
    v.panel_fill = Color32::TRANSPARENT;
    v.window_corner_radius = egui::CornerRadius::same(d.effective_radius(10.0).round() as u8);
    let b_alpha = if d.design == Design::HighContrast {
        180
    } else {
        90
    };
    v.window_stroke = egui::Stroke::new(
        d.border_width.min(2.0),
        Color32::from_rgba_unmultiplied(
            d.border_tint.r(),
            d.border_tint.g(),
            d.border_tint.b(),
            b_alpha,
        ),
    );
    v.selection.bg_fill = Color32::from_rgb(
        (d.accent.r() as u16 * 45 / 100) as u8,
        (d.accent.g() as u16 * 45 / 100) as u8,
        (d.accent.b() as u16 * 45 / 100) as u8,
    );
    v.selection.stroke = egui::Stroke::new(1.0, d.accent);
    v.hyperlink_color = d.accent;
    v.widgets.active.bg_stroke = egui::Stroke::new(1.0, d.accent);
    v.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, d.accent.gamma_multiply(0.75));
    v.override_text_color = None;
    // One bitmap per glyph instead of four subpixel variants: values move
    // around every frame while they glide, and each variant costs atlas
    // memory (kept twice: egui's copy and the renderer's) plus an upload.
    // Whole-pixel glyphs also look crisper on this kind of display.
    v.text_options.subpixel_binning = false;
    ctx.set_visuals(v);
}

/// Structural card chrome painted around each tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardChrome {
    /// Subtle or crisp rounded/square outer border (Classic, Dense).
    Bordered,
    /// Borderless gallery card with subtle top/bottom hairline dividers (Minimal).
    BorderlessDivider,
    /// Sharp tactical frame with painted L-shaped corner bracket reticles (HUD).
    CornerBrackets,
    /// Elevated rounded widget with luminous top-edge highlight (Soft).
    ElevatedSoft,
    /// Bold 2px high-visibility crisp outline (High Contrast).
    BoldOutline,
}

/// Header and hero-value placement strategy inside tiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderStyle {
    /// Standard uppercase title top-left with balanced ring-left + rows-right body (Classic).
    Standard,
    /// Editorial value-first placement: understated label, big hero readout top-left (Minimal).
    ValueFirst,
    /// Monospace bracketed [TITLE] header with phosphor pip and dashed scan rule (HUD).
    BracketedMono,
    /// Tile name inside an accent-tinted pill badge with centered plush hero (Soft).
    PillBadge,
    /// Compact cockpit: tile label + primary hero readout inline on the same top row (Dense).
    InlineWithHero,
    /// Bold high-contrast accent bar + heavy underline rule (High Contrast).
    BoldBar,
}

/// Progress bar & gauge stroke geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarStyle {
    /// Classic continuous smooth bar.
    Smooth,
    /// Ultra-thin 2px hairline bar with a bright circular end dot (Minimal).
    Hairline,
    /// Discrete segmented LED-block bar (HUD).
    Segmented,
    /// Thick plush capsule pill bar (Soft).
    ThickPill,
    /// Outlined high-visibility bar with crisp track border and bright fill (High Contrast).
    Outlined,
}

/// Sparkline & time-series graph rendering mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphStyle {
    /// Classic smooth line with vertical gradient area fill.
    Area,
    /// Clean un-filled thin sparkline (Minimal).
    CrispLine,
    /// Stepped telemetry trace over subtle horizontal and vertical gridlines (HUD).
    SteppedGrid,
    /// Thick luminous stroke with rich soft area glow (Soft).
    ThickGlow,
    /// High-visibility thick line with crisp baseline and bright end marker (High Contrast).
    HighVis,
}

/// Zero-allocation style tokens derived from a Design variation.
/// Passed by value across painting hot paths.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DesignTokens {
    pub design: Design,
    /// Base RGB for the window background clear color.
    pub window_bg: Color32,
    /// Base RGB for tile surfaces.
    pub tile_rgb: Color32,
    /// Primary design accent color (headers, brackets, pills, highlights).
    pub accent: Color32,
    /// Secondary design accent color (subtitles, secondary traces).
    pub accent_alt: Color32,
    /// Per-design metric & status palette (temperatures, loads, fans, net, disk).
    pub cold: Color32,
    pub cool: Color32,
    pub good: Color32,
    pub warm: Color32,
    pub hot: Color32,
    pub crit: Color32,
    pub down: Color32,
    pub up: Color32,
    pub write: Color32,
    /// Structural chrome, header, bar, and graph modes.
    pub card_chrome: CardChrome,
    pub header_style: HeaderStyle,
    pub bar_style: BarStyle,
    pub graph_style: GraphStyle,
    /// Minimum tile alpha applied when tile_opacity > 0.01 (0.0 = no floor).
    pub tile_alpha_min: f32,
    /// Minimum window background alpha applied when bg_opacity > 0.01.
    pub bg_alpha_min: f32,
    /// Tile border stroke width in logical pixels.
    pub border_width: f32,
    /// Multiplier on Appearance::border_alpha; 0.0 suppresses outer borders.
    pub border_alpha_scale: f32,
    /// Minimum border alpha when borders are enabled and not pure-black.
    pub border_alpha_min: u8,
    /// Base RGB tint of tile borders.
    pub border_tint: Color32,
    /// Draw 4 L-shaped technical corner ticks on tiles (HUD).
    pub corner_ticks: bool,
    /// Color of technical corner ticks.
    pub corner_tick_color: Color32,
    /// Subtle luminous top highlight inside rounded cards (Soft), 0 = off.
    pub top_highlight: u8,
    /// Draw a horizontal rule below the tile title band.
    pub title_rule: bool,
    /// Alpha of the title rule.
    pub title_rule_alpha: u8,
    /// Draw a small accent bar before the tile title.
    pub title_pip: bool,
    /// Draw subtle hairline dividers between label/value rows (Dense, HighContrast).
    pub row_dividers: bool,
    /// Alpha of row dividers.
    pub row_divider_alpha: u8,
    /// Multiplier on user radius, clamped to [radius_min, radius_max].
    pub radius_scale: f32,
    pub radius_min: f32,
    pub radius_max: f32,
    /// Multiplier on user gap.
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
    /// Use the crisp tabular num_font for tile titles (HUD).
    pub title_mono: bool,
    /// Use monospace/tabular font for row labels as well (HUD).
    pub value_mono: bool,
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
    /// Optional corner radius override for strip frame (None = dock default).
    pub strip_radius_override: Option<f32>,
}

/// Resolve the active Design into zero-allocation painting tokens.
/// When pure_black (OLED) is enabled, backgrounds stay pure black and
/// borders/highlights remain suppressed so OLED burn-in safeguards stay intact.
pub fn design_tokens(design: Design, pure_black: bool) -> DesignTokens {
    let mut t = match design {
        Design::Classic => DesignTokens {
            design,
            window_bg: Color32::from_rgb(8, 8, 10),
            tile_rgb: Color32::from_rgb(22, 22, 28),
            accent: ACCENT,
            accent_alt: COOL,
            cold: COLD,
            cool: COOL,
            good: GOOD,
            warm: WARM,
            hot: HOT,
            crit: CRIT,
            down: DOWN,
            up: UP,
            write: WRITE,
            card_chrome: CardChrome::Bordered,
            header_style: HeaderStyle::Standard,
            bar_style: BarStyle::Smooth,
            graph_style: GraphStyle::Area,
            tile_alpha_min: 0.0,
            bg_alpha_min: 0.0,
            border_width: 1.0,
            border_alpha_scale: 1.0,
            border_alpha_min: 0,
            border_tint: Color32::WHITE,
            corner_ticks: false,
            corner_tick_color: ACCENT,
            top_highlight: 0,
            title_rule: false,
            title_rule_alpha: 0,
            title_pip: false,
            row_dividers: false,
            row_divider_alpha: 0,
            radius_scale: 1.0,
            radius_min: 0.0,
            radius_max: 24.0,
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
            value_mono: false,
            track: TRACK,
            ring_thick_scale: 1.0,
            ring_round_caps: true,
            bar_radius_frac: 0.5,
            spark_fill_alpha: 0.25,
            spark_stroke_w: 1.5,
            strip_pill_fill_alpha: 0,
            strip_square_dots: false,
            strip_pad_scale: 1.0,
            strip_radius_override: None,
        },
        Design::Minimal => DesignTokens {
            design,
            window_bg: Color32::from_rgb(17, 18, 20), // #111214 warm-charcoal matte
            tile_rgb: Color32::from_rgb(22, 23, 26),  // #16171A subtle gallery shift
            accent: Color32::from_rgb(216, 222, 233), // #D8DEE9 cool silver-ice
            accent_alt: Color32::from_rgb(162, 170, 184),
            cold: Color32::from_rgb(176, 196, 212),
            cool: Color32::from_rgb(196, 204, 216),
            good: Color32::from_rgb(226, 230, 236),
            warm: Color32::from_rgb(226, 196, 156),
            hot: Color32::from_rgb(224, 148, 122),
            crit: Color32::from_rgb(228, 108, 116),
            down: Color32::from_rgb(188, 200, 218),
            up: Color32::from_rgb(216, 198, 208),
            write: Color32::from_rgb(218, 192, 164),
            card_chrome: CardChrome::BorderlessDivider,
            header_style: HeaderStyle::ValueFirst,
            bar_style: BarStyle::Hairline,
            graph_style: GraphStyle::CrispLine,
            tile_alpha_min: 0.0,
            bg_alpha_min: 0.0,
            border_width: 1.0,
            border_alpha_scale: 0.0, // borderless
            border_alpha_min: 0,
            border_tint: Color32::from_rgb(216, 222, 233),
            corner_ticks: false,
            corner_tick_color: Color32::from_rgb(216, 222, 233),
            top_highlight: 0,
            title_rule: true,
            title_rule_alpha: 24,
            title_pip: false,
            row_dividers: false,
            row_divider_alpha: 0,
            radius_scale: 0.25,
            radius_min: 0.0,
            radius_max: 4.0,
            gap_scale: 1.15,
            pad_x_scale: 1.08,
            pad_y_scale: 1.05,
            title_h_scale: 0.88,
            row_h_scale: 0.98,
            text: Color32::from_rgb(236, 239, 244),
            dim: Color32::from_rgb(139, 146, 158),
            faint: Color32::from_rgb(80, 86, 98),
            title_color: Color32::from_rgb(154, 162, 176),
            num_scale: 1.06,
            title_mono: false,
            value_mono: false,
            track: Color32::from_rgba_premultiplied(44, 48, 56, 72),
            ring_thick_scale: 0.55,
            ring_round_caps: true,
            bar_radius_frac: 0.5,
            spark_fill_alpha: 0.0,
            spark_stroke_w: 1.3,
            strip_pill_fill_alpha: 0,
            strip_square_dots: false,
            strip_pad_scale: 0.96,
            strip_radius_override: Some(2.0),
        },
        Design::Hud => DesignTokens {
            design,
            window_bg: Color32::from_rgb(6, 13, 11), // #060D0B obsidian-emerald
            tile_rgb: Color32::from_rgb(10, 23, 20), // #0A1714 telemetry panel
            accent: Color32::from_rgb(44, 245, 155), // #2CF59B phosphor mint-green
            accent_alt: Color32::from_rgb(0, 238, 196),
            cold: Color32::from_rgb(0, 230, 180),
            cool: Color32::from_rgb(34, 255, 136),
            good: Color32::from_rgb(82, 255, 120),
            warm: Color32::from_rgb(204, 255, 48),
            hot: Color32::from_rgb(255, 176, 32),
            crit: Color32::from_rgb(255, 72, 92),
            down: Color32::from_rgb(0, 240, 200),
            up: Color32::from_rgb(132, 255, 76),
            write: Color32::from_rgb(210, 255, 64), // #38D9F5 tactical cyan
            card_chrome: CardChrome::CornerBrackets,
            header_style: HeaderStyle::BracketedMono,
            bar_style: BarStyle::Segmented,
            graph_style: GraphStyle::SteppedGrid,
            tile_alpha_min: 0.0,
            bg_alpha_min: 0.0,
            border_width: 1.0,
            border_alpha_scale: 1.6,
            border_alpha_min: 40,
            border_tint: Color32::from_rgb(44, 245, 155),
            corner_ticks: true,
            corner_tick_color: Color32::from_rgb(44, 245, 155),
            top_highlight: 0,
            title_rule: true,
            title_rule_alpha: 56,
            title_pip: true,
            row_dividers: false,
            row_divider_alpha: 0,
            radius_scale: 0.0,
            radius_min: 0.0,
            radius_max: 0.0,
            gap_scale: 0.92,
            pad_x_scale: 0.94,
            pad_y_scale: 0.90,
            title_h_scale: 0.96,
            row_h_scale: 0.94,
            text: Color32::from_rgb(221, 251, 240),
            dim: Color32::from_rgb(104, 168, 147),
            faint: Color32::from_rgb(52, 102, 88),
            title_color: Color32::from_rgb(44, 245, 155),
            num_scale: 1.02,
            title_mono: true,
            value_mono: true,
            track: Color32::from_rgba_premultiplied(16, 48, 38, 115),
            ring_thick_scale: 0.88,
            ring_round_caps: false,
            bar_radius_frac: 0.0,
            spark_fill_alpha: 0.14,
            spark_stroke_w: 1.5,
            strip_pill_fill_alpha: 18,
            strip_square_dots: true,
            strip_pad_scale: 0.92,
            strip_radius_override: Some(0.0),
        },
        Design::Soft => DesignTokens {
            design,
            window_bg: Color32::from_rgb(19, 21, 36), // #131524 midnight indigo
            tile_rgb: Color32::from_rgb(30, 34, 56),  // #1E2238 warm-indigo card
            accent: Color32::from_rgb(139, 124, 255), // #8B7CFF vibrant violet
            accent_alt: Color32::from_rgb(251, 138, 188),
            cold: Color32::from_rgb(147, 168, 255),
            cool: Color32::from_rgb(186, 148, 255),
            good: Color32::from_rgb(198, 138, 255),
            warm: Color32::from_rgb(251, 164, 204),
            hot: Color32::from_rgb(251, 132, 164),
            crit: Color32::from_rgb(255, 96, 144),
            down: Color32::from_rgb(156, 164, 255),
            up: Color32::from_rgb(251, 138, 188),
            write: Color32::from_rgb(253, 168, 146), // #FF7EB6 coral-pink
            card_chrome: CardChrome::ElevatedSoft,
            header_style: HeaderStyle::PillBadge,
            bar_style: BarStyle::ThickPill,
            graph_style: GraphStyle::ThickGlow,
            tile_alpha_min: 0.0,
            bg_alpha_min: 0.0,
            border_width: 1.0,
            border_alpha_scale: 1.25,
            border_alpha_min: 30,
            border_tint: Color32::from_rgb(156, 146, 255),
            corner_ticks: false,
            corner_tick_color: Color32::from_rgb(139, 124, 255),
            top_highlight: 44,
            title_rule: false,
            title_rule_alpha: 0,
            title_pip: false,
            row_dividers: false,
            row_divider_alpha: 0,
            radius_scale: 1.6,
            radius_min: 14.0,
            radius_max: 24.0,
            gap_scale: 1.22,
            pad_x_scale: 1.18,
            pad_y_scale: 1.15,
            title_h_scale: 1.22,
            row_h_scale: 1.08,
            text: Color32::from_rgb(244, 243, 255),
            dim: Color32::from_rgb(165, 168, 204),
            faint: Color32::from_rgb(99, 104, 142),
            title_color: Color32::from_rgb(212, 206, 255),
            num_scale: 1.08,
            title_mono: false,
            value_mono: false,
            track: Color32::from_rgba_premultiplied(46, 52, 84, 118),
            ring_thick_scale: 1.22,
            ring_round_caps: true,
            bar_radius_frac: 0.5,
            spark_fill_alpha: 0.34,
            spark_stroke_w: 2.3,
            strip_pill_fill_alpha: 24,
            strip_square_dots: false,
            strip_pad_scale: 1.14,
            strip_radius_override: Some(16.0),
        },
        Design::Dense => DesignTokens {
            design,
            window_bg: Color32::from_rgb(14, 17, 22), // #0E1116 cool gunmetal
            tile_rgb: Color32::from_rgb(22, 27, 34),  // #161B22 engineering card
            accent: Color32::from_rgb(245, 166, 35),  // #F5A623 amber-gold
            accent_alt: Color32::from_rgb(96, 196, 244),
            cold: Color32::from_rgb(96, 196, 244),
            cool: Color32::from_rgb(245, 192, 82),
            good: Color32::from_rgb(251, 168, 42),
            warm: Color32::from_rgb(255, 136, 36),
            hot: Color32::from_rgb(255, 96, 36),
            crit: Color32::from_rgb(255, 64, 72),
            down: Color32::from_rgb(96, 196, 244),
            up: Color32::from_rgb(251, 182, 46),
            write: Color32::from_rgb(255, 128, 48), // #58A6FF sky
            card_chrome: CardChrome::Bordered,
            header_style: HeaderStyle::InlineWithHero,
            bar_style: BarStyle::Smooth,
            graph_style: GraphStyle::Area,
            tile_alpha_min: 0.0,
            bg_alpha_min: 0.0,
            border_width: 1.0,
            border_alpha_scale: 2.4,
            border_alpha_min: 145,
            border_tint: Color32::from_rgb(43, 51, 64), // #2B3340 steel border
            corner_ticks: false,
            corner_tick_color: Color32::from_rgb(245, 166, 35),
            top_highlight: 0,
            title_rule: true,
            title_rule_alpha: 42,
            title_pip: true,
            row_dividers: true,
            row_divider_alpha: 26,
            radius_scale: 0.3,
            radius_min: 3.0,
            radius_max: 4.0,
            gap_scale: 0.65,
            pad_x_scale: 0.72,
            pad_y_scale: 0.68,
            title_h_scale: 0.86,
            row_h_scale: 0.80,
            text: Color32::from_rgb(230, 237, 243),
            dim: Color32::from_rgb(139, 148, 158),
            faint: Color32::from_rgb(78, 88, 102),
            title_color: Color32::from_rgb(245, 166, 35),
            num_scale: 0.96,
            title_mono: false,
            value_mono: false,
            track: Color32::from_rgba_premultiplied(36, 44, 56, 130),
            ring_thick_scale: 0.85,
            ring_round_caps: false,
            bar_radius_frac: 0.15,
            spark_fill_alpha: 0.18,
            spark_stroke_w: 1.35,
            strip_pill_fill_alpha: 10,
            strip_square_dots: true,
            strip_pad_scale: 0.76,
            strip_radius_override: Some(3.0),
        },
        Design::HighContrast => DesignTokens {
            design,
            window_bg: Color32::BLACK, // #000000 pure black canvas
            tile_rgb: Color32::from_rgb(10, 10, 10), // #0A0A0A solid card
            accent: Color32::from_rgb(255, 224, 66), // #FFE042 vivid yellow-gold
            accent_alt: Color32::from_rgb(0, 245, 255),
            cold: Color32::from_rgb(0, 245, 255),
            cool: Color32::from_rgb(255, 224, 66),
            good: Color32::from_rgb(255, 232, 72),
            warm: Color32::from_rgb(255, 168, 0),
            hot: Color32::from_rgb(255, 96, 0),
            crit: Color32::from_rgb(255, 42, 85),
            down: Color32::from_rgb(0, 245, 255),
            up: Color32::from_rgb(255, 224, 66),
            write: Color32::from_rgb(255, 168, 0), // #FFFFFF crisp white
            card_chrome: CardChrome::BoldOutline,
            header_style: HeaderStyle::BoldBar,
            bar_style: BarStyle::Outlined,
            graph_style: GraphStyle::HighVis,
            tile_alpha_min: 0.94,
            bg_alpha_min: 0.96,
            border_width: 2.0,
            border_alpha_scale: 4.5,
            border_alpha_min: 220,
            border_tint: Color32::WHITE,
            corner_ticks: false,
            corner_tick_color: Color32::from_rgb(255, 224, 66),
            top_highlight: 0,
            title_rule: true,
            title_rule_alpha: 210,
            title_pip: true,
            row_dividers: true,
            row_divider_alpha: 68,
            radius_scale: 0.55,
            radius_min: 2.0,
            radius_max: 6.0,
            gap_scale: 1.0,
            pad_x_scale: 1.02,
            pad_y_scale: 1.0,
            title_h_scale: 1.06,
            row_h_scale: 1.04,
            text: Color32::WHITE,
            dim: Color32::from_rgb(214, 214, 214),
            faint: Color32::from_rgb(160, 160, 160),
            title_color: Color32::from_rgb(255, 224, 66),
            num_scale: 1.12,
            title_mono: false,
            value_mono: false,
            track: Color32::from_rgba_premultiplied(32, 32, 32, 235),
            ring_thick_scale: 1.24,
            ring_round_caps: false,
            bar_radius_frac: 0.0,
            spark_fill_alpha: 0.14,
            spark_stroke_w: 2.5,
            strip_pill_fill_alpha: 32,
            strip_square_dots: true,
            strip_pad_scale: 1.02,
            strip_radius_override: Some(3.0),
        },
    };
    if pure_black {
        t.window_bg = Color32::BLACK;
        t.tile_rgb = Color32::BLACK;
        t.border_alpha_scale = 0.0;
        t.border_alpha_min = 0;
        t.corner_ticks = false;
        t.top_highlight = 0;
    }
    t
}

impl DesignTokens {
    pub fn temp_color(&self, t: &Thresholds, c: f32) -> Color32 {
        gradient(
            &[
                (t.temp_cool - 15.0, self.cold),
                (t.temp_cool, self.good),
                (t.temp_warm, self.warm),
                (t.temp_hot, self.hot),
                (t.temp_hot + 8.0, self.crit),
            ],
            c,
        )
    }

    pub fn load_color(&self, t: &Thresholds, pct: f32) -> Color32 {
        gradient(
            &[
                (0.0, self.cool),
                (t.load_warn * 0.6, self.good),
                (t.load_warn, self.warm),
                (t.load_crit, self.crit),
            ],
            pct,
        )
    }

    pub fn pump_color(&self, rpm: f32) -> Color32 {
        if rpm < 1.0 {
            self.crit
        } else if rpm < 600.0 {
            self.warm
        } else {
            self.cool
        }
    }

    pub fn fan_color(&self, rpm: f32, max: f32) -> Color32 {
        if rpm < 1.0 {
            return self.dim;
        }
        let frac = rpm / max.max(1800.0);
        gradient(
            &[
                (0.0, self.cool),
                (0.45, self.good),
                (0.75, self.warm),
                (1.0, self.hot),
            ],
            frac,
        )
    }

    pub fn sensor_color(&self, cfg: &Config, s: &Sensor) -> Color32 {
        match s.kind {
            Kind::Temperature => self.temp_color(&cfg.thresholds, s.value),
            Kind::Load => self.load_color(&cfg.thresholds, s.value),
            Kind::Control => {
                if s.value < 0.5 {
                    self.dim
                } else {
                    self.load_color(&cfg.thresholds, s.value)
                }
            }
            Kind::Fan => self.fan_color(s.value, s.max),
            Kind::Power => self.accent,
            Kind::Clock => self.cool,
            Kind::Throughput => self.down,
            Kind::Other if s.unit == SERVICE_UNIT => {
                if s.value > 0.5 {
                    self.good
                } else {
                    self.crit
                }
            }
            _ => self.text,
        }
    }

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

    /// Paint the tile's non-alert chrome: outer border, borderless dividers,
    /// soft top highlight, or HUD corner bracket reticles. Zero allocations.
    pub fn paint_tile_chrome(
        &self,
        painter: &Painter,
        rect: Rect,
        radius: u8,
        border: Color32,
        op: f32,
        alert_active: bool,
    ) {
        match self.card_chrome {
            CardChrome::Bordered => {
                if !alert_active && border.a() > 0 {
                    painter.rect_stroke(
                        rect,
                        radius,
                        Stroke::new(self.border_width, border.gamma_multiply(op)),
                        StrokeKind::Inside,
                    );
                }
            }
            CardChrome::BorderlessDivider => {
                // No outer box border; subtle top & bottom editorial hairline dividers.
                if !alert_active && rect.width() > 20.0 && op > 0.05 {
                    let inset = (rect.width() * 0.04).clamp(4.0, 12.0);
                    let top_col = Color32::from_rgba_unmultiplied(
                        self.accent.r(),
                        self.accent.g(),
                        self.accent.b(),
                        (34.0 * op).round() as u8,
                    );
                    let bot_col = Color32::from_rgba_unmultiplied(
                        self.accent.r(),
                        self.accent.g(),
                        self.accent.b(),
                        (16.0 * op).round() as u8,
                    );
                    painter.line_segment(
                        [
                            pos2(rect.left() + inset, rect.top() + 0.5),
                            pos2(rect.right() - inset, rect.top() + 0.5),
                        ],
                        Stroke::new(1.0, top_col),
                    );
                    painter.line_segment(
                        [
                            pos2(rect.left() + inset, rect.bottom() - 0.5),
                            pos2(rect.right() - inset, rect.bottom() - 0.5),
                        ],
                        Stroke::new(1.0, bot_col),
                    );
                }
            }
            CardChrome::CornerBrackets => {
                if !alert_active && border.a() > 0 {
                    painter.rect_stroke(
                        rect,
                        0,
                        Stroke::new(1.0, border.gamma_multiply(op * 0.55)),
                        StrokeKind::Inside,
                    );
                }
                if self.corner_ticks
                    && !alert_active
                    && rect.width() >= 18.0
                    && rect.height() >= 18.0
                {
                    let len = (rect.width().min(rect.height()) * 0.16).clamp(6.0, 13.0);
                    let col = Color32::from_rgba_unmultiplied(
                        self.corner_tick_color.r(),
                        self.corner_tick_color.g(),
                        self.corner_tick_color.b(),
                        (230.0 * op).round() as u8,
                    );
                    let st = Stroke::new(1.75, col);
                    let (l, r, t, b) = (
                        rect.left() + 0.75,
                        rect.right() - 0.75,
                        rect.top() + 0.75,
                        rect.bottom() - 0.75,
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
            CardChrome::ElevatedSoft => {
                if !alert_active && border.a() > 0 {
                    painter.rect_stroke(
                        rect,
                        radius,
                        Stroke::new(self.border_width, border.gamma_multiply(op)),
                        StrokeKind::Inside,
                    );
                }
                if self.top_highlight > 0 && rect.width() > 24.0 {
                    let inset = (radius as f32 * 0.75).max(10.0).min(rect.width() * 0.35);
                    let y = rect.top() + 1.0;
                    painter.line_segment(
                        [pos2(rect.left() + inset, y), pos2(rect.right() - inset, y)],
                        Stroke::new(
                            1.5,
                            Color32::from_rgba_unmultiplied(
                                215,
                                210,
                                255,
                                (self.top_highlight as f32 * op).round() as u8,
                            ),
                        ),
                    );
                }
            }
            CardChrome::BoldOutline => {
                if !alert_active && border.a() > 0 {
                    painter.rect_stroke(
                        rect,
                        radius,
                        Stroke::new(self.border_width, border.gamma_multiply(op)),
                        StrokeKind::Inside,
                    );
                }
            }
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

        // Distinct palettes and header styles across all 6 designs
        let all = [classic, minimal, hud, soft, dense, hc];
        for i in 0..all.len() {
            for j in (i + 1)..all.len() {
                assert_ne!(
                    all[i].accent, all[j].accent,
                    "designs {:?} and {:?} must have distinct accent colors",
                    all[i].design, all[j].design
                );
                assert_ne!(
                    all[i].window_bg, all[j].window_bg,
                    "designs {:?} and {:?} must have distinct window_bg colors",
                    all[i].design, all[j].design
                );
                assert_ne!(
                    all[i].header_style, all[j].header_style,
                    "designs {:?} and {:?} must have distinct header styles",
                    all[i].design, all[j].design
                );
            }
        }

        // Minimal: borderless gallery, value-first, hairline bars, crisp line graph
        assert_eq!(minimal.tile_border_color(&a, false), Color32::TRANSPARENT);
        assert_eq!(minimal.card_chrome, CardChrome::BorderlessDivider);
        assert_eq!(minimal.header_style, HeaderStyle::ValueFirst);
        assert_eq!(minimal.bar_style, BarStyle::Hairline);
        assert_eq!(minimal.graph_style, GraphStyle::CrispLine);

        // HUD: 0px corners, corner brackets, bracketed mono, segmented bars, stepped grid
        assert_eq!(hud.effective_radius(a.radius), 0.0);
        assert!(hud.corner_ticks);
        assert!(hud.title_mono && hud.value_mono);
        assert_eq!(hud.card_chrome, CardChrome::CornerBrackets);
        assert_eq!(hud.bar_style, BarStyle::Segmented);
        assert_eq!(hud.graph_style, GraphStyle::SteppedGrid);

        // Soft: elevated indigo, generous rounding, pill badge, thick pill bars, thick glow
        assert!(soft.effective_radius(a.radius) >= 14.0);
        assert!(soft.top_highlight > 0);
        assert_eq!(soft.card_chrome, CardChrome::ElevatedSoft);
        assert_eq!(soft.header_style, HeaderStyle::PillBadge);
        assert_eq!(soft.bar_style, BarStyle::ThickPill);
        assert_eq!(soft.graph_style, GraphStyle::ThickGlow);

        // Dense: compact gunmetal cockpit, inline hero, row dividers
        assert!(dense.pad_x_scale < classic.pad_x_scale);
        assert!(dense.effective_gap(a.gap) < classic.effective_gap(a.gap));
        assert!(dense.row_dividers);
        assert_eq!(dense.header_style, HeaderStyle::InlineWithHero);

        // HighContrast: pure black canvas, 2px crisp border, bold bar, outlined bars, high-vis graph
        assert_eq!(hc.window_bg, Color32::BLACK);
        assert!(hc.border_width >= 2.0);
        assert!(hc.tile_border_color(&a, false).a() > classic.tile_border_color(&a, false).a());
        assert!(hc.effective_tile_alpha(0.3) >= 0.9);
        assert_eq!(hc.effective_tile_alpha(0.0), 0.0);
        assert_eq!(hc.card_chrome, CardChrome::BoldOutline);
        assert_eq!(hc.bar_style, BarStyle::Outlined);
        assert_eq!(hc.graph_style, GraphStyle::HighVis);

        // Every design has a distinct metric palette (even when cards are transparent)
        let th = Thresholds::default();
        let all = [classic, minimal, hud, soft, dense, hc];
        for i in 0..all.len() {
            for j in (i + 1)..all.len() {
                assert_ne!(
                    (all[i].cool, all[i].good, all[i].accent, all[i].down),
                    (all[j].cool, all[j].good, all[j].accent, all[j].down),
                    "designs {:?} and {:?} share metric palette",
                    all[i].design,
                    all[j].design
                );
                assert_ne!(
                    (all[i].temp_color(&th, 45.0), all[i].load_color(&th, 25.0),),
                    (all[j].temp_color(&th, 45.0), all[j].load_color(&th, 25.0),),
                    "designs {:?} and {:?} share temp/load colors",
                    all[i].design,
                    all[j].design
                );
            }
        }
    }
}
