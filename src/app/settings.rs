//! The Settings window (sidebar + pages), the look picker shown on first run,
//! and the small styled widgets they use.

mod extensions;
mod ups;
pub use ups::UpsUi;

use super::MapulseApp;
#[cfg(windows)]
use crate::config::LhmMode;
use crate::config::{
    Config, Design, FanIcon, FanRole, Level, Preset, STRIP_HEIGHT_MAX, STRIP_HEIGHT_MIN, StripDock,
    StripMetric,
};
use crate::fans;
use crate::layout::{self, TileKind};
use crate::looks::{self, LookCfg};
#[cfg(windows)]
use crate::sensors::lhm;
use crate::sensors::{Kind, SourceState};
use crate::theme::{self, *};
use crate::userpresets::{self, UserPreset};
use crate::widgets;
use egui::{
    Align, Align2, Color32, CursorIcon, Layout, Painter, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, pos2, vec2,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Page {
    #[default]
    Presets,
    Appearance,
    Layout,
    Sensors,
    Fans,
    Ups,
    Alerts,
    Burnin,
    Extensions,
    Behavior,
    About,
}

impl Page {
    pub const ALL: [Page; 11] = [
        Page::Presets,
        Page::Appearance,
        Page::Layout,
        Page::Sensors,
        Page::Fans,
        Page::Ups,
        Page::Alerts,
        Page::Burnin,
        Page::Extensions,
        Page::Behavior,
        Page::About,
    ];
    fn label(self) -> &'static str {
        match self {
            Page::Presets => "Presets",
            Page::Appearance => "Appearance",
            Page::Layout => "Layout",
            Page::Sensors => "Sensors",
            Page::Fans => "Fans & pumps",
            Page::Ups => "UPS",
            Page::Alerts => "Alerts",
            Page::Burnin => "Burn-in",
            Page::Extensions => "Extensions",
            Page::Behavior => "Behavior",
            Page::About => "About",
        }
    }
    fn subtitle(self) -> &'static str {
        match self {
            Page::Presets => "Ready-made setups and your own saved presets.",
            Page::Appearance => "Design, window, tiles, size and status colours.",
            Page::Layout => "Grid, saved layouts and sharing.",
            Page::Sensors => "Where readings come from, and every sensor found.",
            Page::Fans => "Names, roles and icons for fans and pumps.",
            Page::Ups => "Your UPS: readings, estimates, logging and before / after comparisons.",
            Page::Alerts => "Tile highlighting and native desktop notifications.",
            Page::Burnin => "Protect OLED screens from burn-in.",
            Page::Extensions => "Add tiles for other apps, such as a VPN client.",
            Page::Behavior => {
                "Updates, graph history, logging, local web dashboard, tray, startup and hotkey."
            }
            Page::About => "Version, the author, updates, config file and reset.",
        }
    }
    /// words the sidebar search matches
    fn keywords(self) -> &'static str {
        match self {
            Page::Presets => {
                "look preset style theme widget gamer overlay oled dashboard cooling custom undo save my own share code file import export auto automatic switch rule process fullscreen battery ups strip"
            }
            Page::Appearance => {
                "design style variation classic minimal flat hud terminal soft pill dense compact high contrast transparent opacity background borderless border frame on top desktop pin click-through taskbar strip bar top-bar compact dock titles radius gap scale zoom grid colour color fahrenheit celsius threshold warm hot cool load"
            }
            Page::Layout => {
                "grid columns rows tiles edit reset saved layout copy paste clipboard share export import"
            }
            Page::Sensors => {
                "hwinfo nvml nvidia gpu counters driver pawnio service setup repair sources all sensors min max filter temperature name rename virtual formula expression derived calculated smooth delta ema avg sum"
            }
            Page::Fans => "fan pump radiator rpm role icon rename hide cpu fan aio",
            Page::Ups => {
                "ups battery mains power outage megatec nut load watts va runtime beeper self-test log csv marker compare before after change"
            }
            Page::Alerts => {
                "alert highlight glow pulse calm unstable rise rpm pump disk memory ram threshold notify notification toast sound cooldown"
            }
            Page::Burnin => "oled burn pixel shift dim idle labels black screen saver",
            Page::Extensions => {
                "extension extensions add-on plugin install update vpn openvpn connect disconnect"
            }
            Page::Behavior => {
                "refresh update animation fps smooth graph history window 1m 5m 15m 1h log logging csv json jsonl average web lan http dashboard browser phone tablet port sse tray close minimize start hidden windows autostart hotkey shortcut taskbar tray-only"
            }
            Page::About => {
                "version update updates check download install config folder reset about keyboard shortcuts keys undo"
            }
        }
    }
    /// MAPULSE_OPEN_SETTINGS=<page> (screenshots)
    pub fn from_env() -> Option<Page> {
        let v = std::env::var("MAPULSE_OPEN_SETTINGS").ok()?.to_lowercase();
        Page::ALL.into_iter().find(|p| {
            p.label().to_lowercase().starts_with(&v) || format!("{p:?}").to_lowercase() == v
        })
    }
}

// ------------------------------------------------------------------ widgets

/// A switch with a label and an optional one-line description below.
fn toggle(ui: &mut Ui, on: &mut bool, label: &str, desc: &str) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let (rect, resp) = ui.allocate_exact_size(vec2(34.0, 18.0), Sense::click());
        let mut clicked = resp.clicked();
        let t = ui.ctx().animate_bool_responsive(resp.id, *on);
        let fade = if ui.is_enabled() { 1.0 } else { 0.4 };
        let p = ui.painter();
        let track = theme::lerp(Color32::from_gray(58), ACCENT, t);
        p.rect_filled(rect, 9.0, track.gamma_multiply(fade));
        let x = egui::lerp(rect.left() + 9.0..=rect.right() - 9.0, t);
        p.circle_filled(
            pos2(x, rect.center().y),
            6.5,
            Color32::WHITE.gamma_multiply(fade),
        );
        ui.add_space(6.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            let l =
                ui.add(egui::Label::new(RichText::new(label).color(TEXT)).sense(Sense::click()));
            clicked |= l.clicked();
            if !desc.is_empty() {
                ui.label(RichText::new(desc).small().color(DIM));
            }
            if l.hovered() && ui.is_enabled() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
        });
        if resp.hovered() && ui.is_enabled() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if clicked && ui.is_enabled() {
            *on = !*on;
            changed = true;
        }
    });
    ui.add_space(2.0);
    changed
}

/// A labelled row: fixed-width label column, control on the right.
fn row(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        let w = 200.0_f32.min(ui.available_width() * 0.45);
        ui.allocate_ui_with_layout(vec2(w, 20.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_width(w);
            ui.add(egui::Label::new(RichText::new(label).color(TEXT)).truncate());
        });
        add(ui);
    });
}

/// Small circular-arrow button; true when clicked.
fn reset_button(ui: &mut Ui, tip: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
    let col = if resp.hovered() { TEXT } else { DIM };
    let c = rect.center();
    let r = 5.5;
    let pts: Vec<Pos2> = (0..=20)
        .map(|i| {
            let a = -2.4 + i as f32 / 20.0 * 4.9;
            c + vec2(a.cos(), a.sin()) * r
        })
        .collect();
    let end = pts[0];
    let p = ui.painter();
    p.add(egui::Shape::line(pts, Stroke::new(1.4, col)));
    // arrow head at the start of the arc
    p.add(egui::Shape::convex_polygon(
        vec![
            end + vec2(-3.2, -0.8),
            end + vec2(1.6, -2.6),
            end + vec2(0.6, 2.4),
        ],
        col,
        Stroke::NONE,
    ));
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.on_hover_text(tip).clicked()
}

/// A button for something that can't be undone: the first click turns it
/// into "Sure? [Yes] [Cancel]" in place; returns true on "Yes".
fn confirm_button(
    ui: &mut Ui,
    pending: &mut Option<String>,
    key: &str,
    label: &str,
    question: &str,
    enabled: bool,
) -> bool {
    let mut yes = false;
    if pending.as_deref() == Some(key) {
        ui.label(RichText::new(question).color(WARM));
        if ui
            .add(egui::Button::new(RichText::new("Yes").color(TEXT)).fill(CRIT.gamma_multiply(0.7)))
            .clicked()
        {
            yes = true;
            *pending = None;
        }
        if ui.button("Cancel").clicked() {
            *pending = None;
        }
    } else if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
        *pending = Some(key.to_owned());
    }
    yes
}

/// A key combination drawn as small keycaps ("Ctrl" "+" "Z"), plain ASCII
/// text in the UI font so it renders everywhere.
fn keycap(ui: &mut Ui, combo: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        for (i, part) in combo.split(" / ").enumerate() {
            if i > 0 {
                ui.label(RichText::new("/").color(DIM));
            }
            for (j, key) in part.split('+').enumerate() {
                if j > 0 {
                    ui.label(RichText::new("+").small().color(DIM));
                }
                egui::Frame::new()
                    .fill(Color32::from_white_alpha(12))
                    .stroke(Stroke::new(1.0, Color32::from_white_alpha(28)))
                    .corner_radius(4)
                    .inner_margin(egui::Margin::symmetric(5, 1))
                    .show(ui, |ui| {
                        ui.label(RichText::new(key.trim()).size(12.0).color(TEXT));
                    });
            }
        }
    });
}

/// Defaults that the reset arrows go back to.
static D: std::sync::LazyLock<Config> = std::sync::LazyLock::new(Config::default);

/// Labelled slider; a reset arrow appears when the value differs from `def`.
fn slider<N: egui::emath::Numeric>(
    ui: &mut Ui,
    label: &str,
    v: &mut N,
    range: std::ops::RangeInclusive<N>,
    def: N,
    step: f64,
    suffix: &str,
) {
    row(ui, label, |ui| {
        let mut s = egui::Slider::new(v, range).suffix(suffix);
        if step > 0.0 {
            s = s.step_by(step);
        }
        let dec = if step >= 1.0 || N::INTEGRAL { 0 } else { 2 };
        s = s.max_decimals(dec);
        ui.add(s);
        if (v.to_f64() - def.to_f64()).abs() > 1e-6 {
            let shown = format!("{:.*}{suffix}", dec, def.to_f64());
            if reset_button(ui, &format!("Reset to default ({})", shown.trim())) {
                *v = def;
            }
        }
    });
}

fn note(ui: &mut Ui, s: &str) {
    ui.label(RichText::new(s).small().color(DIM));
}

/// A clickable card used on About, matching the pair of tools on the sites.
fn site_card(ui: &mut Ui, kicker: &str, title: &str, body: &str) -> bool {
    let resp = egui::Frame::new()
        .fill(Color32::from_white_alpha(8))
        .stroke(Stroke::new(1.0, ACCENT.gamma_multiply(0.35)))
        .corner_radius(10)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(92.0);
            ui.label(
                RichText::new(kicker.to_uppercase())
                    .small()
                    .strong()
                    .color(ACCENT),
            );
            ui.label(RichText::new(title).size(16.0).color(TEXT));
            ui.label(RichText::new(body).small().color(DIM));
        })
        .response
        .interact(Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.clicked()
}

/// A titled card grouping related settings.
fn group(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(Color32::from_white_alpha(6))
        .stroke(Stroke::new(1.0, Color32::from_white_alpha(12)))
        .corner_radius(10)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(title.to_uppercase())
                    .small()
                    .strong()
                    .color(DIM),
            );
            ui.add_space(4.0);
            add(ui);
        });
    ui.add_space(10.0);
}

fn nav_item(ui: &mut Ui, label: &str, selected: bool, width: f32) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 30.0), Sense::click());
    let p = ui.painter();
    if selected {
        p.rect_filled(rect, 7.0, Color32::from_white_alpha(16));
        p.rect_filled(
            Rect::from_min_size(rect.min + vec2(0.0, 7.0), vec2(3.0, 16.0)),
            2.0,
            ACCENT,
        );
    } else if resp.hovered() {
        p.rect_filled(rect, 7.0, Color32::from_white_alpha(8));
    }
    p.text(
        rect.left_center() + vec2(14.0, 0.0),
        Align2::LEFT_CENTER,
        label,
        ui_font(14.0),
        if selected { TEXT } else { DIM },
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.clicked()
}

