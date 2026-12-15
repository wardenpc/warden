//! Overview notice: what hardware changed since the last start
//! (`hw_profile::startup_check`), shown for this start until dismissed, and a
//! line saying so when a test build runs on a simulated hardware profile.

use eframe::egui::{RichText, Ui};

use super::super::theme::{semibold, tokens};
use super::super::widgets::{self, header_row, small_button, Tone};
use super::super::WardenApp;
use super::Page;
use crate::hw_profile::Category;

impl WardenApp {
    pub(in crate::ui) fn hardware_changes_card(&mut self, ui: &mut Ui) {
        let Some(data) = self.intel.data.clone() else { return };
        let reading = &data.hardware;
        let t = self.theme;
        if let Some(name) = &reading.profile.simulated {
            widgets::callout(
                ui,
                &t,
                Tone::Warning,
                Some("Simulated hardware (test build)"),
                &format!(
                    "Hardware readings come from {name}, not from this PC. Results shown with it are not hardware \
                     validation."
                ),
            );
            ui.add_space(widgets::SECTION_GAP);
        }
        let report = &reading.changes;
        if report.changes.is_empty() || self.intel.hw_notice_dismissed {
            return;
        }
        let cats = report.categories();
        let guide = cats.iter().any(|c| matches!(c, Category::Board | Category::Bios | Category::Memory));
        let (mut dismiss, mut open_guide) = (false, false);
        // An information callout: what changed, what it means, and the one
        // place to follow it up. Dismiss hides it for this start.
        widgets::callout_with(ui, &t, Tone::Info, None, |ui| {
            header_row(
                ui,
                |ui| {
                    ui.label(
                        RichText::new("Hardware changed since the last start")
                            .font(semibold(tokens::BODY))
                            .color(t.info),
                    );
                },
                |ui| {
                    dismiss = ui.add(widgets::quiet_button(&t, "Dismiss")).clicked();
                    if guide {
                        open_guide = ui.add(small_button(&t, "Open BIOS guide", t.accent)).clicked();
                    }
                },
            );
            for c in &report.changes {
                widgets::bullet_text(ui, RichText::new(&c.summary).color(t.text), t.info);
            }
            let mut meanings: Vec<&str> = Vec::new();
            for c in &report.changes {
                if !meanings.contains(&c.meaning) {
                    meanings.push(c.meaning);
                }
            }
            widgets::note(ui, &t, meanings.join(" "));
        });
        ui.add_space(widgets::CARD_GAP - ui.spacing().item_spacing.y);
        if dismiss {
            self.intel.hw_notice_dismissed = true;
        }
        if open_guide {
            self.go_to(Page::BiosGuide);
        }
    }
}
