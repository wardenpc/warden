//! Settings from an older version of Warden that wait for the user's choice
//! (review M1). Each is shown with its current value and the value Warden
//! would write; nothing from an older record, per-user or machine-wide, is
//! restored without the user choosing it here. Reached from the start-up notice and
//! from History's "Restore older settings".

use std::sync::{Arc, Mutex};

use eframe::egui::{self, Frame, RichText, Stroke};

use super::theme;
use super::widgets::{self, primary_button, secondary_button, TwoStep};
use super::{After, WardenApp};
use crate::legacy::Choice;

#[derive(Default)]
pub(in crate::ui) struct OlderState {
    pub open: bool,
    /// Older records waiting for a choice (History's button).
    pub waiting: usize,
    slot: Arc<Mutex<Option<Vec<Choice>>>>,
    list: Option<Vec<Choice>>,
    loading: bool,
    /// `WARDEN_DEV_DEMO=migration`: a waiting record held in memory only,
    /// shown instead of reading the (scratch) data folder.
    #[cfg(feature = "test-instance")]
    pub demo: Option<Vec<Choice>>,
}

impl WardenApp {
    /// Open the screen and read the live values.
    pub(in crate::ui) fn older_open(&mut self) {
        self.older.open = true;
        self.older_reload();
    }

    fn older_reload(&mut self) {
        if crate::ui::READS_OFF {
            return;
        }
        if self.older.loading {
            return;
        }
        #[cfg(feature = "test-instance")]
        if let Some(list) = &self.older.demo {
            *self.older.slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(list.clone());
            self.older.loading = true;
            return;
        }
        self.older.loading = true;
        let slot = self.older.slot.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let list = std::panic::catch_unwind(crate::legacy::choices).unwrap_or_default();
            *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(list);
            ctx.request_repaint();
        });
    }

    /// After a choice (or Revert everything): count and list again, and
    /// refresh History.
    pub(in crate::ui) fn older_after(app: &mut WardenApp) {
        app.older.waiting = crate::legacy::waiting_count();
        if app.older.open {
            app.older_reload();
        }
        app.history_reload_if_loaded();
    }

    fn older_choose(&mut self, c: &Choice, restore: bool) {
        #[cfg(feature = "test-instance")]
        if let Some(list) = &mut self.older.demo {
            // Demo record: never reaches the real choice code.
            list.retain(|d| d.key != c.key);
            self.older.waiting = list.len();
            self.older_reload();
            return;
        }
        let key = c.key.clone();
        let label = if restore { format!("Restoring {}", c.name) } else { format!("Leaving {} as it is", c.name) };
        let after = After { then: Some(Self::older_after), ..Default::default() };
        self.spawn_action(&label, after, move || crate::legacy::choose(&key, restore));
    }

    pub(in crate::ui) fn older_modal(&mut self, ctx: &egui::Context) {
        if let Some(list) = self.older.slot.lock().unwrap_or_else(|p| p.into_inner()).take() {
            self.older.loading = false;
            self.older.list = Some(list);
        }
        if !self.older.open {
            return;
        }
        let t = self.theme;
        let busy = self.busy.is_some();
        let mut close = false;
        let mut chosen: Option<(Choice, bool)> = None;
        let modal = egui::Modal::new(egui::Id::new("older_choices_modal"))
            .backdrop_color(t.backdrop())
            .frame(
                Frame::new()
                    .fill(t.floating_glass())
                    .stroke(Stroke::new(1.0_f32, t.border))
                    .corner_radius(10)
                    .inner_margin(20)
                    .shadow(t.shadow(8, 28)),
            )
            .show(ctx, |ui| {
                ui.set_width(480.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.label(
                    RichText::new("Settings from an older version of Warden").font(theme::semibold(17.0)).color(t.text),
                );
                widgets::muted(
                    ui,
                    &t,
                    "An older version of Warden changed these settings. Its records could have been changed by \
                     other programs, so Warden changes nothing until you choose. Restore puts a setting back; Leave \
                     as it is keeps it as it is now. Settings for the whole PC ask for administrator permission.",
                );
                match &self.older.list {
                    None => widgets::loading_line(ui, &t, "Reading the current settings…"),
                    Some(list) if list.is_empty() => {
                        widgets::muted(ui, &t, "Nothing is waiting.");
                    }
                    Some(list) => {
                        egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                            for (i, c) in list.iter().enumerate() {
                                if i > 0 {
                                    widgets::divider(ui, &t);
                                }
                                ui.label(RichText::new(&c.name).font(theme::semibold(14.0)).color(t.text));
                                widgets::muted(ui, &t, format!("Now: {}", c.now));
                                widgets::muted(ui, &t, format!("Warden would set: {}", c.would_write));
                                if !c.note.is_empty() {
                                    widgets::note(ui, &t, &c.note);
                                }
                                ui.horizontal(|ui| {
                                    let restore = ui
                                        .add_enabled(!busy && c.can_restore, primary_button(&t, "Restore"))
                                        .on_hover_text(if c.needs_admin {
                                            "Asks for administrator permission"
                                        } else {
                                            "Only changes your own Windows account"
                                        })
                                        .on_disabled_hover_text(if busy {
                                            "Another action is running"
                                        } else {
                                            "Nothing to restore"
                                        });
                                    if restore.clicked() {
                                        chosen = Some((c.clone(), true));
                                    }
                                    // Discards the older record, so it asks once
                                    // more. Neutral: nothing on the PC changes.
                                    let leave = widgets::confirm_twice(
                                        ui,
                                        &t,
                                        ("older.leave", &c.key),
                                        TwoStep {
                                            label: "Leave as it is",
                                            confirm: "Yes, keep the current value",
                                            hover: Some(
                                                "Keeps the current value and forgets the older record, so it \
                                                 can't be restored later",
                                            ),
                                            danger: false,
                                            enabled: if busy { Err("Another action is running") } else { Ok(()) },
                                        },
                                    );
                                    if leave {
                                        chosen = Some((c.clone(), false));
                                    }
                                });
                            }
                        });
                    }
                }
                ui.add_space(8.0);
                if ui.add(secondary_button(&t, "Close")).clicked() {
                    close = true;
                }
            });
        if let Some((c, restore)) = chosen {
            self.older_choose(&c, restore);
        }
        if close || modal.should_close() {
            self.older.open = false;
        }
    }
}