/// Painted mini preview swatch for a Design variation (pure Painter + ASCII).
fn design_preview(p: &Painter, r: Rect, design: Design) {
    use crate::theme::HeaderStyle;
    let a = crate::config::Appearance {
        design,
        ..crate::config::Appearance::default()
    };
    let d = theme::design_tokens(design, false);
    p.rect_filled(r, 6.0, d.window_bg);

    let gap = (d.effective_gap(a.gap) * 0.7).clamp(2.5, 8.0);
    let inner = r.shrink(6.0);
    let left_w = ((inner.width() - gap) * 0.56).max(20.0);
    let left = Rect::from_min_size(inner.min, vec2(left_w, inner.height()));
    let right = Rect::from_min_max(pos2(left.right() + gap, inner.top()), inner.max);

    let rad = (d.effective_radius(a.radius) * 0.55).clamp(0.0, 12.0);
    let rad_u8 = rad.round() as u8;
    let fill_a = (d.effective_tile_alpha(a.tile_opacity.max(0.72)) * 255.0).round() as u8;
    let tile_fill =
        Color32::from_rgba_unmultiplied(d.tile_rgb.r(), d.tile_rgb.g(), d.tile_rgb.b(), fill_a);
    let border = d.tile_border_color(&a, false);

    let paint_mini_header =
        |pp: &Painter, tile_r: Rect, label: &str, pad_x: f32, pad_y: f32| -> f32 {
            let mut tx = tile_r.left() + pad_x;
            let ty = tile_r.top() + pad_y;
            match d.header_style {
                HeaderStyle::Standard => {
                    pp.text(
                        pos2(tx, ty),
                        Align2::LEFT_TOP,
                        label,
                        ui_font(7.5),
                        d.title_color,
                    );
                    ty + 10.0 * d.title_h_scale
                }
                HeaderStyle::ValueFirst => {
                    pp.text(pos2(tx, ty), Align2::LEFT_TOP, label, ui_font(6.8), d.dim);
                    let bot = ty + 8.5;
                    pp.line_segment(
                        [
                            pos2(tile_r.left() + pad_x, bot - 1.0),
                            pos2(tile_r.right() - pad_x, bot - 1.0),
                        ],
                        Stroke::new(1.0, d.accent.gamma_multiply(0.18)),
                    );
                    bot
                }
                HeaderStyle::BracketedMono => {
                    pp.rect_filled(
                        Rect::from_min_size(pos2(tx, ty + 1.0), vec2(2.0, 6.0)),
                        0,
                        d.accent,
                    );
                    tx += 4.0;
                    pp.text(
                        pos2(tx, ty),
                        Align2::LEFT_TOP,
                        format!("[{label}]"),
                        num_font(7.2),
                        d.title_color,
                    );
                    let bot = ty + 10.0;
                    let mut dx = tile_r.left() + pad_x;
                    while dx < tile_r.right() - pad_x {
                        pp.line_segment(
                            [
                                pos2(dx, bot - 1.5),
                                pos2((dx + 3.5).min(tile_r.right() - pad_x), bot - 1.5),
                            ],
                            Stroke::new(1.0, d.accent.gamma_multiply(0.35)),
                        );
                        dx += 6.0;
                    }
                    bot
                }
                HeaderStyle::PillBadge => {
                    let pill = Rect::from_min_size(pos2(tx, ty), vec2(26.0, 10.5));
                    pp.rect_filled(pill, 5, d.accent.gamma_multiply(0.22));
                    pp.rect_stroke(
                        pill,
                        5,
                        Stroke::new(0.8, d.accent.gamma_multiply(0.5)),
                        egui::StrokeKind::Inside,
                    );
                    pp.text(
                        pill.center(),
                        Align2::CENTER_CENTER,
                        label,
                        ui_font(6.8),
                        d.title_color,
                    );
                    pill.bottom() + 2.0
                }
                HeaderStyle::InlineWithHero => {
                    pp.rect_filled(
                        Rect::from_min_size(pos2(tx, ty + 1.0), vec2(2.0, 6.0)),
                        0,
                        d.accent,
                    );
                    tx += 4.0;
                    pp.text(
                        pos2(tx, ty),
                        Align2::LEFT_TOP,
                        label,
                        ui_font(7.0),
                        d.title_color,
                    );
                    pp.text(
                        pos2(tile_r.right() - pad_x, ty),
                        Align2::RIGHT_TOP,
                        if label == "CPU" { "64%" } else { "72%" },
                        num_font(7.5),
                        d.accent,
                    );
                    let bot = ty + 9.5;
                    pp.line_segment(
                        [
                            pos2(tile_r.left() + pad_x, bot - 1.0),
                            pos2(tile_r.right() - pad_x, bot - 1.0),
                        ],
                        Stroke::new(1.0, d.border_tint),
                    );
                    bot
                }
                HeaderStyle::BoldBar => {
                    pp.rect_filled(
                        Rect::from_min_size(pos2(tx, ty), vec2(3.0, 7.5)),
                        0,
                        d.accent,
                    );
                    tx += 5.5;
                    pp.text(
                        pos2(tx, ty),
                        Align2::LEFT_TOP,
                        label,
                        ui_font(7.5),
                        d.title_color,
                    );
                    let bot = ty + 10.5;
                    pp.line_segment(
                        [
                            pos2(tile_r.left() + pad_x, bot - 1.5),
                            pos2(tile_r.right() - pad_x, bot - 1.5),
                        ],
                        Stroke::new(1.5, d.accent),
                    );
                    bot
                }
            }
        };

    // Left mini tile: CPU hero + rows matching each design's placement
    p.rect_filled(left, rad, tile_fill);
    d.paint_tile_chrome(p, left, rad_u8, border, 1.0, false);
    {
        let pp = p.with_clip_rect(left);
        let pad_x = (6.0 * d.pad_x_scale).clamp(3.5, 8.0);
        let pad_y = (5.0 * d.pad_y_scale).clamp(3.0, 7.0);
        let title_bot = paint_mini_header(&pp, left, "CPU", pad_x, pad_y);
        let body = Rect::from_min_max(
            pos2(left.left() + pad_x, title_bot + 2.0),
            pos2(left.right() - pad_x, left.bottom() - pad_y),
        );
        match d.header_style {
            HeaderStyle::ValueFirst => {
                // Big editorial value top-left + hairline bar + 2 subtle rows
                pp.text(
                    body.left_top(),
                    Align2::LEFT_TOP,
                    "64%",
                    num_font(13.0),
                    d.text,
                );
                let br = Rect::from_min_size(
                    pos2(body.left(), body.top() + 16.0),
                    vec2(body.width(), 3.0),
                );
                widgets::bar_for(&pp, br, 0.64, d.accent, &d);
                for j in 0..2 {
                    let y = br.bottom() + 6.0 + j as f32 * 7.0;
                    if y < body.bottom() - 1.0 {
                        pp.line_segment(
                            [
                                pos2(body.left(), y),
                                pos2(body.left() + body.width() * 0.42, y),
                            ],
                            Stroke::new(1.5, d.dim.gamma_multiply(0.7)),
                        );
                        pp.line_segment(
                            [
                                pos2(body.left() + body.width() * 0.65, y),
                                pos2(body.right(), y),
                            ],
                            Stroke::new(1.5, d.text.gamma_multiply(0.85)),
                        );
                    }
                }
            }
            HeaderStyle::InlineWithHero => {
                // Inline cockpit: bar + 3 dense divided rows
                let br = Rect::from_min_size(body.min, vec2(body.width(), 4.0));
                widgets::bar_for(&pp, br, 0.64, d.accent, &d);
                let rem = Rect::from_min_max(pos2(body.left(), br.bottom() + 3.0), body.max);
                for j in 0..3 {
                    let y = rem.top() + rem.height() * (0.2 + j as f32 * 0.32);
                    if j > 0 {
                        let dy = y - rem.height() * 0.16;
                        pp.line_segment(
                            [pos2(rem.left(), dy), pos2(rem.right(), dy)],
                            Stroke::new(0.8, Color32::from_white_alpha(28)),
                        );
                    }
                    pp.line_segment(
                        [
                            pos2(rem.left(), y),
                            pos2(rem.left() + rem.width() * 0.45, y),
                        ],
                        Stroke::new(1.8, d.dim.gamma_multiply(0.75)),
                    );
                    pp.line_segment(
                        [
                            pos2(rem.left() + rem.width() * 0.66, y),
                            pos2(rem.right(), y),
                        ],
                        Stroke::new(1.8, if j == 1 { d.accent } else { d.accent_alt }),
                    );
                }
            }
            _ => {
                // Ring + rows (Classic, HUD segmented ring, Soft glowing pill ring, HC bold ring)
                let rr = (body.height() * 0.40)
                    .min(body.width() * 0.24)
                    .clamp(6.0, 13.5);
                let rc = pos2(body.left() + rr + 2.0, body.center().y);
                widgets::ring_for(
                    &pp,
                    rc,
                    rr,
                    (rr * 0.24 * d.ring_thick_scale).clamp(1.6, 4.0),
                    0.64,
                    d.accent,
                    &d,
                );
                let rx0 = rc.x + rr + 6.0;
                let rx1 = body.right();
                if rx1 - rx0 > 12.0 {
                    for j in 0..3 {
                        let y = body.top() + body.height() * (0.22 + j as f32 * 0.28);
                        if j > 0 && d.row_dividers && d.row_divider_alpha > 0 {
                            let dy = y - body.height() * 0.14;
                            pp.line_segment(
                                [pos2(rx0, dy), pos2(rx1, dy)],
                                Stroke::new(1.0, Color32::from_white_alpha(d.row_divider_alpha)),
                            );
                        }
                        pp.line_segment(
                            [pos2(rx0, y), pos2(rx0 + (rx1 - rx0) * 0.42, y)],
                            Stroke::new(2.0, d.dim.gamma_multiply(0.75)),
                        );
                        pp.line_segment(
                            [pos2(rx0 + (rx1 - rx0) * 0.62, y), pos2(rx1, y)],
                            Stroke::new(2.0, if j == 1 { d.accent } else { d.accent_alt }),
                        );
                    }
                }
            }
        }
    }

    // Right mini tile: GPU header + style-aware bar + style-aware sparkline
    p.rect_filled(right, rad, tile_fill);
    d.paint_tile_chrome(p, right, rad_u8, border, 1.0, false);
    {
        let pp = p.with_clip_rect(right);
        let pad_x = (6.0 * d.pad_x_scale).clamp(3.5, 8.0);
        let pad_y = (5.0 * d.pad_y_scale).clamp(3.0, 7.0);
        let title_bot = paint_mini_header(&pp, right, "GPU", pad_x, pad_y);
        let body = Rect::from_min_max(
            pos2(right.left() + pad_x, title_bot + 3.0),
            pos2(right.right() - pad_x, right.bottom() - pad_y),
        );
        let bar_r = Rect::from_min_size(body.min, vec2(body.width(), 5.0));
        widgets::bar_for(&pp, bar_r, 0.72, d.accent, &d);

        let sp = Rect::from_min_max(pos2(body.left(), bar_r.bottom() + 6.0), body.max);
        if sp.height() > 6.0 && sp.width() > 10.0 {
            let samples = [0.25_f32, 0.42, 0.36, 0.58, 0.52, 0.76, 0.68, 0.82];
            widgets::sparkline_slice_for(&pp, sp, &samples, d.accent_alt, &d);
        }
    }
}

fn design_cards(ui: &mut Ui, current: &mut Design) {
    let avail = ui.available_width();
    let cols = if avail >= 520.0 {
        3
    } else if avail >= 340.0 {
        2
    } else {
        1
    };
    let spacing = 10.0;
    let card_w = ((avail - spacing * (cols - 1) as f32) / cols as f32)
        .floor()
        .max(140.0);
    let card_h = 112.0;

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(spacing, spacing);
        for d in Design::ALL {
            let selected = *current == d;
            let (rect, resp) = ui.allocate_exact_size(vec2(card_w, card_h), Sense::click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let p = ui.painter();
            let fill = if selected {
                ACCENT.gamma_multiply(0.16)
            } else if resp.hovered() {
                Color32::from_white_alpha(12)
            } else {
                Color32::from_white_alpha(6)
            };
            let stroke = if selected {
                Stroke::new(1.5, ACCENT)
            } else {
                Stroke::new(1.0, Color32::from_white_alpha(16))
            };
            p.rect(rect, 9.0, fill, stroke, StrokeKind::Inside);

            let prev =
                Rect::from_min_size(rect.min + vec2(7.0, 7.0), vec2(rect.width() - 14.0, 56.0));
            design_preview(p, prev, d);

            let text_left = rect.left() + 8.0;
            let name_y = prev.bottom() + 6.0;
            p.text(
                pos2(text_left, name_y),
                Align2::LEFT_TOP,
                d.name(),
                ui_font(12.5),
                if selected {
                    TEXT
                } else {
                    Color32::from_rgb(224, 226, 232)
                },
            );
            let desc_rect = Rect::from_min_max(
                pos2(text_left, name_y + 16.0),
                pos2(rect.right() - 8.0, rect.bottom() - 5.0),
            );
            let galley = p.layout(d.desc().to_owned(), ui_font(10.5), DIM, desc_rect.width());
            p.with_clip_rect(desc_rect)
                .galley(desc_rect.min, galley, DIM);

            if resp.clicked() {
                *current = d;
            }
        }
    });
}

