//! Layout editing helpers: undo / redo history, the undo toast, tile
//! duplicate / remove / nudge and the edit-mode keyboard shortcuts.

use super::MapulseApp;
use crate::layout::{self, Tile, TileKind};
use crate::theme::*;
use egui::{Align2, Id, Key, Modifiers, RichText, vec2};
use std::time::{Duration, Instant};

/// How many layout steps Ctrl+Z can go back.
const HISTORY: usize = 40;
/// How long a toast stays up.
const TOAST: Duration = Duration::from_secs(6);

/// The part of the config that layout edits touch.
#[derive(Clone, PartialEq)]
pub(super) struct LayoutSnap {
    tiles: Vec<Tile>,
    cols: i32,
    rows: i32,
}

pub(super) struct Toast {
    text: String,
    undo: bool,
    until: Instant,
}

impl MapulseApp {
    fn layout_snap(&self) -> LayoutSnap {
        let a = &self.cfg.appearance;
        LayoutSnap {
            tiles: self.cfg.tiles.clone(),
            cols: a.grid_cols,
            rows: a.grid_rows,
        }
    }

    fn restore(&mut self, s: LayoutSnap) {
        self.cfg.tiles = s.tiles;
        self.cfg.appearance.grid_cols = s.cols;
        self.cfg.appearance.grid_rows = s.rows;
        let ids: Vec<u64> = self.cfg.tiles.iter().map(|t| t.id).collect();
        if self.selected.is_some_and(|id| !ids.contains(&id)) {
            self.selected = None;
        }
        if self.editing_tile.is_some_and(|id| !ids.contains(&id)) {
            self.editing_tile = None;
        }
        self.anim.alert.clear();
    }

    fn push_history(&mut self, s: LayoutSnap) {
        if self.history.last() == Some(&s) {
            return;
        }
        self.history.push(s);
        if self.history.len() > HISTORY {
            self.history.remove(0);
        }
        self.redo.clear();
    }

    /// Remember the layout as it is now, before changing it.
    pub(super) fn checkpoint(&mut self) {
        let s = self.layout_snap();
        self.push_history(s);
    }

    /// A drag ended: record where the tile came from (if it moved).
    pub(super) fn checkpoint_drag(&mut self, id: u64, orig: (i32, i32, i32, i32)) {
        let mut s = self.layout_snap();
        if let Some(t) = s.tiles.iter_mut().find(|t| t.id == id) {
            if (t.x, t.y, t.w, t.h) == orig {
                return;
            }
            (t.x, t.y, t.w, t.h) = orig;
        }
        self.push_history(s);
    }

    pub(super) fn can_undo(&self) -> bool {
        !self.history.is_empty()
    }

    pub(super) fn undo_layout(&mut self) {
        if let Some(s) = self.history.pop() {
            let now = self.layout_snap();
            self.redo.push(now);
            self.restore(s);
            self.toast = None;
        }
    }

    pub(super) fn redo_layout(&mut self) {
        if let Some(s) = self.redo.pop() {
            let now = self.layout_snap();
            self.history.push(now);
            self.restore(s);
        }
    }

    pub(super) fn show_toast(&mut self, text: impl Into<String>, undo: bool) {
        self.toast = Some(Toast {
            text: text.into(),
            undo,
            until: Instant::now() + TOAST,
        });
        self.main_ctx.request_repaint();
    }

    pub(super) fn remove_tile(&mut self, id: u64) {
        let Some(t) = self.cfg.tiles.iter().find(|t| t.id == id) else {
            return;
        };
        let name = tile_name(t);
        self.checkpoint();
        self.cfg.tiles.retain(|t| t.id != id);
        if self.editing_tile == Some(id) {
            self.editing_tile = None;
        }
        if self.selected == Some(id) {
            self.selected = None;
        }
        self.show_toast(format!("{name} tile removed"), true);
    }

    /// Remove a tile, asking first unless the user turned that off.
    pub(super) fn request_remove(&mut self, id: u64) {
        if self.cfg.behavior.confirm_remove {
            self.confirm_tile = Some(id);
            self.main_ctx.request_repaint();
        } else {
            self.remove_tile(id);
        }
    }

