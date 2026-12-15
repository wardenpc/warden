//! Network > Saved reports: earlier stability reports kept on this PC, and a
//! comparison of two that keeps configuration changes, method differences and
//! observed conditions apart (engine: `crate::net_history`).

use eframe::egui::{self, Margin, RichText, Ui};

use super::super::widgets::{
    self, card, card_title, danger_button, secondary_button, small_button, status_badge, Tone,
};
use super::super::WardenApp;
use super::netdiag::report_view;
use crate::net_history::{self, Direction, SavedReport};

#[derive(Default)]
pub(in crate::ui) struct NetHistoryState {
    loaded: bool,
    list: Vec<SavedReport>,
    notes: Vec<String>,
    /// Up to two report ids picked for comparison.
    picked: Vec<String>,
    /// Report whose text is shown.
    viewing: Option<String>,
    renaming: Option<(String, String)>,
    confirm_clear: bool,
}

fn when(r: &SavedReport) -> String {
    if r.generated_at.is_empty() {
        super::bench::format_local(r.saved_at)
    } else {
        r.generated_at.clone()
    }
}

fn summary_line(r: &SavedReport) -> String {
    let mut parts = Vec::new();
    match &r.observed.latency {
        Some(l) => match l.avg_ms {
            Some(a) => parts.push(format!("latency {a:.1} ms ICMP, loss {:.1}%", l.loss_pct)),
            None => parts.push("latency: no replies".into()),
        },
        None => parts.push("latency not measured".into()),
    }
    if let Some(b) = &r.observed.bloat {
        if let Some(g) = &b.grade {
            parts.push(format!("bufferbloat {g}"));
        }
    }
    if let Some(a) = &r.config.primary {
        parts.push(a.name.clone());
    }
    parts.join(" · ")
}

fn tone(d: Direction) -> Tone {
    match d {
        Direction::Better => Tone::Success,
        Direction::Worse => Tone::Danger,
        Direction::Similar => Tone::Neutral,
        Direction::NotComparable => Tone::Muted,
    }
}

fn direction_label(d: Direction) -> &'static str {
    match d {
        Direction::Better => "Better",
        Direction::Worse => "Worse",
        Direction::Similar => "Similar",
        Direction::NotComparable => "Not comparable",
    }
}

impl WardenApp {
    pub(super) fn nethist_reload(&mut self) {
        let (list, notes) = net_history::list(&net_history::dir());
        let h = &mut self.nethist;
        h.picked.retain(|id| list.iter().any(|r| &r.id == id));
        if h.viewing.as_ref().is_some_and(|v| !list.iter().any(|r| &r.id == v)) {
            h.viewing = None;
        }
        h.list = list;
        h.notes = notes;
        h.loaded = true;
    }