/// Miniature of a look: its background, tiles and their typical contents.
fn look_preview(p: &Painter, r: Rect, l: &LookCfg) {
    let a = &l.appearance;
    let rad = 8.0;
    if a.bg_opacity < 0.5 {
        // checkerboard = "you see your wallpaper through it"
        let s = 8.0;
        let p2 = p.with_clip_rect(r);
        p2.rect_filled(r, rad, Color32::from_rgb(52, 56, 70));
        let (nx, ny) = ((r.width() / s) as i32 + 1, (r.height() / s) as i32 + 1);
        for y in 0..ny {
            for x in 0..nx {
                if (x + y) % 2 == 0 {
                    p2.rect_filled(
                        Rect::from_min_size(r.min + vec2(x as f32 * s, y as f32 * s), vec2(s, s)),
                        0.0,
                        Color32::from_rgb(64, 69, 86),
                    );
                }
            }
        }
        p.rect_filled(
            r,
            rad,
            Color32::from_black_alpha((a.bg_opacity * 255.0) as u8),
        );
    } else {
        let g = if l.oled.enabled && l.oled.pure_black {
            0
        } else {
            9
        };
        p.rect_filled(r, rad, Color32::from_rgb(g, g, g + 2));
    }
    // fit the grid into the preview keeping its aspect
    let (cols, rows) = (a.grid_cols.max(1) as f32, a.grid_rows.max(1) as f32);
    let inner = r.shrink(6.0);
    let cell = (inner.width() / cols).min(inner.height() / rows);
    let size = vec2(cols * cell, rows * cell);
    let o = inner.center() - size * 0.5;
    let gap = 2.0;
    let black = l.oled.enabled && l.oled.pure_black;
    let design = theme::design_tokens(a.design, black);
    let tile_rad = (design.effective_radius(a.radius) * 0.4).clamp(0.0, 7.0);
    let border = design.tile_border_color(a, black);
    for (i, t) in l.tiles.iter().enumerate() {
        let tr = Rect::from_min_size(
            o + vec2(t.x as f32 * cell, t.y as f32 * cell),
            vec2(t.w as f32 * cell - gap, t.h as f32 * cell - gap),
        );
        let calm = if l.alerts.enabled && i != 0 {
            l.alerts.calm_opacity
        } else {
            1.0
        };
        let bg = design.tile_rgb;
        let alpha = (design.effective_tile_alpha(a.tile_opacity.max(0.12)) * calm * 255.0) as u8;
        p.rect_filled(
            tr,
            tile_rad,
            Color32::from_rgba_unmultiplied(bg.r(), bg.g(), bg.b(), alpha),
        );
        if l.alerts.enabled && i == 0 {
            p.rect_stroke(tr, tile_rad, Stroke::new(1.5, HOT), StrokeKind::Inside);
        } else {
            design.paint_tile_chrome(p, tr, tile_rad.round() as u8, border, calm, false);
        }
        let pp = p.with_clip_rect(tr);
        let c = tr.center();
        let m = tr.width().min(tr.height());
        let k = calm;
        match t.kind {
            TileKind::Cpu | TileKind::Gpu | TileKind::Memory => {
                let (frac, col) = match t.kind {
                    TileKind::Cpu => (0.45, GOOD),
                    TileKind::Gpu => (0.3, COOL),
                    _ => (0.6, ACCENT),
                };
                let rr = m * 0.28;
                let rc = pos2(tr.left() + tr.width() * 0.3, c.y);
                widgets::ring(
                    &pp,
                    rc,
                    rr,
                    (rr * 0.28).max(1.5),
                    frac,
                    col.gamma_multiply(k),
                    Color32::from_white_alpha(20),
                );
                for j in 0..3 {
                    let y = c.y - m * 0.18 + j as f32 * m * 0.18;
                    let x0 = tr.left() + tr.width() * 0.58;
                    pp.line_segment(
                        [pos2(x0, y), pos2(tr.right() - tr.width() * 0.1, y)],
                        Stroke::new(1.5, Color32::from_white_alpha((70.0 * k) as u8)),
                    );
                }
            }
            TileKind::Fans => {
                let n = 3;
                let rr = (tr.width() / (n as f32 * 2.6)).min(tr.height() * 0.3);
                for j in 0..n {
                    let x = tr.left() + tr.width() * (j as f32 + 0.5) / n as f32;
                    let col = [COOL, GOOD, WARM][j];
                    widgets::fan(
                        &pp,
                        pos2(x, c.y),
                        rr,
                        j as f32 * 0.7,
                        col.gamma_multiply(k),
                        FAINT,
                    );
                }
            }
            TileKind::Temps | TileKind::List | TileKind::Sensor => {
                for (j, col) in [GOOD, WARM, COOL, GOOD].iter().enumerate() {
                    let y = tr.top() + tr.height() * (0.25 + j as f32 * 0.17);
                    let x0 = tr.left() + tr.width() * 0.12;
                    let w = tr.width() * [0.55, 0.7, 0.35, 0.5][j];
                    pp.line_segment(
                        [pos2(x0, y), pos2(x0 + w, y)],
                        Stroke::new(2.0, col.gamma_multiply(k)),
                    );
                }
            }
            TileKind::Network | TileKind::Disk => {
                let col = if t.kind == TileKind::Network {
                    DOWN
                } else {
                    WRITE
                };
                let pts: Vec<Pos2> = (0..8)
                    .map(|j| {
                        let f = [0.6, 0.4, 0.7, 0.3, 0.5, 0.2, 0.55, 0.35][j];
                        pos2(
                            tr.left() + tr.width() * (0.1 + j as f32 * 0.115),
                            tr.top() + tr.height() * (0.3 + f * 0.5),
                        )
                    })
                    .collect();
                pp.add(egui::Shape::line(
                    pts,
                    Stroke::new(1.5, col.gamma_multiply(k)),
                ));
            }
            TileKind::Clock => {
                pp.text(
                    c,
                    Align2::CENTER_CENTER,
                    "12:30",
                    num_font((m * 0.45).clamp(6.0, 22.0)),
                    TEXT.gamma_multiply(0.8 * k),
                );
            }
            TileKind::CpuDetail | TileKind::GpuDetail | TileKind::Power | TileKind::Ups => {
                // headline strip + rows
                let cols = [GOOD, COOL, WARM, ACCENT];
                let n = if t.kind == TileKind::Power { 1 } else { 4 };
                for (j, col) in cols.iter().take(n).enumerate() {
                    let x0 = tr.left() + tr.width() * (0.1 + j as f32 * 0.21);
                    let w = if n == 1 {
                        tr.width() * 0.4
                    } else {
                        tr.width() * 0.14
                    };
                    let y = tr.top() + tr.height() * 0.28;
                    pp.line_segment(
                        [pos2(x0, y), pos2(x0 + w, y)],
                        Stroke::new(if n == 1 { 4.0 } else { 2.5 }, col.gamma_multiply(k)),
                    );
                }
                for j in 0..2 {
                    let y = tr.top() + tr.height() * (0.55 + j as f32 * 0.18);
                    pp.line_segment(
                        [
                            pos2(tr.left() + tr.width() * 0.1, y),
                            pos2(tr.right() - tr.width() * 0.1, y),
                        ],
                        Stroke::new(1.0, Color32::from_white_alpha((55.0 * k) as u8)),
                    );
                }
            }
            TileKind::Processes => {
                for j in 0..4 {
                    let y = tr.top() + tr.height() * (0.24 + j as f32 * 0.18);
                    let w = tr.width() * (0.72 - j as f32 * 0.13);
                    pp.line_segment(
                        [
                            pos2(tr.left() + tr.width() * 0.1, y),
                            pos2(tr.left() + tr.width() * 0.1 + w, y),
                        ],
                        Stroke::new(2.0, if j == 0 { WARM } else { COOL }.gamma_multiply(k)),
                    );
                }
            }
            TileKind::Audio => {
                let y_bar = tr.top() + tr.height() * 0.30;
                pp.line_segment(
                    [
                        pos2(tr.left() + tr.width() * 0.1, y_bar),
                        pos2(tr.right() - tr.width() * 0.1, y_bar),
                    ],
                    Stroke::new(2.0, Color32::from_white_alpha((35.0 * k) as u8)),
                );
                pp.line_segment(
                    [
                        pos2(tr.left() + tr.width() * 0.1, y_bar),
                        pos2(tr.left() + tr.width() * 0.58, y_bar),
                    ],
                    Stroke::new(2.5, GOOD.gamma_multiply(k)),
                );
                let y_wave = tr.top() + tr.height() * 0.58;
                for j in 0..7 {
                    let bx = tr.left() + tr.width() * (0.15 + j as f32 * 0.115);
                    let hh = tr.height() * (0.04 + ((j * 3 + 1) % 4) as f32 * 0.03);
                    pp.line_segment(
                        [pos2(bx, y_wave - hh), pos2(bx, y_wave + hh)],
                        Stroke::new(1.5, GOOD.gamma_multiply(k * 0.85)),
                    );
                }
            }
            TileKind::System | TileKind::Extension => {
                for j in 0..3 {
                    let y = tr.top() + tr.height() * (0.3 + j as f32 * 0.2);
                    pp.line_segment(
                        [
                            pos2(tr.left() + tr.width() * 0.1, y),
                            pos2(tr.right() - tr.width() * 0.2, y),
                        ],
                        Stroke::new(1.0, Color32::from_white_alpha((45.0 * k) as u8)),
                    );
                }
            }
        }
    }
}

fn badges(l: &LookCfg) -> Vec<&'static str> {
    let a = &l.appearance;
    let mut v = Vec::new();
    if a.bg_opacity < 0.5 {
        v.push("transparent");
    }
    match a.level {
        Level::OnTop => v.push("on top"),
        Level::OnBottom => v.push("on desktop"),
        Level::Normal => {}
    }
    if l.alerts.enabled {
        v.push("alerts");
    }
    if l.oled.enabled {
        v.push("OLED-safe");
    }
    if l.refresh_ms > 1000 {
        v.push("low power");
    }
    v
}

const CARD_W: f32 = 200.0;
const CARD_PAD: f32 = 10.0;
const PREVIEW_H: f32 = 104.0;

/// Badge rects laid out left to right, wrapping, starting at `origin`.
fn badge_rects(
    p: &egui::Painter,
    l: &LookCfg,
    origin: Pos2,
) -> Vec<(Rect, std::sync::Arc<egui::Galley>)> {
    let (left, right) = (origin.x, origin.x + CARD_W - 2.0 * CARD_PAD);
    let (mut x, mut y) = (left, origin.y);
    let mut out = Vec::new();
    for b in badges(l) {
        let g = p.layout_no_wrap(b.to_owned(), ui_font(10.0), DIM);
        let size = g.size() + vec2(10.0, 4.0);
        if x > left && x + size.x > right {
            x = left;
            y += size.y + 4.0;
        }
        out.push((Rect::from_min_size(pos2(x, y), size), g));
        x += size.x + 4.0;
    }
    out
}

/// Height a card needs for its text and badges (so nothing is clipped).
fn card_height(ui: &Ui, desc: &str, l: &LookCfg) -> f32 {
    let p = ui.painter();
    let gh = p
        .layout(desc.to_owned(), ui_font(11.0), DIM, CARD_W - 2.0 * CARD_PAD)
        .size()
        .y;
    let top = 8.0 + PREVIEW_H + 8.0 + 21.0 + gh + 6.0;
    let bottom = badge_rects(p, l, pos2(0.0, top))
        .last()
        .map_or(top - 6.0, |(r, _)| r.bottom());
    bottom + CARD_PAD
}

