//! Settings, UPS: source, live readings, estimates and calibration,
//! confirmed actions, logging and the fan-swap comparison.

use super::*;
use crate::ups::{self, LoadBasis, SourceKind, State, log};

#[derive(Default)]
pub struct UpsUi {
    pub marker: String,
    pub markers: Vec<(String, String)>,
    pub pick: usize,
    pub cmp: Option<Result<log::Compare, String>>,
}

fn kv(ui: &mut Ui, k: &str, v: String) {
    row(ui, k, |ui| {
        ui.label(RichText::new(v).color(TEXT));
    });
}

impl MapulseApp {
    pub(super) fn page_ups(&mut self, ui: &mut Ui) {
        let snap = ups::snap().map(|s| s.clone());
        let temps: Vec<(String, String)> = {
            let st = self.sampler.store();
            st.fresh()
                .filter(|s| s.kind == Kind::Temperature)
                .map(|s| (s.id.clone(), format!("{} ({})", s.name, s.group)))
                .collect()
        };
        let u = &mut self.cfg.ups;
        group(ui, "Source", |ui| {
            row(ui, "Read the UPS from", |ui| {
                egui::ComboBox::from_id_salt("ups_src")
                    .selected_text(match u.source {
                        SourceKind::Usb => "USB (Megatec / MEC0003)",
                        SourceKind::Nut => "NUT server (read-only)",
                        SourceKind::Off => "Off",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut u.source,
                            SourceKind::Usb,
                            "USB (Megatec / MEC0003)",
                        );
                        ui.selectable_value(
                            &mut u.source,
                            SourceKind::Nut,
                            "NUT server (read-only)",
                        );
                        ui.selectable_value(&mut u.source, SourceKind::Off, "Off");
                    });
            });
            if u.source == SourceKind::Nut {
                row(ui, "Host", |ui| {
                    ui.text_edit_singleline(&mut u.nut_host);
                });
                row(ui, "Port", |ui| {
                    ui.add(egui::DragValue::new(&mut u.nut_port).range(1..=65535));
                });
                row(ui, "UPS name", |ui| {
                    ui.text_edit_singleline(&mut u.nut_ups);
                });
            }
            if let Some(s) = &snap {
                let (word, col) = match s.state {
                    State::Ok => ("Connected", GOOD),
                    State::Searching => ("Searching", WARM),
                    State::NotFound => (
                        "No UPS found (looks again every 30 s while a UPS tile is shown)",
                        WARM,
                    ),
                    State::Lost => ("Lost connection (retrying)", CRIT),
                    State::Off => ("Off", DIM),
                };
                row(ui, "Status", |ui| {
                    ui.label(RichText::new(word).color(col));
                });
                if s.state == State::Ok {
                    kv(
                        ui,
                        "Device",
                        format!("{}  ·  {}", s.info.model, s.info.protocol),
                    );
                    if !s.info.firmware.is_empty() {
                        kv(ui, "Firmware", s.info.firmware.clone());
                    }
                    let mut rt = Vec::new();
                    if let Some(v) = s.info.rated_v {
                        rt.push(format!("{v:.0} V"));
                    }
                    if let Some(a) = s.info.rated_a {
                        rt.push(format!("{a:.1} A"));
                    }
                    if let Some(b) = s.info.battery_v {
                        rt.push(format!("battery {b:.0} V"));
                    }
                    if let Some(h) = s.info.rated_hz {
                        rt.push(format!("{h:.0} Hz"));
                    }
                    if !rt.is_empty() {
                        kv(ui, "Ratings", rt.join("  ·  "));
                    }
                }
                if !s.error.is_empty() {
                    note(ui, &s.error);
                }
                if matches!(s.state, State::NotFound | State::Lost)
                    && ui
                        .button("Look for the UPS again")
                        .on_hover_text("Scans USB (or asks the NUT server) now")
                        .clicked()
                {
                    ups::rescan();
                }
            }
            note(
                ui,
                "USB needs no driver: Mapulse reads the UPS the way upsSmartView does, and leaves other UPS software alone. SNMP and APC units can be read through a NUT server for now.",
            );
        });

