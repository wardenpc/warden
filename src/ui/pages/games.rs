use eframe::egui::{Grid, RichText, Ui};

use super::super::theme::semibold;
use super::super::widgets::{self, card, card_title, chip, header_row, primary_button, secondary_button};
use super::super::WardenApp;
use crate::priority::{GamePriority, State};

enum RowAction {
    Remove(String),
    Forget(String, bool),
}

impl WardenApp {
    pub(in crate::ui) fn page_games(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let busy = self.busy.is_some();
        let enabled = !busy;
        let disabled_hint = "Another action is running";

        card(ui, &t, |ui| {
            ui.horizontal(|ui| {
                card_title(ui, &t, "How it works");
                widgets::tag(ui, &t, "Experimental");
            });
            widgets::muted(
                ui,
                &t,
                "Sets CPU priority through a per-program registry value (Image File Execution Options, \
                 PerfOptions\\CpuPriorityClass). Windows applies it when the game launches; the game process is never \
                 opened. Microsoft doesn't officially document this value. Normal is the default (no entry). Warden \
                 offers only Above normal and High, never Below normal or Realtime.",
            );
            widgets::muted(
                ui,
                &t,
                "High can starve other programs and doesn't guarantee better FPS, frame times or input latency. Any \
                 benefit depends on the game and what else is running, and there may be none.",
            );
            widgets::callout(ui, &t, widgets::Tone::Info, None, crate::priority::ANTI_CHEAT_NOTE);
            widgets::muted(ui, &t, crate::elevated::ASKS_ONCE);
        });

        let mut add = false;
        let mut browse = false;
        let picking = self.picking_exe;
        card(ui, &t, |ui| {
            card_title(ui, &t, "Add a game");
            widgets::muted(
                ui,
                &t,
                "Browse to the game's program file. Only 64-bit (x64) programs are supported \
                 because they are the only kind Warden has verified. Warden does not look at running programs.",
            );
            let problem = self.picked_exe.as_ref().and_then(super::super::picked_problem);
            // A compact two-row form: labels in one column, controls in the next.
            Grid::new("games_add_form").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                widgets::muted(ui, &t, "Program");
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let r = ui
                        .add_enabled(!picking, secondary_button(&t, "Browse…"))
                        .on_hover_text(
                            "Choose the game's .exe file. Warden reads only its header to check it is a 64-bit \
                             program and never runs it.",
                        )
                        .on_disabled_hover_text("The file chooser is open");
                    if r.clicked() {
                        browse = true;
                    }
                    match &self.picked_exe {
                        None => {
                            widgets::muted(ui, &t, "No program chosen");
                        }
                        Some(p) => {
                            ui.label(RichText::new(&p.name).font(semibold(13.5)).color(t.text));
                            if let Ok(a) = &p.arch {
                                widgets::tag(ui, &t, &a.label());
                            }
                        }
                    }
                });
                ui.end_row();

                widgets::muted(ui, &t, "Priority");
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for p in [GamePriority::AboveNormal, GamePriority::High] {
                        if ui.add(chip(&t, p.label(), self.prio_input == Some(p))).clicked() {
                            self.prio_input = Some(p);
                        }
                    }
                    ui.add_space(8.0);
                    let ready = self.picked_exe.is_some() && problem.is_none();
                    let can_add = enabled && ready && self.prio_input.is_some();
                    let r = ui.add_enabled(can_add, primary_button(&t, "Add…")).on_disabled_hover_text(if !enabled {
                        disabled_hint
                    } else if self.picked_exe.is_none() {
                        "Browse to the game's .exe first"
                    } else if !ready {
                        "This program can't be added (see below)"
                    } else {
                        "Choose Above normal or High"
                    });
                    if r.clicked() {
                        add = true;
                    }
                });
                ui.end_row();
            });
            if let Some(reason) = &problem {
                widgets::error_line(ui, &t, reason, "Choose the game's own 64-bit executable instead.");
            }
            if self.prio_input == Some(GamePriority::High) {
                ui.label(
                    RichText::new(
                        "High can starve other programs (voice chat, streaming or recording software, audio) when the \
                         game uses every core. Above normal is the gentler choice.",
                    )
                    .size(widgets::NOTE_SIZE)
                    .color(t.warning),
                );
            }
            widgets::note(
                ui,
                &t,
                "Going back to an older version of Warden isn't supported. It may not read these records and could \
                 leave the settings behind without an owner. Remove your entries here first if you plan to install one.",
            );
        });
        let mut action: Option<RowAction> = None;
        card(ui, &t, |ui| {
            card_title(ui, &t, "Configured games");
            if self.priorities.is_empty() {
                if self.loading_priorities {
                    widgets::loading_line(ui, &t, "Reading game priorities…");
                } else {
                    widgets::empty_state(ui, &t, "No games yet", "Add a game above to set its CPU priority.");
                }
            }
            if !self.priorities.is_empty() {
                widgets::group(ui, &t, |ui| {
                    for (n, l) in self.priorities.iter().enumerate() {
                        if n > 0 {
                            widgets::group_rule(ui, &t);
                        }
                        header_row(
                            ui,
                            |ui| {
                                ui.label(RichText::new(&l.exe).font(semibold(13.5)).color(t.text));
                                let tag = match &l.state {
                                    State::Managed { .. } => l.priority().map(|p| p.label()).unwrap_or("Managed"),
                                    State::ChangedOutside { .. } => "Changed outside Warden",
                                    State::RemovedOutside => "Removed outside Warden",
                                    State::Unclear { .. } => "Ownership unclear",
                                };
                                widgets::tag(ui, &t, tag);
                            },
                            |ui| match &l.state {
                                State::Managed { .. } => {
                                    let r = ui
                                        .add_enabled(enabled, widgets::small_danger_button(&t, "Remove"))
                                        .on_disabled_hover_text(disabled_hint);
                                    if r.clicked() {
                                        action = Some(RowAction::Remove(l.exe.clone()));
                                    }
                                }
                                State::RemovedOutside if l.created_keys => {
                                    // The record is the only knowledge of which keys
                                    // Warden created, so Forget cleans them up and
                                    // therefore needs admin (review L4).
                                    let r = ui
                                        .add_enabled(enabled, widgets::small_danger_button(&t, "Forget"))
                                        .on_hover_text(
                                            "Drop Warden's record and delete the registry keys Warden created for it, \
                                     only if they are completely empty.",
                                        )
                                        .on_disabled_hover_text("Another action is running");
                                    if r.clicked() {
                                        action = Some(RowAction::Forget(l.exe.clone(), true));
                                    }
                                }
                                _ => {
                                    let r = ui
                                        .add_enabled(!busy, widgets::small_danger_button(&t, "Forget"))
                                        .on_hover_text("Drop Warden's record and leave the registry exactly as it is.")
                                        .on_disabled_hover_text("Another action is running");
                                    if r.clicked() {
                                        action = Some(RowAction::Forget(l.exe.clone(), false));
                                    }
                                }
                            },
                        );
                        let explain = match &l.state {
                    State::Managed { .. } => None,
                    State::ChangedOutside { current } => Some(format!(
                        "The value is now {current}, not what Warden wrote, so Warden won't change or remove it."
                    )),
                    State::RemovedOutside => Some(
                        "Warden's value isn't in the registry. It was removed outside Warden, or Warden was stopped \
                         before writing it. Nothing is left to undo."
                            .to_string(),
                    ),
                    State::Unclear { reason } => {
                        Some(format!("{reason} Warden won't change or remove this setting, so only Forget is offered."))
                    }
                };
                        if let Some(text) = explain {
                            widgets::muted(ui, &t, text);
                            widgets::note(ui, &t, format!("Registry: {}", l.registry_path));
                        }
                    }
                });
            }
        });

        self.gpu_pref_card(ui);

        if browse {
            self.browse_exe();
        }
        if add {
            self.add_game();
        }
        match action {
            Some(RowAction::Remove(exe)) => self.remove_game(exe),
            Some(RowAction::Forget(exe, cleanup)) => self.forget_game(exe, cleanup),
            None => {}
        }
    }
}