/// One look card of height `h`; returns true when clicked.
fn look_card(ui: &mut Ui, name: &str, desc: &str, l: &LookCfg, active: bool, h: f32) -> bool {
    let w = CARD_W;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let p = ui.painter();
    let hov = resp.hovered();
    p.rect_filled(
        rect,
        10.0,
        Color32::from_white_alpha(if hov { 12 } else { 6 }),
    );
    p.rect_stroke(
        rect,
        10.0,
        if active {
            Stroke::new(2.0, ACCENT)
        } else {
            Stroke::new(1.0, Color32::from_white_alpha(if hov { 40 } else { 14 }))
        },
        StrokeKind::Inside,
    );
    let pr = Rect::from_min_size(rect.min + vec2(8.0, 8.0), vec2(w - 16.0, PREVIEW_H));
    look_preview(p, pr, l);
    let mut y = pr.bottom() + 8.0;
    p.text(
        pos2(rect.left() + CARD_PAD, y),
        Align2::LEFT_TOP,
        name,
        ui_font(15.0),
        TEXT,
    );
    if active {
        p.text(
            pos2(rect.right() - CARD_PAD, y + 2.0),
            Align2::RIGHT_TOP,
            "active",
            ui_font(11.0),
            ACCENT,
        );
    }
    y += 21.0;
    let g = p.layout(desc.to_owned(), ui_font(11.0), DIM, w - 2.0 * CARD_PAD);
    let gh = g.size().y;
    p.galley(pos2(rect.left() + CARD_PAD, y), g, DIM);
    y += gh + 6.0;
    for (br, g) in badge_rects(p, l, pos2(rect.left() + CARD_PAD, y)) {
        p.rect_filled(br, 6.0, Color32::from_white_alpha(12));
        p.galley(br.min + vec2(5.0, 2.0), g, DIM);
    }
    if hov {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.clicked()
}

// ------------------------------------------------------------------ app side

/// What a click in the look picker asks for.
enum Pick {
    Look(usize),
    Custom,
}

impl MapulseApp {
    /// Switch to look `idx` of `looks::all()` (usize::MAX = the saved Custom).
    pub(super) fn apply_look(&mut self, ctx: &egui::Context, idx: usize) {
        let target: Option<(LookCfg, String)> = if idx == usize::MAX {
            self.cfg.custom.clone().map(|c| (c, String::new()))
        } else {
            looks::all()
                .into_iter()
                .nth(idx)
                .map(|l| (l.cfg, l.id.to_string()))
        };
        let Some((lc, id)) = target else { return };
        self.switch_look(ctx, lc, id);
    }

    /// Switch to a look (built-in, user preset or Custom), keeping the
    /// current setup as Custom and for undo.
    fn switch_look(&mut self, ctx: &egui::Context, lc: LookCfg, id: String) {
        if id == self.cfg.look && !id.is_empty() {
            return;
        }
        let now = LookCfg::capture(&self.cfg);
        // leaving the user's own setup: keep it as "Custom"
        if self.cfg.look.is_empty() && !id.is_empty() {
            self.cfg.custom = Some(now.clone());
        }
        self.undo = Some((now, self.cfg.look.clone()));
        self.set_look(ctx, &lc, id);
    }

    fn set_look(&mut self, ctx: &egui::Context, lc: &LookCfg, id: String) {
        lc.apply(&mut self.cfg);
        self.cfg.look = id;
        self.anim.alert.clear();
        if lc.w > 0.0 && lc.h > 0.0 {
            self.cfg.window.w = lc.w;
            self.cfg.window.h = lc.h;
            let z = ctx.zoom_factor();
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(vec2(lc.w, lc.h) / z));
        }
        ctx.request_repaint();
    }

    fn undo_look(&mut self, ctx: &egui::Context) {
        if let Some((lc, id)) = self.undo.take() {
            self.set_look(ctx, &lc, id);
        }
    }

    /// A look that the user changed afterwards becomes their Custom setup.
    pub(super) fn track_look(&mut self) {
        if self.cfg.look.is_empty() {
            return;
        }
        let same = if self.cfg.look.starts_with("user:") {
            let id = self.cfg.look.clone();
            self.up
                .list()
                .iter()
                .find(|p| p.id() == id)
                .is_some_and(|p| p.cfg.matches(&self.cfg))
        } else {
            looks::find(&self.cfg.look).is_some_and(|l| l.cfg.matches(&self.cfg))
        };
        if !same {
            self.cfg.look.clear();
        }
    }

    fn look_cards(&mut self, ui: &mut Ui) -> Option<Pick> {
        const CUSTOM_DESC: &str = "Your own setup. Kept when you try a preset.";
        let mut pick = None;
        let mine = if self.cfg.look.is_empty() {
            Some(LookCfg::capture(&self.cfg))
        } else {
            self.cfg.custom.clone()
        };
        // one height for all cards, so rows line up and nothing is clipped
        let h = looks::all()
            .iter()
            .map(|l| card_height(ui, l.desc, &l.cfg))
            .chain(mine.iter().map(|c| card_height(ui, CUSTOM_DESC, c)))
            .fold(0.0, f32::max);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
            for (i, l) in looks::all().iter().enumerate() {
                if look_card(ui, l.name, l.desc, &l.cfg, self.cfg.look == l.id, h) {
                    pick = Some(Pick::Look(i));
                }
            }
            if let Some(c) = mine
                && look_card(ui, "Custom", CUSTOM_DESC, &c, self.cfg.look.is_empty(), h)
            {
                pick = Some(Pick::Custom);
            }
        });
        pick
    }

    fn handle_pick(&mut self, pick: Option<Pick>) {
        let ctx = self.main_ctx.clone();
        let ctx = &ctx;
        match pick {
            Some(Pick::Look(i)) => self.apply_look(ctx, i),
            Some(Pick::Custom) if !self.cfg.look.is_empty() => self.apply_look(ctx, usize::MAX),
            _ => {}
        }
    }

    // ---- Settings window plumbing (the shell owns the native window) ----

    pub fn settings_wanted(&self) -> bool {
        self.settings_open
    }
    pub fn take_settings_focus(&mut self) -> bool {
        std::mem::take(&mut self.settings_focus)
    }
    pub fn close_settings(&mut self) {
        self.settings_open = false;
        self.welcome = false;
        // belongs to the Settings window's context, which is dropped now
        self.logo_tex = None;
        // re-read the presets folder next time (files may be added by hand)
        self.up.list = None;
    }
    pub fn settings_geometry(&self) -> crate::config::WindowCfg {
        self.cfg.settings_window.clone()
    }
    pub fn set_settings_geometry(&mut self, pos: Option<(f32, f32)>, w: f32, h: f32) {
        let g = &mut self.cfg.settings_window;
        if let Some((x, y)) = pos {
            g.x = Some(x.round());
            g.y = Some(y.round());
        }
        g.w = w.round();
        g.h = h.round();
    }

    /// The whole Settings window: sidebar with search, and the page.
    pub fn settings_root(&mut self, ui: &mut Ui) {
        let d = self.design_tokens();
        theme::apply_visuals_for(ui.ctx(), &d);
        if std::mem::take(&mut self.open_fans) {
            self.settings_page = Page::Fans;
        }
        if self.logo_tex.is_none() {
            static WHITE: &[u8] = include_bytes!("../../assets/logo_white_64.rgba");
            let img = egui::ColorImage::from_rgba_unmultiplied([64, 64], WHITE);
            self.logo_tex = Some(
                ui.ctx()
                    .load_texture("logo", img, egui::TextureOptions::LINEAR),
            );
        }
        let narrow = ui.available_width() < 600.0;
        egui::Frame::new()
            .inner_margin(egui::Margin {
                left: 12,
                right: 16,
                top: 12,
                bottom: 12,
            })
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                if narrow {
                    ui.horizontal_wrapped(|ui| {
                        for p in Page::ALL {
                            if ui
                                .selectable_label(self.settings_page == p, p.label())
                                .clicked()
                            {
                                self.settings_page = p;
                            }
                        }
                    });
                    ui.separator();
                    self.page_scroll(ui);
                    return;
                }
                let full = ui.available_rect_before_wrap();
                let nav = egui::Rect::from_min_size(full.min, vec2(196.0, full.height()));
                let body =
                    egui::Rect::from_min_max(egui::pos2(nav.right() + 16.0, full.top()), full.max);
                let down = egui::Layout::top_down(egui::Align::Min);
                ui.scope_builder(egui::UiBuilder::new().max_rect(nav).layout(down), |ui| {
                    egui::Frame::new()
                        .fill(Color32::from_white_alpha(5))
                        .corner_radius(12)
                        .inner_margin(10)
                        .show(ui, |ui| {
                            ui.set_width(nav.width() - 20.0);
                            ui.set_min_height(nav.height() - 20.0);
                            ui.horizontal(|ui| {
                                // The row centers widget boxes, and the title's
                                // letters sit low in that box, so the logo landed
                                // above the word. Put the logo on the same line
                                // as the capital height.
                                let font_size = 17.0;
                                let icon = 22.0;
                                let gap = ui.spacing().item_spacing.x;
                                let galley = ui.painter().layout_no_wrap(
                                    "Mapulse".to_owned(),
                                    egui::FontId::proportional(font_size),
                                    TEXT,
                                );
                                let cap = galley
                                    .rows
                                    .first()
                                    .and_then(|row| {
                                        row.glyphs.first().map(|gl| row.pos.y + gl.pos.y)
                                    })
                                    .map(|baseline| baseline - font_size * 0.36)
                                    .unwrap_or(galley.size().y * 0.5);
                                let above = (icon * 0.5 - cap).max(0.0);
                                let below = (icon * 0.5 - (galley.size().y - cap)).max(0.0);
                                let (rect, _) = ui.allocate_exact_size(
                                    vec2(
                                        icon + gap + galley.size().x,
                                        above + galley.size().y + below,
                                    ),
                                    Sense::hover(),
                                );
                                let text_top = rect.top() + above;
                                if let Some(t) = &self.logo_tex {
                                    ui.painter().image(
                                        t.id(),
                                        Rect::from_center_size(
                                            pos2(rect.left() + icon * 0.5, text_top + cap),
                                            vec2(icon, icon),
                                        ),
                                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                        Color32::WHITE,
                                    );
                                }
                                ui.painter().galley(
                                    pos2(rect.left() + icon + gap, text_top),
                                    galley,
                                    TEXT,
                                );
                            });
                            ui.add_space(10.0);
                            let search = ui.add(
                                egui::TextEdit::singleline(&mut self.settings_search)
                                    .hint_text("Search  (Ctrl+F)")
                                    .desired_width(f32::INFINITY),
                            );
                            if ui.input_mut(|i| {
                                i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)
                            }) {
                                search.request_focus();
                            }
                            if search.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape))
                            {
                                self.settings_search.clear();
                            }
                            ui.add_space(8.0);
                            let q = self.settings_search.trim().to_lowercase();
                            let shown: Vec<Page> = Page::ALL
                                .into_iter()
                                .filter(|p| {
                                    q.is_empty()
                                        || p.label().to_lowercase().contains(&q)
                                        || p.keywords().contains(&q)
                                })
                                .collect();
                            if !shown.is_empty() && !shown.contains(&self.settings_page) {
                                self.settings_page = shown[0];
                            }
                            if shown.is_empty() {
                                note(ui, "Nothing found.");
                            }
                            ui.spacing_mut().item_spacing.y = 2.0;
                            let w = ui.available_width();
                            for p in shown {
                                if nav_item(ui, p.label(), self.settings_page == p, w) {
                                    self.settings_page = p;
                                    self.confirm = None;
                                }
                            }
                            ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                                self.save_status(ui);
                            });
                        });
                });
                ui.scope_builder(egui::UiBuilder::new().max_rect(body).layout(down), |ui| {
                    self.page_scroll(ui)
                });
            });
    }

    /// "All changes saved" / "Saving…" at the bottom of the sidebar.
    fn save_status(&self, ui: &mut Ui) {
        let (col, text, tip) = if self.no_save {
            (
                WARM,
                "Preview: not saved",
                "Started with test overrides; config.toml is left alone.",
            )
        } else if self.cfg != self.saved {
            // one more frame once the autosave has happened
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(1400));
            (
                WARM,
                "Saving…",
                "Changes are saved automatically a moment after you stop editing.",
            )
        } else {
            (
                GOOD,
                "All changes saved",
                "Every change is saved automatically to config.toml.",
            )
        };
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 3.0, col);
            ui.label(RichText::new(text).small().color(DIM));
        })
        .response
        .on_hover_text(tip);
    }

    fn page_scroll(&mut self, ui: &mut Ui) {
        let page = self.settings_page;
        egui::ScrollArea::vertical()
            .id_salt(("settings_page", page as u8))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().slider_width = 170.0;
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.label(RichText::new(page.label()).size(20.0).color(TEXT));
                note(ui, page.subtitle());
                ui.add_space(10.0);
                match page {
                    Page::Presets => self.page_presets(ui),
                    Page::Appearance => self.page_appearance(ui),
                    Page::Layout => self.page_layout(ui),
                    Page::Sensors => self.page_sensors(ui),
                    Page::Fans => self.page_fans(ui),
                    Page::Ups => self.page_ups(ui),
                    Page::Alerts => self.page_alerts(ui),
                    Page::Burnin => self.page_burnin(ui),
                    Page::Extensions => self.page_extensions(ui),
                    Page::Behavior => self.page_behavior(ui),
                    Page::About => self.page_about(ui),
                }
                ui.add_space(8.0);
            });
    }

    fn page_presets(&mut self, ui: &mut Ui) {
        let ctx = self.main_ctx.clone();
        if self.welcome {
            egui::Frame::new()
                .fill(ACCENT.gamma_multiply(0.16))
                .stroke(Stroke::new(1.0, ACCENT.gamma_multiply(0.6)))
                .corner_radius(10)
                .inner_margin(12)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("Welcome to Mapulse").size(16.0).color(TEXT));
                    note(ui, "Pick a look to start with. Each one sets the layout, style and modes; switch any time here or from the tray menu (Preset).");
                    if ui.button("Got it").clicked() {
                        self.welcome = false;
                    }
                });
            ui.add_space(10.0);
        }
        let pick = self.look_cards(ui);
        self.handle_pick(pick);
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.undo.is_some(), egui::Button::new("Undo last switch"))
                .clicked()
            {
                self.undo_look(&ctx);
            }
            note(
                ui,
                "Presets keep your UI scale, fan names, sensor sources, thresholds and hotkey.",
            );
        });
        self.user_presets(ui);
        self.auto_preset_section(ui);
    }

    fn auto_preset_section(&mut self, ui: &mut Ui) {
        use crate::autopreset::STRIP_TARGET;
        use crate::config::{AutoPresetRule, AutoTrigger};

        ui.add_space(12.0);
        group(ui, "Automatic preset switching", |ui| {
            toggle(
                ui,
                &mut self.cfg.auto_preset.enabled,
                "Enable automatic preset switching",
                "Switch to a matching preset or compact strip mode automatically, and restore your setup when no rule matches.",
            );

            if let Some(active_idx) = self.auto_preset.active_rule() {
                let active_info = self.cfg.auto_preset.rules.get(active_idx).map(|r| {
                    let rname = if r.name.trim().is_empty() {
                        r.trigger.kind_label().to_owned()
                    } else {
                        r.name.trim().to_owned()
                    };
                    (rname, r.preset.clone())
                });
                let summary = match active_info {
                    Some((rname, preset)) => {
                        format!(
                            "Active rule: {rname} -> {}",
                            self.preset_target_label(&preset)
                        )
                    }
                    None => "Active rule".into(),
                };
                ui.add_space(4.0);
                ui.label(egui::RichText::new(summary).color(GOOD).strong());
            }

            ui.add_space(6.0);
            note(
                ui,
                "Rules are checked in order from top to bottom (first match wins). Temporary switches never overwrite your saved preset.",
            );
            ui.add_space(6.0);

            // Snapshot available target choices so we can borrow cfg.auto_preset.rules mutably
            let mut targets: Vec<(String, String)> = Vec::new();
            targets.push((STRIP_TARGET.to_owned(), "Compact strip".to_owned()));
            for l in looks::all() {
                targets.push((l.id.to_owned(), l.name.to_owned()));
            }
            for p in self.up.list() {
                targets.push((p.id(), format!("User: {}", p.name)));
            }

            let mut move_up: Option<usize> = None;
            let mut move_down: Option<usize> = None;
            let mut remove_idx: Option<usize> = None;
            let active_idx = self.auto_preset.active_rule();
            let len = self.cfg.auto_preset.rules.len();

            for i in 0..len {
                let rule = &mut self.cfg.auto_preset.rules[i];
                let is_active = active_idx == Some(i);
                egui::Frame::new()
                    .fill(Color32::from_white_alpha(if is_active { 16 } else { 7 }))
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .stroke(egui::Stroke::new(
                        1.0,
                        if is_active {
                            GOOD.gamma_multiply(0.7)
                        } else {
                            Color32::from_white_alpha(14)
                        },
                    ))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut rule.enabled, "");
                            ui.add(
                                egui::TextEdit::singleline(&mut rule.name)
                                    .hint_text("Rule name (optional)")
                                    .desired_width(130.0),
                            );

                            // Trigger type picker
                            let cur_kind = rule.trigger.kind_label();
                            egui::ComboBox::from_id_salt(("auto_trig", i))
                                .selected_text(cur_kind)
                                .width(120.0)
                                .show_ui(ui, |ui| {
                                    let is_proc = matches!(rule.trigger, AutoTrigger::Process(_));
                                    if ui.selectable_label(is_proc, "Process").clicked() && !is_proc
                                    {
                                        rule.trigger = AutoTrigger::Process(String::new());
                                    }
                                    let is_fs = matches!(rule.trigger, AutoTrigger::Fullscreen);
                                    if ui.selectable_label(is_fs, "Fullscreen app").clicked()
                                        && !is_fs
                                    {
                                        rule.trigger = AutoTrigger::Fullscreen;
                                    }
                                    let is_bat = matches!(rule.trigger, AutoTrigger::OnBattery);
                                    if ui.selectable_label(is_bat, "On battery / UPS").clicked()
                                        && !is_bat
                                    {
                                        rule.trigger = AutoTrigger::OnBattery;
                                    }
                                });

                            // Target preset picker
                            let cur_target = targets
                                .iter()
                                .find(|(id, _)| id == &rule.preset)
                                .map(|(_, lbl)| lbl.as_str())
                                .unwrap_or(if rule.preset.is_empty() {
                                    "Select preset"
                                } else {
                                    rule.preset.as_str()
                                });
                            egui::ComboBox::from_id_salt(("auto_target", i))
                                .selected_text(cur_target)
                                .width(130.0)
                                .show_ui(ui, |ui| {
                                    for (id, lbl) in &targets {
                                        ui.selectable_value(&mut rule.preset, id.clone(), lbl);
                                    }
                                });

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.small_button("x").on_hover_text("Remove rule").clicked() {
                                        remove_idx = Some(i);
                                    }
                                    if ui
                                        .add_enabled(i + 1 < len, egui::Button::new("v").small())
                                        .on_hover_text("Move down")
                                        .clicked()
                                    {
                                        move_down = Some(i);
                                    }
                                    if ui
                                        .add_enabled(i > 0, egui::Button::new("^").small())
                                        .on_hover_text("Move up")
                                        .clicked()
                                    {
                                        move_up = Some(i);
                                    }
                                },
                            );
                        });

                        if let AutoTrigger::Process(ref mut pat) = rule.trigger {
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("Processes:").color(DIM).size(11.5));
                                ui.add(
                                    egui::TextEdit::singleline(pat)
                                        .hint_text("app.exe, other.exe (case-insensitive)")
                                        .desired_width(f32::INFINITY),
                                );
                            });
                        }
                    });
                ui.add_space(4.0);
            }

            if let Some(i) = move_up
                && i > 0
            {
                self.cfg.auto_preset.rules.swap(i - 1, i);
            }
            if let Some(i) = move_down
                && i + 1 < self.cfg.auto_preset.rules.len()
            {
                self.cfg.auto_preset.rules.swap(i, i + 1);
            }
            if let Some(i) = remove_idx {
                self.cfg.auto_preset.rules.remove(i);
            }

            if ui.button("+ Add rule").clicked() {
                self.cfg.auto_preset.rules.push(AutoPresetRule::default());
            }
        });
    }

    fn preset_target_label(&mut self, target: &str) -> String {
        if target.eq_ignore_ascii_case(crate::autopreset::STRIP_TARGET) {
            return "Compact strip".into();
        }
        if let Some(l) = looks::find(target) {
            return l.name.into();
        }
        if let Some(p) = self.up.list().iter().find(|p| p.id() == target) {
            return p.name.clone();
        }
        target.to_owned()
    }

    fn page_appearance(&mut self, ui: &mut Ui) {
        let a = &mut self.cfg.appearance;
        group(ui, "Design", |ui| {
            note(
                ui,
                "Pick a visual style for tiles, headers, gauges and compact strip mode.",
            );
            ui.add_space(6.0);
            design_cards(ui, &mut a.design);
        });
        group(ui, "Window", |ui| {
            slider(
                ui,
                "Background opacity",
                &mut a.bg_opacity,
                0.0..=1.0,
                D.appearance.bg_opacity,
                0.0,
                "",
            );
            toggle(
                ui,
                &mut a.borderless,
                "Borderless",
                "No title bar or frame. Drag anywhere to move, edges to resize.",
            );
            row(ui, "Window level", |ui| {
                ui.selectable_value(&mut a.level, Level::Normal, "Normal");
                ui.selectable_value(&mut a.level, Level::OnTop, "Always on top");
                ui.selectable_value(&mut a.level, Level::OnBottom, "On desktop");
            });
            toggle(
                ui,
                &mut a.click_through,
                "Click-through",
                "Clicks, scrolls and drags reach the desktop and apps underneath. Hold Ctrl+Alt over the window to use it for a moment. Turn it off from the tray menu. Edit mode pauses it.",
            );
            #[cfg(windows)]
            toggle(
                ui,
                &mut a.show_in_taskbar,
                "Show in taskbar",
                "Off = tray icon only (in the hidden icons area), no taskbar button or Alt-Tab entry. Applies immediately.",
            );
            #[cfg(not(windows))]
            note(
                ui,
                "The window stays in the desktop's task list. Click-through is the pointer passing through, same as on Windows.",
            );
            ui.add_space(4.0);
            let s = &mut self.cfg.strip;
            toggle(
                ui,
                &mut s.enabled,
                "Compact strip mode",
                "Show a slim single-row bar instead of the tile grid. Double-click the bar or click its expand icon to return.",
            );
            row(ui, "Strip dock", |ui| {
                for d in [StripDock::Float, StripDock::Top, StripDock::Bottom] {
                    ui.selectable_value(&mut s.dock, d, d.label());
                }
            });
            slider(
                ui,
                "Strip height",
                &mut s.height,
                STRIP_HEIGHT_MIN..=STRIP_HEIGHT_MAX,
                D.strip.height,
                1.0,
                " px",
            );
            row(ui, "Strip metrics", |ui| {
                ui.horizontal_wrapped(|ui| {
                    for m in StripMetric::ALL {
                        let mut on = s.has_metric(m);
                        if ui.checkbox(&mut on, m.label()).changed() {
                            s.set_metric(m, on);
                        }
                    }
                });
            });
        });
        group(ui, "Tiles", |ui| {
            slider(
                ui,
                "Tile background",
                &mut a.tile_opacity,
                0.0..=1.0,
                D.appearance.tile_opacity,
                0.0,
                "",
            );
            toggle(ui, &mut a.tile_titles, "Titles", "");
            toggle(ui, &mut a.tile_border, "Borders", "");
            slider(
                ui,
                "Border opacity",
                &mut a.border_opacity,
                0.0..=1.0,
                D.appearance.border_opacity,
                0.0,
                "",
            );
            slider(
                ui,
                "Corner radius",
                &mut a.radius,
                0.0..=24.0,
                D.appearance.radius,
                1.0,
                " px",
            );
            slider(
                ui,
                "Gap",
                &mut a.gap,
                0.0..=16.0,
                D.appearance.gap,
                1.0,
                " px",
            );
        });
        group(ui, "Size", |ui| {
            slider(
                ui,
                "UI scale",
                &mut a.ui_scale,
                0.6..=2.0,
                D.appearance.ui_scale,
                0.05,
                "×",
            );
            toggle(
                ui,
                &mut a.fit_window,
                "Scale with the window",
                "Text, rings and icons grow and shrink as you resize.",
            );
            slider(
                ui,
                "Grid cell",
                &mut a.grid,
                12.0..=48.0,
                D.appearance.grid,
                1.0,
                " px",
            );
        });
        group(ui, "Status colours", |ui| {
            toggle(ui, &mut self.cfg.fahrenheit, "Fahrenheit", "");
            let t = &mut self.cfg.thresholds;
            slider(
                ui,
                "Cool below",
                &mut t.temp_cool,
                20.0..=70.0,
                D.thresholds.temp_cool,
                1.0,
                " °C",
            );
            slider(
                ui,
                "Warm from",
                &mut t.temp_warm,
                40.0..=95.0,
                D.thresholds.temp_warm,
                1.0,
                " °C",
            );
            slider(
                ui,
                "Hot from",
                &mut t.temp_hot,
                50.0..=110.0,
                D.thresholds.temp_hot,
                1.0,
                " °C",
            );
            slider(
                ui,
                "Load warning",
                &mut t.load_warn,
                30.0..=95.0,
                D.thresholds.load_warn,
                1.0,
                " %",
            );
            slider(
                ui,
                "Load critical",
                &mut t.load_crit,
                50.0..=100.0,
                D.thresholds.load_crit,
                1.0,
                " %",
            );
            note(ui, "Also used by alert highlighting.");
        });
    }

    fn page_layout(&mut self, ui: &mut Ui) {
        group(ui, "Grid", |ui| {
            ui.horizontal(|ui| {
                if ui
                    .button(if self.edit {
                        "Done editing"
                    } else {
                        "Edit layout"
                    })
                    .clicked()
                {
                    self.edit = !self.edit;
                }
                if confirm_button(
                    ui,
                    &mut self.confirm,
                    "reset_layout",
                    "Reset to default layout",
                    "Replace all tiles with the default layout?",
                    true,
                ) {
                    self.reset_layout();
                }
            });
            let (ex, ey) = layout::extent(&self.cfg.tiles);
            let a = &mut self.cfg.appearance;
            row(ui, "Columns × rows", |ui| {
                ui.add(egui::DragValue::new(&mut a.grid_cols).range(ex.max(4)..=120));
                ui.label("×");
                ui.add(egui::DragValue::new(&mut a.grid_rows).range(ey.max(4)..=120));
            });
            note(
                ui,
                "In edit mode: drag tiles to move, drag the corner to resize, double-click to configure.",
            );
        });
        let mut apply: Option<Preset> = None;
        let mut delete: Option<usize> = None;
        group(ui, "Tile layouts", |ui| {
            note(ui, "Only the tiles; style and modes stay as they are.");
            egui::Grid::new("layout_presets")
                .num_columns(3)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    for p in layout::builtin_presets() {
                        ui.label(&p.name);
                        if ui
                            .button("Apply")
                            .on_hover_text("Replace the tiles with this layout (Ctrl+Z undoes)")
                            .clicked()
                        {
                            apply = Some(p.clone());
                        }
                        ui.label(RichText::new("built-in").small().color(DIM));
                        ui.end_row();
                    }
                    for (i, p) in self.cfg.presets.iter().enumerate() {
                        ui.label(&p.name);
                        if ui
                            .button("Apply")
                            .on_hover_text("Replace the tiles with this layout (Ctrl+Z undoes)")
                            .clicked()
                        {
                            apply = Some(p.clone());
                        }
                        ui.horizontal(|ui| {
                            let key = format!("del_layout:{}", p.name);
                            if confirm_button(
                                ui,
                                &mut self.confirm,
                                &key,
                                "Delete",
                                "Delete it?",
                                true,
                            ) {
                                delete = Some(i);
                            }
                        });
                        ui.end_row();
                    }
                });
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.preset_name)
                        .desired_width(160.0)
                        .hint_text("name"),
                );
                let name = self.preset_name.trim().to_owned();
                if ui
                    .add_enabled(!name.is_empty(), egui::Button::new("Save current"))
                    .on_hover_text("Save the current tiles under this name (same name = overwrite)")
                    .clicked()
                {
                    let p = Preset::of(&name, &self.cfg);
                    match self.cfg.presets.iter_mut().find(|x| x.name == name) {
                        Some(x) => *x = p,
                        None => self.cfg.presets.push(p),
                    }
                    self.preset_name.clear();
                }
            });
        });
        group(ui, "Share", |ui| {
            ui.horizontal(|ui| {
                if ui
                    .button("Copy layout")
                    .on_hover_text("Copy the tiles as text to the clipboard")
                    .clicked()
                {
                    #[cfg(windows)]
                    {
                        ui.ctx()
                            .copy_text(Preset::of("Mapulse layout", &self.cfg).to_text());
                        self.layout_msg = Some((true, "Layout copied to the clipboard.".into()));
                    }
                    #[cfg(not(windows))]
                    {
                        self.layout_msg = Some((
                            false,
                            "On Linux, copy a layout from config.toml for now.".into(),
                        ));
                    }
                }
                if ui
                    .button("Paste layout")
                    .on_hover_text("Use a layout copied from Mapulse (Ctrl+Z undoes)")
                    .clicked()
                {
                    #[cfg(windows)]
                    {
                        let text = arboard::Clipboard::new().and_then(|mut c| c.get_text());
                        match text.ok().as_deref().and_then(Preset::from_text) {
                            Some(p) => {
                                apply = Some(p);
                                self.layout_msg = Some((true, "Layout pasted.".into()));
                            }
                            None => {
                                self.layout_msg =
                                    Some((false, "The clipboard holds no Mapulse layout.".into()))
                            }
                        }
                    }
                    #[cfg(not(windows))]
                    {
                        self.layout_msg = Some((
                            false,
                            "On Linux, paste a layout into config.toml for now.".into(),
                        ));
                    }
                }
            });
            note(
                ui,
                "The layout is plain text: paste it in a chat or a file to share or back it up.",
            );
            if let Some((ok, m)) = &self.layout_msg {
                ui.label(
                    RichText::new(m)
                        .small()
                        .color(if *ok { GOOD } else { CRIT }),
                );
            }
        });
        if let Some(p) = apply {
            self.checkpoint();
            p.apply(&mut self.cfg);
            self.anim.alert.clear();
            self.show_toast(format!("Layout \"{}\" applied", p.name), true);
        }
        if let Some(i) = delete {
            self.cfg.presets.remove(i);
        }
    }

    fn page_sensors(&mut self, ui: &mut Ui) {
        group(ui, "Sources", |ui| {
            let s = &mut self.cfg.sources;
            #[cfg(windows)]
            {
                toggle(
                    ui,
                    &mut s.hwinfo,
                    "HWiNFO shared memory",
                    "Used automatically when HWiNFO runs with shared memory on: cheapest, most sensors.",
                );
            }
            toggle(ui, &mut s.nvml, "NVIDIA GPU (NVML)", "");
            #[cfg(windows)]
            {
                toggle(
                    ui,
                    &mut s.gpu_counters,
                    "Generic GPU usage",
                    "Windows counters, for AMD and Intel GPUs.",
                );
                let mut drv = s.lhm == LhmMode::Auto;
                if toggle(
                    ui,
                    &mut drv,
                    "Driver sensors",
                    "CPU and board temperatures, fans, voltages (PawnIO + Mapulse Sensor Service).",
                ) {
                    s.lhm = if drv { LhmMode::Auto } else { LhmMode::Off };
                }
                let installed = lhm::service_status().is_some();
                let store_needs = self.sampler.store().setup_needed;
                ui.horizontal_wrapped(|ui| {
                    let busy = self.setup_job.is_some();
                    let label = if installed { "Repair / update sensor service" } else { "Set up sensors (one admin prompt)" };
                    if ui.add_enabled(!busy, egui::Button::new(label)).on_hover_text(
                        "Installs the PawnIO driver (official signed installer, downloaded from its GitHub release and verified) if it is missing, \
                         and the small Mapulse Sensor Service. After that Mapulse reads CPU/board sensors without any prompt.").clicked() {
                        self.start_setup(false, ui.ctx());
                    }
                    if installed
                        && confirm_button(
                            ui,
                            &mut self.confirm,
                            "remove_service",
                            "Remove sensor service",
                            "Remove it? CPU and board sensors stop until set up again (admin prompt).",
                            !busy,
                        )
                    {
                        self.start_setup(true, ui.ctx());
                    }
                    if ui
                        .button("Reconnect")
                        .on_hover_text("Reconnect to the sensor service (after it was restarted or updated)")
                        .clicked()
                    {
                        self.lhm_generation += 1;
                    }
                });
                if let Some(why) = store_needs {
                    ui.label(RichText::new(format!("Needed: {why}.")).small().color(WARM));
                }
                if let Some((ok, m)) = &self.setup_msg {
                    ui.label(
                        RichText::new(m)
                            .small()
                            .color(if *ok { GOOD } else { CRIT }),
                    );
                }
            }
            #[cfg(not(windows))]
            note(
                ui,
                "Readings come from hwmon, thermal zones, GPUs, disks, network and services on this machine.",
            );
            ui.add_space(4.0);
            let store = self.sampler.store();
            for x in &store.sources {
                let col = match x.state {
                    SourceState::Active => GOOD,
                    SourceState::Waiting => WARM,
                    SourceState::Off => DIM,
                    SourceState::Unavailable => CRIT,
                };
                ui.horizontal_wrapped(|ui| {
                    widgets::status_dot(ui, col);
                    ui.label(RichText::new(x.name).strong());
                    ui.label(RichText::new(&x.detail).small().color(DIM));
                });
            }
        });
        let mut add: Option<String> = None;
        group(ui, "Virtual sensors", |ui| {
            note(
                ui,
                "Compute live sensors from formulas using @aliases (e.g. @cpu.temp, @gpu.power) or sensor IDs. Functions: min, max, avg, sum, abs, clamp, round, delta, ema, smooth, sensor(\"id\").",
            );
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if ui.button("+ Add virtual sensor").clicked() {
                    let used: Vec<String> = self
                        .cfg
                        .virtual_sensors
                        .iter()
                        .map(|v| v.id.clone())
                        .collect();
                    let slug = crate::virtual_sensors::unique_slug("custom_sensor", &used);
                    self.cfg
                        .virtual_sensors
                        .push(crate::config::VirtualSensorCfg {
                            id: slug,
                            name: "Custom Sensor".into(),
                            formula: "@cpu.temp".into(),
                            unit: "C".into(),
                            kind: None,
                            enabled: true,
                        });
                }
                ui.label(RichText::new("Templates:").small().color(DIM));
                for tpl in crate::virtual_sensors::TEMPLATES {
                    if ui.small_button(tpl.name).clicked() {
                        let used: Vec<String> = self
                            .cfg
                            .virtual_sensors
                            .iter()
                            .map(|v| v.id.clone())
                            .collect();
                        let slug = crate::virtual_sensors::unique_slug(tpl.id, &used);
                        self.cfg
                            .virtual_sensors
                            .push(crate::config::VirtualSensorCfg {
                                id: slug,
                                name: tpl.name.into(),
                                formula: tpl.formula.into(),
                                unit: tpl.unit.into(),
                                kind: None,
                                enabled: true,
                            });
                    }
                }
            });

            if self.cfg.virtual_sensors.is_empty() {
                ui.add_space(4.0);
                note(
                    ui,
                    "No virtual sensors yet. Add one above or pick a starter template.",
                );
            } else {
                ui.add_space(6.0);
                let store = self.sampler.store();
                let live_labels: Vec<Option<String>> = self
                    .cfg
                    .virtual_sensors
                    .iter()
                    .map(|v| {
                        let sid = crate::virtual_sensors::sensor_id(if v.id.trim().is_empty() {
                            &v.name
                        } else {
                            &v.id
                        });
                        store.get(&sid).map(|s| fmt_value(&self.cfg, s))
                    })
                    .collect();
                let mut remove_idx: Option<usize> = None;
                for (idx, v) in self.cfg.virtual_sensors.iter_mut().enumerate() {
                    let sid = crate::virtual_sensors::sensor_id(if v.id.trim().is_empty() {
                        &v.name
                    } else {
                        &v.id
                    });
                    let live_label = live_labels[idx].as_deref();
                    egui::Frame::NONE
                        .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 7))
                        .corner_radius(egui::CornerRadius::same(6))
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.checkbox(&mut v.enabled, "");
                                ui.add(
                                    egui::TextEdit::singleline(&mut v.name)
                                        .hint_text("Display name")
                                        .desired_width(160.0),
                                );
                                ui.label(RichText::new("Unit").small().color(DIM));
                                ui.add(
                                    egui::TextEdit::singleline(&mut v.unit)
                                        .hint_text("W / C / %")
                                        .desired_width(54.0),
                                );
                                ui.label(RichText::new(&sid).small().color(DIM));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.small_button("Delete").clicked() {
                                        remove_idx = Some(idx);
                                    }
                                    if v.enabled
                                        && store.get(&sid).is_some()
                                        && ui.small_button("+ tile").clicked()
                                    {
                                        add = Some(sid.clone());
                                    }
                                });
                            });
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Formula").small().color(DIM));
                                ui.add(
                                    egui::TextEdit::singleline(&mut v.formula)
                                        .hint_text("@cpu.power + @gpu.power")
                                        .font(egui::TextStyle::Monospace)
                                        .desired_width(ui.available_width().max(180.0)),
                                );
                            });
                            ui.add_space(3.0);
                            match crate::virtual_sensors::preview(&v.formula, &store) {
                                Ok(preview_val) => {
                                    let text = if let Some(live) = live_label {
                                        format!("Live: {live}")
                                    } else if let Some(val) = preview_val {
                                        if v.unit.trim().is_empty() {
                                            format!("Preview: {val:.2}")
                                        } else {
                                            format!("Preview: {val:.2} {}", v.unit.trim())
                                        }
                                    } else {
                                        "Waiting for referenced sensor reading...".into()
                                    };
                                    let col = if store.get(&sid).is_some() || preview_val.is_some()
                                    {
                                        GOOD
                                    } else {
                                        DIM
                                    };
                                    ui.label(RichText::new(text).small().color(col));
                                }
                                Err(err) => {
                                    ui.label(
                                        RichText::new(format!("Formula error: {err}"))
                                            .small()
                                            .color(CRIT),
                                    );
                                }
                            }
                        });
                    ui.add_space(4.0);
                }
                drop(store);
                if let Some(i) = remove_idx {
                    self.cfg.virtual_sensors.remove(i);
                }
            }
        });
        let mut reset_mm = false;
        group(ui, "All sensors", |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .hint_text("filter")
                        .desired_width(180.0),
                );
                reset_mm = ui.button("Reset min / avg / max").clicked();
            });
            let store = self.sampler.store();
            let f = self.filter.to_lowercase();
            let mut last_group = "";
            egui::Grid::new("sensors")
                .num_columns(4)
                .striped(true)
                .show(ui, |ui| {
                    for s in store.fresh() {
                        if !f.is_empty()
                            && !s.name.to_lowercase().contains(&f)
                            && !s.group.to_lowercase().contains(&f)
                        {
                            continue;
                        }
                        if s.group != last_group {
                            ui.label(RichText::new(&s.group).strong().color(ACCENT));
                            ui.label("");
                            ui.label("");
                            ui.label("");
                            ui.end_row();
                            last_group = &s.group;
                        }
                        ui.label(&s.name).on_hover_text(&s.id);
                        ui.colored_label(sensor_color(&self.cfg, s), fmt_value(&self.cfg, s));
                        ui.label(
                            RichText::new(format!(
                                "{} / {} / {}",
                                fmt_at(&self.cfg, s, s.min),
                                fmt_at(&self.cfg, s, s.avg()),
                                fmt_at(&self.cfg, s, s.max)
                            ))
                            .small()
                            .color(DIM),
                        )
                        .on_hover_text("min / avg / max since start");
                        if ui.small_button("+ tile").clicked() {
                            add = Some(s.id.clone());
                        }
                        ui.end_row();
                    }
                });
        });
        if let Some(id) = add {
            self.add_tile(TileKind::Sensor, vec![id]);
        }
        if reset_mm {
            self.sampler.store().reset_minmax();
        }
    }

    fn page_fans(&mut self, ui: &mut Ui) {
        struct View {
            id: String,
            where_: String,
            auto_name: String,
            value: String,
            detected: FanRole,
            pump_like: Option<f32>,
        }
        let (views, all_names) = {
            let store = self.sampler.store();
            let list = fans::all(&store);
            let views: Vec<View> = list
                .iter()
                .map(|s| View {
                    id: s.id.clone(),
                    where_: s.group.clone(),
                    auto_name: fans::auto_name(&store, s),
                    value: if s.kind == Kind::Control {
                        format!("{:.0}%", s.value)
                    } else {
                        format!("{:.0} rpm", s.value)
                    },
                    detected: fans::auto_role(&store, s),
                    pump_like: fans::pump_like(s),
                })
                .collect();
            let names: Vec<(String, String)> = list
                .iter()
                .map(|s| (s.id.clone(), fans::name(&self.cfg, &store, s)))
                .collect();
            (views, names)
        };
        let Config {
            fans: fcfg, tiles, ..
        } = &mut self.cfg;
        group(ui, "CPU tile", |ui| {
            row(ui, "Fan shown in the CPU tile", |ui| {
                let cur = if fcfg.cpu_fan.is_empty() {
                    "Automatic".to_string()
                } else {
                    all_names
                        .iter()
                        .find(|(i, _)| *i == fcfg.cpu_fan)
                        .map(|(_, n)| n.clone())
                        .unwrap_or_else(|| "(not present)".into())
                };
                egui::ComboBox::from_id_salt("cpu_fan")
                    .selected_text(cur)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut fcfg.cpu_fan, String::new(), "Automatic");
                        for (id, n) in &all_names {
                            ui.selectable_value(&mut fcfg.cpu_fan, id.clone(), n);
                        }
                    });
            });
            toggle(
                ui,
                &mut fcfg.pump_in_cpu_tile,
                "Show the pump in the CPU tile",
                "",
            );
        });
        group(ui, "Fans and pumps", |ui| {
            if views.is_empty() {
                note(
                    ui,
                    "No fan sensors yet. Board fans and pumps need the driver sensors (Sensors page).",
                );
                return;
            }
            let fan_tiles: Vec<(u64, String)> = tiles
                .iter()
                .filter(|t| t.kind == TileKind::Fans)
                .enumerate()
                .map(|(n, t)| {
                    (
                        t.id,
                        if t.title.is_empty() {
                            format!("Fans tile {}", n + 1)
                        } else {
                            t.title.clone()
                        },
                    )
                })
                .collect();
            let visible_ids: Vec<String> = views
                .iter()
                .filter(|v| !fcfg.get(&v.id).is_some_and(|f| f.hidden))
                .map(|v| v.id.clone())
                .collect();
            egui::ScrollArea::horizontal()
                .id_salt("fans_h")
                .show(ui, |ui| {
                    egui::Grid::new("fans_grid")
                        .num_columns(5)
                        .spacing([10.0, 8.0])
                        .striped(true)
                        .show(ui, |ui| {
                            for h in ["Show", "Sensor", "Name", "Role", "Icon"] {
                                ui.label(RichText::new(h).small().color(DIM));
                            }
                            ui.end_row();
                            for v in &views {
                                let e = fcfg.entry(&v.id);
                                let mut show = !e.hidden;
                                if ui
                                    .checkbox(&mut show, "")
                                    .on_hover_text("Show in Fans tiles")
                                    .changed()
                                {
                                    e.hidden = !show;
                                }
                                ui.vertical(|ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("{}  {}", v.auto_name, v.value))
                                                .strong(),
                                        )
                                        .wrap_mode(egui::TextWrapMode::Extend),
                                    )
                                    .on_hover_text(&v.id);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&v.where_).small().color(DIM),
                                        )
                                        .wrap_mode(egui::TextWrapMode::Extend),
                                    );
                                    if let Some(m) = v.pump_like
                                        && e.role == FanRole::Auto
                                        && v.detected != FanRole::Pump
                                    {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(format!(
                                                    "steady {m:.0} rpm: a pump?"
                                                ))
                                                .small()
                                                .color(WARM),
                                            );
                                            if ui.small_button("Mark as pump").clicked() {
                                                e.role = FanRole::Pump;
                                            }
                                        });
                                    }
                                });
                                ui.add_sized(
                                    [100.0, 20.0],
                                    egui::TextEdit::singleline(&mut e.name).hint_text(&v.auto_name),
                                );
                                let role_txt = |r: FanRole| {
                                    if r == FanRole::Auto {
                                        format!(
                                            "Auto ({})",
                                            if v.detected == FanRole::Auto {
                                                "fan"
                                            } else {
                                                v.detected.label()
                                            }
                                        )
                                    } else {
                                        r.label().to_string()
                                    }
                                };
                                egui::ComboBox::from_id_salt(("role", &v.id))
                                    .width(118.0)
                                    .selected_text(role_txt(e.role))
                                    .show_ui(ui, |ui| {
                                        for r in FanRole::ALL {
                                            ui.selectable_value(&mut e.role, r, role_txt(r));
                                        }
                                    });
                                egui::ComboBox::from_id_salt(("icon", &v.id))
                                    .width(80.0)
                                    .selected_text(e.icon.label())
                                    .show_ui(ui, |ui| {
                                        for i in FanIcon::ALL {
                                            ui.selectable_value(&mut e.icon, i, i.label());
                                        }
                                    });
                                ui.end_row();
                                if fan_tiles.len() > 1 {
                                    ui.label("");
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(RichText::new("in").small().color(DIM));
                                        for (tid, tname) in &fan_tiles {
                                            let Some(t) = tiles.iter_mut().find(|t| t.id == *tid)
                                            else {
                                                continue;
                                            };
                                            let mut on = if t.sensors.is_empty() {
                                                show
                                            } else {
                                                t.sensors.contains(&v.id)
                                            };
                                            if ui
                                                .checkbox(&mut on, RichText::new(tname).small())
                                                .changed()
                                            {
                                                if t.sensors.is_empty() {
                                                    t.sensors = visible_ids.clone();
                                                }
                                                t.sensors.retain(|x| x != &v.id);
                                                if on {
                                                    t.sensors.push(v.id.clone());
                                                }
                                            }
                                        }
                                    });
                                    ui.end_row();
                                }
                            }
                        });
                });
            fcfg.prune();
            ui.add_space(4.0);
            note(
                ui,
                "Pumps are found by name (PUMP, AIO_PUMP, W_PUMP…) and on AIO coolers; a fan header that runs at a \
                 steady high speed is suggested. Any fan can be marked as a pump.",
            );
        });
    }

    fn page_alerts(&mut self, ui: &mut Ui) {
        let hwnd = self.hwnd;
        let al = &mut self.cfg.alerts;
        group(ui, "Mode", |ui| {
            toggle(
                ui,
                &mut al.enabled,
                "Alert highlighting",
                "Calm tiles fade into the background; a tile with a problem becomes solid and glows.",
            );
            ui.add_enabled_ui(al.enabled, |ui| {
                slider(
                    ui,
                    "Calm tile opacity",
                    &mut al.calm_opacity,
                    0.05..=1.0,
                    D.alerts.calm_opacity,
                    0.0,
                    "",
                );
                toggle(ui, &mut al.glow, "Glow in the status colour", "");
                toggle(ui, &mut al.pulse, "Pulse while critical", "");
            });
        });
        group(ui, "Notifications", |ui| {
            toggle(
                ui,
                &mut al.notify,
                "Desktop notifications",
                "Send an OS notification when a sensor crosses a warning or critical threshold.",
            );
            ui.add_enabled_ui(al.notify, |ui| {
                toggle(ui, &mut al.notify_sound, "Play alert sound", "");
                toggle(
                    ui,
                    &mut al.notify_critical_only,
                    "Critical alerts only",
                    "Skip warnings and notify only on critical readings.",
                );
                slider(
                    ui,
                    "Cooldown per sensor",
                    &mut al.notify_cooldown_s,
                    10..=600,
                    D.alerts.notify_cooldown_s,
                    10.0,
                    " s",
                );
            });
            ui.horizontal(|ui| {
                if ui.button("Send test notification").clicked() {
                    crate::win::send_notification(
                        hwnd,
                        "Mapulse",
                        "Test alert notification.",
                        false,
                        al.notify_sound,
                    );
                }
            });
            note(
                ui,
                "Uses hysteresis and per-sensor cooldown to avoid repeated alerts while readings fluctuate near a threshold.",
            );
        });
        let triggers_on = al.enabled || al.notify;
        group(ui, "Triggers", |ui| {
            ui.add_enabled_ui(triggers_on, |ui| {
                slider(ui, "Unstable: rise within 5 s", &mut al.temp_rise_c, 2.0..=20.0, D.alerts.temp_rise_c, 0.5, " °C");
                slider(ui, "Fan high above", &mut al.fan_rpm_high, 800.0..=5000.0, D.alerts.fan_rpm_high, 100.0, " rpm");
                slider(ui, "Pump low below", &mut al.pump_rpm_low, 100.0..=3000.0, D.alerts.pump_rpm_low, 50.0, " rpm");
                slider(ui, "Disk low below", &mut al.disk_free_pct, 1.0..=50.0, D.alerts.disk_free_pct, 1.0, " % free");
                slider(ui, "Memory high from", &mut al.ram_pct, 50.0..=99.0, D.alerts.ram_pct, 1.0, " %");
                note(ui, "Temperatures and load use the thresholds in Appearance → Status colours. A stopped pump or CPU fan is always critical.");
            });
        });
    }

    fn page_burnin(&mut self, ui: &mut Ui) {
        let o = &mut self.cfg.oled;
        group(ui, "Mode", |ui| {
            toggle(
                ui,
                &mut o.enabled,
                "Protect OLED screens",
                "Keeps static pixels from staying bright at the same spot for hours.",
            );
        });
        ui.add_enabled_ui(o.enabled, |ui| {
            group(ui, "Pixel shift", |ui| {
                toggle(ui, &mut o.pixel_shift, "Move the layout slightly over time", "Walks a small 8-point orbit.");
                ui.add_enabled_ui(o.pixel_shift, |ui| {
                    slider(ui, "Radius", &mut o.shift_px, 1.0..=8.0, D.oled.shift_px, 1.0, " px");
                    slider(ui, "Move every", &mut o.shift_every_s, 10..=600, D.oled.shift_every_s, 10.0, " s");
                });
            });
            group(ui, "When idle", |ui| {
                slider(ui, "Dim after", &mut o.dim_after_s, 0..=1800, D.oled.dim_after_s, 10.0, " s");
                slider(ui, "Dimmed brightness", &mut o.dim_to, 0.1..=1.0, D.oled.dim_to, 0.0, "");
                slider(ui, "Fade titles & labels after", &mut o.hide_labels_after_s, 0..=3600, D.oled.hide_labels_after_s, 10.0, " s");
                note(ui, "0 = never. Idle = no mouse or keyboard over the window; moving the mouse over it wakes it up.");
            });
            group(ui, "Black", |ui| {
                toggle(ui, &mut o.pure_black, "Pure black", "Black window and tile backgrounds, no borders: unused pixels stay off.");
            });
        });
    }

    fn page_behavior(&mut self, ui: &mut Ui) {
        let b = &mut self.cfg.behavior;
        group(ui, "Updates", |ui| {
            slider(
                ui,
                "Refresh every",
                &mut b.refresh_ms,
                250..=5000,
                D.behavior.refresh_ms,
                250.0,
                " ms",
            );
            slider(
                ui,
                "Animation",
                &mut b.anim_fps,
                0..=60,
                D.behavior.anim_fps,
                1.0,
                " fps",
            );
            slider(
                ui,
                "Smooth value changes",
                &mut b.smooth_ms,
                0..=1000,
                D.behavior.smooth_ms,
                50.0,
                " ms",
            );
            row(ui, "Graph history", |ui| {
                for &(secs, label) in &[
                    (60u32, "1 min"),
                    (300, "5 min"),
                    (900, "15 min"),
                    (3600, "1 hour"),
                ] {
                    ui.selectable_value(&mut b.history_secs, secs, label);
                }
            });
            note(
                ui,
                "0 fps = fans don't spin. Longer graph windows downsample into fixed buckets so memory and CPU stay constant. While hidden or minimized Mapulse reads no sensors and draws nothing.",
            );
        });
        let log = &mut self.cfg.logging;
        let mut reset_stats = false;
        group(ui, "Sensor logging", |ui| {
            toggle(
                ui,
                &mut log.enabled,
                "Log sensor readings to file",
                "Off by default (zero overhead). Writes daily files with automatic size rotation.",
            );
            ui.add_enabled_ui(log.enabled, |ui| {
                row(ui, "Format", |ui| {
                    ui.selectable_value(
                        &mut log.format,
                        crate::config::LogFormat::Csv,
                        crate::config::LogFormat::Csv.label(),
                    );
                    ui.selectable_value(
                        &mut log.format,
                        crate::config::LogFormat::Jsonl,
                        crate::config::LogFormat::Jsonl.label(),
                    );
                });
                slider(
                    ui,
                    "Log interval",
                    &mut log.interval_s,
                    1..=300,
                    D.logging.interval_s,
                    1.0,
                    " s",
                );
                slider(
                    ui,
                    "Max file size",
                    &mut log.max_mb,
                    1..=200,
                    D.logging.max_mb,
                    1.0,
                    " MB",
                );
            });
            let dir = crate::config::log_dir(log);
            ui.horizontal(|ui| {
                if ui.button("Open log folder").clicked() {
                    let _ = std::fs::create_dir_all(&dir);
                    crate::win::open_dir(&dir);
                }
                if ui.button("Reset session min / avg / max").clicked() {
                    reset_stats = true;
                }
            });
            note(
                ui,
                &format!(
                    "Folder: {} — CSV logs key sensors; JSON Lines also includes session min, avg and max.",
                    dir.display()
                ),
            );
        });
        if reset_stats {
            self.sampler.store().reset_minmax();
        }
        let mut web_retry = false;
        let web_status = self.web.status().clone();
        let web_local_url = self.web.local_url();
        let web_lan_url = self.web.lan_url();
        let web_cfg = &mut self.cfg.web;
        group(ui, "Local web dashboard", |ui| {
            toggle(
                ui,
                &mut web_cfg.enabled,
                "Local web dashboard",
                "Read-only live telemetry page for a phone, tablet or second screen. Off = zero threads and zero sockets.",
            );
            ui.add_enabled_ui(web_cfg.enabled, |ui| {
                row(ui, "Bind address", |ui| {
                    let is_local = web_cfg.normalized_bind() == "127.0.0.1";
                    let is_lan = web_cfg.normalized_bind() == "0.0.0.0";
                    if ui
                        .selectable_label(is_local, "Local only (127.0.0.1)")
                        .clicked()
                    {
                        web_cfg.bind = "127.0.0.1".into();
                    }
                    if ui.selectable_label(is_lan, "LAN (0.0.0.0)").clicked() {
                        web_cfg.bind = "0.0.0.0".into();
                    }
                });
                row(ui, "Port", |ui| {
                    let mut port = web_cfg.clamped_port();
                    if ui
                        .add(egui::DragValue::new(&mut port).range(1024..=65535).speed(1))
                        .changed()
                    {
                        web_cfg.port = port;
                    }
                    if web_cfg.port != D.web.port && ui.small_button("Default").clicked() {
                        web_cfg.port = D.web.port;
                    }
                });
                slider(
                    ui,
                    "Push interval",
                    &mut web_cfg.refresh_ms,
                    250..=10_000,
                    D.web.refresh_ms,
                    250.0,
                    " ms",
                );
            });
            match &web_status {
                crate::web::WebStatus::Listening { .. } => {
                    ui.horizontal_wrapped(|ui| {
                        if let Some(url) = &web_local_url {
                            ui.label(
                                RichText::new(format!("Listening: {url}"))
                                    .small()
                                    .color(Color32::from_rgb(74, 222, 128)),
                            );
                            if ui.button("Open in browser").clicked() {
                                crate::win::open_url(url);
                            }
                        }
                    });
                    if let Some(lan) = &web_lan_url {
                        note(
                            ui,
                            &format!("LAN URL (open on another device on your network): {lan}"),
                        );
                    } else if web_cfg.normalized_bind() == "0.0.0.0" {
                        note(
                            ui,
                            "Bound to 0.0.0.0 - open this computer's LAN IP with the port above from another device.",
                        );
                    }
                }
                crate::web::WebStatus::Error(err) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(err)
                                .small()
                                .color(Color32::from_rgb(248, 113, 113)),
                        );
                        if ui.button("Retry").clicked() {
                            web_retry = true;
                        }
                    });
                }
                crate::web::WebStatus::Stopped => {
                    note(
                        ui,
                        "Stopped. Exposes read-only endpoints only (/, /api/sensors, /api/events, /health).",
                    );
                }
            }
        });
        if web_retry {
            self.web.retry();
        }
        group(ui, "Tray & startup", |ui| {
            toggle(
                ui,
                &mut b.close_to_tray,
                "Close button hides to the tray",
                "",
            );
            toggle(
                ui,
                &mut b.minimize_to_tray,
                "Minimize hides to the tray",
                "",
            );
            toggle(ui, &mut b.start_hidden, "Start hidden in the tray", "");
            #[cfg(windows)]
            toggle(
                ui,
                &mut self.cfg.appearance.show_in_taskbar,
                "Show in taskbar",
                "Off = tray icon only (in the hidden icons area), no taskbar button or Alt-Tab entry. Same switch as in Appearance.",
            );
            toggle(
                ui,
                &mut b.confirm_remove,
                "Ask before removing a tile",
                "Removed tiles can always be restored with Undo (Ctrl+Z).",
            );
            let mut auto = self.autostart;
            if toggle(
                ui,
                &mut auto,
                if cfg!(windows) {
                    "Start with Windows"
                } else {
                    "Start with the session"
                },
                if cfg!(windows) {
                    "Honours Start hidden. Turning this on again re-enables it if Windows stopped launching Mapulse."
                } else {
                    "Honours Start hidden. Adds Mapulse to this session's autostart."
                },
            ) {
                crate::win::set_autostart(auto);
                self.autostart = crate::win::autostart_enabled();
            }
        });
        let sv = &mut self.cfg.saver;
        #[cfg(not(windows))]
        {
            let _ = sv;
            group(ui, "Screensaver", |ui| {
                note(
                    ui,
                    "Install the idle stats screen with mapulse --install-screensaver. While Mapulse is hidden it reads no sensors.",
                );
            });
        }
        #[cfg(windows)]
        group(ui, "Screensaver", |ui| {
            let mut on = crate::scr::installed_cached();
            if toggle(
                ui,
                &mut on,
                "Use as Windows screensaver",
                "Shows the stats full screen after the idle time; any key or mouse move closes it. Per user, no admin; turning it off restores your previous screensaver. Windows lists it as \"mapulse\" in its screensaver settings once this is on.",
            ) {
                crate::scr::set(on, sv.idle_s);
            }
            let mut mins = (sv.idle_s / 60).max(1);
            ui.horizontal(|ui| {
                ui.label("Wait");
                if ui
                    .add(
                        egui::DragValue::new(&mut mins)
                            .range(1..=600)
                            .suffix(" min"),
                    )
                    .changed()
                {
                    sv.idle_s = mins * 60;
                    if on {
                        crate::scr::set(true, sv.idle_s);
                    }
                }
            });
            if on && ui.button("Open Windows screensaver settings").clicked() {
                crate::scr::open_settings();
            }
            if let Some(e) = crate::scr::last_error() {
                ui.label(RichText::new(e).small().color(CRIT));
            }
        });
        let b = &mut self.cfg.behavior;
        group(ui, "Hotkey", |ui| {
            row(ui, "Show / hide", |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut b.hotkey)
                        .desired_width(140.0)
                        .hint_text("off"),
                );
            });
            note(
                ui,
                if cfg!(windows) {
                    "Works from anywhere, e.g. Ctrl+Alt+M or Win+Shift+F9. Empty = off."
                } else {
                    "The combo is saved and used on Windows. Empty = off."
                },
            );
            #[cfg(windows)]
            if !self.hotkey_ok && !b.hotkey.trim().is_empty() {
                ui.label(
                    RichText::new("Not active: not a valid combination, or another app uses it.")
                        .small()
                        .color(CRIT),
                );
            }
        });
    }

    fn page_about(&mut self, ui: &mut Ui) {
        group(ui, "Mapulse", |ui| {
            ui.label(RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION"))).color(TEXT));
            note(
                ui,
                "Made by Timofey (Mapagmataas). Mapulse and PocketCam are the two desktop tools.",
            );
            ui.add_space(6.0);
            ui.columns(2, |cols| {
                if site_card(
                    &mut cols[0],
                    "You are here",
                    "Mapulse",
                    "Temps, fans, load and UPS, in tiles. Windows and Linux.",
                ) {
                    crate::win::open_url("https://pulse.ma.cyou/");
                }
                if site_card(
                    &mut cols[1],
                    "Also by Timofey",
                    "PocketCam",
                    "A phone used as a Windows webcam. Scan a QR. Nothing to install on the phone.",
                ) {
                    crate::win::open_url("https://pocketcam.ma.cyou/");
                }
            });
            ui.add_space(6.0);
            note(ui, &format!("Config: {}", crate::config::path().display()));
            ui.horizontal(|ui| {
                if ui
                    .button("Open config folder")
                    .on_hover_text("Open the folder with config.toml")
                    .clicked()
                {
                    crate::win::open_dir(&crate::config::dir());
                }
                if ui.button("Show the welcome screen").clicked() {
                    self.welcome = true;
                    self.settings_page = Page::Presets;
                }
            });
        });
        group(ui, "Updates", crate::update::ui);
        group(ui, "Keyboard shortcuts", |ui| {
            let keys: [(&str, &str); 11] = [
                (
                    "Ctrl+Alt+M",
                    if cfg!(windows) {
                        "Show / hide Mapulse from anywhere (set in Behavior)"
                    } else {
                        "Show / hide combo, kept for Windows (set in Behavior)"
                    },
                ),
                ("Ctrl+E", "Edit layout on / off"),
                ("Ctrl+,", "Open Settings"),
                ("Ctrl+Z / Ctrl+Y", "Undo / redo layout changes"),
                ("Click", "Select a tile (edit mode)"),
                ("Arrow keys", "Move the selected tile"),
                ("Shift+Arrow keys", "Resize the selected tile"),
                ("Del", "Remove the selected tile"),
                ("Ctrl+D", "Duplicate the selected tile"),
                ("Enter / Double-click", "Edit a tile"),
                ("Esc", "Deselect, then leave edit mode"),
            ];
            egui::Grid::new("keys")
                .num_columns(2)
                .spacing([18.0, 4.0])
                .show(ui, |ui| {
                    for (k, what) in keys {
                        keycap(ui, k);
                        ui.label(RichText::new(what).color(DIM));
                        ui.end_row();
                    }
                });
            note(ui, "Ctrl+F searches Settings.");
        });
        group(ui, "Reset", |ui| {
            ui.horizontal(|ui| {
                if confirm_button(
                    ui,
                    &mut self.confirm,
                    "reset_all",
                    "Reset all settings",
                    "Reset everything, including fan names and sensor sources?",
                    true,
                ) {
                    self.undo = Some((LookCfg::capture(&self.cfg), self.cfg.look.clone()));
                    self.checkpoint();
                    self.cfg = Config::fresh();
                }
            });
            note(
                ui,
                "Back to the Dashboard preset with default sources and fans.",
            );
        });
    }
}

