//! Built-in Audio tile: clickable & draggable volume slider, live audio waves
//! (when vertical height allows), adaptive Out/In device selectors with floating
//! dropdowns, and - / Mute / + controls.

use crate::audio::{AudioCfg, WAVE_LEN, clamp_step};
use crate::layout::Tile;
use crate::theme::{self, *};
use crate::tiles::Ctx;
use egui::{Align2, Color32, Id, Painter, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const DRAG_SEND_INTERVAL: Duration = Duration::from_millis(25);

/// Compute a clamped `0.0..=1.0` slider fraction from a pointer X coordinate.
pub fn slider_frac(pointer_x: f32, bar_left: f32, bar_width: f32) -> f32 {
    if bar_width <= 0.0 || !pointer_x.is_finite() || !bar_left.is_finite() {
        return 0.0;
    }
    ((pointer_x - bar_left) / bar_width).clamp(0.0, 1.0)
}

/// True when there is enough vertical room to stack `count` selector pills on
/// separate full-width lines instead of squeezing them onto one row.
pub fn stack_selectors(count: usize, avail_h: f32, pill_h: f32, gap: f32) -> bool {
    if count <= 1 {
        return false;
    }
    let needed = count as f32 * pill_h + (count - 1) as f32 * gap + 4.0;
    avail_h >= needed
}

/// True when the remaining vertical space between the volume slider and bottom
/// controls is tall enough to render live audio waves cleanly.
pub fn show_waves(avail_h: f32, k: f32) -> bool {
    avail_h >= 22.0 * k
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BtnAction {
    VolDown,
    ToggleMute,
    VolUp,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SelectKind {
    Output,
    Input,
}

#[derive(Clone)]
enum Hit {
    Slider {
        tile_id: u64,
        bar_rect: Rect,
        hit_rect: Rect,
    },
    Button {
        tile_id: u64,
        action: BtnAction,
        rect: Rect,
    },
    Select {
        tile_id: u64,
        kind: SelectKind,
        rect: Rect,
        selected: usize,
        options: Vec<(String, String)>,
    },
}

#[derive(Clone)]
struct OpenSelect {
    tile_id: u64,
    kind: SelectKind,
    anchor: Rect,
    selected: usize,
    options: Vec<(String, String)>,
    accent: Color32,
}

#[derive(Default)]
struct UiState {
    hits: Vec<Hit>,
    open_select: Option<OpenSelect>,
    hovered_slider: Option<u64>,
    dragging_slider: Option<u64>,
    last_drag_send: Option<Instant>,
    last_drag_frac: Option<f32>,
    accent: Option<Color32>,
}

static UI_STATE: OnceLock<Mutex<UiState>> = OnceLock::new();

fn state() -> std::sync::MutexGuard<'static, UiState> {
    UI_STATE
        .get_or_init(|| Mutex::new(UiState::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Paint the built-in Audio tile.
pub fn audio(p: &Painter, body: Rect, t: &Tile, c: &mut Ctx) -> Option<String> {
    let k = c.k;
    let d = &c.design;
    let snap = crate::audio::snap();
    let cfg = &c.cfg.audio;

    let (is_slider_active, open_kind) = {
        let mut st = state();
        st.accent = Some(d.accent);
        let active = st.hovered_slider == Some(t.id) || st.dragging_slider == Some(t.id);
        let open = st
            .open_select
            .as_ref()
            .filter(|o| o.tile_id == t.id)
            .map(|o| o.kind);
        (active, open)
    };

    let x = body.left();
    let w = body.width().max(24.0);
    let mut y = body.top();
    let mut bottom = body.bottom();

    // Compact header row when global tile titles are off (matches the user's
    // borderless/transparent dashboard look cleanly without duplicating titles
    // when tile_titles is enabled).
    if !c.cfg.appearance.tile_titles && bottom - y >= 52.0 * k {
        let hdr_h = 20.0 * k;
        let dot_r = (4.2 * k).clamp(3.0, 6.0);
        let dot_col = if !snap.available {
            d.dim
        } else if snap.muted {
            d.warm
        } else {
            d.good
        };
        let cy = y + hdr_h * 0.5;
        p.circle_filled(pos2(x + dot_r + 1.0, cy), dot_r, dot_col);
        let title = if t.title.is_empty() {
            "Audio"
        } else {
            t.title.as_str()
        };
        crate::widgets::text_fit(
            p,
            pos2(x + dot_r * 2.0 + 7.0 * k, cy),
            Align2::LEFT_CENTER,
            title,
            ui_font(14.0 * k),
            TEXT,
            (w - dot_r * 2.0 - 10.0 * k).max(12.0),
        );
        y += hdr_h + 4.0 * k;
    }

    if !snap.available {
        let note = if snap.status_note.is_empty() {
            "Audio unavailable"
        } else {
            snap.status_note.as_str()
        };
        crate::widgets::text_fit(
            p,
            pos2(x, y + 10.0 * k),
            Align2::LEFT_CENTER,
            note,
            ui_font(12.0 * k),
            d.dim,
            w,
        );
        return None;
    }

    // ---- Volume header + clickable/draggable slider ------------------------
    let vol_hdr_h = 16.0 * k;
    let bar_h = (6.5 * k).clamp(5.0, 10.0);
    let val_text = if snap.muted {
        "Muted".to_string()
    } else {
        format!("{}%", snap.volume_pct)
    };
    let val_col = if snap.muted { d.warm } else { TEXT };
    let hcy = y + vol_hdr_h * 0.5;
    let vr = crate::widgets::text(
        p,
        pos2(body.right(), hcy),
        Align2::RIGHT_CENTER,
        &val_text,
        num_font(12.5 * k),
        val_col,
    );
    crate::widgets::text_fit(
        p,
        pos2(x, hcy),
        Align2::LEFT_CENTER,
        "Volume",
        ui_font(11.5 * k),
        d.dim,
        (vr.left() - x - 6.0).max(8.0),
    );

    let bar_rect = Rect::from_min_size(pos2(x, y + vol_hdr_h + 2.0 * k), vec2(w, bar_h));
    let bar_col = if snap.muted { d.dim } else { d.good };
    let frac = snap.volume.clamp(0.0, 1.0);
    crate::widgets::bar_for(p, bar_rect, frac, bar_col, d);

    // Subtle thumb indicator on hover or active drag.
    if is_slider_active {
        let tx = bar_rect.left() + frac * bar_rect.width();
        let ty = bar_rect.center().y;
        let thumb_r = (bar_h * 0.85).clamp(4.5, 7.5);
        p.circle_filled(pos2(tx, ty), thumb_r, bar_col);
        p.circle_stroke(
            pos2(tx, ty),
            thumb_r,
            Stroke::new(1.5, Color32::from_white_alpha(220)),
        );
    }

    let hit_h = (bar_h + 16.0 * k).max(22.0 * k);
    let hit_rect = Rect::from_center_size(bar_rect.center(), vec2(w, hit_h));
    let y_after_slider = bar_rect.bottom() + 4.0 * k;

    let mut frame_hits: Vec<Hit> = Vec::with_capacity(6);
    frame_hits.push(Hit::Slider {
        tile_id: t.id,
        bar_rect,
        hit_rect,
    });

    // ---- Bottom row: - / Mute / + buttons ----------------------------------
    let btn_h = (26.0 * k).clamp(20.0, 34.0);
    let gap = 6.0 * k;
    if bottom - y_after_slider >= btn_h + 4.0 {
        let btn_top = bottom - btn_h;
        let buttons = [
            ("-", BtnAction::VolDown),
            (
                if snap.muted { "Unmute" } else { "Mute" },
                BtnAction::ToggleMute,
            ),
            ("+", BtnAction::VolUp),
        ];
        let bw = (w - gap * 2.0) / 3.0;
        let btn_rad = (7.0 * k).min(btn_h * 0.35);
        for (i, (label, action)) in buttons.iter().enumerate() {
            let r = Rect::from_min_size(pos2(x + i as f32 * (bw + gap), btn_top), vec2(bw, btn_h));
            let is_muted_btn = *action == BtnAction::ToggleMute && snap.muted;
            let fill = if is_muted_btn {
                d.warm.gamma_multiply(0.22)
            } else {
                Color32::from_white_alpha(15)
            };
            let stroke_col = if is_muted_btn {
                d.warm.gamma_multiply(0.65)
            } else {
                Color32::from_white_alpha(26)
            };
            p.rect_filled(r, btn_rad, fill);
            p.rect_stroke(r, btn_rad, Stroke::new(1.0, stroke_col), StrokeKind::Inside);
            crate::widgets::text_fit(
                p,
                r.center(),
                Align2::CENTER_CENTER,
                label,
                ui_font(12.0 * k),
                if is_muted_btn { d.warm } else { TEXT },
                (bw - 8.0).max(8.0),
            );
            frame_hits.push(Hit::Button {
                tile_id: t.id,
                action: *action,
                rect: r,
            });
        }
        bottom = btn_top - gap;
    }

    // ---- Device selectors (Out / In) with adaptive vertical stacking -------
    type SelectorSpec<'a> = (SelectKind, &'a str, usize, Vec<(String, String)>);
    let mut selectors: Vec<SelectorSpec<'_>> = Vec::new();
    if cfg.show_output && !snap.output_devices.is_empty() {
        let sel = snap
            .output_devices
            .iter()
            .position(|dev| dev.is_default)
            .unwrap_or(0);
        let opts = snap
            .output_devices
            .iter()
            .map(|dev| (dev.id.clone(), dev.name.clone()))
            .collect();
        selectors.push((SelectKind::Output, "Out", sel, opts));
    }
    if cfg.show_input && !snap.input_devices.is_empty() {
        let sel = snap
            .input_devices
            .iter()
            .position(|dev| dev.is_default)
            .unwrap_or(0);
        let opts = snap
            .input_devices
            .iter()
            .map(|dev| (dev.id.clone(), dev.name.clone()))
            .collect();
        selectors.push((SelectKind::Input, "In", sel, opts));
    }

    if !selectors.is_empty() {
        let pill_h = (25.0 * k).clamp(20.0, 32.0);
        let pill_gap = 5.0 * k;
        let avail_for_sel = bottom - y_after_slider;
        if avail_for_sel >= pill_h + 2.0 {
            let stacked = stack_selectors(selectors.len(), avail_for_sel, pill_h, pill_gap);
            let total_h = if stacked {
                selectors.len() as f32 * pill_h + (selectors.len() - 1) as f32 * pill_gap
            } else {
                pill_h
            };
            let sel_top = bottom - total_h;
            let pill_rad = (6.0 * k).min(pill_h * 0.35);

            let sel_count = selectors.len();
            for (i, (kind, prefix, sel_idx, options)) in selectors.into_iter().enumerate() {
                let r = if stacked || sel_count == 1 {
                    Rect::from_min_size(
                        pos2(x, sel_top + i as f32 * (pill_h + pill_gap)),
                        vec2(w, pill_h),
                    )
                } else {
                    let n = sel_count as f32;
                    let pw = (w - pill_gap * (n - 1.0)) / n;
                    Rect::from_min_size(
                        pos2(x + i as f32 * (pw + pill_gap), sel_top),
                        vec2(pw, pill_h),
                    )
                };
                let is_open = open_kind == Some(kind);
                let fill = if is_open {
                    Color32::from_white_alpha(22)
                } else {
                    Color32::from_white_alpha(10)
                };
                let stroke_col = if is_open {
                    d.accent.gamma_multiply(0.8)
                } else {
                    Color32::from_white_alpha(30)
                };
                p.rect_filled(r, pill_rad, fill);
                p.rect_stroke(
                    r,
                    pill_rad,
                    Stroke::new(1.0, stroke_col),
                    StrokeKind::Inside,
                );

                let current = options
                    .get(sel_idx)
                    .map(|(_, label)| label.as_str())
                    .unwrap_or("None");
                let text = format!("{prefix}: {current}");
                let chev_space = 18.0 * k;
                crate::widgets::text_fit(
                    p,
                    pos2(r.left() + 8.0 * k, r.center().y),
                    Align2::LEFT_CENTER,
                    &text,
                    ui_font(11.5 * k),
                    TEXT,
                    (r.width() - chev_space - 10.0 * k).max(12.0),
                );

                // Small chevron on the right
                let cx = r.right() - 10.0 * k;
                let cy = r.center().y;
                let cd = 3.2 * k;
                let chev_stroke = Stroke::new(1.3, d.dim);
                if is_open {
                    p.line_segment(
                        [pos2(cx - cd, cy + cd * 0.45), pos2(cx, cy - cd * 0.55)],
                        chev_stroke,
                    );
                    p.line_segment(
                        [pos2(cx, cy - cd * 0.55), pos2(cx + cd, cy + cd * 0.45)],
                        chev_stroke,
                    );
                } else {
                    p.line_segment(
                        [pos2(cx - cd, cy - cd * 0.45), pos2(cx, cy + cd * 0.55)],
                        chev_stroke,
                    );
                    p.line_segment(
                        [pos2(cx, cy + cd * 0.55), pos2(cx + cd, cy - cd * 0.45)],
                        chev_stroke,
                    );
                }

                frame_hits.push(Hit::Select {
                    tile_id: t.id,
                    kind,
                    rect: r,
                    selected: sel_idx,
                    options,
                });
            }
            bottom = sel_top - gap;
        }
    }

    // ---- Live audio waves (only when vertical room allows) -----------------
    let wave_top = y_after_slider + 4.0 * k;
    let wave_bottom = bottom - 2.0 * k;
    let wave_h = wave_bottom - wave_top;
    if show_waves(wave_h, k) {
        crate::audio::set_want_meter(true);
        let wave_rect = Rect::from_min_max(pos2(x, wave_top), pos2(body.right(), wave_bottom));
        paint_waves(p, wave_rect, &snap.wave, snap.muted, d, k);
        if snap.wave_active && !snap.muted {
            c.anim.animating = true;
        }
    }

    state().hits.extend(frame_hits);
    None
}

fn paint_waves(
    p: &Painter,
    rect: Rect,
    samples: &[f32; WAVE_LEN],
    muted: bool,
    d: &theme::DesignTokens,
    k: f32,
) {
    let mid_y = rect.center().y;
    let max_half_h = (rect.height() * 0.46).max(4.0);

    // Subtle center baseline
    p.line_segment(
        [pos2(rect.left(), mid_y), pos2(rect.right(), mid_y)],
        Stroke::new(1.0, Color32::from_white_alpha(18)),
    );

    let bar_w = (3.0 * k).clamp(2.0, 5.0);
    let gap = (2.0 * k).clamp(1.5, 4.0);
    let step = bar_w + gap;
    let count = (((rect.width() + gap) / step).floor() as usize).clamp(8, WAVE_LEN);
    let used_w = count as f32 * bar_w + (count.saturating_sub(1) as f32) * gap;
    let start_x = rect.left() + (rect.width() - used_w) * 0.5;
    let offset = WAVE_LEN - count;

    let idle_col = d.dim.gamma_multiply(0.32);

    for i in 0..count {
        let raw = if muted {
            0.0
        } else {
            samples[offset + i].clamp(0.0, 1.0)
        };
        let amp = if raw > 0.003 { raw.powf(0.65) } else { 0.0 };
        let half_h = (amp * max_half_h).max(1.2);
        let bx = start_x + i as f32 * step;
        let br = Rect::from_min_max(pos2(bx, mid_y - half_h), pos2(bx + bar_w, mid_y + half_h));
        let col = if amp <= 0.0 {
            idle_col
        } else if amp > 0.65 {
            d.accent
        } else {
            d.good
        };
        p.rect_filled(br, bar_w * 0.5, col);
    }
}

/// Handle clicks, slider drags, and floating device dropdowns for all Audio
/// tiles painted this frame. Call once per frame after painting tiles.
pub fn interact(ui: &mut Ui, enabled: bool, cfg: &AudioCfg) {
    let hits = {
        let mut st = state();
        st.hovered_slider = None;
        std::mem::take(&mut st.hits)
    };
    if !enabled {
        let mut st = state();
        st.open_select = None;
        st.dragging_slider = None;
        return;
    }

    let step = i32::from(clamp_step(cfg.step));
    let mut opened_now = false;
    let mut pill_clicked = false;
    let mut any_dragging = false;

    for hit in hits {
        match hit {
            Hit::Slider {
                tile_id,
                bar_rect,
                hit_rect,
            } => {
                crate::interact::register_rect(ui.ctx(), hit_rect);
                let resp = ui.interact(
                    hit_rect,
                    Id::unique(("audio-slider", tile_id)),
                    Sense::click_and_drag(),
                );
                if resp.hovered() || resp.dragged() {
                    state().hovered_slider = Some(tile_id);
                }
                if resp.dragged() {
                    any_dragging = true;
                    state().dragging_slider = Some(tile_id);
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                } else if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }

                let active_input =
                    resp.clicked() || resp.drag_started() || resp.dragged() || resp.drag_stopped();
                if active_input
                    && let Some(pos) = resp
                        .interact_pointer_pos()
                        .or_else(|| ui.ctx().pointer_latest_pos())
                {
                    let frac = slider_frac(pos.x, bar_rect.left(), bar_rect.width());
                    let force = resp.clicked() || resp.drag_started() || resp.drag_stopped();
                    let should_send = {
                        let mut st = state();
                        let time_ok = st
                            .last_drag_send
                            .is_none_or(|t| t.elapsed() >= DRAG_SEND_INTERVAL);
                        let delta_ok = st
                            .last_drag_frac
                            .is_none_or(|prev| (prev - frac).abs() >= 0.005);
                        if force || (time_ok && delta_ok) {
                            st.last_drag_send = Some(Instant::now());
                            st.last_drag_frac = Some(frac);
                            true
                        } else {
                            false
                        }
                    };
                    if should_send {
                        state().open_select = None;
                        crate::audio::set_volume(frac);
                    }
                }
            }
            Hit::Button {
                tile_id,
                action,
                rect,
            } => {
                crate::interact::register_rect(ui.ctx(), rect);
                let tag = match action {
                    BtnAction::VolDown => "down",
                    BtnAction::ToggleMute => "mute",
                    BtnAction::VolUp => "up",
                };
                let resp = ui.interact(
                    rect,
                    Id::unique(("audio-btn", tile_id, tag)),
                    Sense::click(),
                );
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    state().open_select = None;
                    match action {
                        BtnAction::VolDown => crate::audio::step_volume(-step),
                        BtnAction::ToggleMute => crate::audio::toggle_mute(),
                        BtnAction::VolUp => crate::audio::step_volume(step),
                    }
                }
            }
            Hit::Select {
                tile_id,
                kind,
                rect,
                selected,
                options,
            } => {
                crate::interact::register_rect(ui.ctx(), rect);
                {
                    let mut st = state();
                    if let Some(open) = st.open_select.as_mut()
                        && open.tile_id == tile_id
                        && open.kind == kind
                    {
                        open.anchor = rect;
                        open.selected = selected;
                        open.options = options.clone();
                    }
                }
                let tag = match kind {
                    SelectKind::Output => "out",
                    SelectKind::Input => "in",
                };
                let resp = ui.interact(
                    rect,
                    Id::unique(("audio-sel", tile_id, tag)),
                    Sense::click(),
                );
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    pill_clicked = true;
                    let mut st = state();
                    let same = st
                        .open_select
                        .as_ref()
                        .is_some_and(|o| o.tile_id == tile_id && o.kind == kind);
                    if same {
                        st.open_select = None;
                    } else {
                        let accent = st.accent.unwrap_or(ACCENT);
                        st.open_select = Some(OpenSelect {
                            tile_id,
                            kind,
                            anchor: rect,
                            selected,
                            options,
                            accent,
                        });
                        opened_now = true;
                    }
                }
            }
        }
    }

    if !any_dragging {
        state().dragging_slider = None;
    }

    // ---- Floating device selector dropdown popup ---------------------------
    let open = state().open_select.clone();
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

        let mut chosen: Option<String> = None;
        let area = egui::Area::new(Id::unique("audio-select-popup"))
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
                                        ui.painter().rect_filled(
                                            rect,
                                            5.0,
                                            Color32::from_white_alpha(24),
                                        );
                                    } else if is_sel {
                                        ui.painter().rect_filled(
                                            rect,
                                            5.0,
                                            Color32::from_white_alpha(12),
                                        );
                                    }
                                    if is_sel {
                                        ui.painter().circle_filled(
                                            pos2(rect.left() + 11.0, rect.center().y),
                                            3.0,
                                            open.accent,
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
                                        chosen = Some(val.clone());
                                    }
                                }
                            });
                    });
            });

        let popup_rect = area.response.rect;
        crate::interact::register_rect(ui.ctx(), popup_rect);

        if let Some(dev_id) = chosen {
            match open.kind {
                SelectKind::Output => crate::audio::set_output(dev_id),
                SelectKind::Input => crate::audio::set_input(dev_id),
            }
            state().open_select = None;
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
            state().open_select = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_fraction_clamping() {
        assert!((slider_frac(100.0, 100.0, 200.0) - 0.0).abs() < 1e-6);
        assert!((slider_frac(200.0, 100.0, 200.0) - 0.5).abs() < 1e-6);
        assert!((slider_frac(300.0, 100.0, 200.0) - 1.0).abs() < 1e-6);
        assert!((slider_frac(50.0, 100.0, 200.0) - 0.0).abs() < 1e-6);
        assert!((slider_frac(450.0, 100.0, 200.0) - 1.0).abs() < 1e-6);
        assert_eq!(slider_frac(150.0, 100.0, 0.0), 0.0);
        assert_eq!(slider_frac(f32::NAN, 100.0, 200.0), 0.0);
    }

    #[test]
    fn selector_vertical_stacking_threshold() {
        assert!(!stack_selectors(0, 100.0, 24.0, 5.0));
        assert!(!stack_selectors(1, 100.0, 24.0, 5.0));
        // Tight height: side-by-side
        assert!(!stack_selectors(2, 40.0, 24.0, 5.0));
        // Roomy height: stacked on separate full-width lines
        assert!(stack_selectors(2, 60.0, 24.0, 5.0));
    }

    #[test]
    fn audio_waves_height_threshold() {
        assert!(!show_waves(10.0, 1.0));
        assert!(!show_waves(21.9, 1.0));
        assert!(show_waves(22.0, 1.0));
        assert!(show_waves(48.0, 1.0));
        // Respects scale factor k
        assert!(!show_waves(30.0, 1.5));
        assert!(show_waves(33.0, 1.5));
    }
}
