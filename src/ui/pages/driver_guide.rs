//! Gaming & Display > Gaming configuration: the graphics driver settings guide
//! (`crate::driver_guide`). Text only: nothing here reads or changes a driver.

use eframe::egui::{RichText, Ui};

use super::super::theme::semibold;
use super::super::widgets::{self, card, card_title};
use super::super::WardenApp;
use crate::driver_guide::{guide, vendors};

impl WardenApp {
    pub(super) fn driver_guide_card(&mut self, ui: &mut Ui) {
        let Some(facts) = self.intel.facts() else { return };
        let makers = vendors(&facts.gpus);
        let t = self.theme;
        for v in makers {
            let Some((app, entries)) = guide(v) else { continue };
            ui.add_space(8.0);
            card(ui, &t, |ui| {
                card_title(ui, &t, "Graphics driver settings");
                widgets::note(
                    ui,
                    &t,
                    format!(
                        "What to pick in {app}, for competitive games. Warden doesn't read or change these settings. \
                         Names can differ a little between driver versions."
                    ),
                );
                widgets::group(ui, &t, |ui| {
                    for (i, e) in entries.iter().enumerate() {
                        if i > 0 {
                            widgets::group_rule(ui, &t);
                        }
                        let id = ui.id().with(("driver_guide", v as u8, e.id));
                        let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
                        widgets::list_row(
                            ui,
                            |ui| {
                                ui.label(RichText::new(e.name).font(semibold(13.5)).color(t.text));
                            },
                            |ui| {
                                let label = if open { "Hide" } else { "Details" };
                                if ui.add(widgets::quiet_button(&t, label)).clicked() {
                                    open = !open;
                                }
                            },
                        );
                        widgets::note(ui, &t, e.pick);
                        if open {
                            widgets::panel(ui, &t, |ui| {
                                ui.spacing_mut().item_spacing.y = 4.0;
                                widgets::labelled_line(ui, &t, "Why", e.why);
                                widgets::labelled_line(ui, &t, "Evidence", e.evidence);
                                if !e.source.is_empty() {
                                    ui.horizontal(|ui| {
                                        ui.hyperlink_to(RichText::new("Source").size(widgets::NOTE_SIZE), e.source)
                                            .on_hover_text(e.source);
                                    });
                                }
                            });
                        }
                        ui.data_mut(|d| d.insert_temp(id, open));
                    }
                });
            });
        }
    }
}