pub(crate) fn fmt_at(cfg: &Config, s: &crate::sensors::Sensor, v: f32) -> String {
    let mut x = s.clone();
    x.value = v;
    fmt_value(cfg, &x)
}

// ------------------------------------------------------------ user presets

/// State of the "Your presets" section on Settings → Presets.
#[derive(Default)]
pub struct UserPresetsUi {
    /// read from the presets folder on first use
    pub(super) list: Option<Vec<UserPreset>>,
    name: String,
    /// slug being renamed, and the name typed so far
    rename: Option<(String, String)>,
    msg: Option<(bool, String)>,
    /// an open file dialog: Some(text) = saving that text, None = importing
    dialog: Option<(
        Option<String>,
        std::sync::mpsc::Receiver<userpresets::Picked>,
    )>,
}

impl UserPresetsUi {
    pub(super) fn list(&mut self) -> &mut Vec<UserPreset> {
        self.list.get_or_insert_with(userpresets::load_all)
    }
}

fn user_desc(p: &UserPreset) -> String {
    if p.cfg.w > 0.0 && p.cfg.h > 0.0 {
        format!("Your preset, {:.0} × {:.0} window.", p.cfg.w, p.cfg.h)
    } else {
        "Your preset.".into()
    }
}

impl MapulseApp {
    fn user_presets(&mut self, ui: &mut Ui) {
        let ctx = self.main_ctx.clone();
        // a file dialog answered
        if let Some((save, rx)) = &self.up.dialog {
            match rx.try_recv() {
                Ok(r) => {
                    let save = save.clone();
                    self.up.dialog = None;
                    self.dialog_done(save, r);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(250));
                }
                Err(_) => self.up.dialog = None,
            }
        }
        // preset files dropped on the Settings window
        let dropped: Vec<std::path::PathBuf> = ui.ctx().input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        for p in dropped {
            self.import_file(&p);
        }