/// Per-app graphics preference card state (v0.6). The path list comes from
/// Warden's backup; nothing about installed programs is looked up.
#[derive(Default)]
pub(in crate::ui) struct GpuPrefState {
    slot: std::sync::Arc<std::sync::Mutex<Option<Option<std::path::PathBuf>>>>,
    picking: bool,
    /// Programs Warden set (None: read again).
    owned: Option<Vec<String>>,
    /// Last outcome: (ok, text).
    message: Option<(bool, String)>,
}

impl WardenApp {
    pub(in crate::ui) fn gpu_pref_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let names: Vec<String> =
            self.intel.facts().map(|f| f.gpus.iter().map(|g| g.name.clone()).collect()).unwrap_or_default();
        if !crate::gpu_pref::offered(&names) {
            return;
        }
        // A finished picker: apply straight away (the user chose the file for this).
        let picked = self.gpu.slot.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(p) = picked {
            self.gpu.picking = false;
            if let Some(path) = p {
                let path = path.to_string_lossy().into_owned();
                self.gpu.message = Some(match crate::gpu_pref::apply(&path) {
                    Ok(()) => (
                        true,
                        format!("High performance set for {path}. Windows uses it the next time the program starts."),
                    ),
                    Err(e) => (false, format!("Couldn't set it: {e}")),
                });
                self.gpu.owned = None;
            }
        }
        if self.gpu.owned.is_none() {
            self.gpu.owned = Some(crate::gpu_pref::owned(&crate::backup::Backup::load()));
        }
        let busy = self.busy.is_some();
        let mut pick = false;
        let mut remove: Option<String> = None;
        card(ui, &t, |ui| {
            card_title(ui, &t, "Graphics card for a program");
            widgets::muted(
                ui,
                &t,
                "This PC has built-in graphics and a graphics card. Windows normally runs games on the card, but can \
                 pick the built-in graphics for some programs. Choosing a program here sets Windows' own per-app \
                 setting (Settings > System > Display > Graphics) to High performance. The program is never opened \
                 or run, and no administrator rights are needed.",
            );
            ui.horizontal(|ui| {
                if self.gpu.picking {
                    widgets::spinner(ui, &t);
                    widgets::muted(ui, &t, "Waiting for a program…");
                } else if ui
                    .add_enabled(!busy, secondary_button(&t, "Choose a program…"))
                    .on_disabled_hover_text("Another action is running")
                    .clicked()
                {
                    pick = true;
                }
            });
            if let Some((ok, text)) = &self.gpu.message {
                ui.label(RichText::new(text).size(widgets::NOTE_SIZE).color(if *ok { t.text_muted } else { t.danger }));
            }
            let owned: Vec<String> = self.gpu.owned.iter().flatten().cloned().collect();
            if !owned.is_empty() {
                widgets::group(ui, &t, |ui| {
                    for (n, path) in owned.iter().enumerate() {
                        if n > 0 {
                            widgets::group_rule(ui, &t);
                        }
                        header_row(
                            ui,
                            |ui| {
                                ui.label(RichText::new(path).color(t.text));
                                widgets::tag(ui, &t, "High performance");
                            },
                            |ui| {
                                let r = ui
                                    .add_enabled(!busy, widgets::small_danger_button(&t, "Remove"))
                                    .on_hover_text("Puts back the setting this program had before Warden changed it.");
                                if r.clicked() {
                                    remove = Some(path.clone());
                                }
                            },
                        );
                    }
                });
            }
        });
        if pick {
            self.gpu.picking = true;
            self.gpu.message = None;
            let slot = std::sync::Arc::clone(&self.gpu.slot);
            let ctx = ui.ctx().clone();
            let started = std::thread::Builder::new().name("warden-gpu-pick".into()).spawn(move || {
                let r = std::panic::catch_unwind(crate::util::pick_exe).unwrap_or(None);
                *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(r);
                ctx.request_repaint();
            });
            if started.is_err() {
                self.gpu.picking = false;
            }
        }
        if let Some(path) = remove {
            self.gpu.message = Some(match crate::elevated::revert_tweak(&crate::gpu_pref::id_for(&path)) {
                Ok(()) => (true, format!("Removed: {path} is back to its earlier setting.")),
                Err(e) => (false, format!("Couldn't remove it: {e}")),
            });
            self.gpu.owned = None;
        }
    }
}