        if let Some(r) = snap
            .as_ref()
            .and_then(|s| s.last.filter(|_| s.state == State::Ok))
        {
            let s = snap.as_ref().unwrap();
            let e = ups::estimate(u, &s.info, &r);
            group(ui, "Live readings", |ui| {
                kv(
                    ui,
                    "Input / output",
                    format!("{:.1} V  /  {:.1} V", r.in_v, r.out_v),
                );
                if let Some(f) = r.fault_v {
                    kv(ui, "Last input glitch", format!("{f:.1} V"));
                }
                kv(ui, "Frequency", format!("{:.1} Hz", r.hz));
                kv(ui, "Load (as reported)", format!("{:.0} %", r.load));
                kv(ui, "Battery voltage", format!("{:.2} V", r.batt_v));
                if let Some(t) = r.temp {
                    kv(ui, "UPS temperature", theme::fmt_temp(&self.cfg, t));
                }
                let f = r.flags;
                let names = [
                    (f.on_battery(), "on battery"),
                    (f.battery_low(), "battery low"),
                    (f.avr(), "AVR active"),
                    (f.failed(), "UPS fault"),
                    (f.testing(), "testing"),
                    (f.shutdown(), "shutdown pending"),
                    (f.beeper(), "beeper on"),
                    (f.standby_type(), "line-interactive"),
                ];
                let on: Vec<&str> = names.iter().filter(|x| x.0).map(|x| x.1).collect();
                kv(
                    ui,
                    "Status bits",
                    format!("{:08b}  ({})", f.0, on.join(", ")),
                );
                ui.add_space(4.0);
                kv(ui, "Load if % of watts", format!("~{:.0} W", e.w));
                kv(ui, "Load if % of VA", format!("~{:.0} VA", e.va));
                if let Some(v) = e.va_amps {
                    kv(
                        ui,
                        "Rated-current basis",
                        format!(
                            "~{v:.0} VA  (load % x output V x {:.1} A)",
                            s.info.rated_a.unwrap_or(0.0)
                        ),
                    );
                }
                if let Some((c, m)) = e.charge {
                    kv(
                        ui,
                        "Battery",
                        format!(
                            "{c:.0} %{}",
                            if m {
                                " (reported by the UPS)"
                            } else {
                                " (estimate from voltage)"
                            }
                        ),
                    );
                }
                if let Some((m, measured)) = e.runtime_min {
                    kv(
                        ui,
                        "Runtime",
                        format!(
                            "{}{m:.0} min{}",
                            if measured { "" } else { "~" },
                            if measured { "" } else { " (estimate)" }
                        ),
                    );
                }
            });
        }