        ui.add_space(20.0);
        ui.separator();
        ui.add_space(8.0);
        ui.label(RichText::new("Your presets").size(16.0).color(TEXT));
        note(
            ui,
            "Save the current setup (layout, style and modes) as your own preset, then share it as a file or a short code.",
        );
        ui.add_space(6.0);

        let list = self.up.list().clone();
        let mut pick: Option<UserPreset> = None;
        let mut del: Option<UserPreset> = None;
        let mut code: Option<UserPreset> = None;
        let mut file: Option<UserPreset> = None;
        let mut renamed: Option<Option<(UserPreset, String)>> = None;
        if !list.is_empty() {
            let h = list
                .iter()
                .map(|p| card_height(ui, &user_desc(p), &p.cfg))
                .fold(0.0, f32::max);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(10.0, 12.0);
                for p in &list {
                    ui.vertical(|ui| {
                        ui.set_width(CARD_W);
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        let active = self.cfg.look == p.id();
                        if look_card(ui, &p.name, &user_desc(p), &p.cfg, active, h) {
                            pick = Some(p.clone());
                        }
                        if let Some((slug, new)) = &mut self.up.rename
                            && *slug == p.slug
                        {
                            ui.horizontal(|ui| {
                                let r = ui.add(
                                    egui::TextEdit::singleline(new)
                                        .desired_width(100.0)
                                        .char_limit(48),
                                );
                                let enter =
                                    r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                if ui.button("OK").clicked() || enter {
                                    renamed = Some(Some((p.clone(), new.clone())));
                                }
                                if ui.button("Cancel").clicked() {
                                    renamed = Some(None);
                                }
                            });
                        } else {
                            ui.horizontal_wrapped(|ui| {
                                ui.menu_button("Share", |ui| {
                                    if ui
                                        .button("Copy share code")
                                        .on_hover_text("A short text to paste in a chat")
                                        .clicked()
                                    {
                                        code = Some(p.clone());
                                        ui.close();
                                    }
                                    if ui.button("Save as file…").clicked() {
                                        file = Some(p.clone());
                                        ui.close();
                                    }
                                });
                                if ui.button("Rename").clicked() {
                                    self.up.rename = Some((p.slug.clone(), p.name.clone()));
                                }
                                let key = format!("del_user:{}", p.slug);
                                if confirm_button(
                                    ui,
                                    &mut self.confirm,
                                    &key,
                                    "Delete",
                                    "Delete?",
                                    true,
                                ) {
                                    del = Some(p.clone());
                                }
                            });
                        }
                    });
                }
            });
            ui.add_space(8.0);
        }

        let mut save: Option<String> = None;
        let mut paste = false;
        ui.horizontal(|ui| {
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.up.name)
                    .desired_width(180.0)
                    .char_limit(48)
                    .hint_text("Preset name"),
            );
            let name = self.up.name.trim().to_owned();
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui
                .add_enabled(!name.is_empty(), egui::Button::new("Save current setup"))
                .on_hover_text("Layout, style and modes. A preset with the same name is replaced.")
                .clicked()
                || enter)
                && !name.is_empty()
            {
                save = Some(name);
            }
        });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.up.dialog.is_none(), egui::Button::new("Import file…"))
                .clicked()
            {
                self.up.dialog = Some((None, userpresets::pick_file(None)));
            }
            if ui
                .button("Paste code")
                .on_hover_text("Import a share code from the clipboard")
                .clicked()
            {
                paste = true;
            }
            if ui
                .button("Open folder")
                .on_hover_text("Preset files put here show up the next time Settings opens")
                .clicked()
            {
                let d = userpresets::dir();
                let _ = std::fs::create_dir_all(&d);
                crate::win::open_dir(&d);
            }
        });
        #[cfg(windows)]
        note(
            ui,
            "You can also drop a .mapulse-preset file on this window.",
        );
        if let Some((ok, m)) = &self.up.msg {
            ui.label(
                RichText::new(m)
                    .small()
                    .color(if *ok { GOOD } else { CRIT }),
            );
        }

        if let Some(p) = pick {
            self.switch_look(&ctx, p.cfg.clone(), p.id());
            self.show_toast(format!("Preset \"{}\" applied", p.name), false);
        }
        if let Some(r) = renamed {
            self.up.rename = None;
            if let Some((mut p, new)) = r
                && !new.trim().is_empty()
            {
                p.name = new.trim().to_owned();
                self.up.msg = Some(match userpresets::write(&p) {
                    Ok(()) => (true, format!("Renamed to \"{}\".", p.name)),
                    Err(e) => (false, format!("Could not rename: {e}")),
                });
                self.up.list = None;
            }
        }
        if let Some(p) = del {
            self.up.msg = Some(match userpresets::delete(&p) {
                Ok(()) => (true, format!("Deleted \"{}\".", p.name)),
                Err(e) => (false, format!("Could not delete: {e}")),
            });
            if self.cfg.look == p.id() {
                self.cfg.look.clear();
            }
            self.up.list = None;
        }
        if let Some(p) = code {
            let c = userpresets::to_code(&p.name, &p.cfg);
            self.up.msg = Some(if userpresets::clip_set(&c) {
                (
                    true,
                    format!(
                        "Share code for \"{}\" copied ({} characters). Others import it with Paste code.",
                        p.name,
                        c.len()
                    ),
                )
            } else {
                (
                    false,
                    "No clipboard tool found (wl-clipboard, xclip or xsel). Save as file instead."
                        .into(),
                )
            });
        }
        if let Some(p) = file
            && self.up.dialog.is_none()
        {
            let text = userpresets::to_text(&p.name, &p.cfg);
            let name = format!("{}.{}", p.slug, userpresets::EXT);
            self.up.dialog = Some((Some(text), userpresets::pick_file(Some(name))));
        }
        if let Some(name) = save {
            let mut lc = LookCfg::capture(&self.cfg);
            userpresets::make_portable(&mut lc, &self.sampler.store());
            let list = self.up.list().clone();
            self.up.msg = Some(match userpresets::save(&name, &lc, &list) {
                Ok(p) => {
                    self.up.name.clear();
                    (true, format!("Saved \"{}\".", p.name))
                }
                Err(e) => (false, format!("Could not save: {e}")),
            });
            self.up.list = None;
        }
        if paste {
            match userpresets::clip_get() {
                Some(t) => self.import_text(&t),
                None => {
                    self.up.msg = Some((
                        false,
                        "Could not read the clipboard (on Linux this needs wl-clipboard, xclip or xsel). Import a file instead.".into(),
                    ))
                }
            }
        }
    }

    fn dialog_done(&mut self, save: Option<String>, r: userpresets::Picked) {
        match (r, save) {
            (Err(()), _) => {
                self.up.msg = Some((
                    false,
                    "No file dialog found (zenity or kdialog). Use Open folder or a share code instead.".into(),
                ))
            }
            (Ok(None), _) => {}
            (Ok(Some(path)), Some(text)) => {
                self.up.msg = Some(match std::fs::write(&path, text) {
                    Ok(()) => (true, format!("Saved {}", path.display())),
                    Err(e) => (false, format!("Could not save the file: {e}")),
                });
            }
            (Ok(Some(path)), None) => self.import_file(&path),
        }
    }

    fn import_file(&mut self, path: &std::path::Path) {
        match userpresets::read_file(path) {
            Some((name, cfg)) => self.import(name, cfg),
            None => {
                self.up.msg = Some((
                    false,
                    format!(
                        "{} is not a Mapulse preset.",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    ),
                ))
            }
        }
    }

    fn import_text(&mut self, text: &str) {
        match userpresets::parse_any(text) {
            Some((name, cfg)) => self.import(name, cfg),
            None => {
                self.up.msg = Some((false, "The clipboard holds no Mapulse share code.".into()))
            }
        }
    }

    /// Add an imported preset to the list (never replacing one of the same
    /// name) without applying it.
    fn import(&mut self, name: String, cfg: LookCfg) {
        let list = self.up.list().clone();
        let mut n = name.clone();
        let mut i = 2;
        while list.iter().any(|p| p.name.eq_ignore_ascii_case(&n)) {
            n = format!("{name} ({i})");
            i += 1;
        }
        self.up.msg = Some(match userpresets::save(&n, &cfg, &list) {
            Ok(p) => (
                true,
                format!("Imported \"{}\". Click its card to apply it.", p.name),
            ),
            Err(e) => (false, format!("Could not import: {e}")),
        });
        self.up.list = None;
    }
}