    /// "Remove the … tile?" dialog in the monitor window.
    pub(super) fn confirm_ui(&mut self, ctx: &egui::Context) {
        let Some(id) = self.confirm_tile else { return };
        let Some(name) = self.cfg.tiles.iter().find(|t| t.id == id).map(tile_name) else {
            self.confirm_tile = None;
            return;
        };
        let mut remove = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        let mut cancel = false;
        let mut dont_ask = !self.cfg.behavior.confirm_remove;
        let m = egui::Modal::new(Id::unique("confirm_remove")).show(ctx, |ui| {
            ui.set_max_width(260.0);
            ui.label(RichText::new(format!("Remove the {name} tile?")).color(TEXT));
            ui.label(
                RichText::new("You can bring it back with Undo (Ctrl+Z).")
                    .small()
                    .color(DIM),
            );
            ui.checkbox(&mut dont_ask, "Don't ask again")
                .on_hover_text("Turn it back on in Settings → Behavior");
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new("Remove").color(TEXT))
                            .fill(CRIT.gamma_multiply(0.7)),
                    )
                    .on_hover_text("Enter")
                    .clicked()
                {
                    remove = true;
                }
                if ui.button("Cancel").on_hover_text("Esc").clicked() {
                    cancel = true;
                }
            });
        });
        self.cfg.behavior.confirm_remove = !dont_ask;
        if remove {
            self.confirm_tile = None;
            self.remove_tile(id);
        } else if cancel || m.should_close() {
            self.confirm_tile = None;
        }
    }

    /// Copy a tile (same size and settings) into the next free spot.
    pub(super) fn duplicate_tile(&mut self, id: u64) -> Option<u64> {
        let src = self.cfg.tiles.iter().find(|t| t.id == id)?.clone();
        self.checkpoint();
        let cols = self.cfg.appearance.grid_cols;
        let (x, y) = layout::find_free(&self.cfg.tiles, src.w, src.h, cols);
        let nid = self.cfg.tiles.iter().map(|t| t.id).max().unwrap_or(0) + 1;
        let a = &mut self.cfg.appearance;
        a.grid_rows = a.grid_rows.max(y + src.h);
        self.cfg.tiles.push(Tile {
            id: nid,
            x,
            y,
            ..src
        });
        self.selected = Some(nid);
        Some(nid)
    }

    pub(super) fn reset_layout(&mut self) {
        self.checkpoint();
        self.cfg.tiles = layout::default_tiles();
        let (c, r) = layout::extent(&self.cfg.tiles);
        self.cfg.appearance.grid_cols = c;
        self.cfg.appearance.grid_rows = r;
        self.selected = None;
        self.anim.alert.clear();
        self.show_toast("Layout reset to default", true);
    }

    /// Move (or with `resize`, grow / shrink) a tile by whole cells.
    fn nudge(&mut self, id: u64, dx: i32, dy: i32, resize: bool) {
        let (gc, gr) = (self.cfg.appearance.grid_cols, self.cfg.appearance.grid_rows);
        let Some(t) = self.cfg.tiles.iter().find(|t| t.id == id) else {
            return;
        };
        let (x, y, w, h) = (t.x, t.y, t.w, t.h);
        let n = if resize {
            (
                x,
                y,
                (w + dx).clamp(2, (gc - x).max(2)),
                (h + dy).clamp(2, (gr - y).max(2)),
            )
        } else {
            (
                (x + dx).clamp(0, (gc - w).max(0)),
                (y + dy).clamp(0, (gr - h).max(0)),
                w,
                h,
            )
        };
        if n != (x, y, w, h) {
            self.checkpoint();
            if let Some(t) = self.cfg.tiles.iter_mut().find(|t| t.id == id) {
                (t.x, t.y, t.w, t.h) = n;
            }
        }
    }

    /// Main-window keyboard shortcuts. Only looks at keys when no text
    /// field has focus, so typing in the tile editor is never hijacked.
    pub(super) fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() || self.confirm_tile.is_some() {
            return;
        }
        let key = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        let shift_cmd = Modifiers::COMMAND | Modifiers::SHIFT;
        if key(shift_cmd, Key::Z) || key(Modifiers::COMMAND, Key::Y) {
            self.redo_layout();
        } else if key(Modifiers::COMMAND, Key::Z) {
            self.undo_layout();
        }
        if key(Modifiers::COMMAND, Key::E) {
            self.edit = !self.edit;
            self.selected = None;
        }
        if key(Modifiers::COMMAND, Key::Comma) {
            self.open_settings_window();
        }
        if !self.edit {
            return;
        }
        if key(Modifiers::NONE, Key::Escape) {
            if self.selected.take().is_none() {
                self.edit = false;
            }
            return;
        }
        let Some(id) = self.selected else { return };
        if key(Modifiers::NONE, Key::Delete) || key(Modifiers::NONE, Key::Backspace) {
            self.request_remove(id);
            return;
        }
        if key(Modifiers::COMMAND, Key::D) {
            self.duplicate_tile(id);
            return;
        }
        if key(Modifiers::NONE, Key::Enter) {
            self.editing_tile = Some(id);
            return;
        }
        for (k, dx, dy) in [
            (Key::ArrowLeft, -1, 0),
            (Key::ArrowRight, 1, 0),
            (Key::ArrowUp, 0, -1),
            (Key::ArrowDown, 0, 1),
        ] {
            if key(Modifiers::SHIFT, k) {
                self.nudge(id, dx, dy, true);
            } else if key(Modifiers::NONE, k) {
                self.nudge(id, dx, dy, false);
            }
        }
    }

    pub(super) fn open_settings_window(&mut self) {
        self.settings_open = true;
        self.settings_focus = true;
    }

    /// The toast at the bottom of the monitor window ("… removed · Undo").
    /// Costs one extra frame when it expires, nothing otherwise.
    pub(super) fn toast_ui(&mut self, ctx: &egui::Context) {
        let Some(t) = &self.toast else { return };
        let now = Instant::now();
        if now >= t.until {
            self.toast = None;
            return;
        }
        ctx.request_repaint_after(t.until - now);
        let (text, undo) = (t.text.clone(), t.undo && self.can_undo());
        let lift = if self.edit { -64.0 } else { -12.0 };
        let mut do_undo = false;
        let mut close = false;
        egui::Area::new(Id::unique("toast"))
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, lift))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(text).color(TEXT));
                        if undo
                            && ui
                                .button(RichText::new("Undo").color(ACCENT))
                                .on_hover_text("Ctrl+Z")
                                .clicked()
                        {
                            do_undo = true;
                        }
                        if ui
                            .small_button("Dismiss")
                            .on_hover_text("Hide this message")
                            .clicked()
                        {
                            close = true;
                        }
                    });
                });
            });
        if do_undo {
            self.undo_layout();
        }
        if close {
            self.toast = None;
        }
    }

    /// Shown in place of the tiles when the layout is empty.
    pub(super) fn empty_state(&mut self, ctx: &egui::Context) {
        egui::Area::new(Id::unique("empty"))
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("No tiles").size(16.0).color(TEXT));
                        ui.label(
                            RichText::new("Add one, restore the default layout, or pick a preset.")
                                .small()
                                .color(DIM),
                        );
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            self.add_tile_menu(ui);
                            if ui.button("Default layout").clicked() {
                                self.reset_layout();
                            }
                            if ui.button("Presets…").clicked() {
                                self.settings_page = super::settings::Page::Presets;
                                self.open_settings_window();
                            }
                        });
                    });
                });
            });
    }

    /// "Add tile" drop-down shared by the edit bar, menus and empty state.
    pub(super) fn add_tile_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("Add tile", |ui| {
            for k in crate::layout::ALL_KINDS {
                if ui.button(k.label()).clicked() {
                    self.checkpoint();
                    let id = self.add_tile(*k, Vec::new());
                    self.selected = Some(id);
                    if matches!(k, TileKind::Sensor | TileKind::List) {
                        self.editing_tile = Some(id);
                    }
                    ui.close();
                }
            }
        })
        .response
        .on_hover_text("Put a new tile in the first free spot");
    }
}

fn tile_name(t: &Tile) -> String {
    if t.title.is_empty() {
        t.kind.label().to_string()
    } else {
        t.title.clone()
    }
}