    pub(in crate::ui) fn net_history_card(&mut self, ui: &mut Ui) {
        if !self.nethist.loaded {
            self.nethist_reload();
        }
        let t = self.theme;
        let list = self.nethist.list.clone();
        let mut reload = false;
        card(ui, &t, |ui| {
            widgets::header_row(
                ui,
                |ui| card_title(ui, &t, "Saved reports"),
                |ui| {
                    if !list.is_empty() {
                        if self.nethist.confirm_clear {
                            if ui.add(danger_button(&t, "Delete all saved reports")).clicked() {
                                match net_history::delete_all(&net_history::dir()) {
                                    Ok(n) => self.toast(true, format!("Deleted {n} saved reports.")),
                                    Err(e) => self.toast(false, e),
                                }
                                self.nethist.confirm_clear = false;
                                reload = true;
                            }
                            if ui.add(secondary_button(&t, "Cancel")).clicked() {
                                self.nethist.confirm_clear = false;
                            }
                        } else if ui.add(widgets::small_danger_button(&t, "Delete all…")).clicked() {
                            self.nethist.confirm_clear = true;
                        }
                    }
                },
            );
            for n in &self.nethist.notes {
                widgets::bullet(ui, &t, n, t.warning);
            }
            if list.is_empty() {
                widgets::muted(
                    ui,
                    &t,
                    "None yet. Generate a report above and press \"Keep in history\" to compare it with later ones. \
                     Reports stay on this PC; they don't store this PC's addresses.",
                );
                return;
            }
            widgets::muted(ui, &t, "Tick two reports to compare them.");
            for r in &list {
                let picked = self.nethist.picked.contains(&r.id);
                let editing = self.nethist.renaming.as_ref().is_some_and(|(id, _)| id == &r.id);
                let showing = self.nethist.viewing.as_ref() == Some(&r.id);
                let mut toggled: Option<bool> = None;
                let mut act: Option<RowAction> = None;
                let renaming = &mut self.nethist.renaming;
                widgets::header_row(
                    ui,
                    |ui| {
                        let mut on = picked;
                        if ui.checkbox(&mut on, "").changed() {
                            toggled = Some(on);
                        }
                        match renaming {
                            Some((id, buf)) if id == &r.id => {
                                ui.add(
                                    egui::TextEdit::singleline(buf)
                                        .desired_width(200.0)
                                        .margin(Margin::symmetric(8, 4)),
                                );
                            }
                            _ => {
                                ui.label(
                                    RichText::new(if r.label.is_empty() { when(r) } else { r.label.clone() })
                                        .color(t.text),
                                );
                            }
                        }
                        widgets::note(ui, &t, summary_line(r));
                    },
                    |ui| {
                        if widgets::delete_with_confirm(ui, &t, ("nethistory", &r.id), "Delete", "Yes, delete", None) {
                            act = Some(RowAction::Delete);
                        }
                        if editing {
                            if ui.add(small_button(&t, "Save name", t.accent)).clicked() {
                                act = Some(RowAction::SaveName);
                            }
                        } else if ui.add(widgets::quiet_button(&t, "Rename")).clicked() {
                            act = Some(RowAction::Rename);
                        }
                        if ui.add(small_button(&t, if showing { "Hide" } else { "View" }, t.accent)).clicked() {
                            act = Some(RowAction::View);
                        }
                    },
                );
                match toggled {
                    Some(true) => {
                        self.nethist.picked.push(r.id.clone());
                        if self.nethist.picked.len() > 2 {
                            self.nethist.picked.remove(0);
                        }
                    }
                    Some(false) => self.nethist.picked.retain(|x| x != &r.id),
                    None => {}
                }
                match act {
                    Some(RowAction::Delete) => match net_history::delete(&net_history::dir(), &r.id) {
                        Ok(()) => reload = true,
                        Err(e) => self.toast(false, e),
                    },
                    Some(RowAction::SaveName) => {
                        if let Some((id, name)) = self.nethist.renaming.take() {
                            match net_history::rename(&net_history::dir(), &id, &name) {
                                Ok(_) => reload = true,
                                Err(e) => self.toast(false, e),
                            }
                        }
                    }
                    Some(RowAction::Rename) => self.nethist.renaming = Some((r.id.clone(), r.label.clone())),
                    Some(RowAction::View) => {
                        self.nethist.viewing = if showing { None } else { Some(r.id.clone()) };
                    }
                    None => {}
                }
                if self.nethist.viewing.as_ref() == Some(&r.id) {
                    widgets::panel(ui, &t, |ui| report_view(ui, &t, &r.markdown));
                }
            }

            // Comparison of the two picked reports, older first.
            let mut pair: Vec<&SavedReport> = list.iter().filter(|r| self.nethist.picked.contains(&r.id)).collect();
            if pair.len() == 2 {
                pair.sort_by_key(|r| r.saved_at);
                let d = net_history::compare(pair[0], pair[1]);
                ui.add_space(6.0);
                widgets::divider(ui, &t);
                ui.label(
                    RichText::new(format!("{} → {}", when(pair[0]), when(pair[1])))
                        .font(super::super::theme::semibold(14.0))
                        .color(t.text),
                );
                ui.label(RichText::new(&d.summary).color(t.text));
                if !d.config_changes.is_empty() {
                    widgets::muted(ui, &t, "Configuration changed between them:");
                    for c in &d.config_changes {
                        widgets::bullet(ui, &t, c, t.warning);
                    }
                } else {
                    widgets::note(ui, &t, "No configuration change was recorded between them.");
                }
                if !d.method_differences.is_empty() {
                    widgets::muted(ui, &t, "Measured differently (not like-for-like):");
                    for c in &d.method_differences {
                        widgets::bullet(ui, &t, c, t.text_muted);
                    }
                }
                if !d.observed_changes.is_empty() {
                    widgets::muted(ui, &t, "Observed conditions:");
                    for c in &d.observed_changes {
                        ui.horizontal_wrapped(|ui| {
                            status_badge(ui, &t, direction_label(c.direction), tone(c.direction));
                            ui.label(RichText::new(format!("{}: {} → {}", c.metric, c.older, c.newer)).color(t.text));
                        });
                        if !c.note.is_empty() {
                            widgets::note(ui, &t, &c.note);
                        }
                    }
                }
                widgets::note(
                    ui,
                    &t,
                    "Observed conditions change with the time of day, other devices and your provider. A difference \
                     next to a configuration change isn't proof the change caused it.",
                );
            }
        });
        if reload {
            self.nethist_reload();
        }
    }
}

#[derive(Clone, Copy)]
enum RowAction {
    Delete,
    SaveName,
    Rename,
    View,
}
