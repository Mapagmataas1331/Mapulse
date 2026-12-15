//! Settings, Extensions: install official extensions, turn them on / off,
//! their own settings, update and uninstall. None are installed by default.

use super::*;
use crate::ext::{self, ExtCfg, FieldKind, IndexState};

impl MapulseApp {
    pub(super) fn page_extensions(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if ext::with_index(|i| matches!(i, IndexState::None)) {
            ext::refresh_index(&ctx);
        }
        let busy = ext::busy();
        if busy.is_some() || ext::with_index(|i| matches!(i, IndexState::Loading)) {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        if let Some(src) = ext::dev_index() {
            ui.label(
                RichText::new(format!("Development list: {src}"))
                    .color(WARM)
                    .small(),
            );
        }
        let index: Vec<ext::Entry> = ext::with_index(|i| match i {
            IndexState::Ready(v) => v.clone(),
            _ => Vec::new(),
        });
        let installed = ext::installed();

        group(ui, "Installed", |ui| {
            if installed.is_empty() {
                note(ui, "No extensions installed. Add one from the list below.");
            }
            for (n, inst) in installed.iter().enumerate() {
                if n > 0 {
                    ui.separator();
                }
                let id = inst.id.clone();
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&inst.name).size(15.0).color(TEXT));
                    ui.label(RichText::new(&inst.version).color(DIM));
                });
                if !inst.description.is_empty() {
                    note(ui, &inst.description);
                }
                let mut on = self.cfg.extensions.get(&id).is_some_and(|c| c.enabled);
                if toggle(
                    ui,
                    &mut on,
                    "On",
                    "Runs only while it is on; pauses while Mapulse is hidden.",
                ) {
                    self.cfg.extensions.entry(id.clone()).or_default().enabled = on;
                }
                ui.horizontal(|ui| {
                    let has_tile = self
                        .cfg
                        .tiles
                        .iter()
                        .any(|t| t.kind == TileKind::Extension && t.ext == id);
                    if ui
                        .add_enabled(!has_tile, egui::Button::new("Add tile"))
                        .on_disabled_hover_text("Already on the dashboard")
                        .clicked()
                    {
                        let tid = self.add_tile(TileKind::Extension, Vec::new());
                        if let Some(t) = self.cfg.tiles.iter_mut().find(|t| t.id == tid) {
                            t.ext = id.clone();
                        }
                        self.cfg.extensions.entry(id.clone()).or_default().enabled = true;
                    }
                    if let Some(e) = index.iter().find(|e| e.id == id)
                        && e.file().is_some()
                        && crate::update::newer(&e.version, &inst.version)
                        && ui
                            .add_enabled(
                                busy.is_none(),
                                egui::Button::new(format!("Update to {}", e.version)),
                            )
                            .clicked()
                    {
                        ext::install(&ctx, e.clone());
                    }
                    if ext::confirming(&id) {
                        if ui.button(RichText::new("Remove it").color(CRIT)).clicked() {
                            ext::uninstall(&id);
                            self.cfg.extensions.remove(&id);
                        }
                        if ui.button("Keep").clicked() {
                            ext::set_confirm(None);
                        }
                    } else if ui
                        .add_enabled(busy.is_none(), egui::Button::new("Uninstall"))
                        .clicked()
                    {
                        ext::set_confirm(Some(&id));
                    }
                });
                if busy.as_deref() == Some(id.as_str()) {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        note(ui, "Installing...");
                    });
                } else if on {
                    if let Some(why) = ext::crash_note(&id) {
                        ui.label(
                            RichText::new(format!("Not running: {why}. Trying again shortly."))
                                .color(WARM),
                        );
                    }
                    match ext::live(&id) {
                        Some((fields, _)) => self.ext_fields(ui, &id, &fields),
                        None => note(ui, "Starting..."),
                    }
                }
            }
        });

        group(ui, "Available", |ui| {
            ui.horizontal(|ui| {
                note(
                    ui,
                    "Official extensions, checked against their published SHA-256 before install.",
                );
                if ui.small_button("Check again").clicked() {
                    ext::refresh_index(&ctx);
                }
            });
            ext::with_index(|i| match i {
                IndexState::Loading | IndexState::None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        note(ui, "Checking...");
                    });
                }
                IndexState::Failed(e) => {
                    ui.label(RichText::new(e).color(WARM));
                }
                IndexState::Ready(_) => {}
            });
            let mut shown = 0;
            for e in &index {
                if installed.iter().any(|i| i.id == e.id) {
                    continue;
                }
                shown += 1;
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&e.name).size(15.0).color(TEXT));
                    ui.label(RichText::new(&e.version).color(DIM));
                });
                if !e.description.is_empty() {
                    note(ui, &e.description);
                }
                match e.file() {
                    Some(f) => {
                        let label = if f.size > 0 {
                            format!("Install ({:.1} MB)", f.size as f64 / 1048576.0)
                        } else {
                            "Install".into()
                        };
                        if busy.as_deref() == Some(e.id.as_str()) {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                note(ui, "Installing...");
                            });
                        } else if ui
                            .add_enabled(busy.is_none(), egui::Button::new(label))
                            .clicked()
                        {
                            // turned on right away; it shows up in Installed
                            self.cfg.extensions.insert(
                                e.id.clone(),
                                ExtCfg {
                                    enabled: true,
                                    ..Default::default()
                                },
                            );
                            ext::install(&ctx, e.clone());
                        }
                    }
                    None => note(ui, "Not available for this system yet."),
                }
            }
            if shown == 0 && ext::with_index(|i| matches!(i, IndexState::Ready(_))) {
                note(ui, "Everything available is installed.");
            }
        });
        if let Some((msg, err)) = ext::message() {
            ui.label(RichText::new(msg).color(if err { CRIT } else { GOOD }));
        }
    }

    /// The settings an extension declares; values are saved in the config
    /// and sent to the extension when they change.
    fn ext_fields(&mut self, ui: &mut Ui, id: &str, fields: &[ext::Field]) {
        for f in fields {
            let saved = self
                .cfg
                .extensions
                .get(id)
                .and_then(|c| c.settings.get(&f.key))
                .cloned();
            let cur = saved.clone().unwrap_or_else(|| f.value.clone());
            let mut set: Option<String> = None;
            match f.kind {
                FieldKind::Action => {
                    if ui.button(&f.label).on_hover_text(&f.help).clicked() {
                        ext::send_action(id, &f.key);
                    }
                    continue;
                }
                FieldKind::Choice => row(ui, &f.label, |ui| {
                    let shown = f
                        .options
                        .iter()
                        .find(|(v, _)| *v == cur)
                        .map(|(_, l)| l.clone())
                        .unwrap_or_else(|| "Choose...".into());
                    egui::ComboBox::from_id_salt(("ext-field", id, &f.key))
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            for (v, l) in &f.options {
                                if ui.selectable_label(*v == cur, l).clicked() {
                                    set = Some(v.clone());
                                }
                            }
                        });
                }),
                FieldKind::Bool => {
                    let mut b = cur == "1" || cur == "true";
                    if toggle(ui, &mut b, &f.label, &f.help) {
                        set = Some(if b { "1" } else { "0" }.into());
                    }
                    if let Some(v) = set {
                        self.ext_set(id, &f.key, v);
                    }
                    continue;
                }
                FieldKind::Text => row(ui, &f.label, |ui| {
                    let key = egui::Id::unique(("ext-text", id, &f.key));
                    let mut text: String = ui
                        .data_mut(|d| d.get_temp(key))
                        .unwrap_or_else(|| cur.clone());
                    let r = ui.add(egui::TextEdit::singleline(&mut text).desired_width(180.0));
                    if r.changed() {
                        ui.data_mut(|d| d.insert_temp(key, text.clone()));
                    }
                    if r.lost_focus() && text != cur {
                        set = Some(text.clone());
                    }
                    if !r.has_focus() {
                        ui.data_mut(|d| d.remove::<String>(key));
                    }
                }),
            }
            if !f.help.is_empty() {
                note(ui, &f.help);
            }
            if let Some(v) = set {
                self.ext_set(id, &f.key, v);
            }
        }
    }

    fn ext_set(&mut self, id: &str, key: &str, value: String) {
        ext::send_setting(id, key, &value);
        self.cfg
            .extensions
            .entry(id.to_string())
            .or_default()
            .settings
            .insert(key.to_string(), value);
    }
}