        let ui_state = &mut self.ups_ui;
        let confirm = &mut self.confirm;
        let u = &mut self.cfg.ups;
        group(ui, "Load estimate & calibration", |ui| {
            row(ui, "Load % on the UPS means", |ui| {
                egui::ComboBox::from_id_salt("ups_basis")
                    .selected_text(match u.load_basis {
                        LoadBasis::Unknown => "Not sure (show both)",
                        LoadBasis::Watts => "% of watts",
                        LoadBasis::Va => "% of VA",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut u.load_basis,
                            LoadBasis::Unknown,
                            "Not sure (show both)",
                        );
                        ui.selectable_value(&mut u.load_basis, LoadBasis::Watts, "% of watts");
                        ui.selectable_value(&mut u.load_basis, LoadBasis::Va, "% of VA");
                    });
            });
            slider(
                ui,
                "Rated power",
                &mut u.rated_w,
                300.0..=6000.0,
                D.ups.rated_w,
                50.0,
                " W",
            );
            slider(
                ui,
                "Rated apparent power",
                &mut u.rated_va,
                300.0..=6000.0,
                D.ups.rated_va,
                50.0,
                " VA",
            );
            slider(
                ui,
                "Calibration factor",
                &mut u.calibration,
                0.5..=1.5,
                D.ups.calibration,
                0.01,
                "",
            );
            slider(
                ui,
                "Battery energy",
                &mut u.battery_wh,
                50.0..=2000.0,
                D.ups.battery_wh,
                1.0,
                " Wh",
            );
            note(
                ui,
                "Watts, VA, battery % (when the UPS doesn't report it) and runtime are estimates. The UPS only reports load as a %. Its rated current (5.2 A x 230 V = 1196 VA) is close to 1200 W, which hints the % is of watts, but that isn't confirmed.",
            );
            note(
                ui,
                "To calibrate: plug the PC into a wall power meter, wait for a steady load, then set the calibration factor to (meter watts / estimated watts). If the LCD shows W and VA pages, compare them with the two estimates above to pick what the % means.",
            );
            note(
                ui,
                "Battery energy default: 2 x 12 V 9 Ah = 216 Wh. Runtime assumes about 85 % inverter efficiency and less usable capacity at high load.",
            );
        });

        let s_ok = snap
            .as_ref()
            .is_some_and(|s| s.state == State::Ok && s.can_act);
        group(ui, "UPS controls", |ui| {
            let beeper = snap.as_ref().and_then(|s| s.last).map(|r| r.flags.beeper());
            ui.horizontal(|ui| {
                let want = !beeper.unwrap_or(true);
                let label = if want {
                    "Turn beeper on"
                } else {
                    "Turn beeper off"
                };
                if confirm_button(
                    ui,
                    confirm,
                    "ups_beeper",
                    label,
                    "Change the UPS beeper?",
                    s_ok && beeper.is_some(),
                ) {
                    ups::set_beeper(want);
                }
            });
            ui.horizontal(|ui| {
                let testing = snap.as_ref().is_some_and(|s| s.testing);
                if confirm_button(
                    ui,
                    confirm,
                    "ups_test",
                    "Run 10-second battery test",
                    "Run on battery for 10 s?",
                    s_ok && !testing,
                ) {
                    ups::self_test();
                }
                if testing {
                    ui.label(RichText::new("Test running...").color(WARM));
                }
            });
            if let Some(s) = &snap {
                if let Some(o) = &s.test {
                    let (t, col) = match o {
                        ups::TestOutcome::Passed(d) => (format!("Last test passed: {d}"), GOOD),
                        ups::TestOutcome::Failed(d) => (format!("Last test failed: {d}"), CRIT),
                        ups::TestOutcome::Unknown(d) => {
                            (format!("Last test: no result ({d})"), WARM)
                        }
                    };
                    ui.label(RichText::new(t).color(col));
                }
                if !s.msg.is_empty() {
                    note(ui, &s.msg);
                }
            }
            note(
                ui,
                "The beeper is only toggled when its state differs, and is checked again afterwards. The test switches the load to battery for 10 s and is refused on battery. Shutdown and deep tests are not in Mapulse at all.",
            );
            if !s_ok {
                note(
                    ui,
                    "Controls need the USB source and a connected UPS (NUT is read-only).",
                );
            }
        });

        group(ui, "Polling & logging", |ui| {
            slider(
                ui,
                "Read every (visible)",
                &mut u.poll_s,
                1..=30,
                D.ups.poll_s,
                1.0,
                " s",
            );
            toggle(
                ui,
                &mut u.log,
                "Write a CSV log",
                "One row per interval: voltages, load, battery, UPS temperature, room temperature.",
            );
            ui.add_enabled_ui(u.log, |ui| {
                toggle(
                    ui,
                    &mut u.log_hidden,
                    "Keep logging while hidden",
                    "One status read per interval, nothing drawn. With no UPS found, nothing runs at all.",
                );
                slider(ui, "Log every", &mut u.log_every_s, 10..=600, D.ups.log_every_s, 10.0, " s");
                row(ui, "Room temperature sensor", |ui| {
                    let cur = temps
                        .iter()
                        .find(|t| t.0 == u.ambient)
                        .map(|t| t.1.clone())
                        .unwrap_or_else(|| if u.ambient.is_empty() { "None".into() } else { "(not present)".into() });
                    egui::ComboBox::from_id_salt("ups_amb")
                        .selected_text(cur)
                        .width(260.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut u.ambient, String::new(), "None");
                            for (id, n) in &temps {
                                ui.selectable_value(&mut u.ambient, id.clone(), n);
                            }
                        });
                });
                note(ui, "Room temperature is only known while Mapulse is visible (hardware sensors sleep when hidden); hidden rows leave it empty.");
                let path = u.log_file();
                ui.horizontal(|ui| {
                    ui.label(RichText::new(path.display().to_string()).small().color(DIM));
                    if ui.button("Open folder").clicked()
                        && let Some(d) = path.parent()
                    {
                        let _ = std::process::Command::new("explorer").arg(d).spawn();
                    }
                });
                if let Some(s) = &snap {
                    if !s.log_error.is_empty() {
                        ui.label(RichText::new(format!("Log error: {}", s.log_error)).color(CRIT));
                    } else if s.log_rows > 0 {
                        note(ui, &format!("{} rows written this session.", s.log_rows));
                    }
                }
            });
        });

        group(ui, "Fan swap: before / after", |ui| {
            note(
                ui,
                "Mark events such as \"fan swapped\" or \"filter added\", then compare UPS temperature over room temperature at the same load before and after.",
            );
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut ui_state.marker)
                        .hint_text("fan swapped")
                        .desired_width(220.0),
                );
                let ok = !ui_state.marker.trim().is_empty() && u.log;
                if ui
                    .add_enabled(ok, egui::Button::new("Add marker"))
                    .clicked()
                {
                    ups::marker(&ui_state.marker);
                    ui_state.marker.clear();
                }
            });
            if ui.button("Load log and compare").clicked() {
                match std::fs::read_to_string(u.log_file()) {
                    Ok(t) => {
                        ui_state.markers = log::markers(&t);
                        ui_state.pick = ui_state.markers.len().saturating_sub(1);
                        ui_state.cmp = log::compare(&t, ui_state.pick)
                            .map(Ok)
                            .or_else(|| Some(Err("No markers in the log yet.".into())));
                    }
                    Err(e) => ui_state.cmp = Some(Err(format!("Can't read the log: {e}"))),
                }
            }
            if ui_state.markers.len() > 1 {
                let before = ui_state.pick;
                row(ui, "Compare around", |ui| {
                    egui::ComboBox::from_id_salt("ups_mk")
                        .selected_text(
                            ui_state
                                .markers
                                .get(ui_state.pick)
                                .map(|m| format!("{}  {}", m.0, m.1))
                                .unwrap_or_default(),
                        )
                        .show_ui(ui, |ui| {
                            for (i, m) in ui_state.markers.iter().enumerate() {
                                ui.selectable_value(
                                    &mut ui_state.pick,
                                    i,
                                    format!("{}  {}", m.0, m.1),
                                );
                            }
                        });
                });
                if before != ui_state.pick
                    && let Ok(t) = std::fs::read_to_string(u.log_file())
                {
                    ui_state.cmp = log::compare(&t, ui_state.pick).map(Ok);
                }
            }
            match &ui_state.cmp {
                Some(Ok(c)) => {
                    note(
                        ui,
                        &format!(
                            "\"{}\" at {}: {} rows before, {} after. Values are {}.",
                            c.marker,
                            c.at,
                            c.before_n,
                            c.after_n,
                            if c.over_ambient {
                                "UPS temperature minus room temperature"
                            } else {
                                "raw UPS temperature (no room sensor logged)"
                            }
                        ),
                    );
                    egui::Grid::new("ups_cmp")
                        .striped(true)
                        .spacing([18.0, 4.0])
                        .show(ui, |ui| {
                            for h in ["Load", "Before", "After", "Change"] {
                                ui.label(RichText::new(h).small().color(DIM));
                            }
                            ui.end_row();
                            let f = |x: Option<(f32, usize)>| {
                                x.map(|(v, n)| format!("{v:.1} °C  (n={n})"))
                                    .unwrap_or_else(|| "-".into())
                            };
                            for b in &c.bins {
                                ui.label(format!("{}-{} %", b.lo, b.lo + 10));
                                ui.label(f(b.before));
                                ui.label(f(b.after));
                                match (b.before, b.after) {
                                    (Some((x, _)), Some((y, _))) => {
                                        let d = y - x;
                                        ui.label(
                                            RichText::new(format!("{d:+.1} °C"))
                                                .color(if d <= 0.0 { GOOD } else { WARM }),
                                        );
                                    }
                                    _ => {
                                        ui.label("-");
                                    }
                                }
                                ui.end_row();
                            }
                        });
                }
                Some(Err(e)) => note(ui, e),
                None => {}
            }
            note(
                ui,
                "Your UPS has one fan (rear) and an unused spare fan connector (front). The fan isn't readable or controllable over USB. Its voltage changes on its own (17 V at medium speed vs 25 V on the empty connector), so the UPS already regulates it in hardware.",
            );
        });

        group(ui, "UPS alerts", |ui| {
            slider(
                ui,
                "Temperature warm",
                &mut u.temp_warn,
                25.0..=70.0,
                D.ups.temp_warn,
                1.0,
                " °C",
            );
            slider(
                ui,
                "Temperature critical",
                &mut u.temp_crit,
                25.0..=80.0,
                D.ups.temp_crit,
                1.0,
                " °C",
            );
            slider(
                ui,
                "Load warm",
                &mut u.load_warn,
                10.0..=100.0,
                D.ups.load_warn,
                5.0,
                " %",
            );
            slider(
                ui,
                "Load critical",
                &mut u.load_crit,
                10.0..=110.0,
                D.ups.load_crit,
                5.0,
                " %",
            );
            note(
                ui,
                "On battery, battery low, a fault or a pending shutdown always light the UPS tile up.",
            );
        });
    }
}
